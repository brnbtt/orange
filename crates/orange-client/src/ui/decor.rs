//! The ambient layer: the things behind the content rather than in it.
//!
//! The game field responds to the pointer without taking any hit tests from
//! the content, and soft shades along every edge frame it.

mod field;

use super::theme::*;
use gpui::{div, prelude::*, px, rgb};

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
