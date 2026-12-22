use gstreamer as gst;
use gstreamer_video as gst_video;
use std::time::Instant;
use tiny_skia::{Color, FillRule, Paint, PathBuilder, Pixmap, PixmapPaint, Stroke, Transform};

use super::{Control, Hit, OverlayState};
use crate::connection::ConnectionStage;
use crate::text::{self, Weight};
use crate::window::connection_surface::rounded as rounded_rect;

mod notice;
mod reveal;
mod roster;
mod vignette;

pub(super) use reveal::RevealArt;
pub(super) use vignette::ScrimCache;
pub(crate) use vignette::Vignette;

// Design tokens, in logical pixels: what they measure on screen at 100%
// display scaling, whatever the stream resolution.
const MARGIN: f32 = 18.0;
const BUTTON: f32 = 40.0;
const ICON: f32 = 19.0;
const PAD: f32 = 13.0;
const TRACK: f32 = 110.0;
const LABEL: f32 = 13.0;
const CONTROL_RADIUS: f32 = 12.0;
/// The live mark's icon square and the space before it in the status pill.
const LIVE_MARK: f32 = 17.0;
const MARK_PAD: f32 = 9.0;
/// Steps per breath at which the live mark repaints: enough for its ripple
/// to travel smoothly, at about 25 repaints of one small texture a second.
const BEAT_STEPS: f32 = 40.0;
/// Volume track height and knob radius. The knob is deliberately much bigger
/// than the track is tall: it is the part you aim at.
const TRACK_HEIGHT: f32 = 6.0;
const KNOB: f32 = 9.0;
/// The persistent status cluster: height, inner padding, the soft shadow
/// around it and its eye glyph.
const STATUS_H: f32 = 28.0;
const STATUS_PAD: f32 = 11.0;
const STATUS_SHADOW: f32 = 5.0;
const EYE: f32 = 15.0;
/// The space the expanded detail takes before its text, its divider in the
/// middle, and the least text worth opening the cluster for.
const DETAIL_LEAD: f32 = 20.0;
const DETAIL_MIN: f32 = 44.0;
/// Cascadia Mono small caps, as the client sets its machine labels.
const MONO: f32 = 10.5;
const MONO_TRACKING: f32 = 1.2;

// Lighter ink holds up over tinted video, including the active and danger
// glyphs, which used to sit on nearly opaque charcoal.
const CREAM: (f32, f32, f32) = (1.0, 0.965, 0.910);
const ORANGE: (f32, f32, f32) = (1.0, 0.55, 0.32);
const DANGER: (f32, f32, f32) = (1.0, 0.66, 0.61);
/// Panels that carry text of their own: near-black, a touch warm, so they
/// sit with the client's palette without tinting the picture.
pub(super) const PANEL: (f32, f32, f32) = (0.047, 0.043, 0.039);

const ICON_SPEAKER_NONE: &str = "M155.51,24.81a8,8,0,0,0-8.42.88L77.25,80H32A16,16,0,0,0,16,96v64a16,16,0,0,0,16,16H77.25l69.84,54.31A8,8,0,0,0,160,224V32A8,8,0,0,0,155.51,24.81ZM32,96H72v64H32ZM144,207.64,88,164.09V91.91l56-43.55Z";
const ICON_SPEAKER_LOW: &str = "M155.51,24.81a8,8,0,0,0-8.42.88L77.25,80H32A16,16,0,0,0,16,96v64a16,16,0,0,0,16,16H77.25l69.84,54.31A8,8,0,0,0,160,224V32A8,8,0,0,0,155.51,24.81ZM32,96H72v64H32ZM144,207.64,88,164.09V91.91l56-43.55ZM208,128a39.93,39.93,0,0,1-10,26.46,8,8,0,0,1-12-10.58,24,24,0,0,0,0-31.72,8,8,0,1,1,12-10.58A40,40,0,0,1,208,128Z";
const ICON_SPEAKER_HIGH: &str = "M155.51,24.81a8,8,0,0,0-8.42.88L77.25,80H32A16,16,0,0,0,16,96v64a16,16,0,0,0,16,16H77.25l69.84,54.31A8,8,0,0,0,160,224V32A8,8,0,0,0,155.51,24.81ZM32,96H72v64H32ZM144,207.64,88,164.09V91.91l56-43.55Zm54-106.08a40,40,0,0,1,0,52.88,8,8,0,0,1-12-10.58,24,24,0,0,0,0-31.72,8,8,0,0,1,12-10.58ZM248,128a79.9,79.9,0,0,1-20.37,53.34,8,8,0,0,1-11.92-10.67,64,64,0,0,0,0-85.33,8,8,0,1,1,11.92-10.67A79.83,79.83,0,0,1,248,128Z";
const ICON_SPEAKER_SLASH: &str = "M53.92,34.62A8,8,0,1,0,42.08,45.38L73.55,80H32A16,16,0,0,0,16,96v64a16,16,0,0,0,16,16H77.25l69.84,54.31A8,8,0,0,0,160,224V175.09l42.08,46.29a8,8,0,1,0,11.84-10.76ZM32,96H72v64H32ZM144,207.64,88,164.09V95.89l56,61.6Zm42-63.77a24,24,0,0,0,0-31.72,8,8,0,1,1,12-10.57,40,40,0,0,1,0,52.88,8,8,0,0,1-12-10.59Zm-80.16-76a8,8,0,0,1,1.4-11.23l39.85-31A8,8,0,0,1,160,32v74.83a8,8,0,0,1-16,0V48.36l-26.94,21A8,8,0,0,1,105.84,67.91ZM248,128a79.9,79.9,0,0,1-20.37,53.34,8,8,0,0,1-11.92-10.67,64,64,0,0,0,0-85.33,8,8,0,1,1,11.92-10.67A79.83,79.83,0,0,1,248,128Z";
const ICON_X: &str = "M205.66,194.34a8,8,0,0,1-11.32,11.32L128,139.31,61.66,205.66a8,8,0,0,1-11.32-11.32L116.69,128,50.34,61.66A8,8,0,0,1,61.66,50.34L128,116.69l66.34-66.35a8,8,0,0,1,11.32,11.32L139.31,128Z";
const ICON_PIN: &str = "M216,104a8,8,0,0,1-8,8H176v32a8,8,0,0,1-8,8H136v72a8,8,0,0,1-16,0V152H88a8,8,0,0,1-8-8V112H48a8,8,0,0,1,0-16H80V48H64a8,8,0,0,1,0-16H192a8,8,0,0,1,0,16H176V96h32A8,8,0,0,1,216,104ZM96,136h64V48H96Z";
const ICON_ARROWS_OUT: &str = "M216,48V96a8,8,0,0,1-16,0V67.31l-42.34,42.35a8,8,0,0,1-11.32-11.32L188.69,56H160a8,8,0,0,1,0-16h48A8,8,0,0,1,216,48ZM98.34,146.34,56,188.69V160a8,8,0,0,0-16,0v48a8,8,0,0,0,8,8H96a8,8,0,0,0,0-16H67.31l42.35-42.34a8,8,0,0,0-11.32-11.32ZM208,152a8,8,0,0,0-8,8v28.69l-42.34-42.35a8,8,0,0,0-11.32,11.32L188.69,200H160a8,8,0,0,0,0,16h48a8,8,0,0,0,8-8V160A8,8,0,0,0,208,152ZM67.31,56H96a8,8,0,0,0,0-16H48a8,8,0,0,0-8,8V96a8,8,0,0,0,16,0V67.31l42.34,42.35a8,8,0,0,0,11.32-11.32Z";
const ICON_ARROWS_IN: &str = "M144,104V64a8,8,0,0,1,16,0V84.69l42.34-42.35a8,8,0,0,1,11.32,11.32L171.31,96H192a8,8,0,0,1,0,16H152A8,8,0,0,1,144,104Zm-40,40H64a8,8,0,0,0,0,16H84.69L42.34,202.34a8,8,0,0,0,11.32,11.32L96,171.31V192a8,8,0,0,0,16,0V152A8,8,0,0,0,104,144Zm67.31,16H192a8,8,0,0,0,0-16H152a8,8,0,0,0-8,8v40a8,8,0,0,0,16,0V171.31l42.34,42.35a8,8,0,0,0,11.32-11.32ZM104,56a8,8,0,0,0-8,8V84.69L53.66,42.34A8,8,0,0,0,42.34,53.66L84.69,96H64a8,8,0,0,0,0,16h40a8,8,0,0,0,8-8V64A8,8,0,0,0,104,56Z";
const ICON_EYE: &str = "M247.31,124.76c-.35-.79-8.82-19.58-27.65-38.41C194.57,61.26,162.88,48,128,48S61.43,61.26,36.34,86.35C17.51,105.18,9,124,8.69,124.76a8,8,0,0,0,0,6.5c.35.79,8.82,19.57,27.65,38.4C61.43,194.74,93.12,208,128,208s66.57-13.26,91.66-38.34c18.83-18.83,27.3-37.61,27.65-38.4A8,8,0,0,0,247.31,124.76ZM128,192c-30.78,0-57.67-11.19-79.93-33.25A133.47,133.47,0,0,1,25,128,133.33,133.33,0,0,1,48.07,97.25C70.33,75.19,97.22,64,128,64s57.67,11.19,79.93,33.25A133.46,133.46,0,0,1,231.05,128C223.84,141.46,192.43,192,128,192Zm0-112a48,48,0,1,0,48,48A48.05,48.05,0,0,0,128,80Zm0,80a32,32,0,1,1,32-32A32,32,0,0,1,128,160Z";

// --- painting ---------------------------------------------------------------

fn rgba(c: (f32, f32, f32), a: f32) -> Color {
    Color::from_rgba(c.0, c.1, c.2, a.clamp(0.0, 1.0)).unwrap_or(Color::TRANSPARENT)
}

/// `a` turning into `b` as `t` goes from 0 to 1.
fn mix(a: (f32, f32, f32), b: (f32, f32, f32), t: f32) -> (f32, f32, f32) {
    let t = t.clamp(0.0, 1.0);
    (
        a.0 + (b.0 - a.0) * t,
        a.1 + (b.1 - a.1) * t,
        a.2 + (b.2 - a.2) * t,
    )
}

fn fill(pixmap: &mut Pixmap, path: &tiny_skia::Path, color: Color) {
    let mut paint = Paint::default();
    paint.set_color(color);
    paint.anti_alias = true;
    pixmap.fill_path(path, &paint, FillRule::Winding, Transform::identity(), None);
}

fn fill_round(pixmap: &mut Pixmap, x: f32, y: f32, w: f32, h: f32, r: f32, color: Color) {
    if color.alpha() <= 0.0 {
        return;
    }
    if let Some(path) = rounded_rect(x, y, w, h, r) {
        fill(pixmap, &path, color);
    }
}

fn stroke(pixmap: &mut Pixmap, path: &tiny_skia::Path, color: Color, width: f32) {
    let mut paint = Paint::default();
    paint.set_color(color);
    paint.anti_alias = true;
    let stroke = Stroke {
        width,
        line_cap: tiny_skia::LineCap::Round,
        line_join: tiny_skia::LineJoin::Round,
        ..Default::default()
    };
    pixmap.stroke_path(path, &paint, &stroke, Transform::identity(), None);
}

