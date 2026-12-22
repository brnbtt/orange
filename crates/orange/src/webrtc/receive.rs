use anyhow::{Context, Result};
use gst::prelude::*;
use gstreamer as gst;
use gstreamer_video::prelude::VideoOverlayExtManual;
use std::sync::Arc;

use super::{workers::AudioControlWorker, LivePlayout, ReceiveOutput};
use crate::media_diagnostics::{
    measure_operation, track_pad, MediaProgress, MediaStage, Operation,
};
use crate::pipeline::Codec;

/// Which codec a newly-arrived pad carries, so the right branch is built.
pub fn encoding_name(pad: &gst::Pad) -> Option<String> {
    let caps = pad.current_caps().or_else(|| pad.allowed_caps())?;
    let structure = caps.structure(0)?;
    structure.get::<String>("encoding-name").ok()
}

fn notify_on_first_buffer(pad: &gst::Pad, notify: impl Fn() + Send + Sync + 'static) -> Result<()> {
    pad.add_probe(gst::PadProbeType::BUFFER, move |_, info| {
        if matches!(info.data, Some(gst::PadProbeData::Buffer(_))) {
            notify();
            gst::PadProbeReturn::Remove
        } else {
            gst::PadProbeReturn::Ok
        }
    })
    .context("could not watch for the first decoded video frame")?;
    Ok(())
}

/// Add and link a dynamic receive branch as one transaction. GStreamer does
/// not roll back partially added elements or pad links when a later operation
/// fails, so the caller must do it explicitly before keeping the session alive.
struct ReceiveElement {
    element: gst::Element,
    logical_name: &'static str,
    factory: &'static str,
}

fn build_receive_element(
    diagnostic_role: &str,
    logical_name: &'static str,
    factory: &'static str,
    build: impl FnOnce() -> Result<gst::Element>,
) -> Result<ReceiveElement> {
    let element = measure_operation(
        diagnostic_role,
        Operation::element("element-create", logical_name, factory),
        build,
    )?;
    Ok(ReceiveElement {
        element,
        logical_name,
        factory,
    })
}

fn attach_receive_elements(
    pipeline: &gst::Pipeline,
    pad: &gst::Pad,
    elements: &[ReceiveElement],
    diagnostic_role: &str,
    link_operation: &'static str,
    pad_link_operation: &'static str,
    remove_probe_operation: &'static str,
) -> Result<()> {
    let mut added = 0;
    let block_probe = pad.add_probe(gst::PadProbeType::BLOCK_DOWNSTREAM, |_, _| {
        gst::PadProbeReturn::Ok
    });
    let result = (|| -> Result<()> {
        for element in elements {
            measure_operation(
                diagnostic_role,
                Operation::element("pipeline-add", element.logical_name, element.factory),
                || pipeline.add(&element.element),
            )?;
            added += 1;
        }
        measure_operation(diagnostic_role, Operation::named(link_operation), || {
            gst::Element::link_many(elements.iter().map(|element| &element.element))
        })?;
        measure_operation(
            diagnostic_role,
            Operation::named(pad_link_operation),
            || pad.link(&elements[0].element.static_pad("sink").unwrap()),
        )?;
        for element in elements {
            measure_operation(
                diagnostic_role,
                Operation::element(
                    "sync-state-with-parent",
                    element.logical_name,
                    element.factory,
                ),
                || element.element.sync_state_with_parent(),
            )?;
        }
        Ok(())
    })();
    if let Err(error) = result {
        if let Some(sink_pad) = elements
            .first()
            .and_then(|element| element.element.static_pad("sink"))
        {
            let _ = pad.unlink(&sink_pad);
        }
        for element in elements.iter().take(added).rev() {
            let _ = element.element.set_state(gst::State::Null);
            let _ = pipeline.remove(&element.element);
        }
        if let Some(block_probe) = block_probe {
            measure_operation(
                diagnostic_role,
                Operation::named(remove_probe_operation),
                || {
                    pad.remove_probe(block_probe);
                },
            );
        }
        return Err(error);
    }
    if let Some(block_probe) = block_probe {
        measure_operation(
            diagnostic_role,
            Operation::named(remove_probe_operation),
            || {
                pad.remove_probe(block_probe);
            },
        );
    }
    Ok(())
}

