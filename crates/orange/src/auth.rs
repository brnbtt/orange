//! Desktop side of Discord login.
//!
//! The app never handles Discord's `client_secret`; it asks the relay to start
//! a login, opens the browser, then polls until the relay reports a session.
//! Polling avoids needing a fixed loopback port for the OAuth redirect, which
//! Discord's exact-match redirect rule would otherwise force on us.

use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// Gives up if the browser leg is never completed.
const LOGIN_TIMEOUT: Duration = Duration::from_secs(5 * 60);
/// `LOGIN_TIMEOUT` is only checked between requests, so a relay that accepts a
/// connection and never answers would otherwise hold the login open for good.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(15);

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Session {
    pub token: String,
    pub id: String,
    pub name: String,
    pub avatar_url: Option<String>,
}

fn session_path() -> Result<PathBuf> {
    let dir = std::env::var("APPDATA").context("APPDATA is not set")?;
    Ok(PathBuf::from(dir).join("orange").join("session.json"))
}

pub fn load_session() -> Result<Option<Session>> {
    load_session_from(&session_path()?)
}

fn load_session_from(path: &Path) -> Result<Option<Session>> {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => {
            return Err(error).with_context(|| format!("read session {}", path.display()));
        }
    };
    serde_json::from_str(&text)
        .map(Some)
        .with_context(|| format!("parse session {}", path.display()))
}

pub fn save_session(session: &Session) -> Result<()> {
    save_session_to(&session_path()?, session)
}

fn save_session_to(path: &Path, session: &Session) -> Result<()> {
    let parent = path.parent().context("session path has no parent")?;
    std::fs::create_dir_all(parent)
        .with_context(|| format!("create session directory {}", parent.display()))?;
    let mut temporary = tempfile::NamedTempFile::new_in(parent)
        .with_context(|| format!("create temporary session file in {}", parent.display()))?;
    serde_json::to_writer_pretty(&mut temporary, session)
        .context("write temporary session file")?;
    temporary
        .as_file()
        .sync_all()
        .context("sync temporary session file")?;
    temporary
        .persist(path)
        .with_context(|| format!("replace session {}", path.display()))?;
    Ok(())
}

pub fn clear_session() -> Result<()> {
    clear_session_at(&session_path()?)
}

fn clear_session_at(path: &Path) -> Result<()> {
    match std::fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error).with_context(|| format!("remove session {}", path.display())),
    }
}

/// Turn a WebSocket relay URL into its HTTP origin, so one `--server` value
/// configures both the signalling socket and the auth endpoints.
pub fn http_base(server: &str) -> String {
    let base = server
        .trim_end_matches('/')
        .trim_end_matches("/ws")
        .to_string();
    if let Some(rest) = base.strip_prefix("wss://") {
        format!("https://{rest}")
    } else if let Some(rest) = base.strip_prefix("ws://") {
        format!("http://{rest}")
    } else {
        base
    }
}

#[derive(Deserialize)]
struct StartResponse {
    url: String,
    state: String,
}

#[derive(Deserialize)]
#[serde(tag = "status", rename_all = "lowercase")]
enum PollBody {
    Waiting,
    Ready {
        session: String,
        id: String,
        name: String,
        avatar_url: Option<String>,
    },
    Failed {
        message: String,
    },
    Unknown,
}

/// Ask once how the login is going. `None` means the relay could not answer
/// right now, which must not end a login the person is still completing.
async fn poll_login(http: &reqwest::Client, base: &str, state: &str) -> Result<Option<PollBody>> {
    let response = match http
        .get(format!("{base}/auth/poll"))
        .query(&[("state", state)])
        .send()
        .await
    {
        // The ingress in front of the relay answers 502-504 with a page of its
        // own while a replica is unavailable. That is not a login result.
        Ok(response) if response.status().is_server_error() => return Ok(None),
        Ok(response) => response,
        Err(_) => return Ok(None),
    };
    Ok(Some(response.json().await?))
}

