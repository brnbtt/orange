//! Incoming and outgoing friend requests share the Home list's scroll area.

use super::ActivateControl;
use crate::{
    friends::{Action, Contact},
    sound::UiCue,
    ui::*,
    Orange,
};
use gpui::{div, prelude::*, px, rgb, Context, FontWeight, SharedString};

impl Orange {
    /// One request: who, what it is, and the actions on the right. Accept is
    /// the one orange button, because it is the outcome the screen exists for.
    fn request_row(
        &self,
        contact: &Contact,
        incoming: bool,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let id = contact.profile.id.clone();
        let revision = contact.revision.clone();
        let copy = self.copy();
        let busy = self.friend_sync.busy();
        let action = |action: Action, button: gpui::Stateful<gpui::Div>| {
            let id = id.clone();
            let revision = revision.clone();
            button
                .when(busy, |element| element.opacity(0.5).cursor_default())
                .when(!busy, |button| {
                    // Only accepting earns a sound: it is the one outcome
                    // worth celebrating.
                    button.on_activate(
                        cx,
                        (action == Action::Accept).then_some(UiCue::Confirm),
                        move |this, _, _, cx| {
                            if !this.friend_sync.busy() {
                                this.change_friend(action, &id, Some(revision.clone()));
                            }
                            cx.notify();
                        },
                    )
                })
                .into_any_element()
        };
        let key = |action: Action| SharedString::from(format!("request-{id}-{action:?}"));
        let actions: Vec<gpui::AnyElement> = if incoming {
            vec![
                action(
                    Action::Decline,
                    row_action(key(Action::Decline), copy.requests.decline),
                ),
                action(
                    Action::Accept,
                    compact_primary(key(Action::Accept), copy.requests.accept),
                ),
            ]
        } else {
            vec![action(
                Action::Cancel,
                row_action(key(Action::Cancel), copy.requests.cancel),
            )]
        };

        div()
            .flex()
            .items_center()
            .justify_between()
            .gap_3()
            .px_4()
            .py_3()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .min_w(px(0.0))
                    .child(avatar(None, &contact.profile.name, 34.0))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_0p5()
                            .min_w(px(0.0))
                            .child(
                                label(contact.profile.name.clone(), TEXT)
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .whitespace_nowrap()
                                    .overflow_hidden()
                                    .text_ellipsis(),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_1p5()
                                    .child(dot(if incoming { ORANGE } else { MUTED }))
                                    .child(
                                        label(
                                            if incoming {
                                                copy.requests.wants_friends
                                            } else {
                                                copy.requests.request_pending
                                            },
                                            MUTED,
                                        )
                                        .text_xs(),
                                    ),
                            ),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .flex_shrink_0()
                    .children(actions),
            )
            .into_any_element()
    }

    /// A labelled group of requests, or a quiet line saying there are none.
    fn request_section(
        &self,
        title: &'static str,
        contacts: &[Contact],
        incoming: bool,
        empty: &'static str,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let rows: Vec<gpui::AnyElement> = if contacts.is_empty() {
            vec![div()
                .px_4()
                .py_3()
                .child(label(empty, FAINT).text_xs())
                .into_any_element()]
        } else {
            contacts
                .iter()
                .enumerate()
                .map(|(index, contact)| {
                    rise(
                        SharedString::from(format!("request-in-{}", contact.profile.id)),
                        stagger(index),
                        div().child(self.request_row(contact, incoming, cx)),
                    )
                    .into_any_element()
                })
                .collect()
        };
        let count = (!contacts.is_empty()).then(|| contacts.len().to_string());
        div()
            .flex()
            .flex_col()
            .flex_shrink_0()
            .gap_2()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_1()
                    .child(ring_mark(8.0))
                    .child(micro(title, MUTED))
                    .child(div().flex_1())
                    .children(
                        count.map(|count| micro(count, if incoming { ORANGE } else { FAINT })),
                    ),
            )
            .child(settings_group(rows))
    }

    pub(super) fn render_requests(&self, cx: &mut Context<Self>) -> gpui::Stateful<gpui::Div> {
        let copy = self.copy();
        let snapshot = &self.friend_sync.snapshot;
        let list = div()
            .id("request-list")
            .flex()
            .flex_col()
            .gap_4()
            .flex_1()
            .min_h(px(0.0))
            .overflow_y_scroll();

        if snapshot.incoming.is_empty() && snapshot.outgoing.is_empty() {
            // Nothing in either direction: say what the screen is for and how
            // to put something on it, rather than two grey "none" lines.
            return list.items_center().justify_center().child(rise(
                "requests-empty",
                motion::ENTER,
                div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap_3()
                    .max_w(px(320.0))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_center()
                            .size(px(56.0))
                            .rounded_full()
                            .bg(rgb(SURFACE))
                            .border_1()
                            .border_color(rgb(BORDER))
                            .child(people_mark(22.0, ORANGE)),
                    )
                    .child(heading(copy.requests.empty_title, 15.0))
                    .child(
                        label(copy.requests.empty_body, MUTED)
                            .text_xs()
                            .text_center(),
                    ),
            ));
        }

        list.child(self.request_section(
            copy.requests.incoming,
            &snapshot.incoming,
            true,
            copy.requests.waiting_on_you,
            cx,
        ))
        .child(self.request_section(
            copy.requests.sent,
            &snapshot.outgoing,
            false,
            copy.requests.nothing_sent,
            cx,
        ))
    }
}
