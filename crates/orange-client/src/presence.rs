//! Asking the relay which friends are streaming or watching right now.
//!
//! A bounded HTTP long-poll returns when the visible snapshot changes without
//! consuming one of the relay's streaming WebSocket permits. Older relays omit
//! the revision and keep the original timed polling behavior.

use crate::{background::join_background_worker, session::Friend};
use serde::Deserialize;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
use tokio::sync::oneshot;

/// Retry and legacy fallback delay. Revision-bearing replies renew immediately.
pub(crate) const INTERVAL: Duration = Duration::from_secs(15);

const JOIN_TIMEOUT: Duration = Duration::from_secs(35);
const RESPONSE_MAX_BYTES: usize = 256 * 1024;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
const USER_AGENT: &str = concat!("orange/", env!("CARGO_PKG_VERSION"));

/// Mirrors the relay's presence encoding without a dependency on the signal crate.
#[derive(Debug, Clone, PartialEq, Hash, Deserialize)]
#[serde(tag = "state", rename_all = "lowercase")]
pub(crate) enum Presence {
    Offline,
    Live { code: String },
    Full,
    Watching,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub(crate) struct Entry {
    pub(crate) id: String,
    /// Present only while the friend is live: the relay holds a profile just
    /// for the length of a host connection. The client keeps the last one it
    /// saw in `preferences.json`, so an offline friend still has a face.
    #[serde(default)]
    pub(crate) name: Option<String>,
    #[serde(default)]
    pub(crate) avatar_url: Option<String>,
    #[serde(flatten)]
    pub(crate) presence: Presence,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub(crate) struct Snapshot {
    pub(crate) friends: Vec<Entry>,
    #[serde(default)]
    pub(crate) revision: Option<String>,
}

pub(crate) struct PresenceJob<T = Snapshot> {
    cancel: Arc<AtomicBool>,
    cancel_poll: Option<oneshot::Sender<()>>,
    cancelled_at: Option<Instant>,
    receiver: mpsc::Receiver<Result<T, PresenceError>>,
    worker: Option<JoinHandle<()>>,
}

impl<T> PresenceJob<T> {
    pub(crate) fn is_finished(&self) -> bool {
        let finished = self.worker.as_ref().is_none_or(JoinHandle::is_finished);
        if !finished {
            crate::background::check_cancel_deadline(
                self.cancelled_at,
                JOIN_TIMEOUT,
                "presence poll",
            );
        }
        finished
    }

    pub(crate) fn cancel(&mut self) {
        self.cancel.store(true, Ordering::Release);
        self.cancelled_at.get_or_insert_with(Instant::now);
        if let Some(stop) = self.cancel_poll.take() {
            let _ = stop.send(());
        }
    }

    pub(crate) fn take_result(&self) -> Option<Result<T, PresenceError>> {
        // Signout can race a completed send. Cancellation is checked by the
        // consumer too, not just immediately before the worker sends.
        if self.cancel.load(Ordering::Acquire) {
            return None;
        }
        self.receiver.try_recv().ok()
    }

    pub(crate) fn join(&mut self) {
        if let Some(worker) = self.worker.take() {
            join_background_worker(worker, JOIN_TIMEOUT, "presence poll");
        }
    }
}

impl<T> Drop for PresenceJob<T> {
    fn drop(&mut self) {
        self.cancel();
        self.join();
    }
}

/// The relay speaks WebSocket on `/ws` and HTTP on the same origin and port,
/// because Azure Container Apps exposes one ingress. Deriving the presence URL
/// from the configured signalling URL keeps `ORANGE_SERVER` the single place a
/// developer points the app somewhere else.
pub(crate) fn presence_url(server: &str) -> Option<String> {
    let (scheme, rest) = match server.split_once("://") {
        Some(("wss", rest)) => ("https", rest),
        Some(("ws", rest)) => ("http", rest),
        _ => return None,
    };
    let origin = rest.split('/').next().filter(|origin| !origin.is_empty())?;
    Some(format!("{scheme}://{origin}/presence"))
}

/// Each pool is built lazily on its worker. Friend REST keeps its blocking
/// client; only the read-only presence request can be interrupted in flight.
#[derive(Clone, Default)]
pub(crate) struct PresenceClient {
    rest: Arc<Mutex<Option<reqwest::blocking::Client>>>,
    polls: Arc<Mutex<Option<PollHttp>>>,
}

struct PollHttp {
    runtime: tokio::runtime::Runtime,
    client: reqwest::Client,
}

impl PollHttp {
    fn new() -> anyhow::Result<Self> {
        // Keep driving the HTTP connection after the request future is dropped,
        // even on signout when no next poll will run. Dropping the owner joins
        // this runtime; the HTTP driver is never detached.
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .thread_name("orange-presence-http")
            .enable_all()
            .build()?;
        let client = reqwest::Client::builder()
            .connect_timeout(CONNECT_TIMEOUT)
            .timeout(REQUEST_TIMEOUT)
            .user_agent(USER_AGENT)
            .build()?;
        Ok(Self { runtime, client })
    }
}

impl PresenceClient {
    fn client(&self) -> Result<reqwest::blocking::Client, PresenceError> {
        let mut client = self
            .rest
            .lock()
            .map_err(|error| PresenceError::Unreachable(error.to_string()))?;
        if client.is_none() {
            *client = Some(
                reqwest::blocking::Client::builder()
                    .connect_timeout(CONNECT_TIMEOUT)
                    .timeout(REQUEST_TIMEOUT)
                    .user_agent(USER_AGENT)
                    .build()
                    .map_err(|error| PresenceError::Unreachable(error.to_string()))?,
            );
        }
        Ok(client.as_ref().expect("client was initialized").clone())
    }

    fn poll(
        &self,
        url: &str,
        token: &str,
        ids: &[String],
        since: Option<&str>,
        mut cancelled: oneshot::Receiver<()>,
    ) -> Result<Option<Snapshot>, PresenceError> {
        // A retiring job and its replacement can both own worker handles.
        // Only one of them may drive a presence request at a time.
        let mut http = self
            .polls
            .lock()
            .map_err(|error| PresenceError::Unreachable(error.to_string()))?;
        if !matches!(
            cancelled.try_recv(),
            Err(oneshot::error::TryRecvError::Empty)
        ) {
            return Ok(None);
        }
        if http.is_none() {
            *http = Some(
                PollHttp::new().map_err(|error| PresenceError::Unreachable(error.to_string()))?,
            );
        }
        let http = http.as_ref().expect("presence HTTP was initialized");
        http.runtime.block_on(async {
            tokio::select! {
                biased;
                _ = &mut cancelled => Ok(None),
                result = fetch(&http.client, url, token, ids, since) => result.map(Some),
            }
        })
    }
}

pub(crate) fn start(
    job: &mut Option<PresenceJob>,
    client: PresenceClient,
    url: String,
    token: String,
    friends: &[Friend],
    since: Option<&str>,
) {
    // A cancelled request still owns its worker until polling reaps it.
    if job.is_some() || friends.is_empty() {
        return;
    }
    let ids: Vec<String> = friends.iter().map(|friend| friend.id.clone()).collect();
    let since = since.map(str::to_owned);
    let (cancel, cancelled) = oneshot::channel();
    *job = Some(spawn_job(Some(cancel), move || {
        client
            .poll(&url, &token, &ids, since.as_deref(), cancelled)
            .transpose()
    }));
}

/// Friend snapshots and mutations run to completion once sent. Cancellation
/// only suppresses publication of their result on an account change.
pub(crate) fn start_job<T: Send + 'static>(
    client: PresenceClient,
    request: impl FnOnce(reqwest::blocking::Client) -> Result<T, PresenceError> + Send + 'static,
) -> PresenceJob<T> {
    spawn_job(None, move || Some(client.client().and_then(request)))
}

fn spawn_job<T: Send + 'static>(
    cancel_poll: Option<oneshot::Sender<()>>,
    request: impl FnOnce() -> Option<Result<T, PresenceError>> + Send + 'static,
) -> PresenceJob<T> {
    let cancel = Arc::new(AtomicBool::new(false));
    let worker_cancel = Arc::clone(&cancel);
    let (sender, receiver) = mpsc::channel();
    let worker = std::thread::spawn(move || {
        if worker_cancel.load(Ordering::Acquire) {
            return;
        }
        let Some(result) = request() else {
            return;
        };
        if worker_cancel.load(Ordering::Acquire) {
            return;
        }
        let _ = sender.send(result);
    });
    PresenceJob {
        cancel,
        cancel_poll,
        cancelled_at: None,
        receiver,
        worker: Some(worker),
    }
}

