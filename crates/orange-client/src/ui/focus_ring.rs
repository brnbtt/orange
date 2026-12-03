//! Focus styling that appears only while the keyboard is driving.
//!
//! GPUI 0.2 has no `:focus-visible`. Every control with a tab stop takes focus
//! on mouse down, so a `.focus()` style shows after an ordinary click and
//! stays until something else is clicked: the friend row's options button kept
//! a pale outline after its menu closed, and a clicked primary button stayed in
//! its hover colour. Browsers solved this by tracking the input modality, and
//! so does this module: a key press turns rings on, a pointer press turns them
//! off, and controls ask for a ring through [`FocusRingExt::focus_ring`].

use gpui::{canvas, prelude::*, DispatchPhase, KeyDownEvent, MouseDownEvent, StyleRefinement};
use std::cell::Cell;

thread_local! {
    // GPUI renders and dispatches on one thread, so no synchronization.
    static KEYBOARD_DRIVING: Cell<bool> = const { Cell::new(false) };
}

fn keyboard_driving() -> bool {
    KEYBOARD_DRIVING.with(Cell::get)
}

/// Record a modality change and repaint only when it actually changed.
fn set_keyboard_driving(driving: bool, window: &mut gpui::Window) {
    if KEYBOARD_DRIVING.with(|cell| cell.replace(driving)) != driving {
        window.refresh();
    }
}

pub(crate) trait FocusRingExt: InteractiveElement + Sized {
    /// `.focus()`, applied only when focus arrived from the keyboard.
    fn focus_ring(self, style: impl FnOnce(StyleRefinement) -> StyleRefinement) -> Self {
        if keyboard_driving() {
            self.focus(style)
        } else {
            self
        }
    }
}

impl<T: InteractiveElement> FocusRingExt for T {}

/// Watch both input devices in the capture phase, before any control can stop
/// propagation, without taking a hitbox from the content.
pub(crate) fn track_input_modality() -> impl IntoElement {
    canvas(
        |_, _, _| (),
        |_, _, window, _| {
            window.on_mouse_event(|_: &MouseDownEvent, phase, window, _| {
                if phase == DispatchPhase::Capture {
                    set_keyboard_driving(false, window);
                }
            });
            window.on_key_event(|event: &KeyDownEvent, phase, window, _| {
                // Modifiers alone do not move focus; Ctrl+C on a focused
                // control should not light it up.
                let key = event.keystroke.key.as_str();
                if phase == DispatchPhase::Capture
                    && matches!(
                        key,
                        "tab" | "enter" | "space" | "escape" | "up" | "down" | "left" | "right"
                    )
                {
                    set_keyboard_driving(true, window);
                }
            });
        },
    )
    .absolute()
    .size_0()
}
