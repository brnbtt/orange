#[cfg(test)]
use crate::server;
use crate::{
    auth::{self, Identity},
    protocol::{Signal, WatchRoster, MAX_CO_VIEWERS},
    usage::{Change, Meter},
};
use anyhow::{bail, Result};
use axum::extract::ws::{Message, WebSocket};
use futures_util::{SinkExt, StreamExt};
use std::collections::{HashMap, HashSet};
use std::ops::{Deref, DerefMut};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Instant;
use tokio::sync::{mpsc, Mutex, MutexGuard};

const INBOUND_WINDOW: std::time::Duration = std::time::Duration::from_secs(10);
const INBOUND_MESSAGE_LIMIT: usize = 256;
const ROOM_VIEWER_CAPACITY: usize = MAX_CO_VIEWERS + 1;

/// How a peer that vanished without closing its socket is noticed.
///
/// A sleeping laptop or a dropped network leaves the connection open here, and
/// a host in that state stayed listed as live. The relay sends the pings
/// because every WebSocket client answers them, including releases that do not
/// send their own.
#[derive(Clone, Copy)]
struct Keepalive {
    ping: std::time::Duration,
    idle: std::time::Duration,
}

const KEEPALIVE: Keepalive = Keepalive {
    ping: std::time::Duration::from_secs(25),
    idle: std::time::Duration::from_secs(80),
};

mod avatar;
mod roster;
use roster::{RosterSubscriber, ViewerProfile};

/// Human-friendly room code. Avoids characters that are easy to misread aloud
/// (0/O, 1/I), because these get shared over voice chat.
fn generate_code() -> String {
    use rand::Rng;
    const ALPHABET: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789";
    let mut rng = rand::thread_rng();
    let pick = |rng: &mut rand::rngs::ThreadRng| ALPHABET[rng.gen_range(0..ALPHABET.len())] as char;
    let a: String = (0..3).map(|_| pick(&mut rng)).collect();
    let b: String = (0..3).map(|_| pick(&mut rng)).collect();
    format!("{a}-{b}")
}

fn generate_peer_id() -> String {
    use rand::Rng;
    format!("{:08x}", rand::thread_rng().gen::<u32>())
}

fn generate_diagnostic_session() -> String {
    use rand::Rng;
    format!("{:032x}", rand::thread_rng().gen::<u128>())
}

const OUTBOUND_QUEUE_CAPACITY: usize = 64;

struct FixedWindow {
    started: Instant,
    count: usize,
}

impl FixedWindow {
    fn allow(&mut self, now: Instant) -> bool {
        if now.saturating_duration_since(self.started) >= INBOUND_WINDOW {
            self.started = now;
            self.count = 0;
        }
        if self.count >= INBOUND_MESSAGE_LIMIT {
            return false;
        }
        self.count += 1;
        true
    }
}

#[derive(Clone)]
struct Tx {
    messages: mpsc::Sender<Message>,
    disconnect: tokio::sync::watch::Sender<bool>,
}

impl Tx {
    /// Queue for a viewer or for the peer's own socket. A full or closed
    /// queue disconnects that peer: a viewer that cannot keep up is dropped
    /// rather than allowed to stall the room's routing.
    fn try_send(&self, message: Message) -> Result<(), mpsc::error::TrySendError<Message>> {
        let result = self.messages.try_send(message);
        if result.is_err() {
            self.disconnect.send_replace(true);
        }
        result
    }

    /// Queue for a room's host on behalf of a viewer. A failure here leaves
    /// the host connected and is returned to the viewer's session instead,
    /// because disconnecting the host would end the stream for every viewer
    /// in the room over one viewer's burst.
    fn try_send_to_host(&self, message: Message) -> Result<(), mpsc::error::TrySendError<Message>> {
        self.messages.try_send(message)
    }
}

struct Viewer {
    tx: Tx,
    /// Authenticated Discord id at the time this socket joined the room.
    id: Option<String>,
    joined_at: Instant,
    profile: Option<ViewerProfile>,
    roster: Option<RosterSubscriber>,
}

impl Viewer {
    fn new(tx: Tx, id: Option<String>) -> Self {
        Self {
            tx,
            id,
            joined_at: Instant::now(),
            profile: None,
            roster: None,
        }
    }
}

