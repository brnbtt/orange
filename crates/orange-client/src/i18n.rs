//! UI language catalogs.
//!
//! Copy lives here, not in the views. A struct catalog makes a missing
//! translation a compile error instead of a runtime blank, which is how
//! string-key tables go stale. Adding a language is a new file and a
//! [`Locale`] arm.

mod en;
mod pt_br;

use serde::{Deserialize, Serialize};
use std::time::Duration;

/// Languages the client can render. Persist as BCP-47 tags.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Locale {
    #[serde(rename = "en")]
    En,
    #[serde(rename = "pt-BR")]
    PtBr,
}

impl Locale {
    pub fn catalog(self) -> &'static Catalog {
        match self {
            Self::En => &en::CATALOG,
            Self::PtBr => &pt_br::CATALOG,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::En => "en",
            Self::PtBr => "pt-BR",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::En => "English",
            Self::PtBr => "Português",
        }
    }

    pub const ALL: [Self; 2] = [Self::En, Self::PtBr];

    /// Map a Windows locale name such as `pt-BR` or `en-US`.
    ///
    /// Any Portuguese tag uses Brazilian Portuguese because that is the only
    /// translation we ship. Unknown tags stay English.
    pub fn from_windows_name(name: &str) -> Self {
        let tag = name.trim();
        if tag.len() >= 2 && tag.as_bytes()[..2].eq_ignore_ascii_case(b"pt") {
            Self::PtBr
        } else {
            Self::En
        }
    }

    pub fn detect() -> Self {
        Self::from_windows_name(&windows_locale_name())
    }
}

fn windows_locale_name() -> String {
    let mut name = [0u16; 85];
    // SAFETY: `name` is a writable UTF-16 buffer. The API writes a
    // NUL-terminated locale name and returns the length including NUL.
    let len = unsafe { windows::Win32::Globalization::GetUserDefaultLocaleName(&mut name) };
    if len <= 1 {
        return String::new();
    }
    String::from_utf16_lossy(&name[..len as usize - 1])
}

pub fn fill(template: &str, value: impl std::fmt::Display) -> String {
    match template.split_once("{}") {
        Some((head, tail)) => format!("{head}{value}{tail}"),
        None => template.to_string(),
    }
}

pub fn fill2(
    template: &str,
    first: impl std::fmt::Display,
    second: impl std::fmt::Display,
) -> String {
    fill(&fill(template, first), second)
}

#[derive(Clone, Copy)]
pub struct Catalog {
    pub chrome: Chrome,
    pub tray: Tray,
    pub home: Home,
    pub requests: Requests,
    pub pick: Pick,
    pub stream: Stream,
    pub settings: Settings,
    pub update: Update,
    pub troubleshoot: Troubleshoot,
    pub notice: Notice,
}

#[derive(Clone, Copy)]
pub struct Chrome {
    pub share: &'static str,
    pub streaming: &'static str,
    pub watching: &'static str,
    pub settings: &'static str,
}

#[derive(Clone, Copy)]
pub struct Tray {
    pub open: &'static str,
    pub settings: &'static str,
    pub quit: &'static str,
}

