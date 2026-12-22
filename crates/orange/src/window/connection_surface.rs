//! What the viewer window draws before media arrives.
//!
//! One composition, centred on the brand mark: the neon ring starts unlit
//! and draws itself around as the six user-facing stages pass, completing
//! the mark as video arrives. The host's portrait, or their initial when no
//! portrait is available, settles inside it; beneath sit a step bar and the
//! stage in the client's small-caps machine voice. Failures keep the frame and burn
//! the tube to danger red, so nothing jumps when an attempt stops.
//!
//! Everything here is pure drawing from a [`Scene`]; time lives in
//! [`Timeline`]. The native window paints scenes through GDI before the
//! D3D11 sink owns the client area, and the video overlay paints the same
//! composition over the first frames so the hand-off dissolves rather than
//! cuts (see `overlay/raster/reveal.rs`).

use crate::connection::ConnectionStage;
use crate::motion;
use crate::text::{self, Weight};
use std::sync::Arc;
use std::time::Duration;
use tiny_skia::{
    Color, FillRule, GradientStop, LineCap, LinearGradient, Paint, Path, PathBuilder, Pixmap,
    Point, RadialGradient, SpreadMode, Stroke, Transform,
};

mod timeline;
pub(crate) use timeline::{Hover, Timeline};

const MARGIN: f32 = 18.0;
const BUTTON: f32 = 40.0;

// Mirrors `orange-client/src/ui/theme.rs`.
type Rgb = (u8, u8, u8);
const BG: Rgb = (7, 7, 8);
const SURFACE: Rgb = (0x1a, 0x1a, 0x1d);
const SURFACE_HOVER: Rgb = (0x23, 0x23, 0x27);
const BORDER: Rgb = (0x2a, 0x2a, 0x2e);
const BORDER_HOVER: Rgb = (0x3a, 0x3a, 0x40);
const TEXT: Rgb = (0xe6, 0xe0, 0xd1);
const MUTED: Rgb = (0x99, 0x94, 0x8a);
const ORANGE: Rgb = (0xff, 0x5a, 0x1f);
const ORANGE_HOT: Rgb = (0xff, 0x6f, 0x38);
const DANGER: Rgb = (0xef, 0x44, 0x44);
/// The mark's tube before it is lit: orange burnt nearly to the floor.
const EMBER: Rgb = (0x36, 0x19, 0x0f);

// The composition, in logical pixels from the client's centre. The ring sits
// at one place in every state, so a failure changes colour and grows text
// beneath it rather than shifting the whole stack.
const RING_Y: f32 = -50.0;
const RING_R: f32 = 36.0;
const HALO: f32 = 34.0;
const AMBIENT: f32 = 300.0;
const HEADLINE_Y: f32 = 22.0;
const HEADLINE: f32 = 22.0;
const BAR_Y: f32 = 40.0;
const SEGMENT: f32 = 20.0;
const SEGMENT_GAP: f32 = 5.0;
const LABEL_Y: f32 = 64.0;
const LABEL: f32 = 10.5;
const TRACKING: f32 = 0.9;
const DETAIL_Y: f32 = 86.0;
const TITLE_Y: f32 = 92.0;
const FAILURE_DETAIL_Y: f32 = 112.0;
const ACTION_Y: f32 = 128.0;
const ACTION_W: f32 = 116.0;
const ACTION_H: f32 = 32.0;
/// Below this logical height the failure's Close button would collide with
/// the window edge; the top-right X remains the way out.
const ACTION_MIN_HEIGHT: f32 = 340.0;
const CONTENT_HALF_WIDTH: f32 = 250.0;
const CONTENT_BOTTOM: f32 = ACTION_Y + ACTION_H + 10.0;

/// The six user-facing stages, `Connected` last.
pub(crate) const STEPS: usize = 6;
/// Time far enough past any transition that everything has come to rest.
pub(crate) const SETTLED: Duration = Duration::from_secs(60);

fn color(rgb: Rgb, alpha: f32) -> Color {
    Color::from_rgba8(
        rgb.0,
        rgb.1,
        rgb.2,
        (alpha.clamp(0.0, 1.0) * 255.0).round() as u8,
    )
}

fn surface_scale(width: u32, height: u32, dpi: f32) -> f32 {
    dpi.clamp(0.75, 4.0)
        .min((width as f32 / 480.0).max(0.65))
        .min((height as f32 / 270.0).max(0.65))
}

pub(super) fn close_hit_test(x: f32, y: f32, width: u32, height: u32, dpi: f32) -> bool {
    let scale = chrome_scale(width, height, dpi);
    let left = width as f32 - (MARGIN + BUTTON) * scale;
    let top = MARGIN * scale;
    x >= left.max(0.0)
        && x <= left + BUTTON * scale
        && x < width as f32
        && y >= top
        && y <= top + BUTTON * scale
        && y < height as f32
}

/// The window chrome's scale: the video overlay's, so the close button and
/// the mark beside the status pill stay exactly where they are when the
/// first frame replaces this surface.
fn chrome_scale(width: u32, height: u32, dpi: f32) -> f32 {
    crate::overlay::ui_scale_for((width as f32, height as f32), dpi.clamp(0.75, 4.0))
}

#[cfg(test)]
pub(crate) fn close_hit_test_for_tests(x: f32, y: f32, width: u32, height: u32, dpi: f32) -> bool {
    close_hit_test(x, y, width, height, dpi)
}

/// How far the chrome reaches from the top-right corner, in client pixels:
/// the region a hover change repaints.
pub(crate) fn chrome_reach(width: u32, height: u32, dpi: f32) -> f32 {
    (MARGIN + BUTTON + 2.0) * chrome_scale(width, height, dpi)
}

/// The failure's Close button, when the window is tall enough to show it.
pub(super) fn action_hit_test(
    x: f32,
    y: f32,
    width: u32,
    height: u32,
    dpi: f32,
    stage: ConnectionStage,
) -> bool {
    if !matches!(stage, ConnectionStage::Failed(_)) {
        return false;
    }
    Geometry::new(width, height, dpi)
        .action()
        .is_some_and(|(left, top, w, h)| x >= left && x <= left + w && y >= top && y <= top + h)
}

/// Where the composition sits for one client size and display scaling.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Geometry {
    width: f32,
    height: f32,
    scale: f32,
    /// The window chrome's scale, shared with the video overlay.
    chrome: f32,
    cx: f32,
    cy: f32,
}

impl Geometry {
    pub(crate) fn new(width: u32, height: u32, dpi: f32) -> Self {
        Self {
            width: width as f32,
            height: height as f32,
            scale: surface_scale(width, height, dpi),
            chrome: chrome_scale(width, height, dpi),
            cx: width as f32 / 2.0,
            cy: height as f32 / 2.0,
        }
    }

    fn at(&self, logical: f32) -> f32 {
        self.cy + logical * self.scale
    }

    fn ring(&self) -> (f32, f32, f32) {
        (self.cx, self.at(RING_Y), RING_R * self.scale)
    }

    fn action(&self) -> Option<(f32, f32, f32, f32)> {
        (self.height / self.scale >= ACTION_MIN_HEIGHT).then(|| {
            let w = ACTION_W * self.scale;
            (
                self.cx - w / 2.0,
                self.at(ACTION_Y),
                w,
                ACTION_H * self.scale,
            )
        })
    }

