//! Signalling: how two peers find each other and exchange SDP.
//!
//! The relay is deliberately dumb about media. It matches peers by room code
//! and forwards a few kilobytes of handshake; video goes directly peer to
//! peer. Identity is layered on top: peers may authenticate with a Discord
//! session so that names appear instead of opaque ids.
//!
//! Note that identity is **not** an access control boundary here. Possession
//! of the room code still grants access; logging in only attaches a name to
//! whoever turns up.

mod auth;
mod client;
mod diagnostics;
mod protocol;
mod relay;
mod releases;
mod server;
mod social;
mod store;
mod usage;
mod versions;

pub use client::{connect, SignalClient};
pub use protocol::{
    decode_host_portrait, decode_watch_avatar, Signal, WatchProfile, WatchRoster,
    HOST_PORTRAIT_SIDE, MAX_CO_VIEWERS, WATCH_AVATAR_SIDE,
};
pub use server::serve;
