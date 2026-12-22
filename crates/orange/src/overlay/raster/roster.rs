use super::*;

const CHIP_HEIGHT: f32 = 34.0;
const AVATAR: f32 = 22.0;
const OVERLAP: f32 = 6.0;
const CHIP_PAD: f32 = 8.0;
const BADGE: f32 = 27.0;
const MAX_ICONS: usize = 3;
const LIST_WIDTH: f32 = 224.0;
const LIST_HEADER: f32 = 30.0;
const LIST_ROW: f32 = 25.0;
const NAME_ACTION: f32 = 52.0;
/// The left edge everything in the list shares: title, avatars and action.
const LIST_INSET: f32 = 16.0;
const LIST_AVATAR: f32 = 16.0;
const LIST_NAME: f32 = LIST_INSET + LIST_AVATAR + 7.0;
const GAP: f32 = 8.0;
const CHIP_TOP: f32 = MARGIN + BUTTON + GAP;
pub(super) const LIST_TOP: f32 = CHIP_TOP + CHIP_HEIGHT + GAP;

fn profile_action(sharing_profile: bool) -> (&'static str, &'static str) {
    if sharing_profile {
        ("Hide from co-viewers", "Host still sees your profile")
    } else {
        ("Show to co-viewers", "Host still sees your profile")
    }
}

/// The room between the margins, and between the chip's top and the bottom
/// controls.
fn space(layout: Layout) -> Option<(f32, f32)> {
    let width = layout.logical_width() - MARGIN * 2.0;
    let height = layout.frame.1 / layout.render_scale - CHIP_TOP - (MARGIN + BUTTON + GAP);
    (width >= CHIP_HEIGHT && height >= CHIP_HEIGHT).then_some((width, height))
}

/// How many avatars the chip for `n` co-viewers has room for, whether it
/// counts the rest, and how wide that makes it.
fn chip(n: usize, width: f32) -> (usize, bool, f32) {
    let has_text = text::available();
    let icon_space = |icons: usize| AVATAR + icons.saturating_sub(1) as f32 * (AVATAR - OVERLAP);
    let icons = (1..=n.clamp(1, MAX_ICONS))
        .rev()
        .find(|&icons| {
            CHIP_PAD * 2.0 + icon_space(icons) + if has_text && n > icons { BADGE } else { 0.0 }
                <= width
        })
        .unwrap_or(0);
    let badge = has_text && n > icons;
    let chip_width = if icons == 0 {
        CHIP_HEIGHT
    } else {
        CHIP_PAD * 2.0 + icon_space(icons) + if badge { BADGE } else { 0.0 }
    };
    (icons, badge, chip_width)
}

/// The chip's width when there is one, whether or not the controls show it.
pub(super) fn chip_width(state: &OverlayState, layout: Layout) -> Option<f32> {
    let roster = state.displayed_watch_roster()?;
    let (width, _) = space(layout)?;
    Some(chip(roster.others.len(), width).2)
}