fn circle(pixmap: &mut Pixmap, cx: f32, cy: f32, r: f32, color: Color) {
    let mut pb = PathBuilder::new();
    pb.push_circle(cx, cy, r);
    if let Some(path) = pb.finish() {
        fill(pixmap, &path, color);
    }
}

fn audio_track_width(logical_width: f32) -> f32 {
    (logical_width - (MARGIN * 2.0 + BUTTON + 12.0 + PAD)).clamp(0.0, TRACK)
}

fn audio_gap_width(open: bool, gap: f32, track: f32, logical_width: f32) -> f32 {
    if open {
        gap + track + PAD
    } else {
        (logical_width - MARGIN * 2.0 - BUTTON * 2.0).clamp(0.0, gap + 24.0)
    }
}

fn status_expanded(hovered: bool) -> bool {
    hovered
}

fn status_max_width(logical_width: f32) -> f32 {
    (logical_width - MARGIN * 2.0 - BUTTON - 8.0).max(0.0)
}

/// The backdrop of a status pill, dimmed to `alpha` with its ink at `ink`.
fn pill(
    pixmap: &mut Pixmap,
    (x, y, w, h): (f32, f32, f32, f32),
    r: f32,
    scale: f32,
    alpha: f32,
    ink: f32,
) {
    // The backdrop dims less than the ink, so a dimmed cluster keeps its
    // contrast over bright picture instead of washing out.
    let backing = 0.4 + 0.6 * alpha;
    // A soft shadow, built from a few faint rings, separates the pill from
    // bright picture without a hard outline.
    for ring in 1..=4 {
        let grow = ring as f32 * scale;
        fill_round(
            pixmap,
            x - grow,
            y - grow + scale,
            w + grow * 2.0,
            h + grow * 2.0,
            r + grow,
            rgba((0.0, 0.0, 0.0), 0.05 * backing),
        );
    }
    fill_round(pixmap, x, y, w, h, r, rgba(PANEL, 0.74 * backing));
    outline(pixmap, (x, y, w, h), r, scale, rgba(CREAM, 0.10 * ink));
}

/// A panel with text of its own: the co-viewer list. `scale` is raster
/// pixels per logical pixel.
fn panel(pixmap: &mut Pixmap, w: f32, h: f32, r: f32, scale: f32, alpha: f32) {
    fill_round(pixmap, 0.0, 0.0, w, h, r, rgba(PANEL, 0.92 * alpha));
    outline(
        pixmap,
        (0.0, 0.0, w, h),
        r,
        scale,
        rgba(CREAM, 0.14 * alpha),
    );
}

/// A hairline just inside a rounded rectangle, one logical pixel thick at
/// every display scaling like the client's borders.
fn outline(
    pixmap: &mut Pixmap,
    (x, y, w, h): (f32, f32, f32, f32),
    r: f32,
    scale: f32,
    color: Color,
) {
    let line = scale.round().max(1.0);
    let inset = line / 2.0;
    if let Some(path) = rounded_rect(x + inset, y + inset, w - line, h - line, r - inset) {
        stroke(pixmap, &path, color, line);
    }
}

// --- icons ------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq)]
enum Icon {
    SpeakerNone,
    SpeakerLow,
    SpeakerHigh,
    SpeakerSlash,
    Close,
    Pin,
    ArrowsOut,
    ArrowsIn,
    Eye,
}

