//! The screen layer.
//!
//! This file owns only what every screen shares: the frame, the entry
//! animation, and the dispatch from [`Screen`] to the renderer that draws it.
//! Each screen lives in its own submodule and adds its renderers to `Orange`
//! there, so a change to one screen touches one file:
//!
//! - [`chrome`] — the titlebar and its window controls.
//! - [`toast`] — the floating notice layer above every screen.
//! - [`home`] — signed out, and home with the friends list.
//! - [`requests`] — the friend-request inbox that shares Home's list.
//! - [`pick`] — the share picker.
//! - [`stream`] — hosting a stream, and watching one.
//! - [`settings`] — the settings sections and cards.

mod chrome;
mod home;
mod pick;
mod requests;
mod settings;
mod stream;
mod toast;

use crate::{sound::UiCue, ui::*, Orange, Screen};

use gpui::{div, prelude::*, px, rgb, ClickEvent, Context, Window};

/// Use GPUI's same activation for the mouse and for Enter/Space on a focused
/// control. Sound follows the dispatched action, so empty surfaces do not
/// click and opening a screen does not play an extra button sound.
trait ActivateControl: StatefulInteractiveElement {
    fn on_activate(
        self,
        cx: &Context<Orange>,
        cue: impl Into<Option<UiCue>>,
        action: impl Fn(&mut Orange, &ClickEvent, &mut Window, &mut Context<Orange>) + 'static,
    ) -> Self {
        let cue = cue.into();
        self.tab_index(0)
            .on_click(cx.listener(move |this, event, window, cx| {
                let before = this.screen;
                let active = window.is_window_active();
                action(this, event, window, cx);
                cx.stop_propagation();
                this.play_interaction(before, active, cue);
            }))
    }
}

impl<T: StatefulInteractiveElement> ActivateControl for T {}

/// Scroll position of a list that only its own screen looks at, kept by the
/// window while the list is on screen. It is what lets the list show an edge
/// where rows are hidden; without one they just stopped at a hard cut.
fn list_scroll(
    key: &'static str,
    window: &mut Window,
    cx: &mut Context<Orange>,
) -> gpui::ScrollHandle {
    window
        .use_keyed_state(key, cx, |_, _| gpui::ScrollHandle::new())
        .read(cx)
        .clone()
}

impl Orange {
    /// Where a choice was a moment ago, if it is the one that just changed.
    fn choice_origin(&self, key: &'static str) -> Option<usize> {
        self.choice_motion
            .filter(|&(changed, _, at)| changed == key && at.elapsed() < motion::SLIDE * 2)
            .map(|(_, from, _)| from)
    }

    /// Record a choice leaving `from`, so its control animates the change.
    fn note_choice(&mut self, key: &'static str, from: usize) {
        self.choice_motion = Some((key, from, std::time::Instant::now()));
    }
}

/// Per-screen view metadata.
///
/// Every match here is exhaustive with no `_` arm on purpose. Adding a screen
/// should be a compile error in each of these, rather than a titlebar that
/// silently shows nothing.
impl Screen {
    /// Distinguishes screens for the entry animation, which restarts when this
    /// changes.
    fn animation_key(self) -> &'static str {
        match self {
            Screen::SignedOut => "signedout",
            Screen::Home => "home",
            Screen::PickWindow => "pick",
            Screen::Streaming => "streaming",
            Screen::Watching => "watching",
            Screen::Settings => "settings",
        }
    }

    fn breadcrumb(self, copy: &crate::i18n::Catalog) -> Option<&'static str> {
        match self {
            Screen::PickWindow => Some(copy.chrome.share),
            Screen::Streaming => Some(copy.chrome.streaming),
            Screen::Watching => Some(copy.chrome.watching),
            Screen::Settings => Some(copy.chrome.settings),
            Screen::SignedOut | Screen::Home => None,
        }
    }
}

impl Render for Orange {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let root_focus = self
            .root_focus
            .get_or_insert_with(|| cx.focus_handle().tab_stop(false))
            .clone();
        if window.focused(cx).is_none() {
            root_focus.focus(window);
        }
        // Decoration is awake only while this window is the one you are
        // looking at. GPUI refreshes the window when activation changes, so
        // reading it here is enough to wake the ambient field or let it
        // settle, and to start or stop the breathing indicators. The field
        // reads Windows' animation setting itself, since it also uses focus
        // to choose how brightly to sit still.
        let focused = window.is_window_active();
        self.animate = focused && motion::animations_enabled();
        begin_hover_frame(window.is_window_hovered());
        crate::capture::release_retired_images(window, cx);
        self.dismiss_friend_menu_for_state();
        self.dismiss_friend_menu_if_focus_left(window, cx);

        let key = self.screen.animation_key();
        if self.entered.0 != self.screen {
            let back = self.entered.0.transition_cue(self.screen) == Some(UiCue::Back);
            self.entered = (self.screen, back);
        }

        let body = match self.screen {
            Screen::SignedOut => self.render_signed_out(cx).into_any_element(),
            Screen::Home => self.render_home(window, cx).into_any_element(),
            Screen::PickWindow => self.render_pick(cx).into_any_element(),
            Screen::Streaming => self.render_streaming(window, cx).into_any_element(),
            Screen::Watching => self.render_watching(window, cx).into_any_element(),
            Screen::Settings => self.render_settings(cx).into_any_element(),
        };
        let toasts = self.render_toasts(window, cx);

        div()
            .id("orange-app")
            .relative()
            .flex()
            .flex_col()
            .size_full()
            .bg(rgb(BG))
            .text_sm()
            .font_family("Segoe UI")
            // GPUI records tab stops but does not bind Tab itself. Without
            // this, the options button could only gain focus with the mouse.
            .on_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, window, cx| {
                let modifiers = event.keystroke.modifiers;
                if event.keystroke.key == "tab"
                    && !modifiers.control
                    && !modifiers.alt
                    && !modifiers.platform
                {
                    if this.friend_menu.is_some() && !this.friend_menu_has_focus(window, cx) {
                        this.close_friend_menu_and_restore_focus(window);
                    }
                    if modifiers.shift {
                        window.focus_prev();
                    } else {
                        window.focus_next();
                    }
                    cx.stop_propagation();
                    cx.notify();
                }
            }))
            .child(track_input_modality())
            .child(self.render_titlebar(window.scale_factor(), cx))
            .child(
                div()
                    // GPUI also uses prevent_default to cancel Windows'
                    // non-client mouse-down. Keep fallback focus and its
                    // mouse handler below the titlebar so OS dragging survives.
                    .track_focus(&root_focus)
                    .on_any_mouse_down(|_, window, _| window.prevent_default())
                    .relative()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h(px(0.0))
                    // 20px gutters, 16 top, 16 bottom.
                    .px_5()
                    .pt_4()
                    .pb_4()
                    .gap_4()
                    // Keep the decorative field behind the content and retain
                    // its position in the animation across screen changes.
                    .child(ambient_field(focused))
                    .child(
                        div()
                            .relative()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_h(px(0.0))
                            .child(fade_in(key, self.entered.1, body)),
                    ),
            )
            // Last child, so it paints over the body.
            .children(toasts)
    }
}
