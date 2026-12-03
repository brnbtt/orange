use std::{
    cell::Cell,
    rc::Rc,
    time::{Duration, Instant},
};

use gpui::{
    font, point, px, rgb, App, Bounds, Element, ElementId, FontId, GlobalElementId, GlyphId,
    InspectorElementId, IntoElement, LayoutId, Pixels, Style, TextRun, Window,
};

use super::ORANGE;

const FONT_SIZE: Pixels = px(11.0);
const GLYPHS: &str = ". : - = + x < > [ ] ^ v A B X Y";
const FRAME_INTERVAL: Duration = Duration::from_millis(50);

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
    last_frame: Option<Instant>,
    timer_pending: Rc<Cell<bool>>,
}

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
            last_frame: None,
            timer_pending: Rc::default(),
        }
    }

    fn paint(&mut self, bounds: Bounds<Pixels>, active: bool, window: &mut Window, cx: &App) {
        let width = f32::from(bounds.size.width);
        let height = f32::from(bounds.size.height);
        if width < 24.0 || height < 24.0 {
            self.last_frame = None;
            return;
        }

        let moving = active && animations_enabled();
        let pointer = window.mouse_position();
        let pointer = (moving && window.is_window_hovered() && bounds.contains(&pointer))
            .then_some(pointer - bounds.origin);
        if moving {
            let now = Instant::now();
            if let Some(last) = self.last_frame.replace(now) {
                let elapsed = now.duration_since(last).min(Duration::from_millis(100));
                self.phase = (self.phase + elapsed.as_secs_f32() * 1.7) % std::f32::consts::TAU;
            }
            // GPUI's animation frame API follows the display refresh rate.
            // A single short timer caps ambient redraws even on a gaming monitor.
            if !self.timer_pending.replace(true) {
                let pending = Rc::downgrade(&self.timer_pending);
                window
                    .spawn(cx, async move |cx| {
                        cx.background_executor().timer(FRAME_INTERVAL).await;
                        if let Some(pending) = pending.upgrade() {
                            pending.set(false);
                            let _ = cx.update(|window, _| {
                                if window.is_window_active() {
                                    window.refresh();
                                }
                            });
                        }
                    })
                    .detach();
            }
        } else {
            self.last_frame = None;
        }

        let columns = (width / 16.0).floor().clamp(1.0, 30.0) as usize;
        let rows = (height / 18.0).floor().clamp(1.0, 38.0) as usize;
        let dx = width / columns as f32;
        let dy = height / rows as f32;
        let warm: gpui::Hsla = rgb(ORANGE).into();

        for row in 0..rows {
            let y = (row as f32 + 0.5) * dy;
            for column in 0..columns {
                let x = (column as f32 + 0.5) * dx;
                let near = pointer.map_or(0.0, |pointer| {
                    let distance = (x - f32::from(pointer.x)).hypot(y - f32::from(pointer.y));
                    (1.0 - distance / 105.0).max(0.0).powi(2)
                });
                let edge = (2.0 * x / width - 1.0).abs();
                let grain = ((column * 23 + row * 37 + column * row * 7) % 31) as f32 / 31.0;
                let right_arc = sweep(x - width * 0.84, y - height * 0.20, self.phase);
                let left_arc = sweep(x - width * 0.13, y - height * 0.74, -self.phase);
                let light = 0.022 + (0.055 * grain + 0.15 * right_arc.max(left_arc)) * edge;
                let motif = game_symbol(column, row, columns, rows);
                let alpha = light + 0.24 * near + if motif.is_some() { 0.10 } else { 0.0 };
                if alpha < 0.045 {
                    continue;
                }

                let glyph = motif.unwrap_or_else(|| {
                    let symbols: &[u8] = if near > 0.3 { b"+x<>[]" } else { b"..::-==" };
                    symbols[(grain * symbols.len() as f32) as usize]
                });
                if let Some((font, glyph)) = self.glyphs[usize::from(glyph)] {
                    let baseline = bounds.origin + point(px(x - 3.0), px(y + 4.0));
                    let _ =
                        window.paint_glyph(baseline, font, glyph, FONT_SIZE, warm.opacity(alpha));
                }
            }
        }
    }
}

fn sweep(x: f32, y: f32, phase: f32) -> f32 {
    let radius = x.hypot(y * 1.25);
    let envelope = (1.0 - (radius - 100.0).abs() / 120.0).max(0.0);
    if envelope == 0.0 {
        return 0.0;
    }
    let sweep = 0.5 + 0.5 * (radius * 0.085 + y * 0.016 + phase).cos();
    envelope * sweep.powi(3)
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

fn animations_enabled() -> bool {
    use windows::core::BOOL;
    use windows::Win32::UI::WindowsAndMessaging::{
        SystemParametersInfoW, SPI_GETCLIENTAREAANIMATION, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS,
    };

    let mut enabled = BOOL(0);
    // This SPI action writes one BOOL to the supplied pointer.
    unsafe {
        SystemParametersInfoW(
            SPI_GETCLIENTAREAANIMATION,
            0,
            Some((&mut enabled as *mut BOOL).cast()),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
    }
    .is_ok()
        && enabled.as_bool()
}
