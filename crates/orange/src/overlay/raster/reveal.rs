//! The joining surface dissolving into the first frames of video.
//!
//! `d3d11videosink` presents into a child window it creates over the whole
//! client area as soon as the first frame arrives, so the native GDI surface
//! underneath cannot fade itself out: it is simply covered. Instead the same
//! composition is drawn here, over the video, at the same place and pixel
//! size the native surface used, and dissolved over `motion::REVEAL`.
//!
//! Like the corner scrims, nothing here rasterises a full frame: the backdrop
//! is a 2x2 texture and the ambient glow a 64x64 one, both stretched by the
//! sink. Only the ring and its copy are painted at full resolution, twice per
//! reveal; each frame after that changes nothing but their opacity.

use super::*;
use crate::connection::ConnectionStage;
use crate::motion;
use crate::window::connection_surface::{self as surface, Canvas, Geometry, Scene};

const GLOW_SAMPLES: u32 = 64;

/// The surface as it was handed over, and as it finishes: the ring fully lit
/// and the last step marked. Each is painted once per reveal; the dissolve
/// only cross-fades them, and only when its opacity has moved a visible step.
pub(in crate::overlay) struct RevealArt {
    key: ((u32, u32), (u32, u32), u32),
    bounds: (i32, i32, i32, i32),
    from: Pixmap,
    to: Pixmap,
    blended: Option<((u16, u16), gst_video::VideoOverlayRectangle)>,
}

/// Opacity in 1/256 steps, quantised to 1/64 so a slow dissolve reuses its
/// texture between steps the eye cannot tell apart.
fn level(alpha: f32) -> u16 {
    ((alpha.clamp(0.0, 1.0) * 64.0).round() as u16) * 4
}

/// `from * a + to * b`, both premultiplied, as one texture.
fn cross_fade(from: &Pixmap, to: &Pixmap, (a, b): (u16, u16)) -> Option<Pixmap> {
    let mut out = Pixmap::new(from.width(), from.height())?;
    for ((pixel, x), y) in out.data_mut().iter_mut().zip(from.data()).zip(to.data()) {
        let value = (u32::from(*x) * u32::from(a) + u32::from(*y) * u32::from(b)) >> 8;
        *pixel = value.min(255) as u8;
    }
    Some(out)
}

