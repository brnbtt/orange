//! The clock behind the connection surface: turns observed stages, the host's
//! name and pointer hover into [`Scene`]s, and says when frames are needed.

use super::{target_progress, Scene, SETTLED};
use crate::connection::ConnectionStage;
use crate::motion::{self, Tween};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// How long the ring takes to creep most of the way through a slow step.
const CREEP: Duration = Duration::from_secs(3);
/// One pass of the searching comet.
const COMET: Duration = Duration::from_millis(1_800);
/// Every part of a failure's entrance has landed by then.
const FAILURE_ENTRANCE: Duration = Duration::from_millis(900);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Hover {
    #[default]
    None,
    Close,
    Action,
}

pub(crate) struct Timeline {
    born: Instant,
    animate: bool,
    stage: Option<ConnectionStage>,
    reached: ConnectionStage,
    stage_at: Instant,
    previous: Option<ConnectionStage>,
    progress_from: f32,
    host: Option<String>,
    host_portrait: Option<Arc<tiny_skia::Pixmap>>,
    host_at: Option<Instant>,
    hover: Hover,
    close_hover: Tween,
    action_hover: Tween,
}

impl Timeline {
    pub(crate) fn new(now: Instant) -> Self {
        Self {
            born: now,
            animate: true,
            stage: None,
            reached: ConnectionStage::JoiningRoom,
            stage_at: now,
            previous: None,
            progress_from: 0.0,
            host: None,
            host_portrait: None,
            host_at: None,
            hover: Hover::None,
            close_hover: Tween::new(0.0),
            action_hover: Tween::new(0.0),
        }
    }

    pub(crate) fn set_host_portrait(&mut self, portrait: Option<Arc<tiny_skia::Pixmap>>) -> bool {
        let same = match (&self.host_portrait, &portrait) {
            (Some(old), Some(new)) => Arc::ptr_eq(old, new),
            (None, None) => true,
            _ => false,
        };
        if !same {
            self.host_portrait = portrait;
        }
        !same
    }

    /// Take in the latest tracker and overlay state. Returns true when the
    /// copy or tone changed, which repaints the whole window rather than just
    /// the moving region.
    pub(crate) fn observe(
        &mut self,
        stage: ConnectionStage,
        reached: ConnectionStage,
        host: Option<&str>,
        animate: bool,
        now: Instant,
    ) -> bool {
        let mut changed = animate != self.animate;
        self.animate = animate;
        let first = self.stage.is_none();
        if self.stage != Some(stage) {
            match self.stage {
                Some(previous) => {
                    self.progress_from = self.progress_at(now);
                    self.previous = Some(previous);
                }
                None => self.progress_from = target_progress(stage, reached, 0.0),
            }
            self.stage = Some(stage);
            self.stage_at = now;
            changed = true;
        }
        self.reached = reached;
        let host = host.map(str::trim).filter(|name| !name.is_empty());
        if host != self.host.as_deref() {
            // A name already known at the first paint is simply there; one
            // that arrives later takes over from the crescent.
            self.host_at = (!first).then_some(now);
            self.host = host.map(String::from);
            changed = true;
        }
        changed
    }

    /// Returns true when the hovered target changed.
    pub(crate) fn hover(&mut self, hover: Hover, now: Instant) -> bool {
        if hover == self.hover {
            return false;
        }
        self.hover = hover;
        let (close, action) = match hover {
            Hover::None => (0.0, 0.0),
            Hover::Close => (1.0, 0.0),
            Hover::Action => (0.0, 1.0),
        };
        if self.animate {
            self.close_hover.set(close, now, motion::QUICK);
            self.action_hover.set(action, now, motion::QUICK);
        } else {
            self.close_hover.snap(close);
            self.action_hover.snap(action);
        }
        true
    }

    fn progress_at(&self, now: Instant) -> f32 {
        let Some(stage) = self.stage else {
            return 0.0;
        };
        if !self.animate {
            return target_progress(stage, self.reached, 0.0);
        }
        let since = now.saturating_duration_since(self.stage_at);
        let creep = 1.0 - (-since.as_secs_f32() / CREEP.as_secs_f32()).exp();
        let to = target_progress(stage, self.reached, creep);
        let t = motion::ease_out_quint(motion::progress(since, motion::TRAVEL));
        self.progress_from + (to - self.progress_from) * t
    }

    pub(crate) fn scene(&self, now: Instant) -> Option<Scene> {
        let stage = self.stage?;
        let since = |at: Instant| {
            if self.animate {
                now.saturating_duration_since(at)
            } else {
                SETTLED
            }
        };
        let in_progress = !matches!(
            stage,
            ConnectionStage::Failed(_) | ConnectionStage::Connected
        );
        let alive = now.saturating_duration_since(self.born);
        Some(Scene {
            stage,
            reached: self.reached,
            previous: self.previous,
            host: self.host.clone(),
            host_portrait: self.host_portrait.clone(),
            since_stage: since(self.stage_at),
            since_host: self.host_at.map_or(SETTLED, since),
            progress: self.progress_at(now),
            breath: if self.animate {
                motion::breath(alive)
            } else {
                1.0
            },
            comet: (self.animate && in_progress)
                .then(|| (alive.as_secs_f32() % COMET.as_secs_f32()) / COMET.as_secs_f32()),
            close_hover: self.close_hover.value(now),
            action_hover: self.action_hover.value(now),
        })
    }

