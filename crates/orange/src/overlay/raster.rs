use gstreamer as gst;
use gstreamer_video as gst_video;
use tiny_skia::{Color, FillRule, Paint, PathBuilder, Pixmap, PixmapPaint, Stroke, Transform};

use super::{Control, Hit, OverlayState};
use crate::connection::ConnectionStage;
use crate::text::{self, Weight};

mod roster;
mod vignette;

use vignette::Corner;
pub(super) use vignette::ScrimCache;
pub(crate) use vignette::VignetteTint;

// Design tokens, in logical pixels: what they measure on screen at 100%
// display scaling, whatever the stream resolution.
const MARGIN: f32 = 18.0;
const BUTTON: f32 = 40.0;
const ICON: f32 = 19.0;
const CHIP: f32 = 34.0;
const PAD: f32 = 13.0;
const TRACK: f32 = 110.0;
const LABEL: f32 = 13.0;
const CONTROL_RADIUS: f32 = 12.0;
/// The live dot. Small enough to read as an indicator rather than a button.
const DOT: f32 = 3.5;
/// Volume track height and knob radius. The knob is deliberately much bigger
/// than the track is tall: it is the part you aim at.
const TRACK_HEIGHT: f32 = 6.0;
const KNOB: f32 = 9.0;

// Lighter ink holds up over tinted video, including the active and danger
// glyphs, which used to sit on nearly opaque charcoal.
const CREAM: (f32, f32, f32) = (1.0, 0.965, 0.910);
const ORANGE: (f32, f32, f32) = (1.0, 0.55, 0.32);
const DANGER: (f32, f32, f32) = (1.0, 0.66, 0.61);

