use super::{gst_video, Panel, Pixmap};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, clap::ValueEnum)]
pub(crate) enum VignetteTint {
    /// Warm, compact corner shading.
    #[default]
    Ember,
    /// Softer violet shading with a wider horizontal feather.
    Plum,
    /// Cool blue-gray shading that tapers along the sides.
    Slate,
}

impl VignetteTint {
    fn scrim(self) -> ([u8; 3], f32, (f32, f32)) {
        // RGB, core opacity, and horizontal/vertical feather in logical pixels.
        match self {
            Self::Ember => ([72, 43, 35], 0.88, (48.0, 44.0)),
            Self::Plum => ([72, 39, 101], 0.87, (94.0, 62.0)),
            Self::Slate => ([41, 72, 99], 0.85, (39.0, 87.0)),
        }
    }

    pub(super) fn surface(self) -> (f32, f32, f32) {
        match self {
            Self::Ember => (0.25, 0.12, 0.10),
            Self::Plum => (0.20, 0.11, 0.29),
            Self::Slate => (0.11, 0.20, 0.29),
        }
    }
}

pub(super) enum Corner {
    TopLeft,
    TopRight,
    BottomLeft,
    BottomRight,
}

// A smooth gradient needs far fewer samples than the foreground glyphs. The
// sink scales these four small textures in display space, even for 4K video.
const SAMPLES: u32 = 48;

#[derive(Clone, Copy, PartialEq)]
struct ScrimKey {
    tint: VignetteTint,
    fade: u8,
    frame: (f32, f32),
    extent: (f32, f32),
    core: (f32, f32),
}

#[derive(Default)]
pub(in crate::overlay) struct ScrimCache {
    // One rectangle per corner, not one per fade step or window size. Keep
    // their identity when only the live dot changes so D3D11 can reuse the
    // textures. Four 48x48 RGBA sources total 36 KiB.
    entries: [Option<(ScrimKey, gst_video::VideoOverlayRectangle)>; 4],
}

impl ScrimCache {
    pub(super) fn rectangle(
        &mut self,
        corner: Corner,
        panels: &[Panel],
        frame: (f32, f32),
        scale: f32,
        tint: VignetteTint,
        fade: u8,
    ) -> Option<gst_video::VideoOverlayRectangle> {
        let (right, bottom) = match corner {
            Corner::TopLeft => (false, false),
            Corner::TopRight => (true, false),
            Corner::BottomLeft => (false, true),
            Corner::BottomRight => (true, true),
        };
        let slot = &mut self.entries[corner as usize];
        if fade == 0 || panels.is_empty() {
            *slot = None;
            return None;
        }

        let (fw, fh) = frame;
        let bounds = panels.iter().fold((0.0_f32, 0.0_f32), |(w, h), panel| {
            let x = if right {
                fw - panel.x
            } else {
                panel.x + panel.render_w
            };
            let y = if bottom {
                fh - panel.y
            } else {
                panel.y + panel.render_h
            };
            (w.max(x), h.max(y))
        });
        let (rgb, opacity, feather) = tint.scrim();
        // Start feathering near the far edge of the controls. This keeps the
        // backing strong under the ink, but the clear center is untouched.
        let key = ScrimKey {
            tint,
            fade,
            frame,
            extent: (bounds.0 + feather.0 * scale, bounds.1 + feather.1 * scale),
            core: (
                (bounds.0 - 10.0 * scale).max(0.0),
                (bounds.1 - 10.0 * scale).max(0.0),
            ),
        };
        if let Some((cached, rectangle)) = slot {
            if *cached == key {
                return Some(rectangle.clone());
            }
        }

        let (w, h) = (key.extent.0.min(fw), key.extent.1.min(fh));
        let horizontal = falloff(w, key.core.0, key.extent.0, right);
        let vertical = falloff(h, key.core.1, key.extent.1, bottom);
        let mut pixmap = Pixmap::new(SAMPLES, SAMPLES)?;
        let peak = opacity * f32::from(fade) / 64.0 * 255.0;
        let (rows, _) = pixmap
            .data_mut()
            .as_chunks_mut::<{ SAMPLES as usize * 4 }>();
        for (row, y) in rows.iter_mut().zip(vertical) {
            for (pixel, x) in row.as_chunks_mut::<4>().0.iter_mut().zip(horizontal) {
                let alpha = (peak * x * y).round() as u8;
                let [r, g, b] =
                    rgb.map(|channel| ((u16::from(channel) * u16::from(alpha) + 127) / 255) as u8);
                *pixel = [r, g, b, alpha];
            }
        }
        let rectangle = Panel {
            pixmap,
            x: if right { fw - w } else { 0.0 },
            y: if bottom { fh - h } else { 0.0 },
            render_w: w,
            render_h: h,
        }
        .into_rectangle()?;
        *slot = Some((key, rectangle.clone()));
        Some(rectangle)
    }
}

fn falloff(span: f32, core: f32, extent: f32, mirror: bool) -> [f32; SAMPLES as usize] {
    std::array::from_fn(|index| {
        let index = if mirror {
            SAMPLES as usize - 1 - index
        } else {
            index
        };
        let position = span * index as f32 / (SAMPLES - 1) as f32;
        let t = ((position - core) / (extent - core)).clamp(0.0, 1.0);
        1.0 - t * t * (3.0 - 2.0 * t)
    })
}
