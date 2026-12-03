//! Pointer entry for the desktop window's opt-in controls.

use gpui::{canvas, prelude::*, DispatchPhase, ElementId, Global, MouseMoveEvent, Pixels, Point};
use std::cell::RefCell;

#[derive(Default)]
struct HoverState {
    frontmost: Option<ElementId>,
    hovered: Option<ElementId>,
    position: Option<Point<Pixels>>,
}

#[derive(Default)]
struct HoverHaptics(RefCell<HoverState>);

impl Global for HoverHaptics {}

pub(crate) trait HoverHapticExt {
    /// Opt in an enabled control after assigning its unique, stable ID.
    fn with_hover_haptic(self) -> Self;
}

impl<T: StatefulInteractiveElement> HoverHapticExt for T {
    fn with_hover_haptic(mut self) -> Self {
        let id = self
            .interactivity()
            .element_id
            .clone()
            .expect("hover haptics need a control ID");
        self.on_mouse_move(move |_, _, cx| {
            let mut state = cx.global::<HoverHaptics>().0.borrow_mut();
            if state.frontmost.is_none() {
                state.frontmost = Some(id.clone());
            }
        })
    }
}

/// Paint before the controls so this listener runs last in the bubble phase.
pub(crate) fn track_hover_haptics() -> impl IntoElement {
    canvas(
        |_, _, _| (),
        |_, _, window, cx| {
            if !cx.has_global::<HoverHaptics>() {
                cx.set_global(HoverHaptics::default());
            }
            // GPUI redraws on native window leave without dispatching a move.
            if !window.is_window_hovered() {
                *cx.global::<HoverHaptics>().0.borrow_mut() = HoverState::default();
            }

            // GPUI's hit-tested move handlers run front to back. Use the first
            // target alone: a button inside a right-clickable row is one hover.
            // This leaves hover styles, on_hover callbacks and propagation alone.
            window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
                let mut state = cx.global::<HoverHaptics>().0.borrow_mut();
                match phase {
                    DispatchPhase::Capture => state.frontmost = None,
                    DispatchPhase::Bubble => {
                        let target = state.frontmost.take();
                        let entered = target.is_some() && target != state.hovered;
                        state.hovered = target;
                        let moved = state.position.replace(event.position) != Some(event.position);
                        if entered
                            && moved
                            && window.is_window_hovered()
                            && event.pressed_button.is_none()
                        {
                            crate::sound::hover();
                        }
                    }
                }
            });
        },
    )
    .absolute()
    .size_0()
}
