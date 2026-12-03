//! Reusable controls: buttons, pills, cards, rows, chrome.
//!
//! Nothing here knows what screen it is on. If a control needs to know, it
//! belongs in `view.rs` instead.

use super::{
    focus_ring::FocusRingExt,
    hover_wash::{HoverWash, RADIUS_MD},
    theme::*,
};
use gpui::{div, prelude::*, px, rgb, Animation, AnimationExt, FontWeight, SharedString};

/// Small square affordance on a toast: collapse, expand, or dismiss.
pub(crate) fn toast_toggle(id: &'static str, glyph: &'static str) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .flex()
        .flex_shrink_0()
        .items_center()
        .justify_center()
        .w(px(20.0))
        .h(px(20.0))
        .rounded_md()
        .text_xs()
        .text_color(rgb(MUTED))
        .cursor_pointer()
        .hover(|style| style.text_color(rgb(TEXT)))
        .focus_ring(|style| style.bg(rgb(SURFACE_HOVER)).text_color(rgb(ORANGE)))
        .hover_wash(id, SURFACE_HOVER, RADIUS_MD)
        .child(glyph)
}

pub(crate) fn avatar(
    image: Option<std::sync::Arc<gpui::RenderImage>>,
    name: &str,
    size: f32,
) -> gpui::Div {
    let initial = name
        .chars()
        .next()
        .map(|ch| ch.to_uppercase().collect::<String>())
        .unwrap_or_else(|| "?".into());
    let content = match image {
        Some(image) => appear(
            "avatar-in",
            motion::ENTER,
            gpui::img(image)
                .w(px(size - 2.0))
                .h(px(size - 2.0))
                .rounded_full()
                .overflow_hidden()
                .object_fit(gpui::ObjectFit::Cover),
        )
        .into_any_element(),
        None => label(initial, TEXT)
            .font_family("Bahnschrift")
            .text_size(px(size * 0.42))
            .font_weight(FontWeight::SEMIBOLD)
            .into_any_element(),
    };
    div()
        .flex()
        .items_center()
        .justify_center()
        .w(px(size))
        .h(px(size))
        .flex_shrink_0()
        .rounded_full()
        .overflow_hidden()
        .bg(rgb(SURFACE_HOVER))
        .border_1()
        .border_color(rgb(BORDER))
        .child(content)
}

/// A raised surface with a hairline border. The border does most of the work:
/// on a dark UI, background alone reads as mush.
pub(crate) fn card() -> gpui::Div {
    div()
        .flex()
        .flex_col()
        .gap_1()
        .p_3()
        .rounded_md()
        .bg(rgb(SURFACE))
        .border_1()
        .border_color(rgb(BORDER))
}

/// The one action a screen exists for.
///
/// `arrow` puts a trailing chevron on the far edge and pushes the label to the
/// leading one, which is how the boards draw a button that moves you forward.
/// Actions that merely acknowledge something - waiting on a browser, signing
/// in - stay centred and arrowless, so the arrow keeps meaning "next".
pub(crate) fn primary(
    id: &'static str,
    content: impl IntoElement,
    arrow: bool,
) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .flex()
        .items_center()
        .w_full()
        .h(px(44.0))
        .px_4()
        .rounded_md()
        .bg(rgb(ORANGE))
        .text_color(rgb(INK))
        .font_family("Bahnschrift")
        .text_size(px(13.0))
        .font_weight(FontWeight::SEMIBOLD)
        .cursor_pointer()
        .focus_ring(|s| s.bg(rgb(ORANGE_HOT)))
        .hover_wash(id, ORANGE_HOT, RADIUS_MD)
        // Press feedback: without it, a click feels like nothing happened
        // until the screen changes.
        .active(|s| s.bg(rgb(ORANGE_DIM)))
        .map(|element| {
            if arrow {
                element
                    .justify_between()
                    .child(content)
                    .child(div().text_size(px(14.0)).child("\u{2192}"))
            } else {
                element.justify_center().child(content)
            }
        })
}

/// `primary` at the size of a row rather than a screen: Join on a live
/// friend, Send request on a friend offer.
pub(crate) fn compact_primary(
    id: impl Into<gpui::ElementId>,
    content: impl IntoElement,
) -> gpui::Stateful<gpui::Div> {
    let id = id.into();
    let key = SharedString::from(id.to_string());
    div()
        .id(id)
        .px_3()
        .py_1p5()
        .rounded_md()
        .bg(rgb(ORANGE))
        .text_color(rgb(INK))
        .text_xs()
        .font_weight(FontWeight::SEMIBOLD)
        .cursor_pointer()
        .focus_ring(|style| style.bg(rgb(ORANGE_HOT)))
        .active(|style| style.bg(rgb(ORANGE_DIM)))
        .hover_wash(key, ORANGE_HOT, RADIUS_MD)
        .child(content)
}

