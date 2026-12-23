//! orange client - the host-side UI.
//!
//! GPUI fits here precisely because there is no video: this is ordinary UI.
//! The viewer window stays native because GPUI's `Surface` element has no
//! Windows implementation - its only variant is macOS-gated.

// Without this the binary is a console application and Windows opens a black
// cmd window behind the UI.
#![windows_subsystem = "windows"]

mod background;
mod capture;
mod client;
mod friend_order;
mod friends;
mod i18n;
mod presence;
mod problems;
mod session;
mod sound;
mod supervisor;
mod troubleshoot;
mod ui;
mod update;
mod view;

use background::{AvatarJobs, FriendAvatarJobs, PickerEvent, PickerJobs};
use gpui::{
    prelude::*, px, size, App, Application, Bounds, Context, FocusHandle, Pixels, Point, Timer,
    TitlebarOptions, Window, WindowBounds, WindowOptions,
};
use std::cell::RefCell;
use std::hash::{Hash, Hasher};
use std::rc::Rc;
use std::time::{Duration, Instant};
use supervisor::{LoginAttempt, Quality, Supervisor, WindowTarget, QUALITIES};

const DEFAULT_SERVER: &str = "wss://relay.brnbtt.com/ws";
const APP_USER_MODEL_ID: &str = "brnbtt.orange";

fn set_taskbar_identity() -> windows::core::Result<()> {
    let app_id = windows::core::HSTRING::from(APP_USER_MODEL_ID);
    // SAFETY: HSTRING provides a valid NUL-terminated buffer that remains alive
    // for the duration of this call.
    unsafe {
        windows::Win32::UI::Shell::SetCurrentProcessExplicitAppUserModelID(windows::core::PCWSTR(
            app_id.as_ptr(),
        ))
    }
}

#[derive(PartialEq, Clone, Copy)]
enum Screen {
    SignedOut,
    Home,
    PickWindow,
    Streaming,
    Watching,
    Settings,
}

impl Screen {
    fn transition_cue(self, to: Self) -> Option<sound::UiCue> {
        use sound::UiCue::{Back, Open};

        if self == to {
            return None;
        }
        Some(match (self, to) {
            (Self::SignedOut, Self::Home) | (Self::Settings, Self::SignedOut) => Open,
            (Self::Streaming, Self::Watching) | (_, Self::Home | Self::SignedOut) => Back,
            (_, Self::PickWindow | Self::Streaming | Self::Watching | Self::Settings) => Open,
        })
    }
}

struct WatchSession {
    code: String,
    server: String,
    cascade: usize,
    retry_budget: u8,
    retried_after_initial_ice_failure: bool,
    /// Whether the arrival cue has played. It marks the moment the media
    /// path connects, a second or two after the join was asked for.
    announced: bool,
    supervisor: Supervisor,
}

const WATCH_RETRY_BUDGET: u8 = 1;

/// Keep the local shape check aligned with the relay's generated room codes.
const ROOM_CODE_ALPHABET: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789";

fn is_valid_room_code(code: &str) -> bool {
    let bytes = code.as_bytes();
    bytes.len() == 7
        && bytes[3] == b'-'
        && bytes[..3]
            .iter()
            .chain(bytes[4..].iter())
            .all(|byte| ROOM_CODE_ALPHABET.contains(byte))
}

struct Notice {
    text: String,
    kind: NoticeKind,
    expires_at: Instant,
}

struct FriendMenu {
    friend_id: String,
    friend_name: String,
    anchor: Point<Pixels>,
    return_focus: Option<FocusHandle>,
    menu_focus: Option<FocusHandle>,
    mute_focus: Option<FocusHandle>,
    move_up_focus: Option<FocusHandle>,
    move_down_focus: Option<FocusHandle>,
    remove_focus: Option<FocusHandle>,
}

/// Whether a notice is reporting a failure or just saying what happened.
///
/// Everything used to be a failure, which is how a host ending their stream -
/// the most ordinary thing that can happen to a viewer - came to be announced
/// in red as `Error: The stream ended`.
#[derive(PartialEq, Clone, Copy)]
enum NoticeKind {
    Ordinary,
    Success,
    Failure,
}

fn poll_login(
    mut load: impl FnMut() -> anyhow::Result<Option<session::Session>>,
    mut failure: impl FnMut() -> Option<String>,
    copy: &i18n::Catalog,
) -> Option<Result<session::Session, String>> {
    if let Ok(Some(session)) = load() {
        return Some(Ok(session));
    }
    let reason = failure()?;
    Some(match load() {
        Ok(Some(session)) => Ok(session),
        Ok(None) => Err(reason),
        Err(error) => {
            problems::note("load session", format_args!("{error:#}"));
            Err(copy.notice.load_session.into())
        }
    })
}

/// How long the share code shows its "Copied" confirmation.
///
/// Shared with `Digest` so the tick that retires the confirmation is the same
/// tick that repaints it away. Two copies of this number and the label would
/// linger until something else happened to trigger a render.
const COPIED_FOR: Duration = Duration::from_secs(2);

/// Choices belong to the currently enumerated targets, not reusable HWNDs in
/// a later picker visit. Untouched targets keep their historical capture defaults.
#[derive(Default)]
struct PickerCursorChoices(std::collections::HashMap<i64, bool>);

impl PickerCursorChoices {
    fn visible(&self, hwnd: i64) -> bool {
        self.0.get(&hwnd).copied().unwrap_or(hwnd == 0)
    }

    fn toggle(&mut self, hwnd: i64) {
        self.0.insert(hwnd, !self.visible(hwnd));
    }

    fn clear(&mut self) {
        self.0.clear();
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PickerControlEvent {
    ToggleCursor(i64),
}

fn begin_picker_refresh(
    windows: &mut Vec<WindowTarget>,
    thumbnails: &mut std::collections::HashMap<i64, std::sync::Arc<gpui::RenderImage>>,
    jobs: &mut PickerJobs,
) {
    // Enumeration no longer holds the UI: remove last visit's selectable
    // HWNDs before the new worker can run, not only when it returns a list.
    windows.clear();
    capture::retire_images(thumbnails.drain().map(|(_, image)| image));
    jobs.request();
}

fn collect_met_friends(
    offers: &mut Vec<session::Friend>,
    status: &std::sync::Mutex<supervisor::StreamStatus>,
) {
    if let Ok(mut status) = status.lock() {
        for friend in status.met.drain(..) {
            session::remember_friend(offers, friend);
        }
    }
}

fn next_friend_offer<'a>(
    offers: impl IntoIterator<Item = &'a session::Friend>,
    friends: &[session::Friend],
    own_id: Option<&str>,
) -> Option<&'a session::Friend> {
    let own_id = own_id?;
    offers
        .into_iter()
        .find(|offer| offer.id != own_id && !friends.iter().any(|friend| friend.id == offer.id))
}

fn friend_started_streaming(
    previous: Option<&presence::Presence>,
    current: &presence::Presence,
) -> bool {
    matches!(
        (previous, current),
        (
            Some(presence::Presence::Offline | presence::Presence::Watching),
            presence::Presence::Live { .. } | presence::Presence::Full
        )
    )
}

fn friend_presence_alert_cue(
    previous: &std::collections::HashMap<String, presence::Presence>,
    entries: &[presence::Entry],
    accepted_friend_ids: &std::collections::HashSet<String>,
    muted_friend_ids: &std::collections::HashSet<String>,
) -> Option<sound::Cue> {
    entries.iter().find_map(|entry| {
        if !accepted_friend_ids.contains(&entry.id) || muted_friend_ids.contains(&entry.id) {
            return None;
        }
        friend_started_streaming(previous.get(&entry.id), &entry.presence)
            .then_some(sound::Cue::FriendLive)
    })
}

struct Orange {
    client_available: bool,
    /// Receives keyboard navigation before a control has been focused.
    root_focus: Option<FocusHandle>,
    screen: Screen,
    session: Option<session::Session>,
    windows: Vec<WindowTarget>,
    /// Thumbnails keyed by window handle, filled in asynchronously.
    thumbnails: std::collections::HashMap<i64, std::sync::Arc<gpui::RenderImage>>,
    cursor_choices: PickerCursorChoices,
    /// Results arriving from the capture thread.
    thumbnail_job: PickerJobs,
    /// Discord avatar decoded off the UI thread.
    avatar: Option<std::sync::Arc<gpui::RenderImage>>,
    avatar_job: AvatarJobs,
    quality: usize,
    fps: u32,
    active_target: Option<WindowTarget>,
    active_preview: Option<std::sync::Arc<gpui::RenderImage>>,
    host: Option<Supervisor>,
    watches: Vec<WatchSession>,
    logging_in: Option<LoginAttempt>,
    notice: Option<Notice>,
    server: String,
    /// Scroll position of the picker grid. Read during render so the view can
    /// tell whether there is anything below the fold, which a bare
    /// `overflow_y_scroll` gives no indication of.
    picker_scroll: gpui::ScrollHandle,
    /// The same, for the settings list.
    settings_scroll: gpui::ScrollHandle,
    /// Keep the newly focused friend visible when tabbing through a long roster.
    friends_scroll: gpui::ScrollHandle,
    /// One edge-scroll task at most while a friend is being dragged.
    friend_drag_scrolling: bool,
    /// Whether the update toast is collapsed to its heading. The toast cannot
    /// be dismissed, only folded away: an available update stays actionable.
    update_collapsed: bool,
    /// The latest change to a segmented choice or switch: which one, where it
    /// came from and when. Only that control animates, and only just after the
    /// change, so opening a screen never replays an old selection.
    choice_motion: Option<(&'static str, usize, Instant)>,
    /// The screen last drawn, and whether reaching it was a move back, so a
    /// new screen can slide in from the side it was reached from.
    entered: (Screen, bool),
    /// Drives the transient "Copied" confirmation on the share code.
    copied_at: Option<Instant>,
    copied_code: Option<String>,
    own_codes: Vec<String>,
    /// Viewer count at the last tick, so arrivals and departures can be told
    /// apart. Reset to zero whenever no stream is running.
    viewers_seen: usize,
    /// The roster this machine wants presence for.
    friends: Vec<session::Friend>,
    /// UI-owned offers survive child teardown and change inside the tick, so
    /// the before/after digest can actually notice an arriving identity.
    friend_offers: Vec<session::Friend>,
    friend_accounts: std::collections::HashMap<String, session::AccountFriends>,
    legacy_friends: Vec<session::Friend>,
    friend_sync: friends::Sync,
    requests_open: bool,
    friend_menu: Option<FriendMenu>,
    muted_stream_alert_friend_ids: std::collections::HashSet<String>,
    friend_code_help: bool,
    audio_haptics: bool,
    /// Last answer from the relay, keyed by Discord id. Absent means "not
    /// asked yet or the poll failed", which the view renders differently from
    /// a friend who is genuinely offline.
    presence: std::collections::HashMap<String, presence::Presence>,
    presence_job: Option<presence::PresenceJob>,
    retiring_presence_job: Option<presence::PresenceJob>,
    presence_revision: Option<String>,
    presence_client: presence::PresenceClient,
    presence_due: Instant,
    /// Why the last poll failed, if it did. Surfaced rather than swallowed:
    /// silently showing every friend offline is indistinguishable from every
    /// friend actually being offline.
    presence_error: Option<presence::PresenceError>,
    /// Friend pictures decoded off the UI thread, keyed by Discord id. Same
    /// shape as `thumbnails`, and for the same reason: an async fill of a
    /// keyed cache that render reads synchronously.
    friend_avatars: std::collections::HashMap<String, std::sync::Arc<gpui::RenderImage>>,
    friend_avatar_job: FriendAvatarJobs,
    logo_epoch: u64,
    /// Whether ambient animation should run: true only while this window is
    /// the active one.
    ///
    /// Any running animation forces a full repaint at 60fps, measured at about
    /// 12% of a CPU core on this window. That is a fair price while somebody
    /// is looking at the app and pure waste the moment they alt-tab away, so
    /// the decoration stops when the window loses focus and picks up again
    /// when it comes back. Read from the window during `render`, because GPUI
    /// refreshes on activation change and has no public observer for it.
    animate: bool,
    updates: update::UpdateController,
    troubleshoot: troubleshoot::TroubleshootState,
    locale: i18n::Locale,
}

/// The parts of the app the view can actually see.
///
/// `tick` runs twice a second whether or not anything happened, and used to
/// end in an unconditional `cx.notify()`. That re-rendered every element in
/// the app twice a second forever, including while the window was hidden in
/// the client and there was nobody to show it to.
///
/// Comparing two of these costs a few dozen bytes and a handful of integer
/// compares, and turns a permanent background repaint into one that happens
/// when something moved. It is deliberately built from what `view.rs` reads
/// rather than from every field on `Orange`: a value the screens never render
/// cannot change what is on screen, and including it would only reintroduce
/// the wakeups this exists to remove.
#[derive(PartialEq)]
struct Digest {
    screen: Screen,
    notice: Option<(NoticeKind, String)>,
    logging_in: bool,
    signed_in_as: Option<String>,
    has_avatar: bool,
    hosting: bool,
    code: Option<String>,
    /// Who, not how many: one viewer replacing another inside a tick leaves
    /// the count alone and used to leave the old name on screen.
    viewers: u64,
    watches: usize,
    windows: usize,
    thumbnails: usize,
    capturing: bool,
    picker_loading: bool,
    has_preview: bool,
    /// The share code's "Copied" confirmation expires on a timer rather than
    /// on an event, so the tick that retires it has to be the one that
    /// repaints.
    recently_copied: bool,
    update_status: String,
    /// Presence is polled on a timer, so the tick that learns a friend went
    /// live has to be the one that repaints the row. Without this the friends
    /// list would only refresh when something unrelated moved.
    ///
    /// This and `friend_sync` are fingerprints rather than copies: both grow
    /// with the roster, and copying them twice per tick allocated every
    /// friend's strings forever. A 64-bit collision could at worst defer one
    /// repaint to the next change.
    presence: u64,
    presence_error: Option<presence::PresenceError>,
    /// Friend pictures arrive one at a time from a background worker. Without
    /// this the rows would keep their initials until something else moved.
    /// Identifies the pictures, since a changed one replaces the last in place.
    friend_avatars: u64,
    /// The "keep this person?" offer appears when a child reports who it met,
    /// which is a background event with no click behind it.
    pending_friend: Option<String>,
    friend_sync: u64,
    friend_menu: Option<String>,
    troubleshoot_running: bool,
    troubleshoot_generation: u64,
    locale: i18n::Locale,
}

fn fingerprint(write: impl FnOnce(&mut std::collections::hash_map::DefaultHasher)) -> u64 {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    write(&mut hasher);
    hasher.finish()
}

impl Orange {
    fn apply_picker_control(&mut self, event: PickerControlEvent) {
        match event {
            PickerControlEvent::ToggleCursor(hwnd) => self.cursor_choices.toggle(hwnd),
        }
    }

