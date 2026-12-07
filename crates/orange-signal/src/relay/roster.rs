use super::{avatar, Identity, Room, Tx, WatchRoster};
use crate::WatchProfile;
use reqwest::Url;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::watch;

#[derive(Clone)]
pub(super) struct ViewerProfile {
    pub(super) name: Option<String>,
    avatar_url: Option<Url>,
    pub(super) avatar: Option<Arc<str>>,
    pub(super) sharing_profile: bool,
    pub(super) can_hide: bool,
    last_avatar_attempt: Option<Instant>,
}

impl ViewerProfile {
    pub(super) fn new(identity: &Identity, can_hide: bool) -> Option<Self> {
        let name = display_name(&identity.name);
        let profile = Self {
            name,
            avatar_url: avatar::discord_url(identity),
            avatar: None,
            sharing_profile: true,
            can_hide,
            last_avatar_attempt: None,
        };
        profile.name.as_ref()?;
        Some(profile)
    }

    fn shared_profile(&self) -> Option<WatchProfile> {
        self.sharing_profile.then_some(())?;
        Some(WatchProfile {
            name: self.name.clone()?,
            avatar: self.avatar.clone(),
        })
    }

    fn begin_avatar_fetch(&mut self) -> Option<Url> {
        if self.avatar.is_some()
            || self
                .last_avatar_attempt
                .is_some_and(|last| last.elapsed() < Duration::from_secs(5))
        {
            return None;
        }
        let url = self.avatar_url.clone()?;
        self.last_avatar_attempt = Some(Instant::now());
        Some(url)
    }
}

pub(super) struct RosterSubscriber {
    snapshot: watch::Sender<Option<WatchRoster>>,
    name: Option<String>,
    avatar_url: Option<Url>,
    avatar: Option<Arc<str>>,
    last_avatar_attempt: Option<Instant>,
    sharing_profile: bool,
}

impl RosterSubscriber {
    pub(super) fn new(
        snapshot: watch::Sender<Option<WatchRoster>>,
        identity: Option<&Identity>,
    ) -> Self {
        let name = identity.and_then(|identity| display_name(&identity.name));
        Self {
            snapshot,
            name: name.clone(),
            avatar_url: identity.and_then(avatar::discord_url),
            avatar: None,
            last_avatar_attempt: None,
            sharing_profile: name.is_some(),
        }
    }

    fn shared_profile(&self) -> Option<WatchProfile> {
        self.sharing_profile.then_some(())?;
        Some(WatchProfile {
            name: self.name.clone()?,
            avatar: self.avatar.clone(),
        })
    }

    fn begin_avatar_fetch(&mut self) -> Option<Url> {
        if self.avatar.is_some()
            || self
                .last_avatar_attempt
                .is_some_and(|last| last.elapsed() < Duration::from_secs(5))
        {
            return None;
        }
        let url = self.avatar_url.clone()?;
        self.last_avatar_attempt = Some(Instant::now());
        Some(url)
    }
}

impl Room {
    pub(super) fn set_host_portrait(&mut self, owner: &Tx, portrait: avatar::Portrait) {
        if self
            .host
            .as_ref()
            .is_some_and(|host| host.messages.same_channel(&owner.messages))
        {
            self.host_portrait = Some(portrait.small.into());
            self.host_portrait_large = portrait.large.map(Into::into);
            self.update_watch_rosters();
        }
    }