pub(crate) fn secondary(id: &'static str, content: impl IntoElement) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .flex()
        .items_center()
        .justify_center()
        .w_full()
        .h(px(44.0))
        .px_4()
        .rounded_md()
        .bg(rgb(SURFACE))
        .border_1()
        .border_color(rgb(BORDER))
        .text_color(rgb(TEXT))
        .font_family("Bahnschrift")
        .text_size(px(13.0))
        .cursor_pointer()
        .hover(|s| s.border_color(rgb(BORDER_HOVER)))
        .focus_ring(|s| s.border_color(rgb(ORANGE)))
        .active(|s| s.bg(rgb(BG)))
        .hover_wash(id, SURFACE_HOVER, RADIUS_MD)
        .child(content)
}

/// Screen sharing and entering a stream use distinct, literal silhouettes.
/// Vector strokes stay sharp at Windows DPI scales without an icon-font fallback.
pub(crate) fn share_icon(color: u32) -> impl IntoElement {
    action_icon(
        &[
            &[
                (3.0, 5.0),
                (21.0, 5.0),
                (21.0, 17.0),
                (3.0, 17.0),
                (3.0, 5.0),
            ],
            &[(12.0, 17.0), (12.0, 21.0)],
            &[(8.0, 21.0), (16.0, 21.0)],
            &[(9.0, 11.0), (12.0, 8.0), (15.0, 11.0)],
            &[(12.0, 8.0), (12.0, 14.0)],
        ],
        color,
    )
}

pub(crate) fn join_icon(color: u32) -> impl IntoElement {
    action_icon(
        &[
            &[(12.0, 4.0), (20.0, 4.0), (20.0, 20.0), (12.0, 20.0)],
            &[(3.0, 12.0), (15.0, 12.0)],
            &[(10.0, 7.0), (15.0, 12.0), (10.0, 17.0)],
        ],
        color,
    )
}

fn action_icon(lines: &'static [&'static [(f32, f32)]], color: u32) -> impl IntoElement {
    gpui::canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            let mut path = gpui::PathBuilder::stroke(px(1.5));
            for line in lines {
                for (index, &(x, y)) in line.iter().enumerate() {
                    let point = bounds.origin + gpui::point(px(x * 0.75), px(y * 0.75));
                    if index == 0 {
                        path.move_to(point);
                    } else {
                        path.line_to(point);
                    }
                }
            }
            if let Ok(path) = path.build() {
                window.paint_path(path, rgb(color));
            }
        },
    )
    .size(px(18.0))
    .flex_shrink_0()
}

/// A named exit: Sign out, Refresh, Back, Done.
///
/// Orange on nothing. These are the moves the boards draw in the accent
/// because they change where you are rather than what you have configured,
/// and there is at most one of them visible per screen - which is the only
/// reason spending the accent on them does not dilute it.
pub(crate) fn ghost(id: &'static str, text: impl Into<SharedString>) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .flex()
        .flex_shrink_0()
        .items_center()
        .justify_center()
        .h(px(30.0))
        .px_3()
        .rounded_md()
        .border_1()
        .border_color(rgb(ORANGE_DIM))
        .text_xs()
        .text_color(rgb(ORANGE))
        .cursor_pointer()
        .hover(|s| s.border_color(rgb(ORANGE)))
        .focus_ring(|s| s.border_color(rgb(ORANGE)).bg(rgb(ORANGE_WASH)))
        .active(|s| s.bg(rgb(BG)))
        .hover_wash(id, ORANGE_WASH, RADIUS_MD)
        .child(text.into())
}

/// A secondary action inside a settings row: Check now, Open folder.
///
/// Bordered rather than bare text. As plain FAINT text it was styled
/// identically to the caption beside it, so on the Diagnostics row "Logs from
/// your recent sessions" and "Open folder" were indistinguishable until hover -
/// one inert, one the only control in the row.
///
/// Neutral rather than orange, unlike `ghost`: several of these can be on
/// screen at once, and the board's own first rule is that orange is an accent
/// and not the dominant colour.
pub(crate) fn quiet(
    id: impl Into<gpui::ElementId>,
    content: impl IntoElement,
) -> gpui::Stateful<gpui::Div> {
    let id = id.into();
    let key = SharedString::from(id.to_string());
    div()
        .id(id)
        // Without this a long description in the same row squeezes the action
        // until its text is clipped, which is how "Open folder" became
        // "Open folde".
        .flex_shrink_0()
        .flex()
        .items_center()
        .justify_center()
        .px_2()
        .py_1()
        .rounded_md()
        .border_1()
        .border_color(rgb(BORDER))
        .text_xs()
        .text_color(rgb(MUTED))
        .cursor_pointer()
        .hover(|s| s.border_color(rgb(ORANGE_DIM)).text_color(rgb(TEXT)))
        .focus_ring(|s| s.border_color(rgb(ORANGE)).text_color(rgb(TEXT)))
        .hover_wash(key, SURFACE_HOVER, RADIUS_MD)
        .child(content)
}

