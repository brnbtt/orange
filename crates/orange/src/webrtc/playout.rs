//! Keep both live outputs on one clock, including recovery from late RTP time.
//!
//! A late stream delays both outputs together. `recovery` decides when that
//! delay is no longer needed, and it is then taken back a little at a time.

mod recovery;

use recovery::{Layout, Recovery, Sample};

use anyhow::{Context, Result};
use gstreamer as gst;
use gstreamer_base::{prelude::*, BaseSink};
use std::sync::{Arc, Mutex};

// A late stream gets room for the two WASAPI periods plus scheduling jitter.
// Do not chase each frame's jitter, or the correction would grow continuously.
const MIN_LEAD_NS: i128 = 20_000_000;
const RECOVERY_LEAD_NS: i128 = 60_000_000;
pub(super) const MAX_CORRECTION_NS: u64 = 1_000_000_000;

#[derive(Default)]
struct State {
    sinks: Vec<gst::glib::WeakRef<BaseSink>>,
    offset: i64,
    resync_audio: bool,
    expired_since: [Option<gst::ClockTime>; 2],
    recovery: Recovery,
    newest_audio: Option<gst::ClockTime>,
    audio_seen: Option<i64>,
    /// Time removed from the previous audio buffer. The offset follows on the
    /// next one, which then starts exactly where the shorter buffer ended.
    owed: i64,
    /// How much sooner playback may finish by now without sounding hurried.
    allowance: i64,
    video_stepped: Option<i64>,
}

/// Audio cuts are at most this long; see `recovery::shorten`.
const LONGEST_CUT: i64 = 5_000_000;
/// After waiting this many cuts for a good place, take the best there is.
const CUTS_WAITED: i64 = 4;
/// Without a sound for this long, the picture sets the pace alone.
const AUDIO_ABSENT: i64 = 1_000_000_000;

impl State {
    fn set_offset(&mut self, offset: i64) {
        self.offset = offset;
        for output in self.sinks.iter().filter_map(|sink| sink.upgrade()) {
            output.set_ts_offset(offset);
        }
    }

    fn lower(&mut self, by: i64, now: i64) {
        self.set_offset(self.offset - by);
        self.recovery.lowered(now);
    }

    /// The delay nothing recent needed, reporting when that starts and stops.
    fn spare(&mut self, now: i64, role: &str) -> i64 {
        let before = self.recovery.lowering();
        let spare = self.recovery.spare(now, self.offset);
        if self.recovery.lowering() != before {
            crate::media_diagnostics::emit_diagnostic(
                "playout-recovery",
                role,
                serde_json::json!({
                    "lowering": !before,
                    "offset_ms": self.offset / 1_000_000,
                    "spare_ms": spare / 1_000_000,
                }),
            );
        }
        spare
    }

    /// Give back spare delay through this audio buffer, which plays about two
    /// percent sooner than it would have.
    fn hurry_audio(&mut self, pad: &gst::Pad, buffer: &mut gst::Buffer, now: i64, role: &str) {
        if self.spare(now, role) < LONGEST_CUT {
            self.allowance = 0;
            return;
        }
        let Some(layout) = pad.current_caps().and_then(|caps| audio_layout(&caps)) else {
            return;
        };
        let nanoseconds = |frames: usize| (frames as i64 * 1_000_000_000) / layout.rate as i64;
        let frames = buffer.size() / layout.frame();
        self.allowance += recovery::allowance(nanoseconds(frames));
        if self.allowance < LONGEST_CUT {
            return;
        }
        let force = self.allowance >= LONGEST_CUT * CUTS_WAITED;
        let Some((shorter, gone)) = buffer
            .map_readable()
            .ok()
            .and_then(|map| recovery::shorten(&map, layout, force))
        else {
            return;
        };
        let mut shorter = gst::Buffer::from_mut_slice(shorter);
        {
            let shorter = shorter.get_mut().expect("a new buffer is writable");
            shorter.set_pts(buffer.pts());
            shorter.set_duration(gst::ClockTime::from_nseconds(
                nanoseconds(frames - gone) as u64
            ));
            shorter.set_flags(buffer.flags());
        }
        *buffer = shorter;
        self.owed = nanoseconds(gone);
        self.allowance = (self.allowance - self.owed).max(0);
    }

    /// The same for a stream with no sound to shorten.
    fn hurry_video(&mut self, now: i64, role: &str) {
        let elapsed = now - self.video_stepped.replace(now).unwrap_or(now);
        if self
            .audio_seen
            .is_some_and(|seen| now - seen < AUDIO_ABSENT)
        {
            return;
        }
        let step = recovery::allowance(elapsed.clamp(0, 100_000_000)).min(self.spare(now, role));
        if step > 0 {
            self.lower(step, now);
        }
    }
}