pub(super) fn render(
    state: &OverlayState,
    panels: &mut Vec<Panel>,
    hits: &mut Vec<Hit>,
    layout: Layout,
    chip_room: f32,
) -> Option<Panel> {
    if chip_room <= 0.0 {
        return None;
    }
    let layout = Layout {
        alpha: layout.alpha * chip_room,
        ..layout
    };
    let Layout {
        frame: (fw, _),
        render_scale,
        raster_scale,
        alpha,
        now,
    } = layout;
    let roster = state.displayed_watch_roster()?;
    let (width, height) = space(layout)?;

    let n = roster.others.len();
    let has_text = text::available();
    let (icons, badge, chip_width) = chip(n, width);
    let x = fw - (MARGIN + chip_width) * render_scale;
    let y = CHIP_TOP * render_scale;
    let panel_width = width.min(LIST_WIDTH);
    let panel_height = height - CHIP_HEIGHT - GAP;
    // Keep the entire sharing prompt visible before allowing the action.
    let show_share = roster.can_share_profile
        && panel_width >= 186.0
        && panel_height >= LIST_HEADER + LIST_ROW + NAME_ACTION;
    let share_height = if show_share { NAME_ACTION } else { 0.0 };
    let rows = ((panel_height - LIST_HEADER - share_height) / LIST_ROW).max(0.0) as usize;
    let can_open = has_text && panel_width >= 124.0 && rows > 0;
    let open = can_open && state.roster_open();
    // How far the list has opened; it also lights the chip it hangs from.
    let reveal = if can_open {
        state.transitions.roster.value(now)
    } else {
        0.0
    };
    let lit = if can_open {
        state.hover(Control::WatchRoster, now).max(reveal)
    } else {
        0.0
    };
    let rim = PANEL;
    if let Some(chip) = cluster(
        x,
        y,
        chip_width * render_scale,
        CHIP_HEIGHT * render_scale,
        chip_width * raster_scale,
        CHIP_HEIGHT * raster_scale,
        |pixmap| {
            let w = chip_width * raster_scale;
            let h = CHIP_HEIGHT * raster_scale;
            fill_round(
                pixmap,
                0.0,
                0.0,
                w,
                h,
                h / 2.0,
                rgba(CREAM, alpha * 0.10 * lit),
            );
            let radius = AVATAR * raster_scale / 2.0;
            // Paint the leftmost avatar last so later avatars tuck behind it.
            for idx in (0..icons).rev() {
                let cx = (CHIP_PAD + AVATAR / 2.0 + idx as f32 * (AVATAR - OVERLAP)) * raster_scale;
                let name = roster
                    .others
                    .get(idx)
                    .and_then(Option::as_ref)
                    .map(|viewer| viewer.name.as_str());
                let photo = state.watch_avatars.get(idx).and_then(Option::as_ref);
                avatar(pixmap, (cx, h / 2.0), radius, name, photo, rim, alpha);
            }
            if badge {
                let label = if icons == 0 {
                    n.to_string()
                } else {
                    format!("+{}", n - icons)
                };
                let size = LABEL * raster_scale;
                let cx = if icons == 0 {
                    w / 2.0
                } else {
                    w - (CHIP_PAD + BADGE / 2.0) * raster_scale
                };
                let tx = cx - text::width(&label, size, Weight::Semibold) / 2.0;
                text::draw(
                    pixmap,
                    tx,
                    h / 2.0 + text::cap_height(size, Weight::Semibold) / 2.0,
                    &label,
                    size,
                    Weight::Semibold,
                    rgba(CREAM, alpha),
                );
            } else if icons == 0 {
                avatar(pixmap, (w / 2.0, h / 2.0), radius, None, None, rim, alpha);
            }
        },
    ) {
        panels.push(chip);
        if can_open {
            hits.push(Hit {
                control: Control::WatchRoster,
                x,
                y,
                w: chip_width * render_scale,
                h: CHIP_HEIGHT * render_scale,
            });
        }
    }

    if !can_open || (!open && reveal <= 0.0) {
        return None;
    }
    let display_rows = n.max(1).min(rows);
    let rows_height = LIST_HEADER + display_rows as f32 * LIST_ROW;
    let h = rows_height + share_height;
    let x = fw - (MARGIN + panel_width) * render_scale;
    // The list drops a few pixels into place as it fades in, and lifts
    // back toward the chip as it closes.
    let y = (LIST_TOP - 6.0 * (1.0 - reveal)) * render_scale;
    let alpha = alpha * reveal;
    let share_hover = state.hover(Control::ShareViewerProfile, now);
    let list = cluster(
        x,
        y,
        panel_width * render_scale,
        h * render_scale,
        panel_width * raster_scale,
        h * raster_scale,
        |pixmap| {
            panel(
                pixmap,
                panel_width * raster_scale,
                h * raster_scale,
                CONTROL_RADIUS * raster_scale,
                raster_scale,
                alpha,
            );
            let draw_label = |pixmap: &mut Pixmap, x: f32, y: f32, label: &str, weight, tint| {
                text::draw(
                    pixmap,
                    x * raster_scale,
                    y * raster_scale,
                    label,
                    LABEL * raster_scale,
                    weight,
                    rgba(tint, alpha),
                );
            };
            draw_label(
                pixmap,
                LIST_INSET,
                20.0,
                "Watching with you",
                Weight::Semibold,
                CREAM,
            );
            for row in 0..display_rows {
                let cy = LIST_HEADER + (row as f32 + 0.5) * LIST_ROW - 3.0;
                let baseline = cy + text::cap_height(LABEL, Weight::Regular) / 2.0;
                if n == 0 {
                    draw_label(
                        pixmap,
                        LIST_INSET,
                        baseline,
                        "Just you",
                        Weight::Regular,
                        CREAM,
                    );
                } else if row == display_rows - 1 && n > display_rows {
                    // With room for one row there is no name for "more" to
                    // be more than.
                    let more = if row == 0 {
                        format!("{n} others")
                    } else {
                        format!("+{} more", n - row)
                    };
                    draw_label(pixmap, LIST_INSET, baseline, &more, Weight::Regular, CREAM);
                } else {
                    let name = roster.others[row]
                        .as_ref()
                        .map(|viewer| viewer.name.as_str());
                    avatar(
                        pixmap,
                        (
                            (LIST_INSET + LIST_AVATAR / 2.0) * raster_scale,
                            cy * raster_scale,
                        ),
                        LIST_AVATAR / 2.0 / FACE * raster_scale,
                        name,
                        state.watch_avatars[row].as_ref(),
                        rim,
                        alpha,
                    );
                    let label = text::ellipsize(
                        name.unwrap_or("Guest"),
                        LABEL * raster_scale,
                        Weight::Regular,
                        (panel_width - LIST_NAME - LIST_INSET) * raster_scale,
                    );
                    draw_label(pixmap, LIST_NAME, baseline, &label, Weight::Regular, CREAM);
                }
            }
            if show_share {
                fill_round(
                    pixmap,
                    8.0 * raster_scale,
                    rows_height * raster_scale,
                    (panel_width - 16.0) * raster_scale,
                    44.0 * raster_scale,
                    8.0 * raster_scale,
                    rgba(ORANGE, alpha * (0.10 + 0.12 * share_hover)),
                );
                let (action, visibility) = profile_action(roster.sharing_profile);
                draw_label(
                    pixmap,
                    16.0,
                    rows_height + 17.0,
                    action,
                    Weight::Semibold,
                    CREAM,
                );
                text::draw(
                    pixmap,
                    16.0 * raster_scale,
                    (rows_height + 34.0) * raster_scale,
                    visibility,
                    11.0 * raster_scale,
                    Weight::Regular,
                    rgba(CREAM, alpha * 0.76),
                );
            }
        },
    )?;
    if open {
        if show_share {
            hits.push(Hit {
                control: Control::ShareViewerProfile,
                x: x + 8.0 * render_scale,
                y: y + rows_height * render_scale,
                w: (panel_width - 16.0) * render_scale,
                h: 44.0 * render_scale,
            });
        }
        // The rest of the list, and the gap above it, hold a hover-opened
        // list open while the pointer reads it.
        hits.push(Hit {
            control: Control::RosterList,
            x,
            y: (CHIP_TOP + CHIP_HEIGHT) * render_scale,
            w: panel_width * render_scale,
            h: (h + GAP) * render_scale,
        });
    }
    Some(list)
}