/// `quiet` at the height of `ghost`, for the action at the end of a settings
/// row or one sitting beside a `ghost`, so neighbouring buttons line up.
pub(crate) fn row_action(
    id: impl Into<gpui::ElementId>,
    content: impl IntoElement,
) -> gpui::Stateful<gpui::Div> {
    quiet(id, content).h(px(30.0)).px_3()
}

/// A settings row: a title with supporting text, and an action on the right.
///
/// Shared rather than hand-assembled per row, because hand-assembling is how
/// the Updates and Diagnostics rows drifted apart: one had `min_w(0)` on its
/// text column and the other did not, so only one of them clipped.
pub(crate) fn setting_row(
    title: impl Into<SharedString>,
    detail: impl Into<SharedString>,
    action: gpui::AnyElement,
) -> gpui::Div {
    card()
        .flex_shrink_0()
        .flex_row()
        .items_center()
        .justify_between()
        .gap_3()
        .child(
            div()
                .flex()
                .flex_col()
                .gap_0p5()
                // Lets the column shrink below its content, so the description
                // wraps instead of pushing the action off the card.
                .min_w(px(0.0))
                .child(heading(title, 12.0))
                .child(label(detail, MUTED).text_xs()),
        )
        .child(action)
}

/// A label as wide as the widest thing it can ever say.
///
/// Every variant is laid out, the inactive ones at zero height, so the box
/// takes the width of the longest and keeps it while the text changes. A
/// button whose label went from "Check now" to "Update now" used to change
/// width under the cursor, and in Portuguese "Diagnosticar" to "Executar de
/// novo" moved its whole row. Measuring the strings themselves, rather than
/// hard-coding a width, keeps this right in every locale.
pub(crate) fn stable_label(
    current: impl Into<SharedString>,
    variants: &[&'static str],
) -> gpui::Div {
    div()
        .flex()
        .flex_col()
        .items_center()
        .children(
            variants
                .iter()
                .map(|variant| div().h(px(0.0)).overflow_hidden().child(*variant)),
        )
        .child(current.into())
}

/// Rows that belong together, drawn as one card with hairlines between them.
///
/// One surface per group rather than one card per row. A column of separate
/// cards, each with its own border and gap, read as a list of unrelated
/// panels; a single grouped surface reads as one section of one screen.
pub(crate) fn settings_group(rows: Vec<gpui::AnyElement>) -> gpui::Div {
    let count = rows.len();
    div()
        .flex()
        .flex_col()
        .flex_shrink_0()
        .rounded_lg()
        .bg(rgb(SURFACE))
        .border_1()
        .border_color(rgb(BORDER))
        .children(rows.into_iter().enumerate().flat_map(move |(index, row)| {
            let divider = (index + 1 < count)
                .then(|| div().mx_4().h(px(1.0)).bg(rgb(DIVIDER)).into_any_element());
            std::iter::once(row).chain(divider)
        }))
}

/// One visual language for settings headings, but a distinct silhouette for
/// each section. Reusing the brand ring at every heading made separate areas
/// read as copies of the same setting.
#[derive(Clone, Copy)]
pub(crate) enum SettingsSectionIcon {
    Account,
    Video,
    System,
    Help,
}

fn settings_section_icon(icon: SettingsSectionIcon) -> gpui::AnyElement {
    match icon {
        SettingsSectionIcon::Account => div()
            .relative()
            .w(px(18.0))
            .h(px(18.0))
            .flex_shrink_0()
            .child(
                div()
                    .absolute()
                    .top(px(1.0))
                    .left(px(6.0))
                    .size(px(6.0))
                    .rounded_full()
                    .border_1()
                    .border_color(rgb(MUTED)),
            )
            .child(
                div()
                    .absolute()
                    .bottom(px(1.0))
                    .left(px(3.0))
                    .w(px(12.0))
                    .h(px(7.0))
                    .rounded_t(px(6.0))
                    .border_1()
                    .border_color(rgb(MUTED)),
            )
            .into_any_element(),
        SettingsSectionIcon::Video => action_icon(
            &[
                &[
                    (3.0, 4.0),
                    (21.0, 4.0),
                    (21.0, 16.0),
                    (3.0, 16.0),
                    (3.0, 4.0),
                ],
                &[(12.0, 16.0), (12.0, 21.0)],
                &[(8.0, 21.0), (16.0, 21.0)],
            ],
            MUTED,
        )
        .into_any_element(),
        SettingsSectionIcon::System => action_icon(
            &[
                &[(3.0, 7.0), (21.0, 7.0)],
                &[(8.0, 5.0), (8.0, 9.0)],
                &[(3.0, 12.0), (21.0, 12.0)],
                &[(15.0, 10.0), (15.0, 14.0)],
                &[(3.0, 17.0), (21.0, 17.0)],
                &[(11.0, 15.0), (11.0, 19.0)],
            ],
            MUTED,
        )
        .into_any_element(),
        SettingsSectionIcon::Help => div()
            .flex()
            .items_center()
            .justify_center()
            .size(px(18.0))
            .flex_shrink_0()
            .rounded_full()
            .border_1()
            .border_color(rgb(MUTED))
            .child(
                label("?", MUTED)
                    .text_xs()
                    .font_weight(FontWeight::SEMIBOLD),
            )
            .into_any_element(),
    }
}

/// A group's label: a section-specific icon, the name, and an optional
/// readout at the far edge in the machine voice.
pub(crate) fn settings_label(
    icon: SettingsSectionIcon,
    title: &'static str,
    readout: Option<&'static str>,
) -> gpui::Div {
    div()
        .flex()
        .items_center()
        .gap_2()
        .px_1()
        .child(settings_section_icon(icon))
        .child(micro(title, MUTED))
        .child(div().flex_1())
        .children(readout.map(|text| micro(text, FAINT)))
}

/// One row inside a group: a title, a line of supporting text, and an
/// optional control on the right.
///
/// The detail is held to one line. A caption that wrapped in one state and
/// not in the next - "Checking for updates" against "Up to date · last
/// checked 5 minutes ago" - changed the row's height and moved everything
/// below it.
pub(crate) fn settings_item(
    title: impl Into<SharedString>,
    detail: impl Into<SharedString>,
    action: Option<gpui::AnyElement>,
) -> gpui::Div {
    div()
        .flex()
        .items_center()
        .justify_between()
        .gap_4()
        .px_4()
        .py_3()
        .child(
            div()
                .flex()
                .flex_col()
                .gap_0p5()
                // Lets the column shrink below its content, so the caption
                // ellipsises instead of pushing the control off the card.
                .min_w(px(0.0))
                .child(settings_title(title))
                .child(
                    label(detail, MUTED)
                        .text_xs()
                        .whitespace_nowrap()
                        .overflow_hidden()
                        .text_ellipsis(),
                ),
        )
        .children(action)
}

pub(crate) fn settings_title(title: impl Into<SharedString>) -> gpui::Div {
    label(title, TEXT)
        .font_family("Bahnschrift")
        .text_size(px(13.0))
        .font_weight(FontWeight::MEDIUM)
}

/// Equal-width options in a sunken well, with a raised indicator that slides
/// to the selection.
///
/// `origin` is where the selection just came from, if it changed a moment
/// ago; the indicator travels from there. Without it the indicator is simply
/// placed, so opening a screen never replays an old change. Positions are
/// fractions of the well rather than pixels, so the same control works at
/// any width.
pub(crate) fn segmented(
    key: &'static str,
    selected: usize,
    origin: Option<usize>,
    segments: Vec<gpui::AnyElement>,
) -> gpui::Div {
    let count = segments.len().max(1) as f32;
    let at = move |index: usize| index as f32 / count;
    let indicator = div()
        .absolute()
        .top_0()
        .bottom_0()
        .w(gpui::relative(1.0 / count))
        .rounded(px(5.0))
        .bg(rgb(RAISED))
        .border_1()
        .border_color(rgb(BORDER_HOVER))
        .shadow_sm()
        .child(
            // The scanline again: the selection is marked in the accent
            // without spending a whole orange fill on a setting.
            div()
                .absolute()
                .bottom(px(4.0))
                .left_0()
                .right_0()
                .flex()
                .justify_center()
                .child(div().w(px(14.0)).h(px(2.0)).rounded_full().bg(rgb(ORANGE))),
        );
    let indicator = match origin.filter(|&from| from != selected && motion::animations_enabled()) {
        Some(from) => indicator
            .with_animation(
                SharedString::from(format!("{key}-{from}-{selected}")),
                Animation::new(motion::SLIDE).with_easing(gpui::ease_out_quint()),
                move |indicator, delta| {
                    indicator.left(gpui::relative(at(from) + (at(selected) - at(from)) * delta))
                },
            )
            .into_any_element(),
        None => indicator
            .left(gpui::relative(at(selected)))
            .into_any_element(),
    };

    div()
        .flex_shrink_0()
        .h(px(40.0))
        .p(px(3.0))
        .rounded_md()
        .bg(rgb(WELL))
        .border_1()
        .border_color(rgb(BORDER))
        .child(
            div()
                .relative()
                .flex()
                .size_full()
                .child(indicator)
                .children(segments),
        )
}

/// One option inside `segmented`. Selection is shown by colour alone: a
/// heavier weight on the active label widened it and nudged its neighbours.
pub(crate) fn segment(
    id: impl Into<gpui::ElementId>,
    text: impl Into<SharedString>,
    active: bool,
) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .flex()
        .flex_1()
        .items_center()
        .justify_center()
        .h_full()
        // Lifts the label off the indicator's accent bar at the bottom of the
        // segment; centred, the two nearly touched.
        .pb(px(6.0))
        .rounded(px(5.0))
        .text_xs()
        .font_weight(FontWeight::MEDIUM)
        .text_color(rgb(if active { TEXT } else { MUTED }))
        .when(!active, |segment| {
            segment
                .cursor_pointer()
                .hover(|style| style.text_color(rgb(TEXT)))
        })
        .focus_ring(|style| style.bg(rgb(SURFACE_HOVER)).text_color(rgb(ORANGE)))
        .child(text.into())
}