/// Why a poll failed, when the difference changes what the user should do.
#[derive(Debug, Clone, PartialEq, Hash)]
pub(crate) enum PresenceError {
    /// The relay answered, and does not know this session.
    ///
    /// Its sessions are in memory, so every relay restart produces this for
    /// everyone at once. Worth its own variant because the fix is a specific
    /// action -- sign in again -- and reporting it as a network failure sends
    /// the user looking at their connection instead.
    SignedOut,
    /// The relay predates what was asked of it.
    Outdated,
    /// The relay answered and would not do it: its status and its own words.
    Refused(u16, String),
    /// Anything else: no route, TLS, timeout, a 500, malformed JSON.
    Unreachable(String),
}

impl PresenceError {
    /// A failed request, for the log: every cause, without the URL. "error
    /// sending request" alone says nothing, and the URL lists friend ids.
    pub(crate) fn transport(error: reqwest::Error) -> Self {
        Self::Unreachable(format!("{:#}", anyhow::Error::from(error.without_url())))
    }
}

impl std::fmt::Display for PresenceError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            PresenceError::SignedOut => write!(f, "the relay no longer knows this session"),
            PresenceError::Outdated => write!(f, "the relay needs an update"),
            PresenceError::Refused(status, detail) => write!(f, "{status}: {detail}"),
            PresenceError::Unreachable(detail) => write!(f, "{detail}"),
        }
    }
}