    fn play_interaction(&self, before: Screen, active: bool, fallback: Option<sound::UiCue>) {
        // The root focus handle is assigned on the first frame. Check before
        // that and at the time of the change, so restoring the window never
        // plays catch-up sounds for transitions that happened in the tray.
        if !active || self.root_focus.is_none() {
            return;
        }
        if let Some(cue) = before.transition_cue(self.screen).or(fallback) {
            sound::interact(cue);
        }
    }

    fn copy(&self) -> &'static i18n::Catalog {
        self.locale.catalog()
    }

    fn load_friend_account(&mut self, id: &str) {
        self.close_friend_menu();
        let account = self.friend_accounts.entry(id.to_string()).or_default();
        for friend in self.legacy_friends.drain(..) {
            session::remember_friend(&mut account.suggestions, friend);
        }
        self.friends = friend_order::cached(account.friends.clone(), &account.custom_friend_order);
        self.friend_offers = account.suggestions.clone();
        self.muted_stream_alert_friend_ids = account
            .muted_stream_alert_friend_ids
            .iter()
            .cloned()
            .collect();
        self.clear_friend_avatars();
        self.presence.clear();
        self.presence_error = None;
        self.presence_revision = None;
        self.requests_open = false;
    }

    fn clear_friend_avatars(&mut self) {
        capture::retire_images(self.friend_avatars.drain().map(|(_, image)| image));
    }

    fn change_friend(&mut self, action: friends::Action, id: &str, revision: Option<String>) {
        let copy = self.copy();
        let Some(session) = &self.session else {
            self.show_error(copy.notice.sign_in_manage_friends);
            return;
        };
        if session.id == id {
            self.show_error(copy.notice.own_account);
            return;
        }
        if action == friends::Action::Request {
            if self.is_friend(id) {
                self.show_notice(NoticeKind::Ordinary, copy.notice.already_friends);
                return;
            }
            if self
                .friend_sync
                .snapshot
                .incoming
                .iter()
                .any(|contact| contact.profile.id == id)
            {
                self.requests_open = true;
                self.screen = Screen::Home;
                self.show_notice(NoticeKind::Ordinary, copy.notice.they_sent_request);
                return;
            }
            if self
                .friend_sync
                .snapshot
                .outgoing
                .iter()
                .any(|contact| contact.profile.id == id)
            {
                self.requests_open = true;
                self.screen = Screen::Home;
                self.show_notice(NoticeKind::Ordinary, copy.notice.request_pending);
                return;
            }
        }
        if !self.friend_sync.request(friends::Change {
            action,
            target_id: id.into(),
            revision,
        }) {
            self.show_notice(
                NoticeKind::Ordinary,
                if self.friend_sync.busy() {
                    copy.notice.change_saving
                } else {
                    copy.notice.wait_sync
                },
            );
        }
    }

    fn open_friend_menu(
        &mut self,
        friend: &session::Friend,
        anchor: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let return_focus = window.focused(cx);
        let menu_focus = cx.focus_handle().tab_stop(false);
        let mute_focus = cx.focus_handle().tab_stop(true);
        let move_up_focus = cx.focus_handle().tab_stop(true);
        let move_down_focus = cx.focus_handle().tab_stop(true);
        let remove_focus = cx.focus_handle().tab_stop(true);
        mute_focus.focus(window);
        self.friend_menu = Some(FriendMenu {
            friend_id: friend.id.clone(),
            friend_name: friend.name.clone(),
            anchor,
            return_focus,
            menu_focus: Some(menu_focus),
            mute_focus: Some(mute_focus),
            move_up_focus: Some(move_up_focus),
            move_down_focus: Some(move_down_focus),
            remove_focus: Some(remove_focus),
        });
    }

    fn close_friend_menu(&mut self) {
        self.friend_menu = None;
    }

    fn close_friend_menu_and_restore_focus(&mut self, window: &mut Window) {
        let focus = self
            .friend_menu
            .as_ref()
            .and_then(|menu| menu.return_focus.as_ref())
            .cloned();
        self.close_friend_menu();
        if let Some(focus) = focus {
            focus.focus(window);
        }
    }

    fn friend_menu_target(&self) -> Option<&session::Friend> {
        let id = self.friend_menu.as_ref()?.friend_id.as_str();
        self.friends.iter().find(|friend| friend.id == id)
    }

    fn remove_friend_from_menu(&mut self) -> Option<FocusHandle> {
        let id = self.friend_menu_target().map(|friend| friend.id.clone());
        // The removed row's More button may disappear with the authoritative
        // roster snapshot. Keep focus on the app root instead of a stale row,
        // while mute and move actions return to the control that opened the menu.
        let return_focus = self.root_focus.clone().or_else(|| {
            self.friend_menu
                .as_ref()
                .and_then(|menu| menu.return_focus.clone())
        });
        self.close_friend_menu();
        if let Some(id) = id {
            self.remove_friend(&id);
        }
        return_focus
    }

    fn dismiss_friend_menu_for_state(&mut self) {
        if self.screen != Screen::Home || self.requests_open || self.session.is_none() {
            self.close_friend_menu();
            return;
        }
        if self.friend_menu_target().is_none() {
            self.close_friend_menu();
        }
    }

    fn dismiss_friend_menu_if_focus_left(&mut self, window: &mut Window, cx: &App) {
        let Some(menu) = self.friend_menu.as_ref() else {
            return;
        };
        let keep_open = window.is_window_active()
            && [
                menu.menu_focus.as_ref(),
                menu.mute_focus.as_ref(),
                menu.move_up_focus.as_ref(),
                menu.move_down_focus.as_ref(),
                menu.remove_focus.as_ref(),
            ]
            .into_iter()
            .flatten()
            .any(|handle| handle.contains_focused(window, cx));
        if !keep_open {
            if window.is_window_active() {
                // Another control already owns focus; keep the user's place.
                self.close_friend_menu();
            } else {
                self.close_friend_menu_and_restore_focus(window);
            }
        }
    }

    fn friend_menu_has_focus(&self, window: &mut Window, cx: &App) -> bool {
        self.friend_menu
            .as_ref()
            .map(|menu| {
                [
                    menu.menu_focus.as_ref(),
                    menu.mute_focus.as_ref(),
                    menu.move_up_focus.as_ref(),
                    menu.move_down_focus.as_ref(),
                    menu.remove_focus.as_ref(),
                ]
                .into_iter()
                .flatten()
                .any(|handle| handle.contains_focused(window, cx))
            })
            .unwrap_or(false)
    }

    fn friend_stream_alerts_muted(&self, id: &str) -> bool {
        self.muted_stream_alert_friend_ids.contains(id)
    }

    fn set_friend_stream_alerts_muted(&mut self, id: &str, muted: bool) {
        if muted {
            self.muted_stream_alert_friend_ids.insert(id.to_string());
        } else {
            self.muted_stream_alert_friend_ids.remove(id);
        }
        self.save_preferences();
    }

    /// Move one friend to another friend's current position by identity.
    pub(crate) fn move_friend_to(&mut self, source_id: &str, target_id: &str) -> bool {
        let Some(account_id) = self.session.as_ref().map(|session| session.id.clone()) else {
            return false;
        };
        let mut order = self
            .friend_accounts
            .get(&account_id)
            .and_then(|account| account.custom_friend_order.clone());
        if !friend_order::move_to(&mut self.friends, &mut order, source_id, target_id) {
            return false;
        }
        self.friend_accounts
            .entry(account_id)
            .or_default()
            .custom_friend_order = order;
        self.save_preferences();
        // Presence revisions depend on the order of IDs in the request.
        self.refresh_presence_now();
        true
    }

    fn toggle_friend_stream_alerts_from_menu(&mut self) -> Option<FocusHandle> {
        let friend_id = self.friend_menu_target().map(|friend| friend.id.clone())?;
        let return_focus = self
            .friend_menu
            .as_ref()
            .and_then(|menu| menu.return_focus.clone());
        let muted = !self.friend_stream_alerts_muted(&friend_id);
        self.close_friend_menu();
        self.set_friend_stream_alerts_muted(&friend_id, muted);
        return_focus
    }

    fn poll_friends(&mut self) {
        let before: Vec<_> = self
            .friend_sync
            .snapshot
            .incoming
            .iter()
            .map(|contact| contact.profile.id.clone())
            .collect();
        let was_synced = self.friend_sync.synced;
        let session = self
            .session
            .as_ref()
            .filter(|_| self.logging_in.is_none())
            .map(|s| (self.server.as_str(), s.token.as_str()));
        match self.friend_sync.poll(self.presence_client.clone(), session) {
            Some(friends::Event::Snapshot) => {
                let mut friends: Vec<_> = self
                    .friend_sync
                    .snapshot
                    .friends
                    .iter()
                    .map(|contact| contact.profile.clone())
                    .collect();
                let mut order_changed = false;
                if let Some(session) = self.session.as_ref() {
                    let order = &mut self
                        .friend_accounts
                        .entry(session.id.clone())
                        .or_default()
                        .custom_friend_order;
                    let previous = order.clone();
                    friends = friend_order::reconcile(friends, order);
                    order_changed = *order != previous;
                }
                let changed = friends != self.friends;
                // A friend who was not on the list a poll ago, after the first
                // sync: somebody accepted, or an acceptance made elsewhere landed.
                let gained = was_synced
                    && friends
                        .iter()
                        .any(|friend| !self.friends.iter().any(|known| known.id == friend.id));
                self.friends = friends;
                capture::retire_images(
                    self.friend_avatars
                        .extract_if(|id, _| !self.friends.iter().any(|friend| &friend.id == id))
                        .map(|(_, image)| image),
                );
                self.presence
                    .retain(|id, _| self.friends.iter().any(|friend| &friend.id == id));
                self.friend_offers
                    .retain(|offer| !self.friends.iter().any(|friend| friend.id == offer.id));
                if changed || order_changed || !was_synced {
                    self.save_preferences();
                }
                if changed || !was_synced {
                    self.refresh_presence_now();
                }
                if was_synced
                    && self
                        .friend_sync
                        .snapshot
                        .incoming
                        .iter()
                        .any(|contact| !before.contains(&contact.profile.id))
                {
                    sound::play(sound::Cue::RequestIn);
                    self.show_notice(NoticeKind::Ordinary, self.copy().notice.new_request);
                } else if gained {
                    sound::play(sound::Cue::FriendAdded);
                }
            }
            Some(friends::Event::Changed(change)) => {
                self.dismiss_friend_offer(&change.target_id);
                let copy = self.copy();
                let message = match change.action {
                    friends::Action::Request => copy.notice.request_sent,
                    friends::Action::Accept => copy.notice.request_accepted,
                    friends::Action::Decline => copy.notice.request_declined,
                    friends::Action::Cancel => copy.notice.request_cancelled,
                    friends::Action::Remove => copy.notice.friend_removed,
                };
                self.show_notice(NoticeKind::Ordinary, message);
                self.save_preferences();
            }
            Some(friends::Event::Failed { mutation }) => {
                if matches!(
                    self.friend_sync.error,
                    Some(presence::PresenceError::SignedOut)
                ) {
                    self.reject_session();
                } else if mutation {
                    if let Some(error) = &self.friend_sync.error {
                        problems::note("friend change", error);
                        let copy = &self.copy().notice;
                        self.show_error(match error {
                            presence::PresenceError::Refused(status, detail) => {
                                self.copy().friend_change_refused(*status, detail)
                            }
                            _ => copy.friend_change_failed,
                        });
                    }
                } else if let Some(error) = &self.friend_sync.error {
                    problems::note("friends", error);
                }
            }
            None => {}
        }
    }