    /// Everything that moves, in client pixels: the region an animation frame
    /// has to repaint. The ambient glow and the window chrome never change
    /// within one stage, so steady breathing repaints a fraction of the window.
    pub(crate) fn content_bounds(&self) -> (i32, i32, i32, i32) {
        let (_, ry, r) = self.ring();
        let left = (self.cx - CONTENT_HALF_WIDTH * self.scale).floor().max(0.0);
        let top = (ry - r - HALO * self.scale).floor().max(0.0);
        let right = (self.cx + CONTENT_HALF_WIDTH * self.scale)
            .ceil()
            .min(self.width);
        let bottom = self.at(CONTENT_BOTTOM).ceil().min(self.height);
        (
            left as i32,
            top as i32,
            (right - left).max(0.0) as i32,
            (bottom - top).max(0.0) as i32,
        )
    }

    /// The ambient glow's square, in client pixels.
    pub(crate) fn ambient_bounds(&self) -> (f32, f32, f32) {
        let (x, y, _) = self.ring();
        (x, y, AMBIENT * self.scale)
    }
}

/// One frame of the surface. Built by [`Timeline`] from the clock, or settled
/// for tests and for when Windows' animation effects are off.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Scene {
    pub(crate) stage: ConnectionStage,
    /// The furthest progressive stage: where a failure stopped.
    pub(crate) reached: ConnectionStage,
    /// The stage the copy and step bar show. It trails `stage` when stages
    /// land faster than they can be read.
    pub(crate) label: ConnectionStage,
    /// The copy on its way out, and how visible it was when it began to go.
    pub(crate) leaving: Option<(ConnectionStage, f32)>,
    pub(crate) host: Option<String>,
    pub(crate) host_portrait: Option<Arc<Pixmap>>,
    pub(crate) since_stage: Duration,
    pub(crate) since_label: Duration,
    pub(crate) since_host: Duration,
    pub(crate) since_portrait: Duration,
    /// How much of the ring is filled, `0..=1`.
    pub(crate) progress: f32,
    /// `0..=1` swell of the breathing elements.
    pub(crate) breath: f32,
    /// Position of the searching comet across the unfilled track.
    pub(crate) comet: Option<f32>,
    pub(crate) close_hover: f32,
    pub(crate) action_hover: f32,
}

impl Scene {
    /// Everything at rest.
    pub(crate) fn settled(stage: ConnectionStage, reached: ConnectionStage) -> Self {
        Self {
            stage,
            reached,
            label: stage,
            leaving: None,
            host: None,
            host_portrait: None,
            since_stage: SETTLED,
            since_label: SETTLED,
            since_host: SETTLED,
            since_portrait: SETTLED,
            progress: target_progress(stage, reached, 0.0),
            breath: 1.0,
            comet: None,
            close_hover: 0.0,
            action_hover: 0.0,
        }
    }
}

/// How visible a stage's copy is `since` it took over. The first stage is
/// simply there; a later one rises in just behind the one it replaces.
pub(super) fn label_alpha(since: Duration, replaced_another: bool) -> f32 {
    if replaced_another {
        rise(since, motion::STAGGER)
    } else {
        1.0
    }
}

fn step(stage: ConnectionStage) -> usize {
    stage.rank().map_or(0, usize::from)
}

/// Where a failure most likely stopped when only its kind is known. Only the
/// stage-only test entry point needs this; the window uses the tracker.
#[cfg(test)]
fn typical_reach(stage: ConnectionStage) -> ConnectionStage {
    use crate::connection::ConnectionFailure;
    match stage {
        ConnectionStage::Failed(ConnectionFailure::Signaling | ConnectionFailure::Room) => {
            ConnectionStage::JoiningRoom
        }
        ConnectionStage::Failed(ConnectionFailure::Negotiation) => {
            ConnectionStage::ExchangingStreamDetails
        }
        ConnectionStage::Failed(ConnectionFailure::Network) => ConnectionStage::FindingDirectRoute,
        ConnectionStage::Failed(ConnectionFailure::Playback) => ConnectionStage::StartingMedia,
        stage => stage,
    }
}

/// The ring's fill for a stage. Each step owns a sixth; inside the current
/// one the arc starts a little way in and creeps toward its end, so a slow
/// route search still visibly moves without claiming the step is done.
pub(crate) fn target_progress(stage: ConnectionStage, reached: ConnectionStage, creep: f32) -> f32 {
    match stage {
        ConnectionStage::Connected => 1.0,
        ConnectionStage::Failed(_) => (step(reached) as f32 + 0.5) / STEPS as f32,
        stage => (step(stage) as f32 + 0.4 + 0.45 * creep.clamp(0.0, 1.0)) / STEPS as f32,
    }
}

/// A pixmap and where it sits in the client, so a frame can repaint only the
/// region that moved while drawing in whole-window coordinates.
pub(crate) struct Canvas<'a> {
    pub(crate) pixmap: &'a mut Pixmap,
    ox: f32,
    oy: f32,
}

impl<'a> Canvas<'a> {
    pub(crate) fn new(pixmap: &'a mut Pixmap, origin: (i32, i32)) -> Self {
        Self {
            pixmap,
            ox: origin.0 as f32,
            oy: origin.1 as f32,
        }
    }

    fn transform(&self) -> Transform {
        Transform::from_translate(-self.ox, -self.oy)
    }

    fn fill(&mut self, path: &Path, paint: &Paint) {
        let transform = self.transform();
        self.pixmap
            .fill_path(path, paint, FillRule::Winding, transform, None);
    }

    fn fill_color(&mut self, path: &Path, color: Color) {
        if color.alpha() <= 0.0 {
            return;
        }
        let mut paint = Paint::default();
        paint.set_color(color);
        paint.anti_alias = true;
        self.fill(path, &paint);
    }

    fn stroke(&mut self, path: &Path, color: Color, width: f32) {
        if color.alpha() <= 0.0 {
            return;
        }
        let mut paint = Paint::default();
        paint.set_color(color);
        paint.anti_alias = true;
        self.stroke_paint(path, &paint, width);
    }

    fn stroke_paint(&mut self, path: &Path, paint: &Paint, width: f32) {
        let stroke = Stroke {
            width,
            line_cap: LineCap::Round,
            ..Default::default()
        };
        let transform = self.transform();
        self.pixmap
            .stroke_path(path, paint, &stroke, transform, None);
    }

    fn glow(&mut self, (x, y): (f32, f32), radius: f32, stops: &[(f32, Color)]) {
        let stops = stops
            .iter()
            .map(|&(at, color)| GradientStop::new(at, color))
            .collect();
        let Some(shader) = RadialGradient::new(
            Point::from_xy(x, y),
            Point::from_xy(x, y),
            radius,
            stops,
            SpreadMode::Pad,
            Transform::identity(),
        ) else {
            return;
        };
        let Some(path) = PathBuilder::from_circle(x, y, radius) else {
            return;
        };
        let paint = Paint {
            shader,
            anti_alias: true,
            ..Default::default()
        };
        self.fill(&path, &paint);
    }

