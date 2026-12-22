//! Which Orange version each signed-in account last used, for the daily report.
//!
//! The desktop already names its version in the `User-Agent` of every request.
//! One small row per account keeps the newest one and the UTC day it was last
//! seen, so the count survives a relay restart. Recording runs on its own task
//! and never delays or fails the request that triggered it.

use crate::store::TableStore;
use anyhow::Result;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tokio::sync::Semaphore;

const DAY_SECS: u64 = 24 * 60 * 60;
const MAX_HEADER_BYTES: usize = 32;
const CACHE_CAPACITY: usize = 4096;
const CONCURRENT_WRITES: usize = 4;
/// Clients poll every few seconds. An outage must not turn that into a failed
/// table request each time.
const RETRY_DELAY: Duration = Duration::from_secs(5 * 60);

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Version(u16, u16, u16);

impl Version {
    /// `orange/MAJOR.MINOR.PATCH` and nothing else.
    fn from_user_agent(header: &str) -> Option<Self> {
        if header.len() > MAX_HEADER_BYTES {
            return None;
        }
        Self::parse(header.strip_prefix("orange/")?)
    }

    pub(crate) fn parse(text: &str) -> Option<Self> {
        let mut parts = text.split('.').map(|part| {
            let canonical = part.bytes().all(|byte| byte.is_ascii_digit())
                && (part == "0" || !part.starts_with('0'));
            canonical.then(|| part.parse().ok()).flatten()
        });
        let version = Self(parts.next()??, parts.next()??, parts.next()??);
        parts.next().is_none().then_some(version)
    }
}

impl std::fmt::Display for Version {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}.{}.{}", self.0, self.1, self.2)
    }
}

/// What is stored for one account.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Seen {
    pub(crate) version: Version,
    /// Midnight UTC of the last day seen, in Unix seconds.
    pub(crate) day: u64,
}

enum Entry {
    Saving,
    Saved(Seen),
    Failed(Instant),
}

#[derive(Default)]
struct State {
    accounts: HashMap<String, Entry>,
    /// The first day anything was recorded is on file, so the report can tell
    /// a partial first week from a quiet one.
    start_recorded: bool,
}

#[derive(Clone)]
pub(crate) struct Versions {
    store: Option<TableStore>,
    state: Arc<Mutex<State>>,
    writes: Arc<Semaphore>,
}

impl Versions {
    pub(crate) fn new(store: Option<TableStore>) -> Self {
        Self {
            store,
            state: Arc::default(),
            writes: Arc::new(Semaphore::new(CONCURRENT_WRITES)),
        }
    }

    /// Note an authenticated request. Touches storage only when the account's
    /// newest version or last day changes, or once after a restart.
    pub(crate) fn record(&self, account: &str, user_agent: Option<&str>) {
        let day = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs()
            / DAY_SECS
            * DAY_SECS;
        self.record_on(account, user_agent, day);
    }

    fn record_on(&self, account: &str, user_agent: Option<&str>, day: u64) {
        let Some(store) = &self.store else { return };
        let Some(version) = user_agent.and_then(Version::from_user_agent) else {
            return;
        };
        if !crate::social::valid_id(account) {
            return;
        }
        let mut state = self.state();
        let known = match state.accounts.get(account) {
            Some(Entry::Saving) => return,
            Some(Entry::Failed(at)) if at.elapsed() < RETRY_DELAY => return,
            Some(Entry::Saved(seen)) if version <= seen.version && day <= seen.day => return,
            Some(Entry::Saved(seen)) => Some(*seen),
            _ => None,
        };
        // Saturated: leave the account as it is and let its next poll retry.
        let Ok(permit) = self.writes.clone().try_acquire_owned() else {
            return;
        };
        if state.accounts.len() >= CACHE_CAPACITY && !state.accounts.contains_key(account) {
            // Only a cache. The evicted account costs one extra read later.
            if let Some(key) = state.accounts.keys().next().cloned() {
                state.accounts.remove(&key);
            }
        }
        state.accounts.insert(account.to_string(), Entry::Saving);
        let start_recorded = state.start_recorded;
        drop(state);

        let (this, store, account) = (self.clone(), store.clone(), account.to_string());
        tokio::spawn(async move {
            let _permit = permit;
            let result = save(
                &store,
                &account,
                known,
                Seen { version, day },
                start_recorded,
            )
            .await;
            let mut state = this.state();
            let entry = match result {
                Ok(seen) => {
                    state.start_recorded = true;
                    Entry::Saved(seen)
                }
                Err(error) => {
                    eprintln!("[versions] could not record a client version: {error:#}");
                    Entry::Failed(Instant::now())
                }
            };
            state.accounts.insert(account, entry);
        });
    }

    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|error| error.into_inner())
    }
}