pub(super) fn compose(
    state: &mut OverlayState,
    t: f32,
    controls: &gst_video::VideoOverlayComposition,
) -> Option<gst_video::VideoOverlayComposition> {
    let (vw, vh) = state.display_size();
    if vw == 0 || vh == 0 {
        return None;
    }
    let (fw, fh) = (vw as f32, vh as f32);
    // Lay out in client pixels, as the native surface did, then map into the
    // sink's display space through its letterbox fit.
    let (cw, ch) = match state.client {
        (0, _) | (_, 0) => (vw, vh),
        client => client,
    };
    let fit = (cw as f32 / fw).min(ch as f32 / fh);
    let (ox, oy) = ((cw as f32 - fw * fit) / 2.0, (ch as f32 - fh * fit) / 2.0);
    let place = |pixmap: Pixmap, x: f32, y: f32, w: f32, h: f32| Panel {
        pixmap,
        x: (x - ox) / fit,
        y: (y - oy) / fit,
        render_w: w / fit,
        render_h: h / fit,
    };
    let dpi = if state.dpi > 0.0 { state.dpi } else { 1.0 };
    let geometry = Geometry::new(cw, ch, dpi);

    // The ring lights the rest of the way first, then everything dissolves
    // together so the picture surfaces from behind.
    let complete = motion::ease_out_quint((t / 0.35).clamp(0.0, 1.0));
    let backdrop = 1.0 - motion::ease_in_out_cubic(((t - 0.3) / 0.7).clamp(0.0, 1.0));
    // The copy leads the backdrop out but never leaves it standing empty: a
    // dark frame with nothing on it reads as a flicker, not a dissolve.
    let content = backdrop.powf(1.6);

    let mut rectangles = Vec::with_capacity(4 + controls.n_rectangles() as usize);
    let mut flat = Pixmap::new(2, 2)?;
    flat.fill(surface::background(backdrop));
    rectangles.push(
        Panel {
            pixmap: flat,
            x: 0.0,
            y: 0.0,
            render_w: fw,
            render_h: fh,
        }
        .into_rectangle()?,
    );

    let (gx, gy, radius) = geometry.ambient_bounds();
    let mut glow = Pixmap::new(GLOW_SAMPLES, GLOW_SAMPLES)?;
    let half = GLOW_SAMPLES as f32 / 2.0;
    for (index, pixel) in glow
        .data_mut()
        .as_chunks_mut::<4>()
        .0
        .iter_mut()
        .enumerate()
    {
        let x = (index as u32 % GLOW_SAMPLES) as f32 + 0.5 - half;
        let y = (index as u32 / GLOW_SAMPLES) as f32 + 0.5 - half;
        let (tone, alpha) = surface::ambient(false, x.hypot(y) / half);
        let alpha = alpha * backdrop;
        let premultiply = |channel: u8| (f32::from(channel) * alpha).round() as u8;
        *pixel = [
            premultiply(tone.0),
            premultiply(tone.1),
            premultiply(tone.2),
            (alpha * 255.0).round() as u8,
        ];
    }
    rectangles
        .push(place(glow, gx - radius, gy - radius, radius * 2.0, radius * 2.0).into_rectangle()?);

    if content > 0.0 {
        let key = (state.client, (vw, vh), dpi.to_bits());
        if state.reveal.art.as_ref().is_none_or(|art| art.key != key) {
            let (x, y, w, h) = geometry.content_bounds();
            let paint = |scene: &Scene| {
                let mut pixmap = Pixmap::new(w.max(1) as u32, h.max(1) as u32)?;
                surface::paint_content(&mut Canvas::new(&mut pixmap, (x, y)), &geometry, scene);
                Some(pixmap)
            };
            let media = ConnectionStage::StartingMedia;
            let mut from = Scene::settled(media, media);
            from.label = state.joining_label;
            from.progress = state.joining_progress.clamp(0.0, 1.0);
            from.host = state.host.clone();
            from.host_portrait = state.joining_portrait.clone();
            let mut to = Scene::settled(ConnectionStage::Connected, ConnectionStage::Connected);
            to.host = state.host.clone();
            to.host_portrait = state.joining_portrait.clone();
            state.reveal.art = Some(RevealArt {
                key,
                bounds: (x, y, w, h),
                from: paint(&from)?,
                to: paint(&to)?,
                blended: None,
            });
        }
        let art = state.reveal.art.as_mut()?;
        let levels = (level(content * (1.0 - complete)), level(content * complete));
        let reuse = art
            .blended
            .as_ref()
            .filter(|(cached, _)| *cached == levels)
            .map(|(_, rectangle)| rectangle.clone());
        let rectangle = match reuse {
            Some(rectangle) => rectangle,
            None => {
                let (x, y, w, h) = art.bounds;
                let pixmap = cross_fade(&art.from, &art.to, levels)?;
                let rectangle =
                    place(pixmap, x as f32, y as f32, w as f32, h as f32).into_rectangle()?;
                art.blended = Some((levels, rectangle.clone()));
                rectangle
            }
        };
        rectangles.push(rectangle);
    }

    rectangles.extend(controls.iter());
    gst_video::VideoOverlayComposition::new(rectangles.iter()).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::connection::{ConnectionEvent, ConnectionTracker};
    use std::sync::Arc;
    use std::time::Instant;

    fn connected_state() -> (OverlayState, Arc<ConnectionTracker>) {
        let connection = Arc::new(ConnectionTracker::default());
        let mut state = OverlayState::with_connection(
            crate::window::PlaybackProfile::FriendViewer { cascade: 0 },
            connection.clone(),
        );
        state.video = (1920, 1080);
        state.client = (1280, 720);
        state.animations_enabled = true;
        state
            .presented
            .store(true, std::sync::atomic::Ordering::Release);
        (state, connection)
    }

    #[test]
    fn a_cross_fade_weights_both_compositions_and_reuses_unchanged_steps() {
        // The dissolve must not re-upload a texture for opacity changes the
        // eye cannot see, and full weight must reproduce the artwork exactly.
        let mut from = Pixmap::new(4, 4).unwrap();
        from.fill(tiny_skia::Color::from_rgba8(200, 100, 50, 255));
        let to = Pixmap::new(4, 4).unwrap();
        assert_eq!(
            cross_fade(&from, &to, (256, 0)).unwrap().data(),
            from.data()
        );
        let half = cross_fade(&from, &to, (128, 128)).unwrap();
        assert_eq!(&half.data()[..4], &[100, 50, 25, 127]);
        assert_eq!(level(0.5), level(0.503));
        assert_ne!(level(0.5), level(0.53));
    }

    #[test]
    fn the_dissolve_holds_until_the_sink_has_presented_a_frame() {
        // Drawn is not shown: the first frames can wait out preroll and then
        // arrive in a burst that would play the whole dissolve unseen.
        gst::init().unwrap();
        let (mut state, connection) = connected_state();
        state
            .presented
            .store(false, std::sync::atomic::Ordering::Release);
        connection.begin();
        connection.advance(ConnectionEvent::FirstVideoFrame);
        let start = Instant::now();
        for frame in 1..10 {
            let now = start + std::time::Duration::from_millis(frame * 50);
            assert_eq!(state.reveal_phase(now), Some(0.0));
        }
        state
            .presented
            .store(true, std::sync::atomic::Ordering::Release);
        let shown = start + std::time::Duration::from_millis(600);
        assert_eq!(state.reveal_phase(shown), Some(0.0));
        let next = state.reveal_phase(shown + std::time::Duration::from_millis(16));
        assert!(next.is_some_and(|t| t > 0.0 && t < 0.1));
    }

    #[test]
    fn first_frames_after_joining_dissolve_the_surface_then_stop_redrawing() {
        // The native surface is covered the moment the sink presents, so the
        // overlay has to carry the dissolve, and then get out of the way.
        gst::init().unwrap();
        let (mut state, connection) = connected_state();
        connection.begin();
        connection.advance(ConnectionEvent::FirstVideoFrame);
        let plain = render_controls(&mut state).unwrap().n_rectangles();

        let first = render(&mut state).unwrap();
        assert_eq!(first.n_rectangles(), plain + 3);
        let (x, y, w, h) = first.rectangle(0).unwrap().render_rectangle();
        assert_eq!((x, y, w, h), (0, 0, 1920, 1080));
        assert!(state.needs_idle_redraw());

        // A long gap between frames moves the dissolve one step, not to its
        // end: the next frame must still show it.
        state.reveal.last = Some(Instant::now() - motion::REVEAL * 4);
        let after_gap = render(&mut state).unwrap();
        assert_eq!(after_gap.n_rectangles(), plain + 3);
        assert!(state.reveal.progress <= 2.0 * crate::overlay::REVEAL_STEP + 0.01);

        while !state.reveal.finished {
            state.reveal.last = Some(Instant::now() - motion::REVEAL);
            render(&mut state).unwrap();
        }
        let after = render(&mut state).unwrap();
        assert!(state.reveal.finished);
        // The controls get a full beat once the picture is visible.
        assert!(state.visible());
        assert_eq!(
            after.n_rectangles(),
            render_controls(&mut state).unwrap().n_rectangles()
        );
    }

    #[test]
    fn reveal_carries_the_portrait_last_painted_by_the_native_surface() {
        // A portrait arriving between the native paint and first video must
        // not make the dissolve jump to artwork the viewer never saw.
        gst::init().unwrap();
        let (mut state, connection) = connected_state();
        state.host = Some("Maya".into());
        let mut photo = Pixmap::new(24, 24).unwrap();
        photo.fill(tiny_skia::Color::from_rgba8(0, 200, 40, 255));
        state.joining_portrait = Some(Arc::new(photo));
        connection.begin();
        connection.advance(ConnectionEvent::FirstVideoFrame);
        render(&mut state).unwrap();
        let art = state.reveal.art.as_ref().unwrap();
        let (x, y, _, _) = art.bounds;
        let center = ((640 - x) as u32, (310 - y) as u32);
        assert_eq!(art.from.pixel(center.0, center.1).unwrap().green(), 200);
        assert_eq!(art.to.pixel(center.0, center.1).unwrap().green(), 200);
    }

    #[test]
    fn a_portrait_arriving_after_first_video_does_not_replace_the_handoff_initial() {
        // The native surface has already handed off an initial, not this
        // portrait. Late roster data must not appear over the first frames,
        // even if the reveal art is subsequently rebuilt after a resize.
        gst::init().unwrap();
        for before_art in [true, false] {
            let (mut state, connection) = connected_state();
            state.host = Some("Maya".into());
            state.joining_progress = 0.6;
            connection.begin();
            connection.advance(ConnectionEvent::FirstVideoFrame);
            if !before_art {
                render(&mut state).unwrap();
            }
            assert!(state.set_watch_roster(Some(orange_signal::WatchRoster {
                others: vec![],
                can_share_profile: false,
                sharing_profile: false,
                host_portrait: Some("/".repeat(3072).into()),
                host_portrait_large: None,
            })));
            assert!(state.host_portrait.is_some());
            assert!(state.joining_portrait.is_none());
            render(&mut state).unwrap();

            let assert_initial_art = |state: &OverlayState| {
                let art = state.reveal.art.as_ref().unwrap();
                let (x, y, w, h) = art.bounds;
                let geometry = Geometry::new(state.client.0, state.client.1, state.dpi);
                let paint = |scene: &Scene| {
                    let mut pixmap = Pixmap::new(w as u32, h as u32).unwrap();
                    surface::paint_content(&mut Canvas::new(&mut pixmap, (x, y)), &geometry, scene);
                    pixmap
                };
                let media = ConnectionStage::StartingMedia;
                let mut from = Scene::settled(media, media);
                from.host = state.host.clone();
                from.progress = state.joining_progress;
                let mut to = Scene::settled(ConnectionStage::Connected, ConnectionStage::Connected);
                to.host = state.host.clone();
                assert_eq!(art.from, paint(&from));
                assert_eq!(art.to, paint(&to));
            };
            assert_initial_art(&state);
            state.client = (1024, 720);
            render(&mut state).unwrap();
            assert_initial_art(&state);

            while !state.reveal.finished {
                state.reveal.last = Some(Instant::now() - motion::REVEAL);
                render(&mut state).unwrap();
            }
            assert!(state.reveal.art.is_none());
            state.set_watch_roster(None);
            state.set_watch_roster(Some(orange_signal::WatchRoster {
                others: vec![],
                can_share_profile: false,
                sharing_profile: false,
                host_portrait: Some("/".repeat(3072).into()),
                host_portrait_large: None,
            }));
            assert_eq!(
                render(&mut state).unwrap().n_rectangles(),
                render_controls(&mut state).unwrap().n_rectangles()
            );
            assert!(state.reveal.finished);
            assert!(state.reveal.art.is_none());
        }
    }

    #[test]
    fn video_without_a_joining_surface_or_with_motion_off_cuts_straight_in() {
        gst::init().unwrap();
        let (mut state, connection) = connected_state();
        let plain = render_controls(&mut state).unwrap().n_rectangles();
        assert_eq!(render(&mut state).unwrap().n_rectangles(), plain);

        connection.begin();
        connection.advance(ConnectionEvent::FirstVideoFrame);
        state.animations_enabled = false;
        assert_eq!(render(&mut state).unwrap().n_rectangles(), plain);
        assert!(!state.revealing());
    }
}
