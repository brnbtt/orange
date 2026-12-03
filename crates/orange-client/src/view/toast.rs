//! The floating toast layer.
//!
//! Absolutely positioned below the titlebar so a toast never reflows the
//! screen underneath it.

mod dither;

use super::ActivateControl;
use crate::{sound::UiCue, ui::*, update, NoticeKind, Orange};

use gpui::{div, point, prelude::*, px, rgb, BoxShadow, Context, FontWeight, Hsla, Window};

const TOAST_RADIUS: f32 = 6.0;
/// How long a notice takes to leave before its expiry.
const NOTICE_EXIT: std::time::Duration = std::time::Duration::from_millis(420);

fn toast_shadow(tint: u32) -> Vec<BoxShadow> {
    let color: Hsla = rgb(tint).into();
    vec![BoxShadow {
        color: color.opacity(0.38),
        offset: point(px(0.0), px(4.0)),
        blur_radius: px(14.0),
        spread_radius: px(1.0),
    }]
}

impl Orange {
    /// The floating toast layer.
    ///
    /// Absolutely positioned below the titlebar so a toast never reflows the
    /// screen underneath it. The update toast collapses but cannot be
    /// dismissed, because an available update stays actionable; the error toast
    /// closes, because a read error has no follow-up.
    pub(super) fn render_toasts(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement> {
        if !self.updates.status().is_visible() && self.notice.is_none() {
            // Nothing to show: render no layer at all, rather than an empty one
            // whose padding would sit over the top of the body.
            return None;
        }
        let animate = window.is_window_active() && motion::animations_enabled();
        let update = self.render_update_toast(animate, window, cx);
        let notice = self.render_notice_toast(animate, window, cx);
        Some(
            div()
                .absolute()
                .top(px(TITLEBAR_HEIGHT))
                .left_0()
                .w_full()
                .px_5()
                .pt_3()
                .flex()
                .flex_col()
                .gap_2()
                .children(update)
                .children(notice),
        )
    }

    fn render_notice_toast(
        &self,
        animate: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement> {
        let notice = self.notice.as_ref()?;
        let (background, border, text, shadow, tint) = match notice.kind {
            NoticeKind::Ordinary => (SURFACE, BORDER_HOVER, TEXT, INK, ORANGE_DIM),
            NoticeKind::Success => (SUCCESS_WASH, SUCCESS_EDGE, TEXT, SUCCESS_EDGE, SUCCESS),
            NoticeKind::Failure => (DANGER_WASH, DANGER_EDGE, DANGER, INK, DANGER),
        };
        let elapsed =
            dither::entry_elapsed("notice-entry", Some(notice.expires_at), animate, window, cx);
        let entering =
            gpui::ease_out_quint()((elapsed.as_secs_f32() / motion::ENTER.as_secs_f32()).min(1.0));
        // The last moments fade and lift the toast away instead of it
        // vanishing on the tick that expires it.
        let remaining = notice
            .expires_at
            .saturating_duration_since(std::time::Instant::now());
        let leaving = (remaining.as_secs_f32() / NOTICE_EXIT.as_secs_f32()).min(1.0);
        if animate && leaving < 1.0 {
            window.request_animation_frame();
        }
        let leaving = if animate { leaving } else { 1.0 };
        let opacity = entering * leaving;
        Some(
            div()
                .relative()
                .top(px(-6.0 * (1.0 - leaving)))
                .flex()
                .items_start()
                .justify_between()
                .gap_3()
                .p_3()
                .rounded(px(TOAST_RADIUS))
                .bg(rgb(background))
                .border_1()
                .border_color(rgb(border))
                .shadow(toast_shadow(shadow))
                .opacity(opacity)
                .child(dither::perimeter(tint, elapsed))
                .children((notice.kind == NoticeKind::Success).then(|| {
                    label("\u{2713}", SUCCESS)
                        .text_xs()
                        .font_weight(FontWeight::SEMIBOLD)
                }))
                // Guidance, not a fault: the brand ring rather than a warning
                // colour, because most of these tell someone what to do next.
                .children(
                    (notice.kind == NoticeKind::Ordinary)
                        .then(|| div().pt(px(3.0)).child(ring_mark(7.0))),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.0))
                        .text_xs()
                        .text_color(rgb(text))
                        .child(notice.text.clone()),
                )
                .child(toast_toggle("dismiss-error", "\u{2715}").on_activate(
                    cx,
                    None,
                    |this, _, _, cx| {
                        this.clear_error();
                        cx.notify();
                    },
                )),
        )
    }

    fn render_update_toast(
        &self,
        animate: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement> {
        let copy = self.copy();
        let action = self.updates.status().action_label(copy);
        let (heading, detail, action) = match self.updates.status() {
            update::UpdateStatus::Available(info) => (
                crate::i18n::fill(copy.update.available_heading, &info.version),
                if info.notes.is_empty() {
                    copy.update.beta_ready.to_string()
                } else {
                    info.notes.clone()
                },
                action,
            ),
            update::UpdateStatus::Downloading(info) => (
                crate::i18n::fill(copy.update.downloading_heading, &info.version),
                copy.update.will_restart.to_string(),
                // Kept in place, dimmed: the button vanishing from under the
                // cursor the moment it was clicked read as the click failing.
                Some(copy.update.downloading_short),
            ),
            update::UpdateStatus::Failed { message, .. } => (
                copy.update.paused_heading.to_string(),
                copy.update_failure(message),
                self.updates.status().action_label(copy),
            ),
            _ => return None,
        };
        let collapsed = self.update_collapsed;
        let downloading = matches!(self.updates.status(), update::UpdateStatus::Downloading(_));
        let elapsed = dither::entry_elapsed("update-entry", None, animate, window, cx);
        Some(
            div()
                .relative()
                .flex()
                .items_center()
                .justify_between()
                .gap_3()
                .p_3()
                .rounded(px(TOAST_RADIUS))
                .bg(rgb(ORANGE_WASH))
                .border_1()
                .border_color(rgb(ORANGE_DIM))
                .shadow(toast_shadow(INK))
                .child(dither::perimeter(UPDATE_AMBER, elapsed))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_0p5()
                        .flex_1()
                        .min_w(px(0.0))
                        .child(micro(heading, ORANGE))
                        .when(!collapsed, |element| {
                            element.child(label(detail, MUTED).text_xs())
                        }),
                )
                .children(action.filter(|_| !collapsed).map(|text| {
                    let button = update_action("apply-update", text);
                    if downloading {
                        button
                            .bg(rgb(ORANGE_DIM))
                            .text_color(rgb(ORANGE_WASH))
                            .cursor_default()
                    } else {
                        button.on_activate(cx, UiCue::Confirm, |this, _, _, cx| {
                            this.updates.request_update();
                            cx.notify();
                        })
                    }
                }))
                .child(
                    toast_toggle(
                        "toggle-update",
                        if collapsed { "\u{25be}" } else { "\u{25b4}" },
                    )
                    .on_activate(cx, None, |this, _, _, cx| {
                        this.update_collapsed = !this.update_collapsed;
                        cx.notify();
                    }),
                ),
        )
    }
}
