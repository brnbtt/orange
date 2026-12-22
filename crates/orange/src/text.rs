//! Text for the video overlay and the connection surface.
//!
//! tiny-skia rasterises shapes but has no notion of text, and the overlay
//! needs some: a viewer cannot otherwise be told what they are actually
//! receiving, which is the one thing this project is about.
//!
//! Rather than convert glyph outlines to paths, `ab_glyph` is asked for
//! per-pixel coverage and that is blended straight into the pixmap. It is
//! less code, and the result is identical for the small sizes used here.
//!
//! Fonts are loaded from the system rather than embedded. This is a
//! Windows-only product, the fonts are already on every machine that can run
//! it, and it keeps the binary a megabyte smaller while matching the client:
//! Segoe UI for reading, Bahnschrift for headings, Cascadia Mono for the
//! small-caps machine labels.

use ab_glyph::{Font, FontVec, GlyphId, PxScale, ScaleFont, VariableFont};
use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
use tiny_skia::{Color, Pixmap};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Weight {
    Regular,
    Semibold,
    /// Bahnschrift SemiBold: the client's heading face.
    Display,
    /// Cascadia Mono Medium: the client's machine voice.
    Mono,
}

fn load(files: &[&str], variation: Option<f32>) -> Option<FontVec> {
    let root = std::env::var("WINDIR").unwrap_or_else(|_| String::from("C:\\Windows"));
    files.iter().find_map(|name| {
        let data = std::fs::read(format!("{root}\\Fonts\\{name}")).ok()?;
        let mut font = FontVec::try_from_vec(data).ok()?;
        // Bahnschrift and Cascadia ship as variable fonts whose default
        // instance is the regular weight. Static fallbacks ignore this.
        if let Some(weight) = variation {
            font.set_variation(b"wght", weight);
        }
        Some(font)
    })
}

fn font(weight: Weight) -> Option<&'static FontVec> {
    static REGULAR: OnceLock<Option<FontVec>> = OnceLock::new();
    static SEMIBOLD: OnceLock<Option<FontVec>> = OnceLock::new();
    static DISPLAY: OnceLock<Option<FontVec>> = OnceLock::new();
    static MONO: OnceLock<Option<FontVec>> = OnceLock::new();
    match weight {
        Weight::Regular => REGULAR
            .get_or_init(|| load(&["segoeui.ttf", "arial.ttf", "tahoma.ttf"], None))
            .as_ref(),
        Weight::Semibold => SEMIBOLD
            .get_or_init(|| load(&["segoeuisb.ttf", "segoeuib.ttf", "arialbd.ttf"], None))
            .as_ref(),
        Weight::Display => DISPLAY
            .get_or_init(|| load(&["bahnschrift.ttf"], Some(600.0)))
            .as_ref()
            .or_else(|| font(Weight::Semibold)),
        Weight::Mono => MONO
            .get_or_init(|| load(&["CascadiaMono.ttf", "consola.ttf"], Some(500.0)))
            .as_ref()
            .or_else(|| font(Weight::Regular)),
    }
}

/// Fonts for the characters Segoe UI has no glyph for, most suitable first.
///
/// Display names come from Discord and can be in any script. Picked by range
/// rather than searched, because the CJK fonts are 10-20 MB each and stay
/// loaded: a name costs only the one it needs.
fn fallback_files(ch: char) -> &'static [&'static str] {
    match ch as u32 {
        0x1100..=0x11FF | 0x3130..=0x318F | 0xA960..=0xA97F | 0xAC00..=0xD7FF => &["malgun.ttf"],
        0x2E80..=0x9FFF
        | 0xF900..=0xFAFF
        | 0xFE30..=0xFE4F
        | 0xFF00..=0xFFEF
        | 0x20000..=0x3FFFF => &["YuGothM.ttc", "msyh.ttc", "malgun.ttf"],
        0x0900..=0x0DFF => &["Nirmala.ttc", "Nirmala.ttf"],
        0x0E00..=0x0EFF | 0x1780..=0x17FF => &["LeelawUI.ttf"],
        0x1F000..=0x1FAFF => &["seguiemj.ttf", "seguisym.ttf"],
        _ => &["seguisym.ttf", "seguiemj.ttf"],
    }
}

fn fallback(ch: char) -> Option<(&'static FontVec, GlyphId)> {
    static LOADED: OnceLock<Mutex<HashMap<&'static str, Option<&'static FontVec>>>> =
        OnceLock::new();
    let mut loaded = LOADED
        .get_or_init(Mutex::default)
        .lock()
        .unwrap_or_else(|poison| poison.into_inner());
    fallback_files(ch).iter().find_map(|name| {
        // Kept for the life of the process, like the fonts above.
        let font = (*loaded
            .entry(name)
            .or_insert_with(|| load(&[name], None).map(|font| &*Box::leak(Box::new(font)))))?;
        let id = font.glyph_id(ch);
        (id.0 != 0).then_some((font, id))
    })
}

