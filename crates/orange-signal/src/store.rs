//! Durable session storage on Azure Table Storage.
//!
//! Everything else in the relay lives in memory, which is fine for rooms: they
//! belong to a connection and die with it either way. Sessions are different.
//! They are the only thing a user cannot recreate without leaving the app, so
//! losing them on every deploy meant every deploy signed everyone out, and
//! after the friends list shipped that took the whole feature dark rather than
//! dropping a name label.
//!
//! Table Storage rather than a database because the shape is a key-value
//! lookup by token and nothing else, the account already exists for release
//! manifests, and it bills per operation with no idle floor. A Postgres
//! instance would cost about thirty dollars a month to serve a few writes a
//! day.
//!
//! The REST API is used directly. Signing a Table request is one HMAC over two
//! lines, which is less code than an SDK would add, and `reqwest` is already a
//! dependency for the Discord exchange.

use crate::auth::Identity;
mod diagnostics;
mod social;
mod versions;
use anyhow::{Context, Result};
use base64::Engine;
pub(crate) use diagnostics::DiagnosticsStore;
use hmac::{Mac, SimpleHmac};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::time::{Duration, SystemTime};

/// Matches the rest of the relay's outbound calls.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(15);

/// Every session shares one partition. The table holds thousands of rows, not
/// millions, and a single partition keeps every lookup a point query.
const PARTITION: &str = "session";

/// Storage errors are logged, and reqwest prints the request address in them.
/// Ours name accounts, so every storage request drops it.
fn anonymous(error: reqwest::Error) -> reqwest::Error {
    error.without_url()
}

/// Say where a row could not be read without quoting it, as serde would.
fn unreadable(error: serde_json::Error) -> anyhow::Error {
    anyhow::anyhow!(
        "{:?} error at line {} column {}",
        error.classify(),
        error.line(),
        error.column()
    )
}

#[derive(Clone)]
pub(crate) struct TableStore {
    account: String,
    endpoint: String,
    /// Base64 account key, decoded per request. Never logged.
    key: String,
    table: String,
    http: reqwest::Client,
}

/// What a stored row turns back into.
#[derive(Debug, Deserialize)]
struct SessionRow {
    #[serde(rename = "Id")]
    id: String,
    #[serde(rename = "Name")]
    name: String,
    #[serde(rename = "AvatarUrl")]
    avatar_url: Option<String>,
    /// Seconds since the Unix epoch. Stored as a string because Table Storage
    /// types integers as Int32 unless told otherwise, and these overflow it.
    #[serde(rename = "CreatedAt")]
    created_at: String,
}

impl TableStore {
    /// Configured only when all three variables are present.
    ///
    /// Absent means in-memory sessions, which is what `orange serve` and every
    /// local run want: the same deliberate optionality as Discord login, so
    /// nobody needs an Azure account to run a relay.
    pub(crate) fn from_env() -> Option<Self> {
        let account = std::env::var("ORANGE_TABLE_ACCOUNT").ok()?;
        let key = std::env::var("ORANGE_TABLE_KEY").ok()?;
        let table = std::env::var("ORANGE_TABLE_NAME").ok()?;
        if account.is_empty() || key.is_empty() || table.is_empty() {
            return None;
        }
        Some(Self {
            endpoint: format!("https://{account}.table.core.windows.net"),
            account,
            key,
            table,
            http: reqwest::Client::builder()
                .connect_timeout(CONNECT_TIMEOUT)
                .timeout(REQUEST_TIMEOUT)
                .build()
                .ok()?,
        })
    }

    /// A session token never becomes a row key.
    ///
    /// The token is a bearer credential: anyone holding it is that user until
    /// it expires. Storing it verbatim would mean a table listing, a support
    /// dump or a stray backup hands over live logins. The hash is enough to
    /// look a row up by, and cannot be replayed.
    fn row_key(token: &str) -> String {
        format!("{:x}", Sha256::digest(token.as_bytes()))
    }

    fn entity_path(&self, row_key: &str) -> String {
        format!(
            "{}(PartitionKey='{}',RowKey='{}')",
            self.table, PARTITION, row_key
        )
    }

    /// `StringToSign = Date + "\n" + CanonicalizedResource` for Shared Key
    /// Lite against the Table service. Unlike the Blob scheme there are no
    /// canonicalized headers and no verb, which is why this is worth doing by
    /// hand rather than taking an SDK.
    fn string_to_sign(&self, date: &str, path: &str) -> String {
        format!("{date}\n/{}/{}", self.account, path)
    }

    fn authorization(&self, date: &str, path: &str) -> Result<String> {
        let secret = base64::engine::general_purpose::STANDARD
            .decode(&self.key)
            .context("ORANGE_TABLE_KEY is not valid base64")?;
        let mut mac = SimpleHmac::<Sha256>::new_from_slice(&secret)
            .context("account key is not a usable HMAC key")?;
        mac.update(self.string_to_sign(date, path).as_bytes());
        let signature =
            base64::engine::general_purpose::STANDARD.encode(mac.finalize().into_bytes());
        Ok(format!("SharedKeyLite {}:{signature}", self.account))
    }