    pub(super) fn update_watch_rosters(&self) {
        let mut viewers: Vec<_> = self.viewers.iter().collect();
        viewers.sort_unstable_by_key(|(peer, viewer)| (viewer.joined_at, *peer));
        for &(peer, viewer) in &viewers {
            let Some(subscriber) = &viewer.roster else {
                continue;
            };
            let others = viewers
                .iter()
                .filter(|(other_peer, other)| {
                    *other_peer != peer && (viewer.id.is_none() || viewer.id != other.id)
                })
                .map(|(_, other)| {
                    other
                        .profile
                        .as_ref()
                        .and_then(ViewerProfile::shared_profile)
                        .or_else(|| {
                            other
                                .roster
                                .as_ref()
                                .and_then(RosterSubscriber::shared_profile)
                        })
                })
                .collect();
            let (can_hide, sharing_profile) = viewer
                .profile
                .as_ref()
                .map(|profile| (profile.can_hide, profile.sharing_profile))
                .unwrap_or((subscriber.name.is_some(), subscriber.sharing_profile));
            let roster = Some(WatchRoster {
                others,
                can_share_profile: can_hide,
                sharing_profile,
                host_portrait: self.host_portrait.clone(),
                host_portrait_large: self.host_portrait_large.clone(),
            });
            subscriber.snapshot.send_if_modified(|previous| {
                if *previous == roster {
                    return false;
                }
                *previous = roster;
                true
            });
        }
    }

    pub(super) fn set_viewer_profile_sharing(&mut self, peer: &str, enabled: bool) -> Option<Url> {
        let viewer = self.viewers.get_mut(peer)?;
        let fetch =
            if let Some(profile) = viewer.profile.as_mut() {
                if !profile.can_hide || profile.sharing_profile == enabled {
                    None
                } else {
                    profile.sharing_profile = enabled;
                    if let Some(subscriber) = viewer.roster.as_mut() {
                        subscriber.sharing_profile = enabled;
                    }
                    if enabled {
                        profile.last_avatar_attempt = None;
                        profile.begin_avatar_fetch()
                    } else {
                        None
                    }
                }
            } else if let Some(subscriber) = viewer.roster.as_mut().filter(|subscriber| {
                subscriber.name.is_some() && subscriber.sharing_profile != enabled
            }) {
                subscriber.sharing_profile = enabled;
                if enabled {
                    subscriber.begin_avatar_fetch()
                } else {
                    None
                }
            } else {
                None
            };
        self.update_watch_rosters();
        fetch
    }

    pub(super) fn begin_viewer_avatar_fetch(&mut self, peer: &str) -> Option<Url> {
        let viewer = self.viewers.get_mut(peer)?;
        if let Some(profile) = viewer
            .profile
            .as_mut()
            .filter(|profile| profile.sharing_profile)
        {
            profile.begin_avatar_fetch()
        } else if let Some(subscriber) = viewer
            .roster
            .as_mut()
            .filter(|subscriber| subscriber.sharing_profile)
        {
            subscriber.begin_avatar_fetch()
        } else {
            None
        }
    }

    pub(super) fn set_viewer_avatar(
        &mut self,
        peer: &str,
        owner: &watch::Sender<Option<WatchRoster>>,
        avatar: String,
    ) {
        let mut completed = false;
        if let Some(viewer) = self.viewers.get_mut(peer) {
            if let Some(profile) = viewer
                .profile
                .as_mut()
                .filter(|profile| profile.sharing_profile)
            {
                let belongs_to_owner = viewer
                    .roster
                    .as_ref()
                    .is_none_or(|subscriber| subscriber.snapshot.same_channel(owner));
                if belongs_to_owner {
                    profile.avatar = Some(avatar.clone().into());
                    completed = true;
                }
            } else if let Some(subscriber) = viewer.roster.as_mut().filter(|subscriber| {
                subscriber.sharing_profile && subscriber.snapshot.same_channel(owner)
            }) {
                // A room publishes one snapshot per viewer. Share pixel storage
                // across those snapshots instead of copying every portrait.
                subscriber.avatar = Some(avatar.into());
                completed = true;
            }
        }
        if completed {
            self.update_watch_rosters();
        }
    }
}

