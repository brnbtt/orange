//! The design layer.
//!
//! One concern per module:
//!
//! - [`theme`] — the tokens. Colour, type, metrics, motion. No elements.
//! - [`controls`] — reusable elements. Buttons, pills, cards, chrome.
//! - [`focus_ring`] — keyboard-only focus styling.
//! - [`hover_wash`] — hover fills that fade in and out.
//! - [`mark`] — the logo, its states, and the frame generation behind them.
//! - [`decor`] — the ambient layer. The field, brackets, crosshairs.
//!
//! `view.rs` composes these into screens and owns their actions. The
//! rule that keeps the split honest: nothing below this module may know what
//! screen it is on, and nothing above it may name a colour.

mod controls;
mod decor;
mod focus_ring;
mod hover_wash;
mod mark;
mod theme;

pub(crate) use controls::*;
pub(crate) use decor::*;
pub(crate) use focus_ring::{track_input_modality, FocusRingExt};
pub(crate) use hover_wash::{begin_hover_frame, HoverWash, RADIUS_MD};
pub(crate) use mark::*;
pub(crate) use theme::*;