#[derive(Default)]
pub(crate) struct Room {
    host: Option<Tx>,
    host_name: Option<String>,
    /// Discord id of the host, when it authenticated. `None` for an anonymous
    /// host, which is why an anonymous room can never be found by `/presence`:
    /// there is no id to look it up under.
    host_id: Option<String>,
    /// Avatar of the host at the moment it went live.
    ///
    /// Carried so a friend's row can show their current Discord picture. The
    /// `identify` scope only ever returns the caller's own profile, so a room
    /// going live is the one moment the relay legitimately learns it; there is
    /// no lookup to fall back on.
    host_avatar: Option<String>,
    /// Bounded, normalized pixels from the authenticated host's Discord avatar.
    host_portrait: Option<Arc<str>>,
    /// The same, larger, for the joining screen.
    host_portrait_large: Option<Arc<str>>,
    /// Discord ids the host is willing to be discovered by. Not an access
    /// control boundary on the room itself -- anyone holding the code can still
    /// join -- it only decides who is handed the code without being told it.
    visible_to: Vec<String>,
    diagnostic_session: String,
    viewers: HashMap<String, Viewer>,
}

/// The relay's live rooms by code.
///
/// Alongside the table it counts mutable accesses, so an idle `/presence`
/// wait can tell that nothing changed without taking the lock that every
/// signalling message also needs. The count is bumped by `DerefMut` on the
/// guard rather than at each mutation site, so a new mutation cannot forget
/// it; a mutable access that changes nothing presence-visible (an avatar
/// arriving, say) only costs a waiter one redundant check.
#[derive(Clone, Default)]
pub(crate) struct Rooms(Arc<RoomTable>);

#[derive(Default)]
struct RoomTable {
    rooms: Mutex<HashMap<String, Room>>,
    changes: AtomicU64,
}

impl Rooms {
    pub(crate) async fn lock(&self) -> RoomsGuard<'_> {
        RoomsGuard {
            rooms: self.0.rooms.lock().await,
            changes: &self.0.changes,
        }
    }

    /// Changes only while the lock is held, so a value read before locking
    /// is never newer than the table seen under that lock.
    pub(crate) fn changes(&self) -> u64 {
        self.0.changes.load(Ordering::Relaxed)
    }
}

#[cfg(test)]
impl FromIterator<(String, Room)> for Rooms {
    fn from_iter<I: IntoIterator<Item = (String, Room)>>(rooms: I) -> Self {
        Self(Arc::new(RoomTable {
            rooms: Mutex::new(rooms.into_iter().collect()),
            changes: AtomicU64::new(0),
        }))
    }
}

pub(crate) struct RoomsGuard<'a> {
    rooms: MutexGuard<'a, HashMap<String, Room>>,
    changes: &'a AtomicU64,
}

impl Deref for RoomsGuard<'_> {
    type Target = HashMap<String, Room>;

    fn deref(&self) -> &Self::Target {
        &self.rooms
    }
}

impl DerefMut for RoomsGuard<'_> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        self.changes.fetch_add(1, Ordering::Relaxed);
        &mut self.rooms
    }
}

impl Room {
    /// Whether a viewer joining now would be admitted rather than told the
    /// stream is full. Presence reports the same answer the join path gives.
    fn is_joinable(&self) -> bool {
        self.viewers.len() < ROOM_VIEWER_CAPACITY
    }
}

/// What one friend's stream activity looks like to someone allowed to see it.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
#[serde(tag = "state", rename_all = "lowercase")]
pub(crate) enum Presence {
    /// Not streaming, or streaming somewhere this viewer was not listed.
    /// The two are deliberately indistinguishable: telling a viewer "they are
    /// live but not for you" leaks the thing hiding was meant to hide.
    Offline,
    /// Streaming with room to spare. The code is the join capability, so
    /// releasing it here is what replaces the paste.
    Live { code: String },
    /// Streaming, but at `ROOM_VIEWER_CAPACITY`. Kept distinct from `Live`
    /// because a viewer shown a join button that immediately fails with
    /// "stream is full" was misled by the button.
    Full,
    /// Attached to another stream. The stream and its host are private.
    Watching,
}

/// One friend's answer: their state, plus whatever the relay currently knows
/// about their Discord profile.
///
/// The live room can refresh the host's profile. Watching presence only
/// indicates activity; callers already have the viewer's friend profile.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Found {
    pub(crate) presence: Presence,
    pub(crate) name: Option<String>,
    pub(crate) avatar_url: Option<String>,
}