fn frame_rate_from_rtp_caps(caps: &gst::CapsRef) -> Option<u32> {
    caps.structure(0)?
        .get::<String>("a-framerate")
        .ok()?
        .parse::<u32>()
        .ok()
        .filter(|rate| (1..=480).contains(rate))
}

fn av1_decoder_factory(selection: Option<&str>, file_output: bool) -> &'static str {
    match (selection, file_output) {
        (_, true) => "d3d11av1dec",
        (Some("software"), false) => "dav1ddec",
        _ => "d3d11av1dec",
    }
}

fn build_av1_decoder(
    selection: Option<&str>,
    file_output: bool,
    diagnostic_role: &str,
) -> Result<ReceiveElement> {
    let factory = av1_decoder_factory(selection, file_output);
    build_receive_element(diagnostic_role, "video-decoder", factory, || {
        gst::ElementFactory::make(factory)
            .property("automatic-request-sync-points", true)
            .property("discard-corrupted-frames", true)
            .build()
            .with_context(|| format!("{factory} is unavailable"))
    })
}

fn build_video_decoder(
    codec: Codec,
    selection: Option<&str>,
    file_output: bool,
    diagnostic_role: &str,
) -> Result<ReceiveElement> {
    if codec == Codec::Av1 {
        return build_av1_decoder(selection, file_output, diagnostic_role);
    }
    let factory = codec.decoder();
    build_receive_element(diagnostic_role, "video-decoder", factory, || {
        gst::ElementFactory::make(factory)
            .property("automatic-request-sync-points", true)
            .property("discard-corrupted-frames", true)
            .build()
            .with_context(|| format!("{factory} is unavailable"))
    })
}

fn build_video_depayloader(codec: Codec, diagnostic_role: &str) -> Result<ReceiveElement> {
    let factory = codec.depayloader();
    build_receive_element(diagnostic_role, "video-depayloader", factory, || {
        gst::ElementFactory::make(factory)
            .property("request-keyframe", true)
            .property("wait-for-keyframe", true)
            .build()
            .with_context(|| format!("{factory} is unavailable"))
    })
}

#[cfg(test)]
fn build_av1_depayloader(diagnostic_role: &str) -> Result<ReceiveElement> {
    build_video_depayloader(Codec::Av1, diagnostic_role)
}

fn build_live_queue(diagnostic_role: &str, name: &'static str) -> Result<ReceiveElement> {
    build_receive_element(diagnostic_role, name, "queue", || {
        gst::ElementFactory::make("queue")
            .property("max-size-buffers", 0u32)
            .property("max-size-bytes", 16_000_000u32)
            .property(
                "max-size-time",
                super::playout::MAX_CORRECTION_NS + 500_000_000,
            )
            .property_from_str("leaky", "downstream")
            .build()
            .context("presentation queue is unavailable")
    })
}

fn build_video_sink(diagnostic_role: &str) -> Result<ReceiveElement> {
    build_receive_element(diagnostic_role, "video-sink", "d3d11videosink", || {
        gst::ElementFactory::make("d3d11videosink")
            .property("async", false)
            .property("sync", true)
            .property("show-preroll-frame", false)
            .property("max-lateness", 40_000_000i64)
            .property("force-aspect-ratio", true)
            .build()
            .context("d3d11videosink is unavailable")
    })
}

fn attach_video_sink_to_playback(
    sink: &ReceiveElement,
    playback: &crate::window::PlaybackWindowHandle,
) -> Result<()> {
    let overlay_iface = sink
        .element
        .dynamic_cast_ref::<gstreamer_video::VideoOverlay>()
        .context("d3d11videosink does not implement GstVideoOverlay")?;
    let hwnd = playback.hwnd().context("playback window is unavailable")?;
    // SAFETY: run_loopback/run_watch and the lifecycle test retain the unique
    // window owner until after the sink is stopped and released.
    unsafe { overlay_iface.set_window_handle(hwnd as usize) };
    crate::overlay::watch_presents(&sink.element, playback.overlay());
    Ok(())
}

