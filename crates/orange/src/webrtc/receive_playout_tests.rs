//! Hardware acceptance: observe a decoded video marker and capture the actual
//! sound-device output. Sink-input PTS and BaseSink rendered counts cannot
//! detect the silent late-sample path that motivated this regression test.

use super::*;
use std::sync::{
    atomic::{AtomicBool, AtomicU64, Ordering},
    mpsc,
};
use std::time::Duration;

struct StopPipeline(gst::Pipeline);
impl Drop for StopPipeline {
    fn drop(&mut self) {
        let _ = self.0.set_state(gst::State::Null);
    }
}

#[test]
#[ignore = "requires Windows audio loopback and a D3D11 hardware encoder; plays two quiet markers"]
fn delayed_audio_is_audible_and_matches_the_presented_video_marker() {
    // Both sinks sync=false makes the picture about 500ms early. Restoring
    // audio sync alone makes the sound disappear. The test must reject both.
    gst::init().unwrap();
    for fps in [60, 120] {
        delayed_marker_at_frame_rate(fps);
    }
}

fn delayed_marker_at_frame_rate(fps: u32) {
    let owner = crate::window::PlaybackWindow::spawn(
        "orange A/V timing acceptance",
        crate::window::PlaybackProfile::FriendViewer { cascade: 0 },
    )
    .unwrap();
    let pipeline = gst::Pipeline::new();
    let _stop = StopPipeline(pipeline.clone());
    let playout = LivePlayout::new(&pipeline);
    let video = gst::parse::bin_from_description(
        &format!("videotestsrc name=marker-video is-live=true num-buffers={} pattern=black \
         ! video/x-raw,format=BGRA,width=320,height=180,framerate={fps}/1 \
         ! d3d11upload ! d3d11convert \
         ! video/x-raw(memory:D3D11Memory),format=NV12 \
         ! mfh264enc bitrate=2000 low-latency=true ! h264parse \
         ! rtph264pay config-interval=-1 \
         ! capsfilter caps=\"application/x-rtp,media=video,encoding-name=H264,payload=96,clock-rate=90000\"", fps * 3), true,
    ).unwrap();
    let audio = gst::parse::bin_from_description(
        "appsrc name=marker-audio is-live=true format=time \
         caps=audio/x-raw,format=F32LE,layout=interleaved,rate=48000,channels=2 \
         ! audioconvert ! opusenc frame-size=10 ! rtpopuspay pt=111 \
         ! identity sync=true ts-offset=500000000",
        true,
    )
    .unwrap();
    pipeline.add_many([&video, &audio]).unwrap();
    let video_pad = video.static_pad("src").unwrap();
    video_pad.set_active(true).unwrap();
    video_pad
        .store_sticky_event(&gst::event::StreamStart::new("av-test"))
        .unwrap();
    video_pad
        .store_sticky_event(&gst::event::Caps::new(&video_pad.query_caps(None)))
        .unwrap();
    build_receive_branch(
        &pipeline,
        &video.static_pad("src").unwrap(),
        ReceiveOutput::Window(owner.handle()),
        None,
        &playout,
        "av-test",
    )
    .unwrap();
    build_audio_branch(
        &pipeline,
        &audio.static_pad("src").unwrap(),
        None,
        None,
        &playout,
        "av-test",
    )
    .unwrap();

    let video_sink = pipeline
        .children()
        .into_iter()
        .find(|element| {
            element
                .factory()
                .is_some_and(|factory| factory.name() == "d3d11videosink")
        })
        .unwrap();
    video_sink.set_property("emit-present", true);
    let marker_pts = Arc::new(AtomicU64::new(u64::MAX));
    let pts_for_source = marker_pts.clone();
    video
        .by_name("marker-video")
        .unwrap()
        .static_pad("src")
        .unwrap()
        .add_probe(gst::PadProbeType::BUFFER, move |_, info| {
            if let Some(gst::PadProbeData::Buffer(buffer)) = &mut info.data {
                if let Some(pts) = buffer.pts().filter(|pts| pts.mseconds() >= 900) {
                    if pts_for_source
                        .compare_exchange(
                            u64::MAX,
                            pts.nseconds(),
                            Ordering::SeqCst,
                            Ordering::SeqCst,
                        )
                        .is_ok()
                    {
                        buffer
                            .make_mut()
                            .map_writable()
                            .unwrap()
                            .as_mut_slice()
                            .fill(255);
                    }
                }
            }
            gst::PadProbeReturn::Ok
        });
    let (presented, presentation) = mpsc::sync_channel(1);
    let (finished, steady_playback) = mpsc::sync_channel(1);
    let rendered_pts = Arc::new(std::sync::Mutex::new(Vec::new()));
    let pts_for_sink = rendered_pts.clone();
    let seen = AtomicBool::new(false);
    let weak = pipeline.downgrade();
    video_sink.connect("present", false, move |values| {
        let sink = values[0].get::<gst::Element>().unwrap();
        if let Some(sample) = sink.property::<Option<gst::Sample>>("last-sample") {
            if let Some(pts) = sample
                .buffer()
                .and_then(|buffer| buffer.pts())
                .and_then(|pts| {
                    sample
                        .segment()?
                        .downcast_ref::<gst::ClockTime>()?
                        .to_running_time(pts)
                })
            {
                pts_for_sink.lock().unwrap().push(pts.mseconds());
                if pts.mseconds() >= 1_800 {
                    let _ = finished.try_send(());
                }
                let marker = marker_pts.load(Ordering::SeqCst);
                if pts.nseconds().abs_diff(marker) < 1_000_000 && !seen.swap(true, Ordering::SeqCst)
                {
                    if let Some(now) = weak
                        .upgrade()
                        .and_then(|pipeline| pipeline.current_running_time())
                    {
                        let _ = presented.try_send(now);
                    }
                }
            }
        }
        None
    });

    let capture = gst::parse::launch(&format!(
        "wasapi2src loopback=true loopback-mode=include-process-tree loopback-target-pid={} \
         ! audioconvert ! audio/x-raw,format=F32LE,rate=48000,channels=2 \
         ! appsink name=heard emit-signals=true sync=false",
        std::process::id(),
    ))
    .unwrap()
    .downcast::<gst::Pipeline>()
    .unwrap();
    let _stop_capture = StopPipeline(capture.clone());
    let (heard, audible) = mpsc::sync_channel(1);
    let capture_stats = Arc::new(std::sync::Mutex::new((0usize, 0.0f32)));
    let stats_for_capture = capture_stats.clone();
    let heard_once = AtomicBool::new(false);
    let weak = pipeline.downgrade();
    capture
        .by_name("heard")
        .unwrap()
        .connect("new-sample", false, move |values| {
            let sink = values[0].get::<gst::Element>().unwrap();
            let sample = sink.emit_by_name::<gst::Sample>("pull-sample", &[]);
            let map = sample.buffer().unwrap().map_readable().unwrap();
            let peak = map
                .as_slice()
                .as_chunks::<4>()
                .0
                .iter()
                .map(|bytes| f32::from_le_bytes(*bytes).abs())
                .fold(0.0f32, f32::max);
            {
                let mut stats = stats_for_capture.lock().unwrap();
                stats.0 += 1;
                stats.1 = stats.1.max(peak);
            }
            let nonzero = peak > 0.001;
            if nonzero {
                if let Some(now) = weak
                    .upgrade()
                    .and_then(|pipeline| pipeline.current_running_time())
                {
                    if !heard_once.swap(true, Ordering::SeqCst) {
                        let _ = heard.try_send(now);
                    }
                }
            }
            Some(gst::FlowReturn::Ok.to_value())
        });

    // Use the same dynamic latency recalculation as host/watch. Identity's
    // artificial transport delay deliberately isn't advertised as latency.
    let weak = pipeline.downgrade();
    pipeline.bus().unwrap().set_sync_handler(move |_, message| {
        if matches!(message.view(), gst::MessageView::Latency(_)) {
            if let Some(pipeline) = weak.upgrade() {
                pipeline.call_async(|pipeline| {
                    let _ = pipeline.recalculate_latency();
                });
            }
        }
        gst::BusSyncReply::Pass
    });
    capture.set_state(gst::State::Playing).unwrap();
    pipeline.set_state(gst::State::Playing).unwrap();
    let source = audio.by_name("marker-audio").unwrap();
    for packet in 0..200u64 {
        let mut buffer = gst::Buffer::with_size(480 * 2 * 4).unwrap();
        let writable = buffer.get_mut().unwrap();
        writable.set_pts(gst::ClockTime::from_mseconds(packet * 10));
        writable.set_duration(gst::ClockTime::from_mseconds(10));
        let mut map = writable.map_writable().unwrap();
        for (index, bytes) in map
            .as_mut_slice()
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .enumerate()
        {
            let sample = if (90..95).contains(&packet) {
                let phase =
                    (packet * 480 + index as u64 / 2) as f32 * 440.0 * std::f32::consts::TAU
                        / 48_000.0;
                phase.sin() * 0.03
            } else {
                0.0
            };
            *bytes = sample.to_le_bytes();
        }
        drop(map);
        assert_eq!(
            source.emit_by_name::<gst::FlowReturn>("push-buffer", &[&buffer]),
            gst::FlowReturn::Ok
        );
    }
    assert_eq!(
        source.emit_by_name::<gst::FlowReturn>("end-of-stream", &[]),
        gst::FlowReturn::Ok
    );
    let heard = audible.recv_timeout(Duration::from_secs(4));
    let shown = presentation.recv_timeout(Duration::from_secs(1));
    let offset_at_marker = video_sink.property::<i64>("ts-offset");
    let continued = steady_playback.recv_timeout(Duration::from_secs(2));
    for message in capture.bus().unwrap().iter() {
        if let gst::MessageView::Error(error) = message.view() {
            panic!(
                "output capture failed: {} ({:?})",
                error.error(),
                error.debug()
            );
        }
    }
    for message in pipeline.bus().unwrap().iter() {
        if let gst::MessageView::Error(error) = message.view() {
            panic!("playback failed: {} ({:?})", error.error(), error.debug());
        }
    }
    let heard = heard.expect("the sound device never played the audio marker");
    let shown = shown.expect("the decoded video marker was never presented");
    continued.expect("video stopped after synchronizing with audio");
    let steady_frames = rendered_pts
        .lock()
        .unwrap()
        .iter()
        .filter(|pts| (900..1_800).contains(*pts))
        .count();
    assert!(
        steady_frames >= (fps * 9 / 10 - 4) as usize,
        "only {steady_frames} frames presented in 900ms after recovery"
    );
    let offset_ms = heard.mseconds() as i64 - shown.mseconds() as i64;
    eprintln!("actual loopback audio={heard}, D3D video={shown}, difference={offset_ms}ms");
    let final_offset = video_sink.property::<i64>("ts-offset");
    assert!(
        final_offset - offset_at_marker < 100_000_000,
        "{fps}fps made the playout delay keep growing"
    );
    eprintln!(
        "steady frames={steady_frames}, captured buffers/peak={:?}",
        capture_stats.lock().unwrap()
    );
    assert!(
        offset_ms.abs() <= 100,
        "audio/video marker separation was {offset_ms}ms"
    );
}

