//! The viewer's motion vocabulary: one set of durations and curves shared by
//! the native connection surface and the video overlay.
//!
//! `QUICK`, `STAGGER` and `BREATH` match `orange-client/src/ui/theme.rs::motion`.
//! `ENTER` is longer than the client's 220ms on purpose: the overlay rework that
//! followed feedback on 1.4.0 chose 300ms in and 600ms out. Every animated
//! value in this crate resolves to one of these names, so the playback window
//! cannot drift into a second rhythm the way the client once had five
//! unrelated durations for the same kind of change.

use std::time::{Duration, Instant};

/// A detail changing in place: a hover backdrop, an icon swapping state, a
/// number ticking over.
pub(crate) const QUICK: Duration = Duration::from_millis(140);
/// Anything arriving: controls waking, a list opening, a label taking over.
pub(crate) const ENTER: Duration = Duration::from_millis(300);
/// Anything leaving. Longer than `ENTER`: an exit that is as fast as an
/// entrance reads as something breaking rather than settling.
pub(crate) const EXIT: Duration = Duration::from_millis(600);
/// How much later each successive element of a group starts.
pub(crate) const STAGGER: Duration = Duration::from_millis(60);
/// Progress travelling between two known points, such as the joining ring.
pub(crate) const TRAVEL: Duration = Duration::from_millis(520);
/// One breath of anything that pulses. The client's live dot uses the same
/// period, so a host with both windows open sees one rhythm rather than two.
pub(crate) const BREATH: Duration = Duration::from_millis(1_600);
/// The joining surface dissolving into the first video frames.
pub(crate) const REVEAL: Duration = Duration::from_millis(420);

/// Fraction of `duration` elapsed, clamped to `0..=1`.
pub(crate) fn progress(elapsed: Duration, duration: Duration) -> f32 {
    if duration.is_zero() {
        return 1.0;
    }
    (elapsed.as_secs_f32() / duration.as_secs_f32()).clamp(0.0, 1.0)
}

/// The one decelerating curve everything arrives on. It front-loads the
/// change, so 300ms eased reads faster than a linear 200ms.
pub(crate) fn ease_out_quint(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    1.0 - (1.0 - t).powi(5)
}

/// For things that both start and stop in view, such as a dissolve.
pub(crate) fn ease_in_out_cubic(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    if t < 0.5 {
        4.0 * t * t * t
    } else {
        1.0 - (-2.0 * t + 2.0).powi(3) / 2.0
    }
}

/// A swell between 0 and 1 over one `BREATH`, starting at 0.
pub(crate) fn breath(elapsed: Duration) -> f32 {
    let phase = elapsed.as_secs_f32() / BREATH.as_secs_f32();
    0.5 - 0.5 * (phase * std::f32::consts::TAU).cos()
}

/// A value easing toward a target.
///
/// Retargeting mid-flight starts from where the value currently is, so a
/// pointer that leaves before a hover finishes reverses smoothly instead of
/// jumping to the far end first.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Tween {
    from: f32,
    to: f32,
    at: Instant,
    duration: Duration,
}

impl Tween {
    pub(crate) fn new(value: f32) -> Self {
        Self {
            from: value,
            to: value,
            at: Instant::now(),
            duration: Duration::ZERO,
        }
    }

    pub(crate) fn value(&self, now: Instant) -> f32 {
        let t = progress(now.saturating_duration_since(self.at), self.duration);
        self.from + (self.to - self.from) * ease_out_quint(t)
    }

    pub(crate) fn settled(&self, now: Instant) -> bool {
        now.saturating_duration_since(self.at) >= self.duration
    }

    /// Head for `to`. Returns whether the target changed.
    pub(crate) fn set(&mut self, to: f32, now: Instant, duration: Duration) -> bool {
        if self.to == to {
            return false;
        }
        self.from = self.value(now);
        self.to = to;
        self.at = now;
        self.duration = duration;
        true
    }

    /// Jump straight to `to`, for when animation effects are off.
    pub(crate) fn snap(&mut self, to: f32) {
        self.from = to;
        self.to = to;
        self.duration = Duration::ZERO;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn curves_start_at_zero_and_settle_at_one() {
        for curve in [ease_out_quint, ease_in_out_cubic] {
            assert_eq!(curve(0.0), 0.0);
            assert_eq!(curve(1.0), 1.0);
            assert!(curve(0.5) > 0.0 && curve(0.5) < 1.0);
        }
        assert!(
            ease_out_quint(0.25) > 0.7,
            "entrances front-load the change"
        );
    }

    #[test]
    fn exits_are_slower_than_entrances_and_hover_is_quickest() {
        assert!(QUICK < ENTER && ENTER < EXIT);
        assert!(EXIT >= Duration::from_millis(500) && EXIT <= Duration::from_millis(650));
    }

    #[test]
    fn a_retargeted_tween_reverses_from_where_it_is() {
        // A hover that ends halfway must not jump to fully lit before fading.
        let start = Instant::now();
        let mut tween = Tween::new(0.0);
        assert!(tween.set(1.0, start, QUICK));
        let middle = start + QUICK / 3;
        let reached = tween.value(middle);
        assert!(reached > 0.0 && reached < 1.0);
        assert!(tween.set(0.0, middle, QUICK));
        assert!((tween.value(middle) - reached).abs() < 1e-6);
        assert_eq!(tween.value(middle + QUICK), 0.0);
        assert!(!tween.set(0.0, middle, QUICK));
        tween.snap(1.0);
        assert_eq!(tween.value(middle), 1.0);
        assert!(tween.settled(middle));
    }
}
