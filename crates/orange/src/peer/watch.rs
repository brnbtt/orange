use anyhow::Result;
use gst::prelude::*;
use gstreamer as gst;
use gstreamer_webrtc as gst_webrtc;
use std::sync::Arc;
use std::time::Duration;

use crate::connection::{ConnectionEvent, ConnectionFailure};
use crate::media_diagnostics::{
    diagnostics_enabled, emit_diagnostic, start_webrtc_diagnostics, track_pad, DiagnosticsHandle,
    MediaProgress, MediaStage,
};
use crate::network_diagnostics::IceEventTracker;
use crate::overlay::set_network_trouble;
use crate::webrtc::{
    accept_receive_pad, build_audio_branch, build_receive_branch, configure_receive_transport,
    encoding_name, watch_incoming_bitrate, AcceptedReceivePad, LivePlayout, NetworkTroubleWorker,
    Output, ReceiveOutput, ReceiveWorkerRegistry,
};
use orange_signal::Signal;

use super::{
    add_remote_candidate, check_promise_reply, combine_session_and_cleanup, connect_to_relay,
    enable_nack, forward_ice, make_webrtcbin, overdue, parse_sdp, watch_bus, watch_connection,
    ConnectionFailureHandler, PipelineError, RELAY_ANSWER_LIMIT, RELAY_SILENT, SIGNALLING_LOST,
    STUN,
};

/// Printed when a stream we were watching finishes normally.
///
/// The client reads this off stdout. Without it, a host stopping and a viewer
/// closing their own window are the same thing from the outside: a child that
/// exited zero. They are not the same thing to the person watching, so the
/// difference has to be said out loud rather than inferred from an exit code
/// that only has two values.
///
/// The mirror of this string lives in `orange-client`'s supervisor, which is the
/// same arrangement as `[host-status]` and `Share this code:`.
const WATCH_ENDED: &str = "[watch-status] ended";
/// Who this stream belongs to, so the client can offer to keep them as a friend.
/// A separate marker from `[watch-status]`, which the client matches whole.
const WATCH_HOST: &str = "[watch-host]";

/// How long to wait for the host's offer after joining its room.
///
/// A host that cannot set a viewer up has no message to say so, and the viewer
/// used to wait on "Exchanging stream details" for good. The offer needs no
/// capture, encoder or address lookup to finish first, so what can hold it up
/// is the host's session loop, which handles one thing at a time: detaching
/// viewers who just left (up to a second for each of their two branches),
/// moving a followed game's capture and audio to another window, and starting
/// the shared pipeline for an earlier viewer. Each takes seconds on a loaded
/// machine, and a lossy link can add several more while TCP retransmits.
/// Thirty seconds clears those added together; ending a join that would have
/// worked is worse than a longer wait for one that would not. For scale, an
/// offer took about 0.1 s on one machine, idle or with its GPU saturated.
const HOST_OFFER_LIMIT: Duration = Duration::from_secs(30);
const HOST_OFFER_MISSING: &str =
    "the host did not send the stream details in time; try joining again";

#[derive(Clone, Copy)]
struct JoinLimits {
    relay: Duration,
    offer: Duration,
}

/// Whose answer the join is waiting for, and how it ends without one.
struct Awaited {
    until: tokio::time::Instant,
    failure: ConnectionFailure,
    message: &'static str,
}

impl JoinLimits {
    fn room(self) -> Awaited {
        Awaited {
            until: tokio::time::Instant::now() + self.relay,
            failure: ConnectionFailure::Signaling,
            message: RELAY_SILENT,
        }
    }

    fn offer(self) -> Awaited {
        Awaited {
            until: tokio::time::Instant::now() + self.offer,
            failure: ConnectionFailure::Negotiation,
            message: HOST_OFFER_MISSING,
        }
    }
}

pub(crate) fn enable_incoming_video_nack(bin: &gst::Element) {
    bin.connect("on-new-transceiver", false, move |values| {
        let Ok(transceiver) = values[1].get::<gst_webrtc::WebRTCRTPTransceiver>() else {
            return None;
        };
        let kind = transceiver.property::<gst_webrtc::WebRTCKind>("kind");
        if kind == gst_webrtc::WebRTCKind::Video {
            enable_nack(&transceiver);
        }
        // Use the handler's argument: a clone captured here would be owned by
        // the transceiver's own signal and keep the transceiver alive forever.
        transceiver.connect_notify(Some("kind"), |transceiver, _| {
            if transceiver.property::<gst_webrtc::WebRTCKind>("kind")
                == gst_webrtc::WebRTCKind::Video
            {
                enable_nack(transceiver);
            }
        });
        None
    });
}

fn handle_watch_diagnostic_signal(signal: &Signal) {
    let Signal::StreamInfo {
        diagnostic_session: Some(diagnostic_session),
        ..
    } = signal
    else {
        return;
    };
    emit_diagnostic(
        "diagnostic-session",
        "watch",
        serde_json::json!({ "id": diagnostic_session }),
    );
}