#[test]
#[ignore = "requires Windows audio loopback and a D3D11 hardware encoder; plays a very quiet tone for 40 seconds"]
fn delay_from_a_stall_is_given_back_in_sync_without_clicks_or_gaps() {
    // Every stall used to add delay for the rest of the session. Taking it back
    // must not be heard or seen: listen to the device while it happens.
    const STALL: std::ops::Range<u64> = 4_000..4_500;
    // The silence outlasts any delay, so what follows it is the marker.
    const TONE_ENDS_MS: u64 = 38_500;
    const MARKER_MS: u64 = 40_000;
    gst::init().unwrap();
    let owner = crate::window::PlaybackWindow::spawn(
        "orange stall recovery acceptance",
        crate::window::PlaybackProfile::FriendViewer { cascade: 0 },
    )
    .unwrap();
    let pipeline = gst::Pipeline::new();
    let _stop = StopPipeline(pipeline.clone());
    let playout = LivePlayout::new(&pipeline);
    let link = "queue name=link max-size-buffers=0 max-size-bytes=0 max-size-time=0";
    let video = gst::parse::bin_from_description(
        &format!("videotestsrc name=marker-video is-live=true pattern=black \
         ! video/x-raw,format=BGRA,width=320,height=180,framerate=60/1 \
         ! d3d11upload ! d3d11convert ! video/x-raw(memory:D3D11Memory),format=NV12 \
         ! mfh264enc bitrate=2000 low-latency=true ! h264parse ! rtph264pay config-interval=-1 ! {link} \
         ! capsfilter caps=\"application/x-rtp,media=video,encoding-name=H264,payload=96,clock-rate=90000\""), true,
    ).unwrap();
    let audio = gst::parse::bin_from_description(
        &format!(
            "audiotestsrc name=tone is-live=true samplesperbuffer=480 freq=440 volume=0.006 \
             ! audio/x-raw,format=F32LE,rate=48000,channels=2 ! audioconvert \
             ! opusenc frame-size=10 ! rtpopuspay pt=111 ! {link}"
        ),
        true,
    )
    .unwrap();
    pipeline.add_many([&video, &audio]).unwrap();
    for sender in [&video, &audio] {
        // Everything sent during the stall arrives together at its end.
        let clock = pipeline.downgrade();
        sender
            .by_name("link")
            .unwrap()
            .static_pad("src")
            .unwrap()
            .add_probe(gst::PadProbeType::BUFFER, move |_, _| {
                while clock
                    .upgrade()
                    .and_then(|pipeline| pipeline.current_running_time())
                    .is_some_and(|now| STALL.contains(&now.mseconds()))
                {
                    std::thread::sleep(Duration::from_millis(1));
                }
                gst::PadProbeReturn::Ok
            });
    }
    video
        .by_name("marker-video")
        .unwrap()
        .static_pad("src")
        .unwrap()
        .add_probe(gst::PadProbeType::BUFFER, |_, info| {
            if let Some(gst::PadProbeData::Buffer(buffer)) = &mut info.data {
                if buffer.pts().is_some_and(|pts| pts.mseconds() >= MARKER_MS) {
                    let buffer = buffer.make_mut();
                    buffer.map_writable().unwrap().as_mut_slice().fill(255);
                }
            }
            gst::PadProbeReturn::Ok
        });
    audio
        .by_name("tone")
        .unwrap()
        .static_pad("src")
        .unwrap()
        .add_probe(gst::PadProbeType::BUFFER, |_, info| {
            if let Some(gst::PadProbeData::Buffer(buffer)) = &mut info.data {
                if buffer
                    .pts()
                    .is_some_and(|pts| (TONE_ENDS_MS..MARKER_MS).contains(&pts.mseconds()))
                {
                    let buffer = buffer.make_mut();
                    buffer.map_writable().unwrap().as_mut_slice().fill(0);
                }
            }
            gst::PadProbeReturn::Ok
        });
    let video_pad = video.static_pad("src").unwrap();
    video_pad.set_active(true).unwrap();
    video_pad
        .store_sticky_event(&gst::event::StreamStart::new("stall-test"))
        .unwrap();
    video_pad
        .store_sticky_event(&gst::event::Caps::new(&video_pad.query_caps(None)))
        .unwrap();
    build_receive_branch(
        &pipeline,
        &video_pad,
        ReceiveOutput::Window(owner.handle()),
        None,
        &playout,
        "stall-test",
    )
    .unwrap();
    build_audio_branch(
        &pipeline,
        &audio.static_pad("src").unwrap(),
        None,
        None,
        &playout,
        "stall-test",
    )
    .unwrap();

    let video_sink = pipeline
        .children()
        .into_iter()
        .find(|element| {
            element
                .factory()
                .is_some_and(|factory| factory.name() == "d3d11videosink")
        })
        .unwrap();
    video_sink.set_property("emit-present", true);
    let presents = Arc::new(std::sync::Mutex::new((Vec::new(), None)));
    let presents_seen = presents.clone();
    let weak = pipeline.downgrade();
    video_sink.connect("present", false, move |values| {
        let now = weak.upgrade()?.current_running_time()?.mseconds();
        let mut presents = presents_seen.lock().unwrap();
        presents.0.push(now);
        if presents.1.is_none() && now >= MARKER_MS {
            let sink = values[0].get::<gst::Element>().unwrap();
            let sample = sink.property::<Option<gst::Sample>>("last-sample")?;
            let info = gstreamer_video::VideoInfo::from_caps(sample.caps()?).ok()?;
            let frame =
                gstreamer_video::VideoFrameRef::from_buffer_ref_readable(sample.buffer()?, &info)
                    .ok()?;
            if frame.plane_data(0).ok()?[..64]
                .iter()
                .all(|luma| *luma > 200)
            {
                presents.1 = Some(now);
            }
        }
        None
    });

    let capture = gst::parse::launch(&format!(
        "wasapi2src loopback=true loopback-mode=include-process-tree loopback-target-pid={} \
         ! audioconvert ! audio/x-raw,format=F32LE,rate=48000,channels=2 \
         ! appsink name=heard emit-signals=true sync=false",
        std::process::id(),
    ))
    .unwrap()
    .downcast::<gst::Pipeline>()
    .unwrap();
    let _stop_capture = StopPipeline(capture.clone());
    // Each captured buffer's end time with its left channel.
    let heard = Arc::new(std::sync::Mutex::new(Vec::<(u64, Vec<f32>)>::new()));
    let heard_in_callback = heard.clone();
    let weak = pipeline.downgrade();
    capture
        .by_name("heard")
        .unwrap()
        .connect("new-sample", false, move |values| {
            let sink = values[0].get::<gst::Element>().unwrap();
            let sample = sink.emit_by_name::<gst::Sample>("pull-sample", &[]);
            let map = sample.buffer().unwrap().map_readable().unwrap();
            let left = map
                .as_slice()
                .as_chunks::<8>()
                .0
                .iter()
                .map(|frame| f32::from_le_bytes([frame[0], frame[1], frame[2], frame[3]]))
                .collect();
            if let Some(now) = weak
                .upgrade()
                .and_then(|pipeline| pipeline.current_running_time())
            {
                heard_in_callback
                    .lock()
                    .unwrap()
                    .push((now.mseconds(), left));
            }
            Some(gst::FlowReturn::Ok.to_value())
        });
    let weak = pipeline.downgrade();
    pipeline.bus().unwrap().set_sync_handler(move |_, message| {
        if matches!(message.view(), gst::MessageView::Latency(_)) {
            if let Some(pipeline) = weak.upgrade() {
                pipeline.call_async(|pipeline| {
                    let _ = pipeline.recalculate_latency();
                });
            }
        }
        gst::BusSyncReply::Pass
    });
    capture.set_state(gst::State::Playing).unwrap();
    pipeline.set_state(gst::State::Playing).unwrap();

    let mut delay = Vec::new();
    while pipeline
        .current_running_time()
        .is_none_or(|now| now.mseconds() < MARKER_MS + 1_500)
    {
        std::thread::sleep(Duration::from_millis(500));
        if let Some(now) = pipeline.current_running_time() {
            delay.push((
                now.mseconds(),
                video_sink.property::<i64>("ts-offset") / 1_000_000,
            ));
        }
    }
    for pipeline in [&capture, &pipeline] {
        for message in pipeline.bus().unwrap().iter() {
            if let gst::MessageView::Error(error) = message.view() {
                panic!("{} ({:?})", error.error(), error.debug());
            }
        }
    }
    let at = |ms: u64| delay.iter().find(|(now, _)| *now >= ms).unwrap().1;
    let (before, stalled, recovered) = (at(3_000), at(6_000), at(MARKER_MS));
    let seconds: Vec<_> = delay.iter().step_by(6).map(|(_, delay)| *delay).collect();
    eprintln!("delay ms: before {before}, after the stall {stalled}, at the end {recovered}; every 3 s: {seconds:?}");

    let heard = heard.lock().unwrap();
    let steady: Vec<f32> = heard
        .iter()
        .filter(|(at, _)| (7_000..TONE_ENDS_MS - 500).contains(at))
        .flat_map(|(_, left)| left.iter().copied())
        .collect();
    let peak = steady
        .iter()
        .fold(0.0f32, |peak, value| peak.max(value.abs()));
    let steepest = peak * 440.0 * std::f32::consts::TAU / 48_000.0;
    let step = steady
        .windows(2)
        .map(|pair| (pair[1] - pair[0]).abs())
        .fold(0.0, f32::max);
    let quietest = steady
        .as_chunks::<240>()
        .0
        .iter()
        .map(|part| {
            part.iter()
                .fold(0.0f32, |peak, value| peak.max(value.abs()))
        })
        .fold(f32::MAX, f32::min);
    let heard_marker = heard
        .iter()
        .find(|(at, left)| *at >= MARKER_MS && left.iter().any(|value| value.abs() > peak * 0.5))
        .expect("the closing tone was never played")
        .0;
    let presents = presents.lock().unwrap();
    let shown_marker = presents.1.expect("the closing frame was never shown");
    let shown: Vec<_> = presents
        .0
        .iter()
        .filter(|at| (7_000..MARKER_MS).contains(*at))
        .collect();
    let longest = shown
        .windows(2)
        .map(|pair| pair[1] - pair[0])
        .max()
        .unwrap();
    let rate = shown.len() as f64 / ((MARKER_MS - 7_000) as f64 / 1_000.0);
    eprintln!(
        "sound: steepest step {:.2} times the tone's own, quietest 5 ms {:.0}% of peak; picture: {rate:.1} fps, longest gap {longest} ms; sound minus picture {} ms",
        step / steepest,
        100.0 * quietest / peak,
        heard_marker as i64 - shown_marker as i64
    );

    assert!(stalled > before + 300, "the stall was not absorbed");
    assert!(recovered < before + 60, "{recovered} ms of delay remained");
    assert!(step < steepest * 2.0, "a click was played");
    assert!(quietest > peak * 0.5, "the sound dropped out");
    assert!(rate > 58.0 && longest < 100, "the picture was not smooth");
    assert!(heard_marker.abs_diff(shown_marker) <= 100);
}