    fn digest(&self) -> Digest {
        Digest {
            screen: self.screen,
            notice: self
                .notice
                .as_ref()
                .map(|notice| (notice.kind, notice.text.clone())),
            logging_in: self.logging_in.is_some(),
            signed_in_as: self.session.as_ref().map(|session| session.name.clone()),
            has_avatar: self.avatar.is_some(),
            hosting: self.host.is_some(),
            code: self.code(),
            viewers: fingerprint(|hasher| self.viewers().hash(hasher)),
            watches: self.watches.len(),
            windows: self.windows.len(),
            thumbnails: self.thumbnails.len(),
            capturing: self.picker_busy(),
            picker_loading: self.picker_loading(),
            has_preview: self.active_preview.is_some(),
            recently_copied: self.copied_at.is_some_and(|at| at.elapsed() < COPIED_FOR),
            update_status: self.updates.settings_detail(self.copy()),
            presence: fingerprint(|hasher| {
                for friend in &self.friends {
                    (friend, self.presence.get(&friend.id)).hash(hasher);
                }
            }),
            presence_error: self.presence_error.clone(),
            friend_avatars: fingerprint(|hasher| {
                for friend in &self.friends {
                    self.friend_avatars
                        .get(&friend.id)
                        .map(std::sync::Arc::as_ptr)
                        .hash(hasher);
                }
            }),
            pending_friend: self.next_pending_friend().map(|friend| friend.id.clone()),
            friend_sync: fingerprint(|hasher| {
                (
                    &self.friend_sync.snapshot,
                    &self.friend_sync.error,
                    self.friend_sync.synced,
                    self.friend_sync.busy(),
                )
                    .hash(hasher);
            }),
            friend_menu: self.friend_menu_target().map(|friend| friend.id.clone()),
            troubleshoot_running: self.troubleshoot.is_running(),
            troubleshoot_generation: self.troubleshoot.generation(),
            locale: self.locale,
        }
    }

    /// The ids this machine is willing to be discovered by. A host tells the
    /// relay this at `Host` time; the relay never learns it any other way.
    fn visible_to(&self) -> Vec<String> {
        self.friends
            .iter()
            .map(|friend| friend.id.clone())
            .collect()
    }

    /// A roster change needs a fresh snapshot rather than waiting on the old
    /// subscription. Retain one cancelled worker while its replacement starts.
    fn refresh_presence_now(&mut self) {
        self.presence_revision = None;
        if let Some(job) = self.presence_job.as_mut() {
            job.cancel();
        }
        if self.retiring_presence_job.is_none() {
            self.retiring_presence_job = self.presence_job.take();
        }
        self.presence_due = Instant::now();
    }

    fn poll_retiring_presence_job(&mut self) {
        if self
            .retiring_presence_job
            .as_ref()
            .is_some_and(presence::PresenceJob::is_finished)
        {
            if let Some(mut job) = self.retiring_presence_job.take() {
                job.join();
            }
        }
    }

    /// Collect and renew long-polls on the 500 ms UI tick. Failures and legacy
    /// replies use the slower interval instead of spinning immediate requests.
    fn poll_presence(&mut self) {
        self.poll_retiring_presence_job();
        if self.logging_in.is_some() {
            return;
        }
        if self
            .presence_job
            .as_ref()
            .is_some_and(|job| !job.is_finished())
        {
            return;
        }
        if let Some(job) = self.presence_job.as_ref() {
            let completed_at = Instant::now();
            let result = job.take_result();
            if let Some(mut job) = self.presence_job.take() {
                job.join();
            }
            match result {
                Some(Ok(snapshot)) => {
                    let accepted_friend_ids: std::collections::HashSet<_> = self
                        .friends
                        .iter()
                        .map(|friend| friend.id.clone())
                        .collect();
                    let cue = friend_presence_alert_cue(
                        &self.presence,
                        &snapshot.friends,
                        &accepted_friend_ids,
                        &self.muted_stream_alert_friend_ids,
                    );
                    self.presence_error = None;
                    self.absorb_profiles(&snapshot.friends);
                    self.presence = snapshot
                        .friends
                        .into_iter()
                        .map(|entry| (entry.id, entry.presence))
                        .collect();
                    self.presence_revision = snapshot.revision.clone();
                    self.presence_due = if snapshot.revision.is_some() {
                        completed_at
                    } else {
                        completed_at + presence::INTERVAL
                    };
                    if let Some(cue) = cue {
                        sound::play(cue);
                    }
                }
                Some(Err(presence::PresenceError::SignedOut)) => {
                    self.reject_session();
                    return;
                }
                Some(Err(error)) => {
                    problems::note("presence", &error);
                    self.presence_error = Some(error);
                    self.presence_due = completed_at + presence::INTERVAL;
                }
                // The worker was cancelled before it sent anything. Leave
                // the previous answer standing rather than blanking the
                // list on a race.
                None => {}
            }
        }

        if Instant::now() < self.presence_due {
            return;
        }

        let Some(session) = self.session.as_ref() else {
            self.presence.clear();
            self.presence_revision = None;
            return;
        };
        let Some(url) = presence::presence_url(&self.server) else {
            self.presence_error = Some(presence::PresenceError::Unreachable(format!(
                "cannot derive a presence URL from {}",
                self.server
            )));
            self.presence_due = Instant::now() + presence::INTERVAL;
            return;
        };
        if self.friends.is_empty() {
            self.presence.clear();
            self.presence_revision = None;
            self.presence_due = Instant::now() + presence::INTERVAL;
            return;
        }
        presence::start(
            &mut self.presence_job,
            self.presence_client.clone(),
            url,
            session.token.clone(),
            &self.friends,
            self.presence_revision.as_deref(),
        );
    }

    /// Refresh the cached Discord profile of any friend who is currently live.
    ///
    /// `identify` only ever returns the caller's own profile, so a friend going
    /// live is the only moment their name or picture can be re-learned. Without
    /// this, a friend who changes their avatar would show the old one until
    /// they were removed and added again.
    fn absorb_profiles(&mut self, entries: &[presence::Entry]) {
        let mut changed = false;
        for entry in entries {
            let Some(friend) = self.friends.iter_mut().find(|f| f.id == entry.id) else {
                continue;
            };
            if let Some(name) = entry.name.as_ref() {
                if &friend.name != name {
                    friend.name = name.clone();
                    changed = true;
                }
            }
            if entry.avatar_url.is_some() && friend.avatar_url != entry.avatar_url {
                friend.avatar_url = entry.avatar_url.clone();
                changed = true;
            }
        }
        if changed {
            self.save_preferences();
        }
    }

    /// Fetch pictures for friends that do not have their current one decoded.
    ///
    /// Presence delivers a friend's new avatar URL, but only friends with no
    /// picture at all were fetched, so the old one stayed until a restart.
    ///
    /// Only starts when nothing is in flight, so a roster larger than one poll
    /// interval cannot pile up overlapping workers.
    fn poll_friend_avatars(&mut self) {
        let wanted: Vec<(String, String)> = self
            .friends
            .iter()
            .filter_map(|friend| {
                let url = friend.avatar_url.as_ref()?;
                let current = self.friend_avatars.contains_key(&friend.id)
                    && self.friend_avatar_job.is_loaded(&friend.id, url);
                (!current).then(|| (friend.id.clone(), url.clone()))
            })
            .collect();
        for (id, _, pixels) in self.friend_avatar_job.poll(&wanted, Instant::now()) {
            if let Some(image) = pixels.and_then(capture::to_image) {
                capture::retire_images(self.friend_avatars.insert(id, image));
            }
        }
    }
}

impl Orange {
    fn new(window: &Window, cx: &mut Context<Self>, client_available: bool) -> Self {
        update::cleanup_helpers();
        // The UI reflects state owned by child processes, so poll rather than
        // trying to push updates across process boundaries.
        cx.spawn_in(window, async move |this, cx| loop {
            Timer::after(Duration::from_millis(500)).await;
            if this
                .update_in(cx, |this, window, cx| {
                    let before = this.screen;
                    this.tick(cx);
                    this.play_interaction(before, window.is_window_active(), None);
                })
                .is_err()
            {
                break;
            }
        })
        .detach();

        let (session, session_error) = match session::load() {
            Ok(session) => (session, None),
            Err(error) => (None, Some(error)),
        };
        let (mut preferences, preference_error) = match session::load_preferences() {
            Ok(preferences) => (preferences, None),
            Err(error) => (session::Preferences::default(), Some(error)),
        };
        let locale = preferences.locale.unwrap_or_else(i18n::Locale::detect);
        sound::set_interface_sounds(preferences.audio_haptics);
        sound::prepare();
        let copy = locale.catalog();
        if let Some(error) = &session_error {
            problems::note("load session", format_args!("{error:#}"));
        }
        if let Some(error) = &preference_error {
            problems::note("load preferences", format_args!("{error:#}"));
        }
        let startup_error = match (session_error, preference_error) {
            (Some(_), Some(_)) => Some(copy.notice.load_both),
            (Some(_), None) => Some(copy.notice.load_session),
            (None, Some(_)) => Some(copy.notice.load_preferences),
            (None, None) => update::take_recent_failure().then_some(copy.notice.update_not_applied),
        };
        let mut avatar_job = AvatarJobs::default();
        avatar_job.request(session.as_ref().and_then(|s| s.avatar_url.clone()));
        avatar_job.poll();
        let updates = update::UpdateController::new();
        let account = session
            .as_ref()
            .map(|session| preferences.friend_account(&session.id))
            .unwrap_or_default();
        Self {
            client_available,
            root_focus: None,
            screen: if session.is_some() {
                Screen::Home
            } else {
                Screen::SignedOut
            },
            session,
            windows: Vec::new(),
            thumbnails: std::collections::HashMap::new(),
            cursor_choices: PickerCursorChoices::default(),
            thumbnail_job: PickerJobs::default(),
            avatar: None,
            avatar_job,
            quality: preferences.quality.min(QUALITIES.len() - 1),
            fps: supervisor::supported_frame_rate(preferences.fps),
            active_target: None,
            active_preview: None,
            host: None,
            watches: Vec::new(),
            logging_in: None,
            notice: startup_error.map(|text| Notice {
                text: text.into(),
                kind: NoticeKind::Failure,
                expires_at: Instant::now() + Duration::from_secs(4),
            }),
            server: std::env::var("ORANGE_SERVER").unwrap_or_else(|_| DEFAULT_SERVER.to_string()),
            picker_scroll: gpui::ScrollHandle::new(),
            settings_scroll: gpui::ScrollHandle::new(),
            friends_scroll: gpui::ScrollHandle::new(),
            friend_drag_scrolling: false,
            update_collapsed: false,
            choice_motion: None,
            entered: (Screen::Home, false),
            copied_at: None,
            copied_code: None,
            own_codes: preferences.own_codes,
            viewers_seen: 0,
            friends: friend_order::cached(account.friends, &account.custom_friend_order),
            friend_offers: account.suggestions,
            friend_accounts: preferences.friend_accounts,
            legacy_friends: preferences.friends,
            friend_sync: friends::Sync::default(),
            requests_open: false,
            friend_menu: None,
            muted_stream_alert_friend_ids: account
                .muted_stream_alert_friend_ids
                .into_iter()
                .collect(),
            friend_code_help: false,
            audio_haptics: preferences.audio_haptics,
            presence: std::collections::HashMap::new(),
            presence_job: None,
            retiring_presence_job: None,
            presence_revision: None,
            presence_client: presence::PresenceClient::default(),
            // Ask immediately on startup rather than after one interval, so a
            // friend who is already live is on screen when the window opens.
            presence_due: Instant::now(),
            presence_error: None,
            friend_avatars: std::collections::HashMap::new(),
            friend_avatar_job: FriendAvatarJobs::default(),
            logo_epoch: 0,
            // Corrected on the first render, before anything is painted.
            animate: false,
            updates,
            troubleshoot: troubleshoot::TroubleshootState::default(),
            locale,
        }
    }

    fn tick(&mut self, cx: &mut Context<Self>) {
        let before = self.digest();
        if self.screen != Screen::PickWindow {
            self.thumbnail_job.cancel();
            // Reopening the picker captures everything again, so these are of
            // no more use. The digest sees them go, and the repaint frees them.
            capture::retire_images(self.thumbnails.drain().map(|(_, image)| image));
        }
        let picker_changed = self.drain_thumbnails();
        self.poll_updates(cx);
        self.poll_friends();
        self.poll_presence();
        self.poll_friend_avatars();
        self.troubleshoot.poll();
        if let Some(pixels) = self.avatar_job.poll() {
            self.set_avatar(capture::to_image(pixels));
        }

        // Login happens in a child process; notice when it lands, and when it
        // dies without producing a session.
        let copy = self.copy();
        if let Some(attempt) = self.logging_in.as_mut() {
            match poll_login(session::load, || attempt.failure(copy), copy) {
                Some(Ok(session)) => {
                    if self.session.as_ref().map(|current| current.id.as_str())
                        != Some(session.id.as_str())
                    {
                        self.stop_host();
                        self.stop_all_watches();
                        self.troubleshoot.clear();
                        self.save_preferences();
                    }
                    // Reauthentication can finish after old child events have
                    // queued. Do not offer a previous account's encounters.
                    self.collect_friend_offers();
                    self.friend_offers.clear();
                    self.friend_code_help = false;
                    self.friend_sync.reset();
                    self.load_friend_account(&session.id);
                    self.set_avatar(None);
                    self.avatar_job.request(session.avatar_url.clone());
                    self.session = Some(session);
                    self.refresh_presence_now();
                    self.logging_in = None;
                    self.screen = Screen::Home;
                    // Sign-in finished in the browser; come back to the front
                    // so the user lands in the app rather than hunting for it.
                    client::bring_main_window_to_front();
                }
                Some(Err(error)) => {
                    self.show_error(error);
                    self.logging_in = None;
                }
                None => {}
            }
        }

        let host_notice = self
            .host
            .as_ref()
            .and_then(|host| host.status.lock().ok())
            .and_then(|mut status| status.notice.take());
        if let Some(notice) = host_notice {
            self.show_notice(NoticeKind::Ordinary, copy.quality_limit(&notice));
        }
        if self.host.as_mut().is_some_and(|host| !host.running()) {
            self.collect_friend_offers();
            let host_error = self
                .host
                .as_ref()
                .and_then(|host| host.status.lock().ok())
                .and_then(|status| status.error.clone());
            if let Some(error) = host_error {
                problems::note("host", &error);
                self.show_error(copy.child_error(&error, copy.notice.stopped_unexpectedly));
            }
            self.host = None;
            self.active_target = None;
            capture::retire_images(self.active_preview.take());
            self.leave_finished_session();
        }

        let locale = self.locale;
        self.poll_watch_lifecycle_with(|code, server, cascade| {
            Supervisor::watch(code, server, cascade, locale)
        });

        // Viewers arriving and leaving is the one thing that happens entirely
        // while the user is looking at their game, so it is the moment sound
        // was added for. Counting is enough: two people swapping within the
        // same half-second is not worth a peer-id diff. This only runs while a
        // host is alive, or a stream ending would fire a departure cue for
        // everyone who was still watching.
        if self.host.is_some() {
            let viewers = self.viewer_count();
            match viewers.cmp(&self.viewers_seen) {
                std::cmp::Ordering::Greater => sound::play(sound::Cue::Joined),
                std::cmp::Ordering::Less => sound::play(sound::Cue::Left),
                std::cmp::Ordering::Equal => {}
            }
            self.viewers_seen = viewers;
        } else {
            self.viewers_seen = 0;
        }
        // A newly-issued room code is immediately ready to paste into chat.
        if let Some(code) = self.code() {
            if self.copied_code.as_deref() != Some(&code) {
                cx.write_to_clipboard(gpui::ClipboardItem::new_string(code.clone()));
                if !self.own_codes.contains(&code) {
                    session::remember_own_code(&mut self.own_codes, code.clone());
                    self.save_preferences();
                }
                self.copied_code = Some(code);
                self.copied_at = Some(Instant::now());
                // Going live is not instant - the child has to reach the relay
                // and be given a code - so by the time it happens the user has
                // usually looked away. Same reason the code is auto-copied here.
                sound::play(sound::Cue::Live);
            }
        }
        if self
            .notice
            .as_ref()
            .is_some_and(|notice| Instant::now() >= notice.expires_at)
        {
            self.notice = None;
        }
        // Only when something the screens can see actually moved. A poll that
        // finds nothing is not a reason to redraw the app.
        // Child exit can navigate away from a picker opened while watching or
        // hosting. Those transitions do not go through the Back button.
        if self.screen != Screen::PickWindow {
            self.thumbnail_job.cancel();
        }
        if picker_changed || self.digest() != before {
            cx.notify();
        }
    }

