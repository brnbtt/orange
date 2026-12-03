//! The settings screen: grouped rows under section labels, a pinned footer.

use super::ActivateControl;
use crate::{
    i18n,
    sound::UiCue,
    supervisor::{FRAME_RATES, QUALITIES},
    troubleshoot::{CheckStatus, LastConnectionStatus, UploadUiState},
    ui::*,
    update, Orange, Screen,
};

use gpui::{div, prelude::*, px, rgb, Context, FontWeight, SharedString};

/// Choice keys for `Orange::choice_motion`. Quality is shared with the share
/// picker, which edits the same preference.
pub(super) const QUALITY: &str = "quality";
const FRAME_RATE: &str = "frame-rate";
const LANGUAGE: &str = "language";
const SOUNDS: &str = "interface-sounds";

impl Orange {
    pub(super) fn choose_quality(&mut self, index: usize) {
        if self.quality != index {
            self.note_choice(QUALITY, self.quality);
            self.quality = index;
            self.save_preferences();
        }
    }

    fn choose_frame_rate(&mut self, index: usize) {
        let fps = FRAME_RATES[index].fps;
        if self.fps != fps {
            self.note_choice(FRAME_RATE, self.frame_rate_index());
            self.fps = fps;
            self.save_preferences();
        }
    }

    fn frame_rate_index(&self) -> usize {
        FRAME_RATES
            .iter()
            .position(|rate| rate.fps == self.fps)
            .unwrap_or(0)
    }