    #[allow(clippy::too_many_arguments)]
    fn text(
        &mut self,
        x: f32,
        baseline: f32,
        label: &str,
        size: f32,
        weight: Weight,
        color: Color,
        tracking: f32,
    ) {
        text::draw_tracked(
            self.pixmap,
            x - self.ox,
            baseline - self.oy,
            label,
            size,
            weight,
            color,
            tracking,
        );
    }
}

/// A rectangle with circular corners, shared with the video overlay.
///
/// Cubic quarter circles, not quadratics: a quadratic with its control point
/// in the corner bulges 6% past the circle, which left every pill with
/// squarish ends beside the client's round ones.
pub(crate) fn rounded(x: f32, y: f32, w: f32, h: f32, r: f32) -> Option<Path> {
    let r = r.min(w / 2.0).min(h / 2.0);
    // How far each control point sits from the corner.
    let c = r * (1.0 - 0.552_284_8);
    let (right, bottom) = (x + w, y + h);
    let mut pb = PathBuilder::new();
    pb.move_to(x + r, y);
    pb.line_to(right - r, y);
    pb.cubic_to(right - c, y, right, y + c, right, y + r);
    pb.line_to(right, bottom - r);
    pb.cubic_to(right, bottom - c, right - c, bottom, right - r, bottom);
    pb.line_to(x + r, bottom);
    pb.cubic_to(x + c, bottom, x, bottom - c, x, bottom - r);
    pb.line_to(x, y + r);
    pb.cubic_to(x, y + c, x + c, y, x + r, y);
    pb.close();
    pb.finish()
}

/// A circular arc clockwise from `start` (radians, screen coordinates), as
/// cubic segments of at most a quarter turn.
fn arc(cx: f32, cy: f32, r: f32, start: f32, sweep: f32) -> Option<Path> {
    if sweep.abs() < 1e-4 {
        return None;
    }
    let segments = (sweep.abs() / std::f32::consts::FRAC_PI_2).ceil().max(1.0) as usize;
    let delta = sweep / segments as f32;
    let k = 4.0 / 3.0 * (delta / 4.0).tan();
    let mut pb = PathBuilder::new();
    let mut a = start;
    pb.move_to(cx + r * a.cos(), cy + r * a.sin());
    for _ in 0..segments {
        let b = a + delta;
        let (sa, ca) = a.sin_cos();
        let (sb, cb) = b.sin_cos();
        pb.cubic_to(
            cx + r * (ca - k * sa),
            cy + r * (sa + k * ca),
            cx + r * (cb + k * sb),
            cy + r * (sb - k * cb),
            cx + r * cb,
            cy + r * sb,
        );
        a = b;
    }
    pb.finish()
}

const TOP: f32 = -std::f32::consts::FRAC_PI_2;
const TURN: f32 = std::f32::consts::TAU;

/// The brand mark's palette: a neon tube lit from the top left.
struct Neon {
    gradient: [Rgb; 3],
    core: (Rgb, f32),
    glow: Rgb,
}

const NEON: Neon = Neon {
    gradient: [(0xff, 0xcd, 0x78), (0xff, 0x7a, 0x2c), (0xe8, 0x3e, 0x12)],
    core: ((0xff, 0xee, 0xcd), 0.85),
    glow: (0xff, 0x60, 0x20),
};

/// The same tube, burning red, for a failed attempt.
const NEON_DANGER: Neon = Neon {
    gradient: [(0xff, 0x8a, 0x78), (0xef, 0x44, 0x44), (0xb8, 0x26, 0x1c)],
    core: ((0xff, 0xdc, 0xd4), 0.8),
    glow: DANGER,
};

// The mark's proportions, as fractions of its icon square: the tube's outer
// diameter, its thickness and the highlight running along its middle.
const MARK_OUTER: f32 = 0.91;
const MARK_TUBE: f32 = 0.13;
const MARK_CORE: f32 = 0.04;

/// Tube thickness, core width and centreline radius for a mark whose icon
/// square is `size`.
fn mark_metrics(size: f32) -> (f32, f32, f32) {
    let tube = size * MARK_TUBE;
    (tube, size * MARK_CORE, (size * MARK_OUTER - tube) / 2.0)
}

impl Canvas<'_> {
    /// Stroke `path` as a lit neon tube: soft glow, gradient body and the
    /// cream highlight core. The gradient is fixed to the ring's square, not
    /// to the stroke, so a partial arc shows the same light as the full mark.
    fn neon(
        &mut self,
        path: &Path,
        square: (f32, f32, f32),
        widths: (f32, f32),
        neon: &Neon,
        glow: f32,
    ) {
        self.neon_faded(path, square, widths, neon, glow, 1.0);
    }

    /// `neon` at an overall opacity, for a mark that dims with its panel.
    fn neon_faded(
        &mut self,
        path: &Path,
        (cx, cy, radius): (f32, f32, f32),
        (tube, core): (f32, f32),
        neon: &Neon,
        glow: f32,
        alpha: f32,
    ) {
        for (spread, strength) in [(2.8, 0.035), (2.2, 0.05), (1.7, 0.08), (1.3, 0.12)] {
            self.stroke(
                path,
                color(neon.glow, strength * glow * alpha),
                tube * spread,
            );
        }
        let reach = radius + tube / 2.0;
        let stops = neon
            .gradient
            .iter()
            .zip([0.0, 0.5, 1.0])
            .map(|(rgb, at)| GradientStop::new(at, color(*rgb, alpha)))
            .collect();
        if let Some(shader) = LinearGradient::new(
            Point::from_xy(cx - reach, cy - reach),
            Point::from_xy(cx + reach, cy + reach),
            stops,
            SpreadMode::Pad,
            Transform::identity(),
        ) {
            let paint = Paint {
                shader,
                anti_alias: true,
                ..Default::default()
            };
            self.stroke_paint(path, &paint, tube);
        }
        self.stroke(path, color(neon.core.0, neon.core.1 * alpha), core);
    }
}

/// The brand mark: a closed neon ring, drawn from geometry so it is crisp at
/// any scaling.
fn mark(canvas: &mut Canvas, (cx, cy): (f32, f32), size: f32) {
    let (tube, core, radius) = mark_metrics(size);
    if let Some(path) = PathBuilder::from_circle(cx, cy, radius) {
        canvas.neon(&path, (cx, cy, radius), (tube, core), &NEON, 0.8);
    }
}

/// The brand mark lit for the overlay's LIVE pill, in that pixmap's own
/// pixels: `size` is the mark's icon square, `glow` how brightly it is
/// breathing, `alpha` the pill's opacity.
///
/// At the pill's size the tube is two or three pixels thick and its
/// highlight core would fall below a pixel and smear into the tube; both are
/// held to widths that still resolve at 100% scaling.
pub(crate) fn paint_live_mark(
    pixmap: &mut Pixmap,
    (cx, cy): (f32, f32),
    size: f32,
    glow: f32,
    alpha: f32,
) {
    let (tube, core, radius) = mark_metrics(size);
    let (tube, core) = (tube.max(2.2), core.max(0.9));
    if let Some(path) = PathBuilder::from_circle(cx, cy, radius) {
        Canvas::new(pixmap, (0, 0)).neon_faded(
            &path,
            (cx, cy, radius),
            (tube, core),
            &NEON,
            glow,
            alpha,
        );
    }
}

/// The mark's outer edge, for a square of `size`.
pub(crate) fn mark_outer_radius(size: f32) -> f32 {
    size * MARK_OUTER / 2.0
}