#[derive(Clone, Copy)]
pub struct Home {
    pub share_heading: &'static str,
    pub share_blurb: &'static str,
    pub waiting_discord: &'static str,
    pub sign_in_discord: &'static str,
    pub finish_in_browser: &'static str,
    pub continue_without: &'static str,
    pub streaming_now: &'static str,
    pub stream_full: &'static str,
    pub not_streaming: &'static str,
    pub checking: &'static str,
    pub alerts_muted: &'static str,
    pub watching: &'static str,
    pub join: &'static str,
    pub unmute_alerts: &'static str,
    pub mute_alerts: &'static str,
    pub move_friend_up: &'static str,
    pub move_friend_down: &'static str,
    pub drag_to_reorder: &'static str,
    pub remove_friend: &'static str,
    pub discord_id: &'static str,
    pub saving: &'static str,
    pub send_request: &'static str,
    pub dismiss: &'static str,
    pub add_friend: &'static str,
    pub copy_my_code: &'static str,
    pub friend_code_copied: &'static str,
    pub friend_code_clipboard: &'static str,
    pub copy_their_code: &'static str,
    pub add_friends_without: &'static str,
    pub sign_in_to_exchange: &'static str,
    pub sign_in: &'static str,
    pub tab_friends: &'static str,
    pub tab_requests: &'static str,
    pub syncing: &'static str,
    pub sign_in_again_sync: &'static str,
    pub retry: &'static str,
    pub no_friends_yet: &'static str,
    pub add_friends_above: &'static str,
    pub already_have_code: &'static str,
    pub signed_out: &'static str,
    pub relay_restarted: &'static str,
    pub could_not_reach_relay: &'static str,
    pub relay_retrying: &'static str,
    pub relay_outdated: &'static str,
    pub of_streaming: &'static str,
    pub open_watcher: &'static str,
    pub open_watchers: &'static str,
    pub view_active_stream: &'static str,
    pub start_streaming: &'static str,
    pub join_with_code: &'static str,
    pub signed_in_as: &'static str,
    pub anonymous: &'static str,
    pub sign_out: &'static str,
}

#[derive(Clone, Copy)]
pub struct Requests {
    pub accept: &'static str,
    pub decline: &'static str,
    pub cancel: &'static str,
    pub wants_friends: &'static str,
    pub request_pending: &'static str,
    pub incoming: &'static str,
    pub sent: &'static str,
    pub empty_title: &'static str,
    pub empty_body: &'static str,
    pub waiting_on_you: &'static str,
    pub nothing_sent: &'static str,
}

#[derive(Clone, Copy)]
pub struct Pick {
    pub finding_sources: &'static str,
    pub source_available: &'static str,
    pub sources_available: &'static str,
    pub entire_screen: &'static str,
    pub choose_what: &'static str,
    pub click_preview: &'static str,
    pub show_cursor: &'static str,
    pub refresh: &'static str,
    pub finding_windows: &'static str,
    pub no_windows: &'static str,
    pub back: &'static str,
    pub includes_system_audio: &'static str,
    pub full_display_audio: &'static str,
    pub no_preview: &'static str,
    pub capturing: &'static str,
    pub preview_unavailable: &'static str,
}

#[derive(Clone, Copy)]
pub struct Stream {
    pub selected_source: &'static str,
    pub streaming: &'static str,
    pub starting: &'static str,
    pub source_preview_unavailable: &'static str,
    pub source_preview: &'static str,
    pub share_code: &'static str,
    pub copied: &'static str,
    pub click_to_copy: &'static str,
    pub connecting: &'static str,
    pub nobody_watching: &'static str,
    pub n_watching: &'static str,
    pub back: &'static str,
    pub stop_streaming: &'static str,
    pub open_own_viewer: &'static str,
    pub close: &'static str,
    pub watching_friends: &'static str,
    pub watch_another: &'static str,
    pub close_all: &'static str,
    pub viewer_window_open: &'static str,
    pub viewer_windows_open: &'static str,
}