fn audio_layout(caps: &gst::CapsRef) -> Option<Layout> {
    let format = caps.structure(0)?;
    if format.get::<&str>("layout").ok()? != "interleaved" {
        return None;
    }
    Some(Layout {
        sample: match format.get::<&str>("format").ok()? {
            "F32LE" => Sample::F32,
            "S16LE" => Sample::I16,
            "S32LE" => Sample::I32,
            _ => return None,
        },
        channels: usize::try_from(format.get::<i32>("channels").ok()?).ok()?,
        rate: usize::try_from(format.get::<i32>("rate").ok()?).ok()?,
    })
}

fn running_time(pad: &gst::Pad, buffer: &gst::BufferRef) -> Option<gst::ClockTime> {
    pad.sticky_event::<gst::event::Segment>(0)?
        .segment()
        .downcast_ref::<gst::ClockTime>()?
        .to_running_time(buffer.pts()?)
}

#[derive(Default)]
pub(crate) struct LivePlayout(Mutex<State>);

impl LivePlayout {
    pub(crate) fn new(pipeline: &gst::Pipeline) -> Arc<Self> {
        // Audio is optional and attached after Playing. It must not become a
        // new clock origin, or wait for its own stopped ringbuffer at startup.
        pipeline.use_clock(Some(&gst::SystemClock::obtain()));
        Arc::new(Self::default())
    }

    pub(super) fn attach(
        self: &Arc<Self>,
        element: &gst::Element,
        audio: bool,
        role: &str,
    ) -> Result<()> {
        let sink = element
            .dynamic_cast_ref::<BaseSink>()
            .context("playback output is not a clocked sink")?;
        {
            let mut state = self.0.lock().unwrap_or_else(|error| error.into_inner());
            sink.set_ts_offset(state.offset);
            state.sinks.retain(|sink| sink.upgrade().is_some());
            state.sinks.push(sink.downgrade());
        }
        let sink_weak = sink.downgrade();
        let timing = self.clone();
        let role = role.to_owned();
        element
            .static_pad("sink")
            .context("playback output has no sink pad")?
            .add_probe(gst::PadProbeType::BUFFER, move |pad, info| {
                let Some(gst::PadProbeData::Buffer(buffer)) = &mut info.data else {
                    return gst::PadProbeReturn::Ok;
                };
                // Decoder-generated startup concealment can start at PTS zero
                // although the first real RTP packet is seconds into the call.
                // It must not rebase both outputs onto that synthetic timeline.
                if buffer.flags().contains(gst::BufferFlags::GAP) {
                    return gst::PadProbeReturn::Ok;
                }
                let Some(sink) = sink_weak.upgrade() else {
                    return gst::PadProbeReturn::Ok;
                };
                let Some(now) = sink.current_running_time() else {
                    return gst::PadProbeReturn::Ok;
                };
                let Some(running) = running_time(pad, buffer) else {
                    return gst::PadProbeReturn::Ok;
                };
                let now_ns = now.nseconds() as i64;
                let mut state = timing.0.lock().unwrap_or_else(|error| error.into_inner());
                // After a stall the decoder can stamp several buffers with one
                // time. The clock runs on, so each looks later than the last,
                // and one burst added 148 ms of delay that no packet needed.
                let mut repeated = false;
                if audio {
                    state.audio_seen = Some(now_ns);
                    repeated = state.newest_audio.is_some_and(|newest| running <= newest);
                    state.newest_audio = state.newest_audio.max(Some(running));
                    let owed = std::mem::take(&mut state.owed);
                    if owed > 0 {
                        state.lower(owed, now_ns);
                    }
                }
                let verdict = correction(
                    state.offset,
                    now,
                    running,
                    sink.latency(),
                    sink.render_delay(),
                    audio,
                );
                match verdict {
                    Ok(Some(offset)) if !repeated => {
                        state.set_offset(offset);
                        state.recovery.raised(now_ns);
                        state.allowance = 0;
                        state.resync_audio = true;
                        crate::media_diagnostics::emit_diagnostic(
                            "playout-correction",
                            &role,
                            serde_json::json!({
                                "offset_ms": offset / 1_000_000,
                                "audio": audio,
                                "observed_running_ms": now.mseconds(),
                                "buffer_running_ms": running.mseconds(),
                                "sink_latency_ms": sink.latency().mseconds(),
                            }),
                        );
                    }
                    Ok(Some(_)) | Err(()) => {
                        // Discard isolated obsolete startup/burst buffers. A
                        // continuously invalid timeline used to post a fatal
                        // error here, which tore the whole viewer down: three
                        // watchers lost a stream whose video had dropped no
                        // packets at all, because only the audio branch was
                        // late. Give up on scheduling this one output instead,
                        // so the viewer keeps both its picture and its sound.
                        let since = *state.expired_since[usize::from(audio)].get_or_insert(now);
                        if now.saturating_sub(since) < gst::ClockTime::SECOND {
                            return gst::PadProbeReturn::Drop;
                        }
                        drop(state);
                        // AudioBaseSink only aligns samples to their timestamps
                        // while sync is on; clearing it appends them at the
                        // ringbuffer write pointer instead, so a frozen PTS
                        // still plays rather than being discarded as late.
                        sink.set_sync(false);
                        crate::media_diagnostics::emit_diagnostic(
                            "playout-unsynchronized",
                            &role,
                            serde_json::json!({
                                "audio": audio,
                                "observed_running_ms": now.mseconds(),
                                "buffer_running_ms": running.mseconds(),
                                "sink_latency_ms": sink.latency().mseconds(),
                                "expired_for_ms": now.saturating_sub(since).mseconds(),
                            }),
                        );
                        // Remove still passes this buffer downstream; the
                        // output is unsynchronized now, so there is nothing
                        // left for the probe to correct.
                        return gst::PadProbeReturn::Remove;
                    }
                    Ok(None) => {}
                }
                state.expired_since[usize::from(audio)] = None;
                if audio && state.resync_audio {
                    // Otherwise AudioBaseSink's continuity alignment can undo
                    // the new deadline by appending to the previous sample.
                    buffer.make_mut().set_flags(gst::BufferFlags::RESYNC);
                    state.resync_audio = false;
                } else if audio {
                    state.hurry_audio(pad, buffer, now_ns, &role);
                } else {
                    state.hurry_video(now_ns, &role);
                }
                gst::PadProbeReturn::Ok
            })
            .context("could not install playback timing probe")?;
        Ok(())
    }

