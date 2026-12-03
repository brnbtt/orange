use std::{
    cell::Cell,
    rc::Rc,
    time::{Duration, Instant},
};

use gpui::{
    font, point, px, rgb, App, Bounds, DispatchPhase, Element, ElementId, FontId, GlobalElementId,
    GlyphId, InspectorElementId, IntoElement, LayoutId, MouseButton, MouseDownEvent, Pixels, Point,
    Style, TextRun, Window,
};

use super::{motion, ORANGE};

const FONT_SIZE: Pixels = px(11.0);
const GLYPHS: &str = ". : - = + * # x < > [ ] ^ v A B X Y";
const FRAME_INTERVAL: Duration = Duration::from_millis(33);
const RIPPLE_DURATION: Duration = Duration::from_millis(780);

pub(super) struct GameField {
    pub moving: bool,
}

impl IntoElement for GameField {
    type Element = Self;

    fn into_element(self) -> Self {
        self
    }
}

impl Element for GameField {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        Some("ambient-game-field".into())
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        let style = Style {
            flex_grow: 1.0,
            ..Style::default()
        };
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        _: &mut Window,
        _: &mut App,
    ) {
    }

    fn paint(
        &mut self,
        id: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        let Some(id) = id else { return };
        window.with_element_state(id, |state: Option<FieldState>, window| {
            let mut state = state.unwrap_or_else(|| FieldState::new(window));
            state.paint(bounds, self.moving, window, cx);
            ((), state)
        });
    }
}

struct FieldState {
    glyphs: [Option<(FontId, GlyphId)>; 128],
    phase: f32,
    /// How awake the field is, from 0 (window in the background: a still,
    /// dimmed texture) to 1 (in focus: sweeping, lit by the pointer). It eases
    /// between the two instead of switching, so losing focus winds the field
    /// down and regaining it winds it back up.
    energy: f32,
    /// Seconds of animated time, advanced at the current energy, for the
    /// sparkles that are not tied to the sweep's phase.
    clock: f32,
    last_frame: Option<Instant>,
    timer_pending: Rc<Cell<bool>>,
    trail: Option<Point<f32>>,
    click: Rc<Cell<Option<Click>>>,
    /// Windows' "Animation effects" setting, re-read now and then rather than
    /// with a system call on every frame.
    motion_allowed: (bool, Option<Instant>),
}

#[derive(Clone, Copy)]
struct Click {
    position: Point<Pixels>,
    start: Instant,
}

#[derive(Default)]
struct Effects {
    cursor: Option<Point<f32>>,
    trail: Option<Point<f32>>,
    ripple: Option<(Point<f32>, f32)>,
    /// The field's eased energy, from 0 asleep to 1 awake.
    energy: f32,
}

impl Effects {
    fn light_at(&self, cell: Point<f32>) -> f32 {
        let glow = |position, radius: f32| {
            let distance = distance_from(cell, position);
            (1.0 - distance / radius).max(0.0).powi(2)
        };
        let cursor = self.cursor.map_or(0.0, |position| glow(position, 138.0));
        let trail = self.trail.map_or(0.0, |position| glow(position, 107.0));
        let ripple = self.ripple.map_or(0.0, |(position, progress)| {
            let distance = distance_from(cell, position);
            let radius = 18.0 + 300.0 * progress;
            let rim = band(distance - radius, 23.0);
            let echo = band(distance - radius + 33.0, 15.0);
            (rim + 0.42 * echo) * (1.0 - progress)
        });
        0.46 * cursor + 0.25 * trail + 0.64 * ripple
    }
}

/// How long the field takes to wake when the window gains focus, and to settle
/// when it loses it. Settling is slower: a wind-down reads as calm, where a
/// slow wake-up would read as lag.
const WAKE: Duration = Duration::from_millis(650);
const SETTLE: Duration = Duration::from_millis(1_300);
/// Brightness of a settled field relative to an awake one. Dimmer, so a window
/// in the background recedes, but never blank, so it still looks like itself.
const RESTING_LIGHT: f32 = 0.62;
/// One cell in this many sparkles now and then.
const SPARKLE_ODDS: usize = 23;

impl FieldState {
    fn new(window: &Window) -> Self {
        let line = window.text_system().shape_line(
            GLYPHS.into(),
            FONT_SIZE,
            &[TextRun {
                len: GLYPHS.len(),
                font: font("Consolas"),
                color: rgb(ORANGE).into(),
                background_color: None,
                underline: None,
                strikethrough: None,
            }],
            None,
        );
        let mut glyphs = [None; 128];
        for run in &line.runs {
            for glyph in &run.glyphs {
                let ascii = GLYPHS.as_bytes()[glyph.index];
                glyphs[usize::from(ascii)] = Some((run.font_id, glyph.id));
            }
        }
        Self {
            glyphs,
            phase: 0.0,
            // Asleep at first, so opening the app wakes the field rather than
            // snapping it on with the first frame.
            energy: 0.0,
            clock: 0.0,
            last_frame: None,
            timer_pending: Rc::default(),
            trail: None,
            click: Rc::default(),
            motion_allowed: (true, None),
        }
    }