/// Joiners and variation selectors: instructions to a shaper, not glyphs.
fn is_invisible(ch: char) -> bool {
    matches!(ch as u32, 0x200B..=0x200F | 0x2060 | 0xFE00..=0xFE0F | 0xFEFF)
}

struct Placed {
    font: &'static FontVec,
    id: GlyphId,
    scale: PxScale,
    /// Left edge, from the start of the text.
    x: f32,
}

/// Lay `text` out on one line. Returns its glyphs and its width.
fn layout(text: &str, size: f32, weight: Weight, tracking: f32) -> (Vec<Placed>, f32) {
    let Some(primary) = font(weight) else {
        return (Vec::new(), 0.0);
    };
    let em = |font: &FontVec| font.units_per_em().unwrap_or(1.0) / font.height_unscaled();
    let mut glyphs: Vec<Placed> = Vec::with_capacity(text.len());
    let mut caret = 0.0;
    for ch in text.chars().filter(|ch| !is_invisible(*ch)) {
        let own = primary.glyph_id(ch);
        let (font, id) = if own.0 != 0 || ch.is_whitespace() {
            (primary, own)
        } else {
            fallback(ch).unwrap_or((primary, own))
        };
        // `size` is a line height, which differs between fonts. Match the em,
        // so a borrowed character is as large as the ones around it.
        let scale = PxScale::from(size * em(primary) / em(font));
        let scaled = font.as_scaled(scale);
        if let Some(previous) = glyphs.last() {
            caret += tracking;
            if std::ptr::eq(previous.font, font) {
                caret += scaled.kern(previous.id, id);
            }
        }
        glyphs.push(Placed {
            font,
            id,
            scale,
            x: caret,
        });
        caret += scaled.h_advance(id);
    }
    (glyphs, caret)
}

/// Whether any font was found. The status cluster collapses to just its
/// indicator when there is none, rather than leaving a gap where text would
/// have been.
pub fn available() -> bool {
    font(Weight::Regular).is_some()
}

/// Whether `weight` has a real glyph for every character of `text`.
///
/// Display names can carry letters Bahnschrift does not cover. The whole
/// name is drawn in Segoe UI then, rather than changing face mid-word.
pub fn covers(text: &str, weight: Weight) -> bool {
    font(weight).is_some_and(|font| {
        text.chars()
            .all(|ch| ch.is_whitespace() || font.glyph_id(ch).0 != 0)
    })
}

/// Width of `text` if drawn at `size`, in the same units as `size`.
pub fn width(text: &str, size: f32, weight: Weight) -> f32 {
    width_tracked(text, size, weight, 0.0)
}

/// Width with `tracking` added between characters.
pub fn width_tracked(text: &str, size: f32, weight: Weight, tracking: f32) -> f32 {
    layout(text, size, weight, tracking).1
}

/// Shorten `text` with an ellipsis until it fits in `max`.
pub fn ellipsize(text: &str, size: f32, weight: Weight, max: f32) -> String {
    if width(text, size, weight) <= max {
        return text.to_owned();
    }
    let mut fitted = text.to_owned();
    while !fitted.is_empty() && width(&format!("{fitted}…"), size, weight) > max {
        fitted.pop();
    }
    format!("{}…", fitted.trim_end())
}

/// Height of a capital letter: what short labels are centred by.
///
/// Cap height rather than the full ascent: centring on the ascent leaves
/// text sitting noticeably low, because most of it is empty space above the
/// capitals reserved for accents. Measured from each font, because `size` is
/// a line height and capitals fill 53% of Segoe UI's but 70% of
/// Bahnschrift's; one shared ratio left every Segoe label low.
pub fn cap_height(size: f32, weight: Weight) -> f32 {
    static RATIOS: [OnceLock<f32>; 4] = [const { OnceLock::new() }; 4];
    size * RATIOS[weight as usize].get_or_init(|| {
        font(weight)
            .and_then(|font| {
                let capital = font.outline(font.glyph_id('H'))?;
                Some(capital.bounds.height().abs() / font.height_unscaled())
            })
            .unwrap_or(0.55)
    })
}

/// Draw `text` with its baseline at `y`, left edge at `x`.
pub fn draw(
    pixmap: &mut Pixmap,
    x: f32,
    y: f32,
    text: &str,
    size: f32,
    weight: Weight,
    color: Color,
) {
    draw_tracked(pixmap, x, y, text, size, weight, color, 0.0);
}

/// Draw with `tracking` added between characters, for letter-spaced labels.
#[allow(clippy::too_many_arguments)]
pub fn draw_tracked(
    pixmap: &mut Pixmap,
    x: f32,
    y: f32,
    text: &str,
    size: f32,
    weight: Weight,
    color: Color,
    tracking: f32,
) {
    draw_clipped(
        pixmap,
        x,
        y,
        text,
        size,
        weight,
        color,
        tracking,
        f32::INFINITY,
    );
}