    /// Learn how early buffers reach `queue`, ahead of `output`.
    ///
    /// The outputs cannot tell: they hold each buffer until its turn, so what
    /// follows seems only just in time however long it has been waiting.
    pub(super) fn observe_arrival(
        self: &Arc<Self>,
        queue: &gst::Element,
        output: &gst::Element,
        audio: bool,
    ) -> Result<()> {
        let output = output
            .dynamic_cast_ref::<BaseSink>()
            .context("playback output is not a clocked sink")?
            .downgrade();
        let timing = self.clone();
        queue
            .static_pad("sink")
            .context("playback queue has no sink pad")?
            .add_probe(gst::PadProbeType::BUFFER, move |pad, info| {
                let Some(gst::PadProbeData::Buffer(buffer)) = &info.data else {
                    return gst::PadProbeReturn::Ok;
                };
                let arrival = output.upgrade().and_then(|sink| {
                    let now = sink.current_running_time()?.nseconds() as i64;
                    let due = running_time(pad, buffer)?.nseconds() as i64
                        + sink.latency().nseconds() as i64
                        - sink.render_delay().nseconds() as i64;
                    Some((now, due - now))
                });
                if let Some((now, slack)) = arrival {
                    let mut state = timing.0.lock().unwrap_or_else(|error| error.into_inner());
                    state.recovery.arrived(audio, now, slack);
                }
                gst::PadProbeReturn::Ok
            })
            .context("could not observe arriving media")?;
        Ok(())
    }
}

fn correction(
    current: i64,
    now: gst::ClockTime,
    running: gst::ClockTime,
    latency: gst::ClockTime,
    render_delay: gst::ClockTime,
    audio: bool,
) -> Result<Option<i64>, ()> {
    let base = i128::from(running.nseconds()) + i128::from(latency.nseconds())
        - i128::from(render_delay.nseconds());
    let now = i128::from(now.nseconds());
    // Video is serialized behind the previous clock wait. A healthy 120fps
    // frame has only 8ms lead, so demanding audio's device lead would rebase
    // every frame and progressively delay both outputs.
    let minimum_lead = if audio { MIN_LEAD_NS } else { -40_000_000 };
    if base + i128::from(current) >= now + minimum_lead {
        return Ok(None);
    }
    let required = now + RECOVERY_LEAD_NS - base;
    if required > i128::from(MAX_CORRECTION_NS) {
        return Err(());
    }
    Ok(Some(required as i64))
}

