use anyhow::{Context, Result};
use gst::prelude::*;
use gstreamer as gst;
use std::sync::{mpsc, Arc, Mutex, Once};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use super::SharedOverlay;

const INPUT_IDLE: Duration = Duration::from_millis(50);
const TICK: Duration = Duration::from_millis(25);
const REDRAW_META: &str = "OrangeOverlayRedraw";

pub(crate) fn is_local_redraw(buffer: &gst::BufferRef) -> bool {
    buffer.pts().is_none() && gst::meta::CustomMeta::from_buffer(buffer, REDRAW_META).is_ok()
}

#[derive(Default)]
struct Input {
    last: Option<(Instant, gst::Buffer)>,
    redrawing: bool,
}

pub(crate) struct OverlayRefresh {
    pad: gst::glib::WeakRef<gst::Pad>,
    probe: Option<gst::PadProbeId>,
    stop: Option<mpsc::Sender<()>>,
    worker: Option<JoinHandle<()>>,
}

impl OverlayRefresh {
    pub(super) fn spawn(composition: &gst::Element, overlay: &SharedOverlay) -> Result<Self> {
        static REGISTER: Once = Once::new();
        REGISTER.call_once(|| gst::meta::CustomMeta::register_simple(REDRAW_META));
        let pad = composition
            .static_pad("sink")
            .context("overlay has no sink pad")?;
        let input = Arc::new(Mutex::new(Input::default()));
        let input_for_probe = input.clone();
        let probe = pad
            .add_probe(
                gst::PadProbeType::BUFFER
                    | gst::PadProbeType::EVENT_DOWNSTREAM
                    | gst::PadProbeType::EVENT_FLUSH,
                move |_, probe| {
                    let mut input = input_for_probe
                        .lock()
                        .unwrap_or_else(|error| error.into_inner());
                    match &probe.data {
                        Some(gst::PadProbeData::Buffer(frame)) if !input.redrawing => {
                            input.last = Some((Instant::now(), frame.clone()));
                        }
                        Some(gst::PadProbeData::Event(event))
                            if matches!(
                                event.type_(),
                                gst::EventType::Caps
                                    | gst::EventType::Segment
                                    | gst::EventType::StreamStart
                                    | gst::EventType::FlushStart
                                    | gst::EventType::Eos
                            ) =>
                        {
                            input.last = None;
                        }
                        _ => {}
                    }
                    gst::PadProbeReturn::Ok
                },
            )
            .context("could not observe the last video frame")?;

        let (stop, wait) = mpsc::channel();
        let overlay = Arc::downgrade(overlay);
        let pad_weak = pad.downgrade();
        let worker_pad = pad_weak.clone();
        let worker = std::thread::Builder::new()
            .name("overlay-idle-redraw".into())
            .spawn(move || {
                while wait.recv_timeout(TICK) == Err(mpsc::RecvTimeoutError::Timeout) {
                    let (Some(pad), Some(overlay)) = (worker_pad.upgrade(), overlay.upgrade())
                    else {
                        break;
                    };
                    let input_is_idle = input.lock().is_ok_and(|input| {
                        input
                            .last
                            .as_ref()
                            .is_some_and(|(received, _)| received.elapsed() >= INPUT_IDLE)
                    });
                    if input_is_idle
                        && overlay
                            .try_lock()
                            .is_ok_and(|state| state.needs_idle_redraw())
                    {
                        redraw(&pad, &input);
                    }
                }
            });
        let worker = match worker {
            Ok(worker) => worker,
            Err(error) => {
                pad.remove_probe(probe);
                return Err(error).context("failed to start overlay redraw worker");
            }
        };
        Ok(Self {
            pad: pad_weak,
            probe: Some(probe),
            stop: Some(stop),
            worker: Some(worker),
        })
    }
}

impl Drop for OverlayRefresh {
    fn drop(&mut self) {
        self.stop.take();
        if let Some(worker) = self.worker.take() {
            if worker.join().is_err() {
                eprintln!("[window] overlay redraw worker panicked");
            }
        }
        if let (Some(pad), Some(probe)) = (self.pad.upgrade(), self.probe.take()) {
            pad.remove_probe(probe);
        }
    }
}

fn redraw(pad: &gst::Pad, input: &Mutex<Input>) {
    // A truly paused pipeline is not accepting frames. Here the pipeline is
    // playing but its source may stop delivering samples when nothing changes.
    if !pad.parent_element().is_some_and(|element| {
        element.current_state() == gst::State::Playing
            && element.pending_state() == gst::State::VoidPending
    }) {
        return;
    }
    // Real frames use this same stream lock. Check again under it so an idle
    // redraw cannot put an older picture on screen after a new input frame.
    let _stream = pad.stream_lock();
    let frame = {
        let Ok(mut input) = input.lock() else { return };
        let Some((received, frame)) = &input.last else {
            return;
        };
        if received.elapsed() < INPUT_IDLE {
            return;
        }
        // A shallow copy keeps the texture on the GPU. It is an untimed
        // presentation redraw, so it must not advance or rebase A/V playout.
        let mut frame = frame.copy();
        let header = frame.get_mut().expect("copied frame header is writable");
        header.set_pts(None);
        header.set_dts(None);
        header.set_duration(None);
        header.unset_flags(gst::BufferFlags::DISCONT | gst::BufferFlags::RESYNC);
        if gst::meta::CustomMeta::add(header, REDRAW_META).is_err() {
            return;
        }
        input.redrawing = true;
        frame
    };
    let _ = pad.chain(frame);
    if let Ok(mut input) = input.lock() {
        input.redrawing = false;
    }
}