fn build_audio_sink(diagnostic_role: &str) -> Result<ReceiveElement> {
    let primary = measure_operation(
        diagnostic_role,
        Operation::element("element-create", "audio-sink", "wasapi2sink"),
        || {
            gst::ElementFactory::make("wasapi2sink")
                .property("async", false)
                .property("sync", true)
                .property("buffer-time", 40_000i64)
                .property("latency-time", 10_000i64)
                .build()
        },
    );
    match primary {
        Ok(element) => Ok(ReceiveElement {
            element,
            logical_name: "audio-sink",
            factory: "wasapi2sink",
        }),
        Err(_) => build_receive_element(diagnostic_role, "audio-sink", "wasapisink", || {
            gst::ElementFactory::make("wasapisink")
                .property("async", false)
                .property("sync", true)
                .property("buffer-time", 40_000i64)
                .property("latency-time", 10_000i64)
                .build()
                .context("audio sink is unavailable")
        }),
    }
}

fn file_output_factories(
    codec: Codec,
    encoder: Option<&'static str>,
) -> (&'static str, &'static str) {
    (encoder.unwrap_or_else(|| codec.encoder()), codec.parser())
}

fn build_audio_decoder(diagnostic_role: &str) -> Result<ReceiveElement> {
    build_receive_element(diagnostic_role, "audio-decoder", "opusdec", || {
        Ok(gst::ElementFactory::make("opusdec")
            .property("plc", true)
            .build()?)
    })
}

/// Attach depayload -> parse -> hardware decode -> output to the receiver.
pub fn build_receive_branch(
    pipeline: &gst::Pipeline,
    pad: &gst::Pad,
    output: ReceiveOutput,
    progress: Option<Arc<MediaProgress>>,
    playout: &Arc<LivePlayout>,
    diagnostic_role: &str,
) -> Result<()> {
    let window_playback = match &output {
        ReceiveOutput::Window(playback) => Some(playback.clone()),
        ReceiveOutput::File { .. } => None,
    };
    let encoding = encoding_name(pad).context("video RTP pad has no encoding name")?;
    let codec = Codec::from_rtp_encoding(&encoding).context("unsupported video RTP encoding")?;
    let depay = build_video_depayloader(codec, diagnostic_role)?;
    let parser = codec.parser();
    let parse = build_receive_element(diagnostic_role, "video-parser", parser, || {
        gst::ElementFactory::make(parser)
            .build()
            .with_context(|| format!("{parser} is unavailable"))
    })?;
    let decoder_selection = std::env::var("ORANGE_AV1_DECODER").ok();
    let dec = build_video_decoder(
        codec,
        decoder_selection.as_deref(),
        matches!(&output, ReceiveOutput::File { .. }),
        diagnostic_role,
    )?;
    let advertised_rate = pad
        .current_caps()
        .as_ref()
        .and_then(|caps| frame_rate_from_rtp_caps(caps));
    let decoded_pad = dec
        .element
        .static_pad("src")
        .context("decoder has no src pad")?;
    if let Some(progress) = &progress {
        track_pad(
            &depay
                .element
                .static_pad("src")
                .context("depayloader has no src pad")?,
            MediaStage::Depay,
            progress.clone(),
        );
        track_pad(
            &parse
                .element
                .static_pad("src")
                .context("parser has no src pad")?,
            MediaStage::Parsed,
            progress.clone(),
        );
        track_pad(&decoded_pad, MediaStage::Decoded, progress.clone());
    }
    if let Some(playback) = window_playback.clone() {
        notify_on_first_buffer(&decoded_pad, move || {
            playback.connection_event(crate::connection::ConnectionEvent::FirstVideoFrame);
        })?;
    }

    let mut live_queue = None;
    let tail: Vec<ReceiveElement> = match output {
        ReceiveOutput::Window(playback) => {
            if let Some(rate) = advertised_rate {
                if let Ok(mut state) = playback.overlay().lock() {
                    state.fps = Some(rate as f64);
                }
            }
            // Controls are composited into the frame here, on the GPU, rather
            // than drawn by a second window that would have to chase this one.
            let composition = build_receive_element(
                diagnostic_role,
                "video-overlay",
                "overlaycomposition",
                || {
                    gst::ElementFactory::make("overlaycomposition")
                        .build()
                        .context("overlaycomposition missing")
                },
            )?;
            crate::overlay::attach(&composition.element, &playback)?;
            let sink = build_video_sink(diagnostic_role)?;
            playout.attach(&sink.element, false, diagnostic_role)?;
            // Clocked presentation needs a reservoir. Queue compressed access
            // units so waiting for audio does not retain a pile of GPU surfaces.
            let queue = build_live_queue(diagnostic_role, "video-playout-queue")?;
            playout.observe_arrival(&queue.element, &sink.element, false)?;
            live_queue = Some(queue);
            attach_video_sink_to_playback(&sink, &playback)?;
            // This measures sink input, before clock scheduling and device
            // buffering. It is progress telemetry, not acoustic lip-sync.
            if let Some(progress) = &progress {
                track_pad(
                    &sink
                        .element
                        .static_pad("sink")
                        .context("video sink has no sink pad")?,
                    MediaStage::VideoSinkInput,
                    progress.clone(),
                );
            }

            vec![composition, sink]
        }
        ReceiveOutput::File { path, encoder } => {
            // Re-encode only because writing raw frames to disk is impractical.
            // This branch exists for verification, not for the real product.
            let (encoder, parser) = file_output_factories(codec, encoder);
            let enc =
                build_receive_element(diagnostic_role, "video-file-encoder", encoder, || {
                    Ok(gst::ElementFactory::make(encoder)
                        .property("bitrate", 25_000u32)
                        .build()?)
                })?;
            let parse2 =
                build_receive_element(diagnostic_role, "video-file-parser", parser, || {
                    Ok(gst::ElementFactory::make(parser).build()?)
                })?;
            let mux =
                build_receive_element(diagnostic_role, "video-file-muxer", "matroskamux", || {
                    Ok(gst::ElementFactory::make("matroskamux").build()?)
                })?;
            let sink =
                build_receive_element(diagnostic_role, "video-file-sink", "filesink", || {
                    Ok(gst::ElementFactory::make("filesink")
                        .property("location", path)
                        .build()?)
                })?;
            vec![enc, parse2, mux, sink]
        }
    };

    let mut all = vec![depay, parse];
    all.extend(live_queue);
    all.push(dec);
    all.extend(tail);

    attach_receive_elements(
        pipeline,
        pad,
        &all,
        diagnostic_role,
        "link-video-receive-elements",
        "link-incoming-video-rtp-pad",
        "remove-incoming-video-block-probe",
    )?;
    println!("[webrtc] receiving video");
    Ok(())
}