    fn motion_allowed(&mut self, now: Instant) -> bool {
        let (allowed, read_at) = self.motion_allowed;
        if read_at.is_some_and(|at| now.duration_since(at) < Duration::from_secs(2)) {
            return allowed;
        }
        let allowed = motion::animations_enabled();
        self.motion_allowed = (allowed, Some(now));
        allowed
    }

    /// Advance the clock and the energy, and say what this frame should show.
    fn step(
        &mut self,
        bounds: Bounds<Pixels>,
        active: bool,
        window: &mut Window,
        cx: &App,
    ) -> Effects {
        let now = Instant::now();
        if !self.motion_allowed(now) {
            // With animation effects turned off in Windows, the field is a
            // still image: lit while focused, dimmed while not, with nothing
            // in between and nothing following the pointer.
            self.energy = if active { 1.0 } else { 0.0 };
            self.last_frame = None;
            self.trail = None;
            self.click.set(None);
            return Effects {
                energy: self.energy,
                ..Effects::default()
            };
        }

        let elapsed = self.last_frame.replace(now).map_or(0.0, |last| {
            now.duration_since(last)
                .min(Duration::from_millis(100))
                .as_secs_f32()
        });
        self.energy = if active {
            (self.energy + elapsed / WAKE.as_secs_f32()).min(1.0)
        } else {
            (self.energy - elapsed / SETTLE.as_secs_f32()).max(0.0)
        };
        let energy = smoothstep(self.energy);
        // The sweep slows to a stop rather than freezing mid-stride.
        self.phase = (self.phase + elapsed * 2.2 * energy) % std::f32::consts::TAU;
        self.clock += elapsed * energy;

        let cursor = window.mouse_position();
        let cursor = (window.is_window_hovered() && bounds.contains(&cursor))
            .then(|| (cursor - bounds.origin).map(f32::from));
        // The trail lingers after the pointer leaves and fades with the rest.
        self.trail = match (cursor, self.trail) {
            (Some(cursor), previous) => {
                let previous = previous.unwrap_or(cursor);
                Some(previous + (cursor - previous) * (1.0 - (-8.0 * elapsed).exp()))
            }
            (None, previous) => previous.filter(|_| !active && energy > 0.0),
        };

        let ripple = self.click.get().and_then(|click| {
            let progress =
                now.duration_since(click.start).as_secs_f32() / RIPPLE_DURATION.as_secs_f32();
            (progress < 1.0).then(|| ((click.position - bounds.origin).map(f32::from), progress))
        });
        if ripple.is_none() {
            self.click.set(None);
        }

        if active {
            // Observe body clicks without taking a hitbox or changing propagation.
            let click = Rc::clone(&self.click);
            window.on_mouse_event(move |event: &MouseDownEvent, phase, window, _| {
                if phase == DispatchPhase::Capture
                    && event.button == MouseButton::Left
                    && bounds.contains(&event.position)
                {
                    click.set(Some(Click {
                        position: event.position,
                        start: Instant::now(),
                    }));
                    window.refresh();
                }
            });
        }

        // Frames keep coming while awake and while winding down, then stop:
        // a settled field in a background window costs nothing.
        let running = active || self.energy > 0.0;
        if !running {
            self.last_frame = None;
        } else if !self.timer_pending.replace(true) {
            // Keep only one ambient redraw pending even on a high-refresh display.
            let pending = Rc::downgrade(&self.timer_pending);
            window
                .spawn(cx, async move |cx| {
                    cx.background_executor().timer(FRAME_INTERVAL).await;
                    if let Some(pending) = pending.upgrade() {
                        pending.set(false);
                        let _ = cx.update(|window, _| window.refresh());
                    }
                })
                .detach();
        }

        Effects {
            cursor,
            trail: self.trail,
            ripple,
            energy,
        }
    }

