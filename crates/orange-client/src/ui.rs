//! The design layer.
//!
//! One concern per module:
//!
//! - [`theme`] — the tokens. Colour, type, metrics, motion. No elements.
//! - [`controls`] — reusable elements. Buttons, pills, cards, chrome.
//! - [`hover_haptics`] — pointer-entry cues for interactive controls.
//! - [`mark`] — the logo, its states, and the frame generation behind them.
//! - [`decor`] — the ambient layer. Grid, brackets, crosshairs.
//!
//! `view.rs` composes these into screens and owns their actions. The
//! rule that keeps the split honest: nothing below this module may know what
//! screen it is on, and nothing above it may name a colour.

mod controls;
mod decor;
mod hover_haptics;
mod mark;
mod theme;

pub(crate) use controls::*;
pub(crate) use decor::*;
pub(crate) use hover_haptics::{track_hover_haptics, HoverHapticExt};
pub(crate) use mark::*;
pub(crate) use theme::*;