/// Attach the audio branch: depayload -> decode -> volume -> speakers.
///
/// The overlay's volume and mute state is applied here. A short poll is used
/// rather than a callback because the state is owned by the window thread and
/// changes only on user input; at 20 Hz the cost is unmeasurable.
pub(crate) fn build_audio_branch(
    pipeline: &gst::Pipeline,
    pad: &gst::Pad,
    overlay: Option<crate::overlay::SharedOverlay>,
    progress: Option<Arc<MediaProgress>>,
    playout: &Arc<LivePlayout>,
    diagnostic_role: &str,
) -> Result<Option<AudioControlWorker>> {
    let initial_volume = overlay
        .as_ref()
        .and_then(|overlay| overlay.lock().ok())
        .map(|state| if state.muted { 0.0 } else { state.volume })
        .unwrap_or(0.3);
    let depay =
        build_receive_element(diagnostic_role, "audio-depayloader", "rtpopusdepay", || {
            Ok(gst::ElementFactory::make("rtpopusdepay").build()?)
        })?;
    let dec = build_audio_decoder(diagnostic_role)?;
    let convert =
        build_receive_element(diagnostic_role, "audio-converter", "audioconvert", || {
            Ok(gst::ElementFactory::make("audioconvert").build()?)
        })?;
    let resample =
        build_receive_element(diagnostic_role, "audio-resampler", "audioresample", || {
            Ok(gst::ElementFactory::make("audioresample").build()?)
        })?;
    let volume = build_receive_element(diagnostic_role, "audio-volume", "volume", || {
        Ok(gst::ElementFactory::make("volume")
            .name("viewer-volume")
            .property("volume", initial_volume)
            .build()?)
    })?;
    let sink = build_audio_sink(diagnostic_role)?;
    playout.attach(&sink.element, true, diagnostic_role)?;
    // Without a queue the sink holds up the jitterbuffer, and how early packets
    // really arrive, which decides whether delay can be given back, is hidden.
    let queue = build_live_queue(diagnostic_role, "audio-playout-queue")?;
    playout.observe_arrival(&queue.element, &sink.element, true)?;

    if let Some(progress) = progress {
        let decoder_input = dec
            .element
            .static_pad("sink")
            .context("audio decoder has no sink pad")?;
        let decoder_output = dec
            .element
            .static_pad("src")
            .context("audio decoder has no src pad")?;
        crate::media_diagnostics::track_decode_timeline(
            &decoder_input,
            &decoder_output,
            diagnostic_role,
        );
        track_pad(
            &depay
                .element
                .static_pad("src")
                .context("audio depayloader has no src pad")?,
            MediaStage::AudioDepay,
            progress.clone(),
        );
        track_pad(&decoder_output, MediaStage::AudioDecoded, progress.clone());
        track_pad(
            &sink
                .element
                .static_pad("sink")
                .context("audio sink has no sink pad")?,
            MediaStage::AudioSinkInput,
            progress,
        );
    }

    let volume_control = volume.element.clone();
    let all = [depay, queue, dec, convert, resample, volume, sink];
    attach_receive_elements(
        pipeline,
        pad,
        &all,
        diagnostic_role,
        "link-audio-receive-elements",
        "link-incoming-audio-rtp-pad",
        "remove-incoming-audio-block-probe",
    )?;

    let worker = overlay.as_ref().and_then(|overlay| {
        match AudioControlWorker::spawn(volume_control, overlay, initial_volume, diagnostic_role) {
            Ok(worker) => Some(worker),
            Err(error) => {
                eprintln!("[{diagnostic_role}] audio controls disabled: {error}");
                None
            }
        }
    });
    println!("[webrtc] receiving audio");
    Ok(worker)
}

