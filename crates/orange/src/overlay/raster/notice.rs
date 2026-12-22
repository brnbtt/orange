//! The network notice: a second, quieter pill under the LIVE one.
//!
//! It shares that pill's left edge and backdrop so it reads as more status
//! rather than as an alert. It registers no hit rectangle, so a click on it
//! does what a click on the picture does.

use super::*;
use crate::overlay::NetworkTrouble;

const TEXT: f32 = 12.0;
const LINE: f32 = 14.0;
const TOP: f32 = MARGIN + (BUTTON + STATUS_H) / 2.0 + 8.0;
/// Four bars of a signal meter and the space after them.
const BARS: f32 = 13.0;
const BAR: f32 = 2.5;
const BARS_GAP: f32 = 8.0;
const LEAD: f32 = STATUS_PAD + BARS + BARS_GAP;
/// How strong the notice is while the controls are hidden. It stands on its
/// own then, so it stays readable where the LIVE pill beside it dims away.
const IDLE: f32 = 0.86;
/// The client's amber: a caution, where the overlay's orange means "on".
const AMBER: (f32, f32, f32) = (1.0, 0.733, 0.412);

/// Where a message sits relative to the co-viewer chip and its list.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Spot {
    Beside,
    /// Where an open list would land on it.
    Below,
    /// On the chip's own row.
    Instead,
}

/// One message laid out, in logical pixels.
struct Message {
    lines: Vec<&'static str>,
    y: f32,
    w: f32,
    h: f32,
    spot: Spot,
}

