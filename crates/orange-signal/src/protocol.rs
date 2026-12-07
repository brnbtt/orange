use base64::{engine::general_purpose::STANDARD, Engine};
use serde::{Deserialize, Serialize};
use std::sync::Arc;

pub const MAX_CO_VIEWERS: usize = 15;
pub const WATCH_AVATAR_SIDE: usize = 24;
pub(crate) const WATCH_AVATAR_BYTES: usize = WATCH_AVATAR_SIDE * WATCH_AVATAR_SIDE * 4;
/// The host's portrait on the joining screen is drawn 56 logical pixels wide,
/// 112 physical pixels at 200%; enlarged from 24 it was a blur.
pub const HOST_PORTRAIT_SIDE: usize = 96;
const HOST_PORTRAIT_BYTES: usize = HOST_PORTRAIT_SIDE * HOST_PORTRAIT_SIDE * 4;

/// A room-only view of other viewers. Null entries are anonymous guests.
/// Authenticated identities default to visible regardless of friendship.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WatchRoster {
    pub others: Vec<Option<WatchProfile>>,
    pub can_share_profile: bool,
    /// Whether this roster-capable viewer is currently publishing its profile.
    pub sharing_profile: bool,
    /// The host's normalized 24 × 24 RGBA portrait, never an image URL.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host_portrait: Option<Arc<str>>,
    /// The same portrait at `HOST_PORTRAIT_SIDE`, when the source was large
    /// enough. Older viewers ignore it and keep the 24 × 24 one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host_portrait_large: Option<Arc<str>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WatchProfile {
    pub name: String,
    /// Base64-encoded straight RGBA pixels, exactly 24 × 24. No URL or image metadata.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub avatar: Option<Arc<str>>,
}

pub fn decode_watch_avatar(encoded: &str) -> Option<[u8; WATCH_AVATAR_BYTES]> {
    let mut pixels = [0; WATCH_AVATAR_BYTES];
    decode_exact(encoded, &mut pixels)?;
    Some(pixels)
}

/// Straight RGBA pixels, exactly `HOST_PORTRAIT_SIDE` square.
pub fn decode_host_portrait(encoded: &str) -> Option<Vec<u8>> {
    let mut pixels = vec![0; HOST_PORTRAIT_BYTES];
    decode_exact(encoded, &mut pixels)?;
    Some(pixels)
}

fn decode_exact(encoded: &str, pixels: &mut [u8]) -> Option<()> {
    // Both byte counts are multiples of three, so the encoding has no padding.
    if encoded.len() != pixels.len() / 3 * 4 {
        return None;
    }
    let written = STANDARD.decode_slice(encoded, pixels).ok()?;
    (written == pixels.len()).then_some(())
}

/// Messages exchanged between peers and the relay.
///
/// Anything carrying a `peer` field is routed: a host may be talking to several
/// viewers at once, so SDP and ICE must say which conversation they belong to.
/// Viewers do not know their own id - the relay stamps it on the way through.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum Signal {
    /// Peer -> server, optional first message: prove who you are.
    Authenticate { session: String },
    /// Server -> peer: identity accepted.
    Authenticated { name: String },
    /// Host -> server: open a room.
    ///
    /// `visible_to` lists the Discord ids allowed to discover this room through
    /// `/presence`. The friend list lives on the host's machine, so the host is
    /// the only thing that knows it; the relay just indexes what it is told.
    /// Empty means the room is discoverable by nobody and can only be joined by
    /// someone who was given the code, which is what every pre-friends client
    /// sends and what an anonymous host gets.
    Host {
        #[serde(default)]
        visible_to: Vec<String>,
    },
    /// Server -> host: the room is open under this code.
    Hosting {
        code: String,
        #[serde(default)]
        diagnostic_session: Option<String>,
    },
    /// Viewer -> server: join a room.
    Join {
        code: String,
        /// True for current roster-capable clients. False means a legacy or
        /// headless client; the relay may include its authenticated identity
        /// in snapshots for current viewers, but sends it no roster control.
        #[serde(default, skip_serializing_if = "is_false")]
        watch_roster: bool,
    },
    /// Server -> viewer: whose stream this is.
    StreamInfo {
        #[serde(default)]
        host_name: Option<String>,
        /// Discord id and avatar of the host, so a viewer who joined by code
        /// can offer to keep them. Absent for an anonymous host.
        #[serde(default)]
        host_id: Option<String>,
        #[serde(default)]
        host_avatar: Option<String>,
        #[serde(default)]
        diagnostic_session: Option<String>,
    },
    /// Server -> opted-in viewer: replace its room roster after admission or a change.
    WatchRoster { roster: WatchRoster },
    /// Joined viewer -> server: show or hide its authenticated profile in this room.
    ShareViewerProfile { enabled: bool },
    /// Server -> host: a viewer arrived, start negotiating with it.
    ViewerJoined {
        peer: String,
        #[serde(default)]
        name: Option<String>,
        /// The mirror of `StreamInfo`'s host fields: enough for the host to
        /// offer to keep a viewer who arrived with a code. `peer` is a routing
        /// id the relay reassigns every session and is useless as an identity.
        #[serde(default)]
        id: Option<String>,
        #[serde(default)]
        avatar_url: Option<String>,
    },
    /// Server -> host: a viewer disconnected, tear its branch down.
    ViewerLeft { peer: String },
    /// Either direction: session description.
    Sdp {
        #[serde(default)]
        peer: String,
        kind: String,
        sdp: String,
    },
    /// Either direction: ICE candidate.
    Ice {
        #[serde(default)]
        peer: String,
        mline: u32,
        candidate: String,
    },
    /// Server -> peer: something went wrong.
    Error { message: String },
}

