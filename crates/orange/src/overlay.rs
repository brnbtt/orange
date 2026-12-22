//! Controls drawn onto the video.
//!
//! These are composited by `d3d11videosink` on the GPU via
//! `GstVideoOverlayComposition`, rather than being a second window floating
//! above the video. That matters: a separate window has to chase the video
//! window during moves and resizes, and always lags by a frame or two. A
//! composited overlay is part of the frame and cannot drift.
//!
//! Layout is a set of small clusters anchored to the corners of the picture,
//! not a bar. A live stream has no scrubber, so a full-width bar would be a
//! mostly-empty slab; and the corners are where a viewer already looks for
//! these things - status top-left, close top-right, audio bottom-left, view
//! controls bottom-right.
//!
//! Everything is authored in screen pixels and scaled to the sink's display
//! space at the last moment. D3D11 uses PAR-corrected dimensions for overlay
//! rectangles, then scales them to the window. Authoring in video pixels would
//! make the controls shrink on a 4K stream and swell on a 720p one.
//! `OverlayState::ui_scale` is the one place that size is decided, from the
//! display scaling and the visible picture's size only.
//!
//! Controls anchor to the visible picture, not the window. The sink only
//! composites overlay rectangles inside the picture's own viewport, so a
//! control anchored to a letterboxed window's edge would be cut off in the
//! black bars; anchored to the picture, every corner control is always drawn,
//! and it stays the same distance from the picture's edges for any stream.
//!
//! Each cluster is composited as its own rectangle. Nothing rasterises a
//! full-frame pixmap: soft corner shading uses separate fixed-size textures
//! that the sink stretches behind the controls.

use orange_signal::{
    decode_host_portrait, decode_watch_avatar, WatchRoster, HOST_PORTRAIT_SIDE, MAX_CO_VIEWERS,
    WATCH_AVATAR_SIDE,
};
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::connection::ConnectionStage;

mod gst;
mod notice;
mod raster;

pub(crate) use gst::{attach, is_local_redraw, watch_presents, OverlayRefresh};
#[cfg_attr(not(test), allow(unused_imports))]
pub(crate) use notice::{set_network_trouble, NetworkTrouble};
pub(crate) use raster::Vignette;