#[cfg(test)]
mod tests {
    use super::*;
    fn ms(value: u64) -> gst::ClockTime {
        gst::ClockTime::from_mseconds(value)
    }

    #[test]
    fn clock_paced_high_frame_rate_video_does_not_increase_the_audio_delay() {
        // A clocked video sink returns from the previous frame at its deadline.
        // At 120fps, the next frame is only 8ms in the future: that is healthy.
        assert_eq!(
            correction(0, ms(1_000), ms(1_008), ms(0), ms(0), false),
            Ok(None)
        );
    }

    #[test]
    fn a_late_stream_gets_one_stable_playable_deadline() {
        // Turning sync on alone discarded every sample in the 500ms delayed
        // native reproduction. Both streams need the same forward correction.
        assert_eq!(
            correction(0, ms(1_500), ms(900), ms(140), ms(0), true),
            Ok(Some(520_000_000))
        );
        assert_eq!(
            correction(520_000_000, ms(1_510), ms(910), ms(140), ms(0), true),
            Ok(None)
        );
        assert_eq!(
            correction(0, ms(1_000), ms(900), ms(140), ms(0), true),
            Ok(None)
        );
    }

    #[test]
    fn scheduling_accounts_for_device_render_delay_and_rejects_obsolete_media() {
        assert_eq!(
            correction(0, ms(1_500), ms(900), ms(140), ms(10), true),
            Ok(Some(530_000_000))
        );
        assert_eq!(
            correction(0, ms(5_000), ms(0), ms(140), ms(0), true),
            Err(())
        );
    }

    fn input(
        pipeline: &gst::Pipeline,
    ) -> (
        gst::Element,
        gst::Element,
        std::sync::mpsc::Receiver<gst::BufferFlags>,
    ) {
        let source = gst::ElementFactory::make("appsrc")
            .property("is-live", true)
            .property_from_str("format", "time")
            .property("handle-segment-change", true)
            .build()
            .unwrap();
        let sink = gst::ElementFactory::make("fakesink")
            .property("sync", false)
            .property("async", false)
            .property("signal-handoffs", true)
            .build()
            .unwrap();
        let (sent, received) = std::sync::mpsc::sync_channel(4);
        sink.connect("handoff", false, move |values| {
            let buffer = values[1].get::<gst::Buffer>().unwrap();
            let _ = sent.try_send(buffer.flags());
            None
        });
        pipeline.add_many([&source, &sink]).unwrap();
        source.link(&sink).unwrap();
        (source, sink, received)
    }

    fn push(source: &gst::Element, running: gst::ClockTime, start: gst::ClockTime) {
        let mut buffer = gst::Buffer::with_size(16).unwrap();
        buffer.get_mut().unwrap().set_pts(start + running);
        let mut segment = gst::FormattedSegment::<gst::ClockTime>::new();
        segment.set_start(start);
        let sample = gst::Sample::builder()
            .buffer(&buffer)
            .segment(&segment)
            .build();
        assert_eq!(
            source.emit_by_name::<gst::FlowReturn>("push-sample", &[&sample]),
            gst::FlowReturn::Ok
        );
    }

    #[test]
    fn recovery_uses_segment_time_and_is_inherited_by_late_audio() {
        // MF video PTS starts at 1000 hours. Raw PTS comparisons would silently
        // skip recovery, and a late-created audio sink would miss the correction.
        gst::init().unwrap();
        let pipeline = gst::Pipeline::new();
        let timing = LivePlayout::new(&pipeline);
        let (video_source, video_sink, video_frames) = input(&pipeline);
        timing.attach(&video_sink, false, "test").unwrap();
        pipeline.set_state(gst::State::Playing).unwrap();
        let now = pipeline.clock().unwrap().time();
        video_sink.set_base_time(now - gst::ClockTime::from_seconds(2));
        push(
            &video_source,
            ms(1_500),
            gst::ClockTime::from_seconds(3_600_000),
        );
        video_frames
            .recv_timeout(std::time::Duration::from_secs(1))
            .unwrap();
        let offset = video_sink.property::<i64>("ts-offset");

        let (audio_source, audio_sink, audio_frames) = input(&pipeline);
        timing.attach(&audio_sink, true, "test").unwrap();
        let inherited = audio_sink.property::<i64>("ts-offset");
        audio_sink.sync_state_with_parent().unwrap();
        audio_source.sync_state_with_parent().unwrap();
        audio_sink.set_base_time(now - gst::ClockTime::from_seconds(2));
        push(&audio_source, ms(1_510), gst::ClockTime::ZERO);
        let first = audio_frames
            .recv_timeout(std::time::Duration::from_secs(1))
            .unwrap();
        push(&audio_source, ms(1_520), gst::ClockTime::ZERO);
        let second = audio_frames
            .recv_timeout(std::time::Duration::from_secs(1))
            .unwrap();
        pipeline.set_state(gst::State::Null).unwrap();

        assert!(
            (560_000_000..700_000_000).contains(&offset),
            "offset was {offset}"
        );
        assert_eq!(inherited, offset);
        assert!(first.contains(gst::BufferFlags::RESYNC));
        assert!(!second.contains(gst::BufferFlags::RESYNC));
        assert_eq!(
            video_sink.property::<i64>("ts-offset"),
            audio_sink.property::<i64>("ts-offset")
        );
    }

