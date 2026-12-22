//! The two live-session screens: hosting a stream and watching one.

use super::{list_scroll, ActivateControl};
use crate::{
    sound::{self, UiCue},
    ui::*,
    Orange, Screen,
};

use gpui::{div, prelude::*, px, rgb, Context, FontWeight, SharedString, Window};
use std::time::Instant;

impl Orange {
    pub(super) fn render_streaming(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let scroll = list_scroll("streaming-scroll", window, cx);
        let copy = self.copy();
        let code = self.code();
        let viewers = self.viewers();
        let quality = self.quality();
        let source_name = self
            .active_target
            .as_ref()
            .map(|target| {
                if target.hwnd == 0 {
                    copy.pick.entire_screen.to_string()
                } else if target.title.is_empty() {
                    target.app_name()
                } else {
                    target.title.clone()
                }
            })
            .unwrap_or_else(|| copy.stream.selected_source.into());
        let stream_details = format!("{} · {} fps", quality.label, self.fps);
        let preview = self.active_preview.clone();
        let just_copied = self
            .copied_at
            .map(|t| t.elapsed() < crate::COPIED_FOR)
            .unwrap_or(false);

        let content = div()
            .id("streaming-content")
            .flex()
            .flex_col()
            .gap_3()
            .flex_1()
            .min_h(px(0.0))
            .overflow_y_scroll()
            .track_scroll(&scroll)
            .children(self.render_friend_offer(cx))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_1p5()
                            .child(if code.is_some() {
                                live_dot(self.animate).into_any_element()
                            } else {
                                dot(MUTED).into_any_element()
                            })
                            .child(appear(
                                SharedString::from(format!("stream-state-{}", code.is_some())),
                                motion::QUICK,
                                label(
                                    if code.is_some() {
                                        copy.stream.streaming
                                    } else {
                                        copy.stream.starting
                                    },
                                    TEXT,
                                )
                                .font_weight(FontWeight::SEMIBOLD),
                            )),
                    )
                    .child(micro(&stream_details, MUTED)),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_shrink_0()
                    .rounded_md()
                    .overflow_hidden()
                    .bg(rgb(SURFACE))
                    .border_1()
                    .border_color(rgb(BORDER))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_center()
                            .w_full()
                            .h(px(STREAM_PREVIEW_HEIGHT))
                            .flex_shrink_0()
                            .overflow_hidden()
                            .bg(rgb(BG))
                            .child(match preview {
                                // Height only, with the width left to follow.
                                // This was `w_full` with a fixed height, which
                                // stretched a 16:9 capture to the shape of the
                                // well and squashed the picture by a ninth.
                                Some(image) => gpui::img(image)
                                    .h(px(STREAM_PREVIEW_HEIGHT))
                                    .into_any_element(),
                                None => label(copy.stream.source_preview_unavailable, FAINT)
                                    .text_xs()
                                    .into_any_element(),
                            }),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap_3()
                            .px_3()
                            .py_2()
                            .child(
                                label(source_name, TEXT)
                                    .text_xs()
                                    .flex_1()
                                    .min_w(px(0.0))
                                    .one_line(),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .child(micro(copy.stream.source_preview, ORANGE)),
                            ),
                    ),
            )
            // One layout before and after the relay hands out a code, so the
            // card does not grow under the viewers list when it arrives.
            .child({
                let (caption, caption_color) = match (&code, just_copied) {
                    (None, _) => (copy.stream.connecting, MUTED),
                    (Some(_), true) => (copy.stream.copied, SUCCESS),
                    (Some(_), false) => (copy.stream.click_to_copy, FAINT),
                };
                let card = card()
                    .id("code")
                    .flex_row()
                    .flex_shrink_0()
                    .items_center()
                    .justify_between()
                    .py_3()
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_0p5()
                            .child(label(copy.stream.share_code, TEXT).text_xs())
                            .child(label(caption, caption_color).text_xs()),
                    )
                    .child(
                        div()
                            .text_size(px(24.0))
                            .font_weight(FontWeight::BOLD)
                            .map(|value| match &code {
                                Some(code) => value.text_color(rgb(ORANGE)).child(appear(
                                    code.clone(),
                                    motion::ENTER,
                                    div().child(code.clone()),
                                )),
                                None => value
                                    .text_color(rgb(BORDER_HOVER))
                                    .child("\u{b7}\u{b7}\u{b7}-\u{b7}\u{b7}\u{b7}"),
                            }),
                    );
                match code.clone() {
                    Some(code) => card
                        .cursor_pointer()
                        .hover(|s| s.bg(rgb(SURFACE_HOVER)).border_color(rgb(ORANGE_DIM)))
                        .focus_ring(|s| s.border_color(rgb(ORANGE)))
                        .on_activate(cx, UiCue::Copied, move |this, _, _, cx| {
                            cx.write_to_clipboard(gpui::ClipboardItem::new_string(code.clone()));
                            this.copied_at = Some(Instant::now());
                            cx.notify();
                        })
                        .into_any_element(),
                    None => card.into_any_element(),
                }
            })
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1p5()
                    // This section lives in the scrolling content. Shrinking
                    // it to zero lets names overlap Back when an offer arrives.
                    .flex_shrink_0()
                    .child(
                        label(
                            if viewers.is_empty() {
                                copy.stream.nobody_watching.to_string()
                            } else {
                                crate::i18n::fill(copy.stream.n_watching, viewers.len())
                            },
                            MUTED,
                        )
                        .text_xs(),
                    )
                    .children(
                        viewers
                            .into_iter()
                            .map(|name| {
                                // Each arrival slides in beside the list rather than popping.
                                slide_in(
                                    SharedString::from(format!("viewer-in-{name}")),
                                    motion::ENTER,
                                    -10.0,
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap_2()
                                        .child(dot(ORANGE))
                                        .child(label(name, TEXT).text_xs()),
                                )
                            })
                            .collect::<Vec<_>>(),
                    ),
            );

        // Friend offers and long viewer lists may scroll, but stopping a live
        // stream must remain visible at the fixed window size.
        div()
            .flex()
            .flex_col()
            .gap_3()
            .flex_1()
            .min_h(px(0.0))
            .child(
                div()
                    .relative()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h(px(0.0))
                    .child(content)
                    .child(scroll_edge_fades(&scroll)),
            )
            .child(
                secondary("back-streaming", copy.stream.back)
                    .flex_shrink_0()
                    .on_activate(cx, None, |this, _, _, cx| {
                        this.screen = Screen::Home;
                        cx.notify();
                    }),
            )
            .child(
                secondary("stop", copy.stream.stop_streaming)
                    .flex_shrink_0()
                    .text_color(rgb(DANGER))
                    .on_activate(cx, None, |this, _, _, cx| {
                        // Ending your own stream is a moment, not a menu
                        // move: it plays the stream cue, which also holds off
                        // the screen's Back knock that would otherwise follow.
                        this.stop_host();
                        sound::play(sound::Cue::Ended);
                        cx.notify();
                    }),
            )
    }

    pub(super) fn render_watching(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let scroll = list_scroll("watching-scroll", window, cx);
        let copy = self.copy();
        let count = self.watches.len();
        let sessions = self
            .watches
            .iter()
            .enumerate()
            .map(|(index, watch)| {
                let code = watch.code.clone();
                card()
                    .flex_row()
                    .flex_shrink_0()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_0p5()
                            .child(label(code, TEXT).font_weight(FontWeight::SEMIBOLD))
                            .child(label(copy.stream.open_own_viewer, FAINT).text_xs()),
                    )
                    .child(
                        div()
                            .id(SharedString::from(format!("leave-watch-{index}")))
                            .text_xs()
                            .text_color(rgb(FAINT))
                            .cursor_pointer()
                            .hover(|style| style.text_color(rgb(DANGER)))
                            .focus_ring(|style| {
                                style.bg(rgb(SURFACE_HOVER)).text_color(rgb(DANGER))
                            })
                            .child(copy.stream.close)
                            .on_activate(cx, None, move |this, _, _, cx| {
                                this.stop_watch(index);
                                cx.notify();
                            }),
                    )
            })
            .collect::<Vec<_>>();

        div()
            .flex()
            .flex_col()
            .gap_3()
            .flex_1()
            // Without this the column grows to fit every session, and with
            // more than a few open all three buttons below left the window.
            .min_h(px(0.0))
            .child(micro(
                crate::i18n::fill(
                    if count == 1 {
                        copy.stream.viewer_window_open
                    } else {
                        copy.stream.viewer_windows_open
                    },
                    count,
                ),
                SUCCESS,
            ))
            .children(self.render_friend_offer(cx))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1p5()
                    .child(live_dot(self.animate))
                    .child(
                        label(copy.stream.watching_friends, TEXT).font_weight(FontWeight::SEMIBOLD),
                    ),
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
                            .id("watch-list")
                            .flex()
                            .flex_col()
                            .gap_2()
                            .flex_1()
                            .min_h(px(0.0))
                            .overflow_y_scroll()
                            .track_scroll(&scroll)
                            .children(sessions),
                    )
                    .child(list_scroll_edge_affordances(&scroll)),
            )
            .child(
                secondary("join-another", copy.stream.watch_another)
                    .flex_shrink_0()
                    .on_activate(cx, None, |this, _, _, cx| {
                        let code = cx
                            .read_from_clipboard()
                            .and_then(|item| item.text())
                            .unwrap_or_default();
                        this.join(code);
                        cx.notify();
                    }),
            )
            .child(
                secondary("back-watching", copy.stream.back)
                    .flex_shrink_0()
                    .on_activate(cx, None, |this, _, _, cx| {
                        this.screen = Screen::Home;
                        cx.notify();
                    }),
            )
            .child(
                secondary("leave-all", copy.stream.close_all)
                    .flex_shrink_0()
                    .text_color(rgb(DANGER))
                    .on_activate(cx, None, |this, _, _, cx| {
                        this.stop_all_watches();
                        cx.notify();
                    }),
            )
    }
}