async fn cleanup_watch_start_failure(
    start_error: anyhow::Error,
    cleanup: impl std::future::Future<Output = Result<()>>,
) -> Result<()> {
    combine_session_and_cleanup(Err(start_error), cleanup.await)
}

async fn wait_for_playback_close(playback: crate::window::PlaybackWindowHandle) {
    while playback.is_alive() {
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
}

fn connection_failed(
    playback: Option<&crate::window::PlaybackWindowHandle>,
    failure: ConnectionFailure,
) {
    if let Some(playback) = playback {
        playback.connection_event(ConnectionEvent::Failed(failure));
    }
}

async fn stop_watch_receive_pipeline(
    bin: &gst::Element,
    pad_added: gst::glib::SignalHandlerId,
    workers: ReceiveWorkerRegistry,
    diagnostics: Option<DiagnosticsHandle>,
    pipeline: &gst::Pipeline,
) -> Result<()> {
    bin.disconnect(pad_added);
    let pipeline = pipeline.clone();
    tokio::task::spawn_blocking(move || {
        let worker_result = workers.shutdown();
        drop(diagnostics);
        let stop_result = pipeline
            .set_state(gst::State::Null)
            .map(|_| ())
            .map_err(anyhow::Error::from);
        combine_session_and_cleanup(worker_result, stop_result)
    })
    .await
    .map_err(|error| anyhow::anyhow!("watch receive teardown task failed: {error}"))?
}

/// Viewer: join a stream by code.
pub(crate) async fn run_watch(code: &str, url: &str, output: Output) -> Result<()> {
    let limits = JoinLimits {
        relay: RELAY_ANSWER_LIMIT,
        offer: HOST_OFFER_LIMIT,
    };
    run_watch_with_limits(code, url, output, limits).await
}

async fn run_watch_with_limits(
    code: &str,
    url: &str,
    output: Output,
    limits: JoinLimits,
) -> Result<()> {
    // Keep the unique owner outside every callback and declare it before the
    // pipeline so explicit Null teardown precedes HWND destruction.
    let (playback_owner, output) = match output {
        Output::Window(owner) => {
            let handle = owner.handle();
            (Some(owner), ReceiveOutput::Window(handle))
        }
        Output::File(path) => (
            None,
            ReceiveOutput::File {
                path,
                encoder: None,
            },
        ),
    };
    let viewer_playback = playback_owner.as_ref().map(|owner| owner.handle());
    if let Some(playback) = &viewer_playback {
        playback.begin_connection();
        playback.reveal();
    }
    let connect_result = if let Some(playback) = &viewer_playback {
        tokio::select! {
            result = connect_to_relay(url, limits.relay) => Some(result),
            () = wait_for_playback_close(playback.clone()) => None,
        }
    } else {
        Some(connect_to_relay(url, limits.relay).await)
    };
    let Some(connect_result) = connect_result else {
        return Ok(());
    };
    let mut client = connect_result.inspect_err(|_| {
        connection_failed(viewer_playback.as_ref(), ConnectionFailure::Signaling);
    })?;
    let session = crate::auth::load_session().inspect_err(|_| {
        connection_failed(viewer_playback.as_ref(), ConnectionFailure::Signaling);
    })?;
    if let Some(session) = session {
        client
            .outgoing
            .send(Signal::Authenticate {
                session: session.token,
            })
            .inspect_err(|_| {
                connection_failed(viewer_playback.as_ref(), ConnectionFailure::Signaling);
            })?;
    }
    client
        .outgoing
        .send(Signal::Join {
            code: code.to_string(),
            watch_roster: viewer_playback.is_some(),
        })
        .inspect_err(|_| {
            connection_failed(viewer_playback.as_ref(), ConnectionFailure::Signaling);
        })?;
    println!("[watch] joining...");

    let pipeline = gst::Pipeline::new();
    let playout = LivePlayout::new(&pipeline);
    let bin = make_webrtcbin("viewer").inspect_err(|_| {
        connection_failed(viewer_playback.as_ref(), ConnectionFailure::Playback);
    })?;
    let received = configure_receive_transport(&bin, matches!(&output, ReceiveOutput::Window(_)))
        .inspect_err(|_| {
        connection_failed(viewer_playback.as_ref(), ConnectionFailure::Playback);
    })?;
    pipeline.add(&bin).inspect_err(|_| {
        connection_failed(viewer_playback.as_ref(), ConnectionFailure::Playback);
    })?;
    let (session_errors, mut bus_errors) = watch_bus(&pipeline, "watch", viewer_playback.clone())
        .inspect_err(|_| {
        connection_failed(viewer_playback.as_ref(), ConnectionFailure::Playback);
    })?;

    let connection_errors = session_errors.clone();
    let on_connection_failure: ConnectionFailureHandler = Arc::new(move |error| {
        let _ = connection_errors.send(PipelineError {
            source: String::new(),
            message: error,
        });
    });
    let ice_diagnostics = IceEventTracker::new("watch");
    watch_connection(
        &bin,
        "watch".to_string(),
        "watch".to_string(),
        ice_diagnostics.clone(),
        None,
        Some(on_connection_failure),
        viewer_playback.clone(),
    );
    enable_incoming_video_nack(&bin);
    forward_ice(
        &bin,
        client.outgoing.clone(),
        String::new(),
        ice_diagnostics.clone(),
    );

    // Media arrives as separate pads: one for video, one for audio. Only the
    // video pad consumes the output target.
    let pipeline_weak = pipeline.downgrade();
    // The audio branch needs the overlay to follow its volume control, so keep
    // a handle before the video branch consumes the output.
    let viewer_overlay = viewer_playback
        .as_ref()
        .map(|playback| playback.overlay().clone());
    let overlay_for_audio = viewer_overlay.clone();
    let overlay_for_video = viewer_overlay.clone();
    let media_progress = diagnostics_enabled().then(|| Arc::new(MediaProgress::new()));
    let media_progress_for_pad = media_progress.clone();
    let output = std::sync::Arc::new(std::sync::Mutex::new(Some(output)));
    let branch_errors = session_errors.clone();
    let receive_workers = ReceiveWorkerRegistry::new();
    let workers_for_pad = receive_workers.clone();
    let playback_for_pad = viewer_playback.clone();
    let pad_added = bin.connect_pad_added(move |_, pad| {
        let Some(pipeline) = pipeline_weak.upgrade() else {
            return;
        };
        let kind = encoding_name(pad).unwrap_or_default();
        if let Some(playback) = &playback_for_pad {
            playback.connection_event(ConnectionEvent::PadAdded);
        }
        emit_diagnostic(
            "pad-added",
            "watch",
            serde_json::json!({ "encoding": &kind }),
        );
        let result: Result<bool> = match accept_receive_pad(&workers_for_pad, pad) {
            Some(AcceptedReceivePad::Audio(claim)) => {
                if let Some(progress) = &media_progress_for_pad {
                    track_pad(pad, MediaStage::AudioRtp, progress.clone());
                }
                build_audio_branch(
                    &pipeline,
                    pad,
                    overlay_for_audio.clone(),
                    media_progress_for_pad.clone(),
                    &playout,
                    "watch",
                )
                .map(|worker| {
                    claim.complete_audio(worker);
                    true
                })
            }
            Some(AcceptedReceivePad::Video(claim)) => {
                match output
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .take()
                {
                    Some(output) => {
                        if let Some(progress) = &media_progress_for_pad {
                            track_pad(pad, MediaStage::Rtp, progress.clone());
                        }
                        build_receive_branch(
                            &pipeline,
                            pad,
                            output,
                            media_progress_for_pad.clone(),
                            &playout,
                            "watch",
                        )
                        .map(|()| {
                            let bitrate = overlay_for_video.clone().and_then(|overlay| {
                                match watch_incoming_bitrate(pad, overlay) {
                                    Ok(worker) => Some(worker),
                                    Err(error) => {
                                        eprintln!(
                                            "[watch] incoming bitrate telemetry disabled: {error}"
                                        );
                                        None
                                    }
                                }
                            });
                            claim.complete_video(bitrate);
                            true
                        })
                    }
                    None => {
                        claim.complete_video(None);
                        Ok(false)
                    }
                }
            }
            None => {
                eprintln!("[watch] ignoring duplicate or unexpected stream '{kind}'");
                Ok(false)
            }
        };
        match result {
            Err(error) => {
                eprintln!("[watch] could not build {kind} branch: {error}");
                connection_failed(playback_for_pad.as_ref(), ConnectionFailure::Playback);
                let _ = branch_errors.send(PipelineError {
                    source: String::new(),
                    message: format!("could not build {kind} receive branch: {error}"),
                });
            }
            Ok(true) => {
                if let Some(playback) = &playback_for_pad {
                    playback.connection_event(ConnectionEvent::ReceiveBranchReady);
                }
                emit_diagnostic(
                    "receive-branch-ready",
                    "watch",
                    serde_json::json!({ "encoding": &kind }),
                );
            }
            Ok(false) => {}
        }
    });

    if let Err(error) = pipeline.set_state(gst::State::Playing) {
        connection_failed(viewer_playback.as_ref(), ConnectionFailure::Playback);
        return cleanup_watch_start_failure(
            error.into(),
            stop_watch_receive_pipeline(&bin, pad_added, receive_workers, None, &pipeline),
        )
        .await;
    }
    let diagnostics = start_webrtc_diagnostics(
        &bin,
        "watch".to_string(),
        media_progress,
        viewer_playback.clone(),
        Some(received.clone()),
    );
    let _network_trouble = viewer_overlay.clone().and_then(|overlay| {
        NetworkTroubleWorker::spawn(received, STUN.to_owned(), move |trouble| {
            set_network_trouble(&overlay, trouble);
        })
        .inspect_err(|error| eprintln!("[watch] network notice disabled: {error}"))
        .ok()
    });

    let session_result: Result<()> = async {
        // Whether the relay has put us in a room yet. It reports a room closing
        // the same way it reports a bad code - a plain Error with prose in it -
        // so the only thing separating the two is when they arrive. Before
        // StreamInfo we are still trying to join, and an Error means we failed.
        // After it, we are in the room, and the only thing the relay has left to
        // tell us is that the host is gone.
        let mut joined = false;
        let mut offer_received = false;
        let mut awaited = Some(limits.room());
        loop {
            let deadline = awaited.as_ref().map(|awaited| awaited.until);
            if let Some(enabled) = viewer_overlay
                .as_ref()
                .and_then(|overlay| overlay.lock().ok()?.take_share_viewer_profile_request())
            {
                let _ = client.outgoing.send(Signal::ShareViewerProfile { enabled });
            }
            // Biased so an answer that is already here wins over the deadline.
            let signal = if let Some(playback) = &viewer_playback {
                tokio::select! {
                    biased;
                    Some(error) = bus_errors.recv() => {
                        if !playback.is_alive() {
                            break;
                        }
                        anyhow::bail!(error.message)
                    },
                    signal = tokio::time::timeout(
                        std::time::Duration::from_millis(100),
                        client.incoming.recv(),
                    ) => match signal {
                        Ok(signal) => signal,
                        Err(_) if !playback.is_alive() => break,
                        Err(_) => continue,
                    },
                    () = overdue(deadline) => {
                        if !playback.is_alive() {
                            break;
                        }
                        let Some(awaited) = &awaited else { continue };
                        connection_failed(Some(playback), awaited.failure);
                        anyhow::bail!(awaited.message)
                    }
                }
            } else {
                tokio::select! {
                    biased;
                    Some(error) = bus_errors.recv() => anyhow::bail!(error.message),
                    signal = client.incoming.recv() => signal,
                    () = overdue(deadline) => {
                        let Some(awaited) = &awaited else { continue };
                        anyhow::bail!(awaited.message)
                    }
                }
            };
            let Some(signal) = signal else {
                if viewer_playback
                    .as_ref()
                    .is_some_and(|playback| !playback.is_alive())
                {
                    break;
                }
                connection_failed(viewer_playback.as_ref(), ConnectionFailure::Signaling);
                anyhow::bail!(SIGNALLING_LOST)
            };
            handle_watch_diagnostic_signal(&signal);
            match signal {
                Signal::Sdp { kind, sdp, .. } if kind == "offer" => {
                    // From here ICE and DTLS report their own failures.
                    offer_received = true;
                    awaited = None;
                    if let Some(playback) = &viewer_playback {
                        playback.connection_event(ConnectionEvent::SdpOfferReceived);
                    }
                    let desc = parse_sdp(&kind, &sdp).inspect_err(|_| {
                        connection_failed(viewer_playback.as_ref(), ConnectionFailure::Negotiation);
                    })?;
                    let bin_for_answer = bin.clone();
                    let outgoing = client.outgoing.clone();
                    let session_errors = session_errors.clone();
                    let playback_for_offer = viewer_playback.clone();
                    let installed = gst::Promise::with_change_func(move |reply| {
                        match check_promise_reply(reply, "installing remote offer") {
                            Ok(_) => {
                                if let Some(playback) = &playback_for_offer {
                                    playback.connection_event(ConnectionEvent::SdpOfferInstalled);
                                }
                                create_answer(
                                    &bin_for_answer,
                                    outgoing,
                                    session_errors.clone(),
                                    playback_for_offer.clone(),
                                )
                            }
                            Err(error) => {
                                connection_failed(
                                    playback_for_offer.as_ref(),
                                    ConnectionFailure::Negotiation,
                                );
                                let _ = session_errors.send(PipelineError {
                                    source: String::new(),
                                    message: format!("could not install host offer: {error}"),
                                });
                            }
                        }
                    });
                    bin.emit_by_name::<()>("set-remote-description", &[&desc, &installed]);
                }
                Signal::Ice {
                    mline, candidate, ..
                } => {
                    // A candidate ahead of the offer means the host is still
                    // setting this viewer up, so start the wait again.
                    if joined && !offer_received {
                        awaited = Some(limits.offer());
                    }
                    add_remote_candidate(&bin, mline, candidate, &ice_diagnostics);
                }
                Signal::StreamInfo {
                    host_name,
                    host_id,
                    host_avatar,
                    ..
                } => {
                    if !joined && !offer_received {
                        awaited = Some(limits.offer());
                    }
                    joined = true;
                    // The name first, so the stage change that follows
                    // paints with it rather than a frame later.
                    if let Some(overlay) = &viewer_overlay {
                        if let Ok(mut state) = overlay.lock() {
                            state.host = host_name.clone();
                        }
                    }
                    if let Some(playback) = &viewer_playback {
                        playback.connection_event(ConnectionEvent::StreamInfo);
                    }
                    // Only an authenticated host has an id, and without one
                    // there is nothing the client could offer to remember.
                    if let Some(id) = host_id {
                        println!(
                            "{WATCH_HOST} {}",
                            serde_json::json!({
                                "id": id,
                                "name": host_name.clone(),
                                "avatar_url": host_avatar,
                            })
                        );
                    }
                    if let Some(name) = host_name {
                        println!("[watch] {name}'s stream");
                    }
                }

                Signal::WatchRoster { roster } if joined => {
                    let mut portrait_changed = false;
                    if let Some(overlay) = &viewer_overlay {
                        if let Ok(mut state) = overlay.lock() {
                            portrait_changed = state.set_watch_roster(Some(roster));
                        }
                    }
                    if portrait_changed {
                        if let Some(playback) = &viewer_playback {
                            playback.refresh_connection_surface();
                        }
                    }
                }
                Signal::Authenticated { name } => println!("[watch] signed in as {name}"),

                Signal::Error { message } => {
                    if joined {
                        // A stream you were watching finishing is the ordinary
                        // end of a session, not a failure of one. Saying so on
                        // stdout lets the client tell it apart from the viewer
                        // closing their own window, which also exits cleanly.
                        println!("{WATCH_ENDED}");
                        break;
                    }
                    connection_failed(viewer_playback.as_ref(), ConnectionFailure::Room);
                    anyhow::bail!("{message}");
                }
                _ => {}
            }
        }
        Ok(())
    }
    .await;
    if let Some(overlay) = &viewer_overlay {
        if let Ok(mut state) = overlay.lock() {
            state.set_watch_roster(None);
        }
    }
    if session_result.is_err() {
        connection_failed(viewer_playback.as_ref(), ConnectionFailure::Signaling);
    }

    let stop_result =
        stop_watch_receive_pipeline(&bin, pad_added, receive_workers, diagnostics, &pipeline).await;
    client.close().await;
    combine_session_and_cleanup(session_result, stop_result)
}

fn create_answer(
    bin: &gst::Element,
    out: tokio::sync::mpsc::UnboundedSender<Signal>,
    errors: tokio::sync::mpsc::UnboundedSender<PipelineError>,
    playback: Option<crate::window::PlaybackWindowHandle>,
) {
    let bin_clone = bin.clone();
    let promise = gst::Promise::with_change_func(move |reply| {
        let reply = match check_promise_reply(reply, "creating answer") {
            Ok(Some(reply)) => reply,
            Ok(None) => {
                connection_failed(playback.as_ref(), ConnectionFailure::Negotiation);
                let _ = errors.send(PipelineError {
                    source: String::new(),
                    message: "creating answer returned no description".into(),
                });
                return;
            }
            Err(error) => {
                connection_failed(playback.as_ref(), ConnectionFailure::Negotiation);
                let _ = errors.send(PipelineError {
                    source: String::new(),
                    message: error.to_string(),
                });
                return;
            }
        };
        let Ok(answer_value) = reply.value("answer") else {
            connection_failed(playback.as_ref(), ConnectionFailure::Negotiation);
            let _ = errors.send(PipelineError {
                source: String::new(),
                message: "creating answer returned no description".into(),
            });
            return;
        };
        let Ok(answer) = answer_value.get::<gst_webrtc::WebRTCSessionDescription>() else {
            connection_failed(playback.as_ref(), ConnectionFailure::Negotiation);
            let _ = errors.send(PipelineError {
                source: String::new(),
                message: "creating answer returned an invalid description".into(),
            });
            return;
        };
        let sdp = answer.sdp().as_text().unwrap_or_default();
        let playback_for_install = playback.clone();
        let installed = gst::Promise::with_change_func(move |reply| {
            match check_promise_reply(reply, "installing local answer") {
                Ok(_) => {
                    if let Some(playback) = &playback_for_install {
                        playback.connection_event(ConnectionEvent::SdpAnswerInstalled);
                    }
                    if out
                        .send(Signal::Sdp {
                            peer: String::new(),
                            kind: "answer".into(),
                            sdp,
                        })
                        .is_err()
                    {
                        connection_failed(
                            playback_for_install.as_ref(),
                            ConnectionFailure::Signaling,
                        );
                        let _ = errors.send(PipelineError {
                            source: String::new(),
                            message: "could not send viewer answer".into(),
                        });
                    }
                }
                Err(error) => {
                    connection_failed(
                        playback_for_install.as_ref(),
                        ConnectionFailure::Negotiation,
                    );
                    let _ = errors.send(PipelineError {
                        source: String::new(),
                        message: error.to_string(),
                    });
                }
            }
        });
        bin_clone.emit_by_name::<()>("set-local-description", &[&answer, &installed]);
    });
    bin.emit_by_name::<()>("create-answer", &[&None::<gst::Structure>, &promise]);
}

#[cfg(test)]
mod tests {
    use super::*;
    use orange_signal::connect;
    use std::sync::{Arc, Mutex};
    use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
    use windows::Win32::UI::WindowsAndMessaging::{
        IsWindowVisible, SendMessageTimeoutW, SMTO_ABORTIFHUNG, WM_CLOSE,
    };

    #[tokio::test]
    async fn peer_worker_review_playing_failure_runs_cleanup_and_reports_both_errors() {
        let order = Arc::new(Mutex::new(vec!["playing-failed"]));
        let order_for_cleanup = order.clone();

        let result = cleanup_watch_start_failure(anyhow::anyhow!("playing failed"), async move {
            order_for_cleanup.lock().unwrap().push("cleanup");
            Err(anyhow::anyhow!("cleanup failed"))
        })
        .await;

        assert_eq!(*order.lock().unwrap(), ["playing-failed", "cleanup"]);
        let message = result.unwrap_err().to_string();
        assert!(message.contains("playing failed"));
        assert!(message.contains("cleanup failed"));
    }

    #[test]
    fn a_lost_relay_is_reported_to_the_viewer_instead_of_ending_quietly() {
        // This exited with code 0, which the client reads as the person closing
        // the window, so the picture vanished without a reason.
        if crate::test_support::run_in_bounded_subprocess(
            "ORANGE_TEST_WATCH_RELAY_LOST_CHILD",
            "peer::watch::tests::a_lost_relay_is_reported_to_the_viewer_instead_of_ending_quietly",
        ) {
            return;
        }
        gst::init().unwrap();
        let profile = tempfile::tempdir().unwrap();
        // This child runs only this test, so nothing else reads the variable.
        std::env::set_var("APPDATA", profile.path());
        let (url, relay) = crate::peer::test_relay();
        let output = profile.path().join("watch.mkv").display().to_string();
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let result = runtime.block_on(async {
            let mut host = connect(&url).await.unwrap();
            host.outgoing
                .send(Signal::Host {
                    visible_to: Vec::new(),
                })
                .unwrap();
            let Some(Signal::Hosting { code, .. }) = host.incoming.recv().await else {
                panic!("the relay did not open a room");
            };
            let session = run_watch(&code, &url, Output::File(output));
            tokio::pin!(session);
            tokio::select! {
                result = &mut session => panic!("the viewer ended early: {result:?}"),
                joined = host.incoming.recv() => {
                    assert!(matches!(joined, Some(Signal::ViewerJoined { .. })));
                }
            }
            relay.shutdown_background();
            session.await
        });

        assert!(result.unwrap_err().to_string().contains(SIGNALLING_LOST));
    }

    async fn hosting_client(url: &str) -> (orange_signal::SignalClient, String) {
        let mut host = connect(url).await.unwrap();
        host.outgoing
            .send(Signal::Host {
                visible_to: Vec::new(),
            })
            .unwrap();
        let Some(Signal::Hosting { code, .. }) = host.incoming.recv().await else {
            panic!("the relay did not open a room");
        };
        (host, code)
    }

    fn offer_within(offer: Duration) -> JoinLimits {
        JoinLimits {
            relay: RELAY_ANSWER_LIMIT,
            offer,
        }
    }

    #[test]
    fn a_relay_that_never_answers_the_join_ends_it_with_a_failure() {
        // The viewer stayed on "Joining room" until the person gave up. This
        // must blame the service: no host has been reached at this point.
        if crate::test_support::run_in_bounded_subprocess(
            "ORANGE_TEST_WATCH_RELAY_SILENT_CHILD",
            "peer::watch::tests::a_relay_that_never_answers_the_join_ends_it_with_a_failure",
        ) {
            return;
        }
        gst::init().unwrap();
        let profile = tempfile::tempdir().unwrap();
        // This child runs only this test, so nothing else reads the variable.
        std::env::set_var("APPDATA", profile.path());
        let (url, _relay) = crate::peer::silent_relay();
        let owner = crate::window::PlaybackWindow::spawn_connecting(
            "orange silent relay test",
            crate::window::PlaybackProfile::FriendViewer { cascade: 0 },
        )
        .unwrap();
        let playback = owner.handle();
        let limits = JoinLimits {
            relay: Duration::from_millis(500),
            offer: HOST_OFFER_LIMIT,
        };
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let started = std::time::Instant::now();
        let result = runtime.block_on(run_watch_with_limits(
            "ABC-234",
            &url,
            Output::Window(owner),
            limits,
        ));

        assert!(result.unwrap_err().to_string().contains(RELAY_SILENT));
        assert!(started.elapsed() >= limits.relay);
        assert_eq!(
            playback.connection_stage(),
            Some(crate::connection::ConnectionStage::Failed(
                ConnectionFailure::Signaling
            ))
        );
    }

    #[test]
    fn a_host_that_never_sends_an_offer_ends_the_join_with_a_failure() {
        // A host that could not set a viewer up only logged it. The viewer
        // stayed on "Exchanging stream details" until the person gave up.
        if crate::test_support::run_in_bounded_subprocess(
            "ORANGE_TEST_MISSING_OFFER_CHILD",
            "peer::watch::tests::a_host_that_never_sends_an_offer_ends_the_join_with_a_failure",
        ) {
            return;
        }
        gst::init().unwrap();
        let profile = tempfile::tempdir().unwrap();
        // This child runs only this test, so nothing else reads the variable.
        std::env::set_var("APPDATA", profile.path());
        let (url, _relay) = crate::peer::test_relay();
        let owner = crate::window::PlaybackWindow::spawn_connecting(
            "orange missing offer test",
            crate::window::PlaybackProfile::FriendViewer { cascade: 0 },
        )
        .unwrap();
        let playback = owner.handle();
        let limit = Duration::from_millis(500);
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let (result, waited) = runtime.block_on(async {
            let (_host, code) = hosting_client(&url).await;
            let started = std::time::Instant::now();
            let result =
                run_watch_with_limits(&code, &url, Output::Window(owner), offer_within(limit))
                    .await;
            (result, started.elapsed())
        });

        assert!(result.unwrap_err().to_string().contains(HOST_OFFER_MISSING));
        assert!(waited >= limit, "gave up after {waited:?}");
        assert_eq!(
            playback.connection_stage(),
            Some(crate::connection::ConnectionStage::Failed(
                ConnectionFailure::Negotiation
            ))
        );
    }

    #[test]
    fn a_join_that_is_still_making_progress_outlives_the_offer_limit() {
        // The limit is for a silent host. One that is still sending candidates,
        // or has sent its offer, must not be cut off however slow it is.
        if crate::test_support::run_in_bounded_subprocess(
            "ORANGE_TEST_SLOW_OFFER_CHILD",
            "peer::watch::tests::a_join_that_is_still_making_progress_outlives_the_offer_limit",
        ) {
            return;
        }
        gst::init().unwrap();
        let profile = tempfile::tempdir().unwrap();
        // This child runs only this test, so nothing else reads the variable.
        std::env::set_var("APPDATA", profile.path());
        let (url, _relay) = crate::peer::test_relay();
        let output = profile.path().join("watch.mkv").display().to_string();
        let offer = {
            let pipeline = gst::Pipeline::new();
            let sender = make_webrtcbin("slow-offer").unwrap();
            pipeline.add(&sender).unwrap();
            sender.emit_by_name::<gst_webrtc::WebRTCRTPTransceiver>(
                "add-transceiver",
                &[
                    &gst_webrtc::WebRTCRTPTransceiverDirection::Sendonly,
                    &Some(crate::webrtc::rtp_caps(crate::pipeline::Codec::H265, 60)),
                ],
            );
            pipeline.set_state(gst::State::Playing).unwrap();
            let (send, receive) = std::sync::mpsc::sync_channel(1);
            let promise = gst::Promise::with_change_func(move |reply| {
                let offer = reply.unwrap().unwrap().value("offer").unwrap();
                let offer = offer.get::<gst_webrtc::WebRTCSessionDescription>().unwrap();
                let _ = send.send(offer.sdp().as_text().unwrap());
            });
            sender.emit_by_name::<()>("create-offer", &[&None::<gst::Structure>, &promise]);
            let offer = receive.recv_timeout(Duration::from_secs(2)).unwrap();
            pipeline.set_state(gst::State::Null).unwrap();
            offer
        };
        let limit = Duration::from_millis(400);
        let runtime = tokio::runtime::Runtime::new().unwrap();
        runtime.block_on(async {
            let (mut host, code) = hosting_client(&url).await;
            let session =
                run_watch_with_limits(&code, &url, Output::File(output), offer_within(limit));
            tokio::pin!(session);
            let slow_host = async {
                let Some(Signal::ViewerJoined { peer, .. }) = host.incoming.recv().await else {
                    panic!("the viewer did not join");
                };
                for _ in 0..8 {
                    tokio::time::sleep(limit / 4).await;
                    host.outgoing
                        .send(Signal::Ice {
                            peer: peer.clone(),
                            mline: 0,
                            candidate: "candidate:1 1 udp 2122252543 127.0.0.1 9 typ host".into(),
                        })
                        .unwrap();
                }
                host.outgoing
                    .send(Signal::Sdp {
                        peer,
                        kind: "offer".into(),
                        sdp: offer,
                    })
                    .unwrap();
                while !matches!(
                    host.incoming.recv().await,
                    Some(Signal::Sdp { kind, .. }) if kind == "answer"
                ) {}
                tokio::time::sleep(limit * 2).await;
            };
            tokio::select! {
                result = &mut session => panic!("the join was cut off: {result:?}"),
                () = slow_host => {}
            }
            // Ending the room lets the session tear its pipeline down.
            host.close().await;
            session.await.unwrap();
        });
    }

    #[test]
    fn watching_for_video_does_not_keep_a_transceiver_alive() {
        // The kind handler owned a clone of the transceiver it was attached
        // to, so every viewer session leaked its transceivers.
        gst::init().unwrap();
        let bin = make_webrtcbin("transceiver-lifetime").unwrap();
        enable_incoming_video_nack(&bin);
        let transceiver = bin.emit_by_name::<gst_webrtc::WebRTCRTPTransceiver>(
            "add-transceiver",
            &[
                &gst_webrtc::WebRTCRTPTransceiverDirection::Recvonly,
                &Some(crate::webrtc::rtp_caps(crate::pipeline::Codec::H265, 60)),
            ],
        );
        assert!(
            transceiver.property::<bool>("do-nack"),
            "the handler did not run"
        );
        let weak = transceiver.downgrade();
        drop(transceiver);
        drop(bin);
        assert!(weak.upgrade().is_none());
    }

    #[test]
    fn watch_receipt_accepts_only_stream_info_diagnostic_session() {
        let stream_info = Signal::StreamInfo {
            host_name: Some("Host Name".to_string()),
            host_id: None,
            host_avatar: None,
            diagnostic_session: Some("watch-session".to_string()),
        };
        let unexpected_hosting = Signal::Hosting {
            code: "ROOM-CODE".to_string(),
            diagnostic_session: Some("unexpected-host-session".to_string()),
        };

        let captured = crate::media_diagnostics::capture_diagnostics(|| {
            super::handle_watch_diagnostic_signal(&stream_info);
            super::handle_watch_diagnostic_signal(&unexpected_hosting);
        });

        assert_eq!(
            captured,
            [serde_json::json!({
                "event": "diagnostic-session",
                "role": "watch",
                "payload": { "id": "watch-session" },
            })]
        );
    }

    #[tokio::test]
    async fn joining_window_remains_visible_while_signaling_handshake_is_stalled() {
        // A TCP peer that never sends a WebSocket handshake separates the local
        // window from signaling and the host, without relying on network timing.
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("ws://{}/ws", listener.local_addr().unwrap());
        let owner = crate::window::PlaybackWindow::spawn_connecting(
            "orange stalled handshake test",
            crate::window::PlaybackProfile::FriendViewer { cascade: 0 },
        )
        .unwrap();
        let playback = owner.handle();
        let hwnd = playback.hwnd().expect("window did not publish its HWND");
        let mut watch = Box::pin(run_watch("ABC-234", &url, Output::Window(owner)));

        let (_socket, _) = tokio::time::timeout(std::time::Duration::from_secs(3), async {
            tokio::select! {
                result = listener.accept() => result.expect("accept signaling connection"),
                result = &mut watch => panic!("watch exited before handshake: {result:?}"),
            }
        })
        .await
        .expect("watch did not open the signaling connection");

        tokio::time::timeout(std::time::Duration::from_secs(1), async {
            loop {
                if unsafe { IsWindowVisible(HWND(hwnd as *mut _)).as_bool() } {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("joining window did not appear during the stalled handshake");
        assert!(playback.is_responsive());
        assert_eq!(
            playback.connection_stage(),
            Some(crate::connection::ConnectionStage::JoiningRoom)
        );
        tokio::select! {
            result = &mut watch => panic!("watch exited while handshake was withheld: {result:?}"),
            () = tokio::time::sleep(std::time::Duration::from_millis(100)) => {}
        }

        let closed = unsafe {
            SendMessageTimeoutW(
                HWND(hwnd as *mut _),
                WM_CLOSE,
                WPARAM(0),
                LPARAM(0),
                SMTO_ABORTIFHUNG,
                1_000,
                None,
            )
        };
        assert_ne!(closed.0, 0, "could not close the joining window");
        tokio::time::timeout(std::time::Duration::from_secs(2), &mut watch)
            .await
            .expect("closing the window did not cancel the stalled handshake")
            .expect("closing while joining should exit cleanly");
    }

    #[tokio::test]
    async fn closing_while_signaling_is_open_cancels_the_join_wait_promptly() {
        let owner = crate::window::PlaybackWindow::spawn(
            "orange joining cancellation test",
            crate::window::PlaybackProfile::FriendViewer { cascade: 0 },
        )
        .unwrap();
        let playback = owner.handle();
        playback.begin_connection();
        let hwnd = playback.hwnd().expect("window did not publish its HWND");
        let closer = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(25));
            unsafe {
                SendMessageTimeoutW(
                    HWND(hwnd as *mut _),
                    WM_CLOSE,
                    WPARAM(0),
                    LPARAM(0),
                    SMTO_ABORTIFHUNG,
                    1_000,
                    None,
                )
            }
        });

        tokio::time::timeout(
            std::time::Duration::from_millis(250),
            wait_for_playback_close(playback),
        )
        .await
        .expect("window close was not observed promptly");
        closer.join().unwrap();
        drop(owner);
    }
}