impl Icon {
    fn path(self) -> &'static str {
        match self {
            Self::SpeakerNone => ICON_SPEAKER_NONE,
            Self::SpeakerLow => ICON_SPEAKER_LOW,
            Self::SpeakerHigh => ICON_SPEAKER_HIGH,
            Self::SpeakerSlash => ICON_SPEAKER_SLASH,
            Self::Close => ICON_X,
            Self::Pin => ICON_PIN,
            Self::ArrowsOut => ICON_ARROWS_OUT,
            Self::ArrowsIn => ICON_ARROWS_IN,
            Self::Eye => ICON_EYE,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct IconKey {
    icon: Icon,
    dimension: u32,
    rgb: [u8; 3],
}

const MAX_ICON_RASTERS: usize = 32;
const MAX_ICON_BYTES: usize = 1024 * 1024;

#[derive(Default)]
struct IconCache {
    entries: Vec<(IconKey, Pixmap)>,
    bytes: usize,
}

impl IconCache {
    fn insert(&mut self, key: IconKey, pixmap: Pixmap) {
        let bytes = pixmap.data().len();
        // Unusual DPI values must not retain huge rasters. They still draw at
        // the requested size; only cache admission is limited.
        if bytes > MAX_ICON_BYTES {
            return;
        }
        while self.entries.len() >= MAX_ICON_RASTERS || self.bytes + bytes > MAX_ICON_BYTES {
            let (_, oldest) = self.entries.remove(0);
            self.bytes -= oldest.data().len();
        }
        self.bytes += bytes;
        self.entries.push((key, pixmap));
    }
}

thread_local! {
    // The draw callback owns its thread's small cache. No global lock is
    // added to playback, and thread teardown releases all retained rasters.
    static ICON_CACHE: std::cell::RefCell<IconCache> = std::cell::RefCell::new(IconCache::default());
}

#[cfg(test)]
thread_local! {
    static SVG_RASTERS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

fn rasterize_icon(key: IconKey) -> Option<Pixmap> {
    #[cfg(test)]
    SVG_RASTERS.set(SVG_RASTERS.get() + 1);
    let dimension = key.dimension;
    let path = key.icon.path();
    let svg = format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="{dimension}" height="{dimension}" viewBox="0 0 256 256" fill="#{:02x}{:02x}{:02x}"><path d="{path}"/></svg>"##,
        key.rgb[0], key.rgb[1], key.rgb[2],
    );
    let tree = resvg::usvg::Tree::from_str(&svg, &resvg::usvg::Options::default()).ok()?;
    let mut icon = Pixmap::new(dimension, dimension)?;
    resvg::render(&tree, Transform::identity(), &mut icon.as_mut());
    Some(icon)
}

fn draw_svg_icon(pixmap: &mut Pixmap, x: f32, y: f32, s: f32, icon: Icon, color: Color) {
    let to_byte = |channel: f32| (channel * 255.0).round().clamp(0.0, 255.0) as u8;
    let key = IconKey {
        icon,
        dimension: s.ceil().max(1.0) as u32,
        rgb: [
            to_byte(color.red()),
            to_byte(color.green()),
            to_byte(color.blue()),
        ],
    };
    let mut draw = |icon: &Pixmap| {
        pixmap.draw_pixmap(
            x.round() as i32,
            y.round() as i32,
            icon.as_ref(),
            &PixmapPaint {
                opacity: color.alpha(),
                ..Default::default()
            },
            Transform::identity(),
            None,
        );
    };
    ICON_CACHE.with_borrow_mut(|cache| {
        if let Some((_, icon)) = cache.entries.iter().find(|(cached, _)| *cached == key) {
            draw(icon);
        } else if let Some(icon) = rasterize_icon(key) {
            draw(&icon);
            cache.insert(key, icon);
        }
    });
}

/// The speaker glyph that matches what you would actually hear.
///
/// Four states, not two. A single "on" icon means the only way to tell 10%
/// from 100% is to read the slider, which is exactly the thing the icon is
/// there to save you from - and at 20% the difference between "quiet" and
/// "muted" is the one distinction worth drawing.
fn speaker_icon(muted: bool, level: f32) -> Icon {
    if muted || level <= 0.0 {
        // Muted and turned-to-zero are different acts, so they get different
        // glyphs: the slash is something you did, the silent cone is where
        // the slider is.
        return if muted {
            Icon::SpeakerSlash
        } else {
            Icon::SpeakerNone
        };
    }
    if level < 0.5 {
        Icon::SpeakerLow
    } else {
        Icon::SpeakerHigh
    }
}

#[cfg(test)]
fn speaker(pixmap: &mut Pixmap, x: f32, y: f32, s: f32, muted: bool, level: f32, color: Color) {
    draw_svg_icon(pixmap, x, y, s, speaker_icon(muted, level), color);
}

/// The live mark: the brand's neon ring, radiating on the breath.
///
/// Each beat the ring's glow swells and a thin halo leaves it, widening and
/// fading like a broadcast pulse, launched at the top of the swell. With
/// animation effects off (`beat` is `None`) the ring simply stays lit.
///
/// It replaced a plain dot. An earlier crescent-in-brackets read as a smudge
/// at this size; the ring holds up because it is one bold shape, with tube
/// and highlight widths held to whole pixels at 100% scaling.
fn live_mark(pixmap: &mut Pixmap, (cx, cy): (f32, f32), size: f32, beat: Option<f32>, alpha: f32) {
    use crate::window::connection_surface::{mark_outer_radius, paint_live_mark, MARK_GLOW};
    let glow_tone = (
        f32::from(MARK_GLOW.0) / 255.0,
        f32::from(MARK_GLOW.1) / 255.0,
        f32::from(MARK_GLOW.2) / 255.0,
    );
    let outer = mark_outer_radius(size);
    let swell = beat.map_or(0.6, |phase| {
        0.5 - 0.5 * (phase * std::f32::consts::TAU).cos()
    });
    // A soft bloom behind the ring, brightest at the top of the swell.
    if let Some(shader) = tiny_skia::RadialGradient::new(
        tiny_skia::Point::from_xy(cx, cy),
        tiny_skia::Point::from_xy(cx, cy),
        outer * 1.9,
        vec![
            tiny_skia::GradientStop::new(0.35, rgba(glow_tone, (0.10 + 0.22 * swell) * alpha)),
            tiny_skia::GradientStop::new(1.0, rgba(glow_tone, 0.0)),
        ],
        tiny_skia::SpreadMode::Pad,
        Transform::identity(),
    ) {
        if let Some(path) = PathBuilder::from_circle(cx, cy, outer * 1.9) {
            let paint = Paint {
                shader,
                anti_alias: true,
                ..Default::default()
            };
            pixmap.fill_path(
                &path,
                &paint,
                FillRule::Winding,
                Transform::identity(),
                None,
            );
        }
    }
    if let Some(phase) = beat {
        let launch = (phase + 0.5).fract();
        let spread = 1.0 - (1.0 - launch).powi(3);
        let fade = (1.0 - launch).powf(1.6);
        if let Some(path) = PathBuilder::from_circle(cx, cy, outer + size * 0.42 * spread) {
            stroke(
                pixmap,
                &path,
                rgba(glow_tone, 0.55 * fade * alpha),
                (size * 0.085 * (1.0 - 0.5 * launch)).max(0.8),
            );
        }
    }
    paint_live_mark(pixmap, (cx, cy), size, 0.7 + 0.8 * swell, alpha);
}

// --- layout -----------------------------------------------------------------

/// A rasterised cluster and where it belongs, in sink display coordinates.
struct Panel {
    pixmap: Pixmap,
    x: f32,
    y: f32,
    render_w: f32,
    render_h: f32,
}

/// Build one cluster: allocate a pixmap of the right size, let `paint` fill
/// it, and record where it goes.
fn cluster(
    x: f32,
    y: f32,
    render_w: f32,
    render_h: f32,
    raster_w: f32,
    raster_h: f32,
    paint: impl FnOnce(&mut Pixmap),
) -> Option<Panel> {
    let mut pixmap = Pixmap::new(
        raster_w.ceil().max(1.0) as u32,
        raster_h.ceil().max(1.0) as u32,
    )?;
    paint(&mut pixmap);
    // The texture is a whole number of pixels, so give it that much room.
    // Squeezing it into the fractional size it was rounded up from resamples
    // the whole cluster and softens its text.
    let (w, h) = (pixmap.width() as f32, pixmap.height() as f32);
    Some(Panel {
        pixmap,
        x,
        y,
        render_w: w * render_w / raster_w,
        render_h: h * render_h / raster_h,
    })
}

/// Where one render places and paints its clusters.
///
/// Placement is in sink display coordinates; painting is at the output's
/// physical DPI. If both used video scale, tiny-skia's antialiasing would be
/// filtered again when the sink fits the stream to the window, which softens
/// every icon.
#[derive(Clone, Copy)]
struct Layout {
    /// The sink's display frame, in display pixels.
    frame: (f32, f32),
    /// Display pixels per logical pixel.
    render_scale: f32,
    /// Raster pixels per logical pixel.
    raster_scale: f32,
    /// The controls' fade. The persistent status cluster has its own.
    alpha: f32,
    /// One clock reading for every transition in this frame.
    now: Instant,
}

impl Layout {
    fn logical_width(self) -> f32 {
        self.frame.0 / self.render_scale
    }
}

/// The last composition handed to the sink and what it was drawn from.
pub(in crate::overlay) struct CachedComposition {
    /// `OverlayState::render_key` for everything except the live mark.
    pub(in crate::overlay) key: u64,
    /// The live mark's quantized beat.
    pub(in crate::overlay) pulse: u32,
    pub(in crate::overlay) composition: gst_video::VideoOverlayComposition,
    /// Index of the status cluster's rectangle: the only artwork the breath
    /// changes.
    status: Option<usize>,
}

/// Quantize the live mark's breath once for both painting and idle refresh.
pub(super) fn live_beat_step(phase: Option<f32>) -> u32 {
    phase.map_or(0, |phase| (phase * BEAT_STEPS) as u32)
}

/// Rasterise the controls and wrap them as an overlay composition.
///
/// The element's `draw` signal requires a composition object even when there
/// is nothing visible. For the first moments of video, the joining surface
/// dissolves on top of it all.
pub(super) fn render(state: &mut OverlayState) -> Option<gst_video::VideoOverlayComposition> {
    let reveal = state.reveal_phase(Instant::now());
    let controls = render_controls(state)?;
    match reveal {
        Some(t) => reveal::compose(state, t, &controls).or(Some(controls)),
        None => Some(controls),
    }
}

fn render_controls(state: &mut OverlayState) -> Option<gst_video::VideoOverlayComposition> {
    let (vw, vh) = state.display_size();
    if vw == 0 || vh == 0 {
        state.hits.clear();
        state.scrims = ScrimCache::default();
        return transparent_composition();
    }

    let now = Instant::now();
    state.sync_transitions(now);
    // One tracker read keeps the cache key, title and detail on the same
    // connection stage even if progress advances while we are painting.
    let connection = state.connection_stage();
    let alpha = state.opacity();
    let pulse = state.live_phase();
    let key = state.render_key(connection, alpha);
    // Keep the beat out of the full-layout key: the idle-refresh worker checks
    // it separately and replays the last GPU frame only when this small status
    // texture changes. That keeps the live mark moving when capture has no new
    // desktop pixels, without repainting the rest of the overlay.
    let pulse_step = live_beat_step(pulse);
    let layout = Layout {
        frame: (vw as f32, vh as f32),
        render_scale: state.scale(),
        raster_scale: state.ui_scale(),
        alpha,
        now,
    };
    let breathing_status = match &state.cache {
        Some(cached) if cached.key == key => {
            if cached.pulse == pulse_step {
                return Some(cached.composition.clone());
            }
            cached.status
        }
        _ => None,
    };
    if let Some(index) = breathing_status {
        if let Some(composition) =
            repaint_status(state, index, connection, layout, pulse, pulse_step)
        {
            return Some(composition);
        }
    }

    let mut hits: Vec<Hit> = Vec::new();
    let mut panels: Vec<Panel> = Vec::new();
    // Always drawn: the stream being live and who is watching stay on
    // screen, dimmed, after the rest of the controls have gone.
    place(
        &mut panels,
        &mut hits,
        status_cluster(state, connection, layout, pulse),
    );
    let status_end = panels.len();
    let mut chip_room = 1.0;
    if connection.is_none() {
        if let Some((notice, room)) = notice::render(state, layout) {
            panels.push(notice);
            chip_room = room;
        }
    }
    if alpha > 0.0 {
        close_button(state, layout, &mut panels, &mut hits);
    }
    let roster_menu = if connection.is_none() && alpha > 0.0 {
        roster::render(state, &mut panels, &mut hits, layout, chip_room)
    } else {
        None
    };
    if alpha > 0.0 {
        audio_cluster(state, layout, &mut panels, &mut hits);
        view_controls(state, layout, &mut panels, &mut hits);
    } else {
        // Hidden controls still take clicks where they were, which wakes
        // them; only the co-viewer list needs to be visible to be used.
        hits.extend(
            state
                .hits
                .iter()
                .copied()
                .filter(|hit| hit.control != Control::Stats && !hit.control.is_roster()),
        );
    }
    state.hits = hits;

    let mut rectangles = state.scrims.rectangles(
        layout.frame,
        layout.render_scale,
        state.vignette,
        (alpha * 64.0) as u8,
    );
    // The status cluster, when drawn, is always the first panel.
    let status = (status_end > 0).then_some(rectangles.len());
    for panel in panels.into_iter().chain(roster_menu) {
        rectangles.push(panel.into_rectangle()?);
    }
    let composition = gst_video::VideoOverlayComposition::new(rectangles.iter()).ok()?;
    state.cache = Some(CachedComposition {
        key,
        pulse: pulse_step,
        composition: composition.clone(),
        status,
    });
    Some(composition)
}

/// Replace only the status cluster when nothing but the live mark's beat
/// moved.
///
/// The breath crosses a quantization step about fourteen times a second, and
/// the cluster breathes even while every other control is hidden. Every other
/// rectangle is unchanged artwork; reusing them keeps their textures too.
fn repaint_status(
    state: &mut OverlayState,
    index: usize,
    connection: Option<ConnectionStage>,
    layout: Layout,
    pulse: Option<f32>,
    pulse_step: u32,
) -> Option<gst_video::VideoOverlayComposition> {
    let cached = state.cache.as_ref()?;
    let key = cached.key;
    let mut rectangles: Vec<_> = cached.composition.iter().collect();
    // Same key, so the cluster's geometry and hit rectangle are unchanged.
    let (chip, _) = status_cluster(state, connection, layout, pulse)?;
    *rectangles.get_mut(index)? = chip.into_rectangle()?;
    let composition = gst_video::VideoOverlayComposition::new(rectangles.iter()).ok()?;
    state.cache = Some(CachedComposition {
        key,
        pulse: pulse_step,
        composition: composition.clone(),
        status: Some(index),
    });
    Some(composition)
}

/// Status, top-left, always on screen: a LIVE pill led by the brand mark,
/// radiating on the breath, and, when known, an eye with how many people are
/// watching. Hovering it grows it to the right with what is actually being
/// received.
///
/// It dims rather than hides when the controls go, and dims further when the
/// window is not active; a soft shadow and its own backdrop keep it legible
/// over any picture without the edge vignette.
fn status_cluster(
    state: &OverlayState,
    connection: Option<ConnectionStage>,
    layout: Layout,
    beat: Option<f32>,
) -> Option<(Panel, Hit)> {
    let Layout {
        render_scale,
        raster_scale: ps,
        alpha,
        now,
        ..
    } = layout;
    let sa = state.status_alpha(alpha, now);
    let reveal = state.transitions.stats.value(now);
    let has_text = text::available();
    let expanded = (status_expanded(state.hot == Some(Control::Stats)) || reveal > 0.0) && has_text;

    let h = STATUS_H;
    let mono = MONO * ps;
    let tracking = MONO_TRACKING * ps;
    let mark_x = MARK_PAD + LIVE_MARK / 2.0;
    let live_x = MARK_PAD + LIVE_MARK + 7.0;
    let live_w = if has_text {
        text::width_tracked("LIVE", mono, Weight::Mono, tracking) / ps
    } else {
        0.0
    };
    let (previous, viewers, _) = state.transitions.viewers;
    let turn = state.transitions.viewers_turn(now);
    let count_size = 11.0 * ps;
    let count_width = |n: Option<usize>| {
        n.map_or(0.0, |n| {
            text::width(&n.to_string(), count_size, Weight::Mono) / ps
        })
    };
    let max_w = status_max_width(layout.logical_width()).max(h);
    let divider_x = live_x + live_w + 10.0;
    let eye_x = divider_x + 10.0;
    let count_x = eye_x + EYE + 5.0;
    // The narrowest windows have room for LIVE beside the close button and
    // nothing else; half an eye hanging off the pill says less than none.
    let show_viewers =
        viewers.is_some() && has_text && count_x + count_width(viewers) + STATUS_PAD <= max_w;
    let end = if show_viewers {
        count_x + count_width(viewers).max(count_width(previous) * (1.0 - turn))
    } else {
        live_x + live_w
    };
    let base = end + STATUS_PAD;
    let detail_size = 12.0 * ps;
    let detail_room = max_w - base - DETAIL_LEAD;

    let detail = if expanded && detail_room >= DETAIL_MIN {
        let quality = state.quality_label(connection);
        let detail = match state.detail_label(connection) {
            Some(detail) => format!("{quality}  \u{00b7}  {detail}"),
            None => quality,
        };
        Some(text::ellipsize(
            &detail,
            detail_size,
            Weight::Regular,
            detail_room * ps,
        ))
    } else {
        None
    };
    let extra = detail.as_ref().map_or(0.0, |detail| {
        DETAIL_LEAD + text::width(detail, detail_size, Weight::Regular) / ps
    });
    let w = (base + extra * reveal).min(max_w);

    let shadow = STATUS_SHADOW;
    let x = (MARGIN - shadow) * render_scale;
    let top = MARGIN + (BUTTON - h) / 2.0;
    let y = (top - shadow) * render_scale;
    let (outer_w, outer_h) = (w + shadow * 2.0, h + shadow * 2.0);
    let panel = cluster(
        x,
        y,
        outer_w * render_scale,
        outer_h * render_scale,
        outer_w * ps,
        outer_h * ps,
        |pixmap| {
            let o = shadow * ps;
            let (pw, ph) = (w * ps, h * ps);
            pill(pixmap, (o, o, pw, ph), ph / 2.0, ps, sa, sa);
            let mid = o + ph / 2.0;
            live_mark(pixmap, (o + mark_x * ps, mid), LIVE_MARK * ps, beat, sa);
            if !has_text {
                return;
            }
            let baseline = |size: f32, weight| mid + text::cap_height(size, weight) / 2.0;
            let divider = |pixmap: &mut Pixmap, x: f32, ink: f32| {
                fill_round(
                    pixmap,
                    o + x * ps,
                    mid - 6.0 * ps,
                    ps,
                    12.0 * ps,
                    0.5 * ps,
                    rgba(CREAM, 0.20 * sa * ink),
                );
            };
            text::draw_tracked(
                pixmap,
                o + live_x * ps,
                baseline(mono, Weight::Mono),
                "LIVE",
                mono,
                Weight::Mono,
                rgba(CREAM, sa),
                tracking,
            );
            let clip = o + pw - STATUS_PAD * ps * 0.5;
            if show_viewers {
                divider(pixmap, divider_x, 1.0);
                draw_svg_icon(
                    pixmap,
                    o + eye_x * ps,
                    mid - EYE * ps / 2.0,
                    EYE * ps,
                    Icon::Eye,
                    rgba(CREAM, 0.85 * sa),
                );
                // A changed count turns over: the old number lifts away as
                // the new one settles in.
                let mut count = |n: usize, ink: f32, dy: f32| {
                    text::draw_clipped(
                        pixmap,
                        o + count_x * ps,
                        baseline(count_size, Weight::Mono) + dy * ps,
                        &n.to_string(),
                        count_size,
                        Weight::Mono,
                        rgba(CREAM, sa * ink),
                        0.0,
                        clip,
                    );
                };
                if let Some(previous) = previous.filter(|n| Some(*n) != viewers && turn < 1.0) {
                    count(previous, 1.0 - turn, -5.0 * turn);
                }
                if let Some(viewers) = viewers {
                    let arriving = previous.is_some_and(|n| n != viewers) && turn < 1.0;
                    let (ink, dy) = if arriving {
                        (turn, 5.0 * (1.0 - turn))
                    } else {
                        (1.0, 0.0)
                    };
                    count(viewers, ink, dy);
                }
            }
            if let Some(detail) = &detail {
                divider(pixmap, end + DETAIL_LEAD / 2.0, reveal);
                text::draw_clipped(
                    pixmap,
                    o + (end + DETAIL_LEAD) * ps,
                    baseline(detail_size, Weight::Regular),
                    detail,
                    detail_size,
                    Weight::Regular,
                    rgba(CREAM, 0.82 * sa * reveal),
                    0.0,
                    clip,
                );
            }
        },
    )?;
    let hit = Hit {
        control: Control::Stats,
        x: MARGIN * render_scale,
        y: top * render_scale,
        w: w * render_scale,
        h: h * render_scale,
    };
    Some((panel, hit))
}

fn place(panels: &mut Vec<Panel>, hits: &mut Vec<Hit>, placed: Option<(Panel, Hit)>) {
    if let Some((panel, hit)) = placed {
        panels.push(panel);
        hits.push(hit);
    }
}

/// One square button: an optional rounded backdrop behind its glyphs. More
/// than one glyph cross-fades between states, each drawn from its own cached
/// raster rather than a new one per blended colour.
fn icon_button(
    layout: Layout,
    (x, y): (f32, f32),
    control: Control,
    backdrop: Option<Color>,
    glyphs: &[(Icon, Color)],
) -> Option<(Panel, Hit)> {
    let size = BUTTON * layout.render_scale;
    let raster = BUTTON * layout.raster_scale;
    let panel = cluster(x, y, size, size, raster, raster, |pixmap| {
        let glyph = ICON * layout.raster_scale;
        if let Some(backdrop) = backdrop.filter(|color| color.alpha() > 0.0) {
            let radius = CONTROL_RADIUS * layout.raster_scale;
            fill_round(pixmap, 0.0, 0.0, raster, raster, radius, backdrop);
        }
        let inset = (raster - glyph) / 2.0;
        for &(icon, ink) in glyphs {
            if ink.alpha() > 0.0 {
                draw_svg_icon(pixmap, inset, inset, glyph, icon, ink);
            }
        }
    })?;
    let hit = Hit {
        control,
        x,
        y,
        w: size,
        h: size,
    };
    Some((panel, hit))
}

/// How bright a control's glyph is: a little dimmer at rest, eased to full
/// under the pointer.
fn hot_alpha(state: &OverlayState, control: Control, now: Instant) -> f32 {
    0.94 + 0.06 * state.hover(control, now)
}

/// Close, top-right: where a window's close button would be, since this
/// frame has no title bar of its own. Eases to red under the pointer: it
/// ends the session.
fn close_button(
    state: &OverlayState,
    layout: Layout,
    panels: &mut Vec<Panel>,
    hits: &mut Vec<Hit>,
) {
    let Layout {
        frame: (fw, _),
        render_scale,
        alpha,
        now,
        ..
    } = layout;
    let x = fw - MARGIN * render_scale - BUTTON * render_scale;
    let y = MARGIN * render_scale;
    let hover = state.hover(Control::Close, now);
    let button = icon_button(
        layout,
        (x, y),
        Control::Close,
        // Strong enough to read as red over the neutral edge shade.
        Some(rgba(DANGER, 0.24 * alpha * hover)),
        &[
            (Icon::Close, rgba(CREAM, alpha * (1.0 - hover) * 0.94)),
            (Icon::Close, rgba(DANGER, alpha * hover)),
        ],
    );
    place(panels, hits, button);
}

/// Audio, bottom-left: a speaker on its own until pointed at, then the
/// slider grows out of it to the right. The volume control is the one thing
/// a viewer actually reaches for, so it gets the largest target of the four.
fn audio_cluster(
    state: &OverlayState,
    layout: Layout,
    panels: &mut Vec<Panel>,
    hits: &mut Vec<Hit>,
) {
    let Layout {
        frame: (_, fh),
        render_scale,
        raster_scale,
        alpha,
        now,
    } = layout;
    let logical_width = layout.logical_width();
    let track = audio_track_width(logical_width);
    let fits = track >= 36.0;
    let open = state.audio_open() && fits;
    // How far the slider has grown out of the speaker.
    let shown = if fits {
        state.transitions.audio.value(now)
    } else {
        0.0
    };
    let gap = 12.0;
    let h = BUTTON;
    // The slider grows out to the right of the speaker, which stays
    // exactly where it was. Recentring the icon in a wider pill would
    // make it jump sideways under the cursor that just opened it.
    let w = BUTTON + (gap + track + PAD) * shown;
    let x = MARGIN * render_scale;
    let y = fh - (MARGIN + h) * render_scale;

    let muted = state.transitions.muted.value(now);
    // Muting drains the slider as the icon crosses over, not before it.
    let level = state.volume as f32 * (1.0 - muted);
    let lit = shown.max(state.hover(Control::Mute, now));

    let Some(panel) = cluster(
        x,
        y,
        w * render_scale,
        h * render_scale,
        w * raster_scale,
        h * raster_scale,
        |pixmap| {
            let w = w * raster_scale;
            let h = h * raster_scale;
            let button = BUTTON * raster_scale;
            let gap = gap * raster_scale;
            let track = track * raster_scale;
            let icon = ICON * raster_scale;
            fill_round(
                pixmap,
                0.0,
                0.0,
                w,
                h,
                CONTROL_RADIUS * raster_scale,
                rgba(CREAM, 0.10 * alpha * lit),
            );
            let ink = hot_alpha(state, Control::Mute, now) * alpha;
            // Muting cross-fades the cone into the slashed glyph.
            let (ix, iy) = ((button - icon) / 2.0, (h - icon) / 2.0);
            let audible = speaker_icon(false, state.volume as f32);
            if muted < 1.0 {
                draw_svg_icon(
                    pixmap,
                    ix,
                    iy,
                    icon,
                    audible,
                    rgba(CREAM, ink * (1.0 - muted)),
                );
            }
            if muted > 0.0 {
                draw_svg_icon(
                    pixmap,
                    ix,
                    iy,
                    icon,
                    Icon::SpeakerSlash,
                    rgba(CREAM, ink * muted),
                );
            }
            if shown <= 0.0 {
                return;
            }
            let slider = alpha * shown;
            let tx = button + gap;
            let th = TRACK_HEIGHT * raster_scale;
            let ty = h / 2.0 - th / 2.0;
            fill_round(
                pixmap,
                tx,
                ty,
                track,
                th,
                th / 2.0,
                rgba(CREAM, 0.40 * slider),
            );
            if level > 0.0 {
                fill_round(
                    pixmap,
                    tx,
                    ty,
                    track * level,
                    th,
                    th / 2.0,
                    rgba(ORANGE, slider),
                );
            }
            circle(
                pixmap,
                tx + track * level,
                h / 2.0,
                KNOB * raster_scale * (0.6 + 0.4 * shown),
                rgba(CREAM, slider),
            );
        },
    ) else {
        return;
    };
    panels.push(panel);
    hits.push(Hit {
        control: Control::Mute,
        x,
        y,
        w: BUTTON * render_scale,
        h: h * render_scale,
    });
    if open {
        hits.push(Hit {
            control: Control::VolumeTrack,
            x: x + (BUTTON + gap) * render_scale,
            y,
            w: track * render_scale,
            h: h * render_scale,
        });
    }
    let gap_width = audio_gap_width(open, gap, track, logical_width);
    if gap_width > 0.0 {
        hits.push(Hit {
            control: Control::AudioGap,
            x: x + BUTTON * render_scale,
            y,
            w: gap_width * render_scale,
            h: h * render_scale,
        });
    }
}

/// View, bottom-right: pin beside fullscreen so the two window-level
/// controls stay grouped, unless an open slider needs the room.
fn view_controls(
    state: &OverlayState,
    layout: Layout,
    panels: &mut Vec<Panel>,
    hits: &mut Vec<Hit>,
) {
    let Layout {
        frame: (fw, fh),
        render_scale,
        alpha,
        now,
        ..
    } = layout;
    let crowded = layout.logical_width() < MARGIN * 2.0 + BUTTON * 3.0 + 20.0 + PAD + TRACK;
    // In a narrow window the slider needs this corner: the view controls
    // fade out as it grows, and stop taking clicks while it is open.
    let room = if crowded {
        1.0 - state.transitions.audio.value(now)
    } else {
        1.0
    };
    if room <= 0.0 {
        return;
    }
    let clickable = !(crowded && state.audio_open());
    let mut own = Vec::new();
    let hits_out = hits;
    let hits = &mut own;
    let alpha = alpha * room;
    let layout = Layout { alpha, ..layout };
    let y = fh - (MARGIN + BUTTON) * render_scale;

    let pinned = state.transitions.pinned.value(now);
    let pin_hover = state.hover(Control::Pin, now);
    let pin_ink = hot_alpha(state, Control::Pin, now) * alpha;
    let pin = icon_button(
        layout,
        (fw - (MARGIN + BUTTON * 2.0 + 8.0) * render_scale, y),
        Control::Pin,
        Some(rgba(
            mix(CREAM, ORANGE, pinned),
            0.10 * alpha * pinned.max(pin_hover),
        )),
        &[
            (Icon::Pin, rgba(CREAM, pin_ink * (1.0 - pinned))),
            (Icon::Pin, rgba(ORANGE, pin_ink * pinned)),
        ],
    );
    place(panels, hits, pin);

    // Fullscreen remains the right-most control, where video players put it.
    let full = state.transitions.fullscreen.value(now);
    let full_ink = hot_alpha(state, Control::Fullscreen, now) * alpha;
    let fullscreen = icon_button(
        layout,
        (fw - (MARGIN + BUTTON) * render_scale, y),
        Control::Fullscreen,
        Some(rgba(
            CREAM,
            0.10 * alpha * state.hover(Control::Fullscreen, now),
        )),
        &[
            (Icon::ArrowsOut, rgba(CREAM, full_ink * (1.0 - full))),
            (Icon::ArrowsIn, rgba(CREAM, full_ink * full)),
        ],
    );
    place(panels, hits, fullscreen);
    if clickable {
        hits_out.append(hits);
    }
}

pub(super) fn transparent_composition() -> Option<gst_video::VideoOverlayComposition> {
    let pixmap = Pixmap::new(1, 1)?;
    let pixel = Panel {
        pixmap,
        x: 0.0,
        y: 0.0,
        render_w: 1.0,
        render_h: 1.0,
    }
    .into_rectangle()?;
    gst_video::VideoOverlayComposition::new([&pixel]).ok()
}

/// Wrap the rasterised clusters as something the sink can composite.
///
/// Two conversions matter. tiny-skia produces premultiplied alpha, which
/// GStreamer wants flagged explicitly or anti-aliased edges come out wrong.
/// And it lays pixels out as RGBA, whereas an overlay composition on a
/// little-endian machine must be BGRA - `GST_VIDEO_OVERLAY_COMPOSITION_FORMAT_RGB`
/// is an alias for it. Getting that wrong makes `new_raw` return NULL, which
/// aborts the process from inside a C callback with no usable message.
impl Panel {
    fn into_rectangle(self) -> Option<gst_video::VideoOverlayRectangle> {
        let (source_w, source_h) = (self.pixmap.width(), self.pixmap.height());
        // Round both destination edges rather than the origin and width
        // independently, or fractional scales can shift the far edge a pixel.
        let left = self.x.round() as i32;
        let top = self.y.round() as i32;
        let right = (self.x + self.render_w).round() as i32;
        let bottom = (self.y + self.render_h).round() as i32;
        let render_w = (right - left).max(1) as u32;
        let render_h = (bottom - top).max(1) as u32;
        let mut data = self.pixmap.take();
        for pixel in data.as_chunks_mut::<4>().0 {
            pixel.swap(0, 2);
        }

        let mut buffer = gst::Buffer::from_mut_slice(data);
        {
            let buffer = buffer.get_mut()?;
            gst_video::VideoMeta::add(
                buffer,
                gst_video::VideoFrameFlags::empty(),
                gst_video::VideoFormat::Bgra,
                source_w,
                source_h,
            )
            .ok()?;
        }

        Some(gst_video::VideoOverlayRectangle::new_raw(
            &buffer,
            left,
            top,
            render_w,
            render_h,
            gst_video::VideoOverlayFormatFlags::PREMULTIPLIED_ALPHA,
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::connection::{ConnectionEvent, ConnectionTracker};
    use crate::overlay::{FADE_IN, FADE_OUT, HIDE_AFTER};
    use std::sync::Arc;
    use std::time::Instant;

    fn populated_state() -> OverlayState {
        let mut state =
            OverlayState::new(crate::window::PlaybackProfile::FriendViewer { cascade: 0 });
        state.video = (1920, 1080);
        state.client = (1280, 720);
        state.fps = Some(59.94);
        state.bitrate_kbps = Some(18_000);
        state.host = Some("A friend".into());
        state.viewers = Some(3);
        state
    }

    #[test]
    fn hidden_cache_hits_do_not_build_labels() {
        // Hidden playback used to format both populated labels on every frame.
        // The status cluster stays on screen while hidden, so hold its breath
        // in one bucket: this measures the cache, not the breathing.
        gst::init().unwrap();
        let mut state = populated_state();
        state.born = Instant::now();
        let first = render(&mut state).unwrap();
        let labels = super::super::LABEL_BUILDS.get();
        let rasters = SVG_RASTERS.get();
        for _ in 0..600 {
            state.born = Instant::now();
            assert_eq!(render(&mut state).unwrap().seqnum(), first.seqnum());
        }
        assert_eq!(super::super::LABEL_BUILDS.get() - labels, 0);
        assert_eq!(SVG_RASTERS.get() - rasters, 0);
    }

    #[test]
    fn co_viewer_chip_and_profile_action_stay_inside_dpi_scaled_picture() {
        use orange_signal::{WatchProfile, WatchRoster};

        gst::init().unwrap();
        let mut state = populated_state();
        state.pinned = true;
        state.set_watch_roster(Some(WatchRoster {
            others: vec![
                Some(WatchProfile {
                    name: "Ana".into(),
                    avatar: Some("/".repeat(3072).into()),
                }),
                None,
                Some(WatchProfile {
                    name: "Jo├úo".into(),
                    avatar: None,
                }),
                None,
            ],
            can_share_profile: true,
            sharing_profile: false,
            host_portrait: None,
            host_portrait_large: None,
        }));
        assert!(state.watch_avatars[0].is_some());
        for dpi in [1.0, 1.5, 2.0] {
            state.dpi = dpi;
            // Geometry, not motion: let the list open and close at once.
            state.animations_enabled = false;
            let collapsed = render(&mut state).unwrap();
            let hit = |control: Control, state: &OverlayState| {
                *state
                    .hits
                    .iter()
                    .find(|hit| hit.control == control)
                    .unwrap()
            };
            let close = hit(Control::Close, &state);
            let chip = hit(Control::WatchRoster, &state);
            assert!(chip.y > close.y + close.h);
            assert!((chip.x + chip.w - close.x - close.w).abs() < 0.1);
            assert!((chip.h / state.scale() - 34.0).abs() < 0.1);
            state.on_click(chip.x + chip.w / 2.0, chip.y + chip.h / 2.0);
            let expanded = render(&mut state).unwrap();
            assert_eq!(expanded.n_rectangles(), collapsed.n_rectangles() + 1);
            let consent = hit(Control::ShareViewerProfile, &state);
            let fullscreen = hit(Control::Fullscreen, &state);
            assert!(consent.y + consent.h < fullscreen.y);
            let share = (consent.x + 1.0, consent.y + 1.0);
            assert_eq!(
                state.on_click(share.0, share.1),
                Some(super::super::Activation::ShareViewerProfile)
            );
            // While the request is queued, a second click is not accepted.
            assert_eq!(state.on_click(share.0, share.1), None);
            let mut roster = state.watch_roster.clone().unwrap();
            let enabled = !roster.sharing_profile;
            assert_eq!(state.take_share_viewer_profile_request(), Some(enabled));
            // After forwarding, the action can be retried if no reply arrives.
            assert_eq!(
                state.on_click(share.0, share.1),
                Some(super::super::Activation::ShareViewerProfile)
            );
            assert_eq!(state.take_share_viewer_profile_request(), Some(enabled));
            roster.sharing_profile = enabled;
            state.set_watch_roster(Some(roster));
            state.on_click(chip.x + 1.0, chip.y + 1.0);
        }

        state.client = (260, 145);
        state.dpi = 2.0;
        state.toggle_watch_roster();
        render(&mut state).unwrap();
        assert!(state.hits.iter().all(|hit| !hit.control.is_roster()));
    }

    #[test]
    fn expanded_cache_hits_do_not_build_labels() {
        // A genuinely expanded chip should reuse its composition, not just
        // avoid work because the label is absent from the collapsed design.
        gst::init().unwrap();
        let mut state = populated_state();
        state.pinned = true;
        state.hot = Some(Control::Stats);
        // The expansion itself animates; settle it so this measures reuse.
        state.animations_enabled = false;
        state.born = Instant::now();
        let first = render(&mut state).unwrap();
        let labels = super::super::LABEL_BUILDS.get();
        for _ in 0..600 {
            // Keep the pulse at the start of its lowest quantized bucket.
            state.born = Instant::now();
            assert_eq!(render(&mut state).unwrap().seqnum(), first.seqnum());
        }
        assert_eq!(super::super::LABEL_BUILDS.get() - labels, 0);
    }

    #[test]
    fn collapsed_status_does_not_build_unused_receive_labels() {
        // Even a raster miss used to prepare receive text for the dot-only
        // viewer chip and for the monitor chip whose only label is LIVE.
        gst::init().unwrap();
        for profile in [
            crate::window::PlaybackProfile::FriendViewer { cascade: 0 },
            crate::window::PlaybackProfile::LiveMonitor,
        ] {
            let mut state = populated_state();
            state.profile = profile;
            state.pinned = true;
            let labels = super::super::LABEL_BUILDS.get();
            render(&mut state).unwrap();
            assert_eq!(super::super::LABEL_BUILDS.get() - labels, 0);
        }
    }

    #[test]
    fn changing_icon_alpha_reuses_the_same_svg_raster() {
        // Fade alpha and hover opacity are not new artwork. Count the real
        // resvg work, rather than just asserting that two keys compare equal.
        let rasters = SVG_RASTERS.get();
        for step in 1..=100 {
            let mut pixmap = Pixmap::new(24, 24).unwrap();
            draw_svg_icon(
                &mut pixmap,
                2.0,
                2.0,
                20.0,
                Icon::Close,
                rgba(CREAM, step as f32 / 100.0),
            );
            assert!(pixmap.pixels().iter().any(|pixel| pixel.alpha() > 0));
        }
        assert_eq!(SVG_RASTERS.get() - rasters, 1);
    }

    #[test]
    fn live_pulse_redraws_reuse_every_rectangle_but_the_status_chip() {
        // The pulsing dot invalidates the composition, but only the chip it
        // sits in is new artwork. Each breath step used to repaint all four
        // controls and the co-viewer chip as well, and hand D3D11 a new
        // texture for each of them.
        use orange_signal::{WatchProfile, WatchRoster};

        gst::init().unwrap();
        let mut state = populated_state();
        state.pinned = true;
        state.set_watch_roster(Some(WatchRoster {
            others: vec![Some(WatchProfile {
                name: "Ana".into(),
                avatar: None,
            })],
            can_share_profile: true,
            sharing_profile: false,
            host_portrait: None,
            host_portrait_large: None,
        }));
        state.born = Instant::now();
        let initial = render(&mut state).unwrap();
        let status = state.cache.as_ref().unwrap().status.unwrap();
        let mut previous: Vec<_> = initial.iter().map(|rect| rect.seqnum()).collect();
        let rasters = SVG_RASTERS.get();
        for step in 0..20 {
            state.born = Instant::now()
                - if step % 2 == 0 {
                    super::super::BREATH / 4
                } else {
                    std::time::Duration::ZERO
                };
            let composition = render(&mut state).unwrap();
            let next: Vec<_> = composition.iter().map(|rect| rect.seqnum()).collect();
            assert_eq!(next.len(), previous.len());
            for (index, (before, after)) in previous.iter().zip(&next).enumerate() {
                assert_eq!(before == after, index != status, "rectangle {index}");
            }
            previous = next;
        }
        assert_eq!(SVG_RASTERS.get() - rasters, 0);
    }

    #[test]
    fn a_breathing_status_chip_matches_a_full_repaint() {
        // The breath swaps one rectangle into the previous composition. That
        // must produce exactly what painting everything again would, for the
        // expanded viewer chip and for the live monitor's always-on badge,
        // including while its other controls are hidden.
        gst::init().unwrap();
        let contents = |composition: &gst_video::VideoOverlayComposition| {
            composition
                .iter()
                .map(|rect| {
                    let buffer = rect.pixels_unscaled_raw(rect.flags());
                    let pixels = buffer.map_readable().unwrap().as_slice().to_vec();
                    (rect.render_rectangle(), pixels)
                })
                .collect::<Vec<_>>()
        };
        let hits = |state: &OverlayState| {
            state
                .hits
                .iter()
                .map(|hit| (hit.control, hit.x, hit.y, hit.w, hit.h))
                .collect::<Vec<_>>()
        };
        for (profile, pinned) in [
            (
                crate::window::PlaybackProfile::FriendViewer { cascade: 0 },
                true,
            ),
            (crate::window::PlaybackProfile::LiveMonitor, true),
            (crate::window::PlaybackProfile::LiveMonitor, false),
        ] {
            let mut state = populated_state();
            state.profile = profile;
            state.pinned = pinned;
            state.hot = Some(Control::Stats);
            // A fixed breath, so both paths draw the same dot however slowly
            // the test machine runs between the two renders.
            state.animations_enabled = false;
            let resting = render(&mut state).unwrap();
            let status = state.cache.as_ref().unwrap().status.unwrap();
            // Pretend the breath moved on since the last frame.
            state.cache.as_mut().unwrap().pulse = u32::MAX;
            let spliced = render(&mut state).unwrap();
            for (index, (before, after)) in resting.iter().zip(spliced.iter()).enumerate() {
                assert_eq!(before.seqnum() == after.seqnum(), index != status);
            }
            let spliced_hits = hits(&state);
            state.cache = None;
            let full = render(&mut state).unwrap();
            assert!(contents(&spliced) == contents(&full), "{profile:?}");
            assert_eq!(spliced_hits, hits(&state));
        }
    }

    #[test]
    fn the_status_cluster_stays_on_screen_dimmed_when_the_controls_hide() {
        // LIVE and the viewer count used to vanish with the controls. They
        // stay, at a low opacity that rises with the controls and drops a
        // little further when the window is not active.
        use super::super::{STATUS_IDLE, STATUS_IDLE_UNFOCUSED};
        gst::init().unwrap();
        let mut state = populated_state();
        state.animations_enabled = false;
        let strongest = |state: &OverlayState, composition: &gst_video::VideoOverlayComposition| {
            let index = state.cache.as_ref().unwrap().status.unwrap();
            let rect = composition.rectangle(index as u32).unwrap();
            let buffer = rect.pixels_unscaled_raw(rect.flags());
            let map = buffer.map_readable().unwrap();
            map.as_slice()
                .as_chunks::<4>()
                .0
                .iter()
                .map(|p| p[3])
                .max()
                .unwrap()
        };
        let hidden = render(&mut state).unwrap();
        assert_eq!(hidden.n_rectangles(), 1, "only the status cluster remains");
        assert!(state.hits.iter().any(|hit| hit.control == Control::Stats));
        let now = Instant::now();
        assert!((state.status_alpha(state.opacity(), now) - STATUS_IDLE).abs() < 1e-6);
        let dim = strongest(&state, &hidden);
        assert!(dim > 40, "the dimmed cluster must stay readable");

        state.set_focused(false);
        let unfocused = render(&mut state).unwrap();
        assert!((state.status_alpha(0.0, now) - STATUS_IDLE_UNFOCUSED).abs() < 1e-6);
        assert!(strongest(&state, &unfocused) < dim);

        state.set_focused(true);
        state.pinned = true;
        let shown = render(&mut state).unwrap();
        assert_eq!(state.status_alpha(state.opacity(), now), 1.0);
        assert!(strongest(&state, &shown) > dim);
    }

    #[test]
    fn edge_vignette_shades_every_edge_neutrally_and_fades_with_the_controls() {
        // Orange corner scrims read as stains. The shade is now near-black,
        // reaches along every edge, is deepest top and bottom where the
        // controls sit, and leaves with them.
        gst::init().unwrap();
        let mut state = populated_state();
        state.video = (3840, 2160);
        state.client = (1200, 950); // letterboxed at 150% scaling
        state.dpi = 1.5;
        state.pinned = true;
        let vignette = |state: &mut OverlayState| {
            let composition = render(state).unwrap();
            let (fw, fh) = (3840, 2160);
            composition
                .iter()
                .filter(|rect| {
                    let (x, y, w, h) = rect.render_rectangle();
                    (w == fw && (y == 0 || y as u32 + h == fh))
                        || (h == fh && (x == 0 || x as u32 + w == fw))
                })
                .collect::<Vec<_>>()
        };
        let peak = |rect: &gst_video::VideoOverlayRectangle| {
            let buffer = rect.pixels_unscaled_raw(rect.flags());
            let map = buffer.map_readable().unwrap();
            assert!(
                map.len() <= 1024,
                "vignette texture grew with the source resolution"
            );
            let pixels = map.as_slice().as_chunks::<4>().0.to_vec();
            assert!(pixels.iter().any(|pixel| pixel[3] == 0), "visible seam");
            for pixel in &pixels {
                // BGRA, premultiplied: no channel may carry a tint.
                assert!(pixel[0] <= 8 && pixel[1] <= 8 && pixel[2] <= 8);
            }
            pixels.iter().map(|pixel| pixel[3]).max().unwrap()
        };
        let shown = vignette(&mut state);
        assert_eq!(shown.len(), 4);
        let strongest: Vec<_> = shown.iter().map(peak).collect();
        // Top and bottom bands are stronger than the side bands.
        assert!(strongest[0] > strongest[2] && strongest[1] > strongest[3]);

        state.pinned = false;
        state.fade_in_at = Instant::now() - FADE_IN;
        state.shown_at = Instant::now() - HIDE_AFTER - FADE_OUT / 3;
        let fading = vignette(&mut state);
        assert_eq!(fading.len(), 4);
        assert!(peak(&fading[0]) < strongest[0]);
        state.shown_at -= FADE_OUT;
        assert!(vignette(&mut state).is_empty());

        state.pinned = true;
        state.vignette = Vignette::Off;
        assert!(vignette(&mut state).is_empty());
    }

    #[test]
    fn icon_artwork_rgb_and_raster_dimensions_are_distinct_cache_inputs() {
        // Color must distinguish close-hover danger ink; ceil dimensions must
        // distinguish DPI without treating placement or fractional size as art.
        ICON_CACHE.with_borrow_mut(|cache| *cache = IconCache::default());
        let rasters = SVG_RASTERS.get();
        let mut pixmap = Pixmap::new(64, 64).unwrap();
        for (icon, size, rgb) in [
            (Icon::Close, 19.1, CREAM),
            (Icon::Close, 19.9, CREAM),
            (Icon::Close, 19.1, DANGER),
            (Icon::Close, 38.0, CREAM),
            (Icon::ArrowsIn, 19.1, CREAM),
            (Icon::ArrowsOut, 19.1, CREAM),
        ] {
            draw_svg_icon(&mut pixmap, 1.6, 2.4, size, icon, rgba(rgb, 0.85));
        }
        assert_eq!(SVG_RASTERS.get() - rasters, 5);
    }

    #[test]
    fn icon_cache_evicts_old_dimensions_and_limits_retained_bytes() {
        // Repeated DPI changes must not accumulate a raster for every size;
        // a count bound alone also permits several enormous retained images.
        ICON_CACHE.with_borrow_mut(|cache| *cache = IconCache::default());
        let mut pixmap = Pixmap::new(2, 2).unwrap();
        for dimension in 19..90 {
            draw_svg_icon(
                &mut pixmap,
                0.0,
                0.0,
                dimension as f32,
                Icon::Close,
                rgba(CREAM, 1.0),
            );
            ICON_CACHE.with_borrow(|cache| {
                assert!(cache.entries.len() <= MAX_ICON_RASTERS);
                assert!(cache.bytes <= MAX_ICON_BYTES);
            });
        }
        let rasters = SVG_RASTERS.get();
        draw_svg_icon(&mut pixmap, 0.0, 0.0, 19.0, Icon::Close, rgba(CREAM, 1.0));
        assert_eq!(
            SVG_RASTERS.get() - rasters,
            1,
            "the oldest dimension should have been evicted"
        );

        for dimension in [300.0, 301.0, 302.0, 600.0] {
            let retained = ICON_CACHE.with_borrow(|cache| cache.bytes);
            draw_svg_icon(
                &mut pixmap,
                0.0,
                0.0,
                dimension,
                Icon::Close,
                rgba(CREAM, 1.0),
            );
            ICON_CACHE.with_borrow(|cache| {
                assert!(cache.bytes <= MAX_ICON_BYTES);
                assert_eq!(
                    cache.bytes,
                    cache
                        .entries
                        .iter()
                        .map(|(_, icon)| icon.data().len())
                        .sum::<usize>()
                );
                if dimension == 600.0 {
                    assert_eq!(
                        cache.bytes, retained,
                        "oversized art should bypass the cache"
                    );
                }
            });
        }
    }

    fn legacy_icon(size: f32, icon: Icon, color: Color) -> Pixmap {
        // Reference the pre-cache SVG fill-opacity path, not the new raster
        // helper, to catch premultiplication or draw-time opacity mistakes.
        let dimension = size.ceil().max(1.0) as u32;
        let byte = |c: f32| (c * 255.0).round().clamp(0.0, 255.0) as u8;
        let svg = format!(
            r##"<svg xmlns="http://www.w3.org/2000/svg" width="{dimension}" height="{dimension}" viewBox="0 0 256 256" fill="#{:02x}{:02x}{:02x}" fill-opacity="{}"><path d="{}"/></svg>"##,
            byte(color.red()),
            byte(color.green()),
            byte(color.blue()),
            color.alpha(),
            icon.path()
        );
        let tree = resvg::usvg::Tree::from_str(&svg, &resvg::usvg::Options::default()).unwrap();
        let mut pixmap = Pixmap::new(dimension, dimension).unwrap();
        resvg::render(&tree, Transform::identity(), &mut pixmap.as_mut());
        pixmap
    }

    #[test]
    fn cached_icons_preserve_dpi_tint_and_faded_premultiplied_pixels() {
        // Applying alpha twice darkens edges; omitting it makes icons outlive
        // their fading panels. Allow only the 8-bit rounding of late opacity.
        for icon in [
            Icon::SpeakerNone,
            Icon::SpeakerLow,
            Icon::SpeakerHigh,
            Icon::SpeakerSlash,
            Icon::Close,
            Icon::ArrowsOut,
            Icon::ArrowsIn,
        ] {
            for size in [19.0, 23.75, 38.0, 57.0] {
                for (rgb, alpha) in [
                    (CREAM, 1.0),
                    (CREAM, 0.85),
                    (CREAM, 0.41),
                    (DANGER, 1.0),
                    (DANGER, 0.41),
                    (CREAM, 0.0),
                ] {
                    let color = rgba(rgb, alpha);
                    let original = legacy_icon(size, icon, color);
                    let mut expected = Pixmap::new(64, 64).unwrap();
                    expected.fill(rgba(PANEL, 1.0));
                    let mut actual = expected.clone();
                    expected.draw_pixmap(
                        2,
                        2,
                        original.as_ref(),
                        &PixmapPaint::default(),
                        Transform::identity(),
                        None,
                    );
                    draw_svg_icon(&mut actual, 2.3, 1.6, size, icon, color);
                    let max_delta = actual
                        .data()
                        .iter()
                        .zip(expected.data())
                        .map(|(a, b)| a.abs_diff(*b))
                        .max()
                        .unwrap();
                    assert!(
                        max_delta <= if alpha == 1.0 || alpha == 0.0 { 0 } else { 2 },
                        "size={size}, alpha={alpha}, max_delta={max_delta}"
                    );
                }
            }
        }
    }

    #[test]
    fn cached_speaker_artwork_keeps_muted_zero_low_and_high_distinct() {
        // A key based on only muted/unmuted would reuse the wrong volume
        // glyph, particularly at the silent-cone and half-volume boundaries.
        for (muted, level, expected) in [
            (true, 0.8, Icon::SpeakerSlash),
            (false, 0.0, Icon::SpeakerNone),
            (false, 0.49, Icon::SpeakerLow),
            (false, 0.5, Icon::SpeakerHigh),
        ] {
            let mut actual = Pixmap::new(38, 38).unwrap();
            speaker(&mut actual, 0.0, 0.0, 38.0, muted, level, rgba(CREAM, 1.0));
            assert_eq!(
                actual.data(),
                legacy_icon(38.0, expected, rgba(CREAM, 1.0)).data()
            );
        }
    }

    #[test]
    fn narrow_audio_layout_reserves_room_for_a_useful_slider() {
        assert_eq!(audio_track_width(480.0), 110.0);
        assert_eq!(audio_track_width(152.0), 51.0);
    }

    #[test]
    fn closed_audio_control_has_no_invisible_slider_hit_region() {
        assert_eq!(audio_gap_width(false, 12.0, 110.0, 152.0), 36.0);
        assert_eq!(audio_gap_width(true, 12.0, 51.0, 152.0), 76.0);
    }

    #[test]
    fn faded_controls_keep_their_hit_geometry() {
        gst::init().unwrap();
        let mut state =
            OverlayState::new(crate::window::PlaybackProfile::FriendViewer { cascade: 0 });
        state.video = (1920, 1080);
        state.client = (1280, 720);
        state.pinned = true;
        render(&mut state).unwrap();
        assert!(!state.hits.is_empty());

        state.pinned = false;
        state.shown_at = Instant::now() - HIDE_AFTER * 2;
        render(&mut state).unwrap();

        assert!(!state.hits.is_empty());
    }

    /// Stream shapes the viewer meets: common resolutions of one aspect, the
    /// square, ultrawide, 16:10 and 4:3 cases, and two whose pixels are not
    /// square (a GPU-scaled ultrawide sent as 1920x1080 at 4:3 pixels, and
    /// PAL 4:3 sent as 720x576), given as (encoded size, display size).
    const STREAMS: [((u32, u32), (u32, u32)); 11] = [
        ((1280, 720), (1280, 720)),
        ((1920, 1080), (1920, 1080)),
        ((2560, 1440), (2560, 1440)),
        ((3840, 2160), (3840, 2160)),
        ((1080, 1080), (1080, 1080)),
        ((3440, 1440), (3440, 1440)),
        ((2560, 1080), (2560, 1080)),
        ((1920, 1200), (1920, 1200)),
        ((1600, 1200), (1600, 1200)),
        ((1920, 1080), (2560, 1080)),
        ((720, 576), (768, 576)),
    ];

    /// Rendered layout for one stream in one window, with every control's
    /// rectangle in window pixels.
    struct Placed {
        state: OverlayState,
        composition: gst_video::VideoOverlayComposition,
        visible: (f32, f32, f32, f32),
        fit: f32,
        ui: f32,
        controls: Vec<(Control, (f32, f32, f32, f32))>,
    }

    fn place_in_window(
        (video, display): ((u32, u32), (u32, u32)),
        window: (u32, u32),
        dpi: f32,
    ) -> Placed {
        use orange_signal::{WatchProfile, WatchRoster};
        let mut state = populated_state();
        state.video = video;
        state.display = Some(display);
        state.client = window;
        state.dpi = dpi;
        state.pinned = true;
        state.animations_enabled = false;
        state.set_watch_roster(Some(WatchRoster {
            others: vec![Some(WatchProfile {
                name: "Ana".into(),
                avatar: None,
            })],
            can_share_profile: true,
            sharing_profile: false,
            host_portrait: None,
            host_portrait_large: None,
        }));
        let composition = render(&mut state).unwrap();
        let (dw, dh) = (display.0 as f32, display.1 as f32);
        let fit = (window.0 as f32 / dw).min(window.1 as f32 / dh);
        let (ox, oy) = (
            (window.0 as f32 - dw * fit) / 2.0,
            (window.1 as f32 - dh * fit) / 2.0,
        );
        let controls = state
            .hits
            .iter()
            .filter(|hit| hit.control != Control::AudioGap)
            .map(|hit| {
                (
                    hit.control,
                    (hit.x * fit + ox, hit.y * fit + oy, hit.w * fit, hit.h * fit),
                )
            })
            .collect();
        let ui = state.ui_scale();
        Placed {
            state,
            composition,
            visible: (ox, oy, dw * fit, dh * fit),
            fit,
            ui,
            controls,
        }
    }

    impl Placed {
        fn rect(&self, control: Control) -> Option<(f32, f32, f32, f32)> {
            self.controls
                .iter()
                .find(|(c, _)| *c == control)
                .map(|(_, r)| *r)
        }

        /// Distance from the visible picture's nearest edges, in logical
        /// overlay units: what the layout promises to keep constant.
        fn anchoring(&self, control: Control) -> Option<(f32, f32, f32, f32)> {
            let (x, y, w, h) = self.rect(control)?;
            let (vx, vy, vw, vh) = self.visible;
            let left = x - vx;
            let right = vx + vw - (x + w);
            let top = y - vy;
            let bottom = vy + vh - (y + h);
            let horizontal = if left < right { left } else { -right };
            let vertical = if top < bottom { top } else { -bottom };
            Some((
                horizontal / self.ui,
                vertical / self.ui,
                w / self.ui,
                h / self.ui,
            ))
        }
    }

    #[test]
    fn controls_keep_one_on_screen_size_and_place_whatever_the_stream() {
        // The same viewer window on the same monitor must show the same
        // controls, the same size and the same distance from the picture's
        // edges, whatever resolution, aspect or pixel shape is streamed; and
        // every control must sit inside the visible picture (the only area
        // the sink composites the overlay into) and take its own clicks.
        gst::init().unwrap();
        let mut roomy_pill: Option<f32> = None;
        let anchored = [
            Control::Close,
            Control::Mute,
            Control::Pin,
            Control::Fullscreen,
        ];
        for window in [
            (640, 360),
            (960, 540),
            (1280, 720),
            (1920, 1200),
            (3840, 2160),
        ] {
            for dpi in [1.0_f32, 1.25, 1.5, 2.0] {
                let placed: Vec<_> = STREAMS
                    .iter()
                    .map(|stream| place_in_window(*stream, window, dpi))
                    .collect();
                let reference = &placed[1];
                for (stream, layout) in STREAMS.iter().zip(&placed) {
                    let case = format!("window {window:?} at {dpi}x, stream {stream:?}");
                    let (vx, vy, vw, vh) = layout.visible;
                    // Size comes from the display and the visible picture
                    // only, and never shrinks below readable.
                    let base = dpi * crate::overlay::OVERLAY_SCALE;
                    assert!(
                        layout.ui <= base + 1e-4 && layout.ui >= base * 0.62 - 1e-4,
                        "{case}"
                    );
                    for (control, (x, y, w, h)) in &layout.controls {
                        assert!(
                            *x >= vx - 0.01
                                && *y >= vy - 0.01
                                && x + w <= vx + vw + 0.01
                                && y + h <= vy + vh + 0.01,
                            "{case}: {control:?} leaves the picture"
                        );
                        // Clicking its centre (mapped back as native input
                        // is) lands on that control.
                        let centre = (
                            (x + w / 2.0 - vx) / layout.fit,
                            (y + h / 2.0 - vy) / layout.fit,
                        );
                        let hit = layout.state.hit_at(centre.0, centre.1, true).unwrap();
                        assert_eq!(hit.control, *control, "{case}");
                    }
                    for control in anchored {
                        let ours = layout.anchoring(control).unwrap();
                        let theirs = reference.anchoring(control).unwrap();
                        for (a, b) in [
                            (ours.0, theirs.0),
                            (ours.1, theirs.1),
                            (ours.2, theirs.2),
                            (ours.3, theirs.3),
                        ] {
                            assert!(
                                (a - b).abs() < 1e-3,
                                "{case}: {control:?} {ours:?} vs {theirs:?}"
                            );
                        }
                    }
                    // The status pill keeps its corner and height, and is never
                    // squeezed narrower than its contents, even for a square
                    // stream in a small window on a 200% display.
                    let full = roomy_pill.get_or_insert_with(|| {
                        let roomy = place_in_window(STREAMS[1], (1920, 1080), 1.0);
                        roomy.rect(Control::Stats).unwrap().2 / roomy.ui
                    });
                    let pill = layout.rect(Control::Stats).unwrap().2 / layout.ui;
                    assert!((pill - *full).abs() < 0.01, "{case}: pill {pill} of {full}");
                    let ours = layout.anchoring(Control::Stats).unwrap();
                    let theirs = reference.anchoring(Control::Stats).unwrap();
                    assert!(
                        (ours.0 - theirs.0).abs() < 1e-3 && (ours.1 - theirs.1).abs() < 1e-3,
                        "{case}"
                    );
                    assert!((ours.3 - theirs.3).abs() < 1e-3, "{case}");
                    // The same visible picture means the very same pixels.
                    if layout.visible == reference.visible {
                        for control in anchored.iter().chain([&Control::Stats]) {
                            let (a, b) = (
                                layout.rect(*control).unwrap(),
                                reference.rect(*control).unwrap(),
                            );
                            assert!(
                                (a.0 - b.0).abs() < 0.01
                                    && (a.1 - b.1).abs() < 0.01
                                    && (a.2 - b.2).abs() < 0.01
                                    && (a.3 - b.3).abs() < 0.01,
                                "{case}: {control:?} {a:?} vs {b:?}"
                            );
                        }
                    }
                    // What is drawn is where it is hit: the close button's
                    // texture lands on its hit rectangle, give or take the
                    // whole display pixel the sink positions it by and the
                    // whole window pixel its texture is rounded up to.
                    let close = layout
                        .state
                        .hits
                        .iter()
                        .find(|hit| hit.control == Control::Close)
                        .unwrap();
                    assert!(
                        layout.composition.iter().any(|rect| {
                            let (x, y, w, h) = rect.render_rectangle();
                            (x as f32 - close.x).abs() <= 1.0
                                && (y as f32 - close.y).abs() <= 1.0
                                && (w as f32 - close.w).abs() <= 1.0 + 1.0 / layout.fit
                                && (h as f32 - close.h).abs() <= 1.0 + 1.0 / layout.fit
                        }),
                        "{case}: no drawn close button at its hit rectangle"
                    );
                }
            }
        }
    }

    #[test]
    fn the_overlay_is_a_fifth_larger_and_shrinks_only_for_a_cramped_picture() {
        // Viewers asked for bigger controls. At 100% a 40px button is now
        // about 49px; a picture too small for the layout eases it down, but
        // never below readable, and never because of the stream itself.
        gst::init().unwrap();
        let roomy = place_in_window(STREAMS[1], (1280, 720), 1.0);
        let (_, _, w, h) = roomy.rect(Control::Close).unwrap();
        assert!((w - 40.0 * crate::overlay::OVERLAY_SCALE).abs() < 0.01 && (w - h).abs() < 0.01);
        assert!((48.0..=50.0).contains(&w));
        let cramped = place_in_window(STREAMS[1], (640, 360), 2.0);
        let (_, _, w, _) = cramped.rect(Control::Close).unwrap();
        assert!((40.0 * 2.0 * 0.62 * 1.2..40.0 * 2.0 * crate::overlay::OVERLAY_SCALE).contains(&w));
        // The pill's contents are not clipped in the cramped picture: it is
        // as wide, in its own units, as in a roomy one.
        let (x, _, pill, _) = cramped.rect(Control::Stats).unwrap();
        let (close_x, _, _, _) = cramped.rect(Control::Close).unwrap();
        assert!(x + pill < close_x);
        let roomy_pill = roomy.rect(Control::Stats).unwrap().2 / roomy.ui;
        assert!((pill / cramped.ui - roomy_pill).abs() < 0.01);
    }

    #[test]
    fn the_joining_close_button_is_where_the_overlay_close_button_will_be() {
        // The native surface is replaced by video under the pointer; its
        // close button must not jump when the overlay's takes over.
        gst::init().unwrap();
        for window in [(640, 360), (1280, 720), (1920, 1080)] {
            for dpi in [1.0_f32, 1.5, 2.0] {
                let layout = place_in_window(STREAMS[1], window, dpi);
                let (x, y, w, h) = layout.rect(Control::Close).unwrap();
                let inside = |px: f32, py: f32| {
                    crate::window::connection_surface::close_hit_test_for_tests(
                        px, py, window.0, window.1, dpi,
                    )
                };
                assert!(
                    inside(x + 1.0, y + 1.0) && inside(x + w - 1.0, y + h - 1.0),
                    "{window:?} {dpi}"
                );
                assert!(
                    !inside(x - 2.0, y + h / 2.0) && !inside(x + w / 2.0, y + h + 2.0),
                    "{window:?} {dpi}"
                );
            }
        }
    }
    #[test]
    fn a_picture_shown_at_its_own_size_never_resamples_the_controls() {
        // Textures are whole pixels but were placed at the fractional size
        // they were rounded up from, so the sink squeezed each by up to a
        // pixel and blurred its text even at one to one.
        gst::init().unwrap();
        for size in [(1280, 720), (1920, 1080), (2560, 1440)] {
            for dpi in [1.0, 1.25, 1.5, 2.0] {
                let mut layout = place_in_window((size, size), size, dpi);
                layout.state.vignette = Vignette::Off;
                layout.state.hot = Some(Control::Stats);
                layout.state.watch_roster_open = true;
                let composition = render(&mut layout.state).unwrap();
                assert!(composition.n_rectangles() >= 6);
                for rect in composition.iter() {
                    let (_, _, w, h) = rect.render_rectangle();
                    let buffer = rect.pixels_unscaled_raw(rect.flags());
                    let meta = buffer.meta::<gst_video::VideoMeta>().unwrap();
                    assert_eq!((w, h), (meta.width(), meta.height()), "{size:?} {dpi}");
                }
            }
        }
    }

    #[test]
    fn a_long_host_name_is_shortened_before_it_reaches_the_close_button() {
        // The expanded status was cut off mid-letter at the pill's edge.
        gst::init().unwrap();
        let mut state = populated_state();
        state.client = (480, 270);
        state.pinned = true;
        state.animations_enabled = false;
        state.hot = Some(Control::Stats);
        state.host = Some("An extraordinarily long display name that keeps going".into());
        render(&mut state).unwrap();
        let pill = *state
            .hits
            .iter()
            .find(|hit| hit.control == Control::Stats)
            .unwrap();
        // Ending on a whole letter leaves part of one unused; a pill at its
        // very limit is one whose text was cut to fit.
        let limit = status_max_width(1920.0 / state.scale());
        let width = pill.w / state.scale();
        assert!(
            width < limit - 0.1 && width > limit - 12.0,
            "{width} of {limit}"
        );
    }

    #[test]
    fn the_viewer_count_is_whole_or_absent_in_the_narrowest_window() {
        gst::init().unwrap();
        let pill = |client: (u32, u32), viewers: Option<usize>| {
            let mut state = populated_state();
            state.video = client;
            state.client = client;
            state.viewers = viewers;
            state.pinned = true;
            state.animations_enabled = false;
            render(&mut state).unwrap();
            let find = |control| {
                *state
                    .hits
                    .iter()
                    .find(|hit| hit.control == control)
                    .unwrap()
            };
            let (stats, close) = (find(Control::Stats), find(Control::Close));
            assert!(stats.x + stats.w < close.x);
            stats.w
        };
        // Too narrow: exactly the pill of a stream with no count to show.
        assert_eq!(pill((128, 228), Some(3)), pill((128, 228), None));
        assert!(pill((228, 128), Some(3)) > pill((228, 128), None));
    }

    #[test]
    fn live_status_expands_on_hover() {
        assert!(status_expanded(true));
        assert!(!status_expanded(false));
    }

    #[test]
    fn the_live_mark_is_the_lit_ring_and_radiates_only_while_animating() {
        // The dot became the brand's neon ring. It must read as a ring (a lit
        // tube around a clear centre) at every scaling, stay inside the pill
        // with its ripple, and hold still when animation effects are off.
        for scale in [1.0_f32, 1.5, 2.0] {
            let size = LIVE_MARK * scale;
            let side = ((STATUS_H + STATUS_SHADOW * 2.0) * scale).ceil() as u32;
            let centre = side as f32 / 2.0;
            let render = |beat: Option<f32>| {
                let mut pixmap = Pixmap::new(side, side).unwrap();
                live_mark(&mut pixmap, (centre, centre), size, beat, 1.0);
                pixmap
            };
            let lit = render(None);
            let at = |pixmap: &Pixmap, dx: f32| {
                pixmap.pixel((centre + dx) as u32, centre as u32).unwrap()
            };
            // On the tube, between its middle and outer edge.
            let ring = at(&lit, size * 0.41);
            assert!(ring.alpha() > 200 && ring.red() > 200, "{scale}: {ring:?}");
            assert!(
                at(&lit, 0.0).alpha() < 120,
                "{scale}: the centre stays clear"
            );
            // The edges of the texture stay clear: the ripple fits the pill.
            for beat in [0.0_f32, 0.25, 0.5, 0.75, 0.95] {
                let frame = render(Some(beat));
                assert_eq!(frame.pixel(0, 0).unwrap().alpha(), 0, "{scale} {beat}");
            }
            // Animating, frames across the beat differ; still, they do not.
            assert_ne!(render(Some(0.1)).data(), render(Some(0.6)).data());
            assert_eq!(render(None).data(), lit.data());
        }
    }

    #[test]
    fn live_monitor_keeps_all_control_hits_while_faded() {
        gst::init().unwrap();
        let mut state = OverlayState::new(crate::window::PlaybackProfile::LiveMonitor);
        state.video = (1406, 1541);
        state.client = (246, 270);
        state.pinned = true;
        render(&mut state).unwrap();
        assert!(state.hits.iter().any(|hit| hit.control == Control::Close));
        assert!(state.hits.iter().any(|hit| hit.control == Control::Mute));
        assert!(state.hits.iter().any(|hit| hit.control == Control::Pin));
        assert!(state
            .hits
            .iter()
            .any(|hit| hit.control == Control::Fullscreen));

        state.pinned = false;
        state.shown_at = Instant::now() - HIDE_AFTER * 2;
        render(&mut state).unwrap();

        assert!(state.hits.iter().any(|hit| hit.control == Control::Close));
        assert!(state.hits.iter().any(|hit| hit.control == Control::Mute));
        assert!(state.hits.iter().any(|hit| hit.control == Control::Pin));
        assert!(state
            .hits
            .iter()
            .any(|hit| hit.control == Control::Fullscreen));
    }

    #[test]
    fn status_width_stops_before_the_close_control() {
        assert_eq!(status_max_width(480.0), 396.0);
        assert_eq!(status_max_width(152.0), 68.0);
    }

    #[test]
    fn canonical_overlay_icons_render_visible_pixels() {
        for icon in [
            Icon::SpeakerNone,
            Icon::SpeakerLow,
            Icon::SpeakerHigh,
            Icon::SpeakerSlash,
            Icon::Close,
            Icon::Pin,
            Icon::ArrowsOut,
            Icon::ArrowsIn,
            Icon::Eye,
        ] {
            let mut pixmap = Pixmap::new(24, 24).unwrap();
            draw_svg_icon(&mut pixmap, 2.0, 2.0, 20.0, icon, rgba(CREAM, 1.0));
            assert!(pixmap
                .data()
                .as_chunks::<4>()
                .0
                .iter()
                .any(|pixel| pixel[3] > 0));
        }
    }

    #[test]
    fn native_surface_and_video_overlay_derive_connection_copy_from_one_tracker() {
        let connection = Arc::new(ConnectionTracker::default());
        let mut state = OverlayState::with_connection(
            crate::window::PlaybackProfile::FriendViewer { cascade: 0 },
            connection.clone(),
        );
        state.video = (1920, 1080);
        state.fps = Some(60.0);
        assert_eq!(state.quality_label(state.connection_stage()), "1080p60");

        connection.begin();
        connection.advance(ConnectionEvent::IceChecking);
        assert_eq!(
            state.quality_label(state.connection_stage()),
            "Finding a direct route"
        );
        assert_eq!(
            state.detail_label(state.connection_stage()).as_deref(),
            Some("ICE is checking available network paths")
        );

        connection.advance(ConnectionEvent::FirstVideoFrame);
        assert_eq!(state.quality_label(state.connection_stage()), "1080p60");
    }
}
