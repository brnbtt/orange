//! Design tokens: colour, type, metrics and motion.
//!
//! Everything visual in the client resolves to something in this file. The
//! video overlay in the `orange` crate mirrors these values by hand, in
//! floats, because tiny-skia and GPUI share no colour type - `overlay/raster.rs`
//! carries the hex on each line so the two can be diffed by eye.

use gpui::{div, prelude::*, px, rgb, Animation, AnimationExt, FontWeight, SharedString};
use std::time::Duration;

// Neutrals and orange from the identity boards, plus colors for app states.
pub(crate) const BG: u32 = 0x0d0d10;
pub(crate) const SURFACE: u32 = 0x1a1a1d;
pub(crate) const SURFACE_HOVER: u32 = 0x232327;
pub(crate) const BORDER: u32 = 0x2a2a2e;
pub(crate) const BORDER_HOVER: u32 = 0x3a3a40;
/// A border that is present but inert, for a control whose space is reserved
/// while it has nothing to do.
pub(crate) const BORDER_DIM: u32 = 0x1f1f23;
pub(crate) const TEXT: u32 = 0xe6e0d1;
pub(crate) const MUTED: u32 = 0x99948a;
pub(crate) const FAINT: u32 = 0x66625b;
pub(crate) const ORANGE: u32 = 0xff5a1f;
pub(crate) const ORANGE_HOT: u32 = 0xff6f38;
pub(crate) const ORANGE_DIM: u32 = 0x8a3110;
/// Orange burnt down to a surface, for the one panel that has to read as ours
/// without becoming a second accent.
pub(crate) const ORANGE_WASH: u32 = 0x241608;
/// A lighter amber for pixels over the update toast's warm surface.
pub(crate) const UPDATE_AMBER: u32 = 0xffbb69;
/// The darkest value on the board. Text on an orange fill, and the letterbox
/// behind a preview - both want the same thing, which is to be the floor.
pub(crate) const INK: u32 = 0x070708;
pub(crate) const SUCCESS: u32 = 0x22c55e;
pub(crate) const SUCCESS_WASH: u32 = 0x13231b;
pub(crate) const SUCCESS_EDGE: u32 = 0x387652;
pub(crate) const WATCHING: u32 = 0xfacc15;
pub(crate) const DANGER: u32 = 0xef4444;
pub(crate) const DANGER_WASH: u32 = 0x2a1210;
pub(crate) const DANGER_EDGE: u32 = 0x4a1e1c;
/// Only the close button turns red under the cursor, so it is the one control
/// that says what it does before it is clicked.
pub(crate) const DANGER_HOVER: u32 = 0x9a2e2e;
/// Sunk below the surface: the track a segmented control or switch sits in.
pub(crate) const WELL: u32 = 0x111114;
/// Lifted above the surface: the selected segment riding in its well.
pub(crate) const RAISED: u32 = 0x29292f;
/// The hairline between rows inside one grouped card. Quieter than `BORDER`,
/// so a group reads as one object rather than a stack of boxes.
pub(crate) const DIVIDER: u32 = 0x222226;

/// The wordmark, spelled with real spaces.
///
/// GPUI has no letter-spacing, so the tracking on the boards is the string
/// itself. It is a logotype rather than a word, which is the one place that
/// trade is worth making: nothing wraps it, ellipsises it or selects it.
pub(crate) const WORDMARK: &str = "O R A N G E";

/// The window, at the one size it is ever drawn.
///
/// It used to be four sizes - 400x540, 400x660, 480x640 and 576x660 - with a
/// `window.resize` on every screen change. The inconsistency was the visible
/// half of the problem; two things in GPUI's Windows backend made it worse.
/// `resize` calls `SetWindowPos` with `SWP_NOMOVE`, so every change anchored
/// the top-left corner and walked the panel rightward across the display
/// instead of growing about its centre. And it defers that call to the next
/// executor tick while the new screen lays out immediately, so entering the
/// picker rendered its two-column grid inside a 400px window for a frame,
/// wrapped it to one column, then reflowed once the window caught up.
///
/// One size removes the resize call, and with it all three. The width is set
/// by the picker, which is the only screen that needs two columns; the height
/// by the home hero, which was squeezed to a third of its height at 540.
pub(crate) const WINDOW_WIDTH: f32 = 480.0;
pub(crate) const WINDOW_HEIGHT: f32 = 660.0;