/// An on/off switch. The knob slides and the orange fill fades in under it
/// when `just_flipped` says the user just changed it; otherwise it is drawn at
/// rest, so opening Settings never replays an old flip.
///
/// No border: the track used to be a dark well with an outline, and the fill
/// sat inside the outline, so a ring of the dark well showed between the two
/// at the curved ends. The off track is now a lighter surface of its own and
/// the fill covers exactly the same shape.
pub(crate) fn switch(id: &'static str, on: bool, just_flipped: bool) -> gpui::Stateful<gpui::Div> {
    const WIDTH: f32 = 40.0;
    const HEIGHT: f32 = 22.0;
    const KNOB: f32 = 16.0;
    let inset = (HEIGHT - KNOB) / 2.0;
    let travel = WIDTH - KNOB - 2.0 * inset;
    let rest = |on: bool| if on { 1.0 } else { 0.0 };

    let fill = div()
        .absolute()
        .inset_0()
        .rounded_full()
        .bg(gpui::linear_gradient(
            90.0,
            gpui::linear_color_stop(rgb(ORANGE_HOT), 0.0),
            gpui::linear_color_stop(rgb(ORANGE), 1.0),
        ));
    let knob = div()
        .absolute()
        .top(px(inset))
        .size(px(KNOB))
        .rounded_full()
        .bg(rgb(TEXT))
        .shadow_sm();
    let (fill, knob) = if just_flipped && motion::animations_enabled() {
        let animation = || Animation::new(motion::SLIDE).with_easing(gpui::ease_out_quint());
        let from = rest(!on);
        let to = rest(on);
        let position = move |delta: f32| from + (to - from) * delta;
        (
            fill.with_animation(
                SharedString::from(format!("{id}-fill-{on}")),
                animation(),
                move |fill, delta| fill.opacity(position(delta)),
            )
            .into_any_element(),
            knob.with_animation(
                SharedString::from(format!("{id}-knob-{on}")),
                animation(),
                move |knob, delta| knob.left(px(inset + travel * position(delta))),
            )
            .into_any_element(),
        )
    } else {
        (
            fill.opacity(rest(on)).into_any_element(),
            knob.left(px(inset + travel * rest(on))).into_any_element(),
        )
    };

    div()
        .id(id)
        .relative()
        .flex_shrink_0()
        .w(px(WIDTH))
        .h(px(HEIGHT))
        .rounded_full()
        .bg(rgb(BORDER_HOVER))
        .cursor_pointer()
        .hover(|style| style.bg(rgb(0x45454c)))
        .focus_ring(|style| style.bg(rgb(MUTED)))
        .child(fill)
        .child(knob)
}

