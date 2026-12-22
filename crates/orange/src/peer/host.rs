use anyhow::{Context, Result};
use gst::prelude::*;
use gstreamer as gst;
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::mpsc;

use crate::audio_scope::AudioScope;
use crate::follow::{Follow, WindowFollower, FOLLOW_INTERVAL};
use crate::media_diagnostics::emit_diagnostic;
use crate::network_diagnostics::IceEventTracker;
use crate::pipeline::{
    build_audio_chain, build_capture_bin, check_audio_elements, check_elements,
    hold_capture_through_window_loss, rescope_audio, retarget_capture, set_encoder_gop,
    CaptureSettings,
};
use crate::targets::{self, CaptureTarget};
use crate::webrtc::audio_rtp_caps;
use orange_signal::Signal;

use super::host_branch::{
    add_viewer, force_key_unit, next_diagnostic_role, ViewerBranch, ViewerTeardown,
};
use super::{
    add_remote_candidate, check_promise_reply, combine_session_and_cleanup, connect_to_relay,
    overdue, parse_sdp, watch_bus, RELAY_ANSWER_LIMIT, RELAY_SILENT, SIGNALLING_LOST,
};

const IDLE_REDRAW_INTERVAL: Duration = Duration::from_millis(50);
const IDLE_REDRAW_AFTER: Duration = Duration::from_millis(100);
const RECOVERY_KEYFRAME_INTERVAL: Duration = Duration::from_secs(2);
/// A capture error this soon after moving to another window came from the
/// source that was just replaced, not from the new one.
const RETARGET_SETTLE: Duration = Duration::from_secs(2);

fn should_request_idle_redraw(viewer_count: usize, frame_silence: Duration) -> bool {
    viewer_count > 0 && frame_silence >= IDLE_REDRAW_AFTER
}

fn recovery_gop_size(frames: u64, elapsed: Duration, configured_fps: u32) -> Option<u32> {
    if frames == 0 || elapsed.is_zero() {
        return None;
    }
    let measured_fps = (frames as f64 / elapsed.as_secs_f64()).round() as u32;
    Some(
        measured_fps
            .clamp(1, configured_fps.max(1))
            .saturating_mul(2)
            .min(i32::MAX as u32),
    )
}

fn initial_host_gop_size(configured_fps: u32) -> u32 {
    configured_fps.max(1).saturating_mul(2).min(120)
}

fn handle_host_diagnostic_signal(signal: &Signal) {
    let Signal::Hosting {
        diagnostic_session: Some(diagnostic_session),
        ..
    } = signal
    else {
        return;
    };
    emit_diagnostic(
        "diagnostic-session",
        "host",
        serde_json::json!({ "id": diagnostic_session }),
    );
}

/// The viewer whose elements posted a pipeline error, from its source path.
///
/// `add_viewer` names the branch `viewer-<peer>` and the elements feeding it
/// `viewer-<peer>-...`; relay peer ids are hexadecimal, so the first dash ends
/// the id.
fn viewer_in_error_source(source: &str) -> Option<&str> {
    source.split('/').find_map(|segment| {
        let name = segment.split_once(':')?.1.strip_prefix("viewer-")?;
        Some(name.split_once('-').map_or(name, |(peer, _)| peer))
    })
}

async fn wait_for_last_viewer_teardown(
    teardown: &ViewerTeardown,
    remaining_viewers: usize,
) -> Result<()> {
    if remaining_viewers == 0 {
        // Drain queued branch removal before the next join. Do not READY the
        // shared graph: WGC, Media Foundation, and WASAPI do not survive
        // PLAYING -> READY -> PLAYING, and a rejoining viewer then gets one
        // frame or none.
        teardown.drain().await?;
    }
    Ok(())
}

/// Host: capture a window and serve any number of viewers.
///
/// The window is captured and encoded **once**. Encoded video is fanned out to
/// a fresh RTP payloader per viewer, so late joiners receive their own RTP
/// stream and initialization while still sharing the expensive encoder.
pub(crate) async fn run_host(
    settings: &CaptureSettings,
    url: &str,
    visible_to: Vec<String>,
) -> Result<()> {
    run_host_with_relay_limit(settings, url, visible_to, RELAY_ANSWER_LIMIT).await
}