/// The `px_5` gutter on each side of every screen's content column.
const GUTTER: f32 = 20.0;
/// The `gap_3` between the picker's two columns.
const COLUMN_GAP: f32 = 12.0;

/// The content column, inside the gutters. Any element that wants to be as
/// wide as a screen gets is this wide.
pub(crate) const CONTENT_WIDTH: f32 = WINDOW_WIDTH - 2.0 * GUTTER;

/// A picker card is half the content column. One pixel comes off each so the
/// pair sums to less than the row rather than exactly filling it, leaving the
/// wrap something to absorb.
pub(crate) const PICKER_CARD_WIDTH: f32 = (CONTENT_WIDTH - COLUMN_GAP) / 2.0 - 1.0;
/// The preview is the card at 16:9, which is the aspect the thumbnails are
/// captured at, so the image fills the well exactly instead of being clipped.
pub(crate) const PICKER_PREVIEW_HEIGHT: f32 = PICKER_CARD_WIDTH * 9.0 / 16.0;
/// The title, process/dimension meta, and cursor checkbox each own a row.
/// Keep the band tall enough that a long title can ellipsize without compressing
/// or overlapping the control beneath it.
///
/// Three lines of 12 px text at GPUI's 1.618 line height, the checkbox's own
/// padding and the gaps come to 70. At 64 the column overflowed, and flex took
/// the difference out of the two text rows, cutting their descenders.
pub(crate) const PICKER_DETAILS_HEIGHT: f32 = 76.0;
pub(crate) const PICKER_CARD_HEIGHT: f32 = PICKER_PREVIEW_HEIGHT + PICKER_DETAILS_HEIGHT;

/// The whole-screen entry sits above the grid as a row rather than a card, so
/// its thumbnail is small and beside the text.
pub(crate) const SCREEN_THUMB_HEIGHT: f32 = 54.0;
/// The row itself, shared with its loading placeholder. The placeholder was
/// sized by its thumbnail alone and stood 17 px shorter than the row that
/// replaced it, so the grid dropped when enumeration finished.
pub(crate) const SCREEN_ROW_HEIGHT: f32 = 90.0;

/// The live source preview on the streaming screen.
///
/// Bounded so the image is never wider than the content column: at 16:9 this
/// is 427 against a column of 440. It used to be a flat 220 applied with
/// `w_full`, which stretched a 16:9 capture to 2:1 and squashed the picture by
/// about a ninth.
pub(crate) const STREAM_PREVIEW_HEIGHT: f32 = 240.0;

/// Height of the custom titlebar. The toast layer hangs directly below it, so
/// the two have to agree.
pub(crate) const TITLEBAR_HEIGHT: f32 = 44.0;

// Both of these relate constants to each other, so they are checked at compile
// time rather than in a test - a runtime assertion on two constants can only
// ever fail after shipping.
//
// The picker is the only screen that needs two columns, and it is what sets
// WINDOW_WIDTH. Narrowing the window without narrowing the card would wrap the
// second card onto a row of its own, which reads as a layout bug rather than a
// size that no longer fits.
const _: () = assert!(
    2.0 * PICKER_CARD_WIDTH + COLUMN_GAP <= CONTENT_WIDTH,
    "two picker cards no longer fit across the content column"
);
// The stream preview is sized by height with its width left to follow, so one
// any taller would be clipped at the sides by the well's `overflow_hidden`
// instead of letterboxed inside it.
const _: () = assert!(
    STREAM_PREVIEW_HEIGHT * 16.0 / 9.0 <= CONTENT_WIDTH,
    "the stream preview is wider than the content column"
);

/// The three sizes the mark is drawn at. The titlebar uses a frame selected
/// from the shared ICO; the larger marks use the shared PNG artwork.
///
/// Named rather than written at the call sites, because two of them carry a
/// state and one does not, and the difference is a threshold inside `mark`
/// rather than anything visible here. The sign-in mark was 60px against a
/// 64px threshold for exactly one build: it rendered, it looked fine, and the
/// "waiting for Discord" animation silently did nothing. `ui::mark` has a test
/// that holds these to the threshold.
pub(crate) const MARK_TITLEBAR: f32 = 22.0;
pub(crate) const MARK_BRAND: f32 = 76.0;
pub(crate) const MARK_HERO: f32 = 104.0;

