//! Which Orange version is on offer, so an open app hears of a release soon.
//!
//! The app checks the public update manifest itself, but only once an hour.
//! The deployed relay reads the same manifest every minute and names its
//! version in a header on `GET /friends`, which every signed-in app already
//! asks for every 15 seconds whether or not it has any friends. Nobody is
//! woken for it, and apps that do not know the header never see it.
//!
//! The version is only a hint to check now. What to download, and its hash,
//! still come from the manifest the app reads for itself.

use crate::versions::Version;
use anyhow::{ensure, Context, Result};
use axum::{
    http::{HeaderName, HeaderValue},
    response::Response,
};
use serde::Deserialize;
use std::sync::{Arc, Mutex};
use std::time::Duration;

const HEADER: HeaderName = HeaderName::from_static("orange-latest-version");
const POLL_INTERVAL: Duration = Duration::from_secs(60);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_MANIFEST_BYTES: usize = 64 * 1024;

/// The last version read successfully. Requests only ever read this; fetching
/// happens on its own task and cannot delay or fail one.
#[derive(Clone, Default)]
pub(crate) struct Latest(Arc<Mutex<Option<Version>>>);

impl Latest {
    fn get(&self) -> Option<Version> {
        *self.0.lock().unwrap_or_else(|error| error.into_inner())
    }

    fn set(&self, version: Version) {
        *self.0.lock().unwrap_or_else(|error| error.into_inner()) = Some(version);
    }

    pub(crate) fn advertise(&self, response: &mut Response) {
        let value = self
            .get()
            .and_then(|version| HeaderValue::from_str(&version.to_string()).ok());
        if let Some(value) = value {
            response.headers_mut().insert(HEADER, value);
        }
    }
}

pub(crate) struct Watcher {
    http: reqwest::Client,
    url: reqwest::Url,
    interval: Duration,
    latest: Latest,
}

impl Watcher {
    /// Off unless configured. The desktop runs this same server on the user's
    /// own PC for local streams and checks, where it must not poll anything.
    pub(crate) fn from_env() -> Option<Self> {
        let url = std::env::var("ORANGE_RELEASE_MANIFEST").ok()?;
        match Self::new(&url, POLL_INTERVAL, REQUEST_TIMEOUT) {
            Ok(watcher) => Some(watcher),
            Err(error) => {
                eprintln!("[releases] not watching for releases: {error:#}");
                None
            }
        }
    }

    fn new(url: &str, interval: Duration, timeout: Duration) -> Result<Self> {
        Ok(Self {
            http: reqwest::Client::builder()
                .timeout(timeout)
                .redirect(reqwest::redirect::Policy::none())
                .build()?,
            url: reqwest::Url::parse(url).context("invalid manifest URL")?,
            interval,
            latest: Latest::default(),
        })
    }

    pub(crate) fn latest(&self) -> Latest {
        self.latest.clone()
    }

    pub(crate) async fn run(self) {
        let mut failing = false;
        loop {
            match self.fetch().await {
                Ok(version) => {
                    if self.latest.get() != Some(version) {
                        println!("[releases] latest version is {version}");
                    }
                    self.latest.set(version);
                    failing = false;
                }
                // Once per outage, not once a minute for its whole length.
                Err(error) if !failing => {
                    eprintln!("[releases] keeping the last known version: {error:#}");
                    failing = true;
                }
                Err(_) => {}
            }
            tokio::time::sleep(self.interval).await;
        }
    }

    async fn fetch(&self) -> Result<Version> {
        let mut response = self
            .http
            .get(self.url.clone())
            .header(reqwest::header::CACHE_CONTROL, "no-cache")
            .send()
            .await?;
        // Not `error_for_status`: with redirects off, that accepts a 302.
        ensure!(
            response.status() == reqwest::StatusCode::OK,
            "the release manifest answered {}",
            response.status()
        );
        let mut body = Vec::new();
        while let Some(chunk) = response.chunk().await? {
            ensure!(
                chunk.len() <= MAX_MANIFEST_BYTES - body.len(),
                "the release manifest is too large"
            );
            body.extend_from_slice(&chunk);
        }
        parse(&body)
    }
}

