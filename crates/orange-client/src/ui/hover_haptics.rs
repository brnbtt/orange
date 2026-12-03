//! Pointer entry for the desktop window's opt-in controls.

use crate::sound::{self, HoverCue, HoverStyle};
use gpui::{canvas, prelude::*, DispatchPhase, ElementId, Global, MouseMoveEvent, Pixels, Point};
use std::cell::RefCell;

#[derive(Default)]
struct HoverState {
    frontmost: Option<(ElementId, HoverCue)>,
    hovered: Option<ElementId>,
    position: Option<Point<Pixels>>,
}

#[derive(Default)]
struct HoverHaptics(RefCell<HoverState>);

impl Global for HoverHaptics {}

pub(crate) trait HoverHapticExt: Sized {
    /// Opt in an enabled control after assigning its unique, stable ID.
    fn with_hover_haptic(self) -> Self {
        self.with_hover_style(HoverStyle::Control)
    }

    /// Derive the cue within this family from the element ID.
    fn with_hover_style(self, style: HoverStyle) -> Self;

    /// Set a specific variant for controls whose cues are heard side by side.
    fn with_hover_variant(self, style: HoverStyle, variant: u8) -> Self;
}

impl<T: StatefulInteractiveElement> HoverHapticExt for T {
    fn with_hover_style(self, style: HoverStyle) -> Self {
        mark_hover_target(self, |id| HoverCue::for_control(style, id))
    }

    fn with_hover_variant(self, style: HoverStyle, variant: u8) -> Self {
        mark_hover_target(self, |_| HoverCue::with_variant(style, variant))
    }
}

fn mark_hover_target<T: StatefulInteractiveElement>(
    mut element: T,
    cue: impl FnOnce(&ElementId) -> HoverCue,
) -> T {
    let id = element
        .interactivity()
        .element_id
        .clone()
        .expect("hover haptics need a control ID");
    let cue = cue(&id);
    element.on_mouse_move(move |_, _, cx| {
        let mut state = cx.global::<HoverHaptics>().0.borrow_mut();
        if state.frontmost.is_none() {
            state.frontmost = Some((id.clone(), cue));
        }
    })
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
                        let (target, cue) = state.frontmost.take().unzip();
                        let entered = target.is_some() && target != state.hovered;
                        state.hovered = target;
                        let moved = state.position.replace(event.position) != Some(event.position);
                        if let Some(cue) = cue.filter(|_| {
                            entered
                                && moved
                                && window.is_window_hovered()
                                && event.pressed_button.is_none()
                        }) {
                            sound::hover(cue);
                        }
                    }
                }
            });
        },
    )
    .absolute()
    .size_0()
}
