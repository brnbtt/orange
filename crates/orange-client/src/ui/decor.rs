//! The ambient layer: the things behind the content rather than in it.
//!
//! The game field responds to the pointer without taking any hit tests from
//! the content. Brackets and register marks frame the boards above it.

mod field;

use super::theme::*;
use gpui::{div, prelude::*, px, rgb};

/// A hairline. Width or height of one, depending which way it runs.
const HAIR: f32 = 1.0;

pub(crate) fn ambient_field(active: bool) -> impl IntoElement {
    let warm: gpui::Hsla = rgb(ORANGE).into();
    let base: gpui::Hsla = rgb(BG).into();
    // A soft shade along every edge, behind the content. Where two meet, in
    // the corners, they stack into the deepest part of the vignette; GPUI has
    // no radial gradient, and four overlapping linear ones read the same.
    let shade = |angle: f32| {
        gpui::linear_gradient(
            angle,
            gpui::linear_color_stop(base.opacity(0.82), 0.0),
            gpui::linear_color_stop(base.opacity(0.0), 1.0),
        )
    };
    div()
        .absolute()
        .inset_0()
        .flex()
        .overflow_hidden()
        .bg(gpui::linear_gradient(
            135.0,
            gpui::linear_color_stop(warm.opacity(0.085), 0.0),
            gpui::linear_color_stop(warm.opacity(0.015), 0.85),
        ))
        .child(field::GameField { active })
        .child(
            div()
                .absolute()
                .top_0()
                .left_0()
                .right_0()
                .h(px(72.0))
                .bg(shade(180.0)),
        )
        .child(
            div()
                .absolute()
                .bottom_0()
                .left_0()
                .right_0()
                .h(px(72.0))
                .bg(shade(0.0)),
        )
        .child(
            div()
                .absolute()
                .top_0()
                .bottom_0()
                .left_0()
                .w(px(64.0))
                .bg(shade(90.0)),
        )
        .child(
            div()
                .absolute()
                .top_0()
                .bottom_0()
                .right_0()
                .w(px(64.0))
                .bg(shade(270.0)),
        )
}

/// One corner bracket, as two bars meeting at a right angle.
///
/// `dx`/`dy` are -1 or 1 and say which corner this is, so a single arm length
/// and weight describe all four rather than four hand-placed pairs that drift
/// apart the first time the length changes.
fn bracket(dx: f32, dy: f32, arm: f32, weight: f32, color: u32) -> gpui::Div {
    let horizontal = div().absolute().w(px(arm)).h(px(weight)).bg(rgb(color));
    let vertical = div().absolute().w(px(weight)).h(px(arm)).bg(rgb(color));
    let place = |element: gpui::Div| {
        let element = if dx < 0.0 {
            element.left(px(0.0))
        } else {
            element.right(px(0.0))
        };
        if dy < 0.0 {
            element.top(px(0.0))
        } else {
            element.bottom(px(0.0))
        }
    };
    div()
        .absolute()
        .inset_0()
        .child(place(horizontal))
        .child(place(vertical))
}

/// Viewfinder brackets around the content area.
///
/// The frame the boards draw. Open corners rather than a border: a closed
/// rectangle around the whole screen reads as a panel edge and fights the
/// cards inside it, where four corners read as framing.
pub(crate) fn corner_brackets(arm: f32, color: u32) -> impl IntoElement {
    div()
        .absolute()
        .inset_0()
        .child(bracket(-1.0, -1.0, arm, 1.5, color))
        .child(bracket(1.0, -1.0, arm, 1.5, color))
        .child(bracket(-1.0, 1.0, arm, 1.5, color))
        .child(bracket(1.0, 1.0, arm, 1.5, color))
}

/// A small registration cross, for the mid-edge marks on the boards.
pub(crate) fn crosshair(size: f32, color: u32) -> gpui::Div {
    div()
        .relative()
        .w(px(size))
        .h(px(size))
        .flex_shrink_0()
        .child(
            div()
                .absolute()
                .top(px(size / 2.0 - HAIR / 2.0))
                .left(px(0.0))
                .w(px(size))
                .h(px(HAIR))
                .bg(rgb(color)),
        )
        .child(
            div()
                .absolute()
                .left(px(size / 2.0 - HAIR / 2.0))
                .top(px(0.0))
                .w(px(HAIR))
                .h(px(size))
                .bg(rgb(color)),
        )
}
