//! The mark: the neon orange ring, and the states it can be in.
//!
//! ## Why this is a still image and not an animated one
//!
//! This module used to bake the mark's motion into a 44-frame image sheet:
//! rays swept out of the scanlines, and a halo built from a blur of the mark's
//! own alpha breathed underneath. It looked good and it cost **14.5% of a CPU
//! core, permanently**, any time the window was open.
//!
//! Measured on this machine, release build, window open on Home:
//!
//! | | CPU, one core |
//! |---|---|
//! | nothing animating | 0.62% |
//! | grid drifting, mark still | 0.78% |
//! | grid still, mark as an image sheet | 15.14% |
//!
//! A div-based animation is essentially free because GPUI re-renders the tree
//! anyway; an animated `RenderImage` is not, because every frame is a distinct
//! sprite-atlas tile and cycling them re-uploads roughly 3 MB/s to the GPU for
//! as long as the window is visible.
//!
//! So the motion moved out of the pixels and into the scene graph: one still
//! frame, uploaded once, with a GPU-rendered glow breathing behind it. Same
//! intent, two orders of magnitude cheaper.

use super::theme::{motion, BG, MARK_BRAND, MARK_HERO, ORANGE};
use gpui::{div, prelude::*, px, rgb, Animation, AnimationExt, SharedString};
use std::collections::HashMap;
use std::time::Duration;

/// What the mark is doing.
///
/// The boards give the logo five states. Three are here, because three are
/// things this app can actually be. Hover and active are interaction states,
/// and the mark is not a control on any screen - the titlebar block it sits in
/// is a drag region, and the hero instance is decoration. Animating either on
/// hover would promise a click that never lands.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum LogoState {
    /// The app is open and nothing in particular is happening. Still breathing:
    /// at hero size the mark is the largest thing on the screen, and a frozen
    /// logo above a drifting grid reads as an image that failed to load.
    Idle,
    /// Waiting on something outside the app, like a browser finishing a login.
    Loading,
}

/// The glow behind the mark: how bright, and how slowly it breathes.
struct Aura {
    /// Peak opacity of the halo.
    strength: f32,
    /// One full breath.
    period: Duration,
    /// Diameter of the outermost ring, as a multiple of the mark's box.
    spread: f32,
}

impl LogoState {
    fn aura(self) -> Aura {
        match self {
            // Slow and dim. Present enough that the mark is clearly lit rather
            // than painted, faint enough to ignore while reading the cards.
            LogoState::Idle => Aura {
                strength: 0.30,
                period: motion::BREATH * 3,
                spread: 1.35,
            },
            // Quick and shallow: the visual equivalent of a spinner, without
            // anything actually spinning.
            LogoState::Loading => Aura {
                strength: 0.42,
                period: motion::BREATH,
                spread: 1.15,
            },
        }
    }
}

/// Below this the full-size artwork is drawn bare. A halo around a small mark
/// is a smudge, and it would put a permanent repaint behind every screen in the
/// app rather than just the one with a hero on it. The titlebar uses a separate
/// vector mark and never schedules this aura.
const HERO: f32 = 64.0;

const _: () = assert!(HERO > 44.0);

// Every mark that carries a state has to be big enough to show one.
//
// Below `HERO` the aura is dropped, so a state-carrying call site under the
// threshold renders correctly and animates nothing - no warning, no failure,
// just a "waiting for Discord" mark sitting perfectly still. That shipped once
// at 60px against a 64px threshold. Checked at compile time rather than in a
// test, because there is no version of this that should ever build.
const _: () = assert!(MARK_BRAND >= HERO);
const _: () = assert!(MARK_HERO >= HERO);

/// The larger logo artwork: one frame, decoded once, uploaded to the sprite
/// atlas once, and reused by the hero and sign-in instances.
fn mark() -> Option<std::sync::Arc<gpui::RenderImage>> {
    static MARK: std::sync::OnceLock<Option<std::sync::Arc<gpui::RenderImage>>> =
        std::sync::OnceLock::new();
    MARK.get_or_init(|| {
        let decoded = image::load_from_memory(include_bytes!("../../../../assets/logo.png"))
            .ok()?
            .into_rgba8();
        let (width, height) = decoded.dimensions();
        let mut raw = decoded.into_raw();
        // GPUI wants BGRA; the PNG decodes as RGBA.
        for pixel in raw.as_chunks_mut::<4>().0 {
            pixel.swap(0, 2);
        }
        let buffer = image::RgbaImage::from_raw(width, height, raw)?;
        Some(std::sync::Arc::new(gpui::RenderImage::new(vec![
            image::Frame::new(buffer),
        ])))
    })
    .clone()
}