fn is_false(value: &bool) -> bool {
    !value
}

impl Signal {
    pub(super) fn to_json(&self) -> String {
        serde_json::to_string(self).unwrap_or_default()
    }

    /// Overwrite the routing id, so a viewer cannot claim to be another peer.
    pub(super) fn with_peer(self, id: &str) -> Self {
        match self {
            Signal::Sdp { kind, sdp, .. } => Signal::Sdp {
                peer: id.to_string(),
                kind,
                sdp,
            },
            Signal::Ice {
                mline, candidate, ..
            } => Signal::Ice {
                peer: id.to_string(),
                mline,
                candidate,
            },
            other => other,
        }
    }

    pub(super) fn peer_id(&self) -> Option<&str> {
        match self {
            Signal::Sdp { peer, .. } | Signal::Ice { peer, .. } => Some(peer),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn full_room_portraits_keep_roster_snapshots_small() {
        let avatar = STANDARD.encode([1; WATCH_AVATAR_BYTES]);
        assert!(decode_watch_avatar(&avatar).is_some());
        assert!(decode_watch_avatar(&format!("{avatar}a")).is_none());
        assert!(decode_watch_avatar(&"%".repeat(avatar.len())).is_none());
        let large = STANDARD.encode(vec![1; HOST_PORTRAIT_BYTES]);
        assert!(decode_host_portrait(&large).is_some());
        assert!(decode_host_portrait(&avatar).is_none());
        assert!(decode_watch_avatar(&large).is_none());

        let roster = |host_portrait_large: Option<Arc<str>>| {
            Signal::WatchRoster {
                roster: WatchRoster {
                    others: vec![
                        Some(WatchProfile {
                            name: "🌕".repeat(32),
                            avatar: Some(avatar.clone().into())
                        });
                        MAX_CO_VIEWERS
                    ],
                    can_share_profile: true,
                    sharing_profile: true,
                    host_portrait: Some(avatar.clone().into()),
                    host_portrait_large,
                },
            }
            .to_json()
        };
        // A relay that could not fetch a large portrait sends what it always did.
        assert!(roster(None).len() < 64 * 1024);
        // The 64 KiB limit is on what the relay accepts (`server.rs`); viewers
        // connect with tungstenite's default 64 MiB. The large portrait still
        // keeps a full room's snapshot small.
        let message = roster(Some(large.into()));
        assert!(message.len() < 128 * 1024);
        assert!(matches!(
            serde_json::from_str::<Signal>(&message).unwrap(),
            Signal::WatchRoster { .. }
        ));
    }

    #[test]
    fn host_portrait_is_optional_for_old_roster_clients_and_old_relays() {
        // Existing roster-aware viewers ignore the new field; new viewers
        // retain the initial when an older relay omits it.
        #[derive(Deserialize)]
        struct LegacyRoster {
            others: Vec<Option<WatchProfile>>,
            can_share_profile: bool,
            sharing_profile: bool,
        }
        let old = r#"{"others":[],"can_share_profile":false,"sharing_profile":false}"#;
        let mut current: WatchRoster = serde_json::from_str(old).unwrap();
        assert!(current.host_portrait.is_none());
        current.host_portrait = Some("/".repeat(3072).into());
        let legacy: LegacyRoster =
            serde_json::from_str(&serde_json::to_string(&current).unwrap()).unwrap();
        assert!(legacy.others.is_empty());
        assert!(!legacy.can_share_profile);
        assert!(!legacy.sharing_profile);
    }

    #[test]
    fn legacy_join_keeps_its_wire_shape_and_accepts_roster_opt_in() {
        const LEGACY: &str = r#"{"type":"join","code":"ABC-234"}"#;
        let join: Signal = serde_json::from_str(LEGACY).unwrap();
        assert!(matches!(
            join,
            Signal::Join {
                watch_roster: false,
                ..
            }
        ));
        assert_eq!(join.to_json(), LEGACY);

        #[derive(Deserialize)]
        #[serde(tag = "type", rename_all = "lowercase")]
        enum LegacySignal {
            Join { code: String },
        }
        let modern = Signal::Join {
            code: "ABC-234".into(),
            watch_roster: true,
        };
        let LegacySignal::Join { code } = serde_json::from_str(&modern.to_json()).unwrap();
        assert_eq!(code, "ABC-234");
    }

    #[test]
    fn legacy_session_messages_deserialize_without_diagnostic_session() {
        let hosting: Signal =
            serde_json::from_str(r#"{"type":"hosting","code":"ABC-234"}"#).unwrap();
        let Signal::Hosting {
            diagnostic_session: hosting_session,
            ..
        } = hosting
        else {
            panic!("expected hosting signal");
        };
        assert_eq!(hosting_session, None);

        let stream_info: Signal =
            serde_json::from_str(r#"{"type":"streaminfo","host_name":null}"#).unwrap();
        let Signal::StreamInfo {
            diagnostic_session: viewer_session,
            ..
        } = stream_info
        else {
            panic!("expected stream info signal");
        };
        assert_eq!(viewer_session, None);
    }

    /// Every shipped client sends the bare `{"type":"host"}`, and the relay is
    /// deployed independently of them. Without the default a relay carrying
    /// this change would reject every existing installation's host request.
    #[test]
    fn a_host_request_from_a_client_that_predates_friends_still_opens_a_room() {
        let host: Signal = serde_json::from_str(r#"{"type":"host"}"#).unwrap();
        let Signal::Host { visible_to } = host else {
            panic!("expected host signal");
        };
        assert!(visible_to.is_empty());
    }
}