    /// Whether the close button's hover is still easing.
    pub(crate) fn chrome_moving(&self, now: Instant) -> bool {
        !self.close_hover.settled(now)
    }

    /// Whether another frame would look different from this one.
    ///
    /// In progress, the ring breathes and searches for as long as the surface
    /// is up; a failure animates its entrance and then holds still. With
    /// animation effects off nothing ever needs a frame.
    pub(crate) fn needs_frames(&self, now: Instant) -> bool {
        if !self.animate {
            return false;
        }
        let hovering = !self.close_hover.settled(now) || !self.action_hover.settled(now);
        match self.stage {
            None | Some(ConnectionStage::Connected) => hovering,
            Some(ConnectionStage::Failed(_)) => {
                hovering || now.saturating_duration_since(self.stage_at) < FAILURE_ENTRANCE
            }
            Some(_) => true,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::connection::ConnectionFailure;

    #[test]
    fn progress_carries_on_from_where_the_ring_was_when_a_stage_lands() {
        // Snapping to each stage's start would make the arc jump backwards
        // whenever the creep through a slow step had run ahead.
        let start = Instant::now();
        let mut timeline = Timeline::new(start);
        let joining = ConnectionStage::JoiningRoom;
        timeline.observe(joining, joining, None, true, start);
        let later = start + Duration::from_secs(2);
        let before = timeline.scene(later).unwrap().progress;
        let next = ConnectionStage::ExchangingStreamDetails;
        assert!(timeline.observe(next, next, None, true, later));
        let after = timeline.scene(later).unwrap();
        assert!((after.progress - before).abs() < 1e-5);
        assert_eq!(after.previous, Some(joining));
        let settled = timeline.scene(later + motion::TRAVEL).unwrap().progress;
        assert!(settled > before);
    }

    #[test]
    fn steady_progress_animates_while_failures_settle_and_reduced_motion_never_ticks() {
        let start = Instant::now();
        let mut timeline = Timeline::new(start);
        let route = ConnectionStage::FindingDirectRoute;
        timeline.observe(route, route, None, true, start);
        assert!(timeline.needs_frames(start + Duration::from_secs(30)));

        let failed = ConnectionStage::Failed(ConnectionFailure::Network);
        timeline.observe(failed, route, None, true, start);
        assert!(timeline.needs_frames(start));
        assert!(!timeline.needs_frames(start + FAILURE_ENTRANCE));
        assert!(timeline.hover(Hover::Action, start + FAILURE_ENTRANCE));
        assert!(timeline.needs_frames(start + FAILURE_ENTRANCE));
        assert!(!timeline.needs_frames(start + FAILURE_ENTRANCE + motion::QUICK));

        assert!(timeline.observe(route, route, None, false, start));
        let still = timeline.scene(start).unwrap();
        assert!(!timeline.needs_frames(start));
        assert_eq!(still.comet, None);
        assert_eq!(still.since_stage, SETTLED);
        assert_eq!(still.progress, target_progress(route, route, 0.0));
    }

    #[test]
    fn a_host_name_known_at_first_paint_does_not_animate_in() {
        let start = Instant::now();
        let joining = ConnectionStage::JoiningRoom;
        let mut known = Timeline::new(start);
        known.observe(joining, joining, Some("Maya"), true, start);
        assert_eq!(known.scene(start).unwrap().since_host, SETTLED);

        let mut arriving = Timeline::new(start);
        arriving.observe(joining, joining, None, true, start);
        assert!(arriving.observe(joining, joining, Some(" Maya "), true, start));
        let scene = arriving.scene(start).unwrap();
        assert_eq!(scene.host.as_deref(), Some("Maya"));
        assert_eq!(scene.since_host, Duration::ZERO);
        assert!(!arriving.observe(joining, joining, Some("Maya"), true, start));
    }

    #[test]
    fn a_late_host_portrait_updates_the_scene_even_with_motion_disabled() {
        // There is no frame timer with reduced motion, so the portrait change
        // has to be observable independently of a stage or name change.
        let start = Instant::now();
        let stage = ConnectionStage::FindingDirectRoute;
        let mut timeline = Timeline::new(start);
        timeline.observe(stage, stage, Some("Maya"), false, start);
        let photo = Arc::new(tiny_skia::Pixmap::new(24, 24).unwrap());
        assert!(timeline.set_host_portrait(Some(photo.clone())));
        assert!(!timeline.set_host_portrait(Some(photo.clone())));
        assert!(Arc::ptr_eq(
            timeline
                .scene(start)
                .unwrap()
                .host_portrait
                .as_ref()
                .unwrap(),
            &photo
        ));
        assert!(!timeline.needs_frames(start));
        assert!(timeline.set_host_portrait(None));
        assert!(timeline.scene(start).unwrap().host_portrait.is_none());
    }
}