/// How each id a presence caller asked about is authorized, decided from the
/// caller's canonical relationship rows before the room table is consulted.
#[derive(Debug, Default)]
pub(crate) struct PresenceGrants {
    /// Accepted friends: discoverable in any room, and may report watching.
    pub(crate) accepted: HashSet<String>,
    /// Ids with no relationship row at all. Only the room's own `visible_to`
    /// list can reveal them, which is how pre-friends rooms were discovered.
    pub(crate) legacy: HashSet<String>,
}

/// Resolve what `viewer` may know about each of `ids`, in the order asked.
///
/// Scans the room table once under one lock rather than per id or per grant
/// kind: the table is bounded by the connection semaphore, but a friend list
/// is not, and every waiting `/presence` request repeats this while the room
/// lock is shared with all signalling.
pub(crate) async fn presence(
    rooms: &Rooms,
    viewer: &str,
    ids: &[String],
    grants: &PresenceGrants,
    report_watching: bool,
) -> Vec<Found> {
    if ids.is_empty() {
        return Vec::new();
    }
    let rooms = rooms.lock().await;
    let mut best: HashMap<&str, ((bool, &str), &Room)> = HashMap::new();
    let mut watching = HashSet::new();

    for (code, room) in rooms.iter() {
        if room.host.is_none() {
            continue;
        }
        if report_watching {
            watching.extend(room.viewers.values().filter_map(|viewer| {
                let id = viewer.id.as_deref()?;
                (grants.accepted.contains(id)
                    && Some(id) != room.host_id.as_deref()
                    && !*viewer.tx.disconnect.borrow())
                .then_some(id)
            }));
        }
        let Some(host_id) = room.host_id.as_deref() else {
            continue;
        };
        let visible = grants.accepted.contains(host_id)
            || (grants.legacy.contains(host_id) && room.visible_to.iter().any(|id| id == viewer));
        if !visible {
            continue;
        }
        // One host can hold two rooms open, and iteration order over the table
        // is not stable. Prefer joinable over full so a listed friend keeps the
        // room that can still accept viewers, then the lexically first code so
        // the answer does not flap between polls. Lower ranks win.
        let rank = (!room.is_joinable(), code.as_str());
        if best.get(host_id).is_none_or(|(current, _)| rank < *current) {
            best.insert(host_id, (rank, room));
        }
    }

    ids.iter()
        .map(|id| match best.get(id.as_str()) {
            Some(&((full, code), room)) => Found {
                presence: if full {
                    Presence::Full
                } else {
                    Presence::Live {
                        code: code.to_string(),
                    }
                },
                name: room.host_name.clone(),
                avatar_url: room.host_avatar.clone(),
            },
            None => Found {
                presence: if watching.contains(id.as_str()) {
                    Presence::Watching
                } else {
                    Presence::Offline
                },
                name: None,
                avatar_url: None,
            },
        })
        .collect()
}

/// Legacy discovery only: every id is judged by the room's `visible_to`.
#[cfg(test)]
pub(crate) async fn presence_for(
    rooms: &Rooms,
    viewer: &str,
    ids: &[String],
) -> Vec<(String, Found)> {
    let grants = PresenceGrants {
        legacy: ids.iter().cloned().collect(),
        ..PresenceGrants::default()
    };
    let found = presence(rooms, viewer, ids, &grants, false).await;
    ids.iter().cloned().zip(found).collect()
}

/// Every id is an accepted friend.
#[cfg(test)]
pub(crate) async fn presence_for_friends(
    rooms: &Rooms,
    ids: &[String],
    report_watching: bool,
) -> Vec<(String, Found)> {
    let grants = PresenceGrants {
        accepted: ids.iter().cloned().collect(),
        ..PresenceGrants::default()
    };
    let found = presence(rooms, "", ids, &grants, report_watching).await;
    ids.iter().cloned().zip(found).collect()
}

fn insert_room_with_code(
    rooms: &mut HashMap<String, Room>,
    room: Room,
    mut generate: impl FnMut() -> String,
) -> String {
    loop {
        if let std::collections::hash_map::Entry::Vacant(entry) = rooms.entry(generate()) {
            let code = entry.key().clone();
            entry.insert(room);
            return code;
        }
    }
}

enum Role {
    Host,
    Viewer(String),
}

#[cfg(test)]
mod presence_tests {
    use super::*;