/// As strict as the app about everything but the installer's host, which only
/// the app can vouch for: a manifest it would refuse is not worth a check.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    schema: u32,
    channel: String,
    version: String,
    build: String,
    installer_url: String,
    sha256: String,
    notes: String,
}

fn parse(body: &[u8]) -> Result<Version> {
    let manifest: Manifest =
        serde_json::from_slice(body).context("the release manifest is not valid")?;
    let hex = |text: &str, length| {
        text.len() == length && text.bytes().all(|byte| byte.is_ascii_hexdigit())
    };
    ensure!(
        manifest.schema == 1 && manifest.channel == "beta",
        "the release manifest is for another channel"
    );
    let version = Version::parse(&manifest.version).context("invalid release version")?;
    ensure!(
        hex(&manifest.build, 40)
            && hex(&manifest.sha256, 64)
            && manifest.notes.len() <= 500
            && manifest.installer_url.starts_with("https://")
            && manifest
                .installer_url
                .ends_with(&format!("/orange-setup-{version}.exe")),
        "the release manifest does not describe {version}"
    );
    Ok(version)
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{
        body::{to_bytes, Body},
        extract::State,
        http::{Request, StatusCode},
        response::IntoResponse,
        Router,
    };
    use tower::ServiceExt;

    #[derive(Clone)]
    enum Reply {
        Now(StatusCode, String),
        Never,
    }

    fn manifest(version: &str) -> String {
        format!(
            r#"{{"schema":1,"channel":"beta","version":"{version}","build":"{}","installer_url":"https://example.com/releases/orange-setup-{version}.exe","sha256":"{}","notes":"Faster"}}"#,
            "a".repeat(40),
            "B".repeat(64)
        )
    }

    struct Fixture {
        reply: Arc<Mutex<Reply>>,
        served: Arc<std::sync::atomic::AtomicUsize>,
        latest: Latest,
        app: Router,
        tasks: Vec<tokio::task::JoinHandle<()>>,
    }

    impl Fixture {
        async fn start() -> Self {
            type Shared = (Arc<Mutex<Reply>>, Arc<std::sync::atomic::AtomicUsize>);
            async fn serve(State((reply, served)): State<Shared>) -> Response {
                served.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                let reply = reply.lock().unwrap().clone();
                match reply {
                    Reply::Now(status, body) => {
                        (status, [("location", "/elsewhere")], body).into_response()
                    }
                    Reply::Never => std::future::pending().await,
                }
            }
            let reply = Arc::new(Mutex::new(Reply::Now(StatusCode::OK, manifest("1.6.1"))));
            let served = Arc::default();
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let url = format!("http://{}/m.json", listener.local_addr().unwrap());
            let host = Router::new()
                .fallback(serve)
                .with_state((Arc::clone(&reply), Arc::clone(&served)));
            let host = tokio::spawn(async move { axum::serve(listener, host).await.unwrap() });
            let watcher =
                Watcher::new(&url, Duration::from_millis(5), Duration::from_millis(300)).unwrap();
            let latest = watcher.latest();

            let auth = crate::auth::Auth::with_store(None, None);
            auth.insert_session_for_test(
                "token",
                crate::auth::Identity {
                    id: "1".into(),
                    name: "Me".into(),
                    avatar_url: None,
                },
            )
            .await;
            let app = crate::server::router(crate::server::AppState {
                rooms: Default::default(),
                auth,
                social: crate::social::Social::new(None),
            });
            Self {
                reply,
                served,
                app: app.layer(axum::Extension(latest.clone())),
                latest,
                tasks: vec![host, tokio::spawn(watcher.run())],
            }
        }

        fn answer(&self, reply: Reply) {
            *self.reply.lock().unwrap() = reply;
        }

        /// Wait until the watcher has dealt with at least one whole answer of
        /// the current kind.
        async fn polled(&self) {
            let count = || self.served.load(std::sync::atomic::Ordering::SeqCst);
            let from = count();
            tokio::time::timeout(Duration::from_secs(5), async {
                while count() < from + 3 {
                    tokio::time::sleep(Duration::from_millis(2)).await;
                }
            })
            .await
            .expect("the watcher stopped polling");
        }

        async fn friends(&self, token: &str) -> (StatusCode, Option<String>, Vec<u8>) {
            let request = Request::get("/friends")
                .header("Authorization", format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap();
            let response = tokio::time::timeout(
                Duration::from_millis(200),
                self.app.clone().oneshot(request),
            )
            .await
            .expect("a request waited for the manifest")
            .unwrap();
            let version = response
                .headers()
                .get(HEADER)
                .map(|value| value.to_str().unwrap().to_string());
            let status = response.status();
            let body = to_bytes(response.into_body(), 4096).await.unwrap();
            (status, version, body.to_vec())
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            self.tasks.iter().for_each(tokio::task::JoinHandle::abort);
        }
    }

    #[tokio::test]
    async fn friends_names_the_latest_version_without_changing_its_body() {
        let fixture = Fixture::start().await;
        fixture.polled().await;
        let (status, version, body) = fixture.friends("token").await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(version.as_deref(), Some("1.6.1"));
        // Released apps decode the body, so that is what must stay the same.
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&body).unwrap(),
            serde_json::json!({"friends": [], "incoming": [], "outgoing": []})
        );
        // A session lost in a relay restart is no reason to miss an update.
        let (status, version, _) = fixture.friends("unknown").await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        assert_eq!(version.as_deref(), Some("1.6.1"));

        fixture.answer(Reply::Now(StatusCode::OK, manifest("1.6.2")));
        fixture.polled().await;
        assert_eq!(fixture.friends("token").await.1.as_deref(), Some("1.6.2"));
    }

    #[tokio::test]
    async fn a_bad_manifest_keeps_the_last_good_version() {
        let fixture = Fixture::start().await;
        fixture.polled().await;
        let good = manifest("1.7.0");
        for (status, body) in [
            (StatusCode::SERVICE_UNAVAILABLE, good.clone()),
            (StatusCode::FOUND, good.clone()),
            (StatusCode::OK, String::new()),
            (StatusCode::OK, "<html>".into()),
            (
                StatusCode::OK,
                format!("{good}{}", " ".repeat(MAX_MANIFEST_BYTES)),
            ),
            (StatusCode::OK, good.replace("beta", "nightly")),
            (StatusCode::OK, good.replace("\"schema\":1", "\"schema\":2")),
            (
                StatusCode::OK,
                good.replace("\"notes\"", "\"extra\":1,\"notes\""),
            ),
            // Names one version and links to another's installer.
            (StatusCode::OK, good.replace("setup-1.7.0", "setup-1.6.9")),
            (StatusCode::OK, manifest("1.7.0-rc.1")),
            (StatusCode::OK, manifest("1.7.0\\r\\nset-cookie: x")),
        ] {
            fixture.answer(Reply::Now(status, body.clone()));
            fixture.polled().await;
            assert_eq!(
                fixture.friends("token").await.1.as_deref(),
                Some("1.6.1"),
                "{status} {:.80}",
                body
            );
        }
        fixture.answer(Reply::Now(StatusCode::OK, good));
        fixture.polled().await;
        assert_eq!(fixture.friends("token").await.1.as_deref(), Some("1.7.0"));
    }

    #[tokio::test]
    async fn a_hanging_manifest_never_delays_a_request() {
        let fixture = Fixture::start().await;
        fixture.answer(Reply::Never);
        // Nothing known yet: the answer simply does not mention a version.
        *fixture.latest.0.lock().unwrap() = None;
        let before = std::time::Instant::now();
        while before.elapsed() < Duration::from_millis(100) {
            assert_eq!(fixture.friends("token").await.0, StatusCode::OK);
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        // Each hung fetch is given up on, so the watcher recovers by itself.
        fixture.polled().await;
        fixture.answer(Reply::Now(StatusCode::OK, manifest("1.6.2")));
        fixture.polled().await;
        assert_eq!(fixture.friends("token").await.1.as_deref(), Some("1.6.2"));
    }
}