/// Break `text` into at most two lines no wider than `room` raster pixels,
/// as even as they can be.
fn wrap(text: &'static str, size: f32, room: f32) -> Option<Vec<&'static str>> {
    let width = |line: &str| text::width(line, size, Weight::Regular);
    if width(text) <= room {
        return Some(vec![text]);
    }
    text.match_indices(' ')
        .map(|(at, _)| (&text[..at], &text[at + 1..]))
        .map(|(first, second)| (width(first).max(width(second)), first, second))
        .filter(|(widest, ..)| *widest <= room)
        .min_by(|a, b| a.0.total_cmp(&b.0))
        .map(|(_, first, second)| vec![first, second])
}

/// Find the fullest wording that fits the picture.
///
/// Beside the co-viewer chip first, then below it where a narrow window
/// leaves no room. The chip's space is kept clear whether or not the controls
/// are showing, so the notice never moves when they wake. A window too small
/// for either is also too short to open the list, which leaves the chip with
/// nothing to do, so there the notice takes its row.
fn place_message(state: &OverlayState, trouble: NetworkTrouble, layout: Layout) -> Option<Message> {
    let copy = trouble.copy(state.language)?;
    let ps = layout.raster_scale;
    let across = layout.logical_width() - MARGIN * 2.0;
    let floor = layout.frame.1 / layout.render_scale - (MARGIN + BUTTON + 8.0);
    let chip = roster::chip_width(state, layout);
    let room_beside = across - chip.map_or(0.0, |chip| chip + 8.0);
    let mut spots = vec![(TOP, room_beside, Spot::Beside)];
    if chip.is_some() {
        spots.push((roster::LIST_TOP, across, Spot::Below));
        spots.push((TOP, across, Spot::Instead));
    }
    for (y, w, spot) in spots {
        for words in [copy.full, copy.short] {
            let room = (w - LEAD - STATUS_PAD) * ps;
            let Some(lines) = wrap(words, TEXT * ps, room) else {
                continue;
            };
            let h = STATUS_H + (lines.len() - 1) as f32 * LINE;
            if y + h > floor {
                continue;
            }
            let widest = lines
                .iter()
                .map(|line| text::width(line, TEXT * ps, Weight::Regular))
                .fold(0.0, f32::max);
            return Some(Message {
                w: LEAD + widest / ps + STATUS_PAD,
                lines,
                y,
                h,
                spot,
            });
        }
    }
    None
}

/// The notice, and how much of the co-viewer chip it leaves showing.
pub(super) fn render(state: &OverlayState, layout: Layout) -> Option<(Panel, f32)> {
    let Layout {
        render_scale,
        raster_scale: ps,
        alpha,
        now,
        ..
    } = layout;
    let presence = state.notice.presence(now);
    if presence <= 0.0 || !text::available() {
        return None;
    }
    let message = place_message(state, state.notice.shown(), layout)?;
    let leaving = state
        .notice
        .turning(now)
        .and_then(|(trouble, turn)| Some((place_message(state, trouble, layout)?, turn)));

    // One message becomes the other in place: the pill eases to its new size
    // while the old words go and then the new ones come.
    let (mut y, mut w, mut h) = (message.y, message.w, message.h);
    if let Some((old, turn)) = &leaving {
        let t = crate::motion::ease_in_out_cubic(*turn);
        y = old.y + (y - old.y) * t;
        w = old.w + (w - old.w) * t;
        h = old.h + (h - old.h) * t;
    }
    let mut a = presence * (IDLE + (1.0 - IDLE) * alpha);
    if message.spot == Spot::Below {
        a *= 1.0 - state.transitions.roster.value(now);
    }
    let chip = if message.spot == Spot::Instead {
        1.0 - presence
    } else {
        1.0
    };
    if a <= 0.0 {
        return None;
    }
    let o = STATUS_SHADOW;
    let (outer_w, outer_h) = (w + o * 2.0, h + o * 2.0);
    let panel = cluster(
        (MARGIN - o) * render_scale,
        // Drops the last few pixels into place, as the co-viewer list does.
        (y - o - 6.0 * (1.0 - presence)) * render_scale,
        outer_w * render_scale,
        outer_h * render_scale,
        outer_w * ps,
        outer_h * ps,
        |pixmap| {
            let area = (o * ps, o * ps, w * ps, h * ps);
            pill(pixmap, area, STATUS_H / 2.0 * ps, ps, a, a);
            bars(pixmap, (o + STATUS_PAD) * ps, (o + h / 2.0) * ps, ps, a);
            let clip = (o + w - STATUS_PAD * 0.5) * ps;
            let mut words = |message: &Message, ink: f32| {
                let first = o + (h - (message.lines.len() - 1) as f32 * LINE) / 2.0;
                for (row, line) in message.lines.iter().enumerate() {
                    text::draw_clipped(
                        pixmap,
                        (o + LEAD) * ps,
                        (first + row as f32 * LINE) * ps
                            + text::cap_height(TEXT * ps, Weight::Regular) / 2.0,
                        line,
                        TEXT * ps,
                        Weight::Regular,
                        rgba(CREAM, 0.94 * a * ink),
                        0.0,
                        clip,
                    );
                }
            };
            match &leaving {
                Some((old, turn)) if *turn < 0.5 => words(old, 1.0 - turn * 2.0),
                Some((_, turn)) => words(&message, turn * 2.0 - 1.0),
                None => words(&message, 1.0),
            }
        },
    )?;
    Some((panel, chip))
}

/// A signal meter with one bar left. Drawn rather than an icon: a Wi-Fi
/// symbol would be wrong for anyone on a cable.
fn bars(pixmap: &mut Pixmap, x: f32, mid: f32, ps: f32, alpha: f32) {
    let step = (BARS - BAR) / 3.0;
    let bottom = mid + 5.0 * ps;
    for bar in 0..4 {
        let tall = (4.0 + bar as f32 * 2.0) * ps;
        let ink = if bar == 0 {
            rgba(AMBER, alpha)
        } else {
            rgba(CREAM, 0.30 * alpha)
        };
        fill_round(
            pixmap,
            x + bar as f32 * step * ps,
            bottom - tall,
            BAR * ps,
            tall,
            BAR / 2.0 * ps,
            ink,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::language::Language;
    use crate::overlay::{set_network_trouble, SharedOverlay};
    use orange_signal::{WatchProfile, WatchRoster};
    use std::sync::{Arc, Mutex};

    type Rect = (f32, f32, f32, f32);

    fn overlay(client: (u32, u32), dpi: f32, co_viewers: usize) -> SharedOverlay {
        gst::init().unwrap();
        let mut state =
            OverlayState::new(crate::window::PlaybackProfile::FriendViewer { cascade: 0 });
        state.video = client;
        state.client = client;
        state.dpi = dpi;
        state.viewers = Some(co_viewers + 1);
        state.vignette = Vignette::Off;
        // Layout and reuse, not motion: every change lands at once.
        state.animations_enabled = false;
        if co_viewers > 0 {
            let viewer = |name: &str| {
                Some(WatchProfile {
                    name: name.into(),
                    avatar: None,
                })
            };
            state.set_watch_roster(Some(WatchRoster {
                others: vec![viewer("Ana"); co_viewers],
                can_share_profile: true,
                sharing_profile: false,
                host_portrait: None,
                host_portrait_large: None,
            }));
        }
        Arc::new(Mutex::new(state))
    }

    /// The notice's rectangle: the one after LIVE that a quiet network lacks.
    fn placed(state: &mut OverlayState) -> Option<Rect> {
        let after_live = |state: &mut OverlayState| {
            state.cache = None;
            let composition = render_controls(state).unwrap();
            let status = state.cache.as_ref().unwrap().status.unwrap() as u32;
            composition
                .rectangle(status + 1)
                .ok()
                .map(|rect| rect.render_rectangle())
        };
        let with = after_live(state);
        let trouble = std::mem::replace(&mut state.notice, crate::overlay::notice::Notice::new());
        let without = after_live(state);
        state.notice = trouble;
        with.filter(|with| Some(*with) != without)
            .map(|(x, y, w, h)| (x as f32, y as f32, w as f32, h as f32))
    }
    /// The pill inside its soft shadow.
    fn body((x, y, w, h): Rect, scale: f32) -> Rect {
        let o = STATUS_SHADOW * scale;
        (x + o, y + o, w - o * 2.0, h - o * 2.0)
    }

    #[test]
    fn the_notice_fits_every_window_without_touching_a_control_or_taking_a_click() {
        // Down to the smallest window a viewer can drag to, wide and tall,
        // and with a co-viewer list open. It must not move when the controls
        // wake, and clicks on it belong to the picture.
        for client in [
            (228, 128),
            (128, 228),
            (128, 128),
            (455, 128),
            (480, 270),
            (1280, 720),
            (1920, 1080),
        ] {
            for dpi in [1.0_f32, 2.0] {
                let client = (
                    (client.0 as f32 * dpi) as u32,
                    (client.1 as f32 * dpi) as u32,
                );
                for co_viewers in [0, 1, 4] {
                    for (trouble, language) in [
                        (NetworkTrouble::Unclear, Language::En),
                        (NetworkTrouble::Viewer, Language::En),
                        (NetworkTrouble::Unclear, Language::PtBr),
                        (NetworkTrouble::Viewer, Language::PtBr),
                    ] {
                        let case = format!(
                            "{client:?} {dpi}x, {co_viewers} others, {trouble:?} {language:?}"
                        );
                        let shared = overlay(client, dpi, co_viewers);
                        set_network_trouble(&shared, trouble);
                        let mut state = shared.lock().unwrap();
                        state.language = language;
                        let scale = state.scale();
                        let hidden = placed(&mut state).unwrap_or_else(|| panic!("{case}: absent"));
                        state.pinned = true;
                        assert_eq!(placed(&mut state), Some(hidden), "{case}: moved");

                        let (x, y, w, h) = body(hidden, scale);
                        assert!(x >= 0.0 && y >= 0.0, "{case}");
                        assert!(
                            x + w <= client.0 as f32 && y + h <= client.1 as f32,
                            "{case}"
                        );
                        if client.0 as f32 / dpi >= 480.0 {
                            let (cx, cy) = (client.0 as f32 / 2.0, client.1 as f32 / 2.0);
                            assert!(x + w < cx || y + h < cy, "{case}: covers the middle");
                        }
                        for open in [false, true] {
                            state.watch_roster_open = open;
                            // Gone only while an open list needs its place.
                            if placed(&mut state).is_none() {
                                assert!(open, "{case}");
                                continue;
                            }
                            render_controls(&mut state).unwrap();
                            for hit in state.hits.iter().filter(|hit| {
                                // Two hover allowances reach past what they
                                // belong to and draw nothing there.
                                !matches!(hit.control, Control::AudioGap | Control::RosterList)
                            }) {
                                let apart = hit.x >= x + w - 1.0
                                    || hit.x + hit.w <= x + 1.0
                                    || hit.y >= y + h - 1.0
                                    || hit.y + hit.h <= y + 1.0;
                                assert!(apart, "{case}: over {:?}", hit.control);
                            }
                            assert_eq!(state.on_click(x + w / 2.0, y + h / 2.0), None, "{case}");
                            assert!(!state.hovered(), "{case}");
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn the_notice_speaks_the_viewers_language_with_every_letter_drawn() {
        let words = |language: Language| {
            [NetworkTrouble::Unclear, NetworkTrouble::Viewer]
                .into_iter()
                .filter_map(move |trouble| trouble.copy(language))
                .flat_map(|copy| [copy.full, copy.short])
                .collect::<Vec<_>>()
        };
        let (english, portuguese) = (words(Language::En), words(Language::PtBr));
        for (en, pt) in english.iter().zip(&portuguese) {
            assert_ne!(en, pt);
        }
        for line in english.iter().chain(&portuguese) {
            // No accent may fall back to a box or to another typeface.
            assert!(text::covers(line, Weight::Regular), "{line}");
        }
        // Changing it redraws a notice that is already up.
        let shared = overlay((1280, 720), 1.0, 0);
        set_network_trouble(&shared, NetworkTrouble::Viewer);
        let mut state = shared.lock().unwrap();
        let english = render_controls(&mut state).unwrap();
        state.language = Language::PtBr;
        assert_ne!(
            render_controls(&mut state).unwrap().seqnum(),
            english.seqnum()
        );
    }

    #[test]
    fn the_smallest_square_window_gives_the_notice_the_co_viewer_chips_row() {
        // Neither beside nor below the chip has room there. The chip is only
        // an ornament in a window too short to open its list.
        let shared = overlay((128, 128), 1.0, 4);
        shared.lock().unwrap().pinned = true;
        let count = |trouble| {
            set_network_trouble(&shared, trouble);
            let mut state = shared.lock().unwrap();
            let n = render_controls(&mut state).unwrap().n_rectangles();
            assert!(state.hits.iter().all(|hit| !hit.control.is_roster()));
            n
        };
        let quiet = count(NetworkTrouble::None);
        assert_eq!(count(NetworkTrouble::Viewer), quiet, "one for the other");
        assert_eq!(count(NetworkTrouble::None), quiet);
    }

    #[test]
    fn a_steady_notice_is_drawn_once_however_often_it_is_reported() {
        // It can stay up for a whole download, on a connection and possibly
        // a machine that are already busy.
        let shared = overlay((1280, 720), 1.0, 1);
        render_controls(&mut shared.lock().unwrap()).unwrap();
        assert!(!shared.lock().unwrap().needs_idle_redraw());

        // Reported from the media side's own thread, over a still picture.
        let reporter = shared.clone();
        std::thread::spawn(move || set_network_trouble(&reporter, NetworkTrouble::Viewer))
            .join()
            .unwrap();
        assert!(shared.lock().unwrap().needs_idle_redraw());
        let first = render_controls(&mut shared.lock().unwrap()).unwrap();
        assert_eq!(
            first.n_rectangles(),
            2,
            "LIVE and the notice, controls hidden"
        );
        assert!(!shared.lock().unwrap().needs_idle_redraw());

        for _ in 0..200 {
            set_network_trouble(&shared, NetworkTrouble::Viewer);
            let mut state = shared.lock().unwrap();
            assert!(!state.needs_idle_redraw());
            assert_eq!(
                render_controls(&mut state).unwrap().seqnum(),
                first.seqnum()
            );
        }

        // While the LIVE mark beats beside it, its own texture is reused.
        let mut state = shared.lock().unwrap();
        state.animations_enabled = true;
        state.born = Instant::now();
        let before = render_controls(&mut state).unwrap();
        state.born = Instant::now() - crate::overlay::BREATH / 4;
        let after = render_controls(&mut state).unwrap();
        let seqnum = |composition: &gst_video::VideoOverlayComposition, index| {
            composition.rectangle(index).unwrap().seqnum()
        };
        assert_ne!(seqnum(&before, 0), seqnum(&after, 0));
        assert_eq!(seqnum(&before, 1), seqnum(&after, 1));
        drop(state);

        set_network_trouble(&shared, NetworkTrouble::None);
        let mut state = shared.lock().unwrap();
        state.animations_enabled = false;
        assert!(state.needs_idle_redraw());
        assert_eq!(render_controls(&mut state).unwrap().n_rectangles(), 1);
    }

    #[test]
    fn the_notice_waits_for_the_picture_before_speaking_about_it() {
        // The joining surface reports its own progress and failures.
        let shared = overlay((1280, 720), 1.0, 0);
        set_network_trouble(&shared, NetworkTrouble::Unclear);
        let mut state = shared.lock().unwrap();
        state.connection.begin();
        assert_eq!(render_controls(&mut state).unwrap().n_rectangles(), 1);
        state
            .connection
            .advance(crate::connection::ConnectionEvent::FirstVideoFrame);
        assert_eq!(render_controls(&mut state).unwrap().n_rectangles(), 2);
    }

    #[test]
    fn a_change_of_message_swaps_the_words_without_mixing_them() {
        let shared = overlay((1280, 720), 1.0, 0);
        set_network_trouble(&shared, NetworkTrouble::Unclear);
        let mut state = shared.lock().unwrap();
        render_controls(&mut state).unwrap();
        state.animations_enabled = true;
        let settled = Instant::now();
        state.notice.set_for_tests(NetworkTrouble::Viewer);
        state.notice.sync(settled, true);
        let width = |state: &OverlayState, now: Instant| {
            let layout = Layout {
                frame: (1280.0, 720.0),
                render_scale: state.scale(),
                raster_scale: state.ui_scale(),
                alpha: 0.0,
                now,
            };
            super::render(state, layout).unwrap().0.render_w
        };
        let from = width(&state, settled);
        let middle = width(&state, settled + crate::motion::ENTER / 2);
        let to = width(&state, settled + crate::motion::ENTER);
        assert!(from < middle && middle < to, "{from} {middle} {to}");
    }
}