    #[test]
    fn repeated_audio_timestamps_do_not_add_delay() {
        // After a real stall the decoder stamped a burst of buffers with one
        // time. Each looked later than the last because the clock ran on, and
        // a viewer gained 148 ms of delay that no packet needed.
        gst::init().unwrap();
        let pipeline = gst::Pipeline::new();
        let timing = LivePlayout::new(&pipeline);
        let (source, sink, played) = input(&pipeline);
        timing.attach(&sink, true, "test").unwrap();
        pipeline.set_state(gst::State::Playing).unwrap();
        let now = pipeline.clock().unwrap().time();
        sink.set_base_time(now - gst::ClockTime::from_seconds(2));
        push(&source, ms(1_500), gst::ClockTime::ZERO);
        played
            .recv_timeout(std::time::Duration::from_secs(1))
            .unwrap();
        let after_the_stall = sink.property::<i64>("ts-offset");

        sink.set_base_time(now - ms(2_200));
        for _ in 0..3 {
            push(&source, ms(1_500), gst::ClockTime::ZERO);
        }
        std::thread::sleep(std::time::Duration::from_millis(200));
        let after_repeats = sink.property::<i64>("ts-offset");
        push(&source, ms(1_510), gst::ClockTime::ZERO);
        played
            .recv_timeout(std::time::Duration::from_secs(1))
            .unwrap();
        let after_progress = sink.property::<i64>("ts-offset");
        pipeline.set_state(gst::State::Null).unwrap();

        assert!(after_the_stall > 500_000_000);
        assert_eq!(after_repeats, after_the_stall);
        assert!(after_progress > after_the_stall, "real lateness is ignored");
    }

    #[test]
    fn permanently_expired_media_keeps_playing_unsynchronized_instead_of_ending_the_stream() {
        // Posting a fatal error here tore down the entire viewer. Three
        // watchers lost a stream whose video had lost no packets, because only
        // the late audio branch had left the budget. Isolated stale buffers may
        // still be discarded; a sustained fault gives up the clock, not the
        // stream.
        gst::init().unwrap();
        let pipeline = gst::Pipeline::new();
        let timing = LivePlayout::new(&pipeline);
        let (source, sink, played) = input(&pipeline);
        sink.set_property("sync", true);
        timing.attach(&sink, true, "test").unwrap();
        pipeline.set_state(gst::State::Playing).unwrap();
        let now = pipeline.clock().unwrap().time();
        sink.set_base_time(now - gst::ClockTime::from_seconds(2));
        // appsrc asks for more data after pushing its queue downstream, even
        // when our sink probe drops that buffer.
        let (sent, needs_data) = std::sync::mpsc::sync_channel(2);
        source.connect("need-data", false, move |_| {
            let _ = sent.try_send(());
            None
        });
        push(&source, gst::ClockTime::ZERO, gst::ClockTime::ZERO);
        while timing.0.lock().unwrap().expired_since[1].is_none() {
            needs_data
                .recv_timeout(std::time::Duration::from_secs(1))
                .unwrap();
        }
        sink.set_base_time(now - gst::ClockTime::from_seconds(4));
        push(&source, ms(10), gst::ClockTime::ZERO);
        let rendered = played.recv_timeout(std::time::Duration::from_secs(1));
        let error = pipeline
            .bus()
            .unwrap()
            .timed_pop_filtered(gst::ClockTime::SECOND, &[gst::MessageType::Error]);
        let synchronized = sink.property::<bool>("sync");
        pipeline.set_state(gst::State::Null).unwrap();

        rendered.expect("expired audio stayed silently dropped");
        assert!(
            error.is_none(),
            "a late audio branch ended the whole stream"
        );
        assert!(!synchronized, "late media would still be discarded as late");
    }
}