#[derive(Clone, Copy)]
pub struct Settings {
    pub not_signed_in: &'static str,
    pub sign_in_to_share: &'static str,
    pub sign_out: &'static str,
    pub sign_in: &'static str,
    pub resolution: &'static str,
    pub frame_rate: &'static str,
    pub quality_details: [&'static str; 4],
    pub fps_details: [&'static str; 2],
    pub updates: &'static str,
    pub diagnostics: &'static str,
    pub logs_recent: &'static str,
    pub open_folder: &'static str,
    pub language: &'static str,
    pub language_detail: &'static str,
    pub audio_haptics: &'static str,
    pub audio_haptics_detail: &'static str,
    pub troubleshooting: &'static str,
    pub last_run: &'static str,
    pub last_connection: &'static str,
    pub last_stream_problem: &'static str,
    pub last_stream_problem_detail: &'static str,
    pub connection_established: &'static str,
    pub no_completed_check: &'static str,
    pub try_stream_then: &'static str,
    pub current_checks: &'static str,
    pub windows_may_ask: &'static str,
    pub stopping: &'static str,
    pub cancel: &'static str,
    pub run_again: &'static str,
    pub troubleshoot: &'static str,
    pub fixing: &'static str,
    pub fix_connection: &'static str,
    pub send_results: &'static str,
    pub sending: &'static str,
    pub sent: &'static str,
    pub send_report: &'static str,
    pub copy_report: &'static str,
    pub try_stream_friend: &'static str,
    pub account: &'static str,
    pub video: &'static str,
    pub defaults: &'static str,
    pub system: &'static str,
    pub help: &'static str,
    pub version: &'static str,
    pub done: &'static str,
}

#[derive(Clone, Copy)]
pub struct Update {
    pub update_now: &'static str,
    pub check_again: &'static str,
    pub check_now: &'static str,
    pub checking_short: &'static str,
    pub downloading_short: &'static str,
    pub available_heading: &'static str,
    pub beta_ready: &'static str,
    pub downloading_heading: &'static str,
    pub will_restart: &'static str,
    pub paused_heading: &'static str,
    pub auto_off: &'static str,
    pub checking: &'static str,
    pub downloading: &'static str,
    pub is_available: &'static str,
    pub up_to_date: &'static str,
    pub up_to_date_ago: &'static str,
    pub just_now: &'static str,
    pub minute_ago: &'static str,
    pub minutes_ago: &'static str,
    pub hour_ago: &'static str,
    pub hours_ago: &'static str,
    pub day_ago: &'static str,
    pub days_ago: &'static str,
    pub could_not_check: &'static str,
    pub download_failed: &'static str,
    pub could_not_start: &'static str,
}

#[derive(Clone, Copy)]
pub struct Troubleshoot {
    pub headline_stopping: &'static str,
    pub headline_repair: &'static str,
    pub headline_running: &'static str,
    pub headline_found: &'static str,
    pub headline_idle: &'static str,
    pub summary_attention: &'static str,
    pub summary_ok: &'static str,
    pub summary_needs: &'static str,
    pub summary_incomplete: &'static str,
    pub looks_good: &'static str,
    pub needs_attention: &'static str,
    pub could_not_check: &'static str,
    pub firewall_fail_action: &'static str,
    pub check_runtime: &'static str,
    pub check_capture: &'static str,
    pub check_encoder: &'static str,
    pub check_decoder: &'static str,
    pub check_audio: &'static str,
    pub check_signalling: &'static str,
    pub check_stun: &'static str,
    pub check_ice: &'static str,
    pub check_firewall: &'static str,
    pub fail_reinstall: &'static str,
    pub fail_driver: &'static str,
    pub fail_internet: &'static str,
    pub fail_network: &'static str,
    pub fail_firewall: &'static str,
    pub fail_retry: &'static str,
    pub inconclusive_network: &'static str,
    pub inconclusive_firewall: &'static str,
    pub inconclusive_retry: &'static str,
    pub upload_sending: &'static str,
    pub upload_stopping: &'static str,
    pub upload_sent: &'static str,
    pub upload_retry: &'static str,
    pub upload_sign_in: &'static str,
    pub repair_updated: &'static str,
    pub repair_no_change: &'static str,
    pub repair_not_local: &'static str,
    pub repair_failed: &'static str,
    pub repair_not_run: &'static str,
    pub repair_declined: &'static str,
    pub repair_cancelled: &'static str,
    pub repair_unverified: &'static str,
}

#[derive(Clone, Copy)]
pub struct Notice {
    pub sign_in_manage_friends: &'static str,
    pub own_account: &'static str,
    pub already_friends: &'static str,
    pub they_sent_request: &'static str,
    pub request_pending: &'static str,
    pub change_saving: &'static str,
    pub wait_sync: &'static str,
    pub new_request: &'static str,
    pub request_sent: &'static str,
    pub request_accepted: &'static str,
    pub request_declined: &'static str,
    pub request_cancelled: &'static str,
    pub friend_removed: &'static str,
    pub friend_change_failed: &'static str,
    pub friend_not_found: &'static str,
    pub friend_changed: &'static str,
    pub friend_limit: &'static str,
    pub friend_throttled: &'static str,
    pub relay_unreachable: &'static str,
    pub load_session: &'static str,
    pub load_preferences: &'static str,
    pub load_both: &'static str,
    pub diagnostics_missing: &'static str,
    pub diagnostics_open_failed: &'static str,
    pub report_copied: &'static str,
    pub already_a_friend: &'static str,
    pub sign_in_add_friends: &'static str,
    pub own_friend_code: &'static str,
    pub pending_request: &'static str,
    pub copy_code_failed: &'static str,
    pub sign_in_share_code: &'static str,
    pub save_preferences: &'static str,
    pub sign_out_failed: &'static str,
    pub session_expired: &'static str,
    pub media_runtime_missing: &'static str,
    pub stream_ended: &'static str,
    pub no_clipboard_code: &'static str,
    pub invalid_room_code: &'static str,
    pub already_watching: &'static str,
    pub own_stream_code: &'static str,
    pub watch_retry: &'static str,
    pub watch_retry_failed: &'static str,
    pub login_cancelled: &'static str,
    pub login_timed_out: &'static str,
    pub login_failed: &'static str,
    pub picker_failed: &'static str,
    pub stream_start_failed: &'static str,
    pub watch_start_failed: &'static str,
    pub stream_not_found: &'static str,
    pub stream_full: &'static str,
    pub source_closed: &'static str,
    pub relay_lost: &'static str,
    pub host_not_answering: &'static str,
    pub stopped_unexpectedly: &'static str,
    pub quality_limited: &'static str,
    pub update_not_applied: &'static str,
}

impl Catalog {
    pub fn quality_detail(&self, index: usize) -> &'static str {
        self.settings
            .quality_details
            .get(index)
            .copied()
            .unwrap_or("")
    }

    pub fn fps_detail(&self, index: usize) -> &'static str {
        self.settings.fps_details.get(index).copied().unwrap_or("")
    }