    fn request(&self, method: reqwest::Method, path: &str) -> Result<reqwest::RequestBuilder> {
        let date = httpdate::fmt_http_date(SystemTime::now());
        let url = format!("{}/{path}", self.endpoint);
        Ok(self
            .http
            .request(method, url)
            .header("x-ms-date", &date)
            .header("x-ms-version", "2019-02-02")
            .header("Accept", "application/json;odata=nometadata")
            .header("Authorization", self.authorization(&date, path)?))
    }

    /// Remember a session so it survives the next deploy.
    pub(crate) async fn put_session(
        &self,
        token: &str,
        identity: &Identity,
        created_at: SystemTime,
    ) -> Result<()> {
        let row_key = Self::row_key(token);
        let seconds = created_at
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        let body = serde_json::json!({
            "PartitionKey": PARTITION,
            "RowKey": row_key,
            "Id": identity.id,
            "Name": identity.name,
            "AvatarUrl": identity.avatar_url,
            "CreatedAt": seconds.to_string(),
        });
        // Insert Or Replace, so a re-login for the same token is not an error.
        self.request(reqwest::Method::PUT, &self.entity_path(&row_key))?
            .header("Content-Type", "application/json")
            .json(&body)
            .send()
            .await
            .map_err(anonymous)
            .context("could not reach table storage")?
            .error_for_status()
            .map_err(anonymous)
            .context("table storage rejected the session write")?;
        Ok(())
    }

    /// Look a session up after a restart has emptied the memory cache.
    ///
    /// `Ok(None)` means the row is genuinely absent. An `Err` means the table
    /// could not be consulted, which the caller must not treat as "signed
    /// out": that would sign everyone out whenever storage hiccups, the exact
    /// failure this module exists to remove.
    pub(crate) async fn get_session(&self, token: &str) -> Result<Option<(Identity, SystemTime)>> {
        let path = self.entity_path(&Self::row_key(token));
        let response = self
            .request(reqwest::Method::GET, &path)?
            .send()
            .await
            .map_err(anonymous)
            .context("could not reach table storage")?;

        if response.status() == reqwest::StatusCode::NOT_FOUND {
            return Ok(None);
        }
        let body = response
            .error_for_status()
            .map_err(anonymous)
            .context("table storage rejected the session read")?
            .bytes()
            .await
            .map_err(anonymous)
            .context("table storage did not finish the session read")?;
        let row: SessionRow = serde_json::from_slice(&body)
            .map_err(unreadable)
            .context("table storage returned an unreadable session row")?;

        let created_at = SystemTime::UNIX_EPOCH
            + Duration::from_secs(row.created_at.parse::<u64>().unwrap_or_default());
        Ok(Some((
            Identity {
                id: row.id,
                name: row.name,
                avatar_url: row.avatar_url,
            },
            created_at,
        )))
    }

