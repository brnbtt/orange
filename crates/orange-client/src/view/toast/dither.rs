use std::time::{Duration, Instant};

use gpui::{
    canvas, fill, point, px, rgb, size, App, Bounds, Hsla, IntoElement, Pixels, Styled, Window,
};

use super::TOAST_RADIUS;

const SWEEP_DURATION: Duration = Duration::from_millis(620);
const CELL_PITCH: f32 = 3.0;
const BAND_CELLS: usize = 3;
const MAX_CELLS_PER_SIDE: usize = 224;
const BAYER: [[u8; 4]; 4] = [[0, 8, 2, 10], [12, 4, 14, 6], [3, 11, 1, 9], [15, 7, 13, 5]];

struct Entry {
    notice_expiry: Option<Instant>,
    started_at: Option<Instant>,
}

pub(super) fn entry_elapsed(
    id: &'static str,
    notice_expiry: Option<Instant>,
    animate: bool,
    window: &mut Window,
    cx: &mut App,
) -> Duration {
    let now = Instant::now();
    let new_entry = || Entry {
        notice_expiry,
        started_at: animate.then_some(now),
    };
    // The update gets one entry when it becomes visible. A new notice can
    // replace the last one without an intervening frame, so use its lifetime
    // to distinguish even consecutive copies that show the same message.
    let entry = window.use_keyed_state(id, cx, |_, _| new_entry());
    entry.update(cx, |entry, _| {
        if entry.notice_expiry != notice_expiry {
            *entry = new_entry();
        }
        if animate {
            if let Some(started_at) = entry.started_at {
                let elapsed = now.duration_since(started_at);
                if elapsed < SWEEP_DURATION {
                    window.request_animation_frame();
                    return elapsed;
                }
            }
        }
        // Settling here also prevents an old wave from restarting on focus.
        entry.started_at = None;
        SWEEP_DURATION
    })
}

pub(super) fn perimeter(tint: u32, elapsed: Duration) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |bounds, (), window, _| paint_perimeter(bounds, tint, elapsed, window),
    )
    .absolute()
    .inset_0()
}

fn paint_perimeter(bounds: Bounds<Pixels>, tint: u32, elapsed: Duration, window: &mut Window) {
    let width = f32::from(bounds.size.width);
    let height = f32::from(bounds.size.height);
    if width < TOAST_RADIUS * 2.0 || height < TOAST_RADIUS * 2.0 {
        return;
    }

    let cell_count = |length: f32| {
        ((length / CELL_PITCH).round() as usize).clamp(2 * BAND_CELLS, MAX_CELLS_PER_SIDE)
    };
    let columns = cell_count(width);
    let rows = cell_count(height);
    let dx = width / columns as f32;
    let dy = height / rows as f32;
    let color: Hsla = rgb(tint).into();
    let scale = window.scale_factor();
    let progress = elapsed.as_secs_f32() / SWEEP_DURATION.as_secs_f32();
    let travel = progress * (width + height + 154.0) - 18.0;

    let mut paint_cell = |column: usize, row: usize| {
        let x = (column as f32 + 0.5) * dx;
        let y = (row as f32 + 0.5) * dy;
        let from_side = x.min(width - x);
        let from_end = y.min(height - y);
        let inset = from_side.min(from_end);
        let corner_x = (TOAST_RADIUS - from_side).max(0.0);
        let corner_y = (TOAST_RADIUS - from_end).max(0.0);
        if inset >= 9.0 || corner_x.hypot(corner_y) > TOAST_RADIUS - 1.0 {
            return;
        }

        let corner = pulse(from_side + from_end, 34.0) * 0.47;
        let wave = if elapsed < SWEEP_DURATION {
            // Two fronts leave the left edge, follow the top and bottom, then
            // meet on the right. Delay the inner rows for a rippled edge.
            let from_center = (y - height * 0.5).abs();
            let distance = if x > width * 0.5 && from_side < from_end {
                width + height - from_center
            } else {
                x + from_center
            };
            let offset = distance - travel + inset * 3.0;
            (pulse(offset, 66.0) + 0.67 * pulse(offset + 53.0, 48.0)) * (1.0 - 0.30 * progress)
        } else {
            0.0
        };
        let light = (corner + wave) * (1.0 - inset / 11.0);
        let threshold = (f32::from(BAYER[row % 4][column % 4]) + 0.5) / 16.0;
        if light < threshold {
            return;
        }

        // Keep the squares crisp at fractional Windows display scales.
        let diameter: f32 = if light > 0.52 { 1.8 } else { 1.0 };
        let device_size = (diameter * scale).round().max(1.0);
        let square = px(device_size / scale);
        let snap = |value: Pixels, offset: f32| {
            px((((f32::from(value) + offset) * scale - device_size / 2.0).round()) / scale)
        };
        window.paint_quad(fill(
            Bounds::new(
                point(snap(bounds.origin.x, x), snap(bounds.origin.y, y)),
                size(square, square),
            ),
            color.opacity((0.16 + 0.77 * light).min(0.84)),
        ));
    };

    // Visit only the three outer rows and columns; the content stays clear
    // even if a notice wraps or an update is expanded.
    for band in 0..BAND_CELLS {
        for column in 0..columns {
            paint_cell(column, band);
            paint_cell(column, rows - 1 - band);
        }
        for row in BAND_CELLS..rows - BAND_CELLS {
            paint_cell(band, row);
            paint_cell(columns - 1 - band, row);
        }
    }
}

fn pulse(distance: f32, radius: f32) -> f32 {
    (1.0 - distance.abs() / radius).max(0.0).powi(2)
}
