//! Hover that eases in and out instead of switching.
//!
//! GPUI applies a `.hover()` style on the frame the pointer crosses the edge,
//! so every button and card snapped between two colours. Here a control
//! carries a layer of its hover colour under its content, and that layer
//! fades in quickly on entry and out more slowly on leave - the way a lit
//! surface cools rather than switches off. Border and text colour changes
//! can stay on `.hover()`; only the fill needs to fade to read as smooth.

use super::theme::motion;
use gpui::{
    div, prelude::*, px, rgb, Animation, AnimationExt, ParentElement, Pixels, SharedString,
};
use std::cell::RefCell;
use std::collections::HashMap;
use std::time::{Duration, Instant};

const FADE_IN: Duration = Duration::from_millis(140);
const FADE_OUT: Duration = Duration::from_millis(280);

#[derive(Clone, Copy)]
struct Transition {
    hovered: bool,
    at: Instant,
    /// Counts transitions, so each one gets a fresh animation key and plays.
    epoch: u32,
}

thread_local! {
    // GPUI renders and dispatches on one thread, so no synchronization.
    static HOVERS: RefCell<HashMap<SharedString, Transition>> = RefCell::new(HashMap::new());
}

fn transition(key: &SharedString) -> Option<Transition> {
    HOVERS.with(|hovers| hovers.borrow().get(key).copied())
}

fn record(key: &SharedString, hovered: bool) {
    HOVERS.with(|hovers| {
        let mut hovers = hovers.borrow_mut();
        let epoch = hovers.get(key).map_or(0, |last| last.epoch.wrapping_add(1));
        hovers.insert(
            key.clone(),
            Transition {
                hovered,
                at: Instant::now(),
                epoch,
            },
        );
    });
}

pub(crate) trait HoverWash: StatefulInteractiveElement + ParentElement + Sized {
    /// Lay `color` under this control's content and fade it with the pointer.
    ///
    /// Call before adding the content, so the layer paints beneath it. Uses the
    /// key as the control's group, so it cannot share one with `group_hover`.
    /// `radius` should match the control's own corners.
    fn hover_wash(self, key: impl Into<SharedString>, color: u32, radius: Pixels) -> Self {
        let key = key.into();
        // Hidden while pressed, so the control's own `.active()` fill shows
        // through: a lit hover wash over it swallowed the press feedback.
        let layer = div()
            .id(SharedString::from(format!("{key}-wash")))
            .absolute()
            .inset_0()
            .rounded(radius)
            .bg(rgb(color))
            .group_active(key.clone(), |style| style.opacity(0.0));
        let layer = match transition(&key) {
            Some(Transition { hovered, at, epoch })
                if motion::animations_enabled()
                    && at.elapsed() < if hovered { FADE_IN } else { FADE_OUT } * 2 =>
            {
                let duration = if hovered { FADE_IN } else { FADE_OUT };
                layer
                    .with_animation(
                        SharedString::from(format!("{key}-wash-{epoch}")),
                        Animation::new(duration).with_easing(gpui::ease_out_quint()),
                        move |layer, delta| {
                            layer.opacity(if hovered { delta } else { 1.0 - delta })
                        },
                    )
                    .into_any_element()
            }
            Some(Transition { hovered, .. }) => layer
                .opacity(if hovered { 1.0 } else { 0.0 })
                .into_any_element(),
            None => layer.opacity(0.0).into_any_element(),
        };
        let listener_key = key.clone();
        self.group(key)
            .on_hover(move |hovered, window, _| {
                record(&listener_key, *hovered);
                window.refresh();
            })
            .child(layer)
    }
}

impl<T: StatefulInteractiveElement + ParentElement> HoverWash for T {}

/// The corner radius `rounded_md` resolves to, for controls that use it.
pub(crate) const RADIUS_MD: Pixels = px(6.0);