/// The mark's glow colour, for halos drawn around it.
pub(crate) const MARK_GLOW: (u8, u8, u8) = NEON.glow;

/// The flat backdrop at `alpha`, for the overlay's dissolve.
pub(crate) fn background(alpha: f32) -> Color {
    color(BG, alpha)
}

/// The ambient glow's tone and its opacity at `distance` (0 at the ring's
/// centre, 1 at its edge). One smooth curve with no stops, so dithering has
/// no kinks to reveal.
pub(crate) fn ambient(failed: bool, distance: f32) -> (Rgb, f32) {
    let tone = if failed { DANGER } else { ORANGE };
    let peak = if failed { 0.075 } else { 0.085 };
    let falloff = 1.0 - distance.clamp(0.0, 1.0);
    (tone, peak * falloff * falloff * falloff.sqrt())
}

/// A stable per-pixel offset in `-0.5..0.5`.
///
/// Eight bits cannot hold a glow this faint: it steps by one level every few
/// dozen pixels and those steps read as rings. Dithering before rounding
/// spreads each step into grain the eye averages away. Hashing the absolute
/// client position keeps repainted regions seamless and frames identical.
fn dither(x: i32, y: i32) -> f32 {
    let mut hash = (x as u32).wrapping_mul(0x8da6_b343) ^ (y as u32).wrapping_mul(0xd816_3841);
    hash ^= hash >> 13;
    hash = hash.wrapping_mul(0x5bd1_e995);
    hash ^= hash >> 15;
    (hash & 0xffff) as f32 / 65_535.0 - 0.5
}

/// The flat backdrop and the ambient glow behind the ring.
pub(crate) fn paint_background(canvas: &mut Canvas, geometry: &Geometry, failed: bool) {
    canvas.pixmap.fill(color(BG, 1.0));
    let (gx, gy, radius) = geometry.ambient_bounds();
    let (width, height) = (canvas.pixmap.width() as i32, canvas.pixmap.height() as i32);
    let (ox, oy) = (canvas.ox as i32, canvas.oy as i32);
    let top = ((gy - radius).floor() as i32 - oy).clamp(0, height);
    let bottom = ((gy + radius).ceil() as i32 - oy).clamp(0, height);
    let tone = ambient(failed, 0.0).0;
    let lift = [
        f32::from(tone.0) - f32::from(BG.0),
        f32::from(tone.1) - f32::from(BG.1),
        f32::from(tone.2) - f32::from(BG.2),
    ];
    let base = [f32::from(BG.0), f32::from(BG.1), f32::from(BG.2)];
    let data = canvas.pixmap.data_mut();
    for py in top..bottom {
        let y = py + oy;
        let dy = y as f32 + 0.5 - gy;
        let chord = (radius * radius - dy * dy).max(0.0).sqrt();
        let left = ((gx - chord).floor() as i32 - ox).clamp(0, width);
        let right = ((gx + chord).ceil() as i32 - ox).clamp(0, width);
        for px in left..right {
            let x = px + ox;
            let dx = x as f32 + 0.5 - gx;
            let distance = (dx * dx + dy * dy).sqrt() / radius;
            if distance >= 1.0 {
                continue;
            }
            let alpha = ambient(failed, distance).1;
            let noise = dither(x, y);
            let index = (py * width + px) as usize * 4;
            for channel in 0..3 {
                let value = base[channel] + lift[channel] * alpha + noise;
                data[index + channel] = value.round().clamp(0.0, 255.0) as u8;
            }
        }
    }
}

/// The backdrop rendered once per size and tone, for the native window.
///
/// The glow is the costliest thing on the surface and it never moves, so
/// animation frames copy it rather than recompute it: only the square the
/// glow covers is kept, and everything outside it is the flat backdrop.
pub(crate) struct Backdrop {
    key: (u32, u32, u32, bool),
    origin: (i32, i32),
    glow: Pixmap,
}

impl Backdrop {
    pub(crate) fn new(width: u32, height: u32, dpi: f32, failed: bool) -> Option<Self> {
        let geometry = Geometry::new(width, height, dpi);
        let (gx, gy, radius) = geometry.ambient_bounds();
        let left = ((gx - radius).floor() as i32).clamp(0, width as i32);
        let top = ((gy - radius).floor() as i32).clamp(0, height as i32);
        let right = ((gx + radius).ceil() as i32).clamp(left, width as i32);
        let bottom = ((gy + radius).ceil() as i32).clamp(top, height as i32);
        let mut glow = Pixmap::new((right - left).max(1) as u32, (bottom - top).max(1) as u32)?;
        paint_background(&mut Canvas::new(&mut glow, (left, top)), &geometry, failed);
        Some(Self {
            key: (width, height, dpi.to_bits(), failed),
            origin: (left, top),
            glow,
        })
    }

    pub(crate) fn matches(&self, width: u32, height: u32, dpi: f32, failed: bool) -> bool {
        self.key == (width, height, dpi.to_bits(), failed)
    }

    pub(crate) fn paint(&self, canvas: &mut Canvas) {
        canvas.pixmap.fill(color(BG, 1.0));
        let (ox, oy) = (canvas.ox as i32, canvas.oy as i32);
        let (width, height) = (canvas.pixmap.width() as i32, canvas.pixmap.height() as i32);
        let (gw, gh) = (self.glow.width() as i32, self.glow.height() as i32);
        let left = self.origin.0.max(ox);
        let right = (self.origin.0 + gw).min(ox + width);
        let top = self.origin.1.max(oy);
        let bottom = (self.origin.1 + gh).min(oy + height);
        if left >= right || top >= bottom {
            return;
        }
        let span = (right - left) as usize * 4;
        let source = self.glow.data();
        let target = canvas.pixmap.data_mut();
        for y in top..bottom {
            let from = (((y - self.origin.1) * gw + (left - self.origin.0)) * 4) as usize;
            let to = (((y - oy) * width + (left - ox)) * 4) as usize;
            target[to..to + span].copy_from_slice(&source[from..from + span]);
        }
    }
}

/// Ease in an element that rises into place, `delay` after the stage began.
fn rise(since: Duration, delay: Duration) -> f32 {
    motion::ease_out_quint(motion::progress(since.saturating_sub(delay), motion::ENTER))
}

/// The moving part of the surface: ring, headline, steps and copy.
pub(crate) fn paint_content(canvas: &mut Canvas, geometry: &Geometry, scene: &Scene) {
    let failed = matches!(scene.stage, ConnectionStage::Failed(_));
    paint_ring(canvas, geometry, scene, failed);
    paint_headline(canvas, geometry, scene, failed);
    paint_steps(canvas, geometry, scene, failed);
    if failed {
        paint_failure(canvas, geometry, scene);
    } else {
        paint_stage_copy(canvas, geometry, scene);
    }
}

/// The joining ring's icon square, in logical pixels. The ring is the brand
/// mark at this size, drawing itself around as the connection comes up.
const MARK: f32 = 96.0;