async fn run_host_with_relay_limit(
    settings: &CaptureSettings,
    url: &str,
    visible_to: Vec<String>,
    relay_limit: Duration,
) -> Result<()> {
    check_elements(settings)?;
    let mut client = connect_to_relay(url, relay_limit).await?;

    // Identity is optional: without it viewers show up as opaque ids.
    if let Some(session) = crate::auth::load_session()? {
        client.outgoing.send(Signal::Authenticate {
            session: session.token,
        })?;
    }
    client.outgoing.send(Signal::Host { visible_to })?;
    let mut room_deadline = Some(tokio::time::Instant::now() + relay_limit);

    // --- pipeline ---------------------------------------------------------
    let pipeline = gst::Pipeline::new();
    // The audio source restarts mid-stream when its scope changes. As the
    // pipeline clock, which an audio source otherwise becomes, it would take
    // the clock every other element times against with it.
    pipeline.use_clock(Some(&gst::SystemClock::obtain()));
    let (capture, encoder) = build_capture_bin(settings)?;
    let initial_gop_size = initial_host_gop_size(settings.fps);
    set_encoder_gop(&encoder, initial_gop_size);
    let tee = gst::ElementFactory::make("tee")
        .property("allow-not-linked", true)
        .build()?;
    // Counted before the capture queue. The source only hands over a frame when
    // the shared content has changed, so fewer here than the requested rate
    // means there was less to capture, and fewer encoded than captured means
    // Orange dropped them.
    let captured_frames = Arc::new(AtomicU64::new(0));
    let captured_frames_for_probe = captured_frames.clone();
    capture
        .by_name("stream-capture")
        .and_then(|source| source.static_pad("src"))
        .context("capture chain has no source")?
        .add_probe(gst::PadProbeType::BUFFER, move |_, _| {
            captured_frames_for_probe.fetch_add(1, Ordering::Relaxed);
            gst::PadProbeReturn::Ok
        });

    pipeline.add_many([capture.upcast_ref(), &tee])?;
    capture.link(&tee)?;
    let capture_clock = Instant::now();
    let last_video_frame = Arc::new(AtomicU64::new(0));
    let encoded_frames = Arc::new(AtomicU64::new(0));
    let last_video_frame_for_probe = last_video_frame.clone();
    let encoded_frames_for_probe = encoded_frames.clone();
    tee.static_pad("sink")
        .context("video tee has no sink pad")?
        .add_probe(gst::PadProbeType::BUFFER, move |_, _| {
            last_video_frame_for_probe.store(
                capture_clock
                    .elapsed()
                    .as_millis()
                    .min(u128::from(u64::MAX)) as u64,
                Ordering::Relaxed,
            );
            encoded_frames_for_probe.fetch_add(1, Ordering::Relaxed);
            gst::PadProbeReturn::Ok
        });

    // Audio is optional: if the process makes no sound, or capture fails, the
    // stream should still work rather than refusing to start.
    let mut audio_scope = settings.audio_pid.map(|pid| match pid {
        0 => AudioScope::desktop(ui_process_id()),
        pid => AudioScope::Only(pid),
    });
    let audio_tee = match audio_scope {
        Some(scope) => match build_audio_tee(&pipeline, scope) {
            Ok(tee) => {
                println!("[host] capturing audio: {scope:?}");
                Some(tee)
            }
            Err(err) => {
                eprintln!("[host] audio disabled: {err}");
                audio_scope = None;
                None
            }
        },
        None => None,
    };
    let desktop_audio = settings.hwnd == 0 && audio_scope.is_some();

    let mut follower = (settings.hwnd != 0)
        .then(|| {
            WindowFollower::for_window(settings.hwnd, &targets::process_for_hwnd(settings.hwnd))
        })
        .flatten();
    if follower.is_some() {
        hold_capture_through_window_loss(pipeline.upcast_ref())?;
        println!("[host] following this game between its client and its matches");
    }
    let mut shared_hwnd = settings.hwnd;
    let mut retargeted_at: Option<Instant> = None;

    let (_session_errors, mut bus_errors) = watch_bus(&pipeline, "host", None)?;
    let (viewer_failures, mut failed_viewers) = mpsc::unbounded_channel();
    let viewer_teardown = ViewerTeardown::new(&pipeline)?;
    // Do not let WGC emit its one guaranteed initial frame before a viewer
    // branch exists. READY keeps the graph prepared without starting capture.
    if let Err(error) = pipeline.set_state(gst::State::Ready) {
        let _ = pipeline.set_state(gst::State::Null);
        return Err(error.into());
    }
    let mut pipeline_started = false;

    // One peer connection per viewer, keyed by the relay's peer id.
    let mut viewers: HashMap<String, ViewerBranch> = HashMap::new();
    let mut viewer_ice: HashMap<String, IceEventTracker> = HashMap::new();
    let mut idle_redraw = tokio::time::interval(IDLE_REDRAW_INTERVAL);
    idle_redraw.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut recovery_keyframe = tokio::time::interval(RECOVERY_KEYFRAME_INTERVAL);
    recovery_keyframe.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut follow_tick = tokio::time::interval(FOLLOW_INTERVAL);
    follow_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut gop_sampled_at = Instant::now();

    // --- signalling loop --------------------------------------------------
    let session_result: Result<()> =
        async {
            loop {
                let signal = tokio::select! {
                    Some(error) = bus_errors.recv() => {
                        if let Some(peer) = viewer_in_error_source(&error.source) {
                            // A viewer can leave between posting an error and
                            // the host reading it. That error still belongs to
                            // the viewer; treating it as the host's own ended
                            // the stream for everyone else.
                            if viewers.contains_key(peer) {
                                let _ = viewer_failures.send((peer.to_string(), error.message));
                            }
                            continue;
                        }
                        if error.source.contains("stream-capture") {
                            if let Some(follower) = &follower {
                                // The follower moves the stream on, or ends it
                                // once nothing in the family comes back.
                                if !targets::window_exists(follower.current()) {
                                    println!("[host] the shared window closed; waiting for the game or its client");
                                    continue;
                                }
                                if retargeted_at.is_some_and(|at| at.elapsed() < RETARGET_SETTLE) {
                                    continue;
                                }
                            }
                        }
                        anyhow::bail!(error.message)
                    },
                    _ = follow_tick.tick(), if follower.is_some() || desktop_audio => {
                        if let Some(follower) = follower.as_mut() {
                            let windows = targets::list_windows().unwrap_or_default();
                            let alive = targets::window_exists(follower.current());
                            match follower.poll(&windows, alive, Instant::now()) {
                                Follow::Stay => {}
                                Follow::Switch(window) => {
                                    shared_hwnd = window.hwnd;
                                    retargeted_at = Some(Instant::now());
                                    if let Err(error) =
                                        follow_window(&pipeline, &window, &mut audio_scope)
                                    {
                                        // The window can close between being
                                        // listed and being captured. That is
                                        // the same loss the follower already
                                        // waits out, not a broken capture.
                                        if targets::window_exists(window.hwnd) {
                                            return Err(error);
                                        }
                                        eprintln!("[host] the next window closed before it could be shared: {error:#}");
                                    } else if !viewers.is_empty() {
                                        targets::request_redraw(shared_hwnd);
                                    }
                                }
                                Follow::GiveUp => anyhow::bail!("the shared window was closed"),
                            }
                        }
                        if desktop_audio {
                            let wanted = AudioScope::desktop(ui_process_id());
                            if audio_scope != Some(wanted) {
                                rescope_audio(pipeline.upcast_ref(), wanted)?;
                                println!("[host] capturing audio: {wanted:?}");
                                emit_diagnostic(
                                    "audio-scope",
                                    "host",
                                    serde_json::json!({ "scope": format!("{wanted:?}") }),
                                );
                                audio_scope = Some(wanted);
                            }
                        }
                        continue;
                    }
                    _ = idle_redraw.tick(), if !viewers.is_empty() => {
                        let now = capture_clock
                            .elapsed()
                            .as_millis()
                            .min(u128::from(u64::MAX)) as u64;
                        let last = last_video_frame.load(Ordering::Relaxed);
                        if should_request_idle_redraw(
                            viewers.len(),
                            Duration::from_millis(now.saturating_sub(last)),
                        ) {
                            targets::request_redraw(shared_hwnd);
                        }
                        continue;
                    }
                    _ = recovery_keyframe.tick(), if !viewers.is_empty() => {
                        let elapsed = gop_sampled_at.elapsed();
                        gop_sampled_at = Instant::now();
                        let frames = encoded_frames.swap(0, Ordering::Relaxed);
                        let captured = captured_frames.swap(0, Ordering::Relaxed);
                        if let Some(measured_gop_size) =
                            recovery_gop_size(frames, elapsed, settings.fps)
                        {
                            // Changing mfh265enc properties while PLAYING drains and
                            // reinitializes its MFT, so the sampled rate is diagnostic only.
                            emit_diagnostic(
                                "encoder-gop",
                                "host",
                                serde_json::json!({
                                    "sampled_frames": frames,
                                    "captured_frames": captured,
                                    "requested_fps": settings.fps,
                                    "sampled_ms": elapsed.as_millis(),
                                    "measured_gop_size": measured_gop_size,
                                    "active_gop_size": initial_gop_size,
                                }),
                            );
                        }
                        force_key_unit(&tee);
                        continue;
                    }
                    Some((peer, error)) = failed_viewers.recv() => {
                        if let Some(branch) = viewers.remove(&peer) {
                            viewer_ice.remove(&peer);
                            let label = branch.label.clone();
                            viewer_teardown.enqueue(branch).await?;
                            wait_for_last_viewer_teardown(&viewer_teardown, viewers.len()).await?;
                            print_viewer_status("left", &peer, &label, None, None);
                            println!(
                                "[host] {label} left ({} remaining)",
                                viewers.len()
                            );
                            eprintln!("[host] viewer {peer} negotiation failed: {error}");
                        }
                        continue;
                    }
                    signal = client.incoming.recv() => signal,
                    // The answer can be waiting already: starting the graph may
                    // outlast the limit, and select picks among ready branches.
                    () = overdue(room_deadline) => match client.incoming.try_recv() {
                        Ok(signal) => Some(signal),
                        Err(_) => anyhow::bail!(RELAY_SILENT),
                    },
                };
                let Some(signal) = signal else {
                    anyhow::bail!(SIGNALLING_LOST)
                };
                handle_host_diagnostic_signal(&signal);
                match signal {
                    Signal::Hosting { code, .. } => {
                        room_deadline = None;
                        println!("\n  Share this code:  {code}\n");
                        println!("  Viewers run:  orange watch --code {code}\n");
                    }
                    Signal::ViewerJoined {
                        peer,
                        name,
                        id,
                        avatar_url,
                    } => {
                        if viewers.contains_key(&peer) {
                            eprintln!("[host] ignoring duplicate join from viewer {peer}");
                            continue;
                        }
                        let first_active_viewer = viewers.is_empty();
                        if first_active_viewer {
                            encoded_frames.store(0, Ordering::Relaxed);
                            captured_frames.store(0, Ordering::Relaxed);
                            gop_sampled_at = Instant::now();
                            recovery_keyframe.reset();
                        }
                        let label = name.unwrap_or_else(|| format!("viewer {peer}"));
                        let diagnostic_role = next_diagnostic_role();
                        let ice_diagnostics = IceEventTracker::new(diagnostic_role.clone());
                        match add_viewer(
                            &pipeline,
                            &tee,
                            audio_tee.as_ref(),
                            &peer,
                            label.clone(),
                            settings.codec,
                            settings.fps,
                            diagnostic_role,
                            ice_diagnostics.clone(),
                            client.outgoing.clone(),
                            viewer_failures.clone(),
                        ) {
                            Ok(branch) => {
                                viewers.insert(peer.clone(), branch);
                                viewer_ice.insert(peer.clone(), ice_diagnostics);
                                if !pipeline_started {
                                    pipeline.set_state(gst::State::Playing)?;
                                    pipeline_started = true;
                                }
                                targets::request_redraw(shared_hwnd);
                                println!("[host] {label} joined ({} watching)", viewers.len());
                                print_viewer_status("joined", &peer, &label, id, avatar_url);
                            }
                            Err(err) => eprintln!("[host] could not add viewer {peer}: {err}"),
                        }
                    }
                    Signal::ViewerLeft { peer } => {
                        if let Some(branch) = viewers.remove(&peer) {
                            viewer_ice.remove(&peer);
                            let label = branch.label.clone();
                            viewer_teardown.enqueue(branch).await?;
                            wait_for_last_viewer_teardown(&viewer_teardown, viewers.len()).await?;
                            println!("[host] {label} left ({} remaining)", viewers.len());
                            print_viewer_status("left", &peer, &label, None, None);
                        }
                    }
                    Signal::Sdp { peer, kind, sdp } if kind == "answer" => {
                        if let Some(branch) = viewers.get(&peer) {
                            let desc = match parse_sdp(&kind, &sdp) {
                                Ok(desc) => desc,
                                Err(error) => {
                                    let _ = viewer_failures
                                        .send((peer.clone(), format!("malformed answer: {error}")));
                                    continue;
                                }
                            };
                            let viewer_failures = viewer_failures.clone();
                            let hwnd = shared_hwnd;
                            let peer = peer.clone();
                            let installed = gst::Promise::with_change_func(move |reply| {
                                match check_promise_reply(reply, "installing remote answer") {
                                    Ok(_) => {
                                        targets::request_redraw(hwnd);
                                        println!("[host] streaming to {peer}");
                                    }
                                    Err(error) => {
                                        let _ = viewer_failures.send((
                                            peer.clone(),
                                            format!("could not install answer: {error}"),
                                        ));
                                    }
                                }
                            });
                            branch
                                .bin
                                .emit_by_name::<()>("set-remote-description", &[&desc, &installed]);
                        }
                    }
                    Signal::Ice {
                        peer,
                        mline,
                        candidate,
                    } => {
                        if let (Some(branch), Some(diagnostics)) =
                            (viewers.get(&peer), viewer_ice.get(&peer))
                        {
                            add_remote_candidate(&branch.bin, mline, candidate, diagnostics);
                        }
                    }
                    Signal::Authenticated { name } => println!("[host] signed in as {name}"),
                    Signal::Error { message } => eprintln!("[host] server: {message}"),
                    _ => {}
                }
            }
        }
        .await;

    let mut drain_result = Ok(());
    for (_, branch) in viewers.drain() {
        if let Err(error) = viewer_teardown.enqueue(branch).await {
            if drain_result.is_ok() {
                drain_result = Err(error);
            }
        }
    }
    viewer_ice.clear();
    let teardown_result = viewer_teardown.finish().await;
    let stop_result = pipeline
        .set_state(gst::State::Null)
        .map(|_| ())
        .map_err(anyhow::Error::from);
    client.close().await;
    let cleanup_result = combine_session_and_cleanup(drain_result, teardown_result);
    combine_session_and_cleanup(
        session_result,
        combine_session_and_cleanup(cleanup_result, stop_result),
    )
}