    /// `presence_for` only inspects whether a host exists and counts viewers,
    /// so these channels are never read from and the receivers can go.
    fn tx() -> Tx {
        let (messages, _) = mpsc::channel::<Message>(1);
        let (disconnect, _) = tokio::sync::watch::channel(false);
        Tx {
            messages,
            disconnect,
        }
    }

    fn room(host_id: &str, visible_to: &[&str], viewers: usize) -> Room {
        Room {
            host: Some(tx()),
            host_id: Some(host_id.to_string()),
            visible_to: visible_to.iter().map(|id| id.to_string()).collect(),
            viewers: (0..viewers)
                .map(|n| (format!("viewer{n}"), Viewer::new(tx(), None)))
                .collect(),
            ..Room::default()
        }
    }

    fn rooms(entries: Vec<(&str, Room)>) -> Rooms {
        entries
            .into_iter()
            .map(|(code, room)| (code.to_string(), room))
            .collect()
    }

    /// Most of these assert on state alone; the profile has its own test.
    async fn states(rooms: &Rooms, viewer: &str, ids: &[&str]) -> Vec<(String, Presence)> {
        let ids: Vec<String> = ids.iter().map(|id| id.to_string()).collect();
        presence_for(rooms, viewer, &ids)
            .await
            .into_iter()
            .map(|(id, found)| (id, found.presence))
            .collect()
    }

    /// The whole privacy claim of the feature. If this regresses, knowing a
    /// Discord id -- which is public -- is enough to be handed a join code for
    /// a stranger's stream, which is strictly worse than the paste flow it
    /// replaced.
    #[tokio::test]
    async fn presence_hides_a_room_from_someone_the_host_did_not_list() {
        let rooms = rooms(vec![("ABC-234", room("host", &["friend"], 0))]);

        assert_eq!(
            states(&rooms, "friend", &["host"]).await,
            vec![(
                "host".to_string(),
                Presence::Live {
                    code: "ABC-234".into()
                }
            )]
        );
        assert_eq!(
            states(&rooms, "stranger", &["host"]).await,
            vec![("host".to_string(), Presence::Offline)]
        );
    }

    /// A friend's row shows their Discord name and picture. `identify` only
    /// ever returns the caller's own profile, so going live is the one moment
    /// the relay learns a host's; if it is not carried here there is no lookup
    /// to fall back on and rows would be bare ids forever.
    #[tokio::test]
    async fn presence_carries_the_discord_profile_of_a_live_friend() {
        let mut live = room("host", &["friend"], 0);
        live.host_name = Some("Host Person".into());
        live.host_avatar = Some("https://cdn.discordapp.com/avatars/host/hash.png".into());
        let rooms = rooms(vec![("ABC-234", live)]);

        let found = presence_for(
            &rooms,
            "friend",
            &["host".to_string(), "absent".to_string()],
        )
        .await;

        assert_eq!(found[0].1.name.as_deref(), Some("Host Person"));
        assert_eq!(
            found[0].1.avatar_url.as_deref(),
            Some("https://cdn.discordapp.com/avatars/host/hash.png")
        );
        // Nothing is invented for someone the relay is not currently holding a
        // connection for. The client keeps the last profile it saw instead.
        assert_eq!(found[1].1.name, None);
        assert_eq!(found[1].1.avatar_url, None);
    }

    /// A host who never signed in has no id to be found under. Without the
    /// explicit `host_id` check an anonymous room would answer to whatever the
    /// caller asked for, because `None == None` would have matched.
    #[tokio::test]
    async fn presence_never_reveals_an_anonymous_room() {
        let mut anonymous = room("ignored", &["friend"], 0);
        anonymous.host_id = None;
        let rooms = rooms(vec![("ABC-234", anonymous)]);

        assert_eq!(
            states(&rooms, "friend", &[""]).await,
            vec![("".to_string(), Presence::Offline)]
        );
    }

    /// A friend shown "Live" who clicks and immediately gets "stream is full"
    /// from the join path was misled by the button. The client needs the
    /// distinction to render a disabled state instead.
    #[tokio::test]
    async fn presence_reports_a_full_room_as_full_rather_than_live() {
        let rooms = rooms(vec![(
            "ABC-234",
            room("host", &["friend"], ROOM_VIEWER_CAPACITY),
        )]);

        assert_eq!(
            states(&rooms, "friend", &["host"]).await,
            vec![("host".to_string(), Presence::Full)]
        );
    }