async fn save(
    store: &TableStore,
    account: &str,
    known: Option<Seen>,
    latest: Seen,
    start_recorded: bool,
) -> Result<Seen> {
    if !start_recorded {
        store.start_client_versions(latest.day).await?;
    }
    let stored = match known {
        Some(seen) => Some(seen),
        None => store.get_client_version(account).await?,
    };
    // Someone with two PCs reports two versions. Keep the newest, or each poll
    // from one of them would overwrite the other.
    let next = stored.map_or(latest, |stored| Seen {
        version: stored.version.max(latest.version),
        day: stored.day.max(latest.day),
    });
    if stored != Some(next) {
        store.put_client_version(account, next).await?;
    }
    Ok(next)
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{
        body::{to_bytes, Body},
        extract::State as AxumState,
        http::{Method, Request, StatusCode},
        response::{IntoResponse, Response},
        Json, Router,
    };
    use serde_json::Value;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    const DAY: u64 = 20_000 * DAY_SECS;

    #[derive(Clone, Default)]
    struct Table {
        rows: Arc<Mutex<HashMap<String, Value>>>,
        requests: Arc<AtomicUsize>,
        writes: Arc<AtomicUsize>,
        fail: Arc<AtomicBool>,
        hang: Arc<AtomicBool>,
    }

    impl Table {
        fn row(&self, key: &str) -> Option<(String, String)> {
            let rows = self.rows.lock().unwrap();
            let row = rows.get(&format!("client/{key}"))?;
            Some((
                row["Version"].as_str()?.to_string(),
                row["LastSeenDay"].as_str()?.to_string(),
            ))
        }

        fn counts(&self) -> (usize, usize) {
            (
                self.requests.load(Ordering::SeqCst),
                self.writes.load(Ordering::SeqCst),
            )
        }
    }

    async fn table(AxumState(table): AxumState<Table>, request: Request<Body>) -> Response {
        let path = request.uri().path().to_string();
        let method = request.method().clone();
        if path.ends_with("()") {
            return Json(serde_json::json!({"value": []})).into_response();
        }
        let body = to_bytes(request.into_body(), 4096).await.unwrap();
        let body: Option<Value> = serde_json::from_slice(&body).ok();
        // Only this module's rows misbehave; the caller's own storage is fine.
        let is_client = path.contains("'client'")
            || body
                .as_ref()
                .is_some_and(|body| body["PartitionKey"] == "client");
        if is_client {
            table.requests.fetch_add(1, Ordering::SeqCst);
            if table.hang.load(Ordering::SeqCst) {
                std::future::pending::<()>().await;
            }
            if table.fail.load(Ordering::SeqCst) {
                return StatusCode::SERVICE_UNAVAILABLE.into_response();
            }
        }
        let mut rows = table.rows.lock().unwrap();
        if method == Method::GET {
            let quoted: Vec<_> = path.split('\'').collect();
            return match rows.get(&format!("{}/{}", quoted[1], quoted[3])) {
                Some(row) => ([("etag", "\"1\"")], Json(row.clone())).into_response(),
                None => StatusCode::NOT_FOUND.into_response(),
            };
        }
        let body = body.unwrap();
        let key = format!(
            "{}/{}",
            body["PartitionKey"].as_str().unwrap(),
            body["RowKey"].as_str().unwrap()
        );
        if method == Method::POST && rows.contains_key(&key) {
            return StatusCode::CONFLICT.into_response();
        }
        if is_client {
            table.writes.fetch_add(1, Ordering::SeqCst);
        }
        rows.insert(key, body);
        StatusCode::NO_CONTENT.into_response()
    }

    async fn start() -> (Table, TableStore, tokio::task::JoinHandle<()>) {
        let state = Table::default();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let app = Router::new().fallback(table).with_state(state.clone());
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        (state, TableStore::for_test(&endpoint), server)
    }

    async fn settle(versions: &Versions) {
        tokio::time::timeout(Duration::from_secs(5), async {
            while versions.writes.available_permits() != CONCURRENT_WRITES {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("recording did not finish");
    }

    #[test]
    fn only_a_plain_orange_version_is_accepted() {
        assert_eq!(
            Version::from_user_agent("orange/1.5.9"),
            Some(Version(1, 5, 9))
        );
        assert!(Version(1, 5, 10) > Version(1, 5, 9));
        for other in [
            "",
            "orange/",
            "orange/1.5",
            "orange/1.5.9.1",
            "orange/1.5.9-dev",
            "orange/01.5.9",
            "orange/1..9",
            "orange/+1.5.9",
            "orange/1.5.65536",
            "Orange/1.5.9",
            "Mozilla/5.0 orange/1.5.9",
            "orange/1.5.9 ",
            "orange/1.5.00000000000000000000000000000009",
        ] {
            assert_eq!(Version::from_user_agent(other), None, "{other:?}");
        }
    }

    /// Clients poll every few seconds, so a write per request would be
    /// thousands a day for each open copy of Orange.
    #[tokio::test]
    async fn storage_is_touched_only_when_the_version_or_day_changes() {
        let (table, store, server) = start().await;
        let versions = Versions::new(Some(store.clone()));
        for _ in 0..3 {
            versions.record_on("1", Some("orange/1.5.8"), DAY);
            settle(&versions).await;
        }
        // The start marker, a read of the account's row, then its first write.
        assert_eq!(table.counts(), (3, 2));
        assert_eq!(table.row("1"), Some(("1.5.8".into(), DAY.to_string())));

        // An update moves the same account; a second PC left behind does not
        // move it back, and neither does an unrelated client.
        versions.record_on("1", Some("orange/1.5.10"), DAY);
        settle(&versions).await;
        for agent in [Some("orange/1.5.8"), Some("curl/8.0"), None] {
            versions.record_on("1", agent, DAY);
            settle(&versions).await;
        }
        assert_eq!(table.counts(), (4, 3));
        assert_eq!(table.row("1").unwrap().0, "1.5.10");

        // Tomorrow the older PC still counts as activity, not as a downgrade.
        versions.record_on("1", Some("orange/1.5.8"), DAY + DAY_SECS);
        settle(&versions).await;
        assert_eq!(
            table.row("1"),
            Some(("1.5.10".into(), (DAY + DAY_SECS).to_string()))
        );

        // A restarted relay learns the row before deciding, and keeps the
        // original start of collection.
        let restarted = Versions::new(Some(store));
        restarted.record_on("1", Some("orange/1.5.8"), DAY + DAY_SECS);
        settle(&restarted).await;
        assert_eq!(table.row("1").unwrap().0, "1.5.10");
        let rows = table.rows.lock().unwrap();
        assert_eq!(rows["client/collecting-since"]["Since"], DAY.to_string());
        assert_eq!(rows.len(), 2);
        drop(rows);
        server.abort();
    }

    #[tokio::test]
    async fn a_storage_outage_is_retried_later_rather_than_on_every_poll() {
        let (table, store, server) = start().await;
        table.fail.store(true, Ordering::SeqCst);
        // The relay logs this error, and logs must not name accounts.
        let error = store.get_client_version("42424242").await.unwrap_err();
        assert!(!format!("{error:#}").contains("42424242"), "{error:#}");
        table.requests.store(0, Ordering::SeqCst);
        let versions = Versions::new(Some(store));
        for _ in 0..5 {
            versions.record_on("1", Some("orange/1.5.9"), DAY);
            settle(&versions).await;
        }
        assert_eq!(table.counts().0, 1);

        table.fail.store(false, Ordering::SeqCst);
        versions.state().accounts.insert(
            "1".into(),
            Entry::Failed(Instant::now().checked_sub(RETRY_DELAY).unwrap()),
        );
        versions.record_on("1", Some("orange/1.5.9"), DAY);
        settle(&versions).await;
        assert_eq!(table.row("1").unwrap().0, "1.5.9");
        server.abort();
    }

    /// The desktop skips presence for someone with no friends yet, so the
    /// friends request has to count them. Neither may wait for this storage.
    #[tokio::test]
    async fn friends_and_presence_answer_while_version_storage_hangs() {
        use tower::ServiceExt;

        let (table, store, server) = start().await;
        let auth = crate::auth::Auth::with_store(None, None);
        for id in ["1", "2"] {
            let identity = crate::auth::Identity {
                id: id.into(),
                name: "Me".into(),
                avatar_url: None,
            };
            auth.insert_session_for_test(id, identity).await;
        }
        let social = crate::social::Social::new(Some(store));
        let app = crate::server::router(crate::server::AppState {
            rooms: Default::default(),
            auth,
            social: social.clone(),
        });
        let get = |path: &str, token: &str| {
            let request = Request::get(path)
                .header("Authorization", format!("Bearer {token}"))
                .header("User-Agent", "orange/1.5.9")
                .body(Body::empty())
                .unwrap();
            tokio::time::timeout(Duration::from_secs(2), app.clone().oneshot(request))
        };

        table.hang.store(true, Ordering::SeqCst);
        for path in ["/friends", "/presence?ids=2"] {
            let response = get(path, "1").await.expect("waited for version storage");
            assert_eq!(response.unwrap().status(), StatusCode::OK);
        }
        // One hung attempt for the account, not one per request.
        tokio::time::timeout(Duration::from_secs(2), async {
            while table.counts().0 == 0 {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .unwrap();
        assert_eq!(table.counts().0, 1);

        table.hang.store(false, Ordering::SeqCst);
        for path in ["/friends", "/presence?ids=1"] {
            get(path, "2").await.unwrap().unwrap();
        }
        tokio::time::timeout(Duration::from_secs(2), async {
            while table.row("2").is_none() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("an authenticated request was not recorded");
        server.abort();
    }
}