/// The update banner's one action. The minimum width fits the longest
/// Portuguese label, so moving between "Update now" and "Check again" does
/// not resize the button.
pub(crate) fn update_action(
    id: &'static str,
    text: impl Into<SharedString>,
) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .flex()
        .items_center()
        .justify_center()
        .min_w(px(124.0))
        .h(px(36.0))
        .px_3()
        .rounded_md()
        .bg(rgb(ORANGE))
        .text_color(rgb(INK))
        .font_family("Bahnschrift")
        .text_xs()
        .font_weight(FontWeight::SEMIBOLD)
        .cursor_pointer()
        .hover(|style| style.bg(rgb(ORANGE_HOT)))
        .focus_ring(|style| style.bg(rgb(ORANGE_HOT)))
        .active(|style| style.bg(rgb(ORANGE_DIM)))
        .child(text.into())
}

/// Two figures: somebody else's stream.
///
/// A head and a pair of shoulders each, rather than two rings. Two circles
/// side by side is what a pair of goggles looks like; the shoulders are what
/// make it a person.
pub(crate) fn people_mark(size: f32, color: u32) -> gpui::Div {
    let figure = |x: f32, scale: f32| {
        let head = size * 0.26 * scale;
        let shoulders = size * 0.46 * scale;
        div()
            .absolute()
            .left(px(x))
            .bottom(px(size * 0.18))
            .w(px(shoulders))
            .h(px(size * 0.6 * scale))
            .child(
                div()
                    .absolute()
                    .top(px(0.0))
                    .left(px((shoulders - head) / 2.0))
                    .w(px(head))
                    .h(px(head))
                    .rounded_full()
                    .border_1()
                    .border_color(rgb(color)),
            )
            .child(
                // Only the top corners are rounded, so it reads as a torso
                // continuing past the frame rather than a floating pill.
                div()
                    .absolute()
                    .bottom(px(0.0))
                    .left(px(0.0))
                    .w(px(shoulders))
                    .h(px(size * 0.24 * scale))
                    .rounded_t(px(shoulders / 2.0))
                    .border_1()
                    .border_color(rgb(color)),
            )
    };
    div()
        .relative()
        .w(px(size))
        .h(px(size))
        .flex_shrink_0()
        // The smaller figure first, so the nearer one overlaps it.
        .child(figure(size * 0.42, 0.82))
        .child(figure(0.0, 1.0))
}