fn paint_ring(canvas: &mut Canvas, geometry: &Geometry, scene: &Scene, failed: bool) {
    let s = geometry.scale;
    let (cx, cy, _) = geometry.ring();
    let (tube, core, r) = mark_metrics(MARK * s);
    if failed {
        let entrance = motion::progress(scene.since_stage, motion::EXIT);
        // One ripple leaves the ring as the failure lands.
        if entrance < 1.0 {
            let eased = motion::ease_out_quint(entrance);
            if let Some(path) = PathBuilder::from_circle(cx, cy, r + tube / 2.0 + 26.0 * s * eased)
            {
                canvas.stroke(&path, color(DANGER, 0.5 * (1.0 - eased)), 2.0 * s);
            }
        }
        if let Some(path) = PathBuilder::from_circle(cx, cy, r) {
            canvas.neon(
                &path,
                (cx, cy, r),
                (tube, core),
                &NEON_DANGER,
                1.0 + 0.8 * (1.0 - entrance),
            );
        }
        let pop = rise(scene.since_stage, Duration::ZERO);
        let size = 0.7 + 0.3 * pop;
        let ink = color(DANGER, pop);
        if let Some(bar) = rounded(
            cx - 2.2 * s * size,
            cy - 13.0 * s * size,
            4.4 * s * size,
            16.0 * s * size,
            2.2 * s * size,
        ) {
            canvas.fill_color(&bar, ink);
        }
        if let Some(dot) = PathBuilder::from_circle(cx, cy + 9.5 * s * size, 2.6 * s * size) {
            canvas.fill_color(&dot, ink);
        }
        return;
    }

    // The unlit tube: the whole mark is there from the start, waiting.
    if let Some(track) = PathBuilder::from_circle(cx, cy, r) {
        canvas.stroke(&track, color(EMBER, 1.0), tube);
        canvas.stroke(&track, color(ORANGE, 0.16), core);
    }
    let progress = scene.progress.clamp(0.0, 1.0);
    let head = TOP + TURN * progress;
    // A spark searches the part of the ring that is still to come.
    if let Some(phase) = scene.comet {
        let remaining = TURN * (1.0 - progress);
        let travel = motion::ease_in_out_cubic(phase);
        let tail = (0.7_f32).min(remaining);
        let front = head + tail + (remaining - tail) * travel;
        let fade = (std::f32::consts::PI * phase).sin();
        const PIECES: usize = 16;
        for piece in 0..PIECES {
            let t = piece as f32 / PIECES as f32;
            let start = front - tail * (1.0 - t);
            if let Some(path) = arc(cx, cy, r, start, tail / PIECES as f32 * 1.5) {
                canvas.stroke(&path, color(ORANGE_HOT, 0.32 * fade * t), tube * 0.8);
                canvas.stroke(&path, color(NEON.core.0, 0.5 * fade * t), core);
            }
        }
    }
    // The lit tube, breathing, with a hotter flare where it is drawing.
    let swell = 0.55 + 0.45 * scene.breath;
    if let Some(path) = arc(cx, cy, r, TOP, TURN * progress) {
        canvas.neon(&path, (cx, cy, r), (tube, core), &NEON, swell);
    }
    if progress < 1.0 {
        let (hx, hy) = (cx + r * head.cos(), cy + r * head.sin());
        canvas.glow(
            (hx, hy),
            tube * 1.4,
            &[
                (0.0, color(NEON.core.0, 0.55 * swell)),
                (0.45, color(NEON.glow, 0.28 * swell)),
                (1.0, color(NEON.glow, 0.0)),
            ],
        );
    }

    // The host's initial, then their portrait crossfading over it when it
    // arrives. Both sit inside the tube and leave the progress arc unchanged.
    let portrait = scene
        .host_portrait
        .as_ref()
        .map(|photo| (photo, rise(scene.since_portrait, Duration::ZERO)));
    let covered = portrait.map_or(0.0, |(_, shown)| shown);
    let initial = scene.host.as_deref().and_then(initial);
    let reveal = if initial.is_some() {
        rise(scene.since_host, Duration::ZERO) * (1.0 - covered)
    } else {
        0.0
    };
    if let Some(initial) = initial.filter(|_| reveal > 0.0) {
        let mut encoded = [0; 4];
        let label = initial.encode_utf8(&mut encoded);
        let weight = if text::covers(label, Weight::Display) {
            Weight::Display
        } else {
            Weight::Semibold
        };
        let size = 30.0 * s * (0.86 + 0.14 * reveal);
        let x = cx - text::width(label, size, weight) / 2.0;
        canvas.text(
            x,
            cy + text::cap_height(size, weight) / 2.0,
            label,
            size,
            weight,
            color(TEXT, reveal),
            0.0,
        );
    }
    if let Some((photo, shown)) = portrait.filter(|(_, shown)| *shown > 0.0) {
        let radius = PORTRAIT_R * s * (0.9 + 0.1 * shown);
        paint_portrait(canvas, photo, (cx, cy), radius, shown);
    }
}

/// The portrait's radius inside the joining ring, in logical pixels.
const PORTRAIT_R: f32 = 28.0;

/// `photo` cut to a circle of `radius` at the size it is drawn, so the edge is
/// as crisp as the tube around it however many pixels the photo has.
fn paint_portrait(
    canvas: &mut Canvas,
    photo: &Pixmap,
    (cx, cy): (f32, f32),
    radius: f32,
    opacity: f32,
) {
    let Some(circle) = PathBuilder::from_circle(cx, cy, radius) else {
        return;
    };
    let scale = radius * 2.0 / photo.width().max(1) as f32;
    let shader = tiny_skia::Pattern::new(
        photo.as_ref(),
        SpreadMode::Pad,
        // Enlarging, Bicubic keeps a face soft rather than blocky.
        tiny_skia::FilterQuality::Bicubic,
        opacity.clamp(0.0, 1.0),
        Transform::from_row(scale, 0.0, 0.0, scale, cx - radius, cy - radius),
    );
    let paint = Paint {
        shader,
        anti_alias: true,
        ..Default::default()
    };
    canvas.fill(&circle, &paint);
}

fn initial(name: &str) -> Option<char> {
    name.chars()
        .find(|ch| ch.is_alphanumeric())
        .and_then(|ch| ch.to_uppercase().next())
}

#[allow(clippy::too_many_arguments)]
fn centered(
    canvas: &mut Canvas,
    geometry: &Geometry,
    baseline: f32,
    label: &str,
    size: f32,
    weight: Weight,
    ink: Color,
    tracking: f32,
) {
    let width = text::width_tracked(label, size, weight, tracking);
    canvas.text(
        geometry.cx - width / 2.0,
        baseline,
        label,
        size,
        weight,
        ink,
        tracking,
    );
}

fn headline(scene: &Scene, host: bool) -> String {
    match scene.stage {
        ConnectionStage::Failed(_) => scene.stage.copy().primary.to_owned(),
        _ => match scene.host.as_deref().filter(|_| host) {
            Some(name) => format!("Connecting to {name}"),
            None => String::from("Connecting"),
        },
    }
}