    fn poll_updates(&mut self, cx: &mut Context<Self>) {
        if let Some((info, installer)) = self.updates.poll_event() {
            match update::launch_updater(&info, &installer) {
                Ok(()) => {
                    self.stop_host();
                    self.stop_all_watches();
                    cx.quit();
                }
                Err(_) => self.updates.updater_launch_failed(),
            }
        }
        if let Some(version) = self.friend_sync.take_advertised() {
            self.updates.hint(version);
        }
        self.updates.schedule_background();
    }

    fn quality(&self) -> Quality {
        QUALITIES[self.quality.min(QUALITIES.len() - 1)]
    }

    /// Every failure the user is told about goes through here, which makes it
    /// the one place the alert cue is due.
    fn show_error(&mut self, message: impl Into<String>) {
        sound::play(sound::Cue::Alert);
        self.show_notice(NoticeKind::Failure, message);
    }

    /// State a fact without claiming anything went wrong. Silent by default:
    /// the caller knows which cue, if any, belongs to the thing it is reporting.
    fn show_notice(&mut self, kind: NoticeKind, message: impl Into<String>) {
        self.notice = Some(Notice {
            text: message.into(),
            kind,
            expires_at: Instant::now() + Duration::from_secs(4),
        });
    }

    fn clear_error(&mut self) {
        self.notice = None;
    }

    /// Open the folder holding this install's session diagnostics. Testers
    /// attach the contents to bug reports; nothing is uploaded automatically.
    fn open_diagnostics(&mut self) {
        let Some(directory) = supervisor::diagnostics_directory() else {
            self.show_error(self.copy().notice.diagnostics_missing);
            return;
        };
        if let Err(error) = supervisor::open_directory(&directory) {
            problems::note("open diagnostics", format_args!("{error:#}"));
            self.show_error(self.copy().notice.diagnostics_open_failed);
        }
    }

    fn start_troubleshoot(&mut self) {
        if self
            .troubleshoot
            .start(&self.server, supervisor::diagnostics_directory())
        {
            self.clear_error();
        }
    }

    fn send_troubleshoot_report(&mut self) {
        if self.troubleshoot.send_report(
            &self.server,
            self.session.as_ref().map(|session| session.token.as_str()),
            supervisor::diagnostics_directory(),
            update::current_version(),
            update::build_label(),
        ) {
            self.clear_error();
        }
    }

    fn cancel_troubleshoot(&mut self) {
        self.troubleshoot.cancel();
    }

    fn troubleshoot_report(&self) -> Option<String> {
        self.troubleshoot
            .report_text(update::current_version(), update::build_label())
    }

    fn copy_troubleshoot_report(&mut self, cx: &mut Context<Self>) {
        let Some(report) = self.troubleshoot_report() else {
            return;
        };
        cx.write_to_clipboard(gpui::ClipboardItem::new_string(report));
        self.show_notice(NoticeKind::Ordinary, self.copy().notice.report_copied);
    }

    /// Offers belong to the UI, not to a playback process that may already
    /// have exited by the time the user comes back to Home.
    fn pending_friend(&self) -> Option<session::Friend> {
        self.next_pending_friend().cloned()
    }

    /// Borrowing form of `pending_friend`. Home asks twice per render and the
    /// digest twice per tick; cloning the whole offer backlog to pick one
    /// entry made each of those calls allocate up to 100 profiles.
    fn next_pending_friend(&self) -> Option<&session::Friend> {
        let snapshot = &self.friend_sync.snapshot;
        let offers = self.friend_offers.iter().filter(|offer| {
            !snapshot
                .incoming
                .iter()
                .chain(&snapshot.outgoing)
                .any(|contact| contact.profile.id == offer.id)
        });
        next_friend_offer(
            offers,
            &self.friends,
            self.session.as_ref().map(|s| s.id.as_str()),
        )
    }

    fn collect_friend_offers(&mut self) {
        if let Some(host) = self.host.as_ref() {
            collect_met_friends(&mut self.friend_offers, &host.status);
        }
        for watch in &self.watches {
            collect_met_friends(&mut self.friend_offers, &watch.supervisor.status);
        }
    }

    fn dismiss_friend_offer(&mut self, id: &str) {
        self.friend_offers.retain(|friend| friend.id != id);
    }

    fn offer_friend_code(&mut self, code: &str) {
        let copy = self.copy();
        self.friend_code_help = false;
        let Some(session) = self.session.as_ref() else {
            self.show_notice(NoticeKind::Ordinary, copy.notice.sign_in_add_friends);
            return;
        };
        match session::Friend::from_code(code) {
            Ok(friend) if friend.id == session.id => {
                self.show_notice(NoticeKind::Ordinary, copy.notice.own_friend_code);
            }
            Ok(friend) if self.is_friend(&friend.id) => {
                self.show_notice(
                    NoticeKind::Ordinary,
                    i18n::fill(copy.notice.already_a_friend, &friend.name),
                );
            }
            Ok(friend)
                if self
                    .friend_sync
                    .snapshot
                    .incoming
                    .iter()
                    .chain(&self.friend_sync.snapshot.outgoing)
                    .any(|contact| contact.profile.id == friend.id) =>
            {
                self.requests_open = true;
                self.show_notice(NoticeKind::Ordinary, copy.notice.pending_request);
            }
            Ok(friend) => {
                self.requests_open = false;
                self.dismiss_friend_offer(&friend.id);
                self.friend_offers.insert(0, friend);
                self.friend_offers.truncate(100);
                self.clear_error();
            }
            // Opening Add friend with arbitrary clipboard contents is common.
            // Explain the next step beside the button instead of sounding an alert.
            Err(_) => self.friend_code_help = true,
        }
    }

    /// Keep someone met through a code join.
    ///
    /// Deliberately not automatic. A code gets pasted into group chats, so
    /// auto-adding would hand a permanent view of when you stream to everyone
    /// who ever clicked it out of curiosity. The user decides.
    fn add_friend(&mut self, friend: session::Friend) {
        self.change_friend(friends::Action::Request, &friend.id, None);
    }

    /// Forget someone, and stop showing them as live.
    ///
    /// The stale presence entry has to go with them: it is keyed by id, and
    /// re-adding the same person would otherwise show whatever state was last
    /// seen before the removal.
    fn remove_friend(&mut self, id: &str) {
        let revision = self
            .friend_sync
            .snapshot
            .friends
            .iter()
            .find(|contact| contact.profile.id == id)
            .map(|contact| contact.revision.clone());
        self.change_friend(friends::Action::Remove, id, revision);
    }

    fn is_friend(&self, id: &str) -> bool {
        self.friends.iter().any(|friend| friend.id == id)
    }

    fn set_audio_haptics(&mut self, enabled: bool) {
        if self.audio_haptics != enabled {
            self.audio_haptics = enabled;
            sound::set_interface_sounds(enabled);
            self.save_preferences();
        }
    }

    fn save_preferences(&mut self) -> bool {
        if let Some(session) = &self.session {
            let mut muted_stream_alert_friend_ids: Vec<String> =
                self.muted_stream_alert_friend_ids.iter().cloned().collect();
            muted_stream_alert_friend_ids.sort();
            let account = self.friend_accounts.entry(session.id.clone()).or_default();
            account.friends = self.friends.clone();
            account.suggestions = self.friend_offers.clone();
            account.muted_stream_alert_friend_ids = muted_stream_alert_friend_ids;
        }
        let preferences = session::Preferences {
            quality: self.quality,
            fps: Some(self.fps),
            own_codes: self.own_codes.clone(),
            friends: self.legacy_friends.clone(),
            friend_accounts: self.friend_accounts.clone(),
            audio_haptics: self.audio_haptics,
            locale: Some(self.locale),
        };
        if let Err(error) = session::save_preferences(&preferences) {
            problems::note("save preferences", format_args!("{error:#}"));
            self.show_error(self.copy().notice.save_preferences);
            return false;
        }
        true
    }

    fn sign_out(&mut self, destination: Option<Screen>) {
        if let Err(error) = session::clear() {
            problems::note("sign out", format_args!("{error:#}"));
            self.show_error(self.copy().notice.sign_out_failed);
            return;
        }
        // Children authenticate once at startup. Keeping them across signout
        // would attribute encounters from account A's stream to account B.
        self.stop_host();
        self.stop_all_watches();
        self.save_preferences();
        self.session = None;
        self.friend_sync.reset();
        self.friends.clear();
        self.clear_friend_avatars();
        self.requests_open = false;
        self.friend_offers.clear();
        self.friend_code_help = false;
        self.set_avatar(None);
        self.avatar_job.request(None);
        self.thumbnail_job.cancel();
        self.refresh_presence_now();
        if let Some(job) = self.retiring_presence_job.as_mut() {
            job.cancel();
        }
        self.presence.clear();
        self.presence_error = None;
        self.presence_revision = None;
        self.muted_stream_alert_friend_ids.clear();
        if let Some(destination) = destination {
            self.screen = destination;
        }
        self.troubleshoot.clear();
    }

    fn reject_session(&mut self) {
        self.sign_out(Some(Screen::SignedOut));
        if self.session.is_none() {
            self.show_notice(NoticeKind::Ordinary, self.copy().notice.session_expired);
        }
    }

    fn picker_busy(&self) -> bool {
        self.thumbnail_job.is_busy()
    }

    fn picker_loading(&self) -> bool {
        self.thumbnail_job.is_loading()
    }

    fn refresh_windows(&mut self) {
        self.cursor_choices.clear();
        begin_picker_refresh(
            &mut self.windows,
            &mut self.thumbnails,
            &mut self.thumbnail_job,
        );
        self.drain_thumbnails();
    }

    /// Move any captured thumbnails into the map. Runs on the UI thread, which
    /// is where GPUI's image types have to be built.
    fn drain_thumbnails(&mut self) -> bool {
        let mut changed = false;
        for event in self.thumbnail_job.poll() {
            match event {
                PickerEvent::Windows(windows) => {
                    self.windows = windows;
                    capture::retire_images(self.thumbnails.drain().map(|(_, image)| image));
                    self.clear_error();
                    changed = true;
                }
                PickerEvent::Thumbnail(hwnd, thumb) => {
                    if let Some(image) = capture::to_image(thumb) {
                        capture::retire_images(self.thumbnails.insert(hwnd, image));
                        changed = true;
                    }
                }
                PickerEvent::Failed(error) => {
                    problems::note("list windows", error);
                    self.show_error(self.copy().notice.picker_failed);
                    changed = true;
                }
            }
        }
        changed
    }

    fn start_login(&mut self) {
        if self.logging_in.is_some() {
            return;
        }
        self.friend_sync.reset();
        self.refresh_presence_now();
        self.clear_error();
        match supervisor::start_login(&self.server) {
            Ok(attempt) => self.logging_in = Some(attempt),
            Err(error) => {
                problems::note("start login", format_args!("{error:#}"));
                self.show_error(self.copy().notice.login_failed);
            }
        }
    }

    /// Sign in from a screen that has nowhere to show the wait. The sign-in
    /// screen says to finish in the browser and can call it off; the buttons
    /// on Home just stopped responding until the attempt ended.
    fn begin_sign_in(&mut self) {
        self.start_login();
        if self.logging_in.is_some() {
            self.screen = Screen::SignedOut;
        }
    }

    fn set_avatar(&mut self, image: Option<std::sync::Arc<gpui::RenderImage>>) {
        capture::retire_images(std::mem::replace(&mut self.avatar, image));
    }