/// Run the whole login: ask the relay, open the browser, wait for the result.
pub async fn login(server: &str) -> Result<Session> {
    let base = http_base(server);
    let http = reqwest::Client::builder()
        .timeout(REQUEST_TIMEOUT)
        .build()
        .context("could not prepare the login request")?;

    let start: StartResponse = http
        .get(format!("{base}/auth/start"))
        .send()
        .await
        .context("could not reach the relay")?
        .error_for_status()
        .context("the relay does not have Discord login configured")?
        .json()
        .await?;

    println!("Opening your browser to sign in with Discord...");
    if let Err(err) = open_in_browser(&start.url) {
        println!(
            "Could not open a browser ({err}). Visit this URL:\n{}",
            start.url
        );
    }

    let began = Instant::now();
    loop {
        if began.elapsed() > LOGIN_TIMEOUT {
            bail!("login timed out");
        }
        tokio::time::sleep(Duration::from_secs(1)).await;

        let Some(body) = poll_login(&http, &base, &start.state).await? else {
            continue;
        };

        match body {
            PollBody::Waiting => continue,
            PollBody::Ready {
                session,
                id,
                name,
                avatar_url,
            } => {
                let session = Session {
                    token: session,
                    id,
                    name,
                    avatar_url,
                };
                save_session(&session)?;
                return Ok(session);
            }
            PollBody::Failed { message } => bail!("{message}"),
            PollBody::Unknown => bail!("login attempt expired"),
        }
    }
}

/// Open a URL in the default browser.
///
/// Deliberately not `cmd /C start`: OAuth URLs are full of `&`, which cmd
/// treats as a command separator, so the URL gets chopped into fragments and
/// the browser never opens. `ShellExecuteW` takes the string as-is.
fn open_in_browser(url: &str) -> Result<()> {
    use windows::core::{HSTRING, PCWSTR};
    use windows::Win32::UI::Shell::ShellExecuteW;
    use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

    let operation = HSTRING::from("open");
    let target = HSTRING::from(url);
    let result = unsafe {
        ShellExecuteW(
            None,
            PCWSTR(operation.as_ptr()),
            PCWSTR(target.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        )
    };
    // ShellExecute returns a value <= 32 on failure.
    if result.0 as isize <= 32 {
        bail!(
            "the shell refused to open a browser (code {})",
            result.0 as isize
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn session() -> Session {
        Session {
            token: "secret".into(),
            id: "123".into(),
            name: "Orange User".into(),
            avatar_url: Some("https://example.com/avatar.png".into()),
        }
    }

    #[tokio::test]
    async fn an_unavailable_relay_does_not_end_a_login_in_progress() {
        // A 503 page from the ingress was parsed as the login result, so a
        // brief outage failed a sign-in the person was still completing.
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let relay = tokio::spawn(async move {
            for response in [
                "HTTP/1.1 503 Service Unavailable\r\nContent-Length: 4\r\nConnection: close\r\n\r\nbusy",
                "HTTP/1.1 200 OK\r\nContent-Length: 20\r\nConnection: close\r\n\r\n{\"status\":\"waiting\"}",
            ] {
                let (mut stream, _) = listener.accept().await.unwrap();
                let mut request = [0u8; 2048];
                let _ = stream.read(&mut request).await.unwrap();
                stream.write_all(response.as_bytes()).await.unwrap();
            }
        });
        let http = reqwest::Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(5))
            .build()
            .unwrap();

        assert!(poll_login(&http, &base, "state").await.unwrap().is_none());
        assert!(matches!(
            poll_login(&http, &base, "state").await.unwrap(),
            Some(PollBody::Waiting)
        ));
        relay.await.unwrap();
    }

    #[test]
    fn missing_session_is_absent() {
        let dir = tempfile::tempdir().unwrap();

        let loaded = load_session_from(&dir.path().join("session.json")).unwrap();

        assert!(loaded.is_none());
    }

    #[test]
    fn malformed_session_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("session.json");
        std::fs::write(&path, "not json").unwrap();

        let error = load_session_from(&path).unwrap_err();

        assert!(error.to_string().contains("parse session"));
    }

    #[test]
    fn atomic_save_replaces_existing_json_without_leaving_a_temporary_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("session.json");
        std::fs::write(&path, "old contents").unwrap();

        save_session_to(&path, &session()).unwrap();

        let json: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(json["token"], "secret");
        assert_eq!(json["id"], "123");
        assert_eq!(json["name"], "Orange User");
        assert_eq!(json["avatar_url"], "https://example.com/avatar.png");
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[test]
    fn clearing_a_missing_session_succeeds() {
        let dir = tempfile::tempdir().unwrap();

        clear_session_at(&dir.path().join("session.json")).unwrap();
    }

    #[test]
    fn clearing_an_existing_session_removes_it() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("session.json");
        std::fs::write(&path, "session").unwrap();

        clear_session_at(&path).unwrap();

        assert!(!path.exists());
    }
}