fn paint_headline(canvas: &mut Canvas, geometry: &Geometry, scene: &Scene, failed: bool) {
    let s = geometry.scale;
    let size = HEADLINE * s;
    let max = (geometry.width - 48.0 * s).min(440.0 * s);
    let baseline = geometry.at(HEADLINE_Y);
    let mut draw = |label: &str, alpha: f32, dy: f32| {
        let weight = if text::covers(label, Weight::Display) {
            Weight::Display
        } else {
            Weight::Semibold
        };
        let label = text::ellipsize(label, size, weight, max);
        centered(
            canvas,
            geometry,
            baseline + dy,
            &label,
            size,
            weight,
            color(TEXT, alpha),
            0.0,
        );
    };
    if failed {
        let t = rise(scene.since_stage, Duration::ZERO);
        draw(&headline(scene, true), t, 6.0 * s * (1.0 - t));
        return;
    }
    if scene.host.is_some() {
        // The generic line steps aside for the host's name.
        let leave = motion::ease_out_quint(motion::progress(scene.since_host, motion::QUICK));
        if leave < 1.0 {
            draw(&headline(scene, false), 1.0 - leave, -6.0 * s * leave);
        }
        let t = rise(scene.since_host, motion::STAGGER);
        draw(&headline(scene, true), t, 6.0 * s * (1.0 - t));
    } else {
        draw(&headline(scene, false), 1.0, 0.0);
    }
}

fn paint_steps(canvas: &mut Canvas, geometry: &Geometry, scene: &Scene, failed: bool) {
    let s = geometry.scale;
    let width = SEGMENT * s;
    let gap = SEGMENT_GAP * s;
    let height = (3.0 * s).round().max(2.0);
    let total = width * STEPS as f32 + gap * (STEPS - 1) as f32;
    let top = geometry.at(BAR_Y).round();
    let current = step(if failed { scene.reached } else { scene.label });
    // Every step finished since the last label fills in from the left, one
    // after another, rather than only the latest.
    let finished_from = scene
        .leaving
        .map_or(current.saturating_sub(1), |(leaving, _)| step(leaving));
    for index in 0..STEPS {
        let x = geometry.cx - total / 2.0 + index as f32 * (width + gap);
        let Some(track) = rounded(x, top, width, height, height / 2.0) else {
            continue;
        };
        canvas.fill_color(&track, color(BORDER, 1.0));
        let filling = |order: usize| {
            let delay = motion::STAGGER * order as u32;
            motion::ease_out_quint(motion::progress(
                scene.since_label.saturating_sub(delay),
                motion::TRAVEL,
            ))
        };
        let (ink, amount) = if failed {
            match index.cmp(&current) {
                std::cmp::Ordering::Less => (color(ORANGE, 1.0), 1.0),
                std::cmp::Ordering::Equal => (color(DANGER, 1.0), 1.0),
                std::cmp::Ordering::Greater => continue,
            }
        } else if current == STEPS - 1 && index == current {
            (
                color(ORANGE, 1.0),
                filling(index.saturating_sub(finished_from)),
            )
        } else if index < current && index >= finished_from {
            (color(ORANGE, 1.0), filling(index - finished_from))
        } else if index < current {
            (color(ORANGE, 1.0), 1.0)
        } else if index == current {
            (color(ORANGE, 0.28 + 0.5 * scene.breath), 1.0)
        } else {
            continue;
        };
        if let Some(bar) = rounded(x, top, width * amount, height, height / 2.0) {
            canvas.fill_color(&bar, ink);
        }
    }
}

/// `02 / 06  EXCHANGING STREAM DETAILS`, the counter in the accent colour.
fn machine_label(
    canvas: &mut Canvas,
    geometry: &Geometry,
    baseline: f32,
    (counter, word): (&str, &str),
    (accent, alpha): (Rgb, f32),
) {
    let size = LABEL * geometry.scale;
    let tracking = TRACKING * geometry.scale;
    let gap = "  ";
    let width = text::width_tracked(
        &format!("{counter}{gap}{word}"),
        size,
        Weight::Mono,
        tracking,
    );
    let mut x = geometry.cx - width / 2.0;
    canvas.text(
        x,
        baseline,
        counter,
        size,
        Weight::Mono,
        color(accent, alpha),
        tracking,
    );
    x += text::width_tracked(&format!("{counter}{gap}"), size, Weight::Mono, tracking) + tracking;
    canvas.text(
        x,
        baseline,
        word,
        size,
        Weight::Mono,
        color(MUTED, alpha),
        tracking,
    );
}

fn counter(stage: ConnectionStage) -> String {
    format!("{:02} / {STEPS:02}", step(stage) + 1)
}

fn paint_stage_copy(canvas: &mut Canvas, geometry: &Geometry, scene: &Scene) {
    let s = geometry.scale;
    let detail_size = 13.0 * s;
    let max = (geometry.width - 40.0 * s).min(2.0 * CONTENT_HALF_WIDTH * s);
    let mut stage_copy = |stage: ConnectionStage, alpha: f32, dy: f32| {
        let copy = stage.copy();
        let word = copy.title.to_uppercase();
        machine_label(
            canvas,
            geometry,
            geometry.at(LABEL_Y) + dy,
            (&counter(stage), &word),
            (ORANGE, alpha),
        );
        let detail = text::ellipsize(copy.detail, detail_size, Weight::Regular, max);
        centered(
            canvas,
            geometry,
            geometry.at(DETAIL_Y) + dy,
            &detail,
            detail_size,
            Weight::Regular,
            color(FAINT_TEXT, alpha),
            0.0,
        );
    };
    match scene.leaving.filter(|(leaving, _)| *leaving != scene.label) {
        Some((leaving, from)) => {
            let leave = motion::ease_out_quint(motion::progress(scene.since_label, motion::QUICK));
            if leave < 1.0 {
                stage_copy(leaving, from * (1.0 - leave), -6.0 * s * leave);
            }
            let t = label_alpha(scene.since_label, true);
            stage_copy(scene.label, t, 6.0 * s * (1.0 - t));
        }
        None => stage_copy(scene.label, 1.0, 0.0),
    }
}

/// Between `MUTED` and `FAINT`: secondary copy that still reads on black.
const FAINT_TEXT: Rgb = (0x82, 0x7d, 0x74);

fn paint_failure(canvas: &mut Canvas, geometry: &Geometry, scene: &Scene) {
    let s = geometry.scale;
    let copy = scene.stage.copy();
    let rise_at = |index: u32| rise(scene.since_stage, motion::STAGGER * index);
    let label = rise_at(1);
    machine_label(
        canvas,
        geometry,
        geometry.at(LABEL_Y) + 6.0 * s * (1.0 - label),
        (
            &counter(scene.reached),
            &format!("STOPPED AT {}", scene.reached.copy().title.to_uppercase()),
        ),
        (DANGER, label),
    );
    let max = (geometry.width - 40.0 * s).min(2.0 * CONTENT_HALF_WIDTH * s);
    let title = rise_at(2);
    let title_size = 15.0 * s;
    centered(
        canvas,
        geometry,
        geometry.at(TITLE_Y) + 6.0 * s * (1.0 - title),
        &text::ellipsize(copy.title, title_size, Weight::Semibold, max),
        title_size,
        Weight::Semibold,
        color(TEXT, title),
        0.0,
    );
    let detail = rise_at(3);
    let detail_size = 13.0 * s;
    centered(
        canvas,
        geometry,
        geometry.at(FAILURE_DETAIL_Y) + 6.0 * s * (1.0 - detail),
        &text::ellipsize(copy.detail, detail_size, Weight::Regular, max),
        detail_size,
        Weight::Regular,
        color(MUTED, detail),
        0.0,
    );
    let Some((x, y, w, h)) = geometry.action() else {
        return;
    };
    let action = rise_at(4);
    let y = y + 8.0 * s * (1.0 - action);
    let hover = scene.action_hover;
    let mix = |a: Rgb, b: Rgb| {
        let lerp =
            |a: u8, b: u8| (f32::from(a) + (f32::from(b) - f32::from(a)) * hover).round() as u8;
        (lerp(a.0, b.0), lerp(a.1, b.1), lerp(a.2, b.2))
    };
    if let Some(pill) = rounded(x, y, w, h, h / 2.0) {
        canvas.fill_color(&pill, color(mix(SURFACE, SURFACE_HOVER), action));
        canvas.stroke(&pill, color(mix(BORDER, BORDER_HOVER), action), s);
    }
    let size = 13.0 * s;
    centered(
        canvas,
        geometry,
        y + h / 2.0 + text::cap_height(size, Weight::Semibold) / 2.0,
        "Close",
        size,
        Weight::Semibold,
        color(TEXT, action),
        0.0,
    );
}

