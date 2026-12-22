//! Tests for [`super`], kept out of `relay.rs` so the room and routing rules and the
//! cases that pin it down can be read separately.

use super::*;
use crate::client::DropSignal;
use futures_util::{SinkExt, StreamExt};
use serde_json::Value;
use std::time::Duration;

#[tokio::test]
async fn authenticated_host_fetch_supplies_only_host_pixels_to_roster_viewers() {
    use axum::{extract::ws::WebSocketUpgrade, routing::get, Router};
    use image::ImageEncoder;
    use tokio::sync::oneshot;

    // Both authenticated accounts have valid but different Discord URLs. The
    // downloader is replaced with controlled PNG responses, after URL checking;
    // the fetch concurrency/timeout, PNG normalizer, peer loop and WebSocket
    // routing run. The separate download tests cover HTTP body limits.
    let host_url =
        "https://cdn.discordapp.com/avatars/100/0123456789abcdef0123456789abcdef.png?size=64";
    let viewer_url =
        "https://cdn.discordapp.com/avatars/200/fedcba9876543210fedcba9876543210.png?size=64";
    let auth = auth::Auth::new(None);
    for (token, id, name, url) in [
        ("host-token", "100", "Host", host_url),
        ("viewer-token", "200", "Viewer", viewer_url),
    ] {
        auth.insert_session_for_test(
            token,
            Identity {
                id: id.into(),
                name: name.into(),
                avatar_url: Some(url.into()),
            },
        )
        .await;
    }
    let rooms = Rooms::default();
    let rooms_for_test = rooms.clone();
    let (requests, mut fetches) =
        mpsc::unbounded_channel::<(reqwest::Url, oneshot::Sender<Vec<u8>>)>();
    let app = Router::new().route(
        "/ws",
        get(move |ws: WebSocketUpgrade| {
            let (rooms, auth, requests) = (rooms.clone(), auth.clone(), requests.clone());
            async move {
                ws.max_message_size(64 * 1024)
                    .on_upgrade(move |socket| async move {
                        let fetch = move |url| {
                            let requests = requests.clone();
                            avatar::fetch_with_download(url, move |url| async move {
                                let (send, receive) = oneshot::channel();
                                requests.send((url, send)).ok()?;
                                receive.await.ok()
                            })
                        };
                        // Closing a test client can reset the socket during the
                        // relay writer shutdown; production treats it as a disconnect.
                        let _ = handle_peer_with(socket, rooms, auth, None, KEEPALIVE, fetch).await;
                    })
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("ws://{}/ws", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

    async fn authenticate(client: &mut crate::SignalClient, token: &str) {
        client
            .outgoing
            .send(Signal::Authenticate {
                session: token.into(),
            })
            .unwrap();
        assert!(matches!(
            receive_client_signal(client).await,
            Signal::Authenticated { .. }
        ));
    }
    async fn join(url: &str, code: &str, token: Option<&str>, roster: bool) -> crate::SignalClient {
        let mut client = crate::connect(url).await.unwrap();
        if let Some(token) = token {
            authenticate(&mut client, token).await;
        }
        client
            .outgoing
            .send(Signal::Join {
                code: code.into(),
                watch_roster: roster,
            })
            .unwrap();
        let Signal::StreamInfo {
            host_id, host_name, ..
        } = receive_client_signal(&mut client).await
        else {
            panic!("expected stream info");
        };
        assert_eq!(host_id.as_deref(), Some("100"));
        assert_eq!(host_name.as_deref(), Some("Host"));
        client
    }
    async fn roster(client: &mut crate::SignalClient) -> WatchRoster {
        let Signal::WatchRoster { roster } = receive_client_signal(client).await else {
            panic!("expected roster");
        };
        roster
    }
    fn png(pixel: [u8; 4], side: u32) -> Vec<u8> {
        let mut bytes = Vec::new();
        image::codecs::png::PngEncoder::new(&mut bytes)
            .write_image(
                &pixel.repeat((side * side) as usize),
                side,
                side,
                image::ExtendedColorType::Rgba8,
            )
            .unwrap();
        bytes
    }
    fn pixels_match(encoded: &str, pixel: [u8; 4]) -> bool {
        crate::decode_watch_avatar(encoded)
            .unwrap()
            .as_chunks::<4>()
            .0
            .iter()
            .all(|actual| *actual == pixel)
    }

    let mut host = crate::connect(&url).await.unwrap();
    authenticate(&mut host, "host-token").await;
    host.outgoing
        .send(Signal::Host { visible_to: vec![] })
        .unwrap();
    let Signal::Hosting { code, .. } = receive_client_signal(&mut host).await else {
        panic!("expected room");
    };
    let (requested_host, complete_host) =
        tokio::time::timeout(Duration::from_secs(2), fetches.recv())
            .await
            .unwrap()
            .unwrap();
    // The joining screen draws the host larger than any co-viewer.
    assert_eq!(
        requested_host.as_str(),
        host_url.replace("size=64", "size=128")
    );

    let mut viewer = join(&url, &code, Some("viewer-token"), true).await;
    let initial_viewer_roster = roster(&mut viewer).await;
    assert!(initial_viewer_roster.host_portrait.is_none());
    assert!(initial_viewer_roster.sharing_profile);
    assert!(matches!(
        receive_client_signal(&mut host).await,
        Signal::ViewerJoined { .. }
    ));
    let mut legacy = join(&url, &code, None, false).await;
    let Signal::ViewerJoined {
        peer: legacy_peer, ..
    } = receive_client_signal(&mut host).await
    else {
        panic!("expected legacy viewer");
    };
    assert!(rooms_for_test.lock().await[&code].viewers[&legacy_peer]
        .roster
        .is_none());
    assert_eq!(roster(&mut viewer).await.others.len(), 1);
    let mut observer = join(&url, &code, None, true).await;
    let before = roster(&mut observer).await;
    assert_eq!(before.others.len(), 2);
    let profile = before
        .others
        .iter()
        .flatten()
        .find(|profile| profile.name == "Viewer")
        .unwrap();
    assert!(profile.avatar.is_none());
    assert_eq!(roster(&mut viewer).await.others.len(), 2);
    assert!(matches!(
        receive_client_signal(&mut host).await,
        Signal::ViewerJoined { .. }
    ));
    let (requested_viewer, complete_viewer) =
        tokio::time::timeout(Duration::from_secs(2), fetches.recv())
            .await
            .unwrap()
            .unwrap();
    assert_eq!(requested_viewer.as_str(), viewer_url);
    let host_pixel = [201, 30, 17, 255];
    let viewer_pixel = [12, 208, 77, 255];
    complete_viewer.send(png(viewer_pixel, 64)).unwrap();
    let observed = roster(&mut observer).await;
    let profile = observed
        .others
        .iter()
        .flatten()
        .find(|profile| profile.name == "Viewer")
        .unwrap();
    assert!(pixels_match(
        profile.avatar.as_deref().unwrap(),
        viewer_pixel
    ));
    assert!(observed.host_portrait.is_none());

    complete_host.send(png(host_pixel, 128)).unwrap();
    for received in [roster(&mut viewer).await, roster(&mut observer).await] {
        let portrait = received.host_portrait.as_deref().unwrap();
        assert!(pixels_match(portrait, host_pixel));
        assert!(!pixels_match(portrait, viewer_pixel));
        let large = crate::decode_host_portrait(received.host_portrait_large.as_deref().unwrap());
        assert!(large
            .unwrap()
            .as_chunks::<4>()
            .0
            .iter()
            .all(|actual| *actual == host_pixel));
    }
    // A non-roster viewer is not sent the portrait update. The SDP marker also
    // confirms its socket is still alive after the host fetch completed.
    assert!(
        tokio::time::timeout(Duration::from_millis(150), legacy.incoming.recv())
            .await
            .is_err()
    );
    host.outgoing
        .send(Signal::Sdp {
            peer: legacy_peer,
            kind: "offer".into(),
            sdp: "marker".into(),
        })
        .unwrap();
    assert!(
        matches!(receive_client_signal(&mut legacy).await, Signal::Sdp { sdp, .. } if sdp == "marker")
    );
    assert!(
        tokio::time::timeout(Duration::from_millis(150), legacy.incoming.recv())
            .await
            .is_err()
    );
    assert!(fetches.try_recv().is_err());
    observer.close().await;
    legacy.close().await;
    viewer.close().await;
    host.close().await;
    server.abort();
}

#[tokio::test]
async fn watching_receives_the_host_portrait_not_the_viewers_profile() {
    // StreamInfo identifies the authenticated host; a later normalized host
    // portrait must reach that same room without waiting for media negotiation.
    let rooms = Rooms::default();
    let auth = auth::Auth::new(None);
    for (token, id, name) in [
        ("host-token", "100", "Host"),
        ("viewer-token", "200", "Viewer"),
    ] {
        auth.insert_session_for_test(
            token,
            Identity {
                id: id.into(),
                name: name.into(),
                avatar_url: None,
            },
        )
        .await;
    }
    let app = server::router(server::AppState {
        rooms: rooms.clone(),
        auth,
        social: crate::social::Social::new(None),
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("ws://{}/ws", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let mut host = crate::connect(&url).await.unwrap();
    host.outgoing
        .send(Signal::Authenticate {
            session: "host-token".into(),
        })
        .unwrap();
    assert!(matches!(
        receive_client_signal(&mut host).await,
        Signal::Authenticated { .. }
    ));
    host.outgoing
        .send(Signal::Host { visible_to: vec![] })
        .unwrap();
    let Signal::Hosting { code, .. } = receive_client_signal(&mut host).await else {
        panic!("expected room")
    };

    let mut viewer = crate::connect(&url).await.unwrap();
    viewer
        .outgoing
        .send(Signal::Authenticate {
            session: "viewer-token".into(),
        })
        .unwrap();
    assert!(matches!(
        receive_client_signal(&mut viewer).await,
        Signal::Authenticated { .. }
    ));
    viewer
        .outgoing
        .send(Signal::Join {
            code: code.clone(),
            watch_roster: true,
        })
        .unwrap();
    let Signal::StreamInfo {
        host_id, host_name, ..
    } = receive_client_signal(&mut viewer).await
    else {
        panic!("expected stream info")
    };
    assert_eq!(host_id.as_deref(), Some("100"));
    assert_eq!(host_name.as_deref(), Some("Host"));
    let Signal::WatchRoster { roster } = receive_client_signal(&mut viewer).await else {
        panic!("expected roster")
    };
    assert!(roster.host_portrait.is_none());

    {
        let mut table = rooms.lock().await;
        let room = table.get_mut(&code).unwrap();
        let owner = room.host.clone().unwrap();
        room.set_host_portrait(
            &owner,
            avatar::Portrait {
                small: "/".repeat(3072),
                large: None,
            },
        );
    }
    let Signal::WatchRoster { roster } = receive_client_signal(&mut viewer).await else {
        panic!("expected portrait update")
    };
    assert_eq!(
        roster.host_portrait.as_deref(),
        Some("/".repeat(3072).as_str())
    );
    assert!(roster.others.is_empty());
    viewer.close().await;
    host.close().await;
    server.abort();
}

#[test]
fn hosting_collision_preserves_live_room_and_uses_next_code() {
    let (messages, _rx) = mpsc::channel(1);
    let (disconnect, _disconnect_rx) = tokio::sync::watch::channel(false);
    let mut rooms = HashMap::from([(
        "ABC-234".to_string(),
        Room {
            host: Some(Tx {
                messages,
                disconnect,
            }),
            host_name: Some("existing host".into()),
            diagnostic_session: "existing session".into(),
            viewers: HashMap::new(),
            ..Room::default()
        },
    )]);
    let mut codes = ["ABC-234", "XYZ-789"].into_iter();

    let code = insert_room_with_code(&mut rooms, Room::default(), || {
        codes.next().expect("code generator exhausted").to_string()
    });

    assert_eq!(code, "XYZ-789");
    assert_eq!(rooms.len(), 2);
    let existing = rooms.get("ABC-234").expect("existing room was removed");
    assert!(existing.host.is_some());
    assert_eq!(existing.host_name.as_deref(), Some("existing host"));
    assert_eq!(existing.diagnostic_session, "existing session");
    assert!(rooms.contains_key("XYZ-789"));
}

#[test]
fn relay_outbound_queue_is_bounded() {
    let (messages, _rx) = mpsc::channel(OUTBOUND_QUEUE_CAPACITY);
    let (disconnect, disconnect_rx) = tokio::sync::watch::channel(false);
    let tx = Tx {
        messages,
        disconnect,
    };
    for _ in 0..OUTBOUND_QUEUE_CAPACITY {
        tx.try_send(Message::Text("signal".into())).unwrap();
    }
    assert!(matches!(
        tx.try_send(Message::Text("overflow".into())),
        Err(mpsc::error::TrySendError::Full(_))
    ));
    assert!(*disconnect_rx.borrow());
}

#[test]
fn inbound_budget_allows_256_messages_and_resets_at_ten_seconds() {
    let started = std::time::Instant::now();
    let mut budget = FixedWindow { started, count: 0 };

    for _ in 0..256 {
        assert!(budget.allow(started));
    }
    assert!(!budget.allow(started));
    assert!(budget.allow(started + Duration::from_secs(10)));
}

#[test]
fn host_forwarding_queue_errors_do_not_disconnect_host() {
    let (messages, _rx) = mpsc::channel(OUTBOUND_QUEUE_CAPACITY);
    for _ in 0..OUTBOUND_QUEUE_CAPACITY {
        messages.try_send(Message::Text("signal".into())).unwrap();
    }
    let (disconnect, disconnect_rx) = tokio::sync::watch::channel(false);
    let tx = Tx {
        messages,
        disconnect,
    };
    assert!(matches!(
        tx.try_send_to_host(Message::Text("overflow".into())),
        Err(mpsc::error::TrySendError::Full(_))
    ));
    assert!(!*disconnect_rx.borrow());

    let (messages, rx) = mpsc::channel(1);
    drop(rx);
    let (disconnect, disconnect_rx) = tokio::sync::watch::channel(false);
    let tx = Tx {
        messages,
        disconnect,
    };
    assert!(matches!(
        tx.try_send_to_host(Message::Text("closed".into())),
        Err(mpsc::error::TrySendError::Closed(_))
    ));
    assert!(!*disconnect_rx.borrow());
}

#[tokio::test]
async fn stopping_a_peer_drops_its_blocked_writer_task() {
    let (dropped_tx, dropped_rx) = tokio::sync::oneshot::channel();
    let writer = tokio::spawn(async move {
        let _signal = DropSignal(Some(dropped_tx));
        std::future::pending::<()>().await;
    });
    tokio::task::yield_now().await;

    stop_writer(writer).await;

    tokio::time::timeout(Duration::from_secs(1), dropped_rx)
        .await
        .expect("writer resources were not dropped")
        .expect("writer drop signal was lost");
}

#[tokio::test]
async fn repeated_host_command_cleans_the_original_room() {
    let rooms = Rooms::default();
    let app = server::router(server::AppState {
        rooms: rooms.clone(),
        auth: auth::Auth::new(None),
        social: crate::social::Social::new(None),
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let relay = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let url = format!("ws://{address}/ws");
    let (mut host, _) = tokio_tungstenite::connect_async(&url).await.unwrap();

    host.send(tokio_tungstenite::tungstenite::Message::Text(
        Signal::Host {
            visible_to: Vec::new(),
        }
        .to_json(),
    ))
    .await
    .unwrap();
    assert!(matches!(
        receive_signal(&mut host).await,
        Signal::Hosting { .. }
    ));
    host.send(tokio_tungstenite::tungstenite::Message::Text(
        Signal::Host {
            visible_to: Vec::new(),
        }
        .to_json(),
    ))
    .await
    .unwrap();
    let _ = tokio::time::timeout(Duration::from_secs(2), host.next()).await;

    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    while !rooms.lock().await.is_empty() && tokio::time::Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(rooms.lock().await.is_empty());
    relay.abort();
}

#[tokio::test]
async fn sixty_four_sequential_host_connections_leave_no_rooms() {
    let rooms = Rooms::default();
    let app = server::router(server::AppState {
        rooms: rooms.clone(),
        auth: auth::Auth::new(None),
        social: crate::social::Social::new(None),
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let relay = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let url = format!("ws://{address}/ws");

    tokio::time::timeout(Duration::from_secs(10), async {
        for cycle in 0..64 {
            let (mut host, _) = tokio_tungstenite::connect_async(&url).await.unwrap();
            host.send(tokio_tungstenite::tungstenite::Message::Text(
                Signal::Host {
                    visible_to: Vec::new(),
                }
                .to_json(),
            ))
            .await
            .unwrap();
            assert!(matches!(
                receive_signal(&mut host).await,
                Signal::Hosting { .. }
            ));
            host.close(None).await.unwrap();

            while !rooms.lock().await.is_empty() {
                tokio::task::yield_now().await;
            }
            assert!(
                rooms.lock().await.is_empty(),
                "room remained after cycle {cycle}"
            );
        }
    })
    .await
    .expect("64 host create/close cycles timed out");

    assert!(rooms.lock().await.is_empty());
    relay.abort();
}

async fn receive_signal(
    socket: &mut tokio_tungstenite::WebSocketStream<
        tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
    >,
) -> Signal {
    loop {
        let message = tokio::time::timeout(Duration::from_secs(2), socket.next())
            .await
            .expect("timed out waiting for relay")
            .expect("relay closed unexpectedly")
            .expect("websocket read failed");
        if let tokio_tungstenite::tungstenite::Message::Text(text) = message {
            return serde_json::from_str(&text).expect("relay sent malformed signal");
        }
    }
}

async fn accepted_friendship_server() -> (
    tokio::task::JoinHandle<()>,
    reqwest::Client,
    String,
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>,
) {
    let auth = auth::Auth::new(None);
    for id in ["1", "2", "3"] {
        auth.insert_session_for_test(
            id,
            Identity {
                id: id.into(),
                name: format!("User {id}"),
                avatar_url: None,
            },
        )
        .await;
    }
    let app = server::router(server::AppState {
        rooms: Rooms::default(),
        auth,
        social: crate::social::Social::new(None),
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let relay = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let base = format!("http://{address}");
    let http = reqwest::Client::new();

    for id in ["1", "2"] {
        assert!(http
            .get(format!("{base}/friends"))
            .bearer_auth(id)
            .send()
            .await
            .unwrap()
            .status()
            .is_success());
    }
    let request = http
        .post(format!("{base}/friends"))
        .bearer_auth("2")
        .json(&serde_json::json!({"action":"request","target_id":"1"}))
        .send()
        .await
        .unwrap();
    assert_eq!(request.status(), reqwest::StatusCode::NO_CONTENT);
    let inbox: Value = http
        .get(format!("{base}/friends"))
        .bearer_auth("1")
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let revision = inbox["incoming"][0]["revision"]
        .as_str()
        .unwrap()
        .to_string();
    let accepted = http
        .post(format!("{base}/friends"))
        .bearer_auth("1")
        .json(&serde_json::json!({"action":"accept","target_id":"2","revision":revision}))
        .send()
        .await
        .unwrap();
    assert_eq!(accepted.status(), reqwest::StatusCode::NO_CONTENT);

    let (mut host, _) = tokio_tungstenite::connect_async(format!("ws://{address}/ws"))
        .await
        .unwrap();
    host.send(tokio_tungstenite::tungstenite::Message::Text(
        Signal::Authenticate {
            session: "1".into(),
        }
        .to_json(),
    ))
    .await
    .unwrap();
    receive_signal(&mut host).await;

    (relay, http, base, host)
}

async fn presence_json(http: &reqwest::Client, url: String, bearer: &str) -> Value {
    http.get(url)
        .bearer_auth(bearer)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap()
}

#[tokio::test]
async fn viewer_rate_limit_counts_only_text_and_cleans_up_its_role() {
    let rooms = Rooms::default();
    let app = server::router(server::AppState {
        rooms: rooms.clone(),
        auth: auth::Auth::new(None),
        social: crate::social::Social::new(None),
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let relay = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let url = format!("ws://{address}/ws");

    let (mut host, _) = tokio_tungstenite::connect_async(&url).await.unwrap();
    host.send(tokio_tungstenite::tungstenite::Message::Text(
        Signal::Host {
            visible_to: Vec::new(),
        }
        .to_json(),
    ))
    .await
    .expect("failed to send host command");
    let Signal::Hosting { code, .. } = receive_signal(&mut host).await else {
        panic!("host did not receive a room code");
    };

    let (mut viewer, _) = tokio_tungstenite::connect_async(&url).await.unwrap();
    viewer
        .send(tokio_tungstenite::tungstenite::Message::Text(
            Signal::Join {
                code: code.clone(),
                watch_roster: false,
            }
            .to_json(),
        ))
        .await
        .expect("failed to send viewer join");
    let _ = receive_signal(&mut viewer).await;
    let Signal::ViewerJoined { peer, .. } = receive_signal(&mut host).await else {
        panic!("host did not receive viewer join");
    };

    viewer
        .send(tokio_tungstenite::tungstenite::Message::Ping(vec![]))
        .await
        .expect("failed to send viewer ping");
    viewer
        .send(tokio_tungstenite::tungstenite::Message::Binary(vec![0]))
        .await
        .expect("failed to send viewer binary frame");

    let invalid_auth = Signal::Authenticate {
        session: "invalid".into(),
    }
    .to_json();
    for _ in 0..254 {
        viewer
            .send(tokio_tungstenite::tungstenite::Message::Text(
                invalid_auth.clone(),
            ))
            .await
            .expect("failed to send invalid authentication");
    }
    viewer
        .send(tokio_tungstenite::tungstenite::Message::Text("{".into()))
        .await
        .expect("failed to send malformed message 256");
    let Signal::Error { message } = receive_signal(&mut viewer).await else {
        panic!("malformed text did not return an error");
    };
    assert!(message.starts_with("bad message:"));

    viewer
        .send(tokio_tungstenite::tungstenite::Message::Text(invalid_auth))
        .await
        .expect("failed to send rate-limit trigger message 257");

    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            match viewer.next().await {
                Some(Ok(tokio_tungstenite::tungstenite::Message::Close(_)))
                | Some(Err(_))
                | None => break,
                Some(Ok(_)) => {}
            }
        }
    })
    .await
    .expect("rate-limited viewer stayed connected");

    let Signal::ViewerLeft { peer: departed } = receive_signal(&mut host).await else {
        panic!("host did not receive rate-limited viewer departure");
    };
    assert_eq!(departed, peer);
    let rooms = rooms.lock().await;
    assert_eq!(rooms.len(), 1);
    assert!(rooms.get(&code).unwrap().viewers.is_empty());

    relay.abort();
}

#[tokio::test]
async fn viewer_can_retry_after_a_full_room_on_the_same_socket() {
    let rooms = Rooms::default();
    let (messages, _rx) = mpsc::channel(OUTBOUND_QUEUE_CAPACITY);
    let (disconnect, _disconnect_rx) = tokio::sync::watch::channel(false);
    let dummy = Tx {
        messages,
        disconnect,
    };
    rooms.lock().await.extend([
        (
            "FULL".into(),
            Room {
                host: Some(dummy.clone()),
                diagnostic_session: "full-session".into(),
                viewers: (0..16)
                    .map(|peer| (peer.to_string(), Viewer::new(dummy.clone(), None)))
                    .collect(),
                ..Room::default()
            },
        ),
        (
            "OPEN".into(),
            Room {
                host: Some(dummy),
                diagnostic_session: "open-session".into(),
                ..Room::default()
            },
        ),
    ]);
    let auth = auth::Auth::new(None);
    auth.insert_session_for_test(
        "viewer-token",
        Identity {
            id: "1".into(),
            name: "Viewer".into(),
            avatar_url: None,
        },
    )
    .await;
    let app = server::router(server::AppState {
        rooms: rooms.clone(),
        auth,
        social: crate::social::Social::new(None),
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let relay = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let url = format!("ws://{address}/ws");
    let (mut viewer, _) = tokio_tungstenite::connect_async(&url).await.unwrap();
    viewer
        .send(tokio_tungstenite::tungstenite::Message::Text(
            Signal::Authenticate {
                session: "viewer-token".into(),
            }
            .to_json(),
        ))
        .await
        .unwrap();
    assert!(matches!(
        receive_signal(&mut viewer).await,
        Signal::Authenticated { .. }
    ));

    viewer
        .send(tokio_tungstenite::tungstenite::Message::Text(
            Signal::Join {
                code: "FULL".into(),
                watch_roster: false,
            }
            .to_json(),
        ))
        .await
        .expect("failed to send full-room join");
    let Signal::Error { message } = receive_signal(&mut viewer).await else {
        panic!("full room did not return an error");
    };
    assert_eq!(message, "stream is full");

    // Authenticating and attempting to join a full stream must not put a
    // Watching badge on the friend's row before a successful retry.
    assert_eq!(
        presence_for_friends(&rooms, &["1".into()], true).await[0]
            .1
            .presence,
        Presence::Offline
    );

    viewer
        .send(tokio_tungstenite::tungstenite::Message::Text(
            Signal::Join {
                code: "OPEN".into(),
                watch_roster: false,
            }
            .to_json(),
        ))
        .await
        .expect("failed to send open-room retry");
    assert!(matches!(
        receive_signal(&mut viewer).await,
        Signal::StreamInfo { .. }
    ));

    let rooms = rooms.lock().await;
    assert_eq!(rooms.get("FULL").unwrap().viewers.len(), 16);
    assert_eq!(rooms.get("OPEN").unwrap().viewers.len(), 1);

    relay.abort();
}

/// The whole feature in one test: a host goes live over the WebSocket
/// naming who may see it, and a friend learns the join code over HTTP
/// without anybody pasting anything. The unit tests around `presence_for`
/// check the filtering in isolation; this checks that the two transports
/// actually agree, which is where a real deployment would break.
#[tokio::test]
async fn a_friend_is_handed_the_join_code_over_http_without_ever_being_told_it() {
    let auth = auth::Auth::new(None);
    auth.insert_session_for_test(
        "host-token",
        Identity {
            id: "host-id".into(),
            name: "Host".into(),
            avatar_url: Some("https://cdn.discordapp.com/avatars/host-id/h.png".into()),
        },
    )
    .await;
    auth.insert_session_for_test(
        "friend-token",
        Identity {
            id: "friend-id".into(),
            name: "Friend".into(),
            avatar_url: None,
        },
    )
    .await;
    auth.insert_session_for_test(
        "stranger-token",
        Identity {
            id: "stranger-id".into(),
            name: "Stranger".into(),
            avatar_url: None,
        },
    )
    .await;

    let rooms = Rooms::default();
    let app = server::router(server::AppState {
        rooms: rooms.clone(),
        auth,
        social: crate::social::Social::new(None),
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let relay = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

    let (mut host, _) = tokio_tungstenite::connect_async(&format!("ws://{address}/ws"))
        .await
        .unwrap();
    host.send(tokio_tungstenite::tungstenite::Message::Text(
        Signal::Authenticate {
            session: "host-token".into(),
        }
        .to_json(),
    ))
    .await
    .unwrap();
    assert!(matches!(
        receive_signal(&mut host).await,
        Signal::Authenticated { .. }
    ));
    host.send(tokio_tungstenite::tungstenite::Message::Text(
        Signal::Host {
            visible_to: vec!["friend-id".into()],
        }
        .to_json(),
    ))
    .await
    .unwrap();
    let Signal::Hosting { code, .. } = receive_signal(&mut host).await else {
        panic!("host did not receive a room code");
    };

    let ask = |token: &'static str| async move {
        let body = reqwest::Client::new()
            .get(format!("http://{address}/presence"))
            .query(&[("ids", "host-id")])
            .bearer_auth(token)
            .send()
            .await
            .unwrap()
            .text()
            .await
            .unwrap();
        body
    };

    assert_eq!(
        ask("friend-token").await,
        format!(
            r#"{{"friends":[{{"id":"host-id","name":"Host","avatar_url":"https://cdn.discordapp.com/avatars/host-id/h.png","state":"live","code":"{code}"}}]}}"#
        ),
        "a listed friend was not handed the code and profile"
    );
    assert_eq!(
        ask("stranger-token").await,
        r#"{"friends":[{"id":"host-id","state":"offline"}]}"#,
        "an unlisted caller learned the host was live"
    );

    // The room is the host's connection. Dropping it must take presence
    // with it, or friends keep a stale code that no longer joins anything.
    drop(host);
    for _ in 0..50 {
        if rooms.lock().await.is_empty() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    assert_eq!(
        ask("friend-token").await,
        r#"{"friends":[{"id":"host-id","state":"offline"}]}"#,
        "presence outlived the host connection"
    );

    relay.abort();
}

#[tokio::test]
async fn accepting_a_request_discovers_an_existing_stream_and_removal_revokes_it() {
    // Acceptance must work against a room opened before the request, and a
    // removed friendship must override even an older client's visible_to flag.
    let auth = auth::Auth::new(None);
    for id in ["1", "2", "3"] {
        auth.insert_session_for_test(
            id,
            Identity {
                id: id.into(),
                name: format!("User {id}"),
                avatar_url: None,
            },
        )
        .await;
    }
    let rooms = Rooms::default();
    let app = server::router(server::AppState {
        rooms: rooms.clone(),
        auth,
        social: crate::social::Social::new(None),
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let relay = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let http = reqwest::Client::new();
    let base = format!("http://{address}");
    for id in ["1", "2"] {
        assert!(http
            .get(format!("{base}/friends"))
            .bearer_auth(id)
            .send()
            .await
            .unwrap()
            .status()
            .is_success());
    }
    let (mut host, _) = tokio_tungstenite::connect_async(format!("ws://{address}/ws"))
        .await
        .unwrap();
    host.send(tokio_tungstenite::tungstenite::Message::Text(
        Signal::Authenticate {
            session: "1".into(),
        }
        .to_json(),
    ))
    .await
    .unwrap();
    receive_signal(&mut host).await;
    host.send(tokio_tungstenite::tungstenite::Message::Text(
        Signal::Host { visible_to: vec![] }.to_json(),
    ))
    .await
    .unwrap();
    let Signal::Hosting { code, .. } = receive_signal(&mut host).await else {
        panic!("no room");
    };
    let request = http
        .post(format!("{base}/friends"))
        .bearer_auth("2")
        .json(&serde_json::json!({"action":"request","target_id":"1"}))
        .send()
        .await
        .unwrap();
    assert_eq!(request.status(), reqwest::StatusCode::NO_CONTENT);
    let before: serde_json::Value = http
        .get(format!("{base}/presence?ids=1"))
        .bearer_auth("2")
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(before["friends"][0]["state"], "offline");
    let inbox: serde_json::Value = http
        .get(format!("{base}/friends"))
        .bearer_auth("1")
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let revision = inbox["incoming"][0]["revision"].as_str().unwrap();
    // The sender cannot accept on the recipient's behalf.
    let denied = http
        .post(format!("{base}/friends"))
        .bearer_auth("2")
        .json(&serde_json::json!({"action":"accept","target_id":"1","revision":revision}))
        .send()
        .await
        .unwrap();
    assert_eq!(denied.status(), reqwest::StatusCode::FORBIDDEN);
    let accepted = http
        .post(format!("{base}/friends"))
        .bearer_auth("1")
        .json(&serde_json::json!({"action":"accept","target_id":"2","revision":revision}))
        .send()
        .await
        .unwrap();
    assert_eq!(accepted.status(), reqwest::StatusCode::NO_CONTENT);
    let after: serde_json::Value = http
        .get(format!("{base}/presence?ids=1"))
        .bearer_auth("2")
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(after["friends"][0]["code"], code);
    let stranger: serde_json::Value = http
        .get(format!("{base}/presence?ids=1"))
        .bearer_auth("3")
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(stranger["friends"][0]["state"], "offline");
    rooms
        .lock()
        .await
        .values_mut()
        .next()
        .unwrap()
        .visible_to
        .push("2".into());
    let removed = http
        .post(format!("{base}/friends"))
        .bearer_auth("2")
        .json(&serde_json::json!({"action":"remove","target_id":"1","revision":revision}))
        .send()
        .await
        .unwrap();
    assert_eq!(removed.status(), reqwest::StatusCode::NO_CONTENT);
    let after: serde_json::Value = http
        .get(format!("{base}/presence?ids=1"))
        .bearer_auth("2")
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(after["friends"][0]["state"], "offline");
    for id in ["1", "2"] {
        let snapshot: serde_json::Value = http
            .get(format!("{base}/friends"))
            .bearer_auth(id)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(snapshot["friends"], serde_json::json!([]));
    }
    drop(host);
    relay.abort();
}

#[tokio::test]
async fn abrupt_viewer_disconnect_notifies_host() {
    let rooms = Rooms::default();
    let app = server::router(server::AppState {
        rooms: rooms.clone(),
        auth: auth::Auth::new(None),
        social: crate::social::Social::new(None),
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let relay = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let url = format!("ws://{address}/ws");

    let (mut host, _) = tokio_tungstenite::connect_async(&url).await.unwrap();
    host.send(tokio_tungstenite::tungstenite::Message::Text(
        Signal::Host {
            visible_to: Vec::new(),
        }
        .to_json(),
    ))
    .await
    .unwrap();
    let Signal::Hosting { code, .. } = receive_signal(&mut host).await else {
        panic!("host did not receive a room code");
    };

    let (mut viewer, _) = tokio_tungstenite::connect_async(&url).await.unwrap();
    viewer
        .send(tokio_tungstenite::tungstenite::Message::Text(
            Signal::Join {
                code,
                watch_roster: false,
            }
            .to_json(),
        ))
        .await
        .unwrap();
    let _ = receive_signal(&mut viewer).await;
    let Signal::ViewerJoined { peer, .. } = receive_signal(&mut host).await else {
        panic!("host did not receive viewer join");
    };

    drop(viewer);

    let Signal::ViewerLeft { peer: departed } = receive_signal(&mut host).await else {
        panic!("host did not receive viewer departure");
    };
    assert_eq!(departed, peer);
    assert!(rooms
        .lock()
        .await
        .values()
        .all(|room| room.viewers.is_empty()));

    relay.abort();
}

#[tokio::test]
async fn expired_authentication_still_allows_anonymous_hosting() {
    let rooms = Rooms::default();
    let app = server::router(server::AppState {
        rooms,
        auth: auth::Auth::new(None),
        social: crate::social::Social::new(None),
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let relay = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let url = format!("ws://{address}/ws");

    let (mut host, _) = tokio_tungstenite::connect_async(&url).await.unwrap();
    host.send(tokio_tungstenite::tungstenite::Message::Text(
        Signal::Authenticate {
            session: "expired".into(),
        }
        .to_json(),
    ))
    .await
    .unwrap();
    host.send(tokio_tungstenite::tungstenite::Message::Text(
        Signal::Host {
            visible_to: Vec::new(),
        }
        .to_json(),
    ))
    .await
    .unwrap();

    assert!(matches!(
        receive_signal(&mut host).await,
        Signal::Hosting { .. }
    ));

    relay.abort();
}

#[tokio::test]
async fn expired_or_failed_authentication_keeps_legacy_and_roster_viewers_anonymous() {
    let auth = auth::Auth::new(None);
    let app = server::router(server::AppState {
        rooms: Rooms::default(),
        auth,
        social: crate::social::Social::new(None),
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("ws://{}/ws", listener.local_addr().unwrap());
    let relay = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

    let mut host = crate::connect(&url).await.unwrap();
    host.outgoing
        .send(Signal::Authenticate {
            session: "expired".into(),
        })
        .unwrap();
    host.outgoing
        .send(Signal::Host { visible_to: vec![] })
        .unwrap();
    let Signal::Hosting { code, .. } = receive_client_signal(&mut host).await else {
        panic!("expected room")
    };

    async fn join(url: &str, code: &str, roster: bool) -> crate::SignalClient {
        let mut client = crate::connect(url).await.unwrap();
        client
            .outgoing
            .send(Signal::Authenticate {
                session: "expired".into(),
            })
            .unwrap();
        client
            .outgoing
            .send(Signal::Join {
                code: code.into(),
                watch_roster: roster,
            })
            .unwrap();
        assert!(matches!(
            receive_client_signal(&mut client).await,
            Signal::StreamInfo { .. }
        ));
        client
    }

    let legacy = join(&url, &code, false).await;
    assert!(matches!(
        receive_client_signal(&mut host).await,
        Signal::ViewerJoined {
            id: None,
            name: None,
            ..
        }
    ));
    let mut current = join(&url, &code, true).await;
    assert!(matches!(
        receive_client_signal(&mut host).await,
        Signal::ViewerJoined {
            id: None,
            name: None,
            ..
        }
    ));
    let Signal::WatchRoster { roster } = receive_client_signal(&mut current).await else {
        panic!("expected roster")
    };
    assert_eq!(roster.others, vec![None]);
    assert!(!roster.can_share_profile);
    assert!(!roster.sharing_profile);

    current.close().await;
    legacy.close().await;
    host.close().await;
    relay.abort();
}

#[tokio::test]
async fn host_and_viewer_receive_same_opaque_diagnostic_session() {
    let rooms = Rooms::default();
    let app = server::router(server::AppState {
        rooms,
        auth: auth::Auth::new(None),
        social: crate::social::Social::new(None),
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let relay = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let url = format!("ws://{address}/ws");

    let (mut host, _) = tokio_tungstenite::connect_async(&url).await.unwrap();
    host.send(tokio_tungstenite::tungstenite::Message::Text(
        Signal::Host {
            visible_to: Vec::new(),
        }
        .to_json(),
    ))
    .await
    .unwrap();
    let Signal::Hosting {
        code,
        diagnostic_session: host_session,
    } = receive_signal(&mut host).await
    else {
        panic!("host did not receive hosting details");
    };
    let host_session = host_session.expect("host did not receive a diagnostic session");

    let (mut viewer, _) = tokio_tungstenite::connect_async(&url).await.unwrap();
    viewer
        .send(tokio_tungstenite::tungstenite::Message::Text(
            Signal::Join {
                code: code.clone(),
                watch_roster: false,
            }
            .to_json(),
        ))
        .await
        .unwrap();
    let Signal::StreamInfo {
        diagnostic_session: viewer_session,
        ..
    } = receive_signal(&mut viewer).await
    else {
        panic!("viewer did not receive stream details");
    };

    assert!(!host_session.is_empty());
    assert_ne!(host_session, code);
    assert!(!host_session.contains(&code));
    assert_eq!(viewer_session.as_deref(), Some(host_session.as_str()));

    relay.abort();
}

#[tokio::test]
async fn abrupt_host_disconnect_notifies_existing_viewers() {
    let rooms = Rooms::default();
    let app = server::router(server::AppState {
        rooms: rooms.clone(),
        auth: auth::Auth::new(None),
        social: crate::social::Social::new(None),
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let relay = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let url = format!("ws://{address}/ws");

    let (mut host, _) = tokio_tungstenite::connect_async(&url).await.unwrap();
    host.send(tokio_tungstenite::tungstenite::Message::Text(
        Signal::Host {
            visible_to: Vec::new(),
        }
        .to_json(),
    ))
    .await
    .unwrap();
    let Signal::Hosting { code, .. } = receive_signal(&mut host).await else {
        panic!("host did not receive a room code");
    };
    let (mut viewer, _) = tokio_tungstenite::connect_async(&url).await.unwrap();
    viewer
        .send(tokio_tungstenite::tungstenite::Message::Text(
            Signal::Join {
                code,
                watch_roster: false,
            }
            .to_json(),
        ))
        .await
        .unwrap();
    let _ = receive_signal(&mut viewer).await;
    let _ = receive_signal(&mut host).await;

    drop(host);

    let Signal::Error { message } = receive_signal(&mut viewer).await else {
        panic!("viewer did not receive stream termination");
    };
    assert_eq!(message, "The stream ended");
    assert!(rooms.lock().await.is_empty());

    relay.abort();
}

async fn receive_client_signal(client: &mut crate::SignalClient) -> Signal {
    tokio::time::timeout(Duration::from_secs(2), client.incoming.recv())
        .await
        .expect("timed out waiting for relay")
        .expect("relay closed unexpectedly")
}

#[tokio::test]
async fn co_viewer_roster_updates_in_room_with_default_visibility_hide_and_reenable() {
    let auth = auth::Auth::new(None);
    auth.insert_session_for_test(
        "viewer-token",
        Identity {
            id: "private-account-id".into(),
            name: "Ana\u{202e}".into(),
            avatar_url: Some(
                "https://cdn.discordapp.com/avatars/private-account-id/avatar.png".into(),
            ),
        },
    )
    .await;
    auth.insert_session_for_test(
        "legacy-token",
        Identity {
            id: "legacy-account-id".into(),
            name: "Legacy\u{061c} User".into(),
            avatar_url: Some(
                "https://cdn.discordapp.com/avatars/legacy-account-id/avatar.png".into(),
            ),
        },
    )
    .await;
    let app = server::router(server::AppState {
        rooms: Rooms::default(),
        auth,
        social: crate::social::Social::new(None),
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("ws://{}/ws", listener.local_addr().unwrap());
    let relay = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let mut host = crate::connect(&url).await.unwrap();
    host.outgoing
        .send(Signal::Host { visible_to: vec![] })
        .unwrap();
    let Signal::Hosting { code, .. } = receive_client_signal(&mut host).await else {
        panic!("expected a room")
    };

    async fn join(
        url: &str,
        code: &str,
        token: Option<&str>,
        watch_roster: bool,
    ) -> crate::SignalClient {
        let mut client = crate::connect(url).await.unwrap();
        if let Some(token) = token {
            client
                .outgoing
                .send(Signal::Authenticate {
                    session: token.into(),
                })
                .unwrap();
            assert!(matches!(
                receive_client_signal(&mut client).await,
                Signal::Authenticated { .. }
            ));
        }
        client
            .outgoing
            .send(Signal::Join {
                code: code.into(),
                watch_roster,
            })
            .unwrap();
        assert!(matches!(
            receive_client_signal(&mut client).await,
            Signal::StreamInfo { .. }
        ));
        client
    }
    async fn roster(client: &mut crate::SignalClient) -> WatchRoster {
        let Signal::WatchRoster { roster } = receive_client_signal(client).await else {
            panic!("expected a roster")
        };
        roster
    }

    let mut guest = join(&url, &code, None, true).await;
    assert_eq!(
        roster(&mut guest).await,
        WatchRoster {
            others: vec![],
            can_share_profile: false,
            sharing_profile: false,
            host_portrait: None,
            host_portrait_large: None,
        }
    );
    assert!(matches!(
        receive_client_signal(&mut host).await,
        Signal::ViewerJoined { .. }
    ));
    let mut named = join(&url, &code, Some("viewer-token"), true).await;
    assert_eq!(
        roster(&mut named).await,
        WatchRoster {
            others: vec![None],
            can_share_profile: true,
            sharing_profile: true,
            host_portrait: None,
            host_portrait_large: None,
        }
    );
    assert_eq!(
        roster(&mut guest).await.others,
        vec![Some(crate::WatchProfile {
            name: "Ana".into(),
            avatar: None,
        })]
    );
    assert!(matches!(
        receive_client_signal(&mut host).await,
        Signal::ViewerJoined {
            name: Some(_),
            id: Some(id),
            avatar_url: Some(_),
            ..
        } if id == "private-account-id"
    ));

    let mut legacy = join(&url, &code, Some("legacy-token"), false).await;
    assert_eq!(
        roster(&mut guest).await.others,
        vec![
            Some(crate::WatchProfile {
                name: "Ana".into(),
                avatar: None,
            }),
            Some(crate::WatchProfile {
                name: "Legacy User".into(),
                avatar: None,
            }),
        ]
    );
    assert_eq!(
        roster(&mut named).await.others,
        vec![
            None,
            Some(crate::WatchProfile {
                name: "Legacy User".into(),
                avatar: None,
            })
        ]
    );
    let Signal::ViewerJoined { peer, .. } = receive_client_signal(&mut host).await else {
        panic!("expected legacy viewer to join")
    };
    host.outgoing
        .send(Signal::Sdp {
            peer,
            kind: "offer".into(),
            sdp: "fixture".into(),
        })
        .unwrap();
    // The old viewer gets only existing wire messages. It receives no
    // WatchRoster snapshot or hide control, while current viewers above do.
    assert!(matches!(
        receive_client_signal(&mut legacy).await,
        Signal::Sdp { .. }
    ));

    // Hide removes Ana only from co-viewer roster snapshots. The host's
    // ViewerJoined notification for this socket remains unchanged.
    named
        .outgoing
        .send(Signal::ShareViewerProfile { enabled: false })
        .unwrap();
    assert!(
        tokio::time::timeout(Duration::from_millis(150), receive_client_signal(&mut host))
            .await
            .is_err()
    );
    assert_eq!(
        roster(&mut named).await,
        WatchRoster {
            others: vec![
                None,
                Some(crate::WatchProfile {
                    name: "Legacy User".into(),
                    avatar: None,
                })
            ],
            can_share_profile: true,
            sharing_profile: false,
            host_portrait: None,
            host_portrait_large: None,
        }
    );
    assert_eq!(
        roster(&mut guest).await.others,
        vec![
            None,
            Some(crate::WatchProfile {
                name: "Legacy User".into(),
                avatar: None,
            }),
        ]
    );

    named
        .outgoing
        .send(Signal::ShareViewerProfile { enabled: true })
        .unwrap();
    assert!(roster(&mut named).await.sharing_profile);
    assert_eq!(
        roster(&mut guest).await.others,
        vec![
            Some(crate::WatchProfile {
                name: "Ana".into(),
                avatar: None,
            }),
            Some(crate::WatchProfile {
                name: "Legacy User".into(),
                avatar: None,
            }),
        ]
    );

    // A client cannot publish a roster or give itself a name. The host still
    // receives the following normal routed message in order.
    for signal in [
        Signal::ShareViewerProfile { enabled: true },
        Signal::WatchRoster {
            roster: WatchRoster {
                others: vec![Some(crate::WatchProfile {
                    name: "Forged".into(),
                    avatar: None,
                })],
                can_share_profile: true,
                sharing_profile: true,
                host_portrait: None,
                host_portrait_large: None,
            },
        },
        Signal::Ice {
            peer: String::new(),
            mline: 0,
            candidate: "fixture".into(),
        },
    ] {
        guest.outgoing.send(signal).unwrap();
    }
    assert!(matches!(
        receive_client_signal(&mut host).await,
        Signal::Ice { .. }
    ));

    named
        .outgoing
        .send(Signal::ShareViewerProfile { enabled: false })
        .unwrap();
    assert_eq!(
        roster(&mut guest).await.others,
        vec![
            None,
            Some(crate::WatchProfile {
                name: "Legacy User".into(),
                avatar: None,
            }),
        ]
    );
    // Consume the named viewer's own roster update after hide as well.
    assert!(!roster(&mut named).await.sharing_profile);
    named.close().await;
    assert_eq!(
        roster(&mut guest).await.others,
        vec![Some(crate::WatchProfile {
            name: "Legacy User".into(),
            avatar: None,
        })]
    );
    drop(legacy);
    assert!(roster(&mut guest).await.others.is_empty());
    relay.abort();
}

async fn join_private_stream(
    url: &str,
    host: &mut crate::SignalClient,
    code: &str,
) -> crate::SignalClient {
    let mut viewer = crate::connect(url).await.unwrap();
    // Queue authentication before joining, as the watch process does.
    viewer
        .outgoing
        .send(Signal::Authenticate {
            session: "1".into(),
        })
        .unwrap();
    viewer
        .outgoing
        .send(Signal::Join {
            code: code.into(),
            watch_roster: false,
        })
        .unwrap();
    assert!(matches!(
        receive_client_signal(&mut viewer).await,
        Signal::Authenticated { .. }
    ));
    assert!(matches!(
        receive_client_signal(&mut viewer).await,
        Signal::StreamInfo { .. }
    ));
    assert!(
        matches!(receive_client_signal(host).await, Signal::ViewerJoined { id: Some(id), .. } if id == "1")
    );
    viewer
}

#[tokio::test]
async fn watching_presence_is_private_and_tracks_all_active_viewer_connections() {
    // A code join can be to a private stream. Presence must show only the
    // activity, and only to a mutual friend whose client understands it.
    let (relay, http, base, _unused_host) = accepted_friendship_server().await;
    let ws = base.replacen("http://", "ws://", 1) + "/ws";
    let presence_url = format!("{base}/presence?ids=1&watching=true");
    let legacy_url = format!("{base}/presence?ids=1&wait=1");
    let offline = presence_json(&http, format!("{presence_url}&wait=1"), "2").await;
    let offline_revision = offline["revision"].as_str().unwrap();
    let offline_entries = serde_json::json!([{"id":"1", "state":"offline"}]);
    let watching_entries = serde_json::json!([{"id":"1", "state":"watching"}]);
    assert_eq!(offline["friends"], offline_entries);

    let mut host = crate::connect(&ws).await.unwrap();
    host.outgoing
        .send(Signal::Authenticate {
            session: "3".into(),
        })
        .unwrap();
    host.outgoing
        .send(Signal::Host { visible_to: vec![] })
        .unwrap();
    assert!(matches!(
        receive_client_signal(&mut host).await,
        Signal::Authenticated { .. }
    ));
    let Signal::Hosting { code, .. } = receive_client_signal(&mut host).await else {
        panic!("private host did not receive a room code");
    };

    let begin_http = http.clone();
    let begin_url = format!("{presence_url}&wait=20&since={offline_revision}");
    let begin_wait = tokio::spawn(async move { presence_json(&begin_http, begin_url, "2").await });
    tokio::time::sleep(Duration::from_millis(250)).await;
    let viewer = join_private_stream(&ws, &mut host, &code).await;
    let watching = tokio::time::timeout(Duration::from_secs(2), begin_wait)
        .await
        .expect("waited presence did not wake when friend started watching")
        .unwrap();
    assert_eq!(watching["friends"], watching_entries);
    let watching_revision = watching["revision"].as_str().unwrap();
    assert_ne!(watching_revision, offline_revision);
    assert_eq!(presence_json(&http, legacy_url, "2").await, offline);
    assert_eq!(
        presence_json(&http, presence_url.clone(), "3").await["friends"],
        offline_entries
    );

    viewer.close().await;
    assert!(matches!(
        receive_client_signal(&mut host).await,
        Signal::ViewerLeft { .. }
    ));
    assert_eq!(
        presence_json(&http, presence_url.clone(), "2").await["friends"],
        offline_entries
    );

    let first = join_private_stream(&ws, &mut host, &code).await;
    let mut second = join_private_stream(&ws, &mut host, &code).await;
    drop(first);
    assert!(matches!(
        receive_client_signal(&mut host).await,
        Signal::ViewerLeft { .. }
    ));
    let still_watching = presence_json(&http, format!("{presence_url}&wait=1"), "2").await;
    assert_eq!(still_watching, watching);

    let end_http = http.clone();
    let end_url = format!("{presence_url}&wait=20&since={watching_revision}");
    let end_wait = tokio::spawn(async move { presence_json(&end_http, end_url, "2").await });
    tokio::time::sleep(Duration::from_millis(250)).await;
    host.close().await;
    assert!(
        matches!(receive_client_signal(&mut second).await, Signal::Error { message } if message == "The stream ended")
    );
    // The host ending the room clears the status even with the viewer still connected.
    let ended = tokio::time::timeout(Duration::from_secs(2), end_wait)
        .await
        .expect("waited presence did not wake when the watched stream ended")
        .unwrap();
    assert_eq!(ended, offline);

    second.close().await;
    relay.abort();
}

#[tokio::test]
async fn waited_presence_returns_quickly_when_a_friend_goes_live_then_offline() {
    let (relay, http, base, mut host) = accepted_friendship_server().await;

    let first = presence_json(&http, format!("{base}/presence?ids=1&wait=1"), "2").await;
    assert_eq!(first["friends"][0]["state"], "offline");
    let first_revision = first["revision"].as_str().unwrap().to_string();

    let http_live = http.clone();
    let live_url = format!("{base}/presence?ids=1&wait=20&since={first_revision}");
    let live_wait = tokio::spawn(async move { presence_json(&http_live, live_url, "2").await });

    tokio::time::sleep(Duration::from_millis(250)).await;
    host.send(tokio_tungstenite::tungstenite::Message::Text(
        Signal::Host { visible_to: vec![] }.to_json(),
    ))
    .await
    .unwrap();
    let Signal::Hosting { code, .. } = receive_signal(&mut host).await else {
        panic!("host did not receive a room code");
    };

    let live = tokio::time::timeout(Duration::from_secs(1), live_wait)
        .await
        .expect("waited presence did not wake when friend went live")
        .unwrap();
    assert_eq!(live["friends"][0]["state"], "live");
    assert_eq!(live["friends"][0]["code"], code);
    let live_revision = live["revision"].as_str().unwrap().to_string();
    assert_ne!(live_revision, first_revision);

    let http_offline = http.clone();
    let offline_url = format!("{base}/presence?ids=1&wait=20&since={live_revision}");
    let offline_wait =
        tokio::spawn(async move { presence_json(&http_offline, offline_url, "2").await });

    drop(host);
    let offline = tokio::time::timeout(Duration::from_secs(1), offline_wait)
        .await
        .expect("waited presence did not wake when friend went offline")
        .unwrap();
    assert_eq!(offline["friends"][0]["state"], "offline");
    assert!(offline["friends"][0].get("code").is_none());
    assert_ne!(offline["revision"].as_str().unwrap(), live_revision);

    relay.abort();
}

#[tokio::test]
async fn waited_presence_releases_social_permits_and_times_out_without_changes() {
    let (relay, http, base, _host) = accepted_friendship_server().await;
    let first = presence_json(&http, format!("{base}/presence?ids=1&wait=1"), "2").await;
    let revision = first["revision"].as_str().unwrap().to_string();

    let mut waiters = Vec::new();
    for _ in 0..32 {
        let http_wait = http.clone();
        let url = format!("{base}/presence?ids=1&wait=20&since={revision}");
        waiters.push(tokio::spawn(async move {
            http_wait.get(url).bearer_auth("2").send().await
        }));
    }
    tokio::time::sleep(Duration::from_millis(250)).await;

    let friends_status = tokio::time::timeout(
        Duration::from_secs(1),
        http.get(format!("{base}/friends")).bearer_auth("2").send(),
    )
    .await
    .expect("/friends blocked while waited /presence requests were idle")
    .unwrap()
    .status();
    assert_eq!(friends_status, reqwest::StatusCode::OK);

    for waiter in &waiters {
        waiter.abort();
    }

    let started = tokio::time::Instant::now();
    let timed_out = presence_json(
        &http,
        format!("{base}/presence?ids=1&wait=1&since={revision}"),
        "2",
    )
    .await;
    let elapsed = started.elapsed();
    assert!(elapsed >= Duration::from_millis(900));
    assert!(elapsed < Duration::from_secs(3));
    assert_eq!(timed_out["revision"].as_str().unwrap(), revision);
    assert_eq!(timed_out["friends"][0]["state"], "offline");

    relay.abort();
}

#[tokio::test]
async fn waited_presence_rechecks_relationships_before_returning_after_candidate_change() {
    let (relay, http, base, mut host) = accepted_friendship_server().await;
    host.send(tokio_tungstenite::tungstenite::Message::Text(
        Signal::Host { visible_to: vec![] }.to_json(),
    ))
    .await
    .unwrap();
    let Signal::Hosting { .. } = receive_signal(&mut host).await else {
        panic!("host did not receive a room code");
    };

    let live = presence_json(&http, format!("{base}/presence?ids=1&wait=1"), "2").await;
    assert_eq!(live["friends"][0]["state"], "live");
    let live_revision = live["revision"].as_str().unwrap().to_string();

    let waiting_http = http.clone();
    let waiting_url = format!("{base}/presence?ids=1&wait=20&since={live_revision}");
    let waiting = tokio::spawn(async move { presence_json(&waiting_http, waiting_url, "2").await });

    let inbox: Value = http
        .get(format!("{base}/friends"))
        .bearer_auth("2")
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let remove_revision = inbox["friends"][0]["revision"].as_str().unwrap();
    let removed = http
        .post(format!("{base}/friends"))
        .bearer_auth("2")
        .json(&serde_json::json!({"action":"remove","target_id":"1","revision":remove_revision}))
        .send()
        .await
        .unwrap();
    assert_eq!(removed.status(), reqwest::StatusCode::NO_CONTENT);

    drop(host);
    let result = tokio::time::timeout(Duration::from_secs(1), waiting)
        .await
        .expect("waited presence did not wake when room changed")
        .unwrap();
    assert_eq!(result["friends"][0]["state"], "offline");
    assert!(result["friends"][0].get("code").is_none());

    relay.abort();
}

/// Only the relay may tell a host who arrived or left, or what its room code
/// is. A viewer's copy of those messages used to be forwarded as sent, so
/// anyone holding a room code could make the host build a WebRTC branch for
/// each invented viewer or show a share code of the viewer's choosing.
#[tokio::test]
async fn a_viewer_cannot_forge_relay_messages_to_the_host() {
    let app = server::router(server::AppState {
        rooms: Rooms::default(),
        auth: auth::Auth::new(None),
        social: crate::social::Social::new(None),
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("ws://{}/ws", listener.local_addr().unwrap());
    let relay = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

    let mut host = crate::connect(&url).await.unwrap();
    host.outgoing
        .send(Signal::Host { visible_to: vec![] })
        .unwrap();
    let Signal::Hosting { code, .. } = receive_client_signal(&mut host).await else {
        panic!("expected a room")
    };
    let mut viewer = crate::connect(&url).await.unwrap();
    viewer
        .outgoing
        .send(Signal::Join {
            code,
            watch_roster: false,
        })
        .unwrap();
    assert!(matches!(
        receive_client_signal(&mut viewer).await,
        Signal::StreamInfo { .. }
    ));
    let Signal::ViewerJoined { peer, .. } = receive_client_signal(&mut host).await else {
        panic!("expected the viewer to join")
    };

    for forged in [
        Signal::ViewerJoined {
            peer: "forged".into(),
            name: Some("Someone else".into()),
            id: Some("1".into()),
            avatar_url: None,
        },
        Signal::ViewerLeft { peer: peer.clone() },
        Signal::Hosting {
            code: "BAD-222".into(),
            diagnostic_session: None,
        },
        Signal::Error {
            message: "forged".into(),
        },
        Signal::Ice {
            peer: "forged".into(),
            mline: 0,
            candidate: "genuine".into(),
        },
    ] {
        viewer.outgoing.send(forged).unwrap();
    }

    // The candidate is the first thing to arrive, stamped with the real peer.
    let received = receive_client_signal(&mut host).await;
    assert!(
        matches!(&received, Signal::Ice { peer: from, candidate, .. }
            if *from == peer && candidate == "genuine"),
        "host received {received:?}"
    );

    viewer.close().await;
    host.close().await;
    relay.abort();
}

/// A message is capped at 64 KiB, but a frame was not: the relay buffered up
/// to 16 MiB per connection before it noticed. The header alone must be enough
/// to refuse it.
#[tokio::test]
async fn an_oversized_frame_is_refused_from_its_header() {
    use tokio::io::AsyncWriteExt;

    let app = server::router(server::AppState {
        rooms: Rooms::default(),
        auth: auth::Auth::new(None),
        social: crate::social::Social::new(None),
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("ws://{}/ws", listener.local_addr().unwrap());
    let relay = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let (mut peer, _) = tokio_tungstenite::connect_async(&url).await.unwrap();

    // Final text frame, masked, 64-bit length of 1 MiB, then no payload.
    let mut header = vec![0x81, 0xff];
    header.extend_from_slice(&(1024_u64 * 1024).to_be_bytes());
    header.extend_from_slice(&[0; 4]);
    peer.get_mut().write_all(&header).await.unwrap();
    peer.get_mut().flush().await.unwrap();

    let ended = tokio::time::timeout(Duration::from_secs(2), peer.next())
        .await
        .expect("the relay kept waiting for an oversized payload");
    assert!(!matches!(
        ended,
        Some(Ok(tokio_tungstenite::tungstenite::Message::Text(_)))
    ));
    relay.abort();
}
/// A host whose machine slept or lost its network never closes its socket.
/// Nothing noticed, so friends kept seeing a live stream nobody could join.
/// A peer that is merely quiet must survive the same wait by answering pings.
#[tokio::test]
async fn a_silent_host_is_dropped_while_a_quiet_one_stays() {
    use axum::{extract::ws::WebSocketUpgrade, routing::get, Router};

    let rooms = Rooms::default();
    let served = rooms.clone();
    let keepalive = Keepalive {
        ping: Duration::from_millis(100),
        idle: Duration::from_millis(600),
    };
    let app = Router::new().route(
        "/ws",
        get(move |ws: WebSocketUpgrade| {
            let rooms = served.clone();
            async move {
                ws.on_upgrade(move |socket| async move {
                    let auth = auth::Auth::new(None);
                    let _ =
                        handle_peer_with(socket, rooms, auth, None, keepalive, avatar::fetch).await;
                })
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("ws://{}/ws", listener.local_addr().unwrap());
    let relay = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

    let mut quiet = crate::connect(&url).await.unwrap();
    quiet
        .outgoing
        .send(Signal::Host { visible_to: vec![] })
        .unwrap();
    let Signal::Hosting { code, .. } = receive_client_signal(&mut quiet).await else {
        panic!("expected a room")
    };
    // Kept open but never read again, so it answers no pings.
    let (mut silent, _) = tokio_tungstenite::connect_async(&url).await.unwrap();
    silent
        .send(tokio_tungstenite::tungstenite::Message::Text(
            Signal::Host { visible_to: vec![] }.to_json(),
        ))
        .await
        .unwrap();
    assert!(matches!(
        receive_signal(&mut silent).await,
        Signal::Hosting { .. }
    ));
    assert_eq!(rooms.lock().await.len(), 2);

    tokio::time::timeout(Duration::from_secs(5), async {
        while rooms.lock().await.len() != 1 {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the silent host's room was never removed");
    tokio::time::sleep(keepalive.idle * 2).await;
    assert!(rooms.lock().await.contains_key(&code));

    quiet.close().await;
    drop(silent);
    relay.abort();
}