#[cfg(test)]
#[path = "receive_playout_tests.rs"]
mod playout_tests;

#[cfg(test)]
mod tests {
    use super::super::{build_video_payloader, rtp_caps};
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[test]
    fn live_video_does_not_present_a_frame_before_its_timestamp() {
        // The old sink presented immediately, even while the matching audio
        // was still scheduled in the sound device. Observe D3D presentation,
        // rather than a sink-input probe which runs before clock scheduling.
        gst::init().unwrap();
        let owner = crate::window::PlaybackWindow::spawn(
            "orange presentation timing test",
            crate::window::PlaybackProfile::FriendViewer { cascade: 0 },
        )
        .unwrap();
        let pipeline = gst::Pipeline::new();
        pipeline.use_clock(Some(&gst::SystemClock::obtain()));
        let source = gst::ElementFactory::make("appsrc")
            .property("is-live", true)
            .property_from_str("format", "time")
            .property(
                "caps",
                gst::Caps::builder("video/x-raw")
                    .field("format", "BGRA")
                    .field("width", 64i32)
                    .field("height", 64i32)
                    .field("framerate", gst::Fraction::new(30, 1))
                    .build(),
            )
            .build()
            .unwrap();
        let sink = build_video_sink("test").unwrap();
        sink.element.set_property("emit-present", true);
        sink.element.set_property("show-preroll-frame", false);
        attach_video_sink_to_playback(&sink, &owner.handle()).unwrap();
        pipeline.add_many([&source, &sink.element]).unwrap();
        source.link(&sink.element).unwrap();
        let (presented, received) = std::sync::mpsc::sync_channel(4);
        let weak = pipeline.downgrade();
        sink.element.connect("present", false, move |_| {
            if let Some(now) = weak
                .upgrade()
                .and_then(|pipeline| pipeline.current_running_time())
            {
                let _ = presented.try_send(now);
            }
            None
        });
        pipeline.set_state(gst::State::Playing).unwrap();
        let timestamp =
            pipeline.current_running_time().unwrap() + gst::ClockTime::from_mseconds(500);
        let mut buffer = gst::Buffer::with_size(64 * 64 * 4).unwrap();
        buffer.get_mut().unwrap().set_pts(timestamp);
        assert_eq!(
            source.emit_by_name::<gst::FlowReturn>("push-buffer", &[&buffer]),
            gst::FlowReturn::Ok
        );
        let presentation = received.recv_timeout(std::time::Duration::from_secs(2));
        pipeline.set_state(gst::State::Null).unwrap();
        let presentation = presentation.expect("video was never presented");
        assert!(
            presentation >= timestamp,
            "frame due at {timestamp} presented at {presentation}"
        );
    }