/// The overlay's danger ink, for a close button under the pointer.
const CLOSE_HOT: Rgb = (0xff, 0xa8, 0x9c);
/// The overlay's 19px cross glyph, as strokes: arm ends and thickness.
const CROSS_INSET: f32 = 14.66;
const CROSS_WEIGHT: f32 = 1.19;

/// The wordmark top-left and the close button top-right: the window's
/// only chrome, since it has no title bar.
pub(crate) fn paint_chrome(canvas: &mut Canvas, geometry: &Geometry, scene: &Scene) {
    let s = geometry.chrome;
    let axis = (MARGIN + BUTTON / 2.0) * s;
    let size = 20.0 * s;
    mark(canvas, (MARGIN * s + size / 2.0 + 2.0 * s, axis), size);
    let mark = size;
    let size = 11.5 * s;
    canvas.text(
        MARGIN * s + mark + 12.0 * s,
        axis + text::cap_height(size, Weight::Display) / 2.0,
        "O R A N G E",
        size,
        Weight::Display,
        color(MUTED, 0.9),
        0.0,
    );

    let button = BUTTON * s;
    let left = geometry.width - (MARGIN + BUTTON) * s;
    let top = MARGIN * s;
    let hover = scene.close_hover;
    // The overlay's close button takes over here with the first frame, so
    // this is drawn as that one is: bare until hovered, with the same cross.
    if let Some(panel) = rounded(left, top, button, button, 12.0 * s) {
        canvas.fill_color(&panel, color(CLOSE_HOT, 0.24 * hover));
    }
    let inset = CROSS_INSET * s;
    let mut cross = PathBuilder::new();
    cross.move_to(left + inset, top + inset);
    cross.line_to(left + button - inset, top + button - inset);
    cross.move_to(left + button - inset, top + inset);
    cross.line_to(left + inset, top + button - inset);
    if let Some(cross) = cross.finish() {
        let lerp =
            |a: u8, b: u8| (f32::from(a) + (f32::from(b) - f32::from(a)) * hover).round() as u8;
        let ink = (
            lerp(TEXT.0, CLOSE_HOT.0),
            lerp(TEXT.1, CLOSE_HOT.1),
            lerp(TEXT.2, CLOSE_HOT.2),
        );
        canvas.stroke(&cross, color(ink, 0.94 + 0.06 * hover), CROSS_WEIGHT * s);
    }
}

/// A whole frame: backdrop, composition and chrome.
#[cfg(test)]
pub(crate) fn paint(canvas: &mut Canvas, geometry: &Geometry, scene: &Scene) {
    paint_background(
        canvas,
        geometry,
        matches!(scene.stage, ConnectionStage::Failed(_)),
    );
    paint_content(canvas, geometry, scene);
    paint_chrome(canvas, geometry, scene);
}

/// The settled frame for `stage`: no motion, no host, nothing hovered.
#[cfg(test)]
pub(super) fn render(width: u32, height: u32, dpi: f32, stage: ConnectionStage) -> Option<Pixmap> {
    if stage.is_connected() {
        return None;
    }
    render_scene(
        width,
        height,
        dpi,
        &Scene::settled(stage, typical_reach(stage)),
    )
}

#[cfg(test)]
pub(crate) fn render_scene(width: u32, height: u32, dpi: f32, scene: &Scene) -> Option<Pixmap> {
    if width == 0 || height == 0 {
        return None;
    }
    let mut pixmap = Pixmap::new(width, height)?;
    let geometry = Geometry::new(width, height, dpi);
    paint(&mut Canvas::new(&mut pixmap, (0, 0)), &geometry, scene);
    Some(pixmap)
}

/// A client pixel that is lit neon in every in-progress frame: inside the
/// tube just after the lit arc's fixed 12 o'clock origin, clear of the
/// highlight core, where nothing animated ever passes.
#[cfg(test)]
pub(super) fn accent_probe(width: u32, height: u32, dpi: f32) -> (i32, i32) {
    let geometry = Geometry::new(width, height, dpi);
    let (cx, cy, _) = geometry.ring();
    let (tube, _, r) = mark_metrics(MARK * geometry.scale);
    (
        (cx + 2.0 * geometry.scale).floor() as i32,
        (cy - r - tube * 0.3).floor() as i32,
    )
}