/// The client's process id, when the client started us.
///
/// Set by `orange-client` so whole-screen capture can leave the client's own cues
/// out of the stream when Discord does not need the exclusion more. Absent when
/// `orange host` is run straight from a shell, where there is no client making
/// noise to exclude.
fn ui_process_id() -> Option<u32> {
    std::env::var("ORANGE_UI_PID").ok()?.parse().ok()
}

/// Move the stream to another window of the shared game, and its audio with it.
fn follow_window(
    pipeline: &gst::Pipeline,
    window: &CaptureTarget,
    audio_scope: &mut Option<AudioScope>,
) -> Result<()> {
    retarget_capture(pipeline.upcast_ref(), window.hwnd)?;
    println!(
        "[host] now sharing {} ({}x{})",
        window.process, window.width, window.height
    );
    emit_diagnostic(
        "capture-follow",
        "host",
        serde_json::json!({
            "process": window.process,
            "width": window.width,
            "height": window.height,
        }),
    );
    if matches!(audio_scope, Some(AudioScope::Only(_))) && window.pid != 0 {
        let scope = AudioScope::Only(window.pid);
        rescope_audio(pipeline.upcast_ref(), scope)?;
        *audio_scope = Some(scope);
    }
    Ok(())
}

/// Build the audio capture chain and return its tee, so each viewer can take
/// a branch from it.
fn build_audio_tee(pipeline: &gst::Pipeline, scope: AudioScope) -> Result<gst::Element> {
    check_audio_elements()?;

    let chain = gst::parse::bin_from_description(&build_audio_chain(scope), true)
        .context("failed to build audio chain")?;
    let caps_filter = gst::ElementFactory::make("capsfilter")
        .property("caps", audio_rtp_caps())
        .build()?;
    let tee = gst::ElementFactory::make("tee")
        .property("allow-not-linked", true)
        .build()?;

    let elements = [chain.upcast_ref(), &caps_filter, &tee];
    let mut added = 0;
    let result = (|| -> Result<()> {
        for element in elements {
            pipeline.add(element)?;
            added += 1;
        }
        gst::Element::link_many(elements)?;
        Ok(())
    })();
    if let Err(error) = result {
        for element in elements.into_iter().take(added).rev() {
            let _ = element.set_state(gst::State::Null);
            let _ = pipeline.remove(element);
        }
        return Err(error);
    }
    Ok(tee)
}