    #[test]
    #[ignore = "requires a visible Windows desktop and D3D11 hardware"]
    fn a_host_resize_reshapes_the_viewer_window_and_keeps_its_size() {
        // A host resizing the shared window left viewers with a squeezed
        // picture, and each new shape snapped the viewer's window back to its
        // opening size. Drive the real host encode chain into the real viewer.
        use crate::pipeline::{build_encode_chain, configure_capture_bin, CaptureSettings};
        use std::sync::Mutex;
        use std::time::{Duration, Instant};
        use windows::Win32::Foundation::{HWND, RECT};
        use windows::Win32::UI::WindowsAndMessaging::{
            GetClientRect, SetWindowPos, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOZORDER,
        };

        gst::init().unwrap();
        crate::window::set_dpi_aware();
        let owner = crate::window::PlaybackWindow::spawn(
            "orange reshape test",
            crate::window::PlaybackProfile::FriendViewer { cascade: 0 },
        )
        .unwrap();
        let playback = owner.handle();
        playback.reveal();
        let hwnd = HWND(playback.hwnd().unwrap() as *mut _);
        let pipeline = gst::Pipeline::new();
        struct Stop(gst::Pipeline);
        impl Drop for Stop {
            fn drop(&mut self) {
                let _ = self.0.set_state(gst::State::Null);
            }
        }
        let _stop = Stop(pipeline.clone());
        let playout = LivePlayout::new(&pipeline);
        let settings = CaptureSettings {
            scale: Some((1920, 1080)),
            automatic_bitrate: true,
            ..CaptureSettings::default()
        };
        let video = gst::parse::bin_from_description(
            &format!(
                "appsrc name=frames is-live=true format=time do-timestamp=true \
                 caps=\"video/x-raw,format=BGRA,width=1920,height=1080,framerate=60/1\" \
                 ! d3d11upload {} ! rtph265pay config-interval=-1 \
                 ! capsfilter caps=\"application/x-rtp,media=video,encoding-name=H265,payload=96,clock-rate=90000\"",
                build_encode_chain(&settings)
            ),
            true,
        )
        .unwrap();
        configure_capture_bin(&video, &settings).unwrap();
        pipeline.add(&video).unwrap();
        let video_pad = video.static_pad("src").unwrap();
        video_pad.set_active(true).unwrap();
        video_pad
            .store_sticky_event(&gst::event::StreamStart::new("reshape-test"))
            .unwrap();
        video_pad
            .store_sticky_event(&gst::event::Caps::new(&video_pad.query_caps(None)))
            .unwrap();
        build_receive_branch(
            &pipeline,
            &video_pad,
            ReceiveOutput::Window(playback.clone()),
            None,
            &playout,
            "reshape-test",
        )
        .unwrap();
        pipeline.set_state(gst::State::Playing).unwrap();

        let size = Arc::new(Mutex::new((1920u32, 1080u32)));
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let frames = video.by_name("frames").unwrap();
        let pusher = {
            let (size, stop) = (size.clone(), stop.clone());
            std::thread::spawn(move || {
                let mut current = (1920, 1080);
                while !stop.load(Ordering::Relaxed) {
                    let wanted = *size.lock().unwrap();
                    if wanted != current {
                        current = wanted;
                        frames.set_property(
                            "caps",
                            gst::Caps::builder("video/x-raw")
                                .field("format", "BGRA")
                                .field("width", current.0 as i32)
                                .field("height", current.1 as i32)
                                .field("framerate", gst::Fraction::new(60, 1))
                                .build(),
                        );
                    }
                    let frame =
                        gst::Buffer::with_size((current.0 * current.1 * 4) as usize).unwrap();
                    let _ = frames.emit_by_name::<gst::FlowReturn>("push-buffer", &[&frame]);
                    std::thread::sleep(Duration::from_millis(16));
                }
            })
        };
        let client = || {
            let mut rect = RECT::default();
            // SAFETY: the owner keeps the HWND alive; the pointer is local.
            unsafe { GetClientRect(hwnd, &mut rect) }.unwrap();
            (rect.right, rect.bottom)
        };
        let wait_for_shape = |display: (u32, u32)| {
            let deadline = Instant::now() + Duration::from_secs(5);
            loop {
                let shown = playback.overlay().lock().unwrap().display_size();
                let (width, height) = client();
                let aspect = width as f64 / height as f64;
                let expected = display.0 as f64 / display.1 as f64;
                if shown == display && (aspect - expected).abs() < 0.01 {
                    return (width, height);
                }
                assert!(
                    Instant::now() < deadline,
                    "wanted {display:?}; overlay {shown:?}, window {width}x{height}"
                );
                std::thread::sleep(Duration::from_millis(20));
            }
        };

        wait_for_shape((1920, 1080));
        // The first shape is posted to the window thread; let it land before
        // choosing a size of our own, or it lands afterwards and replaces it.
        std::thread::sleep(Duration::from_millis(250));
        // The viewer chooses a larger window; a reshape must keep that size.
        // SAFETY: as above; programmatic sizing bypasses the drag constraint.
        unsafe {
            SetWindowPos(
                hwnd,
                None,
                0,
                0,
                1600,
                900,
                SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE,
            )
        }
        .unwrap();
        let chosen = client();
        for (source, display) in [
            ((1000, 800), (1000, 800)),
            ((2560, 1080), (1920, 810)),
            ((1920, 1080), (1920, 1080)),
        ] {
            *size.lock().unwrap() = source;
            let (width, height) = wait_for_shape(display);
            let area = f64::from(width * height) / f64::from(chosen.0 * chosen.1);
            assert!(
                (area - 1.0).abs() < 0.02,
                "{width}x{height} after {chosen:?}"
            );
        }
        let (width, height) = client();
        assert!(
            (width - chosen.0).abs() <= 2 && (height - chosen.1).abs() <= 2,
            "the viewer's window drifted from {chosen:?} to {width}x{height}"
        );
        stop.store(true, Ordering::Relaxed);
        pusher.join().unwrap();
    }