/// The halo, as a stack of translucent rings.
///
/// Not a box shadow. GPUI has one, it blurs on the GPU, and it is the single
/// most expensive thing this app can draw: one shadow at a 40px blur radius
/// measured at **13.5% of a core**, per frame, whether or not it was moving.
/// Six overlapping quads cost nothing measurable and, at these opacities,
/// stack into a falloff that is indistinguishable from a blur at arm's length.
///
/// Rings rather than discs since the mark became a neon ring: discs filled
/// its hollow middle with light and turned it into a glowing coin. Rings of
/// growing width centred on the tube spill light both outward and inward the
/// way a lit tube does.
fn aura(state: LogoState, px_size: f32, epoch: u64, moving: bool) -> gpui::AnyElement {
    const STEPS: usize = 6;
    /// The tube's centre line, as a fraction of the mark's box: matches the
    /// artwork in `assets/logo.png`.
    const TUBE: f32 = 0.795;
    let Aura {
        strength,
        period,
        spread,
    } = state.aura();

    let mut stack = div()
        .absolute()
        .inset_0()
        .flex()
        .items_center()
        .justify_center();
    for step in 0..STEPS {
        // The widest, faintest ring first.
        let t = step as f32 / (STEPS - 1) as f32;
        let width = px_size * (0.12 + (spread - 1.0) * 0.9 * (1.0 - t));
        let diameter = px_size * TUBE + width;
        stack = stack.child(
            div()
                .absolute()
                .w(px(diameter))
                .h(px(diameter))
                .rounded_full()
                .border(px(width))
                .border_color(rgb(ORANGE))
                // Each ring is faint; six of them overlapping are not.
                .opacity(0.05 + 0.04 * t),
        );
    }
    if moving {
        stack
            .with_animation(
                SharedString::from(format!("aura-{}-{epoch}", state as u8)),
                // The same curve the live dot uses, so everything in the app
                // that breathes breathes together.
                Animation::new(period)
                    .repeat()
                    .with_easing(gpui::pulsating_between(0.35, 1.0)),
                move |element, delta| element.opacity(delta * strength),
            )
            .into_any_element()
    } else {
        // Parked at the middle of the breath rather than at either end, so
        // regaining focus resumes rather than jumps.
        stack.opacity(strength * 0.7).into_any_element()
    }
}

pub(crate) fn logo(px_size: f32, state: LogoState, epoch: u64, moving: bool) -> impl IntoElement {
    let image = match mark() {
        Some(image) => gpui::img(image)
            .id(SharedString::from("logo"))
            .w(px(px_size))
            .h(px(px_size))
            .into_any_element(),
        // If the asset ever fails to decode, a plain disc beats nothing.
        None => div()
            .w(px(px_size))
            .h(px(px_size))
            .rounded_full()
            .bg(rgb(ORANGE))
            .into_any_element(),
    };

    div()
        .relative()
        .flex()
        .items_center()
        .justify_center()
        .w(px(px_size))
        .h(px(px_size))
        .flex_shrink_0()
        // The halo first, so the mark paints over it.
        .children((px_size >= HERO).then(|| aura(state, px_size, epoch, moving)))
        // A dark disc inside the ring, so the ambient field's glyphs do not
        // crawl through its hollow middle; the mark read as a smudged donut
        // over the backdrop without it. Too small to matter in the titlebar.
        .children((px_size >= 32.0).then(|| {
            div()
                .absolute()
                .size(px(px_size * 0.74))
                .rounded_full()
                .bg(rgb(BG))
                .opacity(0.9)
        }))
        .child(image)
}

const TITLEBAR_ICON_SIZES: [u16; 10] = [16, 20, 24, 32, 40, 48, 64, 96, 128, 256];

/// Pick an ICO frame at least as large as the titlebar's physical pixel size.
/// Windows does the same for the taskbar and tray; using its artwork keeps the
/// custom titlebar from becoming a different logo at each display scale.
fn titlebar_icon_size(logical_size: f32, scale_factor: f32) -> u16 {
    let physical_size = (logical_size * scale_factor).ceil() as u16;
    TITLEBAR_ICON_SIZES
        .iter()
        .copied()
        .find(|size| *size >= physical_size)
        .unwrap_or(256)
}

/// Extract one exact frame from the multi-resolution icon resource. The image
/// crate decodes a one-entry ICO, so the full-size window icon cannot be chosen
/// and then blurred down for the titlebar.
fn titlebar_icon_frame(size: u16) -> image::RgbaImage {
    let source = include_bytes!("../../../../assets/icon.ico");
    let count = u16::from_le_bytes([source[4], source[5]]) as usize;
    for index in 0..count {
        let start = 6 + index * 16;
        let width = if source[start] == 0 {
            256
        } else {
            u16::from(source[start])
        };
        let height = if source[start + 1] == 0 {
            256
        } else {
            u16::from(source[start + 1])
        };
        if (width, height) != (size, size) {
            continue;
        }

        let length = u32::from_le_bytes(
            source[start + 8..start + 12]
                .try_into()
                .expect("ICO entry length"),
        ) as usize;
        let offset = u32::from_le_bytes(
            source[start + 12..start + 16]
                .try_into()
                .expect("ICO entry offset"),
        ) as usize;
        let mut single = Vec::with_capacity(22 + length);
        single.extend_from_slice(&source[..4]);
        single.extend_from_slice(&1u16.to_le_bytes());
        single.extend_from_slice(&source[start..start + 12]);
        single.extend_from_slice(&22u32.to_le_bytes());
        single.extend_from_slice(&source[offset..offset + length]);
        return image::load_from_memory_with_format(&single, image::ImageFormat::Ico)
            .expect("valid embedded icon frame")
            .into_rgba8();
    }
    panic!("the embedded app icon has no {size}px frame")
}