/// The app's motion vocabulary.
///
/// Two durations, not five. Every animation here used to name its own number -
/// 160, 180, 200, 260, 1600 - with no reason for any of them being different,
/// which is how the app ended up feeling assembled rather than designed.
///
/// Everything that appears shares one decelerating curve. Note that eased is
/// not slower: `ease_out_quint` front-loads the change, so 220ms eased reads
/// faster than the 200ms linear fades it replaces.
pub(crate) mod motion {
    use std::time::Duration;

    /// A detail changing in place: a line of text, a value.
    pub const QUICK: Duration = Duration::from_millis(140);
    /// Anything arriving: a card, a toast, a thumbnail, a whole screen.
    pub const ENTER: Duration = Duration::from_millis(220);
    /// A control moving between its own states: a switch knob, the indicator
    /// under a segmented choice. Longer than `ENTER` because the eye follows
    /// the travel rather than just noticing the arrival.
    pub const SLIDE: Duration = Duration::from_millis(280);
    /// A whole screen arriving. The longest entrance, because the most moves.
    pub const SCREEN: Duration = Duration::from_millis(340);
    /// How much longer each successive item in a group takes. Same start,
    /// staggered finish, because GPUI has no delay primitive.
    pub const STAGGER: Duration = Duration::from_millis(60);
    /// One breath of the live indicator.
    pub const BREATH: Duration = Duration::from_millis(1_600);

    /// Honor Windows' Animation effects preference for client-area motion.
    ///
    /// Asked by every entrance and hover in a frame, so the answer is kept for
    /// a second rather than fetched from Windows each time.
    pub(crate) fn animations_enabled() -> bool {
        use std::cell::Cell;
        use std::time::Instant;

        thread_local! {
            static CHECKED: Cell<Option<(Instant, bool)>> = const { Cell::new(None) };
        }
        CHECKED.with(|checked| match checked.get() {
            Some((at, enabled)) if at.elapsed() < Duration::from_secs(1) => enabled,
            _ => {
                let enabled = read_animations_enabled();
                checked.set(Some((Instant::now(), enabled)));
                enabled
            }
        })
    }