    /// One person can leave a stale host connection open and start a second.
    /// Iteration order over the room table is not stable, so answering with
    /// whichever room came first would flap the friend between joinable and
    /// full on alternate polls.
    #[tokio::test]
    async fn presence_prefers_a_joinable_room_when_a_host_opened_two() {
        let rooms = rooms(vec![
            ("FUL-LLL", room("host", &["friend"], ROOM_VIEWER_CAPACITY)),
            ("ABC-234", room("host", &["friend"], 1)),
        ]);

        for _ in 0..16 {
            assert_eq!(
                states(&rooms, "friend", &["host"]).await,
                vec![(
                    "host".to_string(),
                    Presence::Live {
                        code: "ABC-234".into()
                    }
                )]
            );
        }
    }

    #[tokio::test]
    async fn presence_chooses_the_lexically_first_code_when_two_rooms_are_joinable() {
        let rooms = rooms(vec![
            ("ZZZ-999", room("host", &["friend"], 0)),
            ("AAA-111", room("host", &["friend"], 0)),
        ]);

        assert_eq!(
            states(&rooms, "friend", &["host"]).await,
            vec![(
                "host".to_string(),
                Presence::Live {
                    code: "AAA-111".into()
                }
            )]
        );
    }

    #[tokio::test]
    async fn watching_never_replaces_live_or_full_presence() {
        // A friend can watch from a second socket while hosting. Keep their
        // own stream discoverable even when it has no free viewer slots.
        let mut watched = room("anonymous", &[], 0);
        watched.host_id = None;
        watched
            .viewers
            .insert("viewer".into(), Viewer::new(tx(), Some("friend".into())));
        let rooms = rooms(vec![
            ("AAA-111", watched),
            ("BBB-222", room("friend", &[], ROOM_VIEWER_CAPACITY)),
        ]);
        let ids = ["friend".to_string()];

        assert_eq!(
            presence_for_friends(&rooms, &ids, true).await[0].1.presence,
            Presence::Full
        );
        rooms
            .lock()
            .await
            .get_mut("BBB-222")
            .unwrap()
            .viewers
            .clear();
        assert_eq!(
            presence_for_friends(&rooms, &ids, true).await[0].1.presence,
            Presence::Live {
                code: "BBB-222".into()
            }
        );
        rooms.lock().await.remove("BBB-222");
        assert_eq!(
            presence_for_friends(&rooms, &ids, true).await[0].1.presence,
            Presence::Watching
        );
    }

    /// The server answers accepted friends and legacy `visible_to` ids in one
    /// scan, so the two rules must not leak into each other: an accepted
    /// friend is discoverable without being listed, a legacy id only when
    /// listed, and a repeated id gets the same answer each time it is asked.
    #[tokio::test]
    async fn one_presence_scan_keeps_accepted_and_legacy_rules_apart() {
        let rooms = rooms(vec![
            ("AAA-111", room("friend", &[], 0)),
            ("BBB-222", room("listed", &["me"], 0)),
            ("CCC-333", room("unlisted", &["someone-else"], 0)),
        ]);
        let grants = PresenceGrants {
            accepted: HashSet::from(["friend".to_string()]),
            legacy: HashSet::from(["listed".to_string(), "unlisted".to_string()]),
        };
        let ids = ["friend", "listed", "unlisted", "friend"].map(String::from);

        let found: Vec<_> = presence(&rooms, "me", &ids, &grants, false)
            .await
            .into_iter()
            .map(|found| found.presence)
            .collect();
        let live = |code: &str| Presence::Live { code: code.into() };
        assert_eq!(
            found,
            [
                live("AAA-111"),
                live("BBB-222"),
                Presence::Offline,
                live("AAA-111")
            ]
        );
    }

    /// Idle presence waits skip their check while this count is unchanged. A
    /// read that bumped it would only waste work, but a mutation that missed
    /// it would let a waiter sleep through a friend going live.
    #[tokio::test]
    async fn room_changes_count_mutable_access_but_not_reads() {
        let rooms = rooms(vec![]);
        let before = rooms.changes();
        assert!(rooms.lock().await.get("ABC-234").is_none());
        assert_eq!(rooms.changes(), before);

        rooms
            .lock()
            .await
            .insert("ABC-234".into(), room("host", &[], 0));
        assert_ne!(rooms.changes(), before);
    }

