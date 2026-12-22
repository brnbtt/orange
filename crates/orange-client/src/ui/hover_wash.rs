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
    /// The last frame this control was drawn in.
    seen: u64,
}

/// GPUI reports hover changes only from mouse movement over a control that is
/// still on screen. A control clicked to leave its screen never hears that
/// the pointer left, and neither does one the pointer left by leaving the
/// window, so both cases are settled here once per frame.
#[derive(Default)]
struct Hovers {
    frame: u64,
    pointer_inside: bool,
    by_key: HashMap<SharedString, Transition>,
}

impl Hovers {
    fn begin_frame(&mut self, pointer_inside: bool) {
        let last = self.frame;
        self.frame = last.wrapping_add(1);
        // Not drawn last frame means taken off screen: forget it, or it comes
        // back still lit. "Done" did, on every second visit to Settings.
        self.by_key.retain(|_, hover| hover.seen == last);
        if self.pointer_inside != pointer_inside {
            self.pointer_inside = pointer_inside;
            for hover in self.by_key.values_mut().filter(|hover| hover.hovered) {
                hover.at = Instant::now();
                hover.epoch = hover.epoch.wrapping_add(1);
            }
        }
    }

    fn transition(&mut self, key: &SharedString) -> Option<Transition> {
        let hover = self.by_key.get_mut(key)?;
        hover.seen = self.frame;
        Some(Transition {
            hovered: hover.hovered && self.pointer_inside,
            ..*hover
        })
    }

    fn record(&mut self, key: &SharedString, hovered: bool) {
        let epoch = self
            .by_key
            .get(key)
            .map_or(0, |last| last.epoch.wrapping_add(1));
        self.by_key.insert(
            key.clone(),
            Transition {
                hovered,
                at: Instant::now(),
                epoch,
                seen: self.frame,
            },
        );
    }
}

thread_local! {
    // GPUI renders and dispatches on one thread, so no synchronization.
    static HOVERS: RefCell<Hovers> = RefCell::default();
}

/// Call once at the start of each render of the window, before any control.
pub(crate) fn begin_hover_frame(pointer_inside: bool) {
    HOVERS.with(|hovers| hovers.borrow_mut().begin_frame(pointer_inside));
}

fn transition(key: &SharedString) -> Option<Transition> {
    HOVERS.with(|hovers| hovers.borrow_mut().transition(key))
}

fn record(key: &SharedString, hovered: bool) {
    HOVERS.with(|hovers| hovers.borrow_mut().record(key, hovered));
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
            Some(Transition {
                hovered, at, epoch, ..
            }) if motion::animations_enabled()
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

#[cfg(test)]
mod tests {
    use super::*;

    fn lit(hovers: &mut Hovers, key: &SharedString) -> bool {
        hovers.transition(key).is_some_and(|hover| hover.hovered)
    }

    #[test]
    fn a_control_that_left_the_screen_while_hovered_comes_back_unlit() {
        // Clicking "Done" leaves Settings with the pointer still on it. GPUI
        // drops the control without a hover-out, so it was still lit on the
        // next visit with the pointer nowhere near it.
        let done = SharedString::from("back-settings");
        let mut hovers = Hovers::default();
        hovers.begin_frame(true);
        assert!(!lit(&mut hovers, &done));
        hovers.record(&done, true);
        hovers.begin_frame(true);
        assert!(lit(&mut hovers, &done), "a hovered control stays lit");

        hovers.begin_frame(true); // Another screen: "Done" is not drawn.
        hovers.begin_frame(true);
        assert!(!lit(&mut hovers, &done));
        assert!(hovers.by_key.is_empty(), "departed controls accumulate");
    }

    #[test]
    fn a_control_the_pointer_left_by_leaving_the_window_goes_dark() {
        // The titlebar's close button sits in the corner, so the pointer
        // usually leaves it by leaving the window, which sends no mouse move.
        let close = SharedString::from("close");
        let mut hovers = Hovers::default();
        hovers.begin_frame(true);
        hovers.record(&close, true);
        hovers.begin_frame(true);
        let inside = hovers.transition(&close).unwrap();
        hovers.begin_frame(false);
        let outside = hovers.transition(&close).unwrap();
        assert!(inside.hovered && !outside.hovered);
        assert_ne!(inside.epoch, outside.epoch, "the fade-out must play");

        hovers.begin_frame(true);
        assert!(
            lit(&mut hovers, &close),
            "returning onto it lights it again"
        );
    }
}