/// The lit tube's colour at the probe: a warm orange from the gradient.
#[cfg(test)]
pub(super) fn is_lit(red: u8, green: u8, blue: u8) -> bool {
    red > 240 && green > 90 && green < 200 && blue < 120
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::connection::{ConnectionFailure, ConnectionStage};

    #[test]
    fn host_portrait_replaces_the_initial_without_changing_the_progress_ring() {
        // The same composition is used by GDI and by the video reveal; the
        // portrait must not cover the tube or leak outside the ring.
        let stage = ConnectionStage::FindingDirectRoute;
        let mut scene = Scene::settled(stage, stage);
        scene.host = Some("Maya".into());
        let initial = render_scene(640, 360, 1.0, &scene).unwrap();
        let mut photo = Pixmap::new(24, 24).unwrap();
        photo.fill(Color::from_rgba8(0, 200, 40, 255));
        scene.host_portrait = Some(Arc::new(photo));
        let portrait = render_scene(640, 360, 1.0, &scene).unwrap();
        assert_eq!(portrait.pixel(320, 130).unwrap().green(), 200);
        assert_ne!(portrait.pixel(320, 130), initial.pixel(320, 130));
        let (x, y) = accent_probe(640, 360, 1.0);
        assert_eq!(
            portrait.pixel(x as u32, y as u32),
            initial.pixel(x as u32, y as u32)
        );
        assert_eq!(portrait.pixel(320, 80), initial.pixel(320, 80));
        scene.host_portrait = None;
        assert_eq!(render_scene(640, 360, 1.0, &scene).unwrap(), initial);
    }

    fn is_orange(pixel: &[u8; 4]) -> bool {
        pixel[0] > 240 && pixel[1] > 60 && pixel[1] < 130 && pixel[2] < 70
    }

    #[test]
    fn pre_video_surface_uses_orange_background_accent_and_text() {
        let pixmap = render(1280, 720, 1.0, ConnectionStage::FindingDirectRoute)
            .expect("connection surface should render");

        assert_eq!((pixmap.width(), pixmap.height()), (1280, 720));
        assert_eq!(&pixmap.data()[..4], &[7, 7, 8, 255]);
        assert!(pixmap.data().as_chunks::<4>().0.iter().any(is_orange));
        assert!(pixmap
            .data()
            .as_chunks::<4>()
            .0
            .iter()
            .any(|pixel| { pixel[0] > 170 && pixel[1] > 160 && pixel[2] > 140 }));
    }

    #[test]
    fn failure_replaces_progress_on_the_same_dark_surface() {
        let pixmap = render(
            640,
            360,
            1.0,
            ConnectionStage::Failed(ConnectionFailure::Network),
        )
        .expect("failure surface should render");

        assert_eq!(&pixmap.data()[..4], &[7, 7, 8, 255]);
        assert!(pixmap.data().as_chunks::<4>().0.iter().any(is_orange));
        // The danger tube replaces the orange one.
        let (x, y) = accent_probe(640, 360, 1.0);
        let pixel = pixmap.pixel(x as u32, y as u32).unwrap();
        assert!(
            pixel.red() > 200 && pixel.green() < 110 && pixel.blue() < 110,
            "{pixel:?}"
        );
    }

    #[test]
    fn connected_video_has_no_native_surface_to_cover_the_sink() {
        assert!(render(1280, 720, 1.0, ConnectionStage::Connected).is_none());
    }

    #[test]
    fn pre_video_close_target_matches_the_visible_top_right_control() {
        // The chrome now shares the video overlay's scale (22% larger than
        // the old fixed 18/40 geometry), so these points follow the larger
        // button: it spans x 1209..1258, y 22..71 at 1280x720 and 100%.
        assert!(close_hit_test(1242.0, 38.0, 1280, 720, 1.0));
        assert!(close_hit_test(1222.0, 23.0, 1280, 720, 1.0));
        assert!(!close_hit_test(640.0, 360.0, 1280, 720, 1.0));
        assert!(!close_hit_test(1205.0, 75.0, 1280, 720, 1.0));
        // In a narrow window the close rectangle can start before the clip.
        assert!(close_hit_test(1.0, 20.0, 30, 30, 1.0));
        assert!(!close_hit_test(-1.0, 20.0, 30, 30, 1.0));
    }

    #[test]
    fn the_accent_probe_is_lit_and_still_through_every_moving_progress_frame() {
        // The native paint test samples one pixel of a live, animating
        // window. It must be one the breathing, spark and creep never touch.
        let (x, y) = accent_probe(1280, 720, 1.25);
        let mut first = None;
        for stage in [
            ConnectionStage::JoiningRoom,
            ConnectionStage::FindingDirectRoute,
            ConnectionStage::StartingMedia,
        ] {
            for frame in 0..24 {
                let t = frame as f32 / 24.0;
                let mut scene = Scene::settled(stage, stage);
                scene.breath = t;
                scene.comet = Some(t);
                scene.since_stage = Duration::from_millis(frame * 40);
                scene.progress = target_progress(stage, stage, t);
                scene.host = Some("Maya".into());
                scene.since_host = Duration::from_millis(frame * 25);
                let pixmap = render_scene(1280, 720, 1.25, &scene).unwrap();
                let pixel = pixmap.pixel(x as u32, y as u32).unwrap();
                let rgb = (pixel.red(), pixel.green(), pixel.blue());
                assert!(is_lit(rgb.0, rgb.1, rgb.2), "{rgb:?}");
                // Gradient evaluation may round a level differently as the
                // arc's segmentation changes; anything visible would not.
                let reference = *first.get_or_insert(rgb);
                assert!(
                    reference.0.abs_diff(rgb.0) <= 2
                        && reference.1.abs_diff(rgb.1) <= 2
                        && reference.2.abs_diff(rgb.2) <= 2,
                    "{reference:?} became {rgb:?}"
                );
            }
        }
    }

    #[test]
    fn the_failure_close_button_takes_clicks_only_where_it_is_drawn() {
        let failed = ConnectionStage::Failed(ConnectionFailure::Room);
        let geometry = Geometry::new(1280, 720, 1.0);
        let (x, y, w, h) = geometry.action().unwrap();
        assert!(action_hit_test(
            x + w / 2.0,
            y + h / 2.0,
            1280,
            720,
            1.0,
            failed
        ));
        assert!(!action_hit_test(
            x - 2.0,
            y + h / 2.0,
            1280,
            720,
            1.0,
            failed
        ));
        assert!(!action_hit_test(
            x + w / 2.0,
            y + h / 2.0,
            1280,
            720,
            1.0,
            ConnectionStage::FindingDirectRoute
        ));
        // Too short to fit it: the top-right X is the only way out.
        assert!(Geometry::new(480, 270, 1.0).action().is_none());
        assert!(!action_hit_test(240.0, 250.0, 480, 270, 1.0, failed));
    }

    #[test]
    fn the_composition_fits_the_smallest_window_without_touching_the_chrome() {
        // The live monitor is 480x270; at that size the ring and copy must
        // clear the top-right close button and stay inside the client.
        let geometry = Geometry::new(480, 270, 1.0);
        let (cx, cy, r) = geometry.ring();
        assert!(cy - r - HALO >= 0.0);
        assert!(cx + r < 480.0 - (MARGIN + BUTTON));
        assert!(geometry.at(DETAIL_Y) < 270.0);
        let (_, top, _, height) = geometry.content_bounds();
        assert!(top >= 0 && top + height <= 270);
    }

    #[test]
    fn progress_fills_one_sixth_per_stage_and_never_claims_the_next() {
        let stages = [
            ConnectionStage::JoiningRoom,
            ConnectionStage::ExchangingStreamDetails,
            ConnectionStage::FindingDirectRoute,
            ConnectionStage::SecuringConnection,
            ConnectionStage::StartingMedia,
        ];
        for (index, stage) in stages.into_iter().enumerate() {
            let low = target_progress(stage, stage, 0.0);
            let high = target_progress(stage, stage, 1.0);
            assert!(low > index as f32 / 6.0);
            assert!(high < (index + 1) as f32 / 6.0);
        }
        assert_eq!(
            target_progress(ConnectionStage::Connected, ConnectionStage::Connected, 0.0),
            1.0
        );
    }

    #[test]
    fn the_cached_backdrop_repaints_any_region_exactly() {
        // Animation frames copy the glow instead of recomputing it; a seam or
        // offset between the two would show as a box around the ring.
        let geometry = Geometry::new(1280, 720, 1.5);
        let backdrop = Backdrop::new(1280, 720, 1.5, false).unwrap();
        assert!(backdrop.matches(1280, 720, 1.5, false));
        assert!(!backdrop.matches(1280, 720, 1.5, true));
        for origin in [(0, 0), (300, 120), (900, 500), (1200, 650)] {
            let mut cached = Pixmap::new(260, 180).unwrap();
            backdrop.paint(&mut Canvas::new(&mut cached, origin));
            let mut direct = Pixmap::new(260, 180).unwrap();
            paint_background(&mut Canvas::new(&mut direct, origin), &geometry, false);
            assert!(cached.data() == direct.data(), "{origin:?}");
        }
    }

    #[test]
    fn a_host_initial_skips_decoration_and_may_be_missing() {
        assert_eq!(initial("  ✨maya"), Some('M'));
        assert_eq!(initial("✨"), None);
    }
}