    #[test]
    fn rtp_caps_advertise_the_configured_frame_rate() {
        gst::init().unwrap();
        let caps = rtp_caps(Codec::H264, 120);

        assert_eq!(
            caps.structure(0)
                .unwrap()
                .get::<String>("a-framerate")
                .unwrap(),
            "120"
        );
        assert_eq!(frame_rate_from_rtp_caps(&caps), Some(120));
    }

    #[test]
    fn h264_transport_resends_headers_and_recovers_after_loss() {
        gst::init().unwrap();
        let caps = rtp_caps(Codec::H264, 60);
        let pay = build_video_payloader(Codec::H264).unwrap();
        let depay = build_video_depayloader(Codec::H264, "test").unwrap();

        assert_eq!(
            caps.structure(0)
                .unwrap()
                .get::<String>("encoding-name")
                .unwrap(),
            "H264"
        );
        assert_eq!(pay.property::<i32>("config-interval"), -1);
        assert!(depay.element.property::<bool>("request-keyframe"));
        assert!(depay.element.property::<bool>("wait-for-keyframe"));
        assert_eq!(Codec::from_rtp_encoding("H264"), Some(Codec::H264));
    }

    #[test]
    fn h264_file_output_does_not_require_av1_encoding() {
        assert_eq!(
            file_output_factories(Codec::H264, None),
            ("mfh264enc", "h264parse")
        );
    }

    #[test]
    fn h265_file_output_uses_cross_vendor_media_foundation() {
        assert_eq!(
            file_output_factories(Codec::H265, None),
            ("mfh265enc", "h265parse")
        );
    }

    #[test]
    fn loopback_file_output_reuses_the_selected_capture_encoder() {
        assert_eq!(
            file_output_factories(Codec::H265, Some("nvd3d11h265enc")),
            ("nvd3d11h265enc", "h265parse")
        );
    }

    #[test]
    fn opus_decoder_conceals_loss_without_fec_lookahead() {
        gst::init().unwrap();
        let decoder = build_audio_decoder("test").unwrap();

        assert!(decoder.element.property::<bool>("plc"));
        assert!(!decoder.element.property::<bool>("use-inband-fec"));
    }

    #[test]
    fn software_decoder_can_be_selected_for_diagnostic_comparison() {
        assert_eq!(av1_decoder_factory(Some("software"), false), "dav1ddec");
        assert_eq!(av1_decoder_factory(Some("software"), true), "d3d11av1dec");
        assert_eq!(av1_decoder_factory(Some("hardware"), false), "d3d11av1dec");
        assert_eq!(
            av1_decoder_factory(Some("unexpected"), false),
            "d3d11av1dec"
        );
        assert_eq!(av1_decoder_factory(None, false), "d3d11av1dec");
    }