#[cfg(test)]
thread_local! {
    static LABEL_BUILDS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// How long the controls stay after the pointer stops. Long enough to read
/// them and reach for one without chasing a fade; the persistent status
/// cluster keeps the essentials on screen after they go.
const HIDE_AFTER: Duration = Duration::from_millis(3_500);
const ROSTER_HIDE_AFTER: Duration = Duration::from_secs(6);
const FADE_IN: Duration = crate::motion::ENTER;
const FADE_OUT: Duration = crate::motion::EXIT;
/// How long a hover-opened co-viewer list survives the pointer leaving it,
/// so crossing the gap from the chip into the list does not close it.
const ROSTER_GRACE: Duration = Duration::from_millis(350);
/// The persistent status cluster's opacity while the controls are hidden,
/// with the window focused and unfocused. Never zero: the stream being live
/// and who is watching are worth keeping on screen.
const STATUS_IDLE: f32 = 0.45;
const STATUS_IDLE_UNFOCUSED: f32 = 0.36;
/// One breath of the live dot.
const BREATH: Duration = crate::motion::BREATH;

/// The overlay's size relative to the client app's type scale. Viewers found
/// the 1:1 controls small on a picture they watch from further away.
pub(crate) const OVERLAY_SCALE: f32 = 1.22;
/// The logical room the full layout wants: two control rows, the status pill
/// beside the close button, and a usable volume slider. Smaller visible
/// pictures shrink the overlay toward it rather than crowding or clipping.
const ROOMY: (f32, f32) = (360.0, 200.0);
/// The furthest that shrinking goes; below this the layout drops pieces
/// (the co-viewer list, the slider) instead of becoming unreadable.
const MIN_SHRINK: f32 = 0.62;

/// Physical pixels per logical overlay unit for a visible picture of
/// `visible` physical pixels on a display at `dpi` scaling.
///
/// Shared by the overlay and the joining surface's window chrome, so the
/// close button sits in exactly the same place before and after video.
pub(crate) fn ui_scale_for(visible: (f32, f32), dpi: f32) -> f32 {
    let base = dpi.max(0.5) * OVERLAY_SCALE;
    let room = (visible.0 / base / ROOMY.0).min(visible.1 / base / ROOMY.1);
    base * room.clamp(MIN_SHRINK, 1.0)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Control {
    Mute,
    AudioGap,
    VolumeTrack,
    Pin,
    Fullscreen,
    Close,
    Stats,
    WatchRoster,
    ShareViewerProfile,
    /// The open co-viewer list itself: holds the hover open, does nothing
    /// when clicked.
    RosterList,
}

/// Number of `Control` variants, for per-control hover transitions.
const CONTROLS: usize = 10;

impl Control {
    fn is_roster(self) -> bool {
        matches!(
            self,
            Self::WatchRoster | Self::ShareViewerProfile | Self::RosterList
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Activation {
    Mute,
    StartVolumeDrag,
    Pin(bool),
    Fullscreen,
    Close,
    WatchRoster,
    ShareViewerProfile,
}

#[derive(Debug, Clone, Copy)]
struct Hit {
    control: Control,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
}

impl Hit {
    fn contains(&self, px: f32, py: f32) -> bool {
        px >= self.x && px <= self.x + self.w && py >= self.y && py <= self.y + self.h
    }
}

pub struct OverlayState {
    /// Encoded video frame size, retained for the receive-quality label.
    pub video: (u32, u32),
    /// D3D11's square-pixel display space. Non-square source pixels make this
    /// differ from `video`; both rectangles and pointer coordinates use it.
    display: Option<(u32, u32)>,
    /// Window client size, fed from the message loop. Together with `display`
    /// this gives the scale the sink will apply, which is what keeps the
    /// controls a constant size on screen.
    pub client: (u32, u32),
    /// The window's DPI over 96. Client sizes arrive in physical pixels, so
    /// without this the controls shrink as display scaling goes up - exactly
    /// backwards from what the setting is asking for.
    pub dpi: f32,
    pub volume: f64,
    pub muted: bool,
    volume_dragging: bool,
    pub fullscreen: bool,
    pub always_on_top: bool,
    pub viewers: Option<usize>,
    watch_roster: Option<WatchRoster>,
    watch_avatars: Vec<Option<tiny_skia::Pixmap>>,
    /// Opened by a click or the W key; stays until closed the same way.
    watch_roster_open: bool,
    /// Opened by hovering the chip; closes `ROSTER_GRACE` after the pointer
    /// leaves the chip and the list.
    roster_hover: bool,
    roster_left_at: Option<Instant>,
    share_viewer_profile_requested: Option<bool>,
    pub host: Option<String>,
    pub(crate) host_portrait: Option<Arc<tiny_skia::Pixmap>>,
    pub fps: Option<f64>,
    pub bitrate_kbps: Option<u32>,
    connection: Arc<crate::connection::ConnectionTracker>,
    profile: crate::window::PlaybackProfile,
    pub(crate) vignette: Vignette,
    scrims: raster::ScrimCache,
    shown_at: Instant,
    fade_in_at: Instant,
    fade_in_from: f32,
    pub(crate) animations_enabled: bool,
    pub(crate) language: crate::language::Language,
    /// Whether the viewer window is the active window.
    focused: bool,
    transitions: Transitions,
    notice: notice::Notice,
    /// Fixed for the life of the overlay, so the live dot's breath is
    /// continuous rather than restarting whenever the controls wake.
    born: Instant,
    hot: Option<Control>,
    hits: Vec<Hit>,
    /// Cached rasterisation, invalidated when anything visible changes.
    cache: Option<raster::CachedComposition>,
    /// Hold the controls open instead of hiding them. Only the design harness
    /// sets this; chasing a fading overlay with the mouse makes layout work
    /// impossible.
    pub pinned: bool,
    /// The joining ring's fill at the native surface's last paint, so the
    /// reveal over the first frames continues it instead of restarting.
    pub(crate) joining_progress: f32,
    /// The stage copy at that paint, which can trail the connection.
    pub(crate) joining_label: ConnectionStage,
    /// The portrait actually painted on the native surface before handoff.
    pub(crate) joining_portrait: Option<Arc<tiny_skia::Pixmap>>,
    /// Set by the sink's first present; see `watch_presents`.
    presented: Arc<std::sync::atomic::AtomicBool>,
    reveal: Reveal,
}

/// Eased values behind every overlay state change, so nothing on the
/// overlay snaps: hover backdrops, icon swaps, the slider, the co-viewer
/// list, the status cluster's expansion and its focus dimming.
struct Transitions {
    hover: [crate::motion::Tween; CONTROLS],
    roster: crate::motion::Tween,
    stats: crate::motion::Tween,
    audio: crate::motion::Tween,
    muted: crate::motion::Tween,
    pinned: crate::motion::Tween,
    fullscreen: crate::motion::Tween,
    focus: crate::motion::Tween,
    /// The viewer count that is leaving, the one arriving, and since when.
    viewers: (Option<usize>, Option<usize>, Instant),
}

impl Transitions {
    fn new() -> Self {
        use crate::motion::Tween;
        Self {
            hover: [Tween::new(0.0); CONTROLS],
            roster: Tween::new(0.0),
            stats: Tween::new(0.0),
            audio: Tween::new(0.0),
            muted: Tween::new(0.0),
            pinned: Tween::new(0.0),
            fullscreen: Tween::new(0.0),
            focus: Tween::new(1.0),
            viewers: (None, None, Instant::now() - crate::motion::ENTER),
        }
    }

    /// How far the viewer count has turned over to its new value.
    fn viewers_turn(&self, now: Instant) -> f32 {
        crate::motion::ease_out_quint(crate::motion::progress(
            now.saturating_duration_since(self.viewers.2),
            crate::motion::QUICK,
        ))
    }

    /// Every eased value, coarsely quantised, for the cache key: a frame is
    /// only re-rasterised when some transition moved a visible step.
    fn signature(&self, now: Instant, hasher: &mut impl Hasher) {
        let step = |value: f32| (value * 48.0).round() as u8;
        for tween in self.hover.iter().chain([
            &self.roster,
            &self.stats,
            &self.audio,
            &self.muted,
            &self.pinned,
            &self.fullscreen,
            &self.focus,
        ]) {
            step(tween.value(now)).hash(hasher);
        }
        self.viewers.0.hash(hasher);
        self.viewers.1.hash(hasher);
        step(self.viewers_turn(now)).hash(hasher);
    }
}

/// The dissolve from the joining surface into the first video frames.
#[derive(Default)]
struct Reveal {
    /// `0..=1` through `motion::REVEAL`.
    progress: f32,
    first_draw: Option<Instant>,
    last: Option<Instant>,
    finished: bool,
    /// The two compositions the dissolve fades between, painted once.
    art: Option<raster::RevealArt>,
}

/// The most one drawn frame may advance the dissolve. The first frames after
/// joining often arrive in a burst after a pause (preroll, the jitter
/// buffer); timed purely by the clock, the whole dissolve could elapse
/// between two frames and reach the screen as a cut.
const REVEAL_STEP: f32 = 1.0 / 12.0;
/// How long the dissolve holds for a sink that never reports a present.
const REVEAL_PRESENT_WAIT: Duration = Duration::from_secs(1);

impl OverlayState {
    #[cfg(test)]
    pub fn new(profile: crate::window::PlaybackProfile) -> Self {
        Self::with_connection(
            profile,
            Arc::new(crate::connection::ConnectionTracker::default()),
        )
    }

    pub(crate) fn with_connection(
        profile: crate::window::PlaybackProfile,
        connection: Arc<crate::connection::ConnectionTracker>,
    ) -> Self {
        Self {
            video: (0, 0),
            display: None,
            client: (0, 0),
            dpi: 1.0,
            volume: profile.initial_volume(),
            muted: profile.starts_muted(),
            volume_dragging: false,
            fullscreen: false,
            always_on_top: profile.always_on_top(),
            viewers: None,
            watch_roster: None,
            watch_avatars: Vec::new(),
            watch_roster_open: false,
            roster_hover: false,
            roster_left_at: None,
            share_viewer_profile_requested: None,
            host: None,
            host_portrait: None,
            fps: None,
            bitrate_kbps: None,
            connection,
            profile,
            vignette: Vignette::default(),
            scrims: raster::ScrimCache::default(),
            // Start hidden; pointer activity or the first known source size
            // briefly reveals the controls.
            shown_at: Instant::now() - HIDE_AFTER * 2,
            fade_in_at: Instant::now(),
            fade_in_from: 0.0,
            animations_enabled: true,
            language: crate::language::Language::default(),
            // The live monitor is shown without being activated, so no
            // message ever says it is not the active window.
            focused: profile != crate::window::PlaybackProfile::LiveMonitor,
            transitions: Transitions::new(),
            notice: notice::Notice::new(),
            born: Instant::now(),
            hot: None,
            hits: Vec::new(),
            cache: None,
            pinned: false,
            joining_progress: 0.0,
            joining_label: ConnectionStage::StartingMedia,
            joining_portrait: None,
            presented: Arc::default(),
            reveal: Reveal::default(),
        }
    }

    /// Progress through the reveal, or `None` when there is none to show.
    ///
    /// Clocked from the first frame drawn after the first decoded frame, not
    /// from the tracker's transition: the sink can hold that frame for its
    /// presentation time, and a dissolve timed from the event would be half
    /// over before anything was on screen. Video that never had a joining
    /// surface (the plain preview, the host's monitor) never starts one.
    fn reveal_phase(&mut self, now: Instant) -> Option<f32> {
        if self.reveal.finished || self.connection.snapshot() != Some(ConnectionStage::Connected) {
            return None;
        }
        if !self.animations_enabled {
            self.reveal.finished = true;
            return None;
        }
        let first_draw = *self.reveal.first_draw.get_or_insert(now);
        let on_screen = self.presented.load(std::sync::atomic::Ordering::Acquire)
            || now.saturating_duration_since(first_draw) >= REVEAL_PRESENT_WAIT;
        if !on_screen {
            // Hold the handed-over surface until the picture is visible.
            return Some(0.0);
        }
        if let Some(last) = self.reveal.last {
            let elapsed =
                crate::motion::progress(now.saturating_duration_since(last), crate::motion::REVEAL);
            self.reveal.progress += elapsed.min(REVEAL_STEP);
        }
        self.reveal.last = Some(now);
        if self.reveal.progress >= 1.0 {
            self.reveal.finished = true;
            self.reveal.art = None;
            // The controls woke when the source size arrived, underneath the
            // dissolve. Restart their idle clock so they stay a full beat
            // once the picture is actually visible.
            self.wake_at(now);
            return None;
        }
        Some(self.reveal.progress)
    }

    fn revealing(&self) -> bool {
        self.reveal.first_draw.is_some() && !self.reveal.finished
    }

    pub fn visible(&self) -> bool {
        self.pinned || self.volume_dragging || self.shown_at.elapsed() < self.hide_when_idle()
    }

    fn hide_after(&self) -> Duration {
        if self.roster_open() {
            ROSTER_HIDE_AFTER
        } else {
            HIDE_AFTER
        }
    }

    fn hide_when_idle(&self) -> Duration {
        self.hide_after()
            + if self.animations_enabled {
                FADE_OUT
            } else {
                Duration::ZERO
            }
    }

    /// Fade factor, so the controls dissolve rather than vanishing.
    fn opacity(&self) -> f32 {
        self.opacity_at(Instant::now())
    }

    fn opacity_at(&self, now: Instant) -> f32 {
        if self.pinned || self.volume_dragging {
            return 1.0;
        }
        if !self.animations_enabled {
            return f32::from(now.saturating_duration_since(self.shown_at) < self.hide_after());
        }
        let enter =
            crate::motion::progress(now.saturating_duration_since(self.fade_in_at), FADE_IN);
        let opacity =
            self.fade_in_from + (1.0 - self.fade_in_from) * crate::motion::ease_out_quint(enter);
        let idle = now.saturating_duration_since(self.shown_at);
        let leave = crate::motion::progress(idle.saturating_sub(self.hide_after()), FADE_OUT);
        // Leaving eases out like everything else: most of the fade happens
        // early, then the last traces trail away over the longer exit.
        opacity * (1.0 - leave).powi(3)
    }

    /// The persistent status cluster's opacity: dim while the controls are
    /// hidden (dimmer still in an inactive window), full while they show.
    fn status_alpha(&self, controls: f32, now: Instant) -> f32 {
        let focus = self.transitions.focus.value(now);
        let idle = STATUS_IDLE_UNFOCUSED + (STATUS_IDLE - STATUS_IDLE_UNFOCUSED) * focus;
        idle + (1.0 - idle) * controls
    }

    /// The window gained or lost activation.
    pub(crate) fn set_focused(&mut self, focused: bool) {
        self.focused = focused;
    }

    /// The pointer left the window entirely: nothing is hovered any more.
    pub(crate) fn on_mouse_leave(&mut self) {
        self.hot = None;
    }

    /// As if the pointer rested on a control, without rendering a layout.
    #[cfg(test)]
    pub(crate) fn hover_for_tests(&mut self) {
        self.hot = Some(Control::Mute);
    }

    /// As if nothing had happened for long enough to hide the controls.
    #[cfg(test)]
    pub(crate) fn idle_for_tests(&mut self) {
        self.shown_at = Instant::now() - HIDE_AFTER * 2;
    }

    /// Whether the co-viewer list is open, by click, key or hover.
    fn roster_open(&self) -> bool {
        self.displayed_watch_roster().is_some() && (self.watch_roster_open || self.roster_hover)
    }

    /// Point every transition at the state it should show now.
    ///
    /// Declarative on purpose: input handlers only change logical state, and
    /// whatever the next frame finds is eased toward. A retarget mid-flight
    /// starts from where the value is, so quick pointer passes never jump.
    fn sync_transitions(&mut self, now: Instant) {
        // Hover opens the co-viewer list; leaving it starts a short grace
        // period, so the pointer can cross from the chip into the list.
        let on_roster = self.hot.is_some_and(Control::is_roster);
        if on_roster && self.displayed_watch_roster().is_some() {
            self.roster_hover = true;
            self.roster_left_at = None;
        } else if self.roster_hover {
            let left = *self.roster_left_at.get_or_insert(now);
            if now.saturating_duration_since(left) >= ROSTER_GRACE {
                self.roster_hover = false;
                self.roster_left_at = None;
                // Closing brings back the shorter idle time, which may already
                // have passed. Fade from here rather than from back then.
                if let Some(earliest) = now.checked_sub(self.hide_after()) {
                    self.shown_at = self.shown_at.max(earliest);
                }
            }
        }
        let open = self.roster_open();
        let audio = self.audio_open();
        let hot = self.hot;
        let (muted, pinned, fullscreen, focused) = (
            self.muted,
            self.always_on_top,
            self.fullscreen,
            self.focused,
        );
        let viewers = self.viewers;
        let animate = self.animations_enabled;
        self.notice.sync(now, animate);
        let t = &mut self.transitions;
        let ease = |tween: &mut crate::motion::Tween, on: bool, enter, exit| {
            let target = f32::from(u8::from(on));
            if animate {
                tween.set(target, now, if on { enter } else { exit });
            } else {
                tween.snap(target);
            }
        };
        use crate::motion::{ENTER, EXIT, QUICK};
        ease(&mut t.roster, open, ENTER, ENTER);
        ease(&mut t.stats, hot == Some(Control::Stats), QUICK, ENTER);
        ease(&mut t.audio, audio, QUICK, ENTER);
        ease(&mut t.muted, muted, QUICK, QUICK);
        ease(&mut t.pinned, pinned, QUICK, QUICK);
        ease(&mut t.fullscreen, fullscreen, QUICK, QUICK);
        ease(&mut t.focus, focused, ENTER, EXIT);
        for (index, tween) in t.hover.iter_mut().enumerate() {
            ease(
                tween,
                hot.is_some_and(|c| c as usize == index),
                QUICK,
                QUICK,
            );
        }
        if viewers != t.viewers.1 {
            // A count appearing for the first time simply shows; only a
            // change from one number to another turns over.
            let at = if animate && t.viewers.1.is_some() {
                now
            } else {
                now - QUICK
            };
            t.viewers = (t.viewers.1, viewers, at);
        }
    }

    /// A pending hover close is due, which needs a frame even with the
    /// pointer and the video both still.
    fn roster_close_due(&self, now: Instant) -> bool {
        self.roster_hover
            && !self.hot.is_some_and(Control::is_roster)
            && self
                .roster_left_at
                .is_none_or(|left| now.saturating_duration_since(left) >= ROSTER_GRACE)
    }

    fn hover(&self, control: Control, now: Instant) -> f32 {
        self.transitions.hover[control as usize].value(now)
    }

    /// Where the live mark is in its beat, `0..1` over one breath; `None`
    /// with animation effects off, when the mark holds still and lit.
    ///
    /// Driven from a fixed birth instant rather than `shown_at`, which resets
    /// on every mouse move and would restart the beat mid-swell.
    pub(super) fn live_phase(&self) -> Option<f32> {
        self.animations_enabled
            .then(|| (self.born.elapsed().as_secs_f32() / BREATH.as_secs_f32()).fract())
    }

    /// The shared coordinate space for the sink's rectangles and native input.
    pub fn display_size(&self) -> (u32, u32) {
        self.display.unwrap_or(self.video)
    }

    /// Physical pixels per logical overlay unit.
    ///
    /// The one place the overlay's size is decided: display scaling times the
    /// overlay's own size, eased down only when the visible picture is too
    /// small to hold the layout. It depends on the window and the monitor,
    /// never on the stream's resolution; the stream only decides how big the
    /// visible picture is inside the window.
    pub(crate) fn ui_scale(&self) -> f32 {
        let dpi = if self.dpi > 0.0 { self.dpi } else { 1.0 };
        match self.fit() {
            Some(fit) => {
                let (vw, vh) = self.display_size();
                ui_scale_for((vw as f32 * fit, vh as f32 * fit), dpi)
            }
            None => dpi * OVERLAY_SCALE,
        }
    }

    /// How the sink scales the picture into the window: `min(cw/vw, ch/vh)`.
    fn fit(&self) -> Option<f32> {
        let (vw, vh) = self.display_size();
        let (cw, ch) = self.client;
        if vw == 0 || vh == 0 || cw == 0 || ch == 0 {
            return None;
        }
        Some((cw as f32 / vw as f32).min(ch as f32 / vh as f32)).filter(|fit| *fit > 0.0)
    }

    /// Display-space pixels per logical overlay unit.
    ///
    /// The sink letterboxes to preserve aspect, so the picture is scaled by
    /// `fit` on its way to the window; dividing by it cancels that out, so a
    /// control is the same number of screen pixels whatever the stream's
    /// resolution or pixel aspect.
    fn scale(&self) -> f32 {
        let (vw, vh) = self.display_size();
        if vw == 0 || vh == 0 {
            return self.ui_scale();
        }
        match self.fit() {
            Some(fit) => self.ui_scale() / fit,
            // The window has not reported a size yet. Assume a roughly 1080p
            // display rather than 1:1, which would make 4K controls unusably
            // small for the frame or two before WM_SIZE arrives.
            None => self.ui_scale() * (vh as f32 / 1080.0).max(1.0),
        }
    }

    pub fn wake(&mut self) {
        self.wake_at(Instant::now());
    }

    fn wake_at(&mut self, now: Instant) {
        let idle = now.saturating_duration_since(self.shown_at);
        if idle >= self.hide_after() {
            let opacity = self.opacity_at(now);
            if idle >= self.hide_when_idle() {
                self.watch_roster_open = false;
                self.roster_hover = false;
            }
            self.fade_in_at = now;
            // A small first step makes the affordance respond on the first frame.
            self.fade_in_from = if opacity == 0.0 { 0.12 } else { opacity };
        }
        self.shown_at = now;
    }

    /// Returns whether the host portrait changed and the joining window needs paint.
    pub(crate) fn set_watch_roster(&mut self, mut roster: Option<WatchRoster>) -> bool {
        if let Some(roster) = &mut roster {
            roster.others.truncate(MAX_CO_VIEWERS);
        }
        if self.watch_roster == roster {
            return false;
        }
        let portrait = |roster: &Option<WatchRoster>| {
            roster.as_ref().map(|roster| {
                (
                    roster.host_portrait_large.clone(),
                    roster.host_portrait.clone(),
                )
            })
        };
        let portrait_changed = portrait(&roster) != portrait(&self.watch_roster);
        if portrait_changed {
            self.host_portrait = roster.as_ref().and_then(host_portrait).map(Arc::new);
        }
        self.watch_avatars = roster.as_ref().map_or_else(Vec::new, |roster| {
            roster
                .others
                .iter()
                .map(|viewer| circular_avatar(viewer.as_ref()?.avatar.as_deref()?))
                .collect()
        });
        self.watch_roster = roster;
        if self.displayed_watch_roster().is_none() {
            self.watch_roster_open = false;
            self.roster_hover = false;
            self.share_viewer_profile_requested = None;
            self.hits.retain(|hit| !hit.control.is_roster());
            if self.hot.is_some_and(Control::is_roster) {
                self.hot = None;
            }
        }
        self.cache = None;
        portrait_changed
    }

    fn displayed_watch_roster(&self) -> Option<&WatchRoster> {
        self.watch_roster
            .as_ref()
            .filter(|roster| !roster.others.is_empty() || roster.can_share_profile)
    }

    /// Open or close the co-viewer list from a click or the W key. False when
    /// there is no list to show.
    ///
    /// A list that hover already opened is kept open rather than closed: the
    /// pointer has to hover the chip to click it, so closing there would make
    /// every click look like it did nothing. Clicking a kept list closes it.
    pub(crate) fn toggle_watch_roster(&mut self) -> bool {
        if self.displayed_watch_roster().is_none() || self.connection_stage().is_some() {
            return false;
        }
        self.wake();
        if self.watch_roster_open {
            self.watch_roster_open = false;
            self.roster_hover = false;
            self.roster_left_at = None;
        } else {
            self.watch_roster_open = true;
        }
        self.cache = None;
        true
    }

    pub(crate) fn take_share_viewer_profile_request(&mut self) -> Option<bool> {
        self.share_viewer_profile_requested.take()
    }

    /// Whether the cursor is over something clickable, which decides if a
    /// click should press it or drag the window.
    ///
    /// The status chip is excluded: it reacts to hover but does nothing when
    /// clicked, and it sits in the top-left corner where people naturally
    /// grab a borderless window to move it.
    pub fn hovered(&self) -> bool {
        !matches!(self.hot, None | Some(Control::Stats))
    }

    fn hit_at(&self, x: f32, y: f32, visible: bool) -> Option<Hit> {
        let (width, height) = self.display_size();
        if x < 0.0 || x >= width as f32 || y < 0.0 || y >= height as f32 {
            return None;
        }
        self.hits
            .iter()
            .find(|h| h.contains(x, y) && (visible || !h.control.is_roster()))
            .copied()
    }

    fn shareable_watch_roster(&self) -> Option<&WatchRoster> {
        self.displayed_watch_roster()
            .filter(|roster| self.roster_open() && roster.can_share_profile)
    }

    /// Feed a mouse position in display coordinates. Returns true if a redraw is
    /// warranted.
    pub fn on_mouse_move(&mut self, x: f32, y: f32) -> bool {
        let visible = self.visible();
        self.wake();
        self.point_at(x, y, visible)
    }

    /// Find what is under a pointer that has not moved, without waking the
    /// controls for it.
    pub(crate) fn retarget(&mut self, x: f32, y: f32) {
        self.point_at(x, y, self.visible());
    }

    fn point_at(&mut self, x: f32, y: f32, visible: bool) -> bool {
        let previous = self.hot;
        let next = self.hit_at(x, y, visible).map(|h| h.control);
        // The closed audio control carries a latent corridor where its slider
        // will appear. It only activates while leaving an audio control, so
        // moving through quickly is safe without an invisible hover target
        // opening the slider from elsewhere in the window.
        self.hot = match (previous, next) {
            (
                Some(Control::Mute | Control::AudioGap | Control::VolumeTrack),
                Some(Control::AudioGap),
            ) => Some(Control::AudioGap),
            (_, Some(Control::AudioGap)) => None,
            (_, next) => next,
        };
        previous != self.hot
    }

    /// Return the control that accepted a click in display coordinates.
    pub(crate) fn on_click(&mut self, x: f32, y: f32) -> Option<Activation> {
        if self.volume_dragging || self.connection_stage().is_some() {
            return None;
        }
        let visible = self.visible();
        self.wake();
        let hit = self.hit_at(x, y, visible)?;
        let activation = match hit.control {
            Control::Mute => {
                self.muted = !self.muted;
                Activation::Mute
            }
            Control::Close => Activation::Close,
            Control::Pin => Activation::Pin(!self.always_on_top),
            Control::Fullscreen => Activation::Fullscreen,
            Control::Stats | Control::AudioGap | Control::RosterList => return None,
            Control::WatchRoster if self.toggle_watch_roster() => Activation::WatchRoster,
            Control::WatchRoster => return None,
            Control::ShareViewerProfile => {
                if self.share_viewer_profile_requested.is_some() {
                    return None;
                }
                let enabled = !self.shareable_watch_roster()?.sharing_profile;
                self.share_viewer_profile_requested = Some(enabled);
                Activation::ShareViewerProfile
            }
            Control::VolumeTrack => {
                let t = ((x - hit.x) / hit.w).clamp(0.0, 1.0);
                self.volume = t as f64;
                self.muted = false;
                self.volume_dragging = true;
                Activation::StartVolumeDrag
            }
        };
        self.cache = None;
        Some(activation)
    }

    /// Whether the audio cluster should show its slider. Hovering either the
    /// speaker or the slider keeps it open, so the cursor can travel between
    /// them without it collapsing underfoot.
    fn audio_open(&self) -> bool {
        self.volume_dragging
            || matches!(
                self.hot,
                Some(Control::Mute | Control::AudioGap | Control::VolumeTrack)
            )
    }

    pub fn volume_dragging(&self) -> bool {
        self.volume_dragging
    }

    /// Continue a slider drag even after the pointer leaves its visual bounds.
    pub fn drag_volume(&mut self, x: f32) -> bool {
        if !self.volume_dragging {
            return false;
        }
        let Some(track) = self
            .hits
            .iter()
            .find(|hit| hit.control == Control::VolumeTrack)
            .copied()
        else {
            return false;
        };
        let next = ((x - track.x) / track.w).clamp(0.0, 1.0) as f64;
        let changed = (next - self.volume).abs() > f64::EPSILON || self.muted;
        self.volume = next;
        self.muted = false;
        self.wake();
        if changed {
            self.cache = None;
        }
        changed
    }

    pub fn end_volume_drag(&mut self) -> bool {
        let dragging = std::mem::take(&mut self.volume_dragging);
        if dragging {
            // Holding the knob still keeps the controls up however long it
            // lasts. Start their idle clock at the release, or a long hold
            // has already spent it and they vanish instead of fading.
            self.shown_at = Instant::now();
        }
        dragging
    }

    fn connection_stage(&self) -> Option<ConnectionStage> {
        self.connection
            .snapshot()
            .filter(|stage| !stage.is_connected())
    }

    /// A short description of what is being received: the product's whole
    /// claim, and until now invisible to the person watching.
    fn quality_label(&self, connection: Option<ConnectionStage>) -> String {
        #[cfg(test)]
        LABEL_BUILDS.set(LABEL_BUILDS.get() + 1);
        if let Some(stage) = connection {
            return stage.copy().title.to_string();
        }
        let (w, h) = self.video;
        if w == 0 || h == 0 {
            return String::from("connecting");
        }
        let fps = self
            .fps
            .filter(|fps| *fps > 0.0)
            .map(|fps| fps.round() as u32);
        let name = match h {
            2160 => "4K",
            1440 => "1440p",
            1080 => "1080p",
            720 => "720p",
            // A shared window can be any size, and "1406x90060" is not one.
            _ => {
                let size = format!("{w}x{h}");
                return match fps {
                    Some(fps) => format!("{size}  \u{00b7}  {fps} fps"),
                    None => size,
                };
            }
        };
        match fps {
            Some(fps) => format!("{name}{fps}"),
            None => name.to_owned(),
        }
    }

    fn detail_label(&self, connection: Option<ConnectionStage>) -> Option<String> {
        #[cfg(test)]
        LABEL_BUILDS.set(LABEL_BUILDS.get() + 1);
        if let Some(stage) = connection {
            return Some(stage.copy().detail.to_string());
        }
        let mut parts = Vec::new();
        if let Some(kbps) = self.bitrate_kbps {
            // A still desktop needs very little; "0 Mbps" reads as a fault.
            parts.push(match (kbps as f32 / 1000.0).round_ties_even() as u32 {
                0 => String::from("<1 Mbps"),
                mbps => format!("{mbps} Mbps"),
            });
        }
        if let Some(host) = &self.host {
            parts.push(host.clone());
        }
        // The viewer count has its own place in the status cluster, beside
        // the eye; repeating it here only made the expanded line longer.
        if parts.is_empty() {
            None
        } else {
            Some(parts.join("  \u{00b7}  "))
        }
    }

    /// Identifies a cache entry. Any change here forces a redraw.
    #[cfg(test)]
    fn signature(&self, connection: Option<ConnectionStage>) -> u64 {
        self.render_key(connection, self.opacity())
    }

    fn render_key(&self, connection: Option<ConnectionStage>, alpha: f32) -> u64 {
        let mut hasher = DefaultHasher::new();
        self.video.hash(&mut hasher);
        self.display_size().hash(&mut hasher);
        self.client.hash(&mut hasher);
        self.dpi.to_bits().hash(&mut hasher);
        self.animations_enabled.hash(&mut hasher);
        (alpha > 0.0).hash(&mut hasher);
        ((alpha * 64.0) as u32).hash(&mut hasher);
        ((self.volume * 100.0) as u32).hash(&mut hasher);
        self.muted.hash(&mut hasher);
        self.volume_dragging.hash(&mut hasher);
        self.fullscreen.hash(&mut hasher);
        self.always_on_top.hash(&mut hasher);
        self.profile.hash(&mut hasher);
        self.vignette.hash(&mut hasher);
        self.hot.map(|c| c as u8).hash(&mut hasher);
        self.roster_open().hash(&mut hasher);
        self.focused.hash(&mut hasher);
        self.viewers.hash(&mut hasher);
        let now = Instant::now();
        ((self.status_alpha(alpha, now) * 64.0) as u32).hash(&mut hasher);
        self.transitions.signature(now, &mut hasher);
        self.notice.signature(now, &mut hasher);
        self.language.hash(&mut hasher);
        // Cache hits run on every video frame, including hidden controls.
        // Hash borrowed metadata and the displayed numeric buckets rather
        // than allocating the labels just to discover they did not change.
        connection.map(|stage| stage.copy().title).hash(&mut hasher);
        if let Some(stage) = connection {
            stage.copy().detail.hash(&mut hasher);
        } else {
            self.fps
                .filter(|fps| *fps > 0.0)
                .map(|fps| fps.round() as u32)
                .hash(&mut hasher);
            // Rounded exactly as the label rounds it, so the two agree on
            // half-Mbps boundaries.
            self.bitrate_kbps
                .map(|kbps| (kbps as f32 / 1000.0).round_ties_even() as u32)
                .hash(&mut hasher);
            self.host.as_deref().hash(&mut hasher);
        }
        hasher.finish()
    }

    fn needs_idle_redraw(&self) -> bool {
        // A minimised window has no client area to show the beat in.
        if self.client.0 == 0 || self.client.1 == 0 {
            return false;
        }
        let live_beat = raster::live_beat_step(self.live_phase());
        self.revealing()
            || self.roster_close_due(Instant::now())
            || self.cache.as_ref().is_none_or(|cached| {
                cached.key != self.render_key(self.connection_stage(), self.opacity())
                    || cached.pulse != live_beat
            })
    }
}

pub type SharedOverlay = Arc<Mutex<OverlayState>>;

/// Premultiply straight RGBA into a square pixmap.
fn square_pixmap(mut pixels: Vec<u8>, side: usize) -> Option<tiny_skia::Pixmap> {
    for rgba in pixels.as_chunks_mut::<4>().0 {
        let alpha = u16::from(rgba[3]);
        for color in &mut rgba[..3] {
            *color = ((u16::from(*color) * alpha + 127) / 255) as u8;
        }
    }
    let side = side as u32;
    tiny_skia::Pixmap::from_vec(pixels, tiny_skia::IntSize::from_wh(side, side)?)
}

/// The host's portrait for the joining screen, square: the surface cuts the
/// circle where it draws, at the size it draws. The larger copy wins when the
/// relay sent one. Fully transparent pixels leave the initial in place.
fn host_portrait(roster: &WatchRoster) -> Option<tiny_skia::Pixmap> {
    let large = roster
        .host_portrait_large
        .as_deref()
        .and_then(decode_host_portrait)
        .and_then(|pixels| square_pixmap(pixels, HOST_PORTRAIT_SIDE));
    large
        .or_else(|| {
            let pixels = decode_watch_avatar(roster.host_portrait.as_deref()?)?;
            square_pixmap(pixels.to_vec(), WATCH_AVATAR_SIDE)
        })
        .filter(|photo| photo.pixels().iter().any(|pixel| pixel.alpha() != 0))
}

fn circular_avatar(encoded: &str) -> Option<tiny_skia::Pixmap> {
    let mut pixels = decode_watch_avatar(encoded)?.to_vec();
    let radius = WATCH_AVATAR_SIDE as f32 / 2.0;
    for (index, rgba) in pixels.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        let x = (index % WATCH_AVATAR_SIDE) as f32 + 0.5 - radius;
        let y = (index / WATCH_AVATAR_SIDE) as f32 + 0.5 - radius;
        let coverage = (radius + 0.5 - x.hypot(y)).clamp(0.0, 1.0);
        rgba[3] = (f32::from(rgba[3]) * coverage).round() as u8;
    }
    square_pixmap(pixels, WATCH_AVATAR_SIDE)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::connection::ConnectionEvent;

    #[test]
    fn host_portrait_accepts_only_visible_bounded_rgba_and_reuses_it_across_roster_changes() {
        // The relay sends sanitized pixels, not an image URL. A malformed,
        // truncated or fully transparent payload must leave the initial visible.
        let mut state = state();
        let mut roster = WatchRoster {
            others: vec![],
            can_share_profile: false,
            sharing_profile: false,
            host_portrait: Some("/".repeat(3072).into()),
            host_portrait_large: None,
        };
        assert!(state.set_watch_roster(Some(roster.clone())));
        let portrait = state.host_portrait.as_ref().unwrap().clone();
        // Square: the joining surface cuts the circle at the size it draws.
        assert_eq!(portrait.width(), 24);
        assert_eq!(portrait.pixel(0, 0).unwrap().alpha(), 255);
        roster.others.push(None);
        assert!(!state.set_watch_roster(Some(roster.clone())));
        assert!(Arc::ptr_eq(
            &portrait,
            state.host_portrait.as_ref().unwrap()
        ));
        // The large copy wins when the relay sends one; a malformed one falls
        // back to the small copy rather than to the initial.
        roster.host_portrait_large = Some("/".repeat(49_152).into());
        assert!(state.set_watch_roster(Some(roster.clone())));
        assert_eq!(state.host_portrait.as_ref().unwrap().width(), 96);
        roster.host_portrait_large = Some("/".repeat(3072).into());
        assert!(state.set_watch_roster(Some(roster.clone())));
        assert_eq!(state.host_portrait.as_ref().unwrap().width(), 24);
        roster.host_portrait_large = None;
        for invalid in ["%".repeat(3072), "/".repeat(3071), "A".repeat(3072)] {
            roster.host_portrait = Some(invalid.into());
            assert!(state.set_watch_roster(Some(roster.clone())));
            assert!(state.host_portrait.is_none());
        }
        roster.host_portrait = None;
        assert!(state.set_watch_roster(Some(roster)));
        assert!(state.host_portrait.is_none());
    }

    fn state() -> OverlayState {
        let mut state =
            OverlayState::new(crate::window::PlaybackProfile::FriendViewer { cascade: 0 });
        state.video = (1920, 1080);
        state.client = (1280, 720);
        state
    }

    #[test]
    fn a_live_status_beat_requests_an_idle_redraw_without_invalidating_the_layout() {
        // A static desktop supplies no new buffers to animate the live mark;
        // compare its small cached beat separately from the full layout key.
        gstreamer::init().unwrap();
        let mut state = state();
        state.pinned = true;
        state.born = Instant::now() - Duration::from_millis(210);
        raster::render(&mut state).expect("the status cluster should render");
        let cached = state
            .cache
            .as_ref()
            .expect("render should cache the composition");
        let key = cached.key;
        let beat = cached.pulse;

        assert!(!state.needs_idle_redraw());

        state.born = Instant::now() - Duration::from_millis(250);
        assert_eq!(state.render_key(None, state.opacity()), key);
        assert_ne!(raster::live_beat_step(state.live_phase()), beat);
        assert!(state.needs_idle_redraw());

        // Reduced-motion users keep the same still mark without scheduling a
        // periodic presentation redraw.
        state.animations_enabled = false;
        raster::render(&mut state).expect("the still status cluster should render");
        assert!(!state.needs_idle_redraw());
    }

    #[test]
    fn pin_control_requests_the_opposite_window_level() {
        // Viewers need to opt into staying above a fullscreen application and
        // be able to return the player to ordinary window ordering.
        let mut state = state();
        state.hits.push(Hit {
            control: Control::Pin,
            x: 10.0,
            y: 20.0,
            w: 40.0,
            h: 40.0,
        });

        assert_eq!(state.on_click(30.0, 40.0), Some(Activation::Pin(true)));

        state.always_on_top = true;
        assert_eq!(state.on_click(30.0, 40.0), Some(Activation::Pin(false)));
    }

    #[test]
    fn clipped_and_decorative_hits_cannot_activate_a_control() {
        // A hit rectangle can overlap the letterbox after a size change. The
        // status chip and the mute-to-slider corridor also have hit geometry.
        let mut state = state();
        for control in [Control::Mute, Control::Stats, Control::AudioGap] {
            state.hits = vec![Hit {
                control,
                x: -10.0,
                y: 0.0,
                w: 40.0,
                h: 40.0,
            }];
            assert_eq!(state.on_click(-5.0, 10.0), None);
            let expected = (control == Control::Mute).then_some(Activation::Mute);
            assert_eq!(state.on_click(5.0, 10.0), expected);
        }
    }

    #[test]
    fn raw_signature_preserves_displayed_fps_rounding() {
        // Raw float bits would turn invisible telemetry changes into redraws.
        let mut state = state();
        for (first, second, same) in [
            (Some(59.6), Some(60.4), true),
            (Some(60.4), Some(60.5), false),
            (None, Some(0.0), true),
            (None, Some(-1.0), true),
            (None, Some(f64::NAN), true),
            (None, Some(0.1), false),
            (Some(f64::INFINITY), Some(f64::MAX), true),
        ] {
            state.fps = first;
            let signature = state.signature(None);
            let label = state.quality_label(None);
            state.fps = second;
            assert_eq!(signature == state.signature(None), same);
            assert_eq!(label == state.quality_label(None), same);
        }
    }

    #[test]
    fn raw_signature_preserves_half_mbps_ties_to_even() {
        // The label uses {:.0}, not round(): 2.5 Mbps displays as 2 Mbps.
        let mut state = state();
        for (first, second, same) in [
            (Some(2499), Some(2500), true),
            (Some(2500), Some(2501), false),
            (Some(3499), Some(3500), false),
            (Some(3500), Some(3501), true),
            (Some(17_501), Some(18_499), true),
            (Some(u32::MAX - 1), Some(u32::MAX), true),
            (None, Some(0), false),
        ] {
            state.bitrate_kbps = first;
            let signature = state.signature(None);
            let label = state.detail_label(None);
            state.bitrate_kbps = second;
            assert_eq!(signature == state.signature(None), same);
            assert_eq!(label == state.detail_label(None), same);
        }
    }

    #[test]
    fn metadata_and_control_changes_still_invalidate_the_signature() {
        // Removing formatted labels must not remove any actual input to the
        // picture, its physical-DPI raster or its interactive hit geometry.
        let changes: &[fn(&mut OverlayState)] = &[
            |s| s.video = (2560, 1440),
            |s| s.display = Some((2560, 1080)),
            |s| s.client = (1920, 1080),
            |s| s.dpi = 1.5,
            |s| s.volume = 0.8,
            |s| s.muted = true,
            |s| s.volume_dragging = true,
            |s| s.fullscreen = true,
            |s| s.always_on_top = true,
            |s| s.hot = Some(Control::Stats),
            |s| s.host = Some("A friend".into()),
            |s| s.viewers = Some(2),
            |s| s.pinned = true,
            |s| s.profile = crate::window::PlaybackProfile::LiveMonitor,
        ];
        for change in changes {
            let mut state = state();
            let before = state.signature(None);
            change(&mut state);
            assert_ne!(before, state.signature(None));
        }
    }

    #[test]
    fn one_connection_stage_drives_both_labels_and_the_signature() {
        // Progress can advance between the cache lookup and rasterization;
        // all three must use the stage captured by that render attempt.
        let mut state = state();
        state.connection.begin();
        state.connection.advance(ConnectionEvent::IceChecking);
        let stage = state.connection_stage();
        let signature = state.signature(stage);
        state.connection.advance(ConnectionEvent::FirstVideoFrame);
        state.host = Some("Not yet displayed".into());
        state.fps = Some(60.0);
        state.bitrate_kbps = Some(18_000);
        assert_eq!(state.signature(stage), signature);
        assert_eq!(state.quality_label(stage), "Finding a direct route");
        assert_eq!(
            state.detail_label(stage).as_deref(),
            Some("ICE is checking available network paths")
        );
        assert_ne!(state.signature(state.connection_stage()), signature);
        assert_eq!(state.quality_label(state.connection_stage()), "1080p60");
    }

    fn with_co_viewer(state: &mut OverlayState) {
        state.set_watch_roster(Some(WatchRoster {
            others: vec![Some(orange_signal::WatchProfile {
                name: "Ana".into(),
                avatar: None,
            })],
            can_share_profile: false,
            sharing_profile: false,
            host_portrait: None,
            host_portrait_large: None,
        }));
    }

    #[test]
    fn hovering_the_co_viewer_chip_opens_the_list_and_leaving_closes_it_after_a_grace() {
        // Viewers had to click to see who else was watching. Hover opens the
        // list; a short grace lets the pointer cross the gap into it.
        let mut state = state();
        with_co_viewer(&mut state);
        let start = Instant::now();
        state.hot = Some(Control::WatchRoster);
        state.sync_transitions(start);
        assert!(state.roster_open());

        // Crossing the gap between the chip and the list.
        state.hot = None;
        state.sync_transitions(start + ROSTER_GRACE / 2);
        assert!(state.roster_open());
        state.hot = Some(Control::RosterList);
        state.sync_transitions(start + ROSTER_GRACE);
        assert!(state.roster_open());

        // Leaving for good closes it once the grace runs out, and the idle
        // redraw knows a frame is due even if nothing else moves.
        state.hot = None;
        let left = start + ROSTER_GRACE * 2;
        state.sync_transitions(left);
        assert!(state.roster_open());
        assert!(!state.roster_close_due(left + ROSTER_GRACE / 2));
        assert!(state.roster_close_due(left + ROSTER_GRACE));
        state.sync_transitions(left + ROSTER_GRACE);
        assert!(!state.roster_open());
        assert!(!state.roster_close_due(left + ROSTER_GRACE * 2));
    }

    #[test]
    fn a_click_keeps_a_hovered_list_and_a_second_click_or_w_closes_it() {
        // The pointer has to hover the chip to click it, so a click that
        // closed the hover-opened list would look like it did nothing.
        let mut state = state();
        with_co_viewer(&mut state);
        let start = Instant::now();
        state.hot = Some(Control::WatchRoster);
        state.sync_transitions(start);
        assert!(state.toggle_watch_roster());
        state.hot = None;
        state.sync_transitions(start + ROSTER_GRACE * 4);
        assert!(
            state.roster_open(),
            "a clicked list survives the pointer leaving"
        );
        assert!(state.toggle_watch_roster());
        assert!(!state.roster_open());
        // W opens it without any hover at all.
        assert!(state.toggle_watch_roster());
        assert!(state.roster_open());
    }

    #[test]
    fn every_state_change_eases_and_settles_unless_motion_is_off() {
        // Hover highlights, icon swaps and the slider used to snap. They now
        // ease toward the state each frame finds, and stop when they arrive.
        let mut state = state();
        let start = Instant::now();
        state.hot = Some(Control::Mute);
        state.muted = true;
        state.sync_transitions(start);
        let mid = start + crate::motion::QUICK / 3;
        for value in [
            state.hover(Control::Mute, mid),
            state.transitions.muted.value(mid),
            state.transitions.audio.value(mid),
        ] {
            assert!(value > 0.0 && value < 1.0, "{value}");
        }
        let settled = start + crate::motion::ENTER;
        assert_eq!(state.hover(Control::Mute, settled), 1.0);
        let mut first = DefaultHasher::new();
        state.transitions.signature(settled, &mut first);
        let mut later = DefaultHasher::new();
        state
            .transitions
            .signature(settled + crate::motion::EXIT, &mut later);
        assert_eq!(
            first.finish(),
            later.finish(),
            "settled transitions keep the key"
        );

        state.animations_enabled = false;
        state.hot = None;
        state.sync_transitions(settled);
        assert_eq!(state.hover(Control::Mute, settled), 0.0);
    }

    #[test]
    fn releasing_a_long_held_slider_fades_the_controls_instead_of_cutting_them() {
        // Holding the knob still outlasts the idle time without hiding
        // anything, so the release used to find the fade already over.
        let mut state = state();
        state.volume_dragging = true;
        state.fade_in_at = Instant::now() - FADE_IN;
        state.shown_at = Instant::now() - HIDE_AFTER * 3;
        assert_eq!(state.opacity(), 1.0);
        assert!(state.end_volume_drag());
        assert!(state.opacity() > 0.99, "{}", state.opacity());
        assert!(state.visible());
        // Losing the capture without a drag is not activity.
        state.shown_at = Instant::now() - HIDE_AFTER * 3;
        assert!(!state.end_volume_drag());
        assert!(!state.visible());
    }

    #[test]
    fn closing_a_hovered_list_fades_the_controls_from_where_they_are() {
        // An open list allows six idle seconds. A pointer leaving the window
        // after five closed it, which put the controls past the usual idle
        // time and its whole fade at once.
        let mut state = state();
        with_co_viewer(&mut state);
        let start = Instant::now();
        state.wake_at(start);
        state.hot = Some(Control::WatchRoster);
        state.sync_transitions(start);
        let left = start + Duration::from_secs(5);
        state.on_mouse_leave();
        state.sync_transitions(left);
        let closed = left + ROSTER_GRACE;
        assert_eq!(state.opacity_at(closed), 1.0);
        state.sync_transitions(closed);
        assert!(!state.roster_open());
        assert_eq!(state.opacity_at(closed), 1.0);
        let fading = state.opacity_at(closed + FADE_OUT / 4);
        assert!(fading > 0.0 && fading < 1.0, "{fading}");
        assert_eq!(state.opacity_at(closed + FADE_OUT), 0.0);
    }

    #[test]
    fn a_minimised_window_does_not_redraw_for_the_live_beat() {
        gstreamer::init().unwrap();
        let mut state = state();
        raster::render(&mut state).unwrap();
        state.born = Instant::now() - BREATH / 3;
        assert!(state.needs_idle_redraw());
        state.client = (0, 0);
        assert!(!state.needs_idle_redraw());
    }

    #[test]
    fn receive_labels_read_as_quantities_for_any_window_and_any_rate() {
        // A shared window of 1406x900 at 60 fps was labelled "1406x90060",
        // and a still desktop "0 Mbps".
        let mut state = state();
        state.fps = Some(60.0);
        assert_eq!(state.quality_label(None), "1080p60");
        state.video = (1406, 900);
        assert_eq!(state.quality_label(None), "1406x900  \u{00b7}  60 fps");
        state.fps = None;
        assert_eq!(state.quality_label(None), "1406x900");
        for (kbps, label) in [(120, "<1 Mbps"), (900, "1 Mbps"), (18_000, "18 Mbps")] {
            state.bitrate_kbps = Some(kbps);
            assert_eq!(state.detail_label(None).as_deref(), Some(label));
        }
    }

    #[test]
    fn fading_controls_invalidate_the_signature_before_they_hide() {
        // The raw metadata key must still include fade buckets, otherwise a
        // cache hit holds fully opaque controls until their timeout.
        let mut state = state();
        state.born = Instant::now();
        state.wake_at(Instant::now() - FADE_IN);
        let opaque = state.signature(None);
        state.shown_at = Instant::now() - (HIDE_AFTER + FADE_OUT / 2);
        state.born = Instant::now();
        assert!(state.visible());
        assert_ne!(state.signature(None), opaque);
    }

    #[test]
    fn easing_reveals_immediately_and_reverses_without_resetting_on_pointer_motion() {
        let mut state = state();
        let start = Instant::now();
        state.wake_at(start);
        let initial = state.opacity_at(start);
        let intermediate = state.opacity_at(start + FADE_IN / 4);
        assert!(initial > 0.0 && initial < 0.2);
        assert!(intermediate > 0.5 && intermediate < 1.0);
        state.wake_at(start + FADE_IN / 4);
        assert_eq!(state.opacity_at(start + FADE_IN / 4), intermediate);
        let leave = start + FADE_IN / 4 + HIDE_AFTER;
        assert_eq!(state.opacity_at(leave), 1.0);
        assert_eq!(state.opacity_at(leave + FADE_OUT), 0.0);
        let turn = leave + FADE_OUT / 2;
        let before = state.opacity_at(turn);
        state.wake_at(turn);
        assert!((state.opacity_at(turn) - before).abs() < f32::EPSILON);
        assert!(state.opacity_at(turn + FADE_IN / 2) > before);

        state.animations_enabled = false;
        assert_eq!(state.opacity_at(turn), 1.0);
        assert_eq!(state.opacity_at(turn + HIDE_AFTER), 0.0);
    }
}