    /// Leave a live-session screen whose session is over.
    ///
    /// Only from those screens. A stream ending used to pull its host out of
    /// Settings or Requests to Home, and so did signing out from Settings.
    fn leave_finished_session(&mut self) {
        if self.screen == Screen::Streaming && self.host.is_none() {
            self.screen = Screen::Watching;
        }
        if self.screen == Screen::Watching && self.watches.is_empty() {
            self.screen = Screen::Home;
        }
    }

    /// Put the window away and keep running in the notification area. Shared
    /// by the titlebar's close button and Alt+F4 or the taskbar's Close.
    fn hide_window(&mut self) {
        if self.screen == Screen::PickWindow {
            self.leave_picker(Screen::Home);
        }
        client::hide_main_window();
    }

    fn start_stream(&mut self, target: WindowTarget) {
        self.thumbnail_job.cancel();
        if !supervisor::gstreamer_available() {
            self.show_error(self.copy().notice.media_runtime_missing);
            return;
        }
        let preview = self.thumbnails.get(&target.hwnd).cloned();
        let show_cursor = self.cursor_choices.visible(target.hwnd);
        match Supervisor::host(
            &target,
            &self.quality(),
            self.fps,
            &self.server,
            &self.visible_to(),
            show_cursor,
        ) {
            Ok(stream) => {
                self.active_target = Some(target);
                self.active_preview = preview;
                self.host = Some(stream);
                self.copied_code = None;
                self.copied_at = None;
                self.screen = Screen::Streaming;
                self.cursor_choices.clear();
                self.clear_error();
            }
            Err(error) => {
                problems::note("start host", format_args!("{error:#}"));
                self.show_error(self.copy().notice.stream_start_failed);
            }
        }
    }

    fn initial_ice_failure_retry_eligible(status: &supervisor::StreamStatus) -> bool {
        status.exit_code == Some(1)
            && status.watch_ice_failed
            && !status.watch_ice_connected_or_completed
            && !status.ended
            && status.error.is_some()
    }

    fn poll_watch_lifecycle_with(
        &mut self,
        mut start_watch: impl FnMut(&str, &str, usize) -> anyhow::Result<Supervisor>,
    ) {
        let mut survivors = Vec::with_capacity(self.watches.len());
        let mut watch_error = None;
        let mut watch_ended = false;

        for mut watch in std::mem::take(&mut self.watches) {
            let running = watch.supervisor.running();
            collect_met_friends(&mut self.friend_offers, &watch.supervisor.status);
            if running {
                if !watch.announced
                    && watch
                        .supervisor
                        .status
                        .lock()
                        .is_ok_and(|status| status.watch_ice_connected_or_completed)
                {
                    watch.announced = true;
                    sound::play(sound::Cue::Connected);
                }
                survivors.push(watch);
                continue;
            }
            let status = watch
                .supervisor
                .status
                .lock()
                .ok()
                .map(|status| status.clone())
                .unwrap_or_default();

            if watch.retry_budget > 0 && Self::initial_ice_failure_retry_eligible(&status) {
                match start_watch(&watch.code, &watch.server, watch.cascade) {
                    Ok(supervisor) => {
                        watch.retry_budget -= 1;
                        watch.retried_after_initial_ice_failure = true;
                        watch.supervisor = supervisor;
                        self.show_notice(NoticeKind::Ordinary, self.copy().notice.watch_retry);
                        survivors.push(watch);
                    }
                    Err(_) => {
                        watch_error = Some(self.copy().notice.watch_retry_failed.to_string());
                    }
                }
                continue;
            }

            if status.ended {
                watch_ended = true;
                continue;
            }
            if let Some(error) = &status.error {
                problems::note("watch", error);
                let error = if watch.retried_after_initial_ice_failure
                    && Self::initial_ice_failure_retry_eligible(&status)
                {
                    self.copy().notice.watch_retry_failed.to_string()
                } else {
                    let copy = self.copy();
                    copy.child_error(error, copy.notice.stopped_unexpectedly)
                        .to_string()
                };
                watch_error = Some(error);
            }
        }

        self.watches = survivors;
        self.collect_friend_offers();
        if self.session.is_none() {
            self.friend_offers.clear();
        }
        if let Some(error) = watch_error {
            self.show_error(error);
        } else if watch_ended {
            sound::play(sound::Cue::Ended);
            self.show_notice(NoticeKind::Ordinary, self.copy().notice.stream_ended);
        }
        self.leave_finished_session();
    }

    /// The lowest window position nobody is using. Counting the open viewers
    /// instead reused a taken one once an earlier viewer had been closed, and
    /// the new window opened exactly on top of another.
    fn free_cascade(&self) -> usize {
        (0..=self.watches.len())
            .find(|slot| self.watches.iter().all(|watch| watch.cascade != *slot))
            .unwrap_or(0)
    }

    fn join(&mut self, code: String) {
        let code = code.trim().to_ascii_uppercase();
        if code.is_empty() {
            self.show_notice(NoticeKind::Ordinary, self.copy().notice.no_clipboard_code);
            return;
        }
        if !is_valid_room_code(&code) {
            self.show_notice(NoticeKind::Ordinary, self.copy().notice.invalid_room_code);
            return;
        }
        if self.watches.iter().any(|watch| watch.code == code) {
            self.show_notice(
                NoticeKind::Ordinary,
                i18n::fill(self.copy().notice.already_watching, &code),
            );
            return;
        }
        if self.own_codes.contains(&code) {
            self.show_notice(NoticeKind::Ordinary, self.copy().notice.own_stream_code);
            return;
        }
        if !supervisor::gstreamer_available() {
            self.show_error(self.copy().notice.media_runtime_missing);
            return;
        }
        let cascade = self.free_cascade();
        match Supervisor::watch(&code, &self.server, cascade, self.locale) {
            Ok(stream) => {
                self.watches.push(WatchSession {
                    code,
                    server: self.server.clone(),
                    cascade,
                    retry_budget: WATCH_RETRY_BUDGET,
                    retried_after_initial_ice_failure: false,
                    announced: false,
                    supervisor: stream,
                });
                if self.host.is_none() && self.screen != Screen::Home {
                    // Joining from the friends list on Home stays there, so a
                    // second friend is one more click rather than a click and
                    // a Back. The row itself flips to "Watching", which is the
                    // feedback the screen change used to provide.
                    self.thumbnail_job.cancel();
                    self.screen = Screen::Watching;
                }
                self.clear_error();
                // A quiet acknowledgement now; the arrival cue plays when the
                // media path actually connects.
                sound::interact(sound::UiCue::Confirm);
            }
            Err(error) => {
                problems::note("start watch", format_args!("{error:#}"));
                self.show_error(self.copy().notice.watch_start_failed);
            }
        }
    }

    fn stop_host(&mut self) {
        self.thumbnail_job.cancel();
        if let Some(mut host) = self.host.take() {
            host.stop();
            collect_met_friends(&mut self.friend_offers, &host.status);
        }
        self.active_target = None;
        capture::retire_images(self.active_preview.take());
        self.copied_code = None;
        self.copied_at = None;
        self.leave_finished_session();
    }

    fn stop_watch(&mut self, index: usize) {
        if index < self.watches.len() {
            let mut watch = self.watches.remove(index);
            watch.supervisor.stop();
            collect_met_friends(&mut self.friend_offers, &watch.supervisor.status);
        }
        self.leave_finished_session();
    }

    fn stop_all_watches(&mut self) {
        for watch in &mut self.watches {
            watch.supervisor.stop();
            collect_met_friends(&mut self.friend_offers, &watch.supervisor.status);
        }
        self.watches.clear();
        self.leave_finished_session();
    }

    fn leave_picker(&mut self, destination: Screen) {
        self.thumbnail_job.cancel();
        self.screen = destination;
    }

    fn code(&self) -> Option<String> {
        self.host
            .as_ref()
            .and_then(|s| s.status.lock().ok())
            .and_then(|st| st.code.clone())
    }

    fn viewers(&self) -> Vec<String> {
        self.host
            .as_ref()
            .and_then(|s| s.status.lock().ok())
            .map(|st| st.viewers.clone())
            .unwrap_or_default()
    }

    fn viewer_count(&self) -> usize {
        self.host
            .as_ref()
            .and_then(|s| s.status.lock().ok())
            .map_or(0, |st| st.viewers.len())
    }
}

impl Drop for Orange {
    fn drop(&mut self) {
        // Request every cancellation before field Drops join, so a slow picker
        // cannot leave an entire avatar batch running during shutdown.
        self.thumbnail_job.cancel();
        self.avatar_job.request(None);
        self.friend_avatar_job.cancel();
        if let Some(job) = self.presence_job.as_mut() {
            job.cancel();
        }
        if let Some(job) = self.retiring_presence_job.as_mut() {
            job.cancel();
        }
        self.troubleshoot.cancel();
    }
}

type ClientOwner = Rc<RefCell<Option<client::Client>>>;

fn finish_owned_client(owner: &ClientOwner) -> anyhow::Result<()> {
    let Some(mut client) = owner.borrow_mut().take() else {
        return Ok(());
    };
    if let Err(error) = client.shutdown_final() {
        owner.borrow_mut().replace(client);
        return Err(error);
    }
    Ok(())
}