fn titlebar_icons() -> &'static HashMap<u16, std::sync::Arc<gpui::RenderImage>> {
    static ICONS: std::sync::OnceLock<HashMap<u16, std::sync::Arc<gpui::RenderImage>>> =
        std::sync::OnceLock::new();
    ICONS.get_or_init(|| {
        TITLEBAR_ICON_SIZES
            .into_iter()
            .map(|size| {
                let decoded = titlebar_icon_frame(size);
                let (width, height) = decoded.dimensions();
                let mut raw = decoded.into_raw();
                // GPUI wants BGRA; the ICO decoder returns RGBA.
                for pixel in raw.as_chunks_mut::<4>().0 {
                    pixel.swap(0, 2);
                }
                let image = image::RgbaImage::from_raw(width, height, raw)
                    .expect("icon frame dimensions stay intact");
                (
                    size,
                    std::sync::Arc::new(gpui::RenderImage::new(vec![image::Frame::new(image)])),
                )
            })
            .collect()
    })
}

/// Draw the same multi-resolution artwork Windows uses for the app icon.
pub(crate) fn titlebar_mark(size: f32, scale_factor: f32) -> impl IntoElement {
    let image = titlebar_icons()
        .get(&titlebar_icon_size(size, scale_factor))
        .expect("selected app icon frame is embedded")
        .clone();
    div()
        .flex()
        .items_center()
        .justify_center()
        .flex_shrink_0()
        .size(px(size))
        .child(gpui::img(image).w(px(size)).h(px(size)))
}

#[cfg(test)]
mod tests {
    use super::*;

    const EVERY: [LogoState; 2] = [LogoState::Idle, LogoState::Loading];

    /// Waiting has to read as different from resting, or a sign-in in progress
    /// looks like nothing is happening.
    #[test]
    fn the_glow_separates_loading_from_idle() {
        let idle = LogoState::Idle.aura();
        let loading = LogoState::Loading.aura();
        assert!(
            loading.strength > idle.strength,
            "loading is no brighter than idle"
        );
        assert!(
            loading.period < idle.period,
            "loading breathes no faster than idle"
        );
    }

    /// Every state must actually move. A strength of zero or a period of zero
    /// is a state that renders as a still image with extra steps.
    #[test]
    fn every_state_breathes() {
        for state in EVERY {
            let aura = state.aura();
            assert!(aura.strength > 0.0, "a state with no glow");
            assert!(aura.period > Duration::ZERO, "a glow with no breath");
            assert!(
                aura.spread > 1.0,
                "a glow that does not reach past the mark"
            );
        }
    }

    /// The mark is compiled in, so decoding it cannot fail at runtime - and it
    /// must stay a single frame. An animated sheet here is what cost 14.5% of
    /// a core, and nothing about the call sites would reveal the regression.
    #[test]
    fn the_mark_is_one_frame() {
        let image = mark().expect("the mark is compiled in, so it always decodes");
        assert_eq!(
            image.frame_count(),
            1,
            "the mark became an animated sheet again; see this module's header \
             for what that costs"
        );
    }

    #[test]
    fn titlebar_uses_the_matching_app_icon_frame_at_each_display_scale() {
        // The titlebar used to draw a separate vector approximation, which
        // changed its proportions beside the real icon and rasterized unevenly.
        for (scale, expected) in [
            (1.0, 24),
            (1.25, 32),
            (1.5, 40),
            (1.75, 40),
            (2.0, 48),
            (2.5, 64),
            (3.0, 96),
        ] {
            let selected = titlebar_icon_size(crate::ui::MARK_TITLEBAR, scale);
            assert_eq!(selected, expected, "at {scale}x display scaling");
            assert!(selected as f32 >= crate::ui::MARK_TITLEBAR * scale);

            let image = titlebar_icon_frame(selected);
            assert_eq!(
                image.dimensions(),
                (u32::from(selected), u32::from(selected))
            );
            assert_eq!(
                titlebar_icons()
                    .get(&selected)
                    .expect("selected frame is cached")
                    .frame_count(),
                1
            );
        }
    }
}