/// Who you are signed in as: portrait, a rule, and the name.
///
/// The rule is the boards' idea and a good one - it ties the portrait to the
/// text as one object, so the footer reads as a single identity rather than as
/// an image that happens to sit next to a caption.
pub(crate) fn identity(
    image: Option<std::sync::Arc<gpui::RenderImage>>,
    name: impl Into<SharedString>,
    caption: &'static str,
) -> gpui::Div {
    let name = name.into();
    div()
        .flex()
        .items_center()
        .gap_3()
        .min_w(px(0.0))
        .child(
            // The ring is a second element rather than a border on the
            // portrait: a border would eat into the image at this size, and
            // the portrait is already round and clipped.
            div()
                .flex()
                .items_center()
                .justify_center()
                .flex_shrink_0()
                .w(px(40.0))
                .h(px(40.0))
                .rounded_full()
                .border_1()
                .border_color(rgb(ORANGE_DIM))
                .child(avatar(image, &name, 32.0)),
        )
        .child(div().w(px(2.0)).h(px(28.0)).flex_shrink_0().bg(rgb(ORANGE)))
        .child(
            div()
                .flex()
                .flex_col()
                .gap_0p5()
                .min_w(px(0.0))
                .child(micro(caption, FAINT))
                .child(
                    div()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .text_color(rgb(TEXT))
                        .child(name),
                ),
        )
}

/// What a list says when it has nothing in it yet: an icon in a soft well, a
/// title, what to do about it, and an optional hint set apart as a chip.
///
/// Shared by Friends and Requests, so the two empty screens read as one
/// design rather than as two grey sentences.
pub(crate) fn empty_state(
    id: &'static str,
    title: &'static str,
    body: &'static str,
    hint: Option<&'static str>,
) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .flex()
        .flex_col()
        .flex_1()
        .min_h(px(0.0))
        .overflow_y_scroll()
        .items_center()
        .justify_center()
        .child(rise(
            SharedString::from(format!("{id}-in")),
            motion::ENTER,
            div()
                .flex()
                .flex_col()
                .items_center()
                .gap_3()
                .max_w(px(320.0))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_center()
                        .size(px(56.0))
                        .rounded_full()
                        .bg(rgb(SURFACE))
                        .border_1()
                        .border_color(rgb(BORDER))
                        .child(people_mark(22.0, ORANGE)),
                )
                .child(heading(title, 15.0))
                .child(label(body, MUTED).text_xs().text_center())
                .children(hint.map(|hint| {
                    div()
                        .mt_1()
                        .flex()
                        .items_center()
                        .gap_2()
                        .px_3()
                        .py_2()
                        .rounded_md()
                        .bg(rgb(SURFACE))
                        .border_1()
                        .border_color(rgb(BORDER))
                        .child(join_icon(MUTED))
                        .child(label(hint, MUTED).text_xs())
                })),
        ))
}
/// A small coloured dot, for status.
pub(crate) fn dot(color: u32) -> gpui::Div {
    div().w(px(6.0)).h(px(6.0)).rounded_full().bg(rgb(color))
}

/// Fade the edges of a scrolling region into the background wherever rows
/// are hidden past them.
///
/// GPUI has no scrollbar, so `overflow_y_scroll` on its own gives a list no
/// edge: a picker showing four sources out of twelve looks exactly like one
/// showing four out of four. This shared helper keeps those regions aligned
/// on when they show an edge.
///
/// Paint inside the scroll viewport after layout, so the fades reflect the
/// current clipped rows even on the first frame and leave input to the list.
pub(crate) fn scroll_edge_fades(scroll: &gpui::ScrollHandle) -> impl IntoElement {
    // Eased rather than linear, in bands, because GPUI gradients take two
    // stops. A 20 px linear fade at 88% was invisible in practice: when the
    // next row starts exactly at the viewport edge it landed on the gap
    // between cards and darkened nothing.
    const BANDS: [(f32, f32, f32); 3] = [(0.0, 0.97, 0.72), (0.32, 0.72, 0.30), (0.66, 0.30, 0.0)];
    let scroll = scroll.clone();
    gpui::canvas(
        |_, _, _| (),
        move |_, _, window, _| {
            let bounds = scroll.bounds();
            let height = px(46.0).min(bounds.size.height / 3.0);
            if height <= px(0.0) {
                return;
            }
            let travelled = -scroll.offset().y;
            let base: gpui::Hsla = rgb(BG).into();
            let hidden_above = travelled;
            let hidden_below = scroll.max_offset().height - travelled;
            for (hidden, at_top) in [(hidden_above, true), (hidden_below, false)] {
                if hidden <= px(0.5) {
                    continue;
                }
                // Grow in over the first few pixels of scrolling instead of
                // popping on at full strength.
                let presence = (f32::from(hidden) / 24.0).min(1.0);
                for (index, &(start, from, to)) in BANDS.iter().enumerate() {
                    let end = BANDS.get(index + 1).map_or(1.0, |band| band.0);
                    let band_height = height * (end - start);
                    let offset = height * start;
                    let y = if at_top {
                        bounds.top() + offset
                    } else {
                        bounds.bottom() - offset - band_height
                    };
                    window.paint_quad(gpui::fill(
                        gpui::Bounds {
                            origin: gpui::point(bounds.left(), y),
                            size: gpui::size(bounds.size.width, band_height),
                        },
                        gpui::linear_gradient(
                            if at_top { 180.0 } else { 0.0 },
                            gpui::linear_color_stop(base.opacity(from * presence), 0.0),
                            gpui::linear_color_stop(base.opacity(to * presence), 1.0),
                        ),
                    ));
                }
            }
        },
    )
    .absolute()
    .size_full()
}

