//! Telling a viewer that the network, not Orange, is holding the stream back.
//!
//! A full connection makes the picture drop frames, which looks exactly like
//! a fault in the app. The media code decides when that is happening and for
//! how long it has to last; this holds what it last said, how it is worded,
//! and how the overlay moves from one state to the next.

use super::SharedOverlay;
use crate::language::Language;
use crate::motion::{self, Tween};
use std::hash::{Hash, Hasher};
use std::time::Instant;

/// What is known about a stream the network is not delivering in full.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
// Until the media code reports trouble, only the tests construct these.
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) enum NetworkTrouble {
    /// Nothing worth saying. No notice.
    #[default]
    None,
    /// The stream is not arriving in full and either side could be why.
    Unclear,
    /// This viewer's own connection is what cannot keep up.
    Viewer,
}

/// The same message at two lengths; the shorter one is for small windows.
pub(super) struct NoticeCopy {
    pub(super) full: &'static str,
    pub(super) short: &'static str,
}

impl NetworkTrouble {
    /// Every word of the notice, in every language.
    ///
    /// Says what is measured, never why: a connection that is full of a
    /// download is not "slow", and nobody here knows there is a download.
    pub(super) const fn copy(self, language: Language) -> Option<NoticeCopy> {
        let copy = match (self, language) {
            (Self::None, _) => return None,
            (Self::Unclear, Language::En) => NoticeCopy {
                full: "The network can't keep up with this stream.",
                short: "The network can't keep up.",
            },
            (Self::Viewer, Language::En) => NoticeCopy {
                full: "Your connection can't keep up. Pausing downloads may help.",
                short: "Your connection can't keep up.",
            },
            (Self::Unclear, Language::PtBr) => NoticeCopy {
                full: "A rede não está dando conta desta transmissão.",
                short: "A rede não está dando conta.",
            },
            (Self::Viewer, Language::PtBr) => NoticeCopy {
                full: "Sua conexão não está dando conta. Pausar downloads pode ajudar.",
                short: "Sua conexão não está dando conta.",
            },
        };
        Some(copy)
    }
}

/// Say what the viewer should be told about the network, from any thread.
///
/// Repeating the current state costs a lock and nothing else, so a monitor
/// can call this on every sample. It has no timing of its own: a state shows
/// as soon as it is set and stays until another replaces it.
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn set_network_trouble(overlay: &SharedOverlay, trouble: NetworkTrouble) {
    if let Ok(mut overlay) = overlay.lock() {
        overlay.notice.wanted = trouble;
    }
}

/// The notice on screen and the change it is in the middle of.
pub(super) struct Notice {
    wanted: NetworkTrouble,
    /// The message drawn. Keeps its last value while it fades out.
    shown: NetworkTrouble,
    /// The message `shown` is replacing, and since when.
    leaving: Option<(NetworkTrouble, Instant)>,
    presence: Tween,
}

impl Notice {
    pub(super) fn new() -> Self {
        Self {
            wanted: NetworkTrouble::None,
            shown: NetworkTrouble::None,
            leaving: None,
            presence: Tween::new(0.0),
        }
    }

    #[cfg(test)]
    pub(super) fn set_for_tests(&mut self, trouble: NetworkTrouble) {
        self.wanted = trouble;
    }

    /// How far the notice has arrived, `0..=1`.
    pub(super) fn presence(&self, now: Instant) -> f32 {
        self.presence.value(now)
    }

    pub(super) fn shown(&self) -> NetworkTrouble {
        self.shown
    }

    /// The message on its way out and how far the change has gone, `0..1`.
    pub(super) fn turning(&self, now: Instant) -> Option<(NetworkTrouble, f32)> {
        let (leaving, since) = self.leaving?;
        let turn = motion::progress(now.saturating_duration_since(since), motion::ENTER);
        (turn < 1.0).then_some((leaving, turn))
    }

    /// A different message is wanted and nothing is still changing. One that
    /// lands mid-change waits, rather than cutting the first change short.
    fn change_due(&self, now: Instant) -> bool {
        self.wanted != NetworkTrouble::None
            && self.wanted != self.shown
            && self.turning(now).is_none()
    }

    /// Head for the wanted state.
    pub(super) fn sync(&mut self, now: Instant, animate: bool) {
        if self.change_due(now) {
            let visible = self.presence(now) > 0.0;
            self.leaving = (visible && animate).then_some((self.shown, now));
            self.shown = self.wanted;
        }
        let target = f32::from(u8::from(self.wanted != NetworkTrouble::None));
        if animate {
            let duration = if target > 0.0 {
                motion::ENTER
            } else {
                motion::EXIT
            };
            self.presence.set(target, now, duration);
        } else {
            self.presence.snap(target);
        }
    }