/// Draw, keeping every pixel left of `clip`: for labels revealed by a panel
/// that is still growing.
#[allow(clippy::too_many_arguments)]
pub fn draw_clipped(
    pixmap: &mut Pixmap,
    x: f32,
    y: f32,
    text: &str,
    size: f32,
    weight: Weight,
    color: Color,
    tracking: f32,
    clip: f32,
) {
    if color.alpha() <= 0.0 {
        return;
    }
    for placed in layout(text, size, weight, tracking).0 {
        let glyph = placed
            .id
            .with_scale_and_position(placed.scale, ab_glyph::point(x + placed.x, y));
        if let Some(outlined) = placed.font.outline_glyph(glyph) {
            let bounds = outlined.px_bounds();
            if bounds.max.x >= 0.0
                && bounds.max.y >= 0.0
                && bounds.min.x < pixmap.width() as f32
                && bounds.min.y < pixmap.height() as f32
            {
                outlined.draw(|gx, gy, coverage| {
                    let px = bounds.min.x as i32 + gx as i32;
                    if (px as f32) < clip {
                        blend(pixmap, px, bounds.min.y as i32 + gy as i32, color, coverage);
                    }
                });
            }
        }
    }
}

/// Source-over blend of a single pixel.
///
/// tiny-skia's buffer is premultiplied, so the source has to be premultiplied
/// by the same alpha before it is mixed in.
fn blend(pixmap: &mut Pixmap, x: i32, y: i32, color: Color, coverage: f32) {
    let width = pixmap.width() as i32;
    let height = pixmap.height() as i32;
    if x < 0 || y < 0 || x >= width || y >= height {
        return;
    }
    let alpha = color.alpha() * coverage.clamp(0.0, 1.0);
    if alpha <= 0.0 {
        return;
    }

    let index = (y as usize * width as usize + x as usize) * 4;
    let data = pixmap.data_mut();
    let inverse = 1.0 - alpha;
    for (offset, channel) in [color.red(), color.green(), color.blue(), 1.0]
        .into_iter()
        .enumerate()
    {
        let source = channel * alpha;
        let destination = data[index + offset] as f32 / 255.0;
        data[index + offset] = ((source + destination * inverse) * 255.0).round() as u8;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rows(text: &str, size: f32, weight: Weight, baseline: f32) -> (f32, f32) {
        let mut pixmap = Pixmap::new(400, 300).unwrap();
        draw(
            &mut pixmap,
            40.0,
            baseline,
            text,
            size,
            weight,
            Color::WHITE,
        );
        let inked: Vec<u32> = (0..300)
            .filter(|y| (0..400).any(|x| pixmap.pixel(x, *y).unwrap().alpha() > 128))
            .collect();
        (inked[0] as f32, *inked.last().unwrap() as f32 + 1.0)
    }

    #[test]
    fn labels_centred_by_cap_height_are_centred_in_every_face() {
        // One ratio stood in for all four fonts and matched only Bahnschrift.
        // Every Segoe UI label sat a tenth of its size below the middle of
        // its button or pill, plainest at 200% scaling.
        for weight in [
            Weight::Regular,
            Weight::Semibold,
            Weight::Display,
            Weight::Mono,
        ] {
            let baseline = 150.0 + cap_height(100.0, weight) / 2.0;
            let (top, bottom) = rows("H", 100.0, weight, baseline);
            let centre = (top + bottom) / 2.0;
            assert!((centre - 150.0).abs() <= 1.0, "{weight:?}: {centre}");
        }
    }

    #[test]
    fn names_segoe_has_no_glyphs_for_are_drawn_in_a_font_that_does() {
        // A Japanese or Korean display name was a row of identical boxes.
        // Two different characters only look alike when neither was found.
        let ink = |text: &str| {
            let mut pixmap = Pixmap::new(80, 80).unwrap();
            draw(
                &mut pixmap,
                10.0,
                55.0,
                text,
                50.0,
                Weight::Semibold,
                Color::WHITE,
            );
            pixmap
        };
        let missing = ink("\u{10FFFD}");
        for text in ["さ", "桜", "한", "☆"] {
            let glyph = ink(text);
            assert!(glyph.pixels().iter().any(|pixel| pixel.alpha() > 128));
            assert!(glyph != missing, "{text} has no glyph");
        }
        // Joiners and variation selectors add neither a box nor any width.
        assert_eq!(
            width("a\u{FE0F}\u{200D}", 20.0, Weight::Regular),
            width("a", 20.0, Weight::Regular)
        );
    }

    #[test]
    fn a_shortened_label_fits_and_says_so() {
        let name = "an extraordinarily long display name that goes on and on";
        for max in [200.0, 60.0] {
            let fitted = ellipsize(name, 22.0, Weight::Display, max);
            assert!(fitted.ends_with('…'));
            assert!(width(&fitted, 22.0, Weight::Display) <= max);
        }
        assert_eq!(ellipsize("Maya", 22.0, Weight::Display, 200.0), "Maya");
    }
}