/// A stronger scrolling cue for a compact list of rows. Place after the
/// scrollable element in the same relative container, like `scroll_edge_fades`.
///
/// The shade reaches further into the rows, and directional chevrons remain
/// visible even when the viewport edge happens to fall in the gap between
/// them. This is a paint-only canvas: it has no hitbox and does not interfere
/// with the wheel, row actions or their focus. It is not a backdrop blur.
pub(crate) fn list_scroll_edge_affordances(scroll: &gpui::ScrollHandle) -> impl IntoElement {
    // GPUI gradients have two stops, so join several for an eased falloff.
    const BANDS: [(f32, f32, f32); 4] = [
        (0.0, 0.99, 0.93),
        (0.20, 0.93, 0.60),
        (0.50, 0.60, 0.24),
        (0.75, 0.24, 0.0),
    ];
    let scroll = scroll.clone();
    gpui::canvas(
        |_, _, _| (),
        move |_, _, window, _| {
            let bounds = scroll.bounds();
            let height = px(72.0).min(bounds.size.height / 3.0);
            if height <= px(0.0) || bounds.size.width <= px(0.0) {
                return;
            }
            let (top, bottom) =
                list_scroll_edge_strengths(scroll.offset().y, scroll.max_offset().height);
            let base: gpui::Hsla = rgb(BG).into();
            for (presence, at_top) in [(top, true), (bottom, false)] {
                if presence == 0.0 {
                    continue;
                }
                for (index, &(start, from, to)) in BANDS.iter().enumerate() {
                    let end = BANDS.get(index + 1).map_or(1.0, |band| band.0);
                    let band_height = height * (end - start);
                    let offset = height * start;
                    let y = if at_top {
                        bounds.top() + offset
                    } else {
                        bounds.bottom() - offset - band_height
                    };
                    window.paint_quad(gpui::fill(
                        gpui::Bounds {
                            origin: gpui::point(bounds.left(), y),
                            size: gpui::size(bounds.size.width, band_height),
                        },
                        gpui::linear_gradient(
                            if at_top { 180.0 } else { 0.0 },
                            gpui::linear_color_stop(base.opacity(from * presence), 0.0),
                            gpui::linear_color_stop(base.opacity(to * presence), 1.0),
                        ),
                    ));
                }

                // In a very small viewport the two markers would collide or
                // protrude; the bounded fade still indicates the hidden rows.
                if bounds.size.width < px(40.0) || bounds.size.height < px(40.0) {
                    continue;
                }
                let center_x = bounds.left() + bounds.size.width / 2.0;
                let marker_y = if at_top {
                    bounds.top() + px(3.0)
                } else {
                    bounds.bottom() - px(17.0)
                };
                let marker = gpui::Bounds {
                    origin: gpui::point(center_x - px(18.0), marker_y),
                    size: gpui::size(px(36.0), px(14.0)),
                };
                let edge: gpui::Hsla = rgb(ORANGE_DIM).into();
                window.paint_quad(
                    gpui::fill(marker, base.opacity(0.9 * presence))
                        .corner_radii(px(7.0))
                        .border_widths(px(1.0))
                        .border_color(edge.opacity(0.8 * presence)),
                );

                let mid_y = marker_y + px(7.0);
                let direction = if at_top { -1.0 } else { 1.0 };
                let mut chevron = gpui::PathBuilder::stroke(px(1.5));
                chevron.move_to(gpui::point(center_x - px(5.0), mid_y - px(2.0 * direction)));
                chevron.line_to(gpui::point(center_x, mid_y + px(2.0 * direction)));
                chevron.line_to(gpui::point(center_x + px(5.0), mid_y - px(2.0 * direction)));
                if let Ok(chevron) = chevron.build() {
                    let accent: gpui::Hsla = rgb(ORANGE).into();
                    window.paint_path(chevron, accent.opacity(0.85 * presence));
                }
            }
        },
    )
    .absolute()
    .size_full()
}