    fn paint(&mut self, bounds: Bounds<Pixels>, active: bool, window: &mut Window, cx: &App) {
        let width = f32::from(bounds.size.width);
        let height = f32::from(bounds.size.height);
        if width < 24.0 || height < 24.0 {
            self.last_frame = None;
            self.trail = None;
            self.click.set(None);
            return;
        }

        let effects = self.step(bounds, active, window, cx);
        let energy = effects.energy;
        let brightness = RESTING_LIGHT + (1.0 - RESTING_LIGHT) * energy;

        let columns = (width / 13.0).floor().clamp(1.0, 38.0) as usize;
        let rows = (height / 15.0).floor().clamp(1.0, 44.0) as usize;
        let dx = width / columns as f32;
        let dy = height / rows as f32;
        let warm: gpui::Hsla = rgb(ORANGE).into();
        let gold: gpui::Hsla = rgb(0xffbb69).into();

        for row in 0..rows {
            let y = (row as f32 + 0.5) * dy;
            let scan = energy * (0.5 + 0.5 * (self.phase - y * 0.023).cos()).powi(10);
            for column in 0..columns {
                let x = (column as f32 + 0.5) * dx;
                let edge = 0.35 + 0.65 * (2.0 * x / width - 1.0).abs();
                let hash = column * 23 + row * 37 + column * row * 7;
                let grain = (hash % 31) as f32 / 31.0;
                let right_arc = sweep(x - width * 0.88, y - height * 0.23, self.phase);
                let left_arc = sweep(x - width * 0.12, y - height * 0.75, -self.phase);
                let arc = energy * right_arc.max(left_arc);
                let light = 0.03 + (0.09 * grain + 0.39 * arc + 0.055 * scan) * edge;
                let motif = game_symbol(column, row, columns, rows);
                let lit = energy * effects.light_at(point(x, y));
                let sparkle = if hash % SPARKLE_ODDS == 0 {
                    energy * sparkle(self.clock, hash) * edge
                } else {
                    0.0
                };
                let alpha = brightness
                    * (light
                        + lit * (0.6 + 0.4 * edge)
                        + sparkle
                        + if motif.is_some() {
                            0.18 + 0.1 * scan
                        } else {
                            0.0
                        });
                if alpha < 0.06 {
                    continue;
                }

                let glyph = motif.unwrap_or_else(|| {
                    let symbols: &[u8] = if lit > 0.27 || arc > 0.46 || sparkle > 0.2 {
                        b"*#x<>[]"
                    } else {
                        b"..::-+="
                    };
                    symbols[(grain * symbols.len() as f32) as usize]
                });
                if let Some((font, glyph)) = self.glyphs[usize::from(glyph)] {
                    let baseline = bounds.origin + point(px(x - 3.0), px(y + 4.0));
                    let color = if lit > 0.3 || sparkle > 0.2 || motif.is_some() {
                        gold
                    } else {
                        warm
                    };
                    let _ = window.paint_glyph(
                        baseline,
                        font,
                        glyph,
                        FONT_SIZE,
                        color.opacity(alpha.min(0.83)),
                    );
                }
            }
        }
    }
}

/// Ease in and out, so the field neither lurches awake nor stops dead.
fn smoothstep(t: f32) -> f32 {
    t * t * (3.0 - 2.0 * t)
}

/// A brief glint, a few times a minute per sparkling cell, each on its own
/// rhythm so they never pulse together.
fn sparkle(clock: f32, hash: usize) -> f32 {
    let rate = 0.07 + (hash % 13) as f32 * 0.011;
    let offset = (hash % 97) as f32 / 97.0;
    let wave = 0.5 + 0.5 * ((clock * rate + offset) * std::f32::consts::TAU).sin();
    0.55 * wave.powi(40)
}
fn distance_from(cell: Point<f32>, position: Point<f32>) -> f32 {
    let offset = cell - position;
    (offset.x * offset.x + offset.y * offset.y).sqrt()
}

fn band(offset: f32, width: f32) -> f32 {
    (1.0 - offset.abs() / width).max(0.0)
}

fn sweep(x: f32, y: f32, phase: f32) -> f32 {
    let radius = (x * x + 1.32 * y * y).sqrt();
    let envelope = band(radius - 122.0, 145.0);
    if envelope == 0.0 {
        return 0.0;
    }
    let sweep = 0.5 + 0.5 * (radius * 0.095 + y * 0.037 + phase).cos();
    envelope * sweep.powi(2)
}

fn game_symbol(column: usize, row: usize, columns: usize, rows: usize) -> Option<u8> {
    // Controller inputs in opposite corners, leaving the central controls quiet.
    let dpad_x = column as isize - (columns * 4 / 5) as isize;
    let dpad_y = row as isize - (rows / 5) as isize;
    let buttons_x = column as isize - (columns / 6) as isize;
    let buttons_y = row as isize - (rows * 3 / 4) as isize;
    match (dpad_x, dpad_y, buttons_x, buttons_y) {
        (0, -1, _, _) => Some(b'^'),
        (-1, 0, _, _) => Some(b'<'),
        (0, 0, _, _) => Some(b'+'),
        (1, 0, _, _) => Some(b'>'),
        (0, 1, _, _) => Some(b'v'),
        (_, _, 0, -1) => Some(b'Y'),
        (_, _, -1, 0) => Some(b'X'),
        (_, _, 1, 0) => Some(b'B'),
        (_, _, 0, 1) => Some(b'A'),
        _ => None,
    }
}