    /// Everything about the notice that changes its picture. Constant while
    /// it is steady, so a notice that stays up costs no redraws.
    pub(super) fn signature(&self, now: Instant, hasher: &mut impl Hasher) {
        let step = |value: f32| (value * 48.0).round() as u8;
        self.wanted.hash(hasher);
        self.shown.hash(hasher);
        step(self.presence(now)).hash(hasher);
        self.turning(now)
            .map(|(leaving, turn)| (leaving, step(turn)))
            .hash(hasher);
        // A message that waited its turn needs a frame to start on.
        self.change_due(now).hash(hasher);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::hash_map::DefaultHasher;
    use std::time::Duration;

    fn key(notice: &Notice, now: Instant) -> u64 {
        let mut hasher = DefaultHasher::new();
        notice.signature(now, &mut hasher);
        hasher.finish()
    }

    #[test]
    fn trouble_eases_in_holds_still_and_eases_out() {
        let start = Instant::now();
        let mut notice = Notice::new();
        notice.sync(start, true);
        assert_eq!(notice.presence(start), 0.0);

        notice.wanted = NetworkTrouble::Viewer;
        notice.sync(start, true);
        let rising = notice.presence(start + motion::ENTER / 8);
        assert!(rising > 0.0 && rising < 1.0, "{rising}");
        // The first message fades in as itself, not out of another one.
        assert!(notice.turning(start + motion::ENTER / 8).is_none());

        let steady = start + motion::ENTER;
        assert_eq!(notice.presence(steady), 1.0);
        let held = key(&notice, steady);
        for seconds in [1, 60, 3_600] {
            let later = steady + Duration::from_secs(seconds);
            notice.sync(later, true);
            assert_eq!(key(&notice, later), held, "after {seconds}s");
        }

        let clear = steady + Duration::from_secs(4_000);
        notice.wanted = NetworkTrouble::None;
        notice.sync(clear, true);
        // The message keeps its words while it leaves.
        assert_eq!(notice.shown(), NetworkTrouble::Viewer);
        let falling = notice.presence(clear + motion::EXIT / 8);
        assert!(falling > 0.0 && falling < 1.0, "{falling}");
        assert_eq!(notice.presence(clear + motion::EXIT), 0.0);
    }

    #[test]
    fn a_change_of_message_during_another_waits_for_it_and_is_not_lost() {
        // Which side is at fault can become known while the first message is
        // still arriving. Restarting the change would flash the old words
        // back to full strength; dropping it would leave the wrong ones up.
        let start = Instant::now();
        let mut notice = Notice::new();
        notice.wanted = NetworkTrouble::Unclear;
        notice.sync(start, true);
        let settled = start + motion::ENTER;
        notice.wanted = NetworkTrouble::Viewer;
        notice.sync(settled, true);
        assert_eq!(notice.shown(), NetworkTrouble::Viewer);
        let middle = settled + motion::ENTER / 2;
        let (leaving, turn) = notice.turning(middle).unwrap();
        assert_eq!(leaving, NetworkTrouble::Unclear);
        assert!((turn - 0.5).abs() < 0.01);

        notice.wanted = NetworkTrouble::Unclear;
        notice.sync(middle, true);
        assert_eq!(notice.shown(), NetworkTrouble::Viewer);
        // Its turn coming up changes the key, so an idle picture draws it.
        let end = settled + motion::ENTER;
        assert_ne!(
            key(&notice, end),
            key(&notice, end - Duration::from_millis(1))
        );
        notice.sync(end, true);
        assert_eq!(notice.shown(), NetworkTrouble::Unclear);
        assert_eq!(notice.presence(end), 1.0);
    }

    #[test]
    fn trouble_returning_mid_exit_comes_back_from_where_it_was() {
        let start = Instant::now();
        let mut notice = Notice::new();
        notice.wanted = NetworkTrouble::Viewer;
        notice.sync(start, true);
        let settled = start + motion::ENTER;
        notice.wanted = NetworkTrouble::None;
        notice.sync(settled, true);
        let back = settled + motion::EXIT / 10;
        let before = notice.presence(back);
        assert!(before > 0.0 && before < 1.0);
        notice.wanted = NetworkTrouble::Viewer;
        notice.sync(back, true);
        assert!((notice.presence(back) - before).abs() < 1e-6);
        assert!(notice.turning(back).is_none(), "the words never changed");
    }

    #[test]
    fn with_animation_effects_off_every_change_is_immediate() {
        let now = Instant::now();
        let mut notice = Notice::new();
        for wanted in [
            NetworkTrouble::Unclear,
            NetworkTrouble::Viewer,
            NetworkTrouble::None,
            NetworkTrouble::Viewer,
        ] {
            notice.wanted = wanted;
            notice.sync(now, false);
            let on = wanted != NetworkTrouble::None;
            assert_eq!(notice.presence(now), f32::from(u8::from(on)));
            assert!(notice.turning(now).is_none());
            assert!(!on || notice.shown() == wanted);
        }
    }
}