async fn fetch(
    client: &reqwest::Client,
    url: &str,
    token: &str,
    ids: &[String],
    since: Option<&str>,
) -> Result<Snapshot, PresenceError> {
    let mut request = client
        .get(url)
        .query(&[("ids", ids.join(","))])
        .query(&[("wait", "20"), ("watching", "true")]);
    if let Some(since) = since.filter(|revision| !revision.is_empty()) {
        request = request.query(&[("since", since)]);
    }
    let response = request
        .bearer_auth(token)
        .send()
        .await
        .map_err(PresenceError::transport)?;

    // Checked before `error_for_status`, which flattens every HTTP failure into
    // one message and loses the only distinction the user can act on.
    if response.status() == reqwest::StatusCode::UNAUTHORIZED {
        return Err(PresenceError::SignedOut);
    }
    let mut response = response
        .error_for_status()
        .map_err(PresenceError::transport)?;

    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(PresenceError::transport)? {
        if chunk.len() > RESPONSE_MAX_BYTES - body.len() {
            return Err(PresenceError::Unreachable(
                "presence response is too large".into(),
            ));
        }
        body.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&body).map_err(|error| PresenceError::Unreachable(error.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn successive_presence_polls_reuse_their_http_connection() {
        // Creating a Client inside fetch discarded the connection pool after
        // every 15-second poll, despite the relay origin being unchanged.
        let server = crate::background::tests::HttpServer::new(vec![
            (200, br#"{"friends":[]}"#.to_vec()),
            (200, br#"{"friends":[]}"#.to_vec()),
        ]);
        let friends = vec![Friend {
            id: "42".into(),
            name: "Friend".into(),
            avatar_url: None,
        }];
        let mut job = None;
        let client = PresenceClient::default();
        for token in ["first-session", "second-session"] {
            start(
                &mut job,
                client.clone(),
                server.url("/presence"),
                token.into(),
                &friends,
                None,
            );
            job.as_ref()
                .unwrap()
                .receiver
                .recv_timeout(Duration::from_secs(3))
                .unwrap()
                .unwrap();
            job.take().unwrap().join();
        }
        let requests = server.finish();
        assert_eq!(
            requests[0].0, requests[1].0,
            "each poll created a fresh connection"
        );
        assert!(requests[0]
            .1
            .starts_with("GET /presence?ids=42&wait=20&watching=true "));
        assert!(requests[0]
            .1
            .to_ascii_lowercase()
            .contains("authorization: bearer first-session"));
        assert!(requests[1]
            .1
            .to_ascii_lowercase()
            .contains("authorization: bearer second-session"));
    }

    #[test]
    fn signout_rejects_presence_that_was_already_queued() {
        // A result sent just before cancellation must not repopulate the UI
        // with another account's presence after signout.
        let server = crate::background::tests::HttpServer::new(vec![(
            200,
            br#"{"friends":[{"id":"42","state":"live","code":"ABC-234"}]}"#.to_vec(),
        )]);
        let friends = vec![Friend {
            id: "42".into(),
            name: "Friend".into(),
            avatar_url: None,
        }];
        let mut job = None;
        start(
            &mut job,
            PresenceClient::default(),
            server.url("/presence"),
            "secret".into(),
            &friends,
            None,
        );
        let job = job.as_mut().unwrap();
        job.join();
        job.cancel();
        assert!(job.take_result().is_none());
        assert_eq!(server.finish().len(), 1);
    }

    #[test]
    fn dropping_a_long_poll_closes_a_held_response_before_the_relay_replies() {
        use std::io::{BufRead, BufReader, Read, Write};
        use std::net::TcpListener;

        // A signed-in client used to wait for the full blocking request during
        // tray Quit. The relay sends only a partial body and waits for EOF;
        // dropping the poll must close the socket while the client is still live.
        let timeout = Duration::from_secs(3);
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/presence", listener.local_addr().unwrap());
        listener.set_nonblocking(true).unwrap();
        let (held_tx, held_rx) = mpsc::channel();
        std::thread::scope(|scope| {
            let relay =
                scope.spawn(move || {
                    let deadline = Instant::now() + timeout;
                    let stream = loop {
                        match listener.accept() {
                            Ok((stream, _)) => break stream,
                            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                                assert!(Instant::now() < deadline, "poll never connected");
                                std::thread::sleep(Duration::from_millis(1));
                            }
                            Err(error) => panic!("accept: {error}"),
                        }
                    };
                    stream.set_nonblocking(false).unwrap();
                    stream.set_read_timeout(Some(timeout)).unwrap();
                    stream.set_write_timeout(Some(timeout)).unwrap();
                    let mut stream = BufReader::new(stream);
                    let mut line = String::new();
                    stream.read_line(&mut line).unwrap();
                    assert!(line.starts_with("GET /presence?ids=42&wait=20&watching=true "));
                    while line != "\r\n" {
                        line.clear();
                        assert_ne!(stream.read_line(&mut line).unwrap(), 0);
                    }
                    stream.get_mut().write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Length: 14\r\nConnection: keep-alive\r\n\r\n{",
                ).unwrap();
                    held_tx.send(()).unwrap();
                    // Either a FIN or a reset is fine: no response can still arrive.
                    match stream.read(&mut [0]) {
                        Ok(0) => true,
                        Err(error)
                            if matches!(
                                error.kind(),
                                std::io::ErrorKind::ConnectionReset
                                    | std::io::ErrorKind::ConnectionAborted
                            ) =>
                        {
                            true
                        }
                        _ => false,
                    }
                });
            let client = PresenceClient::default();
            let mut job = None;
            start(
                &mut job,
                client.clone(),
                url,
                "secret".into(),
                &[Friend {
                    id: "42".into(),
                    name: "Friend".into(),
                    avatar_url: None,
                }],
                None,
            );
            held_rx.recv_timeout(timeout).unwrap();
            drop(job);
            assert!(
                relay.join().unwrap(),
                "relay had to time out before the poll stopped"
            );
            drop(client);
        });
    }

    #[test]
    fn the_presence_scheduler_retains_a_cancelled_worker_until_it_is_reaped() {
        let cancel = Arc::new(AtomicBool::new(false));
        let (release_tx, release_rx) = mpsc::channel();
        let (sender, receiver) = mpsc::channel();
        let worker = std::thread::spawn(move || {
            let _ = release_rx.recv_timeout(Duration::from_secs(3));
            let _ = sender.send(Ok(Snapshot {
                friends: Vec::new(),
                revision: None,
            }));
        });
        let mut job = Some(PresenceJob {
            cancel: Arc::clone(&cancel),
            cancel_poll: None,
            cancelled_at: None,
            receiver,
            worker: Some(worker),
        });
        job.as_mut().unwrap().cancel();
        start(
            &mut job,
            PresenceClient::default(),
            "http://127.0.0.1:1/presence".into(),
            "new".into(),
            &[Friend {
                id: "42".into(),
                name: "Friend".into(),
                avatar_url: None,
            }],
            None,
        );
        assert!(Arc::ptr_eq(&job.as_ref().unwrap().cancel, &cancel));
        assert!(!job.as_ref().unwrap().is_finished());
        release_tx.send(()).unwrap();
        job.as_mut().unwrap().join();
        assert!(job.as_ref().unwrap().take_result().is_none());
    }

    #[test]
    fn presence_http_errors_and_response_limits_survive_client_reuse() {
        // Reusing transport must not flatten the actionable 401 distinction,
        // or remove the existing bounded JSON reader.
        let server = crate::background::tests::HttpServer::new(vec![
            (401, Vec::new()),
            (503, Vec::new()),
            (200, vec![b'x'; RESPONSE_MAX_BYTES + 1]),
        ]);
        let client = PresenceClient::default();
        let url = server.url("/presence");
        let request = || {
            let (_cancel, cancelled) = oneshot::channel();
            client.poll(&url, "secret", &[], None, cancelled)
        };
        assert_eq!(request(), Err(PresenceError::SignedOut));
        // The URL is left out: this text is logged, and it lists friend ids.
        assert!(matches!(
            request(),
            Err(PresenceError::Unreachable(detail))
                if detail.contains("503") && !detail.contains("127.0.0.1")
        ));
        assert_eq!(
            request(),
            Err(PresenceError::Unreachable(
                "presence response is too large".into()
            ))
        );
        assert_eq!(server.finish().len(), 3);
    }

    #[test]
    fn revision_aware_polls_send_since_but_legacy_omits_it() {
        let server = crate::background::tests::HttpServer::new(vec![
            (200, br#"{"friends":[],"revision":"0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef"}"#.to_vec()),
            (200, br#"{"friends":[]}"#.to_vec()),
        ]);
        let friends = vec![Friend {
            id: "42".into(),
            name: "Friend".into(),
            avatar_url: None,
        }];
        let mut job = None;
        start(
            &mut job,
            PresenceClient::default(),
            server.url("/presence"),
            "secret".into(),
            &friends,
            Some("0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef"),
        );
        job.take().unwrap().join();
        start(
            &mut job,
            PresenceClient::default(),
            server.url("/presence"),
            "secret".into(),
            &friends,
            None,
        );
        job.take().unwrap().join();

        let requests = server.finish();
        assert!(requests[0]
            .1
            .starts_with("GET /presence?ids=42&wait=20&watching=true&since=0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef "));
        assert!(requests[1]
            .1
            .starts_with("GET /presence?ids=42&wait=20&watching=true "));
    }

    /// `ORANGE_SERVER` and the shipped default are both WebSocket URLs ending
    /// in `/ws`. Building the HTTP origin by hand in two places is how they
    /// drift, so this pins the one derivation.
    #[test]
    fn presence_url_follows_the_configured_signalling_origin() {
        assert_eq!(
            presence_url("wss://relay.example.com/ws").as_deref(),
            Some("https://relay.example.com/presence")
        );
        assert_eq!(
            presence_url("ws://127.0.0.1:9000/ws").as_deref(),
            Some("http://127.0.0.1:9000/presence")
        );
        assert_eq!(presence_url("https://relay.example.com/ws"), None);
        assert_eq!(presence_url("relay.example.com"), None);
        assert_eq!(presence_url("ws:///ws"), None);
    }

    /// The client pairs answers to rows by id. Decoding has to survive the relay
    /// returning them in an order the client did not ask for, has to keep `full`
    /// distinct from `live` or a full room renders as joinable, and has to
    /// tolerate a profile being absent for an offline friend.
    #[test]
    fn presence_body_decodes_every_state_and_an_optional_profile() {
        let body: Snapshot = serde_json::from_str(
            r#"{"friends":[
                {"id":"a","state":"offline"},
                {"id":"b","name":"Bee","avatar_url":"https://cdn/b.png","state":"live","code":"ABC-234"},
                {"id":"c","state":"full"},
                {"id":"d","state":"watching"}
            ]}"#,
        )
        .unwrap();

        assert_eq!(
            body.friends,
            vec![
                Entry {
                    id: "a".into(),
                    name: None,
                    avatar_url: None,
                    presence: Presence::Offline
                },
                Entry {
                    id: "b".into(),
                    name: Some("Bee".into()),
                    avatar_url: Some("https://cdn/b.png".into()),
                    presence: Presence::Live {
                        code: "ABC-234".into()
                    }
                },
                Entry {
                    id: "c".into(),
                    name: None,
                    avatar_url: None,
                    presence: Presence::Full
                },
                Entry {
                    id: "d".into(),
                    name: None,
                    avatar_url: None,
                    presence: Presence::Watching
                },
            ]
        );
        assert_eq!(body.revision, None);
        let revision = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
        let with_revision: Snapshot =
            serde_json::from_str(&format!("{{\"friends\":[],\"revision\":\"{revision}\"}}"))
                .unwrap();
        assert_eq!(with_revision.revision.as_deref(), Some(revision));
    }

    /// A relay that has forgotten this session answers 401, and the fix is a
    /// specific action the user can take. Folding it into the generic HTTP
    /// error produced "Could not reach the relay" over a raw URL: it described
    /// a network fault that had not happened and named no remedy. Every relay
    /// deploy shows this to everyone at once, because sessions are in memory.
    #[test]
    fn a_forgotten_session_is_reported_as_signed_out_not_as_a_network_fault() {
        assert_eq!(
            PresenceError::SignedOut.to_string(),
            "the relay no longer knows this session"
        );
        // Anything else keeps its detail, which is the only useful thing to
        // show when the cause really is the network.
        assert_eq!(
            PresenceError::Unreachable("dns error".into()).to_string(),
            "dns error"
        );
        assert_ne!(
            PresenceError::SignedOut,
            PresenceError::Unreachable("401 Unauthorized".into())
        );
    }
}