    /// The client renders one row per friend and pairs the answers up by
    /// position. Dropping offline friends from the reply would silently shift
    /// every row after them onto the wrong person.
    #[tokio::test]
    async fn presence_answers_every_requested_id_in_the_order_asked() {
        let rooms = rooms(vec![("ABC-234", room("live", &["friend"], 0))]);
        let asked = [
            "offline".to_string(),
            "live".to_string(),
            "also-offline".to_string(),
        ];

        let found = presence_for(&rooms, "friend", &asked).await;
        let ids: Vec<&str> = found.iter().map(|(id, _)| id.as_str()).collect();
        assert_eq!(ids, ["offline", "live", "also-offline"]);
        assert_eq!(
            found[1].1.presence,
            Presence::Live {
                code: "ABC-234".into()
            }
        );
    }
}

/// Serve one connected peer for its lifetime.
pub(crate) async fn handle_peer(
    socket: WebSocket,
    rooms: Rooms,
    auth: auth::Auth,
    usage: Option<Arc<Meter>>,
) -> Result<()> {
    handle_peer_with(socket, rooms, auth, usage, KEEPALIVE, avatar::fetch).await
}

// The fetch boundary and the timings are injectable so the socket lifecycle
// can be exercised deterministically without making Discord requests or
// waiting out production timeouts. The peer loop still validates each URL
// before calling the fetcher.
async fn handle_peer_with<F, Fut>(
    socket: WebSocket,
    rooms: Rooms,
    auth: auth::Auth,
    usage: Option<Arc<Meter>>,
    keepalive: Keepalive,
    fetch_avatar: F,
) -> Result<()>
where
    F: Fn(reqwest::Url) -> Fut + Send + Sync,
    Fut: std::future::Future<Output = Option<avatar::Portrait>> + Send,
{
    let (mut sink, mut source) = socket.split();
    let (messages, mut rx) = mpsc::channel::<Message>(OUTBOUND_QUEUE_CAPACITY);
    let (disconnect, mut disconnect_rx) = tokio::sync::watch::channel(false);
    let (roster_tx, mut roster_rx) = tokio::sync::watch::channel(None::<WatchRoster>);
    let tx = Tx {
        messages,
        disconnect,
    };

    let writer_disconnect = tx.disconnect.clone();
    let writer = tokio::spawn(async move {
        let mut ping = tokio::time::interval(keepalive.ping);
        ping.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        ping.tick().await;
        loop {
            let msg = tokio::select! {
                // StreamInfo and media signaling must not queue behind roster churn.
                biased;
                msg = rx.recv() => {
                    let Some(msg) = msg else { break };
                    msg
                }
                Ok(()) = roster_rx.changed() => {
                    let roster = roster_rx.borrow_and_update().clone();
                    let Some(roster) = roster else { continue };
                    Message::Text(Signal::WatchRoster { roster }.to_json())
                }
                _ = ping.tick() => Message::Ping(Vec::new()),
            };
            if sink.send(msg).await.is_err() {
                writer_disconnect.send_replace(true);
                break;
            }
        }
    });

    let mut joined: Option<(String, Role)> = None;
    let mut identity: Option<Identity> = None;
    let mut avatar_fetch = None;
    let mut inbound_budget = FixedWindow {
        started: Instant::now(),
        count: 0,
    };

    let idle = tokio::time::sleep(keepalive.idle);
    tokio::pin!(idle);

    let session_result: Result<()> = async {
        loop {
            let msg = tokio::select! {
                biased;
                changed = disconnect_rx.changed() => {
                    if changed.is_err() || *disconnect_rx.borrow() {
                        break;
                    }
                    continue;
                }
                msg = source.next() => {
                    let Some(msg) = msg else { break };
                    idle.as_mut().reset(tokio::time::Instant::now() + keepalive.idle);
                    msg
                }
                () = &mut idle => bail!("peer stopped responding"),
                photo = async {
                    match avatar_fetch.as_mut() {
                        Some(fetch) => fetch.await,
                        None => std::future::pending::<Option<avatar::Portrait>>().await,
                    }
                } => {
                    avatar_fetch = None;
                    if let (Some(photo), Some((code, role))) = (photo, &joined) {
                        if let Some(room) = rooms.lock().await.get_mut(code) {
                            match role {
                                Role::Host => room.set_host_portrait(&tx, photo),
                                Role::Viewer(peer) => {
                                    room.set_viewer_avatar(peer, &roster_tx, photo.small)
                                }
                            }
                        }
                    }
                    continue;
                }
            };
            let Message::Text(text) = msg? else { continue };
            if !inbound_budget.allow(Instant::now()) {
                bail!("signalling rate limit exceeded");
            }
            let signal: Signal = match serde_json::from_str(&text) {
                Ok(s) => s,
                Err(err) => {
                    let _ = tx.try_send(Message::Text(
                        Signal::Error {
                            message: format!("bad message: {err}"),
                        }
                        .to_json(),
                    ));
                    continue;
                }
            };

            match signal {
                Signal::Authenticate { session } => {
                    // A later failed/revoked authentication must not leave an
                    // earlier successful identity attached to this socket.
                    identity = None;
                    match auth.identify(&session).await {
                        Some(found) => {
                            let _ = tx.try_send(Message::Text(
                                Signal::Authenticated {
                                    name: found.name.clone(),
                                }
                                .to_json(),
                            ));
                            identity = Some(found);
                        }
                        None => {
                            // Identity is optional. An expired token must not
                            // prevent older clients from hosting or watching.
                        }
                    }
                }
                Signal::Host { visible_to } => {
                    if joined.is_some() {
                        bail!("peer attempted to change signalling role");
                    }
                    let diagnostic_session = generate_diagnostic_session();
                    let name = identity.as_ref().map(|i| i.name.clone());
                    let host_id = identity.as_ref().map(|i| i.id.clone());
                    let host_avatar = identity.as_ref().and_then(|i| i.avatar_url.clone());
                    let portrait_url = identity
                        .as_ref()
                        .and_then(avatar::discord_url)
                        .map(|url| avatar::host_portrait_url(&url));
                    let code = {
                        let mut rooms = rooms.lock().await;
                        let code = insert_room_with_code(
                            &mut rooms,
                            Room {
                                host: Some(tx.clone()),
                                host_name: name,
                                host_id,
                                host_avatar,
                                host_portrait: None,
                                host_portrait_large: None,
                                visible_to,
                                diagnostic_session: diagnostic_session.clone(),
                                viewers: HashMap::new(),
                            },
                            generate_code,
                        );
                        if let Some(usage) = &usage {
                            usage.record(Change::RoomOpened);
                        }
                        code
                    };
                    joined = Some((code.clone(), Role::Host));
                    if let Some(url) = portrait_url {
                        avatar_fetch = Some(Box::pin(fetch_avatar(url)));
                    }
                    tx.try_send(Message::Text(
                        Signal::Hosting {
                            code,
                            diagnostic_session: Some(diagnostic_session),
                        }
                        .to_json(),
                    ))?;
                }
                Signal::Join { code, watch_roster } => {
                    if joined.is_some() {
                        bail!("peer attempted to change signalling role");
                    }
                    let code = code.trim().to_ascii_uppercase();
                    let mut rooms = rooms.lock().await;
                    match rooms.get_mut(&code) {
                        Some(room) if room.host.is_some() && room.is_joinable() => {
                            let peer = loop {
                                let peer = generate_peer_id();
                                if !room.viewers.contains_key(&peer) {
                                    break peer;
                                }
                            };
                            let host_name = room.host_name.clone();
                            let host_id = room.host_id.clone();
                            let host_avatar = room.host_avatar.clone();
                            let diagnostic_session = room.diagnostic_session.clone();
                            let id = identity.as_ref().map(|i| i.id.clone());

                            if let Some(host) = &room.host {
                                host.try_send_to_host(Message::Text(
                                    Signal::ViewerJoined {
                                        peer: peer.clone(),
                                        name: identity.as_ref().map(|i| i.name.clone()),
                                        id: id.clone(),
                                        avatar_url: identity
                                            .as_ref()
                                            .and_then(|i| i.avatar_url.clone()),
                                    }
                                    .to_json(),
                                ))?;
                            }
                            // Keep the room lock through insertion so the host
                            // cannot route its first reply before we attach.
                            let first = room.viewers.is_empty();
                            let mut viewer = Viewer::new(tx.clone(), id);
                            let viewer_profile = identity
                                .as_ref()
                                .and_then(|identity| ViewerProfile::new(identity, watch_roster));
                            if let Some(profile) = &viewer_profile {
                                viewer.profile = Some(profile.clone());
                            }
                            if watch_roster {
                                viewer.roster = Some(RosterSubscriber::new(
                                    roster_tx.clone(),
                                    identity.as_ref(),
                                ));
                            }
                            room.viewers.insert(peer.clone(), viewer);
                            let viewer_avatar_url = room.begin_viewer_avatar_fetch(&peer);
                            if let Some(usage) = &usage {
                                usage.record(Change::ViewerJoined { first });
                            }
                            joined = Some((code, Role::Viewer(peer)));
                            tx.try_send(Message::Text(
                                Signal::StreamInfo {
                                    host_name,
                                    host_id,
                                    host_avatar,
                                    diagnostic_session: Some(diagnostic_session),
                                }
                                .to_json(),
                            ))?;
                            room.update_watch_rosters();
                            if let Some(url) = viewer_avatar_url {
                                avatar_fetch = Some(Box::pin(fetch_avatar(url)));
                            }
                        }
                        Some(room) if room.host.is_some() => {
                            tx.try_send(Message::Text(
                                Signal::Error {
                                    message: "stream is full".into(),
                                }
                                .to_json(),
                            ))?;
                        }
                        _ => {
                            tx.try_send(Message::Text(
                                Signal::Error {
                                    message: format!("no stream with code {code}"),
                                }
                                .to_json(),
                            ))?;
                        }
                    }
                }
                Signal::ShareViewerProfile { enabled } => {
                    let Some((code, Role::Viewer(peer))) = &joined else {
                        continue;
                    };
                    let url = rooms
                        .lock()
                        .await
                        .get_mut(code)
                        .and_then(|room| room.set_viewer_profile_sharing(peer, enabled));
                    if !enabled {
                        avatar_fetch = None;
                    } else if let Some(url) = url {
                        avatar_fetch = Some(Box::pin(fetch_avatar(url)));
                    }
                }
                // Roster snapshots originate here and never enter peer routing.
                Signal::WatchRoster { .. } => {}
                other => {
                    let Some((code, role)) = &joined else {
                        bail!("message before joining a room");
                    };
                    // Only negotiation is routed between peers. Everything
                    // else is the relay's to say: forwarded as sent, a viewer
                    // could announce invented viewers or a different room code.
                    if other.peer_id().is_none() {
                        continue;
                    }
                    let rooms = rooms.lock().await;
                    let Some(room) = rooms.get(code) else {
                        continue;
                    };

                    match role {
                        Role::Host => {
                            if let Some(target) =
                                other.peer_id().and_then(|id| room.viewers.get(id))
                            {
                                let _ = target.tx.try_send(Message::Text(other.to_json()));
                            }
                        }
                        Role::Viewer(peer) => {
                            if let Some(host) = &room.host {
                                host.try_send_to_host(Message::Text(
                                    other.with_peer(peer).to_json(),
                                ))?;
                            }
                        }
                    }
                }
            }
        }
        Ok(())
    }
    .await;
    drop(avatar_fetch);

    match joined {
        Some((code, Role::Host)) => {
            let room = {
                let mut rooms = rooms.lock().await;
                let room = rooms.remove(&code);
                if let (Some(usage), Some(room)) = (&usage, &room) {
                    usage.record(Change::RoomClosed {
                        viewers: room.viewers.len() as u64,
                    });
                }
                room
            };
            if let Some(room) = room {
                let ended = Signal::Error {
                    message: "The stream ended".into(),
                }
                .to_json();
                for viewer in room.viewers.into_values() {
                    let _ = viewer.tx.try_send(Message::Text(ended.clone()));
                }
            }
            println!("[signal] room closed");
        }
        Some((code, Role::Viewer(peer))) => {
            let mut rooms = rooms.lock().await;
            if let Some(room) = rooms.get_mut(&code).and_then(|room| {
                room.viewers.remove(&peer)?;
                Some(room)
            }) {
                if let Some(usage) = &usage {
                    usage.record(Change::ViewerLeft {
                        last: room.viewers.is_empty(),
                    });
                }
                if let Some(host) = &room.host {
                    let _ =
                        host.try_send_to_host(Message::Text(Signal::ViewerLeft { peer }.to_json()));
                }
                room.update_watch_rosters();
            }
        }
        None => {}
    }
    stop_writer(writer).await;
    session_result
}

async fn stop_writer(writer: tokio::task::JoinHandle<()>) {
    writer.abort();
    let _ = writer.await;
}

#[cfg(test)]
#[path = "relay_tests.rs"]
mod tests;