    pub fn check_label(&self, id: &str) -> &'static str {
        match id {
            "runtime" => self.troubleshoot.check_runtime,
            "capture" => self.troubleshoot.check_capture,
            "encoder" => self.troubleshoot.check_encoder,
            "decoder" => self.troubleshoot.check_decoder,
            "audio" => self.troubleshoot.check_audio,
            "signalling" => self.troubleshoot.check_signalling,
            "stun" => self.troubleshoot.check_stun,
            "ice" => self.troubleshoot.check_ice,
            "firewall" => self.troubleshoot.check_firewall,
            _ => "",
        }
    }

    pub fn fail_action(&self, id: &str) -> &'static str {
        match id {
            "runtime" | "capture" | "audio" => self.troubleshoot.fail_reinstall,
            "encoder" | "decoder" => self.troubleshoot.fail_driver,
            "signalling" => self.troubleshoot.fail_internet,
            "stun" | "ice" => self.troubleshoot.fail_network,
            "firewall" => self.troubleshoot.fail_firewall,
            _ => self.troubleshoot.fail_retry,
        }
    }

    pub fn inconclusive_action(&self, id: &str) -> &'static str {
        match id {
            "stun" | "ice" => self.troubleshoot.inconclusive_network,
            "firewall" => self.troubleshoot.inconclusive_firewall,
            _ => self.troubleshoot.inconclusive_retry,
        }
    }

    pub fn checked_ago(&self, elapsed: Duration) -> String {
        let seconds = elapsed.as_secs();
        match seconds {
            0..=59 => self.update.just_now.to_string(),
            60..=3599 => {
                let n = seconds / 60;
                if n == 1 {
                    self.update.minute_ago.to_string()
                } else {
                    fill(self.update.minutes_ago, n)
                }
            }
            3600..=86_399 => {
                let n = seconds / 3600;
                if n == 1 {
                    self.update.hour_ago.to_string()
                } else {
                    fill(self.update.hours_ago, n)
                }
            }
            _ => {
                let n = seconds / 86_400;
                if n == 1 {
                    self.update.day_ago.to_string()
                } else {
                    fill(self.update.days_ago, n)
                }
            }
        }
    }

    /// The same age, able to open a sentence: "Há 1 dia. Esta foi...".
    pub fn checked_ago_sentence(&self, elapsed: Duration) -> String {
        let age = self.checked_ago(elapsed);
        let mut letters = age.chars();
        match letters.next() {
            Some(first) => first.to_uppercase().collect::<String>() + letters.as_str(),
            None => age,
        }
    }

    /// Say what a host, watch or login child reported, in the UI's language.
    ///
    /// The child prints one `Error: ...` line in English, and that line used to
    /// be the toast. The outcomes an ordinary session can reach have their own
    /// words; anything else gets `otherwise`, and its text goes to the log.
    ///
    /// Matched by how it starts: the causes follow on the same line, as in
    /// `Error: could not reach the relay: error sending request: ...`.
    pub fn child_error(&self, message: &str, otherwise: &'static str) -> &'static str {
        let message = message.trim();
        let message = message.strip_prefix("Error: ").unwrap_or(message);
        let notice = &self.notice;
        [
            ("no stream with code", notice.stream_not_found),
            ("stream is full", notice.stream_full),
            ("the shared window was closed", notice.source_closed),
            ("could not reach the relay", notice.relay_unreachable),
            (
                "could not reach signalling server",
                notice.relay_unreachable,
            ),
            (
                "the Orange service did not answer in time",
                notice.relay_unreachable,
            ),
            (
                "lost the connection to the Orange service",
                notice.relay_lost,
            ),
            (
                "the host did not send the stream details in time",
                notice.host_not_answering,
            ),
            ("login timed out", notice.login_timed_out),
            ("login attempt expired", notice.login_timed_out),
            ("Login was cancelled", notice.login_cancelled),
        ]
        .into_iter()
        .find_map(|(start, text)| message.starts_with(start).then_some(text))
        .unwrap_or(otherwise)
    }

    /// Why the relay refused a friend change. It answers 429 both for a full
    /// list and for asking too fast, and only its text tells them apart.
    pub fn friend_change_refused(&self, status: u16, detail: &str) -> &'static str {
        match status {
            404 => self.notice.friend_not_found,
            409 => self.notice.friend_changed,
            429 if detail.starts_with("too many requests") => self.notice.friend_throttled,
            429 => self.notice.friend_limit,
            _ => self.notice.friend_change_failed,
        }
    }

    /// The bitrate-cap notice. The child sends one English sentence, so take
    /// its four numbers; a wording this does not know is shown as it came.
    pub fn quality_limit(&self, message: &str) -> String {
        let numbers: Vec<&str> = message
            .split(|character: char| !character.is_ascii_digit())
            .filter(|number| !number.is_empty())
            .collect();
        match numbers[..] {
            [_, _, _, _] => numbers
                .into_iter()
                .fold(self.notice.quality_limited.to_string(), |text, number| {
                    fill(&text, number)
                }),
            _ => message.to_string(),
        }
    }

    pub fn update_failure(&self, message: &str) -> String {
        if message == en::CATALOG.update.could_not_check
            || message == pt_br::CATALOG.update.could_not_check
        {
            self.update.could_not_check.to_string()
        } else if message == en::CATALOG.update.download_failed
            || message == pt_br::CATALOG.update.download_failed
        {
            self.update.download_failed.to_string()
        } else if message == en::CATALOG.update.could_not_start
            || message == pt_br::CATALOG.update.could_not_start
        {
            self.update.could_not_start.to_string()
        } else {
            message.to_string()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_locale_names_select_portuguese_or_english() {
        // First launch follows the OS language. pt-PT still maps to pt-BR
        // because that is the only Portuguese catalog.
        assert_eq!(Locale::from_windows_name("pt-BR"), Locale::PtBr);
        assert_eq!(Locale::from_windows_name("pt-br"), Locale::PtBr);
        assert_eq!(Locale::from_windows_name("pt-PT"), Locale::PtBr);
        assert_eq!(Locale::from_windows_name("en-US"), Locale::En);
        assert_eq!(Locale::from_windows_name(""), Locale::En);
    }

    #[test]
    fn locale_round_trips_through_preferences_json() {
        assert_eq!(serde_json::to_string(&Locale::En).unwrap(), "\"en\"");
        assert_eq!(serde_json::to_string(&Locale::PtBr).unwrap(), "\"pt-BR\"");
        assert_eq!(
            serde_json::from_str::<Locale>("\"pt-BR\"").unwrap(),
            Locale::PtBr
        );
    }

    #[test]
    fn captions_in_every_language_fit_the_settings_card() {
        // Same 48-character budget as the English supervisor captions: a wrap
        // changes card height and shoves the list while a fade is running.
        const BUDGET: usize = 48;
        for locale in Locale::ALL {
            let copy = locale.catalog();
            for detail in copy
                .settings
                .quality_details
                .iter()
                .chain(copy.settings.fps_details.iter())
            {
                assert!(
                    detail.chars().count() <= BUDGET,
                    "{locale:?} caption over budget: {detail:?}"
                );
                assert!(
                    !detail.ends_with('.'),
                    "{locale:?} caption has a terminal period: {detail:?}"
                );
                assert!(!detail.is_empty(), "{locale:?} has an empty caption");
            }
        }
    }

    #[test]
    fn ago_wording_matches_the_settings_caption_style() {
        let en = Locale::En.catalog();
        assert_eq!(en.checked_ago(Duration::from_secs(0)), "just now");
        assert_eq!(en.checked_ago(Duration::from_secs(120)), "2 minutes ago");
        let pt = Locale::PtBr.catalog();
        assert_eq!(pt.checked_ago(Duration::from_secs(120)), "há 2 minutos");
        // Troubleshooting showed "1 days ago", in English in either language.
        let day = Duration::from_secs(86_400);
        assert_eq!(en.checked_ago(day), "1 day ago");
        assert_eq!(en.checked_ago(day * 3), "3 days ago");
        assert_eq!(pt.checked_ago_sentence(day), "Há 1 dia");
    }

    #[test]
    fn child_errors_reach_the_user_translated_and_without_their_prefix() {
        // Joining a stream that had just ended showed "Error: no stream with
        // code ABC-234" in a Portuguese window.
        for locale in Locale::ALL {
            let copy = locale.catalog();
            for (line, expected) in [
                (
                    "Error: no stream with code ABC-234",
                    copy.notice.stream_not_found,
                ),
                ("Error: stream is full", copy.notice.stream_full),
                (
                    "Error: the shared window was closed",
                    copy.notice.source_closed,
                ),
                ("Error: login timed out", copy.notice.login_timed_out),
                (
                    "Error: could not reach signalling server at wss://relay.test/ws: \
                     IO error: No such host is known. (os error 11001)",
                    copy.notice.relay_unreachable,
                ),
                (
                    "Error: could not reach the relay: error sending request: dns error",
                    copy.notice.relay_unreachable,
                ),
                ("Error: Login was cancelled", copy.notice.login_cancelled),
                // Never the text itself: it is English and may name a file.
                ("Error: read session C:\\Users\\me", "fallback"),
            ] {
                assert_eq!(copy.child_error(line, "fallback"), expected, "{locale:?}");
            }
        }
    }

    /// The crates share no constants, so nothing else notices when one of them
    /// rewords a message. Offline users were told to open Troubleshooting
    /// because this looked for a text the child never printed.
    #[test]
    fn every_known_child_error_is_still_what_the_child_prints() {
        const PEER: &str = include_str!("../../orange/src/peer.rs");
        const HOST: &str = include_str!("../../orange/src/peer/host.rs");
        const WATCH: &str = include_str!("../../orange/src/peer/watch.rs");
        const LOGIN: &str = include_str!("../../orange/src/auth.rs");
        const MAIN: &str = include_str!("../../orange/src/main.rs");
        const SOCKET: &str = include_str!("../../orange-signal/src/client.rs");
        const RELAY: &str = include_str!("../../orange-signal/src/relay.rs");
        const DISCORD: &str = include_str!("../../orange-signal/src/auth.rs");
        for (source, printed) in [
            (RELAY, "no stream with code "),
            (RELAY, "stream is full"),
            (HOST, "the shared window was closed"),
            (LOGIN, "could not reach the relay"),
            (SOCKET, "could not reach signalling server at "),
            (PEER, "the Orange service did not answer in time; "),
            (PEER, "lost the connection to the Orange service, "),
            (WATCH, "the host did not send the stream details in time; "),
            (LOGIN, "login timed out"),
            (LOGIN, "login attempt expired"),
            (DISCORD, "Login was cancelled"),
        ] {
            assert!(
                source.contains(&format!("\"{printed}")),
                "{printed:?} is no longer printed"
            );
            for locale in Locale::ALL {
                let text = locale.catalog().child_error(printed, "fallback");
                assert_ne!(text, "fallback", "{locale:?}: {printed:?}");
            }
        }
        // Waiting fixes one kind of 429 and not the other.
        const SERVER: &str = include_str!("../../orange-signal/src/server.rs");
        for locale in Locale::ALL {
            let copy = locale.catalog();
            for (sent, expected) in [
                (
                    "too many requests right now; try again shortly",
                    copy.notice.friend_throttled,
                ),
                ("friend or request limit reached", copy.notice.friend_limit),
            ] {
                assert!(SERVER.contains(sent), "{sent:?} is no longer sent");
                assert_eq!(copy.friend_change_refused(429, sent), expected);
            }
        }
        // Causes are printed on the same line, and the cap notice as a sentence
        // whose four numbers `quality_limit` takes.
        assert!(MAIN.contains(r#"format!("Error: {error:#}")"#));
        assert!(MAIN.contains(
            r#""Automatic quality is limited to {} Mbps at {width}x{height} and {fps} fps""#
        ));
    }

    #[test]
    fn failure_notices_have_nowhere_to_splice_a_raw_error() {
        // "Could not save preferences: {}" put an English system message, a
        // path or a URL carrying friend ids in front of the user.
        for locale in Locale::ALL {
            let notice = &locale.catalog().notice;
            for text in [
                notice.friend_change_failed,
                notice.load_session,
                notice.load_preferences,
                notice.load_both,
                notice.diagnostics_open_failed,
                notice.copy_code_failed,
                notice.save_preferences,
                notice.sign_out_failed,
                notice.login_failed,
                notice.picker_failed,
                notice.stream_start_failed,
                notice.watch_start_failed,
                notice.relay_lost,
                notice.host_not_answering,
            ] {
                assert!(!text.contains("{}"), "{locale:?}: {text}");
            }
        }
    }

    #[test]
    fn the_bitrate_cap_notice_keeps_its_numbers_in_either_language() {
        let sent = "Automatic quality is limited to 20 Mbps at 2560x1440 and 120 fps";
        for locale in Locale::ALL {
            let notice = locale.catalog().quality_limit(sent);
            assert!(!notice.contains("{}"), "{notice}");
            for number in ["20 Mbps", "2560", "1440", "120 fps"] {
                assert!(notice.contains(number), "{locale:?}: {notice}");
            }
        }
        let pt = Locale::PtBr.catalog();
        assert_ne!(pt.quality_limit(sent), sent);
        assert_eq!(pt.quality_limit("Something else"), "Something else");
    }
}