    fn settings_account(&mut self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let copy = self.copy();
        let Some(name) = self.session.as_ref().map(|s| s.name.clone()) else {
            return settings_item(
                copy.settings.not_signed_in,
                copy.settings.sign_in_to_share,
                Some(
                    ghost("si", copy.settings.sign_in)
                        .on_activate(cx, None, |this, _, _, cx| {
                            this.screen = Screen::SignedOut;
                            cx.notify();
                        })
                        .into_any_element(),
                ),
            )
            .into_any_element();
        };

        // The person is the content and the provider is the qualifier; the
        // other way round read like a list of connected services when there
        // is one.
        div()
            .flex()
            .items_center()
            .justify_between()
            .gap_4()
            .px_4()
            .py_3()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .min_w(px(0.0))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_center()
                            .flex_shrink_0()
                            .size(px(42.0))
                            .rounded_full()
                            .border_1()
                            .border_color(rgb(ORANGE_DIM))
                            .child(avatar(self.avatar.clone(), &name, 34.0)),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_0p5()
                            .min_w(px(0.0))
                            .child(
                                settings_title(name)
                                    .whitespace_nowrap()
                                    .overflow_hidden()
                                    .text_ellipsis(),
                            )
                            .child(micro("DISCORD", FAINT)),
                    ),
            )
            .child(
                ghost("so", copy.settings.sign_out).on_activate(cx, None, |this, _, _, cx| {
                    this.sign_out(None);
                    cx.notify();
                }),
            )
            .into_any_element()
    }

    /// A titled choice: the title with an optional readout, the segmented
    /// control, and a line describing the selected option.
    ///
    /// The line describes the *selected* option rather than the setting as a
    /// whole. One line covering every option has to be written vaguely enough
    /// to fit them all, which is how "Auto follows the refresh rate" ended up
    /// reading as a claim about the whole setting instead of about Auto.
    fn settings_choice(
        &self,
        title: &'static str,
        readout: Option<SharedString>,
        control: gpui::Div,
        detail: &'static str,
    ) -> gpui::AnyElement {
        div()
            .flex()
            .flex_col()
            .gap_2p5()
            .px_4()
            .py_3()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(settings_title(title))
                    .children(readout.map(|readout| {
                        appear(
                            SharedString::from(format!("{title}={readout}")),
                            motion::QUICK,
                            micro(readout, MUTED),
                        )
                    })),
            )
            .child(control)
            .child(
                // Keyed by the text, so a new selection fades its line in
                // rather than swapping it. One line of reserved height, so a
                // longer description cannot reflow the rows below.
                div().h(px(16.0)).child(appear(
                    SharedString::from(format!("{title}/{detail}")),
                    motion::QUICK,
                    label(detail, MUTED)
                        .text_xs()
                        .whitespace_nowrap()
                        .overflow_hidden()
                        .text_ellipsis(),
                )),
            )
            .into_any_element()
    }

    fn settings_resolution(&mut self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let selected = self.quality.min(QUALITIES.len() - 1);
        let chosen = self.quality();
        let segments = QUALITIES
            .iter()
            .enumerate()
            .map(|(index, quality)| {
                segment(
                    SharedString::from(format!("settings-quality-{index}")),
                    quality.label,
                    index == selected,
                )
                .on_activate(
                    cx,
                    (index != selected).then_some(UiCue::Select),
                    move |this, _, _, cx| {
                        this.choose_quality(index);
                        cx.notify();
                    },
                )
                .into_any_element()
            })
            .collect();
        let copy = self.copy();
        self.settings_choice(
            copy.settings.resolution,
            Some(SharedString::from(format!(
                "{} \u{d7} {}",
                chosen.max_width, chosen.max_height
            ))),
            segmented(QUALITY, selected, self.choice_origin(QUALITY), segments),
            copy.quality_detail(selected),
        )
    }

    fn settings_frame_rate(&mut self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let selected = self.frame_rate_index();
        let segments = FRAME_RATES
            .iter()
            .enumerate()
            .map(|(index, rate)| {
                segment(
                    SharedString::from(format!("settings-fps-{}", rate.fps)),
                    format!("{} FPS", rate.label),
                    index == selected,
                )
                .on_activate(
                    cx,
                    (index != selected).then_some(UiCue::Select),
                    move |this, _, _, cx| {
                        this.choose_frame_rate(index);
                        cx.notify();
                    },
                )
                .into_any_element()
            })
            .collect();
        let copy = self.copy();
        // No readout: a readout shows what an abstract label resolves to, and
        // "60 FPS" is not abstract.
        self.settings_choice(
            copy.settings.frame_rate,
            None,
            segmented(
                FRAME_RATE,
                selected,
                self.choice_origin(FRAME_RATE),
                segments,
            ),
            copy.fps_detail(selected),
        )
    }

    fn settings_language(&mut self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let copy = self.copy();
        let selected = i18n::Locale::ALL
            .iter()
            .position(|&locale| locale == self.locale)
            .unwrap_or(0);
        let segments = i18n::Locale::ALL
            .iter()
            .enumerate()
            .map(|(index, &locale)| {
                segment(
                    SharedString::from(format!("settings-lang-{}", locale.as_str())),
                    locale.label(),
                    index == selected,
                )
                .on_activate(
                    cx,
                    (index != selected).then_some(UiCue::Select),
                    move |this, _, _, cx| {
                        if this.locale != locale {
                            this.note_choice(LANGUAGE, selected);
                            this.locale = locale;
                            this.save_preferences();
                        }
                        cx.notify();
                    },
                )
                .into_any_element()
            })
            .collect();
        settings_item(
            copy.settings.language,
            copy.settings.language_detail,
            Some(
                div()
                    .w(px(176.0))
                    .flex_shrink_0()
                    .child(segmented(
                        LANGUAGE,
                        selected,
                        self.choice_origin(LANGUAGE),
                        segments,
                    ))
                    .into_any_element(),
            ),
        )
        .into_any_element()
    }

    fn settings_sounds(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let copy = self.copy();
        let on = self.audio_haptics;
        let toggle = switch("interface-sounds", on, self.choice_origin(SOUNDS).is_some())
            // Turning sounds on answers with one, so you hear what you chose.
            .on_activate(cx, UiCue::Select, move |this, _, _, cx| {
                this.note_choice(SOUNDS, usize::from(on));
                this.set_audio_haptics(!on);
                cx.notify();
            });
        settings_item(
            copy.settings.audio_haptics,
            copy.settings.audio_haptics_detail,
            Some(toggle.into_any_element()),
        )
        .into_any_element()
    }

    fn settings_updates(&mut self, cx: &mut Context<Self>) -> gpui::AnyElement {
        // Always rendered, at a width that fits every label it can show, so
        // the row never reflows while a check runs; dimmed and inert when
        // there is nothing to do.
        let copy = self.copy();
        let action = self.updates.settings_action(copy);
        let text = action
            .or_else(|| self.updates.settings_busy_label(copy))
            .unwrap_or(copy.update.check_now);
        let button = row_action(
            "check-updates",
            stable_label(
                text,
                &[
                    copy.update.check_now,
                    copy.update.update_now,
                    copy.update.checking_short,
                    copy.update.downloading_short,
                ],
            ),
        );
        let button = if action.is_some() {
            button
                .on_activate(cx, UiCue::Confirm, |this, _, _, cx| {
                    this.updates.activate_settings_action();
                    cx.notify();
                })
                .into_any_element()
        } else {
            // Dimmed by colour, not opacity. Opacity 0.35 over already-dim
            // text landed near 1.6:1, so the row read as having no action at
            // all - the opposite of reserving its space.
            inert(button).into_any_element()
        };
        settings_item(
            copy.settings.updates,
            self.updates.settings_detail(copy),
            Some(button),
        )
        .into_any_element()
    }

    fn settings_diagnostics(&mut self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let copy = self.copy();
        settings_item(
            copy.settings.diagnostics,
            copy.settings.logs_recent,
            Some(
                row_action("open-diagnostics", copy.settings.open_folder)
                    .on_activate(cx, None, |this, _, _, cx| {
                        this.open_diagnostics();
                        cx.notify();
                    })
                    .into_any_element(),
            ),
        )
        .into_any_element()
    }

    fn settings_troubleshoot(&mut self, cx: &mut Context<Self>) -> Vec<gpui::AnyElement> {
        let copy = self.copy();
        let running = self.troubleshoot.is_running();
        let sending = self.troubleshoot.is_uploading();
        let cancelling = self.troubleshoot.is_cancelling();
        let busy = running || sending;
        let action_label = if cancelling {
            copy.settings.stopping
        } else if busy {
            copy.settings.cancel
        } else if self.troubleshoot.has_result() {
            copy.settings.run_again
        } else {
            copy.settings.troubleshoot
        };
        let button = row_action(
            "run-troubleshoot",
            stable_label(
                action_label,
                &[
                    copy.settings.troubleshoot,
                    copy.settings.cancel,
                    copy.settings.stopping,
                    copy.settings.run_again,
                ],
            ),
        );
        let button = if cancelling {
            inert(button).into_any_element()
        } else {
            button
                .on_activate(cx, None, |this, _, _, cx| {
                    if this.troubleshoot.is_running() || this.troubleshoot.is_uploading() {
                        this.cancel_troubleshoot();
                    } else {
                        this.start_troubleshoot();
                    }
                    cx.notify();
                })
                .into_any_element()
        };

        // The headline is the only line here allowed two rows, because it is
        // the only one that explains rather than labels. Both rows are
        // reserved, so a short state and a long one occupy the same height.
        let headline = div()
            .flex()
            .items_center()
            .justify_between()
            .gap_4()
            .px_4()
            .py_3()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_0p5()
                    .min_w(px(0.0))
                    .child(settings_title(copy.settings.troubleshooting))
                    .child(
                        div()
                            .h(px(32.0))
                            .text_xs()
                            .text_color(rgb(MUTED))
                            .child(self.troubleshoot.headline_for(copy)),
                    ),
            )
            .child(button)
            .into_any_element();

        let mut rows = vec![headline];
        if let Some(results) = self.troubleshoot_results(cx) {
            rows.push(results);
        }
        rows.push(
            div()
                .px_4()
                .py_3()
                .child(label(copy.settings.try_stream_friend, FAINT).text_xs())
                .into_any_element(),
        );
        rows
    }

    /// The last run's findings, with the report actions beneath them.
    fn troubleshoot_results(&mut self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let copy = self.copy();
        let summary = self.troubleshoot.summary_for(copy)?;
        let running = self.troubleshoot.is_running();
        let repair_running = self.troubleshoot.is_repair_running();
        let sending = self.troubleshoot.is_uploading();
        let cancelling = self.troubleshoot.is_cancelling();
        let upload_state = self.troubleshoot.upload_state();
        let sent = upload_state == UploadUiState::Sent;

        let section = |title: &'static str| micro(title, FAINT).pt_1();
        let mut content = div()
            .flex()
            .flex_col()
            .gap_1p5()
            .px_4()
            .py_3()
            // Findings being replaced by a run in progress stay in place,
            // dimmed, rather than vanishing and collapsing the list.
            .when(self.troubleshoot.showing_previous_run(), |content| {
                content.opacity(0.45)
            })
            .child(section(copy.settings.last_run))
            .child(
                label(
                    summary,
                    if summary == copy.troubleshoot.summary_ok {
                        SUCCESS
                    } else {
                        DANGER
                    },
                )
                .text_xs()
                .font_weight(FontWeight::MEDIUM),
            );

        let (last_connection, last_connection_detail, color) =
            match self.troubleshoot.latest_connection() {
                Some((LastConnectionStatus::Failed, age)) => (
                    copy.settings.last_stream_problem,
                    i18n::fill(copy.settings.last_stream_problem_detail, age),
                    DANGER,
                ),
                Some((LastConnectionStatus::Connected, age)) => (
                    copy.settings.connection_established,
                    format!("{age}."),
                    SUCCESS,
                ),
                Some((LastConnectionStatus::Unknown, age)) => {
                    (copy.settings.no_completed_check, format!("{age}."), MUTED)
                }
                None => (
                    copy.settings.no_completed_check,
                    copy.settings.try_stream_then.to_string(),
                    MUTED,
                ),
            };
        content = content
            .child(section(copy.settings.last_connection))
            .child(label(last_connection, color).text_xs())
            .child(label(last_connection_detail, MUTED).text_xs())
            .child(section(copy.settings.current_checks));

        for check in self.troubleshoot.friendly_checks_for(copy) {
            let color = match check.status {
                CheckStatus::Pass => SUCCESS,
                CheckStatus::Fail | CheckStatus::Inconclusive => DANGER,
            };
            let repair = check.repairable.then(|| {
                let button = quiet(
                    "repair-network",
                    stable_label(
                        if cancelling {
                            copy.settings.stopping
                        } else if repair_running {
                            copy.settings.fixing
                        } else {
                            copy.settings.fix_connection
                        },
                        &[
                            copy.settings.fix_connection,
                            copy.settings.fixing,
                            copy.settings.stopping,
                        ],
                    ),
                );
                let button = if running || sending || cancelling {
                    inert(button).into_any_element()
                } else {
                    button
                        .on_activate(cx, UiCue::Confirm, |this, _, _, cx| {
                            this.troubleshoot.start_repair(
                                &this.server,
                                crate::supervisor::diagnostics_directory(),
                            );
                            cx.notify();
                        })
                        .into_any_element()
                };
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_3()
                    .pl_3p5()
                    .child(label(copy.settings.windows_may_ask, MUTED).text_xs())
                    .child(button)
            });
            content = content.child(
                div()
                    .flex()
                    .flex_col()
                    .min_w(px(0.0))
                    .gap_0p5()
                    .child(div().flex().items_center().gap_2().child(dot(color)).child(
                        label(format!("{} · {}", check.label, check.state_text), color).text_xs(),
                    ))
                    .children(
                        (!check.action_text.is_empty())
                            .then(|| label(check.action_text, MUTED).text_xs().pl_3p5()),
                    )
                    .children(repair),
            );
        }

        if let Some((message, success)) = self.troubleshoot.repair_message() {
            content =
                content.child(label(message, if success { SUCCESS } else { DANGER }).text_xs());
        }

        let send = row_action(
            "send-troubleshoot-report",
            stable_label(
                if cancelling {
                    copy.settings.stopping
                } else if sending {
                    copy.settings.sending
                } else if sent {
                    copy.settings.sent
                } else {
                    copy.settings.send_report
                },
                &[
                    copy.settings.send_report,
                    copy.settings.sending,
                    copy.settings.sent,
                    copy.settings.stopping,
                ],
            ),
        );
        let send = if running || sending || sent || cancelling {
            inert(send).into_any_element()
        } else {
            send.on_activate(cx, UiCue::Confirm, |this, _, _, cx| {
                this.send_troubleshoot_report();
                cx.notify();
            })
            .into_any_element()
        };
        let copy_report = row_action("copy-troubleshoot", copy.settings.copy_report).on_activate(
            cx,
            UiCue::Copied,
            |this, _, _, cx| {
                this.copy_troubleshoot_report(cx);
                cx.notify();
            },
        );

        let upload_message = upload_state.message_for(copy).map(|message| {
            let color = match upload_state {
                UploadUiState::Sent => SUCCESS,
                UploadUiState::Retry | UploadUiState::SignInRequired => DANGER,
                _ => MUTED,
            };
            label(message, color).text_xs()
        });

        content = content
            .child(div().h(px(1.0)).my_1p5().bg(rgb(DIVIDER)))
            .child(label(copy.settings.send_results, MUTED).text_xs())
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .pt_1()
                    .child(send)
                    .child(copy_report),
            )
            // Reserved whether or not there is anything to say, so a send
            // starting or finishing does not move the footer.
            .child(div().min_h(px(16.0)).children(upload_message));

        Some(content.into_any_element())
    }

    pub(super) fn render_settings(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let copy = self.copy();
        let groups = [
            (
                SettingsSectionIcon::Account,
                copy.settings.account,
                None,
                vec![self.settings_account(cx)],
            ),
            // VIDEO, not STREAMING: the titlebar already uses "/ STREAMING" to
            // mean a stream is live right now, and this section configures
            // none of that. DEFAULTS, because resolution can still be changed
            // in the picker at share time - without saying so, someone who
            // sets 1080p here and sees something else there concludes the
            // setting is broken.
            (
                SettingsSectionIcon::Video,
                copy.settings.video,
                Some(copy.settings.defaults),
                vec![self.settings_resolution(cx), self.settings_frame_rate(cx)],
            ),
            (
                SettingsSectionIcon::System,
                copy.settings.system,
                None,
                vec![
                    self.settings_language(cx),
                    self.settings_sounds(cx),
                    self.settings_updates(cx),
                    self.settings_diagnostics(cx),
                ],
            ),
            (
                SettingsSectionIcon::Help,
                copy.settings.help,
                None,
                self.settings_troubleshoot(cx),
            ),
        ];
        let sections: Vec<_> = groups
            .into_iter()
            .enumerate()
            .map(|(index, (icon, title, readout, rows))| {
                // Same start, staggered finish: the groups settle in order
                // without a delay primitive, which GPUI does not have.
                rise(
                    SharedString::from(format!("settings-group-{index}")),
                    motion::ENTER + motion::STAGGER * index as u32,
                    div()
                        .flex()
                        .flex_col()
                        .flex_shrink_0()
                        .gap_2()
                        .child(settings_label(icon, title, readout))
                        .child(settings_group(rows)),
                )
            })
            .collect();

        div()
            .flex()
            .flex_col()
            .gap_3()
            .flex_1()
            .min_h(px(0.0))
            .child(
                // Scroll the list and pin the footer, so Done is always
                // reachable. The fades share the list's box so they land on
                // its edges, not on the footer.
                div()
                    .relative()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h(px(0.0))
                    .child(
                        div()
                            .id("settings-scroll")
                            .flex()
                            .flex_col()
                            .gap_5()
                            .flex_1()
                            .min_h(px(0.0))
                            .pb_2()
                            .overflow_y_scroll()
                            .track_scroll(&self.settings_scroll)
                            .children(sections),
                    )
                    .child(scroll_edge_fades(&self.settings_scroll)),
            )
            .child(
                div()
                    .flex()
                    .flex_shrink_0()
                    .items_center()
                    .justify_between()
                    .gap_3()
                    .pt_3()
                    .border_t_1()
                    .border_color(rgb(BORDER))
                    .child(micro(
                        i18n::fill2(
                            copy.settings.version,
                            update::current_version(),
                            update::build_label(),
                        ),
                        FAINT,
                    ))
                    .child(
                        ghost("back-settings", copy.settings.done)
                            .h(px(32.0))
                            .px_5()
                            .on_activate(cx, None, |this, _, _, cx| {
                                this.screen = Screen::Home;
                                cx.notify();
                            }),
                    ),
            )
    }
}

/// A control that keeps its place but has nothing to do right now.
fn inert(button: gpui::Stateful<gpui::Div>) -> gpui::Stateful<gpui::Div> {
    button
        .text_color(rgb(FAINT))
        .border_color(rgb(BORDER_DIM))
        .cursor_default()
}