fn list_scroll_edge_strengths(offset: gpui::Pixels, max_offset: gpui::Pixels) -> (f32, f32) {
    let max_offset = max_offset.max(px(0.0));
    let travelled = (-offset).clamp(px(0.0), max_offset);
    let strength = |hidden: gpui::Pixels| {
        if hidden <= px(0.5) {
            0.0
        } else {
            // Keep the marker legible even for a small amount of overflow,
            // but soften it as the user approaches the end of the list.
            0.35 + 0.65 * (f32::from(hidden - px(0.5)) / 24.0).min(1.0)
        }
    };
    (strength(travelled), strength(max_offset - travelled))
}

/// A dot that breathes, for "this is live right now".
pub(crate) fn live_dot(moving: bool) -> impl IntoElement {
    match live_dot_animation(moving) {
        Some(animation) => dot(SUCCESS)
            .with_animation(SharedString::from("live-pulse"), animation, |el, delta| {
                el.opacity(delta)
            })
            .into_any_element(),
        None => dot(SUCCESS).opacity(0.7).into_any_element(),
    }
}

fn live_dot_animation(moving: bool) -> Option<Animation> {
    // A repeating animation invalidates the entire screen, even though this
    // dot is tiny. Use the same active-window gate as the ambient field and
    // the logo aura.
    moving.then(|| {
        Animation::new(motion::BREATH)
            .repeat()
            .with_easing(gpui::pulsating_between(0.35, 1.0))
    })
}

/// The badge that appears on a picker preview under the cursor.
///
/// The boards draw a tick here. This is an arrow, because a tick means "this
/// one is selected" and there is no selected state in the picker - clicking a
/// card starts the stream outright. Same circle, honest verb.
pub(crate) fn go_badge() -> gpui::Div {
    div()
        .flex()
        .items_center()
        .justify_center()
        .w(px(28.0))
        .h(px(28.0))
        .rounded_full()
        .bg(rgb(INK))
        .border_1()
        .border_color(rgb(ORANGE))
        .text_size(px(13.0))
        .text_color(rgb(ORANGE))
        .child("\u{2192}")
}

/// Square, unobtrusive control in the titlebar.
///
/// The hover colour is a parameter rather than something callers add
/// afterwards: GPUI panics if `.hover()` is applied twice to one element.
pub(crate) fn titlebar_button(
    id: &'static str,
    glyph: &'static str,
    hover_bg: u32,
) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .flex()
        .items_center()
        .justify_center()
        .w(px(38.0))
        .h(px(36.0))
        .rounded_md()
        .font_family("Segoe UI Symbol")
        .text_size(px(15.0))
        .text_color(rgb(MUTED))
        .cursor_pointer()
        .hover(|s| s.text_color(rgb(TEXT)))
        .focus_ring(move |s| s.bg(rgb(hover_bg)).text_color(rgb(ORANGE)))
        .hover_wash(id, hover_bg, RADIUS_MD)
        .child(glyph)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inactive_live_indicators_do_not_schedule_a_repeating_animation() {
        // Grid and aura already stopped on blur, but this remaining animation
        // kept invalidating their entire containing screen in the background.
        assert!(live_dot_animation(false).is_none());
        assert!(live_dot_animation(true).is_some());
    }

    #[test]
    fn list_scroll_cues_follow_the_hidden_content_on_each_edge() {
        // A static bottom fade can imply more rows even at the end, while a
        // missing top cue gives no way to discover the earlier rows again.
        assert_eq!(list_scroll_edge_strengths(px(0.0), px(0.0)), (0.0, 0.0));
        assert_eq!(list_scroll_edge_strengths(px(0.0), px(100.0)), (0.0, 1.0));
        assert_eq!(list_scroll_edge_strengths(px(-50.0), px(100.0)), (1.0, 1.0));
        assert_eq!(
            list_scroll_edge_strengths(px(-100.0), px(100.0)),
            (1.0, 0.0)
        );
        // The layout can shrink around an old offset; never show an edge in
        // the direction where there is no longer any scrollable content.
        assert_eq!(
            list_scroll_edge_strengths(px(-120.0), px(100.0)),
            (1.0, 0.0)
        );
        assert_eq!(list_scroll_edge_strengths(px(-120.0), px(0.0)), (0.0, 0.0));
        assert_eq!(list_scroll_edge_strengths(px(10.0), px(100.0)), (0.0, 1.0));
    }

    #[test]
    fn list_scroll_cues_stay_visible_for_small_overflow_and_fade_near_ends() {
        // A gap at the clipped boundary makes a faint gradient disappear;
        // even a small real overflow needs a visible directional marker.
        let (_, small) = list_scroll_edge_strengths(px(0.0), px(1.0));
        let (_, more) = list_scroll_edge_strengths(px(0.0), px(12.0));
        assert!(small >= 0.35 && small < more && more < 1.0);
        assert_eq!(list_scroll_edge_strengths(px(0.0), px(0.5)), (0.0, 0.0));
    }
}