const ICON_SPEAKER_NONE: &str = "M155.51,24.81a8,8,0,0,0-8.42.88L77.25,80H32A16,16,0,0,0,16,96v64a16,16,0,0,0,16,16H77.25l69.84,54.31A8,8,0,0,0,160,224V32A8,8,0,0,0,155.51,24.81ZM32,96H72v64H32ZM144,207.64,88,164.09V91.91l56-43.55Z";
const ICON_SPEAKER_LOW: &str = "M155.51,24.81a8,8,0,0,0-8.42.88L77.25,80H32A16,16,0,0,0,16,96v64a16,16,0,0,0,16,16H77.25l69.84,54.31A8,8,0,0,0,160,224V32A8,8,0,0,0,155.51,24.81ZM32,96H72v64H32ZM144,207.64,88,164.09V91.91l56-43.55ZM208,128a39.93,39.93,0,0,1-10,26.46,8,8,0,0,1-12-10.58,24,24,0,0,0,0-31.72,8,8,0,1,1,12-10.58A40,40,0,0,1,208,128Z";
const ICON_SPEAKER_HIGH: &str = "M155.51,24.81a8,8,0,0,0-8.42.88L77.25,80H32A16,16,0,0,0,16,96v64a16,16,0,0,0,16,16H77.25l69.84,54.31A8,8,0,0,0,160,224V32A8,8,0,0,0,155.51,24.81ZM32,96H72v64H32ZM144,207.64,88,164.09V91.91l56-43.55Zm54-106.08a40,40,0,0,1,0,52.88,8,8,0,0,1-12-10.58,24,24,0,0,0,0-31.72,8,8,0,0,1,12-10.58ZM248,128a79.9,79.9,0,0,1-20.37,53.34,8,8,0,0,1-11.92-10.67,64,64,0,0,0,0-85.33,8,8,0,1,1,11.92-10.67A79.83,79.83,0,0,1,248,128Z";
const ICON_SPEAKER_SLASH: &str = "M53.92,34.62A8,8,0,1,0,42.08,45.38L73.55,80H32A16,16,0,0,0,16,96v64a16,16,0,0,0,16,16H77.25l69.84,54.31A8,8,0,0,0,160,224V175.09l42.08,46.29a8,8,0,1,0,11.84-10.76ZM32,96H72v64H32ZM144,207.64,88,164.09V95.89l56,61.6Zm42-63.77a24,24,0,0,0,0-31.72,8,8,0,1,1,12-10.57,40,40,0,0,1,0,52.88,8,8,0,0,1-12-10.59Zm-80.16-76a8,8,0,0,1,1.4-11.23l39.85-31A8,8,0,0,1,160,32v74.83a8,8,0,0,1-16,0V48.36l-26.94,21A8,8,0,0,1,105.84,67.91ZM248,128a79.9,79.9,0,0,1-20.37,53.34,8,8,0,0,1-11.92-10.67,64,64,0,0,0,0-85.33,8,8,0,1,1,11.92-10.67A79.83,79.83,0,0,1,248,128Z";
const ICON_X: &str = "M205.66,194.34a8,8,0,0,1-11.32,11.32L128,139.31,61.66,205.66a8,8,0,0,1-11.32-11.32L116.69,128,50.34,61.66A8,8,0,0,1,61.66,50.34L128,116.69l66.34-66.35a8,8,0,0,1,11.32,11.32L139.31,128Z";
const ICON_PIN: &str = "M216,104a8,8,0,0,1-8,8H176v32a8,8,0,0,1-8,8H136v72a8,8,0,0,1-16,0V152H88a8,8,0,0,1-8-8V112H48a8,8,0,0,1,0-16H80V48H64a8,8,0,0,1,0-16H192a8,8,0,0,1,0,16H176V96h32A8,8,0,0,1,216,104ZM96,136h64V48H96Z";
const ICON_ARROWS_OUT: &str = "M216,48V96a8,8,0,0,1-16,0V67.31l-42.34,42.35a8,8,0,0,1-11.32-11.32L188.69,56H160a8,8,0,0,1,0-16h48A8,8,0,0,1,216,48ZM98.34,146.34,56,188.69V160a8,8,0,0,0-16,0v48a8,8,0,0,0,8,8H96a8,8,0,0,0,0-16H67.31l42.35-42.34a8,8,0,0,0-11.32-11.32ZM208,152a8,8,0,0,0-8,8v28.69l-42.34-42.35a8,8,0,0,0-11.32,11.32L188.69,200H160a8,8,0,0,0,0,16h48a8,8,0,0,0,8-8V160A8,8,0,0,0,208,152ZM67.31,56H96a8,8,0,0,0,0-16H48a8,8,0,0,0-8,8V96a8,8,0,0,0,16,0V67.31l42.34,42.35a8,8,0,0,0,11.32-11.32Z";
const ICON_ARROWS_IN: &str = "M144,104V64a8,8,0,0,1,16,0V84.69l42.34-42.35a8,8,0,0,1,11.32,11.32L171.31,96H192a8,8,0,0,1,0,16H152A8,8,0,0,1,144,104Zm-40,40H64a8,8,0,0,0,0,16H84.69L42.34,202.34a8,8,0,0,0,11.32,11.32L96,171.31V192a8,8,0,0,0,16,0V152A8,8,0,0,0,104,144Zm67.31,16H192a8,8,0,0,0,0-16H152a8,8,0,0,0-8,8v40a8,8,0,0,0,16,0V171.31l42.34,42.35a8,8,0,0,0,11.32-11.32ZM104,56a8,8,0,0,0-8,8V84.69L53.66,42.34A8,8,0,0,0,42.34,53.66L84.69,96H64a8,8,0,0,0,0,16h40a8,8,0,0,0,8-8V64A8,8,0,0,0,104,56Z";

// --- painting ---------------------------------------------------------------

fn rgba(c: (f32, f32, f32), a: f32) -> Color {
    Color::from_rgba(c.0, c.1, c.2, a.clamp(0.0, 1.0)).unwrap_or(Color::TRANSPARENT)
}

fn rounded_rect(x: f32, y: f32, w: f32, h: f32, r: f32) -> Option<tiny_skia::Path> {
    let r = r.min(w / 2.0).min(h / 2.0);
    let mut pb = PathBuilder::new();
    pb.move_to(x + r, y);
    pb.line_to(x + w - r, y);
    pb.quad_to(x + w, y, x + w, y + r);
    pb.line_to(x + w, y + h - r);
    pb.quad_to(x + w, y + h, x + w - r, y + h);
    pb.line_to(x + r, y + h);
    pb.quad_to(x, y + h, x, y + h - r);
    pb.line_to(x, y + r);
    pb.quad_to(x, y, x + r, y);
    pb.close();
    pb.finish()
}

