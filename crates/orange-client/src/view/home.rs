//! The signed-out screen and the home screen with its friends list.

use super::ActivateControl;
use crate::{
    presence::{Presence, PresenceError},
    sound::UiCue,
    ui::*,
    Orange, Screen,
};

use gpui::{
    anchored, deferred, div, prelude::*, px, rgb, AnchoredPositionMode, Animation, AnimationExt,
    ClickEvent, Context, DragMoveEvent, FontWeight, KeyDownEvent, MouseButton, MouseDownEvent,
    Pixels, Point, SharedString, Timer, Window,
};
use std::time::Duration;

#[derive(Clone)]
struct FriendDrag {
    account_id: String,
    friend_id: String,
    name: String,
}

impl Render for FriendDrag {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .flex()
            .items_center()
            .gap_2()
            .max_w(px(240.0))
            .px_3()
            .py_2()
            .rounded_md()
            .border_1()
            .border_color(rgb(ORANGE))
            .bg(rgb(SURFACE))
            .shadow_md()
            .child(label("⠿", ORANGE))
            .child(label(self.name.clone(), TEXT).min_w(px(0.0)).one_line())
    }
}

/// Scroll a little while the pointer is held at a list edge. Returns false
/// once the pointer leaves the edge or that end is reached.
fn scroll_friend_drag(scroll: &gpui::ScrollHandle, pointer: Point<Pixels>) -> bool {
    let bounds = scroll.bounds();
    if pointer.x < bounds.left()
        || pointer.x > bounds.right()
        || pointer.y < bounds.top() - px(8.0)
        || pointer.y > bounds.bottom() + px(8.0)
    {
        return false;
    }
    let step = if pointer.y < bounds.top() + px(28.0) {
        px(12.0)
    } else if pointer.y > bounds.bottom() - px(28.0) {
        -px(12.0)
    } else {
        return false;
    };
    let mut offset = scroll.offset();
    let next = (offset.y + step)
        .max(-scroll.max_offset().height)
        .min(px(0.0));
    if next == offset.y {
        return false;
    }
    offset.y = next;
    scroll.set_offset(offset);
    true
}