/// How much of an avatar's circle its face fills; the rest is rim.
const FACE: f32 = 0.88;

fn avatar(
    pixmap: &mut Pixmap,
    (x, y): (f32, f32),
    r: f32,
    name: Option<&str>,
    photo: Option<&Pixmap>,
    rim: (f32, f32, f32),
    alpha: f32,
) {
    circle(pixmap, x, y, r, rgba(rim, alpha));
    if let Some(photo) = photo {
        let radius = r * FACE;
        let scale = radius * 2.0 / photo.width() as f32;
        pixmap.draw_pixmap(
            0,
            0,
            photo.as_ref(),
            &PixmapPaint {
                opacity: alpha,
                quality: tiny_skia::FilterQuality::Bilinear,
                ..Default::default()
            },
            Transform::from_row(scale, 0.0, 0.0, scale, x - radius, y - radius),
            None,
        );
        return;
    }
    const PALETTE: [(f32, f32, f32); 4] = [
        (0.48, 0.24, 0.17),
        (0.33, 0.25, 0.44),
        (0.14, 0.36, 0.38),
        (0.39, 0.32, 0.16),
    ];
    let initial = name
        .and_then(|name| name.chars().find(|ch| ch.is_alphanumeric()))
        .and_then(|ch| ch.to_uppercase().next());
    let appearance = initial.map_or((0.27, 0.27, 0.30), |ch| {
        PALETTE[ch as usize % PALETTE.len()]
    });
    circle(pixmap, x, y, r * FACE, rgba(appearance, alpha));
    let ink = rgba(CREAM, alpha);
    if let Some(initial) = initial.filter(|_| text::available()) {
        let mut encoded = [0; 4];
        let label = initial.encode_utf8(&mut encoded);
        let size = r * 1.15;
        let tx = x - text::width(label, size, Weight::Semibold) / 2.0;
        text::draw(
            pixmap,
            tx,
            y + text::cap_height(size, Weight::Semibold) / 2.0,
            label,
            size,
            Weight::Semibold,
            ink,
        );
    } else {
        circle(pixmap, x, y - r * 0.25, r * 0.21, ink);
        fill_round(
            pixmap,
            x - r * 0.38,
            y + r * 0.06,
            r * 0.76,
            r * 0.43,
            r * 0.21,
            ink,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn profile_action_copy_names_co_viewer_visibility_and_host_visibility() {
        assert_eq!(
            profile_action(true),
            ("Hide from co-viewers", "Host still sees your profile")
        );
        assert_eq!(
            profile_action(false),
            ("Show to co-viewers", "Host still sees your profile")
        );
    }

    #[test]
    fn smallest_profile_panel_text_fits_at_real_font_sizes_and_scale() {
        gst::init().unwrap();
        assert!(text::available());

        const PANEL_WIDTH: f32 = 186.0;
        const INNER_WIDTH: f32 = PANEL_WIDTH - 32.0;

        for dpi in [1.0, 1.5, 2.0] {
            let mut state =
                OverlayState::new(crate::window::PlaybackProfile::FriendViewer { cascade: 0 });
            state.dpi = dpi;
            let raster_scale = state.ui_scale();
            for (action, detail) in [profile_action(true), profile_action(false)] {
                let action_width = text::width(action, LABEL, Weight::Semibold);
                let detail_width = text::width(detail, 11.0, Weight::Regular);

                assert!(
                    action_width <= INNER_WIDTH,
                    "{action:?} is {action_width}px logical at DPI scale {dpi}; panel inner width is {INNER_WIDTH}px"
                );
                assert!(
                    detail_width <= INNER_WIDTH,
                    "{detail:?} is {detail_width}px logical at DPI scale {dpi}; panel inner width is {INNER_WIDTH}px"
                );

                let action_raster_width =
                    text::width(action, LABEL * raster_scale, Weight::Semibold);
                let detail_raster_width = text::width(detail, 11.0 * raster_scale, Weight::Regular);
                assert!(
                    action_raster_width <= INNER_WIDTH * raster_scale,
                    "{action:?} raster width {action_raster_width}px exceeds smallest panel"
                );
                assert!(
                    detail_raster_width <= INNER_WIDTH * raster_scale,
                    "{detail:?} raster width {detail_raster_width}px exceeds smallest panel"
                );
            }
        }
    }

    #[test]
    fn normalized_portraits_paint_in_a_circle_and_respect_overlay_opacity() {
        let photo = crate::overlay::circular_avatar(&"/".repeat(3072)).unwrap();
        assert_eq!(photo.pixel(0, 0).unwrap().alpha(), 0);
        assert_eq!(photo.pixel(12, 12).unwrap().alpha(), 255);
        let mut raster = Pixmap::new(42, 42).unwrap();
        avatar(
            &mut raster,
            (21.0, 21.0),
            19.0,
            Some("Ana"),
            Some(&photo),
            PANEL,
            0.5,
        );
        let center = raster.pixel(21, 21).unwrap();
        assert!(center.red() > 120 && center.alpha() < 255);
        assert_eq!(raster.pixel(3, 3).unwrap().alpha(), 0);
    }
}