fn display_name(name: &str) -> Option<String> {
    let mut clean: String = name
        .chars()
        .filter(|ch| {
            !ch.is_control()
                && !matches!(ch, '\u{061c}' | '\u{200e}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        })
        .skip_while(|ch| ch.is_whitespace())
        .take(32)
        .collect();
    clean.truncate(clean.trim_end().len());
    (!clean.is_empty()).then_some(clean)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::relay::{Tx, Viewer};
    use tokio::sync::mpsc;

    #[test]
    fn host_portrait_reaches_current_and_late_roster_subscribers_only_for_its_room() {
        // A completed host fetch must not update a replacement room, and a
        // late join must see the same portrait without a second download.
        let channel = || {
            let (messages, _) = mpsc::channel(1);
            let (disconnect, _) = watch::channel(false);
            Tx {
                messages,
                disconnect,
            }
        };
        let host = channel();
        let stranger = channel();
        let (snapshot, view) = watch::channel(None);
        let mut viewer = Viewer::new(channel(), None);
        viewer.roster = Some(RosterSubscriber::new(snapshot, None));
        let mut room = Room {
            host: Some(host.clone()),
            viewers: [("first".into(), viewer)].into(),
            ..Room::default()
        };
        room.update_watch_rosters();
        assert!(view.borrow().as_ref().unwrap().host_portrait.is_none());
        let portrait = avatar::Portrait {
            small: "/".repeat(3072),
            large: Some("+".repeat(49_152)),
        };
        room.set_host_portrait(&stranger, portrait.clone());
        assert!(view.borrow().as_ref().unwrap().host_portrait.is_none());
        room.set_host_portrait(&host, portrait);
        assert_eq!(
            view.borrow().as_ref().unwrap().host_portrait.as_deref(),
            Some("/".repeat(3072).as_str())
        );
        assert_eq!(
            view.borrow()
                .as_ref()
                .unwrap()
                .host_portrait_large
                .as_deref(),
            Some("+".repeat(49_152).as_str())
        );

        let (late_snapshot, late_view) = watch::channel(None);
        let mut late = Viewer::new(channel(), None);
        late.roster = Some(RosterSubscriber::new(late_snapshot, None));
        room.viewers.insert("late".into(), late);
        room.update_watch_rosters();
        assert_eq!(
            *late_view.borrow().as_ref().unwrap(),
            WatchRoster {
                others: vec![None],
                ..view.borrow().as_ref().unwrap().clone()
            }
        );
    }

    #[test]
    fn a_completed_portrait_is_room_local_and_never_reappears_after_revocation() {
        let (owner, _) = watch::channel(None);
        let (guest, guest_view) = watch::channel(None);
        let identity = Identity {
            id: "123".into(),
            name: "Ana".into(),
            avatar_url: Some("https://cdn.discordapp.com/avatars/123/0123456789abcdef0123456789abcdef.png?size=64".into()),
        };
        let (messages, _) = mpsc::channel(1);
        let (disconnect, _) = watch::channel(false);
        let tx = Tx {
            messages,
            disconnect,
        };
        let mut named = Viewer::new(tx.clone(), Some(identity.id.clone()));
        named.roster = Some(RosterSubscriber::new(owner.clone(), Some(&identity)));
        named.profile = ViewerProfile::new(&identity, true);
        let mut unnamed = Viewer::new(tx, None);
        unnamed.roster = Some(RosterSubscriber::new(guest.clone(), None));
        let mut room = Room {
            viewers: [("named".into(), named), ("guest".into(), unnamed)].into(),
            ..Room::default()
        };
        let visible = || guest_view.borrow().as_ref().unwrap().others[0].clone();
        let photo = "/".repeat(3072);

        room.update_watch_rosters();
        assert_eq!(visible().unwrap().name, "Ana");
        assert!(visible().unwrap().avatar.is_none());
        assert!(room.set_viewer_profile_sharing("named", false).is_none());
        assert!(visible().is_none());
        assert!(room.set_viewer_profile_sharing("named", true).is_some());
        room.set_viewer_avatar("named", &guest, photo.clone());
        assert!(visible().unwrap().avatar.is_none());
        room.set_viewer_avatar("named", &owner, photo.clone());
        assert_eq!(visible().unwrap().avatar.as_deref(), Some(photo.as_str()));

        room.set_viewer_profile_sharing("named", false);
        room.set_viewer_avatar("named", &owner, photo);
        assert!(visible().is_none());
        room.viewers.remove("named");
        room.set_viewer_avatar("named", &owner, "late".into());
        room.update_watch_rosters();
        assert!(guest_view.borrow().as_ref().unwrap().others.is_empty());
    }

    #[test]
    fn same_account_connections_do_not_list_one_another_in_their_room_rosters() {
        let channel = || {
            let (messages, _) = mpsc::channel(1);
            let (disconnect, _) = watch::channel(false);
            Tx {
                messages,
                disconnect,
            }
        };
        let identity = Identity {
            id: "123".into(),
            name: "Ana".into(),
            avatar_url: None,
        };

        let (first_owner, first_view) = watch::channel(None);
        let mut first = Viewer::new(channel(), Some(identity.id.clone()));
        first.profile = ViewerProfile::new(&identity, true);
        first.roster = Some(RosterSubscriber::new(first_owner, Some(&identity)));

        let (second_owner, second_view) = watch::channel(None);
        let mut second = Viewer::new(channel(), Some(identity.id.clone()));
        second.profile = ViewerProfile::new(&identity, true);
        second.roster = Some(RosterSubscriber::new(second_owner, Some(&identity)));

        let mut guest = Viewer::new(channel(), None);
        let (guest_owner, guest_view) = watch::channel(None);
        guest.roster = Some(RosterSubscriber::new(guest_owner, None));

        let room = Room {
            viewers: [
                ("first".into(), first),
                ("second".into(), second),
                ("guest".into(), guest),
            ]
            .into(),
            ..Room::default()
        };
        room.update_watch_rosters();

        assert_eq!(first_view.borrow().as_ref().unwrap().others, vec![None]);
        assert_eq!(second_view.borrow().as_ref().unwrap().others, vec![None]);
        assert_eq!(
            guest_view.borrow().as_ref().unwrap().others,
            vec![
                Some(WatchProfile {
                    name: "Ana".into(),
                    avatar: None,
                }),
                Some(WatchProfile {
                    name: "Ana".into(),
                    avatar: None,
                }),
            ]
        );
    }

    #[test]
    fn authenticated_profile_updates_do_not_cross_unrelated_room_boundaries() {
        let channel = || {
            let (messages, _) = mpsc::channel(1);
            let (disconnect, _) = watch::channel(false);
            Tx {
                messages,
                disconnect,
            }
        };
        let identity = Identity {
            id: "123".into(),
            name: "Ana".into(),
            avatar_url: None,
        };

        let (named_owner, named_view) = watch::channel(None);
        let mut named = Viewer::new(channel(), Some(identity.id.clone()));
        named.profile = ViewerProfile::new(&identity, true);
        named.roster = Some(RosterSubscriber::new(named_owner, Some(&identity)));

        let (room_one_guest_owner, room_one_guest_view) = watch::channel(None);
        let mut room_one_guest = Viewer::new(channel(), None);
        room_one_guest.roster = Some(RosterSubscriber::new(room_one_guest_owner, None));

        let (room_two_guest_owner, room_two_guest_view) = watch::channel(None);
        let mut room_two_guest = Viewer::new(channel(), None);
        room_two_guest.roster = Some(RosterSubscriber::new(room_two_guest_owner, None));

        let room_one = Room {
            viewers: [("named".into(), named), ("guest".into(), room_one_guest)].into(),
            ..Room::default()
        };
        let room_two = Room {
            viewers: [("guest".into(), room_two_guest)].into(),
            ..Room::default()
        };

        room_one.update_watch_rosters();
        room_two.update_watch_rosters();

        assert_eq!(
            room_one_guest_view.borrow().as_ref().unwrap().others,
            vec![Some(WatchProfile {
                name: "Ana".into(),
                avatar: None,
            })]
        );
        assert!(room_two_guest_view
            .borrow()
            .as_ref()
            .unwrap()
            .others
            .is_empty());
        assert!(named_view.borrow().as_ref().unwrap().others.len() == 1);
    }
}