    fn read_animations_enabled() -> bool {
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
}

/// Play `place` from 0 to 1 on the shared entrance curve, or go straight to
/// the settled element when animation effects are off in Windows.
///
/// Hover fills, switches and toasts already honoured that setting while every
/// screen, row and card kept sliding, so turning it off only half worked.
fn enter<E>(
    id: impl Into<SharedString>,
    duration: Duration,
    element: E,
    place: impl Fn(E, f32) -> E + 'static,
) -> gpui::AnimationElement<E>
where
    E: IntoElement + 'static,
{
    let still = !motion::animations_enabled();
    // Not zero: GPUI divides by the duration.
    let duration = if still {
        Duration::from_nanos(1)
    } else {
        duration
    };
    element.with_animation(
        id.into(),
        Animation::new(duration).with_easing(gpui::ease_out_quint()),
        move |element, delta| place(element, if still { 1.0 } else { delta }),
    )
}

/// Fade an element in on the shared entrance curve.
///
/// Every arrival in the app goes through here, so how the app feels is one
/// edit rather than seven, and no call site can quietly invent its own timing.
pub(crate) fn appear<E>(
    id: impl Into<SharedString>,
    duration: Duration,
    element: E,
) -> gpui::AnimationElement<E>
where
    E: IntoElement + Styled + 'static,
{
    enter(id, duration, element, |element, delta| {
        element.opacity(delta)
    })
}

/// How far a rising element travels, in pixels.
const RISE: f32 = 6.0;

/// Fade an element in while it settles up into place.
///
/// The offset is a relative `top`, which moves the painted box without
/// changing its layout, so nothing around it reflows while it travels. That
/// is what makes this safe inside a scroll container, where a margin-based
/// slide would re-lay out the whole list on every frame.
pub(crate) fn rise<E>(
    id: impl Into<SharedString>,
    duration: Duration,
    element: E,
) -> gpui::AnimationElement<E>
where
    E: IntoElement + Styled + 'static,
{
    enter(id, duration, element, |element, delta| {
        element.opacity(delta).top(px(RISE * (1.0 - delta)))
    })
}

/// Fade an element in while it slides `from_x` pixels sideways into place.
///
/// Screens use it to say which way you went: forward slides in from the
/// right, back from the left. Like `rise`, the offset is a relative position,
/// so it moves the painted box without reflowing anything around it.
pub(crate) fn slide_in<E>(
    id: impl Into<SharedString>,
    duration: Duration,
    from_x: f32,
    element: E,
) -> gpui::AnimationElement<E>
where
    E: IntoElement + Styled + 'static,
{
    enter(id, duration, element, move |element, delta| {
        element.opacity(delta).left(px(from_x * (1.0 - delta)))
    })
}

/// The first `count` items of a list arrive one after another, each a
/// little later than the last; the rest arrive with the last of them, so a
/// long list does not take seconds to finish appearing.
pub(crate) fn stagger(index: usize) -> Duration {
    motion::ENTER + motion::STAGGER * index.min(6) as u32
}

pub(crate) fn label(text: impl Into<SharedString>, color: u32) -> gpui::Div {
    div().text_color(rgb(color)).child(text.into())
}

/// Hold text to one line that ends in "…" when it does not fit.
///
/// Use this rather than `whitespace_nowrap` with `text_ellipsis`. With nowrap,
/// GPUI 0.2 keeps the size from its first, unconstrained measurement and never
/// truncates again when flex narrows the box, so long names and window titles
/// were cut mid-letter instead.
///
/// The text has to be what gives the box its width, or sit in one that has a
/// width already. Beside other text in a row that is itself sized by content,
/// it can be measured narrow first and stay that way.
pub(crate) trait OneLine: Styled + Sized {
    fn one_line(self) -> Self {
        self.line_clamp(1).text_ellipsis()
    }
}

impl<T: Styled> OneLine for T {}

/// Technical microcopy from the identity board: compact, monospaced and used
/// only for orientation/status so body text remains easy to scan.
pub(crate) fn micro(text: impl Into<SharedString>, color: u32) -> gpui::Div {
    label(text, color)
        .font_family("Cascadia Mono")
        .text_size(px(10.0))
        .font_weight(FontWeight::MEDIUM)
}

/// A title: screen headings and card titles.
pub(crate) fn heading(text: impl Into<SharedString>, size: f32) -> gpui::Div {
    label(text, TEXT)
        .font_family("Bahnschrift")
        .text_size(px(size))
        .font_weight(FontWeight::SEMIBOLD)
}

pub(crate) fn wordmark(size: f32) -> gpui::Div {
    label(WORDMARK, ORANGE)
        .font_family("Bahnschrift")
        .text_size(px(size))
        .font_weight(FontWeight::SEMIBOLD)
}

/// The brand ring in miniature, for marking a heading: the same neon ring as
/// the app icon, with a faint outer ring standing in for its glow.
pub(crate) fn ring_mark(size: f32) -> gpui::Div {
    div()
        .flex()
        .items_center()
        .justify_center()
        .flex_shrink_0()
        .size(px(size + 4.0))
        .rounded_full()
        .border_1()
        .border_color(rgb(ORANGE_DIM))
        .child(
            div()
                .size(px(size))
                .rounded_full()
                .border(px((size * 0.22).max(1.5)))
                .border_color(rgb(ORANGE)),
        )
}

/// Bring a whole screen in. Forward moves slide in from the right and back
/// moves from the left, so the direction of travel is felt, not just seen in
/// the breadcrumb. Keyed per screen so each arrival replays.
pub(crate) fn fade_in(
    id: impl Into<SharedString>,
    back: bool,
    element: gpui::AnyElement,
) -> impl IntoElement {
    slide_in(
        id,
        motion::SCREEN,
        if back { -18.0 } else { 18.0 },
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h(px(0.0))
            .child(element),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const _: () = assert!(
        PICKER_DETAILS_HEIGHT >= 72.0,
        "the fixed picker details band must fit title, meta and checkbox"
    );

    #[test]
    fn picker_cards_use_content_height_instead_of_filling_the_viewport() {
        assert_eq!(
            PICKER_CARD_HEIGHT,
            PICKER_PREVIEW_HEIGHT + PICKER_DETAILS_HEIGHT
        );
    }
}