    #[test]
    fn av1_decoder_rejects_corrupt_output_and_requests_recovery() {
        gst::init().unwrap();
        let decoder = build_av1_decoder(Some("software"), false, "test").unwrap();

        assert!(decoder
            .element
            .property::<bool>("automatic-request-sync-points"));
        assert!(decoder.element.property::<bool>("discard-corrupted-frames"));
    }

    #[test]
    fn av1_depayloader_requests_and_waits_for_recovery_keyframes() {
        gst::init().unwrap();
        let depay = build_av1_depayloader("test").unwrap();

        assert!(depay.element.property::<bool>("request-keyframe"));
        assert!(depay.element.property::<bool>("wait-for-keyframe"));
    }

    #[test]
    fn playout_queue_bounds_compressed_media_while_waiting_for_audio() {
        gst::init().unwrap();
        let queue = build_live_queue("test", "video-playout-queue").unwrap();

        assert_eq!(queue.element.property::<u32>("max-size-buffers"), 0);
        assert_eq!(queue.element.property::<u32>("max-size-bytes"), 16_000_000);
        assert_eq!(
            queue.element.property::<u64>("max-size-time"),
            1_500_000_000
        );
    }

    #[test]
    fn live_sinks_do_not_wait_for_preroll() {
        gst::init().unwrap();
        let video = build_video_sink("test").unwrap();
        let audio = build_audio_sink("test").unwrap();

        assert!(!video.element.property::<bool>("async"));
        assert!(video.element.property::<bool>("sync"));
        assert!(!audio.element.property::<bool>("async"));
        assert!(audio.element.property::<bool>("sync"));
        assert_eq!(audio.element.property::<i64>("buffer-time"), 40_000);
        assert_eq!(audio.element.property::<i64>("latency-time"), 10_000);
    }

    #[test]
    fn first_buffer_notification_is_one_shot_and_does_not_consume_media() {
        gst::init().unwrap();
        let src = gst::Pad::builder(gst::PadDirection::Src)
            .name("src")
            .build();
        let received = Arc::new(AtomicUsize::new(0));
        let received_in_sink = received.clone();
        let sink = gst::Pad::builder(gst::PadDirection::Sink)
            .name("sink")
            .chain_function(move |_, _, _| {
                received_in_sink.fetch_add(1, Ordering::SeqCst);
                Ok(gst::FlowSuccess::Ok)
            })
            .build();
        src.link(&sink).unwrap();
        sink.set_active(true).unwrap();
        src.set_active(true).unwrap();
        let notifications = Arc::new(AtomicUsize::new(0));
        let notifications_in_probe = notifications.clone();
        notify_on_first_buffer(&src, move || {
            notifications_in_probe.fetch_add(1, Ordering::SeqCst);
        })
        .unwrap();

        assert!(src.push_event(gst::event::StreamStart::new("first-frame-test")));
        let segment = gst::FormattedSegment::<gst::ClockTime>::new();
        assert!(src.push_event(gst::event::Segment::new(segment.as_ref())));
        src.push(gst::Buffer::new()).unwrap();
        src.push(gst::Buffer::new()).unwrap();

        assert_eq!(notifications.load(Ordering::SeqCst), 1);
        assert_eq!(received.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn attaching_d3d11_sink_and_finishing_connection_reuses_the_hwnd() {
        gst::init().unwrap();
        let owner = crate::window::PlaybackWindow::spawn(
            "orange sink attachment test",
            crate::window::PlaybackProfile::FriendViewer { cascade: 0 },
        )
        .unwrap();
        let playback = owner.handle();
        playback.begin_connection();
        let original = playback.hwnd().expect("window did not publish its HWND");
        let sink = build_video_sink("test").unwrap();

        attach_video_sink_to_playback(&sink, &playback).unwrap();
        playback.connection_event(crate::connection::ConnectionEvent::FirstVideoFrame);

        assert_eq!(playback.hwnd(), Some(original));
        assert_eq!(
            playback.connection_stage(),
            Some(crate::connection::ConnectionStage::Connected)
        );
        drop(sink);
        drop(owner);
    }
}