impl Orange {
    pub(super) fn render_signed_out(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let copy = self.copy();
        let animate = self.animate;
        let logging_in = self.logging_in.is_some();
        div()
            .flex()
            .flex_col()
            .gap_5()
            .flex_1()
            .justify_center()
            .items_center()
            .px_2()
            // The mark reports the wait, so "Waiting for Discord…" on the
            // button is not the only thing saying anything is happening.
            .child(logo(
                MARK_BRAND,
                if logging_in {
                    LogoState::Loading
                } else {
                    LogoState::Idle
                },
                self.logo_epoch,
                animate,
            ))
            .child(wordmark(20.0))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1p5()
                    .items_center()
                    .child(heading(copy.home.share_heading, 20.0))
                    .child(
                        div()
                            .max_w(px(260.0))
                            .text_center()
                            .text_xs()
                            .text_color(rgb(MUTED))
                            .child(copy.home.share_blurb),
                    ),
            )
            .child(
                div().w_full().max_w(px(280.0)).child(
                    primary(
                        "signin",
                        if logging_in {
                            copy.home.waiting_discord
                        } else {
                            copy.home.sign_in_discord
                        },
                        false,
                    )
                    .when(logging_in, |d| d.bg(rgb(ORANGE_DIM)))
                    .when(!logging_in, |button| {
                        button.on_activate(cx, UiCue::Confirm, |this, _, _, cx| {
                            this.start_login();
                            cx.notify();
                        })
                    }),
                ),
            )
            // Always laid out, so starting a sign-in does not lift the whole
            // centred column by a line.
            .child(
                label(copy.home.finish_in_browser, FAINT)
                    .text_xs()
                    .when(!logging_in, |line| line.opacity(0.0)),
            )
            // Identity is optional in the protocol - it only attaches a name.
            // Blocking streaming behind it would be a self-imposed limit.
            .child(quiet("skip", copy.home.continue_without).on_activate(
                cx,
                None,
                |this, _, _, cx| {
                    this.logging_in = None;
                    this.screen = Screen::Home;
                    cx.notify();
                },
            ))
    }

    /// One friend row: picture, name, what they are doing, and the action.
    ///
    /// Lives outside `render_home` so the list and its states stay one
    /// description rather than two that drift.
    fn friend_row(&self, index: usize, cx: &mut Context<Self>) -> gpui::Stateful<gpui::Div> {
        let friend = &self.friends[index];
        let state = self.presence.get(&friend.id).cloned();
        let polled = self.presence_error.is_none() && !self.presence.is_empty();
        let copy = self.copy();
        let (status, status_color) = match (&state, polled) {
            (Some(Presence::Live { .. }), _) => (copy.home.streaming_now, SUCCESS),
            (Some(Presence::Full), _) => (copy.home.stream_full, MUTED),
            (Some(Presence::Watching), _) => (copy.home.watching, WATCHING),
            (Some(Presence::Offline), _) | (None, true) => (copy.home.not_streaming, MUTED),
            (None, false) => (copy.home.checking, FAINT),
        };
        let joinable = match &state {
            Some(Presence::Live { code }) => Some(code.clone()),
            _ => None,
        };
        let alerts_muted = self.friend_stream_alerts_muted(&friend.id);
        let already_watching = joinable
            .as_ref()
            .is_some_and(|code| self.watches.iter().any(|watch| &watch.code == code));
        let friend_id = friend.id.clone();
        let drag = self
            .session
            .as_ref()
            .filter(|_| self.friends.len() > 1)
            .map(|session| FriendDrag {
                account_id: session.id.clone(),
                friend_id: friend.id.clone(),
                name: friend.name.clone(),
            });
        let drop_target = friend.id.clone();
        let friend_for_menu = friend.clone();
        let menu_open = self
            .friend_menu
            .as_ref()
            .is_some_and(|menu| menu.friend_id == friend.id);
        let (menu_border, menu_hover_border, menu_focus_border) = if menu_open {
            (ORANGE, ORANGE, ORANGE)
        } else {
            (BORDER, BORDER_HOVER, MUTED)
        };
        div()
            .id(SharedString::from(format!("friend-row-{}", friend.id)))
            .flex()
            .flex_row()
            .flex_shrink_0()
            .items_center()
            .justify_between()
            .gap_2()
            .min_h(px(60.0))
            .px_3()
            .py_2()
            .rounded_md()
            .bg(rgb(SURFACE))
            .border_1()
            .border_color(rgb(BORDER))
            .hover(|style| style.border_color(rgb(BORDER_HOVER)))
            .hover_wash(format!("friend-row-{}", friend.id), 0x1f1f24, RADIUS_MD)
            .drag_over::<FriendDrag>(move |style, drag, _, _| {
                if drag.friend_id == drop_target {
                    style
                } else {
                    style.border_color(rgb(ORANGE)).bg(rgb(SURFACE_HOVER))
                }
            })
            .on_drop(cx.listener({
                let target_id = friend.id.clone();
                move |this, drag: &FriendDrag, _, cx| {
                    if this.screen == Screen::Home
                        && !this.requests_open
                        && this
                            .session
                            .as_ref()
                            .is_some_and(|s| s.id == drag.account_id)
                        && this.move_friend_to(&drag.friend_id, &target_id)
                    {
                        cx.notify();
                    }
                }
            }))
            // Tab changes focus on key-down in the frame. Key-up reaches the
            // newly focused row, including rows outside the current viewport.
            .on_key_up(cx.listener(move |this, event: &gpui::KeyUpEvent, _, cx| {
                if event.keystroke.key == "tab" {
                    this.friends_scroll.scroll_to_item(index);
                    cx.notify();
                }
            }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener({
                    let friend_for_menu = friend_for_menu.clone();
                    move |this, event: &MouseDownEvent, window, cx| {
                        this.open_friend_menu(&friend_for_menu, event.position, window, cx);
                        this.play_interaction(
                            this.screen,
                            window.is_window_active(),
                            Some(UiCue::MenuOpen),
                        );
                        cx.stop_propagation();
                        cx.notify();
                    }
                }),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .min_w(px(0.0))
                    .children(drag.map(|drag| {
                        div()
                            .id(SharedString::from(format!(
                                "friend-drag-{}",
                                drag.friend_id
                            )))
                            .flex()
                            .items_center()
                            .justify_center()
                            .w(px(16.0))
                            .h(px(32.0))
                            .flex_shrink_0()
                            .text_color(rgb(FAINT))
                            .cursor_move()
                            .hover(|style| style.text_color(rgb(ORANGE)))
                            .child("⠿")
                            .on_drag(drag, |drag, _, _, cx| cx.new(|_| drag.clone()))
                    }))
                    .child(avatar(
                        self.friend_avatars.get(&friend.id).cloned(),
                        &friend.name,
                        32.0,
                    ))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_0p5()
                            .min_w(px(0.0))
                            .child(
                                label(friend.name.clone(), TEXT)
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .one_line(),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_1()
                                    .min_w(px(0.0))
                                    .child(if matches!(state, Some(Presence::Live { .. })) {
                                        live_dot(self.animate).into_any_element()
                                    } else {
                                        dot(status_color).into_any_element()
                                    })
                                    .child(appear(
                                        SharedString::from(format!("{}-{status}", friend.id)),
                                        motion::QUICK,
                                        label(status, status_color).text_xs().flex_shrink_0(),
                                    ))
                                    // On the status line rather than a third
                                    // line of its own: muting from the menu
                                    // used to grow this row and push every
                                    // row below it down.
                                    .children(alerts_muted.then(|| {
                                        label(format!("\u{b7} {}", copy.home.alerts_muted), FAINT)
                                            .text_xs()
                                            .whitespace_nowrap()
                                            .overflow_hidden()
                                    })),
                            ),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .flex_shrink_0()
                    .child(match (joinable, already_watching) {
                        (Some(_), true) => label(copy.home.watching, FAINT)
                            .text_xs()
                            .into_any_element(),
                        (Some(code), false) => slide_in(
                            SharedString::from(format!("join-in-{friend_id}")),
                            motion::ENTER,
                            8.0,
                            compact_primary(
                                SharedString::from(format!("join-friend-{}", friend_id)),
                                copy.home.join,
                            )
                            .on_activate(
                                cx,
                                None,
                                move |this, _, _, cx| {
                                    this.join(code.clone());
                                    cx.notify();
                                },
                            ),
                        )
                        .into_any_element(),
                        (None, _) => div().into_any_element(),
                    })
                    .child(
                        div()
                            .id(SharedString::from(format!("friend-row-more-{}", friend_id)))
                            .w(px(26.0))
                            .h(px(26.0))
                            .rounded_md()
                            .border_1()
                            .border_color(rgb(menu_border))
                            .text_color(rgb(MUTED))
                            .text_sm()
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .when(menu_open, |button| {
                                button.bg(rgb(SURFACE_HOVER)).text_color(rgb(TEXT))
                            })
                            .hover(move |style| {
                                style
                                    .bg(rgb(SURFACE_HOVER))
                                    .border_color(rgb(menu_hover_border))
                                    .text_color(rgb(TEXT))
                            })
                            // Closing the menu restores focus for keyboard navigation.
                            // Keep that outline visible without the open-menu accent.
                            .focus_ring(move |style| {
                                style
                                    .border_color(rgb(menu_focus_border))
                                    .text_color(rgb(TEXT))
                                    .bg(rgb(SURFACE_HOVER))
                            })
                            .child("\u{22EF}")
                            .on_activate(cx, UiCue::MenuOpen, {
                                move |this, event: &ClickEvent, window, cx| {
                                    this.open_friend_menu(
                                        &friend_for_menu,
                                        event.position(),
                                        window,
                                        cx,
                                    );
                                    cx.notify();
                                }
                            }),
                    ),
            )
    }

    fn move_friend_from_menu(&mut self, offset: isize) -> Option<gpui::FocusHandle> {
        let id = self.friend_menu_target()?.id.clone();
        let index = self.friends.iter().position(|friend| friend.id == id)?;
        let target = index.checked_add_signed(offset)?;
        let target_id = self.friends.get(target)?.id.clone();
        let focus = self
            .friend_menu
            .as_ref()
            .and_then(|menu| menu.return_focus.clone());
        self.close_friend_menu();
        if self.move_friend_to(&id, &target_id) {
            self.friends_scroll.scroll_to_item(target);
        }
        focus
    }

    fn render_friend_menu(&self, cx: &mut Context<Self>) -> Option<gpui::Deferred> {
        let menu = self.friend_menu.as_ref()?;
        let target = self.friend_menu_target()?;
        let friend_name = menu.friend_name.clone();
        let alerts_muted = self.friend_stream_alerts_muted(&target.id);
        let copy = self.copy();
        let mute_label = if alerts_muted {
            copy.home.unmute_alerts
        } else {
            copy.home.mute_alerts
        };
        let mute = div()
            .id("friend-menu-mute")
            .flex()
            .items_center()
            .px_2()
            .h(px(30.0))
            .rounded_md()
            .text_color(rgb(TEXT))
            .text_xs()
            .cursor_pointer()
            .hover_wash("friend-menu-mute", SURFACE_HOVER, RADIUS_MD)
            .focus_ring(|style| style.bg(rgb(SURFACE_HOVER)))
            .child(div().min_w(px(0.0)).one_line().child(mute_label))
            .on_activate(cx, UiCue::Select, |this, _, window, cx| {
                if let Some(focus) = this.toggle_friend_stream_alerts_from_menu() {
                    focus.focus(window);
                }
                cx.notify();
            });
        let mute = if let Some(mute_focus) = menu.mute_focus.clone() {
            mute.track_focus(&mute_focus)
        } else {
            mute
        };
        let index = self
            .friends
            .iter()
            .position(|friend| friend.id == target.id)?;
        let move_action = |id, title, offset, focus: Option<gpui::FocusHandle>| {
            let action = div()
                .id(id)
                .flex()
                .items_center()
                .px_2()
                .h(px(30.0))
                .rounded_md()
                .text_color(rgb(TEXT))
                .text_xs()
                .cursor_pointer()
                .hover_wash(id, SURFACE_HOVER, RADIUS_MD)
                .focus_ring(|style| style.bg(rgb(SURFACE_HOVER)))
                .child(title)
                .on_activate(cx, UiCue::Select, move |this, _, window, cx| {
                    if let Some(focus) = this.move_friend_from_menu(offset) {
                        focus.focus(window);
                    }
                    cx.notify();
                });
            if let Some(focus) = focus {
                action.track_focus(&focus)
            } else {
                action
            }
        };
        let move_up = (index > 0).then(|| {
            move_action(
                "friend-menu-move-up",
                copy.home.move_friend_up,
                -1,
                menu.move_up_focus.clone(),
            )
        });
        let move_down = (index + 1 < self.friends.len()).then(|| {
            move_action(
                "friend-menu-move-down",
                copy.home.move_friend_down,
                1,
                menu.move_down_focus.clone(),
            )
        });
        let remove = div()
            .id("friend-menu-remove")
            .flex()
            .items_center()
            .px_2()
            .h(px(30.0))
            .rounded_md()
            .text_color(rgb(DANGER))
            .text_xs()
            .cursor_pointer()
            .hover_wash("friend-menu-remove", DANGER_WASH, RADIUS_MD)
            .focus_ring(|style| style.bg(rgb(DANGER_WASH)))
            .child(copy.home.remove_friend)
            .on_activate(cx, UiCue::Back, |this, _, window, cx| {
                if let Some(focus) = this.remove_friend_from_menu() {
                    focus.focus(window);
                }
                cx.notify();
            });
        let remove = if let Some(remove_focus) = menu.remove_focus.clone() {
            remove.track_focus(&remove_focus)
        } else {
            remove
        };
        let menu_card = card()
            .id("friend-context-menu")
            .occlude()
            .w(px(228.0))
            .p_1()
            .gap_1()
            .shadow_md()
            .on_mouse_down_out(cx.listener(|this, _, window, cx| {
                this.close_friend_menu_and_restore_focus(window);
                this.play_interaction(
                    this.screen,
                    window.is_window_active(),
                    Some(UiCue::MenuClose),
                );
                cx.notify();
            }))
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape" && this.friend_menu.is_some() {
                    this.close_friend_menu_and_restore_focus(window);
                    this.play_interaction(
                        this.screen,
                        window.is_window_active(),
                        Some(UiCue::MenuClose),
                    );
                    cx.stop_propagation();
                    cx.notify();
                }
            }))
            .child(label(friend_name, MUTED).text_xs().px_2().py_1().one_line())
            .child(mute)
            .children(move_up)
            .children(move_down)
            .child(remove);
        let menu_card = if let Some(menu_focus) = menu.menu_focus.clone() {
            menu_card.track_focus(&menu_focus)
        } else {
            menu_card
        };
        Some(
            deferred(
                anchored()
                    .position(menu.anchor)
                    .position_mode(AnchoredPositionMode::Window)
                    .snap_to_window_with_margin(px(8.0))
                    .child(rise(
                        SharedString::from(format!("friend-menu-in-{}", menu.friend_id)),
                        motion::QUICK,
                        menu_card,
                    )),
            )
            .with_priority(1),
        )
    }

    pub(super) fn render_friend_offer(&self, cx: &mut Context<Self>) -> Option<gpui::Div> {
        // Offered rather than added: a code gets pasted into group chats, so
        // silently keeping everyone who clicks it would hand strangers a
        // permanent view of when this user streams.
        self.pending_friend().map(|friend| {
            let copy = self.copy();
            let name = friend.name.clone();
            let id = friend.id.clone();
            let busy = self.friend_sync.busy();
            card()
                .flex_row()
                .items_center()
                .justify_between()
                .gap_3()
                .flex_shrink_0()
                .border_color(rgb(ORANGE_DIM))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2p5()
                        .min_w(px(0.0))
                        .child(avatar(None, &name, 28.0))
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .gap_0p5()
                                .min_w(px(0.0))
                                .child(
                                    label(name.clone(), TEXT)
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .one_line(),
                                )
                                .child(
                                    label(crate::i18n::fill(copy.home.discord_id, &id), MUTED)
                                        .text_xs()
                                        .one_line(),
                                ),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .flex_shrink_0()
                        .child(
                            compact_primary(
                                "keep-friend",
                                stable_label(
                                    if busy {
                                        copy.home.saving
                                    } else {
                                        copy.home.send_request
                                    },
                                    &[copy.home.send_request, copy.home.saving],
                                ),
                            )
                            .on_activate(
                                cx,
                                (!busy).then_some(UiCue::Confirm),
                                move |this, _, _, cx| {
                                    // Act on the person rendered, not whoever
                                    // happens to lead the queue when clicked.
                                    this.add_friend(friend.clone());
                                    cx.notify();
                                },
                            ),
                        )
                        .child(
                            div()
                                .id("dismiss-friend")
                                .text_xs()
                                .text_color(rgb(FAINT))
                                .cursor_pointer()
                                .hover(|style| style.text_color(rgb(TEXT)))
                                .focus_ring(|style| {
                                    style.text_color(rgb(TEXT)).bg(rgb(SURFACE_HOVER))
                                })
                                .child(copy.home.dismiss)
                                .on_activate(cx, None, move |this, _, _, cx| {
                                    this.dismiss_friend_offer(&id);
                                    cx.notify();
                                }),
                        ),
                )
        })
    }

    fn render_friend_controls(&self, cx: &mut Context<Self>) -> gpui::Div {
        let copy = self.copy();
        let incoming = self.friend_sync.snapshot.incoming.len();
        let sync_status = if self.friend_sync.busy() {
            Some(copy.home.saving)
        } else if !self.friend_sync.synced && self.friend_sync.error.is_none() {
            // Not beside the error card, which says it is not getting through.
            Some(copy.home.syncing)
        } else {
            None
        };
        let tab = |id, title: &'static str, count: usize, active, accent_count| {
            div()
                .id(id)
                .relative()
                .flex()
                .flex_shrink_0()
                .items_center()
                .gap_2()
                .h(px(40.0))
                .px_3()
                .text_color(rgb(if active { TEXT } else { MUTED }))
                .cursor_pointer()
                .hover(|style| style.text_color(rgb(TEXT)))
                .focus_ring(|style| style.bg(rgb(SURFACE_HOVER)).text_color(rgb(TEXT)))
                // One weight for both states: bolding only the active title
                // widened it and slid the neighbouring tab sideways on switch.
                .child(
                    div()
                        .text_sm()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(title),
                )
                .child(
                    div()
                        .min_w(px(14.0))
                        .font_family("Cascadia Mono")
                        .text_size(px(11.0))
                        .text_color(rgb(if accent_count { ORANGE } else { MUTED }))
                        .child(count.to_string()),
                )
                .children(active.then(|| {
                    // Grows out from the middle when a tab becomes active.
                    let line = div().h(px(2.0)).w_full().rounded_full().bg(rgb(ORANGE));
                    div()
                        .absolute()
                        .bottom_0()
                        .left_3()
                        .right_3()
                        .flex()
                        .justify_center()
                        .child(if motion::animations_enabled() {
                            line.with_animation(
                                SharedString::from(format!("{id}-underline")),
                                Animation::new(motion::SLIDE).with_easing(gpui::ease_out_quint()),
                                |line, delta| line.w(gpui::relative(delta)),
                            )
                            .into_any_element()
                        } else {
                            line.into_any_element()
                        })
                }))
        };

        div()
            .relative()
            .flex()
            .flex_col()
            .flex_shrink_0()
            .gap_2()
            .child(
                div()
                    .flex()
                    .items_center()
                    .h(px(41.0))
                    .border_b_1()
                    .border_color(rgb(BORDER))
                    .child(
                        tab(
                            "friends-tab",
                            copy.home.tab_friends,
                            self.friends.len(),
                            !self.requests_open,
                            false,
                        )
                        .on_activate(
                            cx,
                            self.requests_open.then_some(UiCue::Select),
                            |this, _, _, cx| {
                                this.requests_open = false;
                                this.close_friend_menu();
                                cx.notify();
                            },
                        ),
                    )
                    .child(
                        tab(
                            "requests-tab",
                            copy.home.tab_requests,
                            incoming,
                            self.requests_open,
                            incoming > 0,
                        )
                        .on_activate(
                            cx,
                            (!self.requests_open).then_some(UiCue::Select),
                            |this, _, _, cx| {
                                this.requests_open = true;
                                this.close_friend_menu();
                                this.friend_sync.refresh();
                                cx.notify();
                            },
                        ),
                    )
                    .child(
                        div().flex_1().min_w(px(0.0)).children(
                            sync_status.map(|status| {
                                label(status, MUTED).text_xs().text_right().one_line()
                            }),
                        ),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(ghost("paste-friend", copy.home.add_friend).on_activate(
                        cx,
                        // Silent: an offer card appearing is the answer, and
                        // an unusable clipboard should not sound like success.
                        None,
                        |this, _, _, cx| {
                            let code = cx
                                .read_from_clipboard()
                                .and_then(|item| item.text())
                                .unwrap_or_default();
                            this.offer_friend_code(&code);
                            cx.notify();
                        },
                    ))
                    .child(
                        row_action("copy-friend", copy.home.copy_my_code).on_activate(
                            cx,
                            UiCue::Copied,
                            |this, _, _, cx| {
                                match this.session.as_ref().map(|s| s.friend_code()) {
                                    Some(Ok(code)) => {
                                        cx.write_to_clipboard(gpui::ClipboardItem::new_string(
                                            code,
                                        ));
                                        this.friend_code_help = false;
                                        this.show_notice(
                                            crate::NoticeKind::Success,
                                            this.copy().home.friend_code_copied,
                                        );
                                    }
                                    Some(Err(error)) => {
                                        crate::problems::note("friend code", error);
                                        this.show_error(this.copy().notice.copy_code_failed);
                                    }
                                    None => this.show_error(this.copy().notice.sign_in_share_code),
                                }
                                cx.notify();
                            },
                        ),
                    ),
            )
            .children(self.friend_code_help.then(|| {
                // Hung below the buttons over the list rather than inserted
                // into it, so the guidance appearing does not push the
                // friends list down. Any click elsewhere puts it away.
                deferred(
                    div()
                        .absolute()
                        .top(gpui::relative(1.0))
                        .left_0()
                        .right_0()
                        .pt_2()
                        .child(rise(
                            "friend-code-help",
                            motion::ENTER,
                            card()
                                .id("friend-code-help-card")
                                .occlude()
                                .gap_1()
                                .px_3()
                                .py_2p5()
                                .border_color(rgb(ORANGE_DIM))
                                .shadow_lg()
                                .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                                    this.friend_code_help = false;
                                    cx.notify();
                                }))
                                .child(
                                    label(copy.home.friend_code_clipboard, TEXT)
                                        .text_xs()
                                        .font_weight(FontWeight::SEMIBOLD),
                                )
                                .child(label(copy.home.copy_their_code, MUTED).text_xs()),
                        )),
                )
                .with_priority(1)
            }))
    }

    pub(super) fn render_home(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let copy = self.copy();
        let hosting = self.host.is_some();
        let watching = !self.watches.is_empty();
        let signed_in = self.session.is_some();
        // The way back to the open viewers. It lived only in the friends
        // list's header, so joining by code with no friends added, or with
        // Requests open, left no route to the Watching screen at all.
        let watchers_link = watching.then(|| {
            div()
                .id("open-watching")
                .cursor_pointer()
                .focus_ring(|style| style.bg(rgb(SURFACE_HOVER)))
                .child(micro(
                    crate::i18n::fill(
                        if self.watches.len() == 1 {
                            copy.home.open_watcher
                        } else {
                            copy.home.open_watchers
                        },
                        self.watches.len(),
                    ),
                    SUCCESS,
                ))
                .on_activate(cx, None, |this, _, _, cx| {
                    this.screen = Screen::Watching;
                    cx.notify();
                })
        });
        let list_header = !self.requests_open && !self.friends.is_empty();
        let (header_link, own_row_link) = if list_header {
            (watchers_link, None)
        } else {
            (None, watchers_link)
        };
        let defaults = format!(
            "{} · {} FPS",
            self.quality().label.to_ascii_uppercase(),
            self.fps
        );
        let user_name = self
            .session
            .as_ref()
            .map(|session| session.name.clone())
            .unwrap_or_else(|| copy.home.anonymous.into());
        let avatar_image = self.avatar.clone();
        let live = self
            .friends
            .iter()
            .filter(|friend| {
                matches!(
                    self.presence.get(&friend.id),
                    Some(Presence::Live { .. } | Presence::Full)
                )
            })
            .count();
        let rows: Vec<_> = (0..self.friends.len())
            .map(|index| {
                // Rows settle in one after another when Home opens; keyed by
                // friend so a row that is already showing never replays.
                rise(
                    SharedString::from(format!("friend-in-{}", self.friends[index].id)),
                    stagger(index),
                    self.friend_row(index, cx),
                )
                .into_any_element()
            })
            .collect();
        let offer = self.render_friend_offer(cx).map(|card| {
            let key = self
                .next_pending_friend()
                .map_or("", |friend| friend.id.as_str());
            rise(
                SharedString::from(format!("offer-in-{key}")),
                motion::ENTER,
                card,
            )
        });

        div()
            .flex()
            .flex_col()
            .gap_3()
            .flex_1()
            .min_h(px(0.0))
            .children(hosting.then(|| {
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .flex_shrink_0()
                    .child(live_dot(self.animate))
                    .child(micro(copy.home.streaming_now.to_uppercase(), SUCCESS))
                    .child(div().flex_1().h(px(1.0)).bg(rgb(BORDER)))
                    .child(micro(defaults, MUTED))
            }))
            .children(own_row_link.map(|link| {
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .flex_shrink_0()
                    .child(live_dot(self.animate))
                    .child(micro(copy.home.watching.to_uppercase(), SUCCESS))
                    .child(div().flex_1().h(px(1.0)).bg(rgb(BORDER)))
                    .child(link)
            }))
            .child(if signed_in {
                self.render_friend_controls(cx)
            } else {
                setting_row(
                    copy.home.add_friends_without,
                    copy.home.sign_in_to_exchange,
                    ghost("friends-signin", copy.home.sign_in)
                        .on_activate(cx, UiCue::Confirm, |this, _, _, cx| {
                            this.begin_sign_in();
                            cx.notify();
                        })
                        .into_any_element(),
                )
            })
            .children(self.friend_sync.error.as_ref().and_then(|error| {
                let (title, advice) = match error {
                    PresenceError::SignedOut => (copy.home.sign_in_again_sync, None),
                    PresenceError::Outdated => (copy.home.relay_outdated, None),
                    PresenceError::Unreachable(_) => (
                        copy.home.could_not_reach_relay,
                        Some(copy.home.relay_retrying),
                    ),
                    // The relay answered, so there is nothing to retry. The
                    // notice about the change says what was wrong with it.
                    PresenceError::Refused(..) => return None,
                };
                Some(
                    card()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .gap_3()
                        .py_2()
                        .flex_shrink_0()
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .min_w(px(0.0))
                                .child(label(title, DANGER).text_xs())
                                .children(advice.map(|advice| label(advice, MUTED).text_xs())),
                        )
                        .child(row_action("retry-friends", copy.home.retry).on_activate(
                            cx,
                            None,
                            |this, _, _, cx| {
                                if matches!(this.friend_sync.error, Some(PresenceError::SignedOut))
                                {
                                    this.begin_sign_in();
                                } else {
                                    this.friend_sync.refresh();
                                }
                                cx.notify();
                            },
                        )),
                )
            }))
            .children(if self.requests_open { None } else { offer })
            .child(if self.requests_open {
                self.render_requests(window, cx).into_any_element()
            } else if self.friends.is_empty() {
                // Direct adding is available before either person streams.
                // Keep this compact so the offer and both code actions fit.
                empty_state(
                    "empty-friends",
                    copy.home.no_friends_yet,
                    copy.home.add_friends_above,
                    Some(copy.home.already_have_code),
                )
                .into_any_element()
            } else {
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .flex_1()
                    .min_h(px(0.0))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .flex_shrink_0()
                            .child(micro(
                                crate::i18n::fill2(
                                    copy.home.of_streaming,
                                    live,
                                    self.friends.len(),
                                ),
                                if live > 0 { SUCCESS } else { MUTED },
                            ))
                            .child(div().flex_1().h(px(1.0)).bg(rgb(BORDER)))
                            .children(
                                (self.friends.len() > 1 && !watching)
                                    .then(|| micro(copy.home.drag_to_reorder, FAINT)),
                            )
                            .children(header_link),
                    )
                    // Both polls fail together when the relay is unreachable.
                    // The card above already says so, and can retry.
                    .children(
                        self.presence_error
                            .as_ref()
                            .filter(|_| self.friend_sync.error.is_none())
                            .map(|error| match error {
                                // The relay answered; it simply does not know this
                                // session any more. Reporting that as a network fault
                                // sends people to look at their connection, and the
                                // raw URL tells them nothing they can act on.
                                PresenceError::SignedOut => card()
                                    .flex_row()
                                    .items_center()
                                    .justify_between()
                                    .gap_3()
                                    .py_2()
                                    .flex_shrink_0()
                                    .border_color(rgb(ORANGE_DIM))
                                    .child(
                                        div()
                                            .flex()
                                            .flex_col()
                                            .gap_0p5()
                                            .min_w(px(0.0))
                                            .child(
                                                label(copy.home.signed_out, TEXT)
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .text_xs(),
                                            )
                                            .child(
                                                label(copy.home.relay_restarted, FAINT).text_xs(),
                                            ),
                                    )
                                    .child(
                                        ghost("presence-signin", copy.home.sign_in).on_activate(
                                            cx,
                                            UiCue::Confirm,
                                            |this, _, _, cx| {
                                                this.begin_sign_in();
                                                cx.notify();
                                            },
                                        ),
                                    ),
                                _ => card()
                                    .py_2()
                                    .gap_0()
                                    .flex_shrink_0()
                                    .child(label(copy.home.could_not_reach_relay, DANGER).text_xs())
                                    .child(label(copy.home.relay_retrying, MUTED).text_xs()),
                            }),
                    )
                    .child(
                        div()
                            .relative()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_h(px(0.0))
                            .child(
                                div()
                                    .id("friend-list")
                                    .track_scroll(&self.friends_scroll)
                                    .flex()
                                    .flex_col()
                                    .gap_2()
                                    .flex_1()
                                    .min_h(px(0.0))
                                    .overflow_y_scroll()
                                    .on_drag_move(cx.listener(
                                        |this, event: &DragMoveEvent<FriendDrag>, window, cx| {
                                            if this.friend_drag_scrolling
                                                || !scroll_friend_drag(
                                                    &this.friends_scroll,
                                                    event.event.position,
                                                )
                                            {
                                                return;
                                            }
                                            this.friend_drag_scrolling = true;
                                            cx.notify();
                                            // Mouse-move events stop when the pointer is held still.
                                            // Keep scrolling at the edge until release, exit or the end.
                                            cx.spawn_in(window, async move |this, cx| loop {
                                                Timer::after(Duration::from_millis(32)).await;
                                                let keep_going =
                                                    this.update_in(cx, |this, window, cx| {
                                                        let active = cx.has_active_drag()
                                                            && window.is_window_active()
                                                            && this.screen == Screen::Home
                                                            && !this.requests_open;
                                                        let moved = active
                                                            && scroll_friend_drag(
                                                                &this.friends_scroll,
                                                                window.mouse_position(),
                                                            );
                                                        if moved {
                                                            cx.notify();
                                                        } else {
                                                            this.friend_drag_scrolling = false;
                                                        }
                                                        moved
                                                    });
                                                if !matches!(keep_going, Ok(true)) {
                                                    break;
                                                }
                                            })
                                            .detach();
                                        },
                                    ))
                                    .children(rows),
                            )
                            .child(list_scroll_edge_affordances(&self.friends_scroll)),
                    )
                    .into_any_element()
            })
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .flex_shrink_0()
                    .child(
                        primary(
                            "start",
                            div()
                                .flex()
                                .items_center()
                                .gap_2()
                                .child(share_icon(INK))
                                .child(if hosting {
                                    copy.home.view_active_stream
                                } else {
                                    copy.home.start_streaming
                                }),
                            false,
                        )
                        .h(px(40.0))
                        .px_3()
                        .border_1()
                        .border_color(rgb(ORANGE_HOT))
                        .flex_1()
                        .min_w(px(0.0))
                        .on_activate(cx, None, move |this, _, _, cx| {
                            if hosting {
                                this.screen = Screen::Streaming;
                            } else {
                                this.refresh_windows();
                                this.screen = Screen::PickWindow;
                            }
                            cx.notify();
                        }),
                    )
                    .child(
                        secondary(
                            "join-code",
                            div()
                                .flex()
                                .items_center()
                                .gap_2()
                                .child(join_icon(TEXT))
                                .child(copy.home.join_with_code),
                        )
                        .h(px(40.0))
                        .px_3()
                        .w(px(180.0))
                        .flex_shrink_0()
                        .on_activate(cx, None, |this, _, _, cx| {
                            // A room code opens video; a personal code only adds a
                            // friend. Keep the clipboard actions distinct.
                            let code = cx
                                .read_from_clipboard()
                                .and_then(|item| item.text())
                                .unwrap_or_default();
                            this.join(code);
                            cx.notify();
                        }),
                    ),
            )
            .children(self.render_friend_menu(cx))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_3()
                    .flex_shrink_0()
                    .pt_3()
                    .border_t_1()
                    .border_color(rgb(BORDER))
                    // Nobody is signed in as "Anonymous", and there is nothing
                    // to sign out of. The card at the top offers signing in.
                    .child(identity(
                        avatar_image,
                        user_name,
                        if signed_in {
                            copy.home.signed_in_as.to_string()
                        } else {
                            copy.settings.not_signed_in.to_uppercase()
                        },
                    ))
                    .children(signed_in.then(|| {
                        ghost("signout", copy.home.sign_out).on_activate(
                            cx,
                            None,
                            |this, _, _, cx| {
                                this.sign_out(Some(Screen::SignedOut));
                                cx.notify();
                            },
                        )
                    })),
            )
    }
}