fn fill(pixmap: &mut Pixmap, path: &tiny_skia::Path, color: Color) {
    let mut paint = Paint::default();
    paint.set_color(color);
    paint.anti_alias = true;
    pixmap.fill_path(path, &paint, FillRule::Winding, Transform::identity(), None);
}

fn fill_round(pixmap: &mut Pixmap, x: f32, y: f32, w: f32, h: f32, r: f32, color: Color) {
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

fn status_text_origin(height: f32, gap: f32, scale: f32) -> f32 {
    (height + gap) * scale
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

/// The live dot's radius inside a status chip.
///
/// Proportional to the chip rather than fixed, because the two chips are
/// different heights - the host's live monitor is shorter than a viewer's -
/// and one radius looked heavy in one and lost in the other.
fn dot_radius(chip_height: f32) -> f32 {
    (chip_height * 0.12).clamp(3.0, DOT + 1.5)
}

/// A persistent live badge or a popover with multiple lines needs its own
/// backing. Ordinary controls share the edge scrim instead.
fn tinted_panel(pixmap: &mut Pixmap, w: f32, h: f32, r: f32, tint: VignetteTint, alpha: f32) {
    fill_round(
        pixmap,
        0.0,
        0.0,
        w,
        h,
        r,
        rgba(tint.surface(), 0.94 * alpha),
    );
    if let Some(path) = rounded_rect(0.5, 0.5, w - 1.0, h - 1.0, r) {
        stroke(pixmap, &path, rgba(CREAM, 0.18 * alpha), 1.0);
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

fn speaker(pixmap: &mut Pixmap, x: f32, y: f32, s: f32, muted: bool, level: f32, color: Color) {
    draw_svg_icon(pixmap, x, y, s, speaker_icon(muted, level), color);
}

/// The live dot.
///
/// A filled circle and nothing else. This was briefly a crescent inside
/// viewfinder brackets, which at twenty pixels read as a small orange smudge
/// competing with the one word the chip exists to say.
fn live_mark(pixmap: &mut Pixmap, cx: f32, cy: f32, radius: f32, color: Color) {
    circle(pixmap, cx, cy, radius, color);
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
    Some(Panel {
        pixmap,
        x,
        y,
        render_w,
        render_h,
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
    /// The controls' fade. The live monitor's status chip ignores it.
    alpha: f32,
}

impl Layout {
    fn logical_width(self) -> f32 {
        self.frame.0 / self.render_scale
    }
}

/// The last composition handed to the sink and what it was drawn from.
pub(in crate::overlay) struct CachedComposition {
    /// `OverlayState::render_key` for everything except the live dot.
    pub(in crate::overlay) key: u64,
    /// The live dot's quantized breath.
    pulse: u32,
    pub(in crate::overlay) composition: gst_video::VideoOverlayComposition,
    /// Index of the status chip's rectangle: the only artwork the breath
    /// changes.
    status: Option<usize>,
}

fn hot_alpha(state: &OverlayState, control: Control) -> f32 {
    if state.hot == Some(control) {
        1.0
    } else {
        0.94
    }
}

/// Rasterise the controls and wrap them as an overlay composition.
///
/// Hidden controls become one transparent pixel. The element's `draw` signal
/// requires a composition object even when there is nothing visible.
pub(super) fn render(state: &mut OverlayState) -> Option<gst_video::VideoOverlayComposition> {
    let (vw, vh) = state.display_size();
    if vw == 0 || vh == 0 {
        state.hits.clear();
        state.scrims = ScrimCache::default();
        return transparent_composition();
    }

    // One tracker read keeps the cache key, title and detail on the same
    // connection stage even if progress advances while we are painting.
    let connection = state.connection_stage();
    let alpha = state.opacity();
    let persistent_live = state.profile.persistent_live_status();
    let pulse = if alpha > 0.0 || persistent_live {
        state.live_pulse()
    } else {
        0.0
    };
    let key = state.render_key(connection, alpha);
    // The breath is kept out of `key` because idle redraws compare only the
    // key: decorative breathing rides on incoming frames without keeping a
    // stalled source's presentation active forever.
    let pulse_step = (pulse * 20.0) as u32;
    let layout = Layout {
        frame: (vw as f32, vh as f32),
        render_scale: state.scale(),
        raster_scale: state.dpi.max(1.0),
        alpha,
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

    // The element's `draw` signal requires a composition return value. `None`
    // aborts inside GLib once the controls time out, so hidden means one fully
    // transparent pixel rather than no object at all.
    if alpha == 0.0 && !persistent_live {
        state.scrims = ScrimCache::default();
        let composition = transparent_composition()?;
        state.cache = Some(CachedComposition {
            key,
            pulse: pulse_step,
            composition: composition.clone(),
            status: None,
        });
        return Some(composition);
    }

    let mut hits: Vec<Hit> = Vec::new();
    let mut panels: Vec<Panel> = Vec::new();
    place(
        &mut panels,
        &mut hits,
        status_chip(state, connection, layout, pulse),
    );
    let status_end = panels.len();
    if alpha > 0.0 {
        close_button(state, layout, &mut panels, &mut hits);
    }
    let roster_menu = if connection.is_none() && alpha > 0.0 {
        roster::render(
            state,
            &mut panels,
            &mut hits,
            layout.frame,
            (layout.render_scale, layout.raster_scale),
            alpha,
        )
    } else {
        None
    };
    let top_end = panels.len();
    if alpha > 0.0 {
        audio_cluster(state, layout, &mut panels, &mut hits);
    }
    let audio_end = panels.len();
    if alpha > 0.0 {
        view_controls(state, layout, &mut panels, &mut hits);
    }

    if alpha == 0.0 && persistent_live {
        hits.extend(
            state
                .hits
                .iter()
                .copied()
                .filter(|hit| hit.control != Control::Stats && !hit.control.is_roster()),
        );
    }
    state.hits = hits;

    let (fw, fh) = layout.frame;
    let status = if persistent_live {
        &[][..]
    } else {
        &panels[..status_end]
    };
    let corners = [
        (Corner::TopLeft, status),
        (Corner::TopRight, &panels[status_end..top_end]),
        (Corner::BottomLeft, &panels[top_end..audio_end]),
        (Corner::BottomRight, &panels[audio_end..]),
    ];
    let mut rectangles = Vec::with_capacity(corners.len() + panels.len() + 1);
    for (corner, controls) in corners {
        rectangles.extend(state.scrims.rectangle(
            corner,
            controls,
            (fw, fh),
            layout.render_scale,
            state.vignette_tint,
            (alpha * 64.0) as u8,
        ));
    }
    // The status chip, when drawn, is always the first panel.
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

/// Replace only the status chip when nothing but the live dot's breath moved.
///
/// The breath crosses a quantization step about fourteen times a second
/// while the controls are shown, and the live monitor's chip breathes even
/// when they are hidden. Every other rectangle is unchanged artwork, yet each
/// step used to repaint them all on the streaming thread and hand D3D11 a new
/// texture to upload for each one. Reusing the rectangles keeps their
/// textures too.
fn repaint_status(
    state: &mut OverlayState,
    index: usize,
    connection: Option<ConnectionStage>,
    layout: Layout,
    pulse: f32,
    pulse_step: u32,
) -> Option<gst_video::VideoOverlayComposition> {
    let cached = state.cache.as_ref()?;
    let key = cached.key;
    let mut rectangles: Vec<_> = cached.composition.iter().collect();
    // Same key, so the chip's geometry and hit rectangle are unchanged.
    let (chip, _) = status_chip(state, connection, layout, pulse)?;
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

/// Status, top-left: a compact stream mark at rest; hovering expands it into
/// real receive data. The live monitor's chip is always shown and says LIVE.
fn status_chip(
    state: &OverlayState,
    connection: Option<ConnectionStage>,
    layout: Layout,
    pulse: f32,
) -> Option<(Panel, Hit)> {
    let Layout {
        render_scale,
        raster_scale,
        alpha,
        ..
    } = layout;
    let persistent_live = state.profile.persistent_live_status();
    let status_alpha = if persistent_live { 1.0 } else { alpha };
    let status_ink = rgba(CREAM, status_alpha);
    let expanded = status_expanded(state.hot == Some(Control::Stats));
    let has_text = (expanded || persistent_live) && text::available();
    let received = if expanded && has_text {
        state.quality_label(connection)
    } else {
        String::new()
    };
    let quality = if persistent_live {
        "LIVE"
    } else {
        received.as_str()
    };
    let mut detail = if expanded && has_text {
        let detail = state.detail_label(connection);
        if persistent_live {
            Some(match detail {
                Some(detail) => format!("{received}  \u{00b7}  {detail}"),
                None => received.clone(),
            })
        } else {
            detail
        }
    } else {
        None
    };
    // Logical dimensions first; each is independently converted for the
    // destination rectangle and for the source pixmap.
    let h = if persistent_live { 28.0 } else { CHIP };
    let leading = h;
    let show_label = (expanded || persistent_live) && has_text;
    let label_gap = if persistent_live { 4.0 } else { 8.0 };
    let end_pad = if persistent_live { 10.0 } else { PAD };
    let max_w = status_max_width(layout.logical_width()).max(h);
    let label_size = LABEL * raster_scale;
    let measure = |detail: Option<&String>| {
        let mut width = text::width(quality, label_size, Weight::Semibold) / raster_scale;
        if let Some(detail) = detail {
            width += text::width(
                &format!("  \u{00b7}  {detail}"),
                label_size,
                Weight::Regular,
            ) / raster_scale;
        }
        width
    };
    let mut text_w = if show_label {
        measure(detail.as_ref())
    } else {
        0.0
    };
    if expanded && persistent_live && leading + label_gap + text_w + end_pad > max_w {
        detail = Some(received.clone());
        text_w = measure(detail.as_ref());
    }
    if expanded && leading + label_gap + text_w + end_pad > max_w {
        detail = None;
        text_w = measure(None);
    }
    let w = if show_label {
        (leading + label_gap + text_w + end_pad).min(max_w)
    } else {
        h
    };
    // Centred on the close button's axis rather than sharing its top
    // edge: the chip is shorter, and aligning tops leaves it looking
    // like it slipped.
    let x = MARGIN * render_scale;
    let y = (MARGIN + (BUTTON - h) / 2.0) * render_scale;

    let panel = cluster(
        x,
        y,
        w * render_scale,
        h * render_scale,
        w * raster_scale,
        h * raster_scale,
        |pixmap| {
            let (raster_w, raster_h) = (w * raster_scale, h * raster_scale);
            if persistent_live {
                tinted_panel(
                    pixmap,
                    raster_w,
                    raster_h,
                    10.0 * raster_scale,
                    state.vignette_tint,
                    status_alpha,
                );
            }
            // Centred in the leading box, so the label always clears it
            // whatever height the chip is.
            let lead = leading * raster_scale;
            live_mark(
                pixmap,
                lead / 2.0,
                raster_h / 2.0,
                dot_radius(h) * raster_scale,
                rgba(ORANGE, status_alpha * pulse),
            );
            if !show_label {
                return;
            }
            let baseline = raster_h / 2.0 + text::cap_height(label_size) / 2.0;
            let mut caret = status_text_origin(leading, label_gap, raster_scale);
            text::draw(
                pixmap,
                caret,
                baseline,
                quality,
                label_size,
                Weight::Semibold,
                if persistent_live {
                    rgba(ORANGE, status_alpha)
                } else {
                    status_ink
                },
            );
            if let Some(detail) = &detail {
                caret += text::width(quality, label_size, Weight::Semibold);
                let joined = format!("  \u{00b7}  {detail}");
                text::draw(
                    pixmap,
                    caret,
                    baseline,
                    &joined,
                    label_size,
                    Weight::Regular,
                    rgba(CREAM, 0.88 * status_alpha),
                );
            }
        },
    )?;
    let hit = Hit {
        control: Control::Stats,
        x,
        y,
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

/// One square button: an optional rounded backdrop behind a single glyph.
fn icon_button(
    layout: Layout,
    (x, y): (f32, f32),
    control: Control,
    backdrop: Option<Color>,
    icon: Icon,
    ink: Color,
) -> Option<(Panel, Hit)> {
    let size = BUTTON * layout.render_scale;
    let raster = BUTTON * layout.raster_scale;
    let panel = cluster(x, y, size, size, raster, raster, |pixmap| {
        let glyph = ICON * layout.raster_scale;
        if let Some(backdrop) = backdrop {
            let radius = CONTROL_RADIUS * layout.raster_scale;
            fill_round(pixmap, 0.0, 0.0, raster, raster, radius, backdrop);
        }
        let inset = (raster - glyph) / 2.0;
        draw_svg_icon(pixmap, inset, inset, glyph, icon, ink);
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

/// Close, top-right: where a window's close button would be, since this
/// frame has no title bar of its own. Tinted red on hover: it ends the
/// session.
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
        ..
    } = layout;
    let x = fw - MARGIN * render_scale - BUTTON * render_scale;
    let y = MARGIN * render_scale;
    let hovered = state.hot == Some(Control::Close);
    let button = icon_button(
        layout,
        (x, y),
        Control::Close,
        hovered.then(|| rgba(DANGER, 0.16 * alpha)),
        Icon::Close,
        rgba(if hovered { DANGER } else { CREAM }, alpha),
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
    } = layout;
    let logical_width = layout.logical_width();
    let track = audio_track_width(logical_width);
    let open = state.audio_open() && track >= 36.0;
    let gap = 12.0;
    let h = BUTTON;
    // The slider grows out to the right of the speaker, which stays
    // exactly where it was. Recentring the icon in a wider pill would
    // make it jump sideways under the cursor that just opened it.
    let w = if open {
        BUTTON + gap + track + PAD
    } else {
        BUTTON
    };
    let x = MARGIN * render_scale;
    let y = fh - (MARGIN + h) * render_scale;

    let level = if state.muted {
        0.0
    } else {
        state.volume as f32
    };
    let muted = state.muted;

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
            if open || state.hot == Some(Control::Mute) {
                fill_round(pixmap, 0.0, 0.0, w, h, h * 0.36, rgba(CREAM, 0.08 * alpha));
            }
            speaker(
                pixmap,
                (button - icon) / 2.0,
                (h - icon) / 2.0,
                icon,
                muted,
                level,
                rgba(CREAM, hot_alpha(state, Control::Mute) * alpha),
            );
            if !open {
                return;
            }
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
                rgba(CREAM, 0.40 * alpha),
            );
            if level > 0.0 {
                fill_round(
                    pixmap,
                    tx,
                    ty,
                    track * level,
                    th,
                    th / 2.0,
                    rgba(ORANGE, alpha),
                );
            }
            circle(
                pixmap,
                tx + track * level,
                h / 2.0,
                KNOB * raster_scale,
                rgba(CREAM, alpha),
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
        ..
    } = layout;
    let audio_displaces_view_controls = state.audio_open()
        && layout.logical_width() < MARGIN * 2.0 + BUTTON * 3.0 + 20.0 + PAD + TRACK;
    if audio_displaces_view_controls {
        return;
    }
    let y = fh - (MARGIN + BUTTON) * render_scale;

    let active = state.always_on_top;
    let tint = if active { ORANGE } else { CREAM };
    let pin = icon_button(
        layout,
        (fw - (MARGIN + BUTTON * 2.0 + 8.0) * render_scale, y),
        Control::Pin,
        (active || state.hot == Some(Control::Pin)).then(|| rgba(tint, 0.10 * alpha)),
        Icon::Pin,
        rgba(tint, hot_alpha(state, Control::Pin) * alpha),
    );
    place(panels, hits, pin);

    // Fullscreen remains the right-most control, where video players put it.
    let fullscreen = icon_button(
        layout,
        (fw - (MARGIN + BUTTON) * render_scale, y),
        Control::Fullscreen,
        (state.hot == Some(Control::Fullscreen)).then(|| rgba(CREAM, 0.10 * alpha)),
        if state.fullscreen {
            Icon::ArrowsIn
        } else {
            Icon::ArrowsOut
        },
        rgba(CREAM, hot_alpha(state, Control::Fullscreen) * alpha),
    );
    place(panels, hits, fullscreen);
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
        gst::init().unwrap();
        let mut state = populated_state();
        let first = render(&mut state).unwrap();
        let labels = super::super::LABEL_BUILDS.get();
        let rasters = SVG_RASTERS.get();
        for _ in 0..600 {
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
                    name: "João".into(),
                    avatar: None,
                }),
                None,
            ],
            can_share_profile: true,
            sharing_profile: false,
        }));
        assert!(state.watch_avatars[0].is_some());
        for dpi in [1.0, 1.5, 2.0] {
            state.dpi = dpi;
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
            assert_eq!(
                state.hover_feedback_target(chip.x + 1.0, chip.y + 1.0),
                Some(Control::WatchRoster)
            );
            state.on_click(chip.x + chip.w / 2.0, chip.y + chip.h / 2.0);
            let expanded = render(&mut state).unwrap();
            assert_eq!(expanded.n_rectangles(), collapsed.n_rectangles() + 1);
            let consent = hit(Control::ShareViewerProfile, &state);
            let fullscreen = hit(Control::Fullscreen, &state);
            assert!(consent.y + consent.h < fullscreen.y);
            assert_eq!(
                state.hover_feedback_target(consent.x + 1.0, consent.y + 1.0),
                Some(Control::ShareViewerProfile)
            );
            let share = (consent.x + 1.0, consent.y + 1.0);
            assert_eq!(
                state.on_click(share.0, share.1),
                Some(super::super::Activation::ShareViewerProfile)
            );
            // While the request is queued, a second click should not play a cue.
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
    fn audio_vignette_grows_under_the_slider_and_fades_away_with_it() {
        gst::init().unwrap();
        let mut state = populated_state();
        state.video = (3840, 2160);
        state.client = (1200, 950); // letterboxed at 150% scaling
        state.dpi = 1.5;
        state.pinned = true;
        let audio_scrim = |state: &mut OverlayState| {
            render(state)
                .unwrap()
                .iter()
                .find(|rect| {
                    let (x, y, _, _) = rect.render_rectangle();
                    x == 0 && y > 0
                })
                .unwrap()
        };
        let closed = audio_scrim(&mut state);
        let speaker = state
            .hits
            .iter()
            .find(|hit| hit.control == Control::Mute)
            .unwrap();
        let center = (speaker.x + speaker.w / 2.0, speaker.y + speaker.h / 2.0);
        assert_eq!(
            state.hover_feedback_target(center.0, center.1),
            Some(Control::Mute)
        );
        state.on_mouse_move(center.0, center.1);
        let open = audio_scrim(&mut state);
        assert!(open.render_rectangle().2 > closed.render_rectangle().2);
        assert_eq!(open.render_rectangle().3, closed.render_rectangle().3);
        for (control, expected) in [
            (Control::AudioGap, None),
            (Control::VolumeTrack, Some(Control::VolumeTrack)),
        ] {
            let hit = state
                .hits
                .iter()
                .find(|hit| hit.control == control)
                .unwrap();
            // Sample near the gap's edge beside the speaker, before the track.
            let x = hit.x + state.scale();
            assert_eq!(
                state.hover_feedback_target(x, hit.y + hit.h / 2.0),
                expected
            );
        }

        let pixels = |rect: &gst_video::VideoOverlayRectangle| {
            let buffer = rect.pixels_unscaled_raw(rect.flags());
            let map = buffer.map_readable().unwrap();
            assert!(
                map.len() <= 10 * 1024,
                "scrim texture grew with the source resolution"
            );
            let rows = map.as_slice().as_chunks::<4>().0;
            assert_eq!(
                rows.last().unwrap()[3],
                0,
                "visible seam at a feathered edge"
            );
            rows.iter().map(|pixel| pixel[3]).max().unwrap()
        };
        let opaque = pixels(&open);
        state.pinned = false;
        state.fade_in_at = Instant::now() - FADE_IN;
        state.shown_at = Instant::now() - HIDE_AFTER - FADE_OUT / 2;
        let faded = pixels(&audio_scrim(&mut state));
        assert!(faded > 0 && faded < opaque);
        state.shown_at -= FADE_OUT;
        assert_eq!(render(&mut state).unwrap().n_rectangles(), 1);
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
                    expected.fill(rgba(VignetteTint::Ember.surface(), 1.0));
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
    fn status_text_origin_scales_logical_height_once() {
        assert_eq!(status_text_origin(30.0, 4.0, 1.5), 51.0);
        assert_eq!(status_text_origin(34.0, 8.0, 2.0), 84.0);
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

    #[test]
    fn live_status_expands_on_hover() {
        assert!(status_expanded(true));
        assert!(!status_expanded(false));
    }

    #[test]
    fn the_dot_scales_with_the_chip_it_sits_in() {
        // Readable in the host's short chip, still an indicator in the
        // viewer's taller one, and never wider than its leading box.
        for height in [28.0_f32, 34.0] {
            let radius = dot_radius(height);
            assert!(radius >= 3.0, "the dot vanishes in a {height}px chip");
            assert!(
                radius * 2.0 < height / 2.0,
                "the dot reads as a button in a {height}px chip"
            );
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
