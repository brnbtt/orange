//! The edge vignette behind the controls.
//!
//! A soft, neutral darkening that falls off from every edge of the picture,
//! deepest along the top and bottom where the controls sit, so their ink
//! stays legible over bright video without tinting the picture. It replaced
//! orange-tinted corner scrims that read as stains rather than shade.
//!
//! Four bands - top, bottom, left, right - each a tiny gradient texture the
//! sink stretches along its edge. Where they overlap in the corners the shade
//! compounds, as a lens vignette does. Nothing here grows with the stream's
//! resolution: four 2x64 textures total 2 KiB.

use super::{gst_video, Panel, Pixmap};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, clap::ValueEnum)]
pub(crate) enum Vignette {
    /// Soft neutral shade from every edge, deepest top and bottom.
    #[default]
    Soft,
    /// The same shape, darker, for very bright content.
    Deep,
    /// No edge shade; the controls rely on their own backdrops.
    Off,
}

/// Peak opacity at each edge.
struct Strength {
    top: f32,
    bottom: f32,
    side: f32,
}

impl Vignette {
    fn strength(self) -> Option<Strength> {
        match self {
            Self::Soft => Some(Strength {
                top: 0.74,
                bottom: 0.84,
                side: 0.30,
            }),
            Self::Deep => Some(Strength {
                top: 0.88,
                bottom: 0.94,
                side: 0.44,
            }),
            Self::Off => None,
        }
    }
}

/// How far each band reaches into the picture, in logical pixels. Bottom is
/// deepest: it carries two rows of controls' worth of reach.
const TOP: f32 = 190.0;
const BOTTOM: f32 = 225.0;
const SIDE: f32 = 140.0;
/// No band covers more than this share of the picture, so small windows keep
/// a clear centre.
const MAX_SHARE: f32 = 0.38;
/// Near-black, a touch warm so it sits with the client's palette without
/// reading as a colour.
const INK: [u8; 3] = [8, 7, 6];
const SAMPLES: u32 = 64;

#[derive(Clone, Copy, PartialEq)]
struct ScrimKey {
    vignette: Vignette,
    fade: u8,
    frame: (f32, f32),
    scale: f32,
}

#[derive(Default)]
pub(in crate::overlay) struct ScrimCache {
    // Keep the rectangles' identity between frames when nothing about them
    // changed, so D3D11 reuses the textures instead of uploading new ones.
    entry: Option<(ScrimKey, Vec<gst_video::VideoOverlayRectangle>)>,
}

#[derive(Clone, Copy)]
enum Edge {
    Top,
    Bottom,
    Left,
    Right,
}

/// Opacity along a band, 1 at the edge and exactly 0 at its inner end so no
/// seam shows where the texture stops.
fn falloff(index: u32) -> f32 {
    let t = index as f32 / (SAMPLES - 1) as f32;
    let open = 1.0 - t;
    // A long soft tail rather than a linear ramp: the shade reads as light
    // falling off, not as a band with an edge.
    open * open * (3.0 - 2.0 * open) * open.sqrt()
}

fn band(edge: Edge, peak: f32) -> Option<Pixmap> {
    let (w, h) = match edge {
        Edge::Top | Edge::Bottom => (2, SAMPLES),
        Edge::Left | Edge::Right => (SAMPLES, 2),
    };
    let mut pixmap = Pixmap::new(w, h)?;
    for (index, pixel) in pixmap
        .data_mut()
        .as_chunks_mut::<4>()
        .0
        .iter_mut()
        .enumerate()
    {
        let (x, y) = (index as u32 % w, index as u32 / w);
        let along = match edge {
            Edge::Top => y,
            Edge::Bottom => SAMPLES - 1 - y,
            Edge::Left => x,
            Edge::Right => SAMPLES - 1 - x,
        };
        let alpha = (peak * falloff(along) * 255.0).round() as u8;
        let [r, g, b] =
            INK.map(|channel| ((u16::from(channel) * u16::from(alpha) + 127) / 255) as u8);
        *pixel = [r, g, b, alpha];
    }
    Some(pixmap)
}

impl ScrimCache {
    /// The vignette's rectangles at `fade` (0..=64 of the controls' opacity).
    pub(super) fn rectangles(
        &mut self,
        frame: (f32, f32),
        scale: f32,
        vignette: Vignette,
        fade: u8,
    ) -> Vec<gst_video::VideoOverlayRectangle> {
        let Some(strength) = vignette.strength().filter(|_| fade > 0) else {
            self.entry = None;
            return Vec::new();
        };
        let key = ScrimKey {
            vignette,
            fade,
            frame,
            scale,
        };
        if let Some((cached, rectangles)) = &self.entry {
            if *cached == key {
                return rectangles.clone();
            }
        }
        let (fw, fh) = frame;
        let level = f32::from(fade) / 64.0;
        let top = (TOP * scale).min(fh * MAX_SHARE);
        let bottom = (BOTTOM * scale).min(fh * MAX_SHARE);
        let side = (SIDE * scale).min(fw * MAX_SHARE);
        let bands = [
            (Edge::Top, strength.top, (0.0, 0.0, fw, top)),
            (
                Edge::Bottom,
                strength.bottom,
                (0.0, fh - bottom, fw, bottom),
            ),
            (Edge::Left, strength.side, (0.0, 0.0, side, fh)),
            (Edge::Right, strength.side, (fw - side, 0.0, side, fh)),
        ];
        let rectangles: Vec<_> = bands
            .into_iter()
            .filter_map(|(edge, peak, (x, y, w, h))| {
                Panel {
                    pixmap: band(edge, peak * level)?,
                    x,
                    y,
                    render_w: w,
                    render_h: h,
                }
                .into_rectangle()
            })
            .collect();
        self.entry = Some((key, rectangles.clone()));
        rectangles
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bands_fade_to_nothing_and_carry_no_colour() {
        // An orange tint in the corners read as a stain; the shade must be
        // neutral, and its inner edge must reach zero or it shows as a seam.
        for edge in [Edge::Top, Edge::Bottom, Edge::Left, Edge::Right] {
            let pixmap = band(edge, 0.7).unwrap();
            let pixels = pixmap.data().as_chunks::<4>().0;
            let strongest = pixels.iter().map(|pixel| pixel[3]).max().unwrap();
            assert!(strongest > 150);
            assert!(pixels.iter().any(|pixel| pixel[3] == 0));
            for pixel in pixels {
                assert!(pixel[0] <= 8 && pixel[1] <= 8 && pixel[2] <= 8, "{pixel:?}");
            }
        }
        assert_eq!(falloff(SAMPLES - 1), 0.0);
        assert_eq!(falloff(0), 1.0);
    }

    #[test]
    fn the_default_shade_carries_the_controls_and_deep_is_clearly_darker() {
        // The first soft shade (50% at the top edge) left white controls
        // fighting bright picture; it was raised by about half again.
        let soft = Vignette::Soft.strength().unwrap();
        let deep = Vignette::Deep.strength().unwrap();
        assert!(soft.top >= 0.7 && soft.bottom >= soft.top && soft.side < soft.top);
        for (soft, deep) in [
            (soft.top, deep.top),
            (soft.bottom, deep.bottom),
            (soft.side, deep.side),
        ] {
            assert!(deep >= soft + 0.1, "{soft} vs {deep}");
            assert!(deep < 1.0);
        }
        assert!(Vignette::Off.strength().is_none());
        const { assert!(BOTTOM > TOP && TOP > SIDE) };
    }
}