/// `id` and `avatar_url` are only present on a join, and only when the viewer
/// authenticated: they are what the client needs to offer to keep this person as
/// a friend. `peer` is a routing id the relay reassigns per session, so it can
/// address a branch but can never identify anybody.
fn print_viewer_status(
    event: &str,
    peer: &str,
    label: &str,
    id: Option<String>,
    avatar_url: Option<String>,
) {
    println!(
        "[host-status] {}",
        serde_json::json!({
            "event": event,
            "peer": peer,
            "label": label,
            "id": id,
            "avatar_url": avatar_url,
        })
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn host_keeps_capture_running_after_the_last_viewer() {
        // PLAYING -> READY -> PLAYING on WGC/MF/WASAPI leaves a rejoining
        // viewer with one frame or none. Keep the shared graph running so a
        // rejoin is the same path as a late join while someone is still watching.
        gst::init().unwrap();
        let pipeline = gst::Pipeline::new();
        pipeline.set_state(gst::State::Playing).unwrap();
        let teardown = ViewerTeardown::new(&pipeline).unwrap();

        wait_for_last_viewer_teardown(&teardown, 1).await.unwrap();
        let survivor_state = pipeline.current_state();
        wait_for_last_viewer_teardown(&teardown, 0).await.unwrap();
        let idle_state = pipeline.current_state();
        teardown.finish().await.unwrap();
        pipeline.set_state(gst::State::Null).unwrap();

        assert_eq!(survivor_state, gst::State::Playing);
        assert_eq!(idle_state, gst::State::Playing);
    }

    #[test]
    fn an_error_from_a_viewer_is_attributed_even_after_that_viewer_left() {
        // Attribution used to search the current viewers, so an error read just
        // after its viewer left matched nobody and ended the host's session.
        gst::init().unwrap();
        let pipeline = gst::Pipeline::new();
        let viewer = gst::ElementFactory::make("bin")
            .name("viewer-00c0ffee")
            .build()
            .unwrap();
        let inner = gst::ElementFactory::make("identity").build().unwrap();
        viewer
            .dynamic_cast_ref::<gst::Bin>()
            .unwrap()
            .add(&inner)
            .unwrap();
        let queue = gst::ElementFactory::make("queue")
            .name("viewer-00c0ffee-queue0")
            .build()
            .unwrap();
        let capture = gst::ElementFactory::make("identity")
            .name("stream-capture")
            .build()
            .unwrap();
        pipeline.add_many([&viewer, &queue, &capture]).unwrap();

        for element in [&viewer, &inner, &queue] {
            assert_eq!(
                viewer_in_error_source(&element.path_string()),
                Some("00c0ffee"),
                "{}",
                element.path_string()
            );
        }
        assert_eq!(viewer_in_error_source(&capture.path_string()), None);
        assert_eq!(viewer_in_error_source(""), None);
    }

    #[test]
    fn a_relay_that_never_opens_a_room_ends_the_host_with_a_reason() {
        // The host stayed up without a code to share and without an error.
        if crate::test_support::run_in_bounded_subprocess(
            "ORANGE_TEST_HOST_RELAY_SILENT_CHILD",
            "peer::host::tests::a_relay_that_never_opens_a_room_ends_the_host_with_a_reason",
        ) {
            return;
        }
        gst::init().unwrap();
        let profile = tempfile::tempdir().unwrap();
        // This child runs only this test, so nothing else reads the variable.
        std::env::set_var("APPDATA", profile.path());
        let (url, _relay) = crate::peer::silent_relay();
        let limit = Duration::from_millis(500);
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let started = Instant::now();
        let result = runtime.block_on(run_host_with_relay_limit(
            &CaptureSettings::default(),
            &url,
            Vec::new(),
            limit,
        ));

        assert!(result.unwrap_err().to_string().contains(RELAY_SILENT));
        assert!(started.elapsed() >= limit);
    }

    #[test]
    fn a_lost_relay_is_reported_to_the_host_instead_of_ending_quietly() {
        // A relay restart ended the host with exit code 0 and no message, so
        // sharing stopped without the client having anything to show.
        if crate::test_support::run_in_bounded_subprocess(
            "ORANGE_TEST_HOST_RELAY_LOST_CHILD",
            "peer::host::tests::a_lost_relay_is_reported_to_the_host_instead_of_ending_quietly",
        ) {
            return;
        }
        gst::init().unwrap();
        let profile = tempfile::tempdir().unwrap();
        // This child runs only this test, so nothing else reads the variable.
        std::env::set_var("APPDATA", profile.path());
        let (url, relay) = crate::peer::test_relay();
        let settings = CaptureSettings::default();
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let result = runtime.block_on(async {
            let session = run_host(&settings, &url, Vec::new());
            tokio::pin!(session);
            tokio::select! {
                result = &mut session => panic!("the host ended early: {result:?}"),
                () = tokio::time::sleep(Duration::from_secs(2)) => {}
            }
            relay.shutdown_background();
            session.await
        });

        assert!(result.unwrap_err().to_string().contains(SIGNALLING_LOST));
    }

    #[test]
    fn host_receipt_accepts_only_hosting_diagnostic_session() {
        let hosting = Signal::Hosting {
            code: "ROOM-CODE".to_string(),
            diagnostic_session: Some("host-session".to_string()),
        };
        let untrusted_stream_info = Signal::StreamInfo {
            host_name: Some("Viewer Supplied".to_string()),
            host_id: None,
            host_avatar: None,
            diagnostic_session: Some("viewer-controlled".to_string()),
        };

        let captured = crate::media_diagnostics::capture_diagnostics(|| {
            super::handle_host_diagnostic_signal(&hosting);
            super::handle_host_diagnostic_signal(&untrusted_stream_info);
        });

        assert_eq!(
            captured,
            [serde_json::json!({
                "event": "diagnostic-session",
                "role": "host",
                "payload": { "id": "host-session" },
            })]
        );
    }

    #[test]
    fn idle_redraw_heartbeat_only_runs_with_viewers() {
        assert!(!super::should_request_idle_redraw(
            0,
            Duration::from_millis(500)
        ));
        assert!(!super::should_request_idle_redraw(
            1,
            Duration::from_millis(20)
        ));
        assert!(super::should_request_idle_redraw(
            1,
            Duration::from_millis(150)
        ));
        assert!(super::IDLE_REDRAW_INTERVAL <= Duration::from_millis(50));
    }

    #[test]
    fn gop_calculations_report_measured_rate_and_bound_configured_rate() {
        assert_eq!(
            super::recovery_gop_size(120, Duration::from_secs(2), 240),
            Some(120)
        );
        assert_eq!(
            super::recovery_gop_size(480, Duration::from_secs(2), 240),
            Some(480)
        );
        assert_eq!(
            super::recovery_gop_size(30, Duration::from_secs(2), 240),
            Some(30)
        );
        assert_eq!(
            super::recovery_gop_size(0, Duration::from_secs(2), 240),
            None
        );
        assert_eq!(super::initial_host_gop_size(240), 120);
        assert_eq!(super::initial_host_gop_size(30), 60);
    }
}