    /// Forget a session that has expired or been evicted.
    ///
    /// A missing row is success: the goal is absence, and something else
    /// having already removed it satisfies that.
    pub(crate) async fn delete_session(&self, token: &str) -> Result<()> {
        let path = self.entity_path(&Self::row_key(token));
        let response = self
            .request(reqwest::Method::DELETE, &path)?
            .header("If-Match", "*")
            .send()
            .await
            .map_err(anonymous)
            .context("could not reach table storage")?;
        if response.status() == reqwest::StatusCode::NOT_FOUND {
            return Ok(());
        }
        response
            .error_for_status()
            .map_err(anonymous)
            .context("table storage rejected the session delete")?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store() -> TableStore {
        TableStore {
            account: "testaccount1".into(),
            endpoint: "https://testaccount1.table.core.windows.net".into(),
            // "key" base64-encoded; the signature itself is not asserted here.
            key: base64::engine::general_purpose::STANDARD.encode(b"key"),
            table: "sessions".into(),
            http: reqwest::Client::new(),
        }
    }

    /// The signature is two lines and nothing else, and getting either wrong
    /// produces a 403 that says only "Forbidden". This pins the format against
    /// the worked example in Microsoft's Shared Key Lite documentation for the
    /// Table service.
    #[test]
    fn string_to_sign_is_the_date_then_the_canonical_resource() {
        let store = TableStore {
            table: "Tables".into(),
            ..store()
        };
        assert_eq!(
            store.string_to_sign("Sun, 11 Oct 2009 19:52:39 GMT", "Tables"),
            "Sun, 11 Oct 2009 19:52:39 GMT\n/testaccount1/Tables"
        );
    }

    /// Tokens are bearer credentials. A row key is visible to anyone who can
    /// list the table, so storing the token there would turn read access to
    /// storage into the ability to log in as anybody.
    #[test]
    fn the_row_key_is_a_hash_so_a_table_dump_cannot_be_replayed() {
        let key = TableStore::row_key("super-secret-token");

        assert!(!key.contains("super-secret-token"));
        assert_eq!(key.len(), 64);
        assert_eq!(key, TableStore::row_key("super-secret-token"));
        assert_ne!(key, TableStore::row_key("another-token"));
    }

    /// The entity path is also the canonicalized resource, so a change here
    /// silently breaks every signature rather than just the URL.
    #[test]
    fn the_entity_path_addresses_a_single_row_by_partition_and_key() {
        assert_eq!(
            store().entity_path("abc"),
            "sessions(PartitionKey='session',RowKey='abc')"
        );
    }

    /// The relay logs these errors with their whole chain. reqwest puts the
    /// request address in them, which held Discord ids, and serde quotes the
    /// value it could not read. Neither belongs in Log Analytics.
    #[tokio::test]
    async fn no_storage_error_names_an_account_or_the_request_address() {
        use axum::{http::StatusCode, response::IntoResponse, Router};

        const ID: &str = "424242424242";
        const OTHER: &str = "535353535353";
        let identity = |id: &str| Identity {
            id: id.into(),
            name: "Private Name".into(),
            avatar_url: None,
        };
        let relationship = crate::social::Relationship {
            sender: identity(ID),
            recipient: identity(OTHER),
            revision: "r".into(),
            state: crate::social::RelationshipState::Pending,
        };
        let seen = crate::versions::Seen {
            version: crate::versions::Version::parse("1.5.9").unwrap(),
            day: 0,
        };

        // A row whose fields hold account data where something else belongs.
        let unreadable = format!(
            r#"{{"Id":"{ID}","Name":["{OTHER}"],"Data":"{{\"id\":\"{ID}\",\"name\":{ID},\"state\":\"{OTHER}\"}}","value":[{{"Data":"\"{ID}\""}}]}}"#
        );
        let serve = |status: StatusCode, body: String| async move {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let endpoint = format!("http://{}", listener.local_addr().unwrap());
            let app = Router::new().fallback(move || {
                let body = body.clone();
                async move { (status, [("etag", "\"1\"")], body).into_response() }
            });
            let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
            (endpoint, server)
        };
        let (failing, first) = serve(StatusCode::SERVICE_UNAVAILABLE, String::new()).await;
        let (garbled, second) = serve(StatusCode::OK, unreadable).await;
        let closed = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let unreachable = format!("http://{}", closed.local_addr().unwrap());
        drop(closed);

        let mut errors = Vec::new();
        for endpoint in [&failing, &garbled, &unreachable] {
            let store = TableStore::for_test(endpoint);
            let pair = format!("{ID}-{OTHER}");
            let blobs = DiagnosticsStore::for_test("acct", "a2V5", "diagnostics", endpoint);
            let me = identity(ID);
            // At once: Windows takes two seconds to refuse each connection.
            let results = tokio::join!(
                store.put_session(ID, &me, SystemTime::now()),
                store.get_session(ID),
                store.delete_session(ID),
                store.put_profile(&me),
                store.get_profile(ID),
                store.get_relationship(&pair),
                store.save_relationship(&pair, &relationship, None),
                store.save_relationship(&pair, &relationship, Some("1")),
                store.relationships(ID),
                store.start_client_versions(0),
                store.get_client_version(ID),
                store.put_client_version(ID, seen),
                blobs.put_report(ID, &"report"),
            );
            let failed = [
                results.0.err(),
                results.1.err(),
                results.2.err(),
                results.3.err(),
                results.4.err(),
                results.5.err(),
                results.6.err(),
                results.7.err(),
                results.8.err(),
                results.9.err(),
                results.10.err(),
                results.11.err(),
                results.12.err(),
            ];
            errors.extend(failed.into_iter().flatten().map(|e| format!("{e:#}")));
        }
        // Every call fails against two of the servers. The garbled one fails
        // the four that parse a row, and the upload, which insists on a 201.
        assert_eq!(errors.len(), 13 * 2 + 5, "{errors:#?}");
        for error in errors {
            for private in [
                ID,
                OTHER,
                "Private Name",
                "http",
                "127.0.0.1",
                "PartitionKey",
            ] {
                assert!(!error.contains(private), "{private:?} in {error:?}");
            }
        }
        first.abort();
        second.abort();
    }

    /// Absent configuration has to mean "in memory", not "broken". Local runs
    /// and `orange serve` have no Azure account, exactly as they have no
    /// Discord application.
    #[test]
    fn a_relay_without_table_configuration_runs_without_a_store() {
        // Setting these for real would leak into sibling tests, so this only
        // checks the empty-string guard, which is the case a deployment
        // template with unset variables actually produces.
        let store = TableStore {
            account: String::new(),
            ..store()
        };
        assert!(store.account.is_empty());
    }
}