fn main() {
    // Must precede every window so the client and viewer processes share one
    // taskbar group despite being different executables.
    if let Err(error) = set_taskbar_identity() {
        eprintln!("[client] could not set taskbar identity: {error}");
    }

    // Diagnostic: capture every window and report, since a windowsgui binary
    // has no console to print to.
    if std::env::args().any(|a| a == "--test-capture") {
        let mut report = String::new();
        match supervisor::list_windows() {
            Ok(windows) => {
                for w in windows {
                    match capture::thumbnail(w.hwnd as isize, 320, 180) {
                        Some((tw, th, bytes)) => report.push_str(&format!(
                            "OK    {tw}x{th} {} bytes   {}\n",
                            bytes.len(),
                            w.title
                        )),
                        None => {
                            report.push_str(&format!("FAIL                      {}\n", w.title))
                        }
                    }
                }
            }
            Err(err) => report.push_str(&format!("list failed: {err}\n")),
        }
        let path = std::env::temp_dir().join("orange-capture-test.txt");
        let _ = std::fs::write(path, report);
        return;
    }

    // A second launch should surface the window that already exists rather than
    // start a rival process. Checked before the client so the loser exits without
    // ever adding a second icon.
    if client::defer_to_running_instance() {
        return;
    }

    // Installed before the UI so a failure here is visible as a missing icon
    // rather than a half-started app.
    let client_owner = Rc::new(RefCell::new(client::Client::install().ok()));
    let client_available = client_owner.borrow().is_some();
    let app_client_owner = Rc::clone(&client_owner);

    Application::new().run(move |cx: &mut App| {
        let quit_owner = Rc::clone(&app_client_owner);
        cx.on_app_quit(move |_| {
            // GPUI is still tearing down Windows UI here. Signal the tray
            // owner now and only join after the app's message loop returns.
            if let Some(client) = quit_owner.borrow().as_ref() {
                if let Err(error) = client.request_shutdown() {
                    eprintln!("[client] could not request tray shutdown: {error:#}");
                }
            }
            std::future::ready(())
        })
        // GPUI subscriptions cancel on Drop; detaching retains this observer
        // until the App emitter itself is dropped.
        .detach();

        let bounds = Bounds::centered(None, size(px(ui::WINDOW_WIDTH), px(ui::WINDOW_HEIGHT)), cx);
        let window = cx
            .open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(bounds)),
                    titlebar: Some(TitlebarOptions {
                        title: Some("orange".into()),
                        // Hide the system titlebar so we can draw our own.
                        // GPUI documents this as supported on Windows.
                        appears_transparent: true,
                        traffic_light_position: None,
                    }),
                    // Every screen is laid out for exactly this size and the
                    // window never changes size again, so there is no minimum
                    // to declare - `window_min_size` was set to 360x480 here,
                    // below every size the app actually used, and was inert
                    // anyway because the window is not resizable.
                    is_resizable: false,
                    ..Default::default()
                },
                |window, cx| cx.new(|cx| Orange::new(window, cx, client_available)),
            )
            .unwrap();
        cx.activate(true);

        // Closing the window hides it instead of quitting: a client app should
        // keep streaming when its window is dismissed. Quit lives in the client
        // menu.
        let _ = window.update(cx, |_, window, cx| {
            let view = cx.entity();
            window.on_window_should_close(cx, move |_, cx| {
                if client_available {
                    view.update(cx, |view, cx| {
                        view.hide_window();
                        cx.notify();
                    });
                    false
                } else {
                    true
                }
            });
        });

        // The client runs its own Win32 message loop on another thread, so its
        // events arrive over a channel and are drained on a timer here.
        if client_available {
            let event_owner = Rc::clone(&app_client_owner);
            let locale_owner = Rc::clone(&app_client_owner);
            let _ = window.update(cx, |view, _, cx| {
                if let Some(client) = locale_owner.borrow().as_ref() {
                    client.set_locale(view.locale);
                }
                cx.observe_self(move |view, _| {
                    if let Some(client) = locale_owner.borrow().as_ref() {
                        client.set_locale(view.locale);
                    }
                })
                .detach();
            });
            cx.spawn(async move |cx| loop {
                Timer::after(Duration::from_millis(200)).await;
                loop {
                    let event = match event_owner.borrow().as_ref().map(client::Client::try_recv) {
                        None => return,
                        Some(Ok(event)) => event,
                        Some(Err(std::sync::mpsc::TryRecvError::Empty)) => break,
                        Some(Err(std::sync::mpsc::TryRecvError::Disconnected)) => return,
                    };
                    match event {
                        client::ClientEvent::Show | client::ClientEvent::Settings => {
                            // The window may be hidden rather than merely
                            // unfocused, so un-hide before activating.
                            client::show_main_window();
                            let _ = cx.update(|cx| {
                                let _ = window.update(cx, |view, window, cx| {
                                    let before = view.screen;
                                    if event == client::ClientEvent::Settings {
                                        if view.screen == Screen::PickWindow {
                                            view.leave_picker(Screen::Settings);
                                        } else {
                                            view.screen = Screen::Settings;
                                        }
                                    }
                                    view.logo_epoch = view.logo_epoch.wrapping_add(1);
                                    cx.notify();
                                    window.activate_window();
                                    if event == client::ClientEvent::Settings {
                                        view.play_interaction(
                                            before,
                                            window.is_window_active(),
                                            None,
                                        );
                                    }
                                });
                            });
                        }
                        client::ClientEvent::Quit => {
                            // GPUI can still be joining owned background jobs
                            // after its message loop stops. Dismiss the window now.
                            client::hide_main_window();
                            let _ = cx.update(|cx| cx.quit());
                            return;
                        }
                    }
                }
            })
            .detach();
        }
    });

    if let Err(error) = finish_owned_client(&client_owner) {
        client::fail_fast(
            "final app shutdown could not clean up client ownership",
            &error,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn screen_cues_distinguish_entering_and_backing_out() {
        use sound::UiCue::{Back, Open};

        assert_eq!(Screen::Home.transition_cue(Screen::Home), None);
        assert_eq!(Screen::Home.transition_cue(Screen::Settings), Some(Open));
        assert_eq!(Screen::Settings.transition_cue(Screen::Home), Some(Back));
        assert_eq!(
            Screen::PickWindow.transition_cue(Screen::Streaming),
            Some(Open)
        );
        assert_eq!(
            Screen::Streaming.transition_cue(Screen::Watching),
            Some(Back)
        );
        assert_eq!(Screen::SignedOut.transition_cue(Screen::Home), Some(Open));
        assert_eq!(Screen::Home.transition_cue(Screen::SignedOut), Some(Back));
    }

    fn friend_test_app() -> Orange {
        Orange {
            client_available: false,
            root_focus: None,
            screen: Screen::Home,
            session: Some(login_session()),
            windows: Vec::new(),
            thumbnails: Default::default(),
            cursor_choices: PickerCursorChoices::default(),
            thumbnail_job: Default::default(),
            avatar: None,
            avatar_job: Default::default(),
            quality: 1,
            fps: 60,
            active_target: None,
            active_preview: None,
            host: None,
            watches: Vec::new(),
            logging_in: None,
            notice: None,
            server: DEFAULT_SERVER.into(),
            picker_scroll: gpui::ScrollHandle::new(),
            settings_scroll: gpui::ScrollHandle::new(),
            friends_scroll: gpui::ScrollHandle::new(),
            friend_drag_scrolling: false,
            update_collapsed: false,
            choice_motion: None,
            entered: (Screen::Home, false),
            copied_at: None,
            copied_code: None,
            own_codes: Vec::new(),
            viewers_seen: 0,
            friends: Vec::new(),
            friend_offers: Vec::new(),
            friend_accounts: Default::default(),
            legacy_friends: Vec::new(),
            friend_sync: friends::Sync::default(),
            requests_open: false,
            friend_menu: None,
            muted_stream_alert_friend_ids: Default::default(),
            friend_code_help: false,
            audio_haptics: true,
            presence: Default::default(),
            presence_job: None,
            retiring_presence_job: None,
            presence_revision: None,
            presence_client: Default::default(),
            presence_due: Instant::now(),
            presence_error: None,
            friend_avatars: Default::default(),
            friend_avatar_job: Default::default(),
            logo_epoch: 0,
            animate: false,
            updates: update::UpdateController::new(),
            troubleshoot: troubleshoot::TroubleshootState::default(),
            locale: i18n::Locale::En,
        }
    }

    #[test]
    fn the_tick_digest_notices_presence_and_request_changes_without_copying_them() {
        // The digest stopped copying the roster and request inbox every tick.
        // Their fingerprints must still change when a row would repaint.
        let mut app = friend_test_app();
        app.friends = vec![friend("42")];
        app.presence
            .insert("42".into(), presence::Presence::Offline);
        let before = app.digest();
        assert!(app.digest() == before, "an idle tick must not repaint");

        app.presence.insert(
            "42".into(),
            presence::Presence::Live {
                code: "ABC-234".into(),
            },
        );
        let live = app.digest();
        assert!(live != before, "a friend going live must repaint");

        app.friend_sync.snapshot.incoming = vec![friends::Contact {
            profile: friend("77"),
            revision: "r1".into(),
        }];
        assert!(app.digest() != live, "a new request must repaint");
    }

    #[test]
    fn account_load_uses_its_own_cached_order_and_clears_previous_presence() {
        // A second identity must not inherit the first one's ordering or live
        // indicators, even when both accounts know the same people.
        let mut app = friend_test_app();
        app.friend_accounts.insert(
            "one".into(),
            session::AccountFriends {
                friends: vec![friend("a"), friend("b")],
                custom_friend_order: Some(vec!["b".into(), "a".into()]),
                ..Default::default()
            },
        );
        app.friend_accounts.insert(
            "two".into(),
            session::AccountFriends {
                friends: vec![friend("a"), friend("b")],
                ..Default::default()
            },
        );
        app.load_friend_account("one");
        assert_eq!(app.friends[0].id, "b");
        app.presence.insert("a".into(), presence::Presence::Full);
        app.load_friend_account("two");
        assert_eq!(app.friends[0].id, "a");
        assert!(app.presence.is_empty());
        app.load_friend_account("one");
        assert_eq!(app.friends[0].id, "b");
    }

    #[test]
    fn profile_change_is_visible_to_the_tick_digest() {
        // Presence can refresh a name without changing the relay roster or
        // live state, and the next tick must still repaint the row.
        let mut app = friend_test_app();
        app.friends = vec![friend("42")];
        let before = app.digest();
        app.friends[0].name = "Renamed".into();
        assert!(app.digest() != before);
    }

    #[test]
    fn cursor_choices_start_with_source_defaults_and_do_not_leak_between_targets() {
        // Desktop cursor was on and window cursor off before the control existed.
        let mut choices = PickerCursorChoices::default();
        assert!(choices.visible(0));
        assert!(!choices.visible(11));
        assert!(!choices.visible(22));
        choices.toggle(0);
        choices.toggle(11);
        assert!(!choices.visible(0));
        assert!(choices.visible(11));
        assert!(!choices.visible(22));
        choices.toggle(11);
        assert!(!choices.visible(11));
        choices.clear();
        assert!(choices.visible(0));
        assert!(!choices.visible(11));
    }

    #[test]
    fn cursor_checkbox_control_event_only_changes_picker_state() {
        let mut app = friend_test_app();
        app.screen = Screen::PickWindow;

        app.apply_picker_control(PickerControlEvent::ToggleCursor(0));

        assert!(!app.cursor_choices.visible(0));
        assert!(app.active_target.is_none());
        assert!(app.screen == Screen::PickWindow);
    }

    #[test]
    fn invalid_friend_moves_do_not_touch_account_order_or_presence() {
        // A stale drag target must not write preferences or disturb an active
        // presence subscription; these cases return before any file access.
        let mut app = friend_test_app();
        app.friends = vec![friend("a"), friend("b")];
        app.presence.insert("a".into(), presence::Presence::Full);
        app.presence_revision = Some("revision".into());
        let before = app.friends.clone();
        assert!(!app.move_friend_to("a", "a"));
        assert!(!app.move_friend_to("a", "missing"));
        assert!(!app.move_friend_to("missing", "b"));
        assert_eq!(app.friends, before);
        assert!(app.friend_accounts.is_empty());
        assert_eq!(app.presence.get("a"), Some(&presence::Presence::Full));
        assert_eq!(app.presence_revision.as_deref(), Some("revision"));
    }

    #[test]
    fn room_code_validation_accepts_generated_codes_and_rejects_clipboard_text() {
        // Clipboard contents are arbitrary; malformed text must not start a
        // watch child just to learn that the relay cannot find it.
        assert!(is_valid_room_code("ABC-234"));
        assert!(is_valid_room_code("XYZ-789"));
        assert!(!is_valid_room_code("ABC123"));
        assert!(!is_valid_room_code("ABC-123"));
        assert!(!is_valid_room_code("ABC-23!"));
    }

    #[test]
    fn malformed_join_code_is_rejected_before_starting_a_watch() {
        let mut app = friend_test_app();

        app.join("not-a-room-code".into());

        assert!(app.watches.is_empty());
        assert_eq!(
            app.notice.as_ref().map(|notice| notice.text.as_str()),
            Some(i18n::Locale::En.catalog().notice.invalid_room_code)
        );
    }

    #[test]
    fn add_friend_without_a_code_shows_inline_help_instead_of_an_alert() {
        let mut app = friend_test_app();
        for clipboard in ["", "someone's Discord username"] {
            app.offer_friend_code(clipboard);
            assert!(app.friend_code_help);
            assert!(app.notice.is_none());
            assert!(app.pending_friend().is_none());
        }

        app.offer_friend_code("orange-friend:1:42:Friend");
        assert!(!app.friend_code_help);
        assert_eq!(app.pending_friend().unwrap().id, "42");
    }

    #[test]
    fn sending_a_request_does_not_locally_create_a_friendship() {
        // The first implementation immediately saved a one-sided friendship.
        // Only the relay's accepted snapshot may now populate the roster.
        let mut app = friend_test_app();
        app.friend_sync.synced = true;
        app.offer_friend_code("orange-friend:1:42:Friend");
        let offered = app.pending_friend().unwrap();
        app.add_friend(offered.clone());
        assert!(app.friends.is_empty());
        assert_eq!(app.pending_friend(), Some(offered.clone()));
        assert!(app.friend_sync.busy());
        assert!(app.watches.is_empty());
        assert!(app.host.is_none());
    }

    #[test]
    fn rejected_friend_sessions_sign_out_but_storage_outages_keep_the_login() {
        // Automatic logout must clear the real CLI session file, but tests
        // sharing this process's data directory could remove it in between.
        const CHILD: &str = "ORANGE_TEST_FRIEND_AUTH";
        if std::env::var_os(CHILD).is_none() {
            let dir = tempfile::tempdir().unwrap();
            let mut child = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "tests::rejected_friend_sessions_sign_out_but_storage_outages_keep_the_login",
                    "--nocapture",
                ])
                .env(CHILD, "1")
                .env("ORANGE_TEST_DATA_DIR", dir.path())
                .spawn()
                .unwrap();
            let deadline = Instant::now() + Duration::from_secs(10);
            loop {
                if let Some(status) = child.try_wait().unwrap() {
                    assert!(status.success());
                    return;
                }
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    panic!("friend auth child timed out");
                }
                std::thread::sleep(Duration::from_millis(10));
            }
        }
        let path = session::data_directory().unwrap().join("session.json");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(
            &path,
            r#"{"id":"123","name":"Orange User","token":"token","avatar_url":null}"#,
        )
        .unwrap();
        let server = background::tests::HttpServer::new(vec![
            (503, b"storage unavailable".to_vec()),
            (401, vec![]),
        ]);
        let mut app = friend_test_app();
        app.server = server.url("/ws").replacen("http://", "ws://", 1);
        let deadline = Instant::now() + Duration::from_secs(5);
        while app.friend_sync.error.is_none() {
            app.poll_friends();
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(app.session.is_some());
        assert!(session::load().unwrap().is_some());
        app.friend_sync.refresh();
        while app.session.is_some() {
            app.poll_friends();
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(app.screen == Screen::SignedOut);
        assert!(session::load().unwrap().is_none());
        assert!(!app.friend_sync.synced);
        server.finish();
    }

    fn friend(id: &str) -> session::Friend {
        session::Friend {
            id: id.into(),
            name: format!("Friend {id}"),
            avatar_url: None,
        }
    }

    fn presence_entry(id: &str, presence: presence::Presence) -> presence::Entry {
        presence::Entry {
            id: id.into(),
            name: None,
            avatar_url: None,
            presence,
        }
    }

    fn fixture_watch_session(mode: &str) -> WatchSession {
        WatchSession {
            code: "ABC-123".into(),
            server: DEFAULT_SERVER.into(),
            cascade: 0,
            retry_budget: WATCH_RETRY_BUDGET,
            retried_after_initial_ice_failure: false,
            announced: false,
            supervisor: supervisor::watch_test_child(mode),
        }
    }

    fn watch_spawner_for_modes(
        modes: std::sync::Arc<std::sync::Mutex<std::collections::VecDeque<&'static str>>>,
        calls: std::sync::Arc<std::sync::Mutex<Vec<(String, String, usize)>>>,
    ) -> impl FnMut(&str, &str, usize) -> anyhow::Result<Supervisor> {
        move |code, server, cascade| {
            calls
                .lock()
                .unwrap()
                .push((code.to_string(), server.to_string(), cascade));
            let mode = modes
                .lock()
                .unwrap()
                .pop_front()
                .expect("retry attempted more times than configured");
            Ok(supervisor::watch_test_child(mode))
        }
    }

    fn poll_watches_until(
        app: &mut Orange,
        mut spawn: impl FnMut(&str, &str, usize) -> anyhow::Result<Supervisor>,
        mut done: impl FnMut(&Orange) -> bool,
    ) {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            app.poll_watch_lifecycle_with(&mut spawn);
            if done(app) {
                return;
            }
            assert!(Instant::now() < deadline, "watch lifecycle did not settle");
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    #[test]
    fn initial_ice_failure_retries_once_then_surfaces_a_friendly_error() {
        let mut app = friend_test_app();
        app.watches.push(fixture_watch_session("ice-failed-exit1"));
        let modes = std::sync::Arc::new(std::sync::Mutex::new(std::collections::VecDeque::from([
            "ice-failed-exit1",
        ])));
        let calls = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let mut spawn = watch_spawner_for_modes(modes, calls.clone());

        let mut saw_retry_notice = false;
        poll_watches_until(&mut app, &mut spawn, |app| {
            saw_retry_notice |= app.notice.as_ref().is_some_and(|notice| {
                notice.text == i18n::Locale::En.catalog().notice.watch_retry
                    && notice.kind == NoticeKind::Ordinary
            });
            app.watches.is_empty()
        });

        assert_eq!(
            app.notice.as_ref().map(|notice| notice.text.as_str()),
            Some(i18n::Locale::En.catalog().notice.watch_retry_failed)
        );
        assert!(saw_retry_notice, "first failure did not show retry notice");
        assert!(matches!(
            app.notice.as_ref().map(|notice| notice.kind),
            Some(NoticeKind::Failure)
        ));
        let calls = calls.lock().unwrap().clone();
        assert_eq!(calls.len(), 1, "retry budget must allow only one respawn");
        assert_eq!(
            calls[0],
            ("ABC-123".to_string(), DEFAULT_SERVER.to_string(), 0)
        );
    }

    #[test]
    fn a_watch_that_connected_before_failing_does_not_retry() {
        let mut app = friend_test_app();
        app.watches
            .push(fixture_watch_session("ice-connected-then-failed-exit1"));
        let modes = std::sync::Arc::new(std::sync::Mutex::new(std::collections::VecDeque::new()));
        let calls = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let mut spawn = watch_spawner_for_modes(modes, calls.clone());

        poll_watches_until(&mut app, &mut spawn, |app| app.watches.is_empty());

        assert!(calls.lock().unwrap().is_empty());
        assert_ne!(
            app.notice.as_ref().map(|notice| notice.text.as_str()),
            Some(i18n::Locale::En.catalog().notice.watch_retry_failed)
        );
    }

    #[test]
    fn a_retried_connection_that_later_connects_does_not_report_initial_ice_failure() {
        // Once the fresh attempt connects, a later stream error must not be
        // mislabeled as another failed initial connection.
        let mut app = friend_test_app();
        app.watches.push(fixture_watch_session("ice-failed-exit1"));
        let modes = std::sync::Arc::new(std::sync::Mutex::new(std::collections::VecDeque::from([
            "ice-connected-then-failed-exit1",
        ])));
        let calls = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let mut spawn = watch_spawner_for_modes(modes, calls.clone());
        poll_watches_until(&mut app, &mut spawn, |app| app.watches.is_empty());
        assert_eq!(calls.lock().unwrap().len(), 1);
        assert!(app.notice.is_some());
        assert_ne!(
            app.notice.as_ref().map(|notice| notice.text.as_str()),
            Some(i18n::Locale::En.catalog().notice.watch_retry_failed)
        );
    }

    #[test]
    fn watch_end_marker_exits_without_retry() {
        let mut app = friend_test_app();
        app.watches.push(fixture_watch_session("ended-exit0"));
        let modes = std::sync::Arc::new(std::sync::Mutex::new(std::collections::VecDeque::new()));
        let calls = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let mut spawn = watch_spawner_for_modes(modes, calls.clone());

        poll_watches_until(&mut app, &mut spawn, |app| app.watches.is_empty());

        assert!(calls.lock().unwrap().is_empty());
        assert_eq!(
            app.notice.as_ref().map(|notice| notice.text.as_str()),
            Some(i18n::Locale::En.catalog().notice.stream_ended)
        );
    }

    #[test]
    fn clean_exit_with_failed_ice_marker_does_not_retry() {
        let mut app = friend_test_app();
        app.watches.push(fixture_watch_session("ice-failed-exit0"));
        let modes = std::sync::Arc::new(std::sync::Mutex::new(std::collections::VecDeque::new()));
        let calls = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let mut spawn = watch_spawner_for_modes(modes, calls.clone());

        poll_watches_until(&mut app, &mut spawn, |app| app.watches.is_empty());

        assert!(calls.lock().unwrap().is_empty());
        assert!(app.notice.is_none());
    }

    #[test]
    fn retry_waits_for_stdout_and_reuses_the_same_watch_metadata() {
        let mut app = friend_test_app();
        app.watches
            .push(fixture_watch_session("ice-failed-with-host-exit1"));
        let modes = std::sync::Arc::new(std::sync::Mutex::new(std::collections::VecDeque::from([
            "wait",
        ])));
        let calls = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let mut spawn = watch_spawner_for_modes(modes, calls.clone());

        poll_watches_until(&mut app, &mut spawn, |app| {
            app.pending_friend().is_some()
                && app
                    .watches
                    .first()
                    .is_some_and(|watch| watch.retried_after_initial_ice_failure)
        });

        assert_eq!(
            app.pending_friend()
                .as_ref()
                .map(|friend| friend.id.as_str()),
            Some("42")
        );
        let calls = calls.lock().unwrap().clone();
        assert_eq!(calls.len(), 1);
        assert_eq!(
            calls[0],
            ("ABC-123".to_string(), DEFAULT_SERVER.to_string(), 0)
        );
        app.stop_all_watches();
    }

    #[test]
    fn manually_stopping_watches_never_recreates_them() {
        let mut app = friend_test_app();
        app.watches.push(fixture_watch_session("ice-failed-exit1"));
        let modes = std::sync::Arc::new(std::sync::Mutex::new(std::collections::VecDeque::from([
            "ice-failed-exit1",
        ])));
        let calls = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let mut spawn = watch_spawner_for_modes(modes, calls.clone());

        app.stop_all_watches();
        app.poll_watch_lifecycle_with(&mut spawn);

        assert!(app.watches.is_empty());
        assert!(calls.lock().unwrap().is_empty());
    }

    #[test]
    fn reject_session_clears_watches_before_any_retry_attempt() {
        let mut app = friend_test_app();
        app.watches.push(fixture_watch_session("ice-failed-exit1"));
        let modes = std::sync::Arc::new(std::sync::Mutex::new(std::collections::VecDeque::from([
            "ice-failed-exit1",
        ])));
        let calls = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let mut spawn = watch_spawner_for_modes(modes, calls.clone());

        app.reject_session();
        app.poll_watch_lifecycle_with(&mut spawn);

        assert!(app.watches.is_empty());
        assert!(app.screen == Screen::SignedOut);
        assert!(calls.lock().unwrap().is_empty());
    }

    #[test]
    fn a_session_ending_only_moves_the_screen_that_was_showing_it() {
        // Closing a game ended the stream and also threw its host out of
        // Settings, where they may have been halfway through something.
        for (case, screen, watching, expected) in [
            ("settings", Screen::Settings, false, Screen::Settings),
            ("home", Screen::Home, true, Screen::Home),
            ("streaming", Screen::Streaming, false, Screen::Home),
            (
                "streaming and watching",
                Screen::Streaming,
                true,
                Screen::Watching,
            ),
            ("watching", Screen::Watching, true, Screen::Watching),
        ] {
            let mut app = friend_test_app();
            app.host = Some(supervisor::watch_test_child("wait"));
            if watching {
                app.watches.push(fixture_watch_session("wait"));
            }
            app.screen = screen;
            app.stop_host();
            assert!(app.screen == expected, "from {case}");
            app.stop_all_watches();
        }

        // Closing the last viewer while also hosting used to leave an empty
        // "0 VIEWER WINDOWS OPEN" screen up until the next tick.
        let mut app = friend_test_app();
        app.host = Some(supervisor::watch_test_child("wait"));
        app.watches.push(fixture_watch_session("wait"));
        app.screen = Screen::Watching;
        app.stop_watch(0);
        assert!(app.screen == Screen::Home);
        app.stop_host();
    }

    #[test]
    fn a_new_viewer_window_takes_a_free_position_not_an_occupied_one() {
        let mut app = friend_test_app();
        for cascade in [0, 1, 2] {
            app.watches.push(WatchSession {
                cascade,
                ..fixture_watch_session("wait")
            });
        }
        assert_eq!(app.free_cascade(), 3);
        app.stop_watch(0);
        // Counting the two left gave 2, which the third viewer still held.
        assert_eq!(app.free_cascade(), 0);
        app.stop_all_watches();
        assert_eq!(app.free_cascade(), 0);
    }

    #[test]
    fn one_viewer_replacing_another_is_visible_to_the_tick_digest() {
        // Both changes land between two ticks, so the count never moves.
        let mut app = friend_test_app();
        let host = supervisor::watch_test_child("wait");
        host.status.lock().unwrap().viewers = vec!["First".into()];
        app.host = Some(host);
        let before = app.digest();
        app.host.as_ref().unwrap().status.lock().unwrap().viewers = vec!["Second".into()];
        assert!(app.digest() != before);
        app.stop_host();
    }

    #[test]
    fn a_friend_who_changes_their_picture_gets_the_new_one() {
        // Presence brought the new URL, but a friend who already had a picture
        // was never fetched again, so the old one stayed until a restart.
        let picture = || {
            let mut bytes = std::io::Cursor::new(Vec::new());
            image::RgbaImage::new(1, 1)
                .write_to(&mut bytes, image::ImageFormat::Png)
                .unwrap();
            bytes.into_inner()
        };
        let server = background::tests::HttpServer::new(vec![(200, picture()), (200, picture())]);
        let mut app = friend_test_app();
        app.friends = vec![friend("42")];
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut shown = None;
        for path in ["/old", "/new"] {
            app.friends[0].avatar_url = Some(server.url(path));
            let before = app.digest();
            while app.friend_avatars.get("42").map(std::sync::Arc::as_ptr) == shown {
                app.poll_friend_avatars();
                assert!(Instant::now() < deadline, "{path} was not fetched");
                std::thread::sleep(Duration::from_millis(1));
            }
            assert!(app.digest() != before, "{path} would not repaint the row");
            shown = app.friend_avatars.get("42").map(std::sync::Arc::as_ptr);
        }
        assert!(server.finish()[1].1.starts_with("GET /new "));
    }

    #[test]
    fn stopping_children_keeps_their_last_friend_offer_available() {
        // Exercise real stdout readers and each explicit teardown path. A
        // mutex-only test cannot catch dropping the supervisor before draining
        // its final output, including output from an already-exited child.
        for mode in ["watch", "all", "host", "exited"] {
            let mut app = friend_test_app();
            let mut child = supervisor::friend_test_child(mode != "exited");
            let deadline = Instant::now() + Duration::from_secs(10);
            loop {
                let running = child.running();
                let ready = !child.status.lock().unwrap().met.is_empty();
                if ready && (mode != "exited" || !running) {
                    break;
                }
                assert!(
                    Instant::now() < deadline,
                    "friend child timed out in {mode}"
                );
                std::thread::sleep(Duration::from_millis(10));
            }
            if mode == "host" {
                app.host = Some(child);
                app.stop_host();
            } else {
                app.watches.push(WatchSession {
                    code: "ABC-234".into(),
                    server: app.server.clone(),
                    cascade: 0,
                    retry_budget: WATCH_RETRY_BUDGET,
                    retried_after_initial_ice_failure: false,
                    announced: false,
                    supervisor: child,
                });
                if mode == "all" {
                    app.stop_all_watches();
                } else {
                    app.stop_watch(0);
                }
            }
            assert_eq!(
                app.pending_friend().unwrap().id,
                "42",
                "lost offer in {mode}"
            );
            assert!(app.host.is_none());
            assert!(app.watches.is_empty());
            app.dismiss_friend_offer("42");
            assert!(app.pending_friend().is_none());
        }
    }

    #[test]
    fn an_existing_friend_does_not_hide_another_streams_add_offer() {
        // The old find_map selected the first host and only then filtered
        // known friends, hiding every later unknown host and joining viewer.
        let offers = vec![friend("self"), friend("known"), friend("new")];
        let known = vec![friend("known")];
        assert_eq!(
            next_friend_offer(&offers, &known, Some("self")).unwrap().id,
            "new"
        );
        assert!(next_friend_offer(&offers, &known, None).is_none());
    }

    #[test]
    fn friend_menu_stays_bound_to_id_when_list_order_changes() {
        // A poll can reorder rows while their contextual action is open.
        let mut app = friend_test_app();
        app.friends = vec![friend("a"), friend("b")];
        app.friend_menu = Some(FriendMenu {
            friend_id: "a".into(),
            friend_name: "Friend a".into(),
            anchor: gpui::point(px(40.0), px(40.0)),
            return_focus: None,
            menu_focus: None,
            mute_focus: None,
            move_up_focus: None,
            move_down_focus: None,
            remove_focus: None,
        });

        app.friends.swap(0, 1);

        assert_eq!(
            app.friend_menu_target().map(|friend| friend.id.as_str()),
            Some("a")
        );
    }

    #[test]
    fn friend_menu_dismisses_when_target_no_longer_exists() {
        // Removal on another device must retire an already-open menu here.
        let mut app = friend_test_app();
        app.friends = vec![friend("a")];
        app.friend_menu = Some(FriendMenu {
            friend_id: "a".into(),
            friend_name: "Friend a".into(),
            anchor: gpui::point(px(40.0), px(40.0)),
            return_focus: None,
            menu_focus: None,
            mute_focus: None,
            move_up_focus: None,
            move_down_focus: None,
            remove_focus: None,
        });

        app.friends.clear();
        app.dismiss_friend_menu_for_state();

        assert!(app.friend_menu.is_none());
    }

    #[test]
    fn removing_from_friend_menu_uses_selected_id_and_closes_the_menu() {
        // Only the selected friend has a server revision; targeting the other
        // row after a reorder would fail to enqueue this removal.
        let mut app = friend_test_app();
        let selected = friend("a");
        app.friends = vec![selected.clone(), friend("b")];
        app.friend_sync.synced = true;
        app.friend_sync.snapshot.friends = vec![friends::Contact {
            profile: selected,
            revision: "rev-a".into(),
        }];
        app.friend_menu = Some(FriendMenu {
            friend_id: "a".into(),
            friend_name: "Friend a".into(),
            anchor: gpui::point(px(40.0), px(40.0)),
            return_focus: None,
            menu_focus: None,
            mute_focus: None,
            move_up_focus: None,
            move_down_focus: None,
            remove_focus: None,
        });

        app.friends.swap(0, 1);
        let _ = app.remove_friend_from_menu();

        assert!(app.friend_menu.is_none());
        assert!(app.friend_sync.busy());
    }

    #[test]
    fn muting_from_friend_menu_uses_selected_id_after_reorder() {
        let mut app = friend_test_app();
        app.friends = vec![friend("a"), friend("b")];
        app.friend_menu = Some(FriendMenu {
            friend_id: "a".into(),
            friend_name: "Friend a".into(),
            anchor: gpui::point(px(40.0), px(40.0)),
            return_focus: None,
            menu_focus: None,
            mute_focus: None,
            move_up_focus: None,
            move_down_focus: None,
            remove_focus: None,
        });

        app.friends.swap(0, 1);
        let _ = app.toggle_friend_stream_alerts_from_menu();

        assert!(app.friend_menu.is_none());
        assert!(app.friend_stream_alerts_muted("a"));
        assert!(!app.friend_stream_alerts_muted("b"));
    }

    #[test]
    fn friend_live_alert_marks_stream_starts_but_not_initial_state_or_capacity_changes() {
        let previous =
            std::collections::HashMap::from([("42".to_string(), presence::Presence::Offline)]);
        let accepted = std::collections::HashSet::from(["42".to_string()]);
        let muted = std::collections::HashSet::new();

        assert_eq!(
            friend_presence_alert_cue(
                &previous,
                &[presence_entry(
                    "42",
                    presence::Presence::Live {
                        code: "ABC-234".into(),
                    }
                )],
                &accepted,
                &muted,
            ),
            Some(sound::Cue::FriendLive)
        );
        assert_eq!(
            friend_presence_alert_cue(
                &previous,
                &[presence_entry("42", presence::Presence::Full)],
                &accepted,
                &muted,
            ),
            Some(sound::Cue::FriendLive)
        );
        assert_eq!(
            friend_presence_alert_cue(
                &std::collections::HashMap::new(),
                &[presence_entry("42", presence::Presence::Full)],
                &accepted,
                &muted,
            ),
            None
        );
        assert_eq!(
            friend_presence_alert_cue(
                &std::collections::HashMap::from([(
                    "42".to_string(),
                    presence::Presence::Live {
                        code: "ABC-234".into(),
                    }
                )]),
                &[presence_entry("42", presence::Presence::Full)],
                &accepted,
                &muted,
            ),
            None
        );
    }

    #[test]
    fn watching_is_silent_and_does_not_hide_a_stream_start() {
        // Watching changes the friend row, but the sound is reserved for
        // a friend starting a stream, including when they had been watching.
        use presence::Presence;
        assert!(!friend_started_streaming(
            Some(&Presence::Offline),
            &Presence::Watching
        ));
        assert!(!friend_started_streaming(
            Some(&Presence::Full),
            &Presence::Watching
        ));
        assert!(friend_started_streaming(
            Some(&Presence::Watching),
            &Presence::Full
        ));
        assert!(friend_started_streaming(
            Some(&Presence::Watching),
            &Presence::Live {
                code: "ABC-234".into()
            }
        ));
    }

    #[test]
    fn friend_live_alert_ignores_muted_and_unknown_friends() {
        let previous =
            std::collections::HashMap::from([("42".to_string(), presence::Presence::Offline)]);
        assert_eq!(
            friend_presence_alert_cue(
                &previous,
                &[presence_entry(
                    "42",
                    presence::Presence::Live {
                        code: "ABC-234".into(),
                    }
                )],
                &std::collections::HashSet::new(),
                &std::collections::HashSet::new(),
            ),
            None
        );
        assert_eq!(
            friend_presence_alert_cue(
                &previous,
                &[presence_entry(
                    "42",
                    presence::Presence::Live {
                        code: "ABC-234".into(),
                    }
                )],
                &std::collections::HashSet::from(["42".to_string()]),
                &std::collections::HashSet::from(["42".to_string()]),
            ),
            None
        );
    }

    #[test]
    fn revision_presence_completion_can_start_next_poll_without_waiting_for_tick_interval() {
        let server = background::tests::HttpServer::new(vec![
            (
                200,
                br#"{"friends":[{"id":"42","state":"offline"}],"revision":"0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef"}"#.to_vec(),
            ),
            (
                200,
                br#"{"friends":[{"id":"42","state":"offline"}],"revision":"fedcba9876543210fedcba9876543210fedcba9876543210fedcba9876543210"}"#.to_vec(),
            ),
        ]);
        let mut app = friend_test_app();
        app.server = server.url("/ws").replacen("http://", "ws://", 1);
        app.friends = vec![friend("42")];
        app.presence_due = Instant::now();

        app.poll_presence();
        app.presence_job.as_mut().unwrap().join();
        app.poll_presence();

        assert!(
            app.presence_job.is_some(),
            "next long poll did not start immediately"
        );
        let _ = server.finish();
    }

    #[test]
    fn legacy_presence_reply_uses_interval_backoff_instead_of_immediate_renewal() {
        let server = background::tests::HttpServer::new(vec![(
            200,
            br#"{"friends":[{"id":"42","state":"offline"}]}"#.to_vec(),
        )]);
        let mut app = friend_test_app();
        app.server = server.url("/ws").replacen("http://", "ws://", 1);
        app.friends = vec![friend("42")];
        app.presence_due = Instant::now();

        app.poll_presence();
        app.presence_job.as_mut().unwrap().join();
        app.poll_presence();

        assert!(app.presence_job.is_none());
        assert!(app.presence_revision.is_none());
        assert!(app.presence_due > Instant::now());
        let _ = server.finish();
    }

    #[test]
    fn refreshing_presence_can_replace_one_waiting_worker_without_growth() {
        let (first_entered_tx, first_entered_rx) = std::sync::mpsc::channel();
        let (first_release_tx, first_release_rx) = std::sync::mpsc::channel();
        let mut app = friend_test_app();
        app.presence_job = Some(presence::start_job(Default::default(), move |_| {
            let _ = first_entered_tx.send(());
            let _ = first_release_rx.recv_timeout(Duration::from_secs(3));
            Ok(presence::Snapshot {
                friends: Vec::new(),
                revision: None,
            })
        }));
        first_entered_rx
            .recv_timeout(Duration::from_secs(3))
            .unwrap();

        app.refresh_presence_now();
        assert!(app.presence_job.is_none());
        assert!(app.retiring_presence_job.is_some());

        let (second_entered_tx, second_entered_rx) = std::sync::mpsc::channel();
        let (second_release_tx, second_release_rx) = std::sync::mpsc::channel();
        app.presence_job = Some(presence::start_job(Default::default(), move |_| {
            let _ = second_entered_tx.send(());
            let _ = second_release_rx.recv_timeout(Duration::from_secs(3));
            Ok(presence::Snapshot {
                friends: Vec::new(),
                revision: None,
            })
        }));
        second_entered_rx
            .recv_timeout(Duration::from_secs(3))
            .unwrap();

        app.refresh_presence_now();
        assert!(app.presence_job.is_some());
        assert!(app.retiring_presence_job.is_some());

        let _ = first_release_tx.send(());
        let _ = second_release_tx.send(());
        if let Some(mut job) = app.presence_job.take() {
            job.join();
        }
        if let Some(mut job) = app.retiring_presence_job.take() {
            job.join();
        }
    }

    #[test]
    fn a_background_identity_changes_ui_state_and_survives_child_teardown() {
        // Previously both digests read the already-updated child mutex, so an
        // identity arriving before tick never caused a repaint. Child exit
        // also destroyed the only copy before Home could offer it.
        let mut offers = Vec::new();
        let status = std::sync::Mutex::new(supervisor::StreamStatus::default());
        status.lock().unwrap().met.push(friend("42"));
        let before = next_friend_offer(&offers, &[], Some("self")).cloned();
        collect_met_friends(&mut offers, &status);
        assert!(status.lock().unwrap().met.is_empty());
        drop(status);
        let after = next_friend_offer(&offers, &[], Some("self")).cloned();
        assert_ne!(before, after);
        assert_eq!(after.unwrap().id, "42");
    }

    #[test]
    fn reopening_the_picker_removes_old_selectable_targets_before_enumeration() {
        // A closed HWND from the previous visit must not remain selectable
        // while the replacement list is waiting on a slow enumeration worker.
        let mut windows = vec![WindowTarget {
            hwnd: 7,
            title: "Closed window".into(),
            process: "test.exe".into(),
            width: 1,
            height: 1,
        }];
        let image = capture::to_image((1, 1, vec![0; 4])).unwrap();
        let mut thumbnails = std::collections::HashMap::from([(7, image)]);
        let mut jobs = PickerJobs::default();

        begin_picker_refresh(&mut windows, &mut thumbnails, &mut jobs);

        assert!(windows.is_empty(), "stale HWNDs are still selectable");
        assert!(thumbnails.is_empty(), "stale previews are still visible");
        // Dropping the last handle leaves the pixels in GPUI's texture atlas,
        // so each visit used to leak a full set of previews.
        assert_eq!(capture::retired_image_count(), 1);
        assert!(jobs.is_loading());
        assert!(jobs.is_busy());
    }

    fn icon_frame(size: u16) -> image::RgbaImage {
        let source = include_bytes!("../../../assets/icon.ico");
        let count = u16::from_le_bytes([source[4], source[5]]) as usize;
        for index in 0..count {
            let start = 6 + index * 16;
            let width = if source[start] == 0 {
                256
            } else {
                u16::from(source[start])
            };
            let height = if source[start + 1] == 0 {
                256
            } else {
                u16::from(source[start + 1])
            };
            if (width, height) != (size, size) {
                continue;
            }

            let length = u32::from_le_bytes(
                source[start + 8..start + 12]
                    .try_into()
                    .expect("ICO entry length"),
            ) as usize;
            let offset = u32::from_le_bytes(
                source[start + 12..start + 16]
                    .try_into()
                    .expect("ICO entry offset"),
            ) as usize;
            let mut single = Vec::with_capacity(22 + length);
            single.extend_from_slice(&source[..4]);
            single.extend_from_slice(&1u16.to_le_bytes());
            single.extend_from_slice(&source[start..start + 12]);
            single.extend_from_slice(&22u32.to_le_bytes());
            single.extend_from_slice(&source[offset..offset + length]);
            return image::load_from_memory_with_format(&single, image::ImageFormat::Ico)
                .expect("valid icon frame")
                .into_rgba8();
        }
        panic!("icon has no {size}px frame");
    }

    fn login_session() -> session::Session {
        session::Session {
            name: "Orange User".into(),
            id: "123".into(),
            avatar_url: None,
            token: "token".into(),
        }
    }

    #[test]
    fn taskbar_identity_matches_viewer_process() {
        assert_eq!(APP_USER_MODEL_ID, "brnbtt.orange");
        set_taskbar_identity().expect("taskbar identity should be accepted by Windows");
    }

    #[test]
    fn app_icon_is_a_full_size_neon_ring_at_every_windows_size() {
        // Three icons in a row were rejected: a dark tile whose thin scanlines
        // faded beside its neighbours, a crescent that read as the letter C,
        // and the same ring at 72% of the frame, which looked smaller than
        // Discord and Spotify. The ring now fills the frame like they do,
        // hollow in the middle, with nothing behind it.
        for size in [16, 20, 24, 32, 40, 48, 64, 96, 128, 256] {
            let frame = icon_frame(size);
            let size = u32::from(size);
            assert_eq!(frame.dimensions(), (size, size));

            let edge = size - 1;
            assert!(
                [(0, 0), (0, edge), (edge, 0), (edge, edge)]
                    .into_iter()
                    .all(|(x, y)| frame.get_pixel(x, y).0[3] < 32),
                "{size}px frame should have no tile behind the ring"
            );
            let centre = frame.get_pixel(size / 2, size / 2).0[3];
            assert!(
                centre < 160,
                "{size}px ring should be hollow (alpha {centre})"
            );

            // The tube crosses the horizontal midline near both edges.
            let middle = size / 2;
            let lit = |x: u32| {
                let [red, green, blue, alpha] = frame.get_pixel(x, middle).0;
                alpha >= 200 && red >= 220 && red > green && green > blue
            };
            let reach = size * 3 / 20;
            assert!(
                (0..reach).any(lit),
                "{size}px ring does not reach the left edge"
            );
            assert!(
                (size - reach..size).any(lit),
                "{size}px ring does not reach the right edge"
            );
        }
    }
    #[test]
    fn login_poll_preserves_session_success_across_child_exit_races() {
        let mut loads = 0;
        let session = poll_login(
            || {
                loads += 1;
                Ok((loads == 2).then(login_session))
            },
            || Some("child exited".into()),
            i18n::Locale::En.catalog(),
        )
        .expect("login should be terminal")
        .expect("second load should win");
        assert_eq!(session.name, "Orange User");
        assert_eq!(loads, 2);

        let mut failure_checks = 0;
        let session = poll_login(
            || Ok(Some(login_session())),
            || {
                failure_checks += 1;
                Some("child exited".into())
            },
            i18n::Locale::En.catalog(),
        )
        .expect("login should be terminal")
        .expect("initial load should win");
        assert_eq!(session.name, "Orange User");
        assert_eq!(failure_checks, 0);
    }
}
