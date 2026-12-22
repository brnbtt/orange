//! The capture and encode pipeline.
//!
//! The client prefers H.265 and selects the first hardware encoder that can link
//! directly to the D3D11 conversion path. Explicit CLI codec choices stay strict.
//!
//! The property that makes it cheap is that frames never leave VRAM.
//! `d3d11screencapturesrc` outputs `memory:D3D11Memory`, `d3d11convert` scales
//! and converts on the GPU, and the hardware encoder consumes D3D11 textures.
//! Inserting anything that forces a download to system memory (`videoconvert`,
//! `videoscale`, most CPU filters) would destroy the performance profile.

use anyhow::{bail, Context, Result};
use gst::prelude::*;
use gstreamer as gst;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use crate::audio_scope::AudioScope;

const AUTO_ENCODERS: [(Codec, &str); 4] = [
    (Codec::H265, "mfh265enc"),
    (Codec::H265, "nvd3d11h265enc"),
    (Codec::H264, "mfh264enc"),
    (Codec::H264, "nvd3d11h264enc"),
];
const MIN_FORCE_KEY_UNIT_INTERVAL_NS: u64 = 1_000_000_000;
const REFERENCE_VIDEO_PIXELS: f64 = 1920.0 * 1080.0;
const REFERENCE_VIDEO_KBPS: f64 = 18_000.0;
const VIDEO_BITRATE_STEP_KBPS: f64 = 500.0;
const MAX_RECOMMENDED_VIDEO_KBPS: u32 = 80_000;

/// A measured good-quality ceiling for Orange's low-latency H.265 path.
pub(crate) fn recommended_video_bitrate(width: u32, height: u32, fps: u32) -> (u32, bool) {
    let pixels = f64::from(width) * f64::from(height);
    let target = REFERENCE_VIDEO_KBPS
        * (pixels / REFERENCE_VIDEO_PIXELS).powf(0.8)
        * (f64::from(fps) / 60.0);
    let rounded = (target / VIDEO_BITRATE_STEP_KBPS).round() * VIDEO_BITRATE_STEP_KBPS;
    let constrained = rounded > f64::from(MAX_RECOMMENDED_VIDEO_KBPS);
    (
        (rounded as u32).clamp(500, MAX_RECOMMENDED_VIDEO_KBPS),
        constrained,
    )
}

/// Default upper bound for the automatic bitrate, in kilobits per second.
///
/// The stream has no congestion control and one encoder feeds every viewer, so
/// it sends this rate whatever the slowest viewer's link can carry. A viewer
/// below it loses frames rather than detail, and reports of low stream FPS
/// came from exactly that: 1440p60 asked for ~28 Mbps, 4K60 for ~55 and 120
/// fps doubled either. 20 Mbps leaves 1080p60 (18 Mbps) untouched. This is
/// static; it does not adapt to a viewer's actual link.
pub const DEFAULT_MAX_VIDEO_KBPS: u32 = 20_000;

/// The recommended bitrate, lowered to the host's limit.
///
/// The returned flag reports only the built-in quality ceiling. Trading detail
/// for delivery is the limit's purpose, not something to warn about.
pub(crate) fn automatic_video_bitrate(
    width: u32,
    height: u32,
    fps: u32,
    max_kbps: Option<u32>,
) -> (u32, bool) {
    let (recommended, constrained) = recommended_video_bitrate(width, height, fps);
    match max_kbps {
        Some(max) if max < recommended => (max, false),
        _ => (recommended, constrained),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Codec {
    Av1,
    H265,
    H264,
}

impl Codec {
    /// The selected hardware encoders accept the D3D11 capture path without a
    /// CPU conversion step.
    pub(crate) fn encoder(&self) -> &'static str {
        match self {
            Codec::Av1 => "nvd3d11av1enc",
            Codec::H265 => "mfh265enc",
            Codec::H264 => "mfh264enc",
        }
    }

    pub(crate) fn parser(&self) -> &'static str {
        match self {
            Codec::Av1 => "av1parse",
            Codec::H265 => "h265parse",
            Codec::H264 => "h264parse",
        }
    }

    pub fn parse(s: &str) -> Result<Self> {
        match s.to_ascii_lowercase().as_str() {
            "av1" => Ok(Codec::Av1),
            "h265" | "hevc" => Ok(Codec::H265),
            "h264" => Ok(Codec::H264),
            other => bail!("unknown codec '{other}' (expected auto, av1, h265 or h264)"),
        }
    }

    pub(crate) fn rtp_encoding(self) -> &'static str {
        match self {
            Codec::Av1 => "AV1",
            Codec::H265 => "H265",
            Codec::H264 => "H264",
        }
    }

    pub(crate) fn payloader(self) -> &'static str {
        match self {
            Codec::Av1 => "rtpav1pay",
            Codec::H265 => "rtph265pay",
            Codec::H264 => "rtph264pay",
        }
    }

    pub(crate) fn depayloader(self) -> &'static str {
        match self {
            Codec::Av1 => "rtpav1depay",
            Codec::H265 => "rtph265depay",
            Codec::H264 => "rtph264depay",
        }
    }

    pub(crate) fn decoder(self) -> &'static str {
        match self {
            Codec::Av1 => "d3d11av1dec",
            Codec::H265 => "d3d11h265dec",
            Codec::H264 => "d3d11h264dec",
        }
    }

    pub(crate) fn from_rtp_encoding(encoding: &str) -> Option<Self> {
        match encoding {
            "AV1" => Some(Self::Av1),
            "H265" => Some(Self::H265),
            "H264" => Some(Self::H264),
            _ => None,
        }
    }
}

fn select_encoder_with(
    requested: Option<Codec>,
    mut is_compatible: impl FnMut(&str) -> bool,
) -> Result<(Codec, &'static str)> {
    if let Some(codec) = requested {
        return Ok((codec, codec.encoder()));
    }

    AUTO_ENCODERS
        .into_iter()
        .find(|(_, factory)| is_compatible(factory))
        .ok_or_else(|| {
            anyhow::anyhow!(
                "no compatible zero-copy D3D11 encoder found; attempted {}. Update the graphics driver or install a GStreamer hardware encoder plugin",
                AUTO_ENCODERS
                    .iter()
                    .map(|(_, factory)| *factory)
                    .collect::<Vec<_>>()
                    .join(", ")
            )
        })
}

fn supports_d3d11_input(factory: &str) -> bool {
    let description = format!(
        "d3d11convert ! video/x-raw(memory:D3D11Memory),format=NV12,width=1280,height=720 ! {factory}"
    );
    let Ok(probe) = gst::parse::bin_from_description(&description, true) else {
        return false;
    };
    drop(probe);
    true
}

pub(crate) fn select_encoder(requested: Option<Codec>) -> Result<(Codec, &'static str)> {
    select_encoder_with(requested, supports_d3d11_input)
}

/// Capture rate ceiling.
///
/// Capture used to follow the display's refresh rate, so a 165, 180 or 240 Hz
/// monitor set the encode rate directly. A measured 180 fps host delivered 53.6
/// fps to its viewer with zero packets lost in transit: the encoder simply
/// never produced the rest. What does arrive is worse than a lower rate would
/// be, because the same bitrate spreads thinner over every frame and the
/// decoder is handed output it repeatedly fails on. 120 is the highest rate
/// worth offering.
pub const MAX_FPS: u32 = 120;

#[derive(Debug, Clone)]
pub struct CaptureSettings {
    pub hwnd: isize,
    pub codec: Codec,
    pub encoder: &'static str,
    /// Kilobits per second.
    pub bitrate: u32,
    /// Re-derive `bitrate` from the encoded size whenever the source changes
    /// shape. False keeps an explicit `--bitrate` fixed.
    pub automatic_bitrate: bool,
    /// Upper bound for the automatic bitrate, in kilobits per second.
    pub max_bitrate: Option<u32>,
    pub fps: u32,
    /// The largest encoded size. The source keeps its own shape inside it and
    /// is never upscaled; `None` keeps the window's native size.
    pub scale: Option<(u32, u32)>,
    /// An explicit cursor choice; absent keeps the source-specific CLI default.
    pub show_cursor: Option<bool>,
    /// Capture audio from this process only. `None` disables audio.
    pub audio_pid: Option<u32>,
}

impl Default for CaptureSettings {
    fn default() -> Self {
        Self {
            hwnd: 0,
            codec: Codec::H265,
            encoder: "mfh265enc",
            bitrate: 30_000,
            automatic_bitrate: false,
            max_bitrate: None,
            fps: 60,
            scale: None,
            show_cursor: None,
            audio_pid: None,
        }
    }
}

/// Audio capture, scoped by `AudioScope`.
///
/// `include-process-tree` records only the game and its children, so voice
/// chat, music and notification sounds never reach the stream. Capturing the
/// whole output device would pick all of that up. Whole-screen sharing records
/// everything except one process tree; `audio_scope` decides which.
///
/// `stream-audio` is named so the host can rescope it mid-stream.
///
/// Opus at 128 kbps stereo is transparent enough for games and is a rounding
/// error next to the video bitrate.
pub(crate) fn build_audio_chain(scope: AudioScope) -> String {
    let scope = scope
        .loopback()
        .map(|(mode, pid)| format!("loopback-mode={mode} loopback-target-pid={pid} "))
        .unwrap_or_default();
    format!(
        "wasapi2src name=stream-audio loopback=true {scope}\
         loopback-silence-on-device-mute=true buffer-time=100000 latency-time=20000 \
         ! queue max-size-buffers=10 leaky=downstream \
         ! audioconvert ! audioresample \
         ! audio/x-raw,format=S16LE,rate=48000,channels=2,layout=interleaved \
         ! opusenc bitrate=128000 frame-size=10 \
         ! rtpopuspay"
    )
}

/// Restart one source element of a running pipeline with new settings.
///
/// Both capture sources only accept a new target while stopped. Stopping the
/// source alone keeps the encoder, the tees and every viewer's WebRTC branch
/// running, so viewers see the new picture without rejoining. The source keeps
/// stamping buffers with pipeline running time, so the restart continues the
/// timeline instead of starting a new one.
fn restart_source(source: &gst::Element, configure: impl FnOnce(&gst::Element)) -> Result<()> {
    let clock = source.clock();
    let base_time = source.base_time();
    source
        .set_state(gst::State::Null)
        .context("could not stop the capture source")?;
    configure(source);
    if let Some(clock) = clock {
        let _ = source.set_clock(Some(&clock));
    }
    if let Some(base_time) = base_time {
        source.set_base_time(base_time);
    }
    source
        .sync_state_with_parent()
        .context("could not restart the capture source")?;
    Ok(())
}

/// Keep the stream open when the captured window closes.
///
/// A closed window fails the capture source, and the source then sends
/// end-of-stream downstream. That would drain the encoder and end every
/// viewer's RTP stream, when the host means to restart the source on the next
/// window of the same game.
pub(crate) fn hold_capture_through_window_loss(pipeline: &gst::Bin) -> Result<()> {
    let output = pipeline
        .by_name("stream-capture")
        .and_then(|source| source.static_pad("src"))
        .context("pipeline has no capture source")?;
    output.add_probe(
        gst::PadProbeType::EVENT_DOWNSTREAM,
        |_, probe| match &probe.data {
            Some(gst::PadProbeData::Event(event)) if event.type_() == gst::EventType::Eos => {
                gst::PadProbeReturn::Drop
            }
            _ => gst::PadProbeReturn::Ok,
        },
    );
    Ok(())
}

/// Point the running window capture at another window.
pub(crate) fn retarget_capture(pipeline: &gst::Bin, hwnd: isize) -> Result<()> {
    let source = pipeline
        .by_name("stream-capture")
        .context("pipeline has no capture source")?;
    restart_source(&source, |source| {
        source.set_property("window-handle", hwnd as u64)
    })
}

/// Change which processes the running audio capture records.
pub(crate) fn rescope_audio(pipeline: &gst::Bin, scope: AudioScope) -> Result<()> {
    let source = pipeline
        .by_name("stream-audio")
        .context("pipeline has no audio source")?;
    restart_source(&source, |source| {
        let (mode, pid) = scope.loopback().unwrap_or(("default", 0));
        source.set_property_from_str("loopback-mode", mode);
        source.set_property("loopback-target-pid", pid);
    })
}

/// Verify the audio elements exist before trying to build the chain.
pub fn check_audio_elements() -> Result<()> {
    let required = [
        "wasapi2src",
        "audioconvert",
        "audioresample",
        "opusenc",
        "rtpopuspay",
    ];
    let missing: Vec<_> = required
        .iter()
        .filter(|name| gst::ElementFactory::find(name).is_none())
        .collect();
    if !missing.is_empty() {
        bail!(
            "missing audio elements: {}",
            missing
                .iter()
                .map(|s| s.to_string())
                .collect::<Vec<_>>()
                .join(", ")
        );
    }
    Ok(())
}

/// Verify the elements we depend on are actually present, and say precisely
/// which one is missing rather than failing with an opaque link error.
pub fn check_elements(settings: &CaptureSettings) -> Result<()> {
    let required = [
        "d3d11screencapturesrc",
        "d3d11convert",
        settings.encoder,
        settings.codec.parser(),
    ];
    let missing: Vec<_> = required
        .iter()
        .filter(|name| gst::ElementFactory::find(name).is_none())
        .collect();

    if !missing.is_empty() {
        bail!(
            "missing GStreamer elements: {}. Is the graphics driver and matching hardware encoder available?",
            missing
                .iter()
                .map(|s| s.to_string())
                .collect::<Vec<_>>()
                .join(", ")
        );
    }
    Ok(())
}

/// Build the GPU-resident half of the pipeline, up to and including the parser.
/// The caller appends a sink: a muxer for recording, or WebRTC for streaming.
///
/// A zero window handle means the whole screen. `d3d11screencapturesrc` takes
/// either a `window-handle` or a `monitor-index`, so the two cases differ only
/// in that property.
///
/// The framerate caps sit directly after the source so the capture element
/// knows the rate to run at; `d3d11convert` does not do framerate conversion,
/// so requesting it further downstream would fail to negotiate.
pub fn build_capture_chain(settings: &CaptureSettings) -> String {
    let show_cursor = settings.show_cursor.unwrap_or(settings.hwnd == 0);
    let source = if settings.hwnd == 0 {
        format!("d3d11screencapturesrc name=stream-capture capture-api=wgc monitor-index=0 show-cursor={show_cursor}")
    } else {
        format!(
            "d3d11screencapturesrc name=stream-capture window-handle={} capture-api=wgc \
             window-capture-mode=client show-cursor={show_cursor}",
            settings.hwnd
        )
    };
    format!(
        "{source} \
         ! video/x-raw(memory:D3D11Memory),framerate={fps}/1 \
         {encode}",
        fps = settings.fps,
        encode = build_encode_chain(settings),
    )
}

/// Everything after the capture caps: GPU scaling into the encoded shape, the
/// encoder and its parser.
///
/// `stream-shape` starts out asking only for square pixels; `follow_source_shape`
/// fixes its size from the captured size. `add-borders` is what keeps the
/// picture undistorted while a new size is still settling.
pub(crate) fn build_encode_chain(settings: &CaptureSettings) -> String {
    format!(
        "! queue max-size-buffers=3 leaky=downstream \
         ! d3d11convert name=stream-convert add-borders=true \
         ! capsfilter name=stream-shape caps=\"video/x-raw(memory:D3D11Memory),pixel-aspect-ratio=1/1\" \
         ! {encoder} name=stream-encoder bitrate={bitrate} \
         ! {parser}",
        encoder = settings.encoder,
        bitrate = settings.bitrate,
        parser = settings.codec.parser(),
    )
}

/// Build the capture chain with its encoder configured and its encoded size
/// following the captured source. Returns the bin and its encoder.
pub fn build_capture_bin(settings: &CaptureSettings) -> Result<(gst::Bin, gst::Element)> {
    if let Err(reason) = crate::capture_interval::request(settings.hwnd, settings.fps) {
        // Windows before 11 24H2 has no interval to set and no cap to lift.
        crate::media_diagnostics::emit_diagnostic(
            "capture-interval",
            "host",
            serde_json::json!({ "unavailable": reason }),
        );
    }
    let capture = gst::parse::bin_from_description(&build_capture_chain(settings), true)
        .context("failed to build capture chain")?;
    let encoder = configure_capture_bin(&capture, settings)?;
    Ok((capture, encoder))
}

pub(crate) fn configure_capture_bin(
    capture: &gst::Bin,
    settings: &CaptureSettings,
) -> Result<gst::Element> {
    let encoder = capture
        .by_name("stream-encoder")
        .context("capture chain has no named encoder")?;
    configure_encoder(&encoder, settings.encoder, settings.codec, settings.fps);
    follow_source_shape(capture, &encoder, settings)?;
    Ok(encoder)
}

/// How long a new captured size must hold before the stream changes shape.
///
/// WGC reports a new size on nearly every frame of a window drag. Following
/// each one reinitializes the encoder and sends a keyframe per frame, and the
/// viewer's window chases the drag. A change after a quiet period, such as
/// maximizing or a game switching resolution, applies at once; later changes
/// wait until the size holds this long, and meanwhile `d3d11convert`
/// letterboxes the picture into the current encoded size.
const RESHAPE_SETTLE: Duration = Duration::from_millis(250);

/// The encoded size for a captured size: the source's own shape inside the
/// ceiling, never upscaled, and even, because the encoders take NV12.
pub(crate) fn output_size(source: (u32, u32), ceiling: Option<(u32, u32)>) -> Option<(u32, u32)> {
    let (width, height) = source;
    if width == 0 || height == 0 {
        return None;
    }
    let factor = ceiling
        .map_or(1.0, |(max_width, max_height)| {
            (f64::from(max_width) / f64::from(width)).min(f64::from(max_height) / f64::from(height))
        })
        .min(1.0);
    let even = |value: u32| ((f64::from(value) * factor).round() as u32).max(2) / 2 * 2;
    Some((even(width), even(height)))
}

fn shape_caps((width, height): (u32, u32)) -> gst::Caps {
    gst::Caps::builder("video/x-raw")
        .features(["memory:D3D11Memory"])
        .field("width", width as i32)
        .field("height", height as i32)
        .field("pixel-aspect-ratio", gst::Fraction::new(1, 1))
        .build()
}

/// Decides when the encoded size changes. Kept free of GStreamer so the
/// settling rule can be tested without a capture device.
#[derive(Debug)]
struct ShapeFollower {
    ceiling: Option<(u32, u32)>,
    source: (u32, u32),
    encoded: Option<(u32, u32)>,
    last_change: Option<Instant>,
    pending: Option<((u32, u32), Instant)>,
}

impl ShapeFollower {
    fn new(ceiling: Option<(u32, u32)>) -> Self {
        Self {
            ceiling,
            source: (0, 0),
            encoded: None,
            last_change: None,
            pending: None,
        }
    }

    /// A new captured size. The first one, and any after a quiet period, is
    /// applied at once, before the converter negotiates; one that arrives
    /// mid-gesture waits for `RESHAPE_SETTLE`.
    fn source_changed(&mut self, source: (u32, u32), now: Instant) -> Option<(u32, u32)> {
        let target = output_size(source, self.ceiling)?;
        self.source = source;
        let quiet = self
            .last_change
            .is_none_or(|last| now.saturating_duration_since(last) >= RESHAPE_SETTLE);
        self.last_change = Some(now);
        if self.encoded == Some(target) {
            self.pending = None;
            return None;
        }
        if self.encoded.is_none() || quiet {
            self.pending = None;
            self.encoded = Some(target);
            return Some(target);
        }
        self.pending = Some((target, now));
        None
    }

    /// A captured frame is about to be converted.
    fn frame(&mut self, now: Instant) -> Option<(u32, u32)> {
        let (target, since) = self.pending?;
        if now.saturating_duration_since(since) < RESHAPE_SETTLE {
            return None;
        }
        self.pending = None;
        self.encoded = Some(target);
        Some(target)
    }
}

/// Keep the encoded picture the same shape as the captured one.
///
/// The encoded size used to be fixed when hosting started. Resizing the shared
/// window then squeezed every frame into the old size and relied on the
/// pixel aspect ratio surviving the encoder to undo it. Reproduced through
/// that chain and RTP, a 1001x603 source decoded as 1920x1080 with pixel
/// aspect 17/48, a third of its real width.
fn follow_source_shape(
    capture: &gst::Bin,
    encoder: &gst::Element,
    settings: &CaptureSettings,
) -> Result<()> {
    let shape = capture
        .by_name("stream-shape")
        .context("capture chain has no shape filter")?;
    let input = capture
        .by_name("stream-convert")
        .and_then(|convert| convert.static_pad("sink"))
        .context("capture chain has no converter input")?;
    let encoder = encoder.clone();
    let automatic_bitrate = settings
        .automatic_bitrate
        .then_some((settings.fps, settings.max_bitrate));
    let follower = Mutex::new(ShapeFollower::new(settings.scale));
    input.add_probe(
        gst::PadProbeType::BUFFER | gst::PadProbeType::EVENT_DOWNSTREAM,
        move |_, probe| {
            let now = Instant::now();
            let mut follower = follower.lock().unwrap_or_else(|error| error.into_inner());
            let reshape = match &probe.data {
                Some(gst::PadProbeData::Buffer(_)) => follower.frame(now),
                Some(gst::PadProbeData::Event(event)) => match event.view() {
                    gst::EventView::Caps(caps) => caps
                        .caps()
                        .structure(0)
                        .and_then(|s| {
                            Some((s.get::<i32>("width").ok()?, s.get::<i32>("height").ok()?))
                        })
                        .and_then(|(w, h)| Some((u32::try_from(w).ok()?, u32::try_from(h).ok()?)))
                        .and_then(|source| follower.source_changed(source, now)),
                    _ => None,
                },
                _ => None,
            };
            if let Some((width, height)) = reshape {
                let source = follower.source;
                drop(follower);
                // Set before the caps, so an encoder that reinitializes for the
                // new size starts at the bitrate meant for it.
                if let Some((fps, max)) = automatic_bitrate {
                    encoder.set_property(
                        "bitrate",
                        automatic_video_bitrate(width, height, fps, max).0,
                    );
                }
                shape.set_property("caps", shape_caps((width, height)));
                crate::media_diagnostics::emit_diagnostic(
                    "stream-shape",
                    "host",
                    serde_json::json!({
                        "source_width": source.0,
                        "source_height": source.1,
                        "width": width,
                        "height": height,
                    }),
                );
            }
            gst::PadProbeReturn::Ok
        },
    );
    Ok(())
}

fn gop_size(fps: u32) -> i32 {
    fps.saturating_mul(2).min(i32::MAX as u32) as i32
}

fn set_if_supported(element: &gst::Element, property: &str, value: impl Into<gst::glib::Value>) {
    if element.find_property(property).is_some() {
        element.set_property(property, value);
    }
}

fn set_from_str_if_supported(element: &gst::Element, property: &str, value: &str) {
    if element.find_property(property).is_some() {
        element.set_property_from_str(property, value);
    }
}

pub fn configure_encoder(element: &gst::Element, encoder: &str, codec: Codec, fps: u32) {
    set_encoder_gop(element, gop_size(fps) as u32);
    set_if_supported(
        element,
        "min-force-key-unit-interval",
        MIN_FORCE_KEY_UNIT_INTERVAL_NS,
    );
    if encoder.starts_with("nvd3d11") {
        set_from_str_if_supported(element, "preset", "p5");
        set_from_str_if_supported(element, "tune", "low-latency");
        set_from_str_if_supported(element, "rc-mode", "cbr");
        set_if_supported(element, "spatial-aq", true);
    } else if matches!(codec, Codec::H264 | Codec::H265) {
        set_if_supported(element, "low-latency", true);
        set_from_str_if_supported(element, "rc-mode", "cbr");
        set_if_supported(element, "quality-vs-speed", 50u32);
    }
}

pub fn set_encoder_gop(element: &gst::Element, frames: u32) {
    set_if_supported(element, "gop-size", frames.min(i32::MAX as u32) as i32);
}

/// Record to a file. Primarily a diagnostic: it exercises the exact capture and
/// encode path that streaming will use, without any network involved.
///
/// The sink is built programmatically rather than parsed from a string.
/// GStreamer's parse syntax treats backslashes as escapes, so interpolating a
/// Windows path into a pipeline description silently mangles it.
pub fn build_record_pipeline(settings: &CaptureSettings, output: &str) -> Result<gst::Pipeline> {
    check_elements(settings)?;

    let pipeline = gst::Pipeline::new();

    let (capture, _) = build_capture_bin(settings)?;
    let muxer = gst::ElementFactory::make("matroskamux")
        .build()
        .context("matroskamux missing")?;
    let sink = gst::ElementFactory::make("filesink")
        .property("location", output)
        .build()
        .context("filesink missing")?;

    pipeline.add_many([capture.upcast_ref(), &muxer, &sink])?;
    gst::Element::link_many([capture.upcast_ref(), &muxer, &sink])
        .context("failed to link capture chain to file sink")?;

    Ok(pipeline)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn compatible_factories<'a>(factories: &'a [&'a str]) -> impl FnMut(&str) -> bool + 'a {
        move |factory| factories.contains(&factory)
    }

    #[test]
    fn auto_prefers_compatible_media_foundation_h265() {
        let selected =
            select_encoder_with(None, compatible_factories(&["mfh265enc", "nvd3d11h265enc"]))
                .unwrap();

        assert_eq!(selected, (Codec::H265, "mfh265enc"));
    }

    #[test]
    fn auto_keeps_h265_when_nvidia_is_the_compatible_encoder() {
        let selected =
            select_encoder_with(None, compatible_factories(&["nvd3d11h265enc", "mfh264enc"]))
                .unwrap();

        assert_eq!(selected, (Codec::H265, "nvd3d11h265enc"));
    }

    #[test]
    fn auto_falls_back_to_media_foundation_h264() {
        let selected =
            select_encoder_with(None, compatible_factories(&["mfh264enc", "nvd3d11h264enc"]))
                .unwrap();

        assert_eq!(selected, (Codec::H264, "mfh264enc"));
    }

    #[test]
    fn auto_uses_nvidia_h264_as_the_last_zero_copy_option() {
        let selected =
            select_encoder_with(None, compatible_factories(&["nvd3d11h264enc"])).unwrap();

        assert_eq!(selected, (Codec::H264, "nvd3d11h264enc"));
    }

    #[test]
    fn auto_error_names_every_attempted_zero_copy_encoder() {
        let error = select_encoder_with(None, |_| false).unwrap_err();
        let message = error.to_string();

        assert!(message.contains("zero-copy"));
        for encoder in ["mfh265enc", "nvd3d11h265enc", "mfh264enc", "nvd3d11h264enc"] {
            assert!(message.contains(encoder), "error omitted {encoder}");
        }
    }

    #[test]
    fn explicit_codecs_keep_their_existing_encoder_without_fallback() {
        for (codec, encoder) in [
            (Codec::H265, "mfh265enc"),
            (Codec::H264, "mfh264enc"),
            (Codec::Av1, "nvd3d11av1enc"),
        ] {
            let selected = select_encoder_with(Some(codec), |_| {
                panic!("explicit codec must not run auto compatibility selection")
            })
            .unwrap();
            assert_eq!(selected, (codec, encoder));
        }
    }

    #[test]
    fn unknown_codec_error_lists_every_cli_choice() {
        let message = Codec::parse("vp9").unwrap_err().to_string();

        assert!(message.contains("expected auto, av1, h265 or h264"));
    }

    #[test]
    #[ignore = "requires the local Windows GStreamer hardware stack"]
    fn local_auto_probe_selects_first_compatible_candidate() {
        gst::init().unwrap();
        let expected = AUTO_ENCODERS
            .iter()
            .copied()
            .find(|(_, factory)| supports_d3d11_input(factory))
            .expect("no local zero-copy encoder is compatible");

        assert_eq!(select_encoder(None).unwrap(), expected);
    }

    #[test]
    fn streaming_encoder_uses_a_bounded_recovery_gop() {
        let settings = CaptureSettings {
            fps: 60,
            ..CaptureSettings::default()
        };

        assert_eq!(gop_size(settings.fps), 120);
    }

    #[test]
    fn recommended_bitrate_tracks_output_pixels_and_frame_rate() {
        for (width, height, fps, expected_kbps) in [
            (1280, 720, 60, 9_500),
            (1920, 1080, 30, 9_000),
            (1920, 1080, 60, 18_000),
            (1920, 1080, 120, 36_000),
            (2560, 1440, 60, 28_500),
            (3840, 2160, 60, 54_500),
            (1920, 804, 60, 14_000),
        ] {
            assert_eq!(
                recommended_video_bitrate(width, height, fps),
                (expected_kbps, false),
                "{width}x{height} at {fps} fps"
            );
        }
    }

    #[test]
    fn recommended_bitrate_reports_the_extreme_quality_cap() {
        assert_eq!(recommended_video_bitrate(3840, 2160, 120), (80_000, true));
        assert_eq!(recommended_video_bitrate(3840, 2160, 88), (80_000, false));
        assert_eq!(recommended_video_bitrate(3840, 2160, 89), (80_000, true));
    }

    #[test]
    fn the_default_limit_keeps_1080p60_and_caps_heavier_streams_without_a_warning() {
        // There is no congestion control, so 1440p60 at ~28 Mbps or 4K60 at
        // ~55 was sent whole to viewers whose links could not carry it, and
        // they saw low FPS with nothing in the error counters. The same helper
        // runs on every mid-stream resize, so a resize cannot escape the limit.
        let max = Some(DEFAULT_MAX_VIDEO_KBPS);
        assert_eq!(
            automatic_video_bitrate(1920, 1080, 60, max),
            (18_000, false)
        );
        assert_eq!(
            automatic_video_bitrate(2560, 1440, 60, max),
            (20_000, false)
        );
        assert_eq!(
            automatic_video_bitrate(1920, 1080, 120, max),
            (20_000, false)
        );
        // The built-in quality warning is for a ceiling the host did not pick;
        // a limit below it already decided the trade.
        assert_eq!(
            automatic_video_bitrate(3840, 2160, 120, max),
            (20_000, false)
        );
        assert_eq!(
            automatic_video_bitrate(3840, 2160, 120, Some(80_000)),
            (80_000, true)
        );
        assert_eq!(
            automatic_video_bitrate(3840, 2160, 120, None),
            (80_000, true)
        );
    }

    #[test]
    fn recording_gop_tracks_high_refresh_input() {
        let settings = CaptureSettings {
            fps: 240,
            ..CaptureSettings::default()
        };

        assert_eq!(gop_size(settings.fps), 480);
    }

    #[test]
    fn streaming_encoder_uses_consistent_low_latency_quality_settings() {
        gst::init().unwrap();
        let encoder = gst::ElementFactory::make("nvd3d11av1enc").build().unwrap();
        configure_encoder(&encoder, "nvd3d11av1enc", Codec::Av1, 60);

        assert_eq!(encoder.property::<i32>("gop-size"), 120);
        assert_eq!(
            encoder.property::<u64>("min-force-key-unit-interval"),
            1_000_000_000
        );
        assert!(encoder.property::<bool>("spatial-aq"));
    }

    #[test]
    fn nvidia_h265_and_h264_encoders_use_nvidia_low_latency_tuning() {
        gst::init().unwrap();

        for (factory, codec) in [
            ("nvd3d11h265enc", Codec::H265),
            ("nvd3d11h264enc", Codec::H264),
        ] {
            let encoder = gst::ElementFactory::make(factory).build().unwrap();
            configure_encoder(&encoder, factory, codec, 60);

            assert_eq!(encoder.property::<i32>("gop-size"), 120);
            assert!(encoder.property::<bool>("spatial-aq"), "{factory}");
        }
    }

    #[test]
    fn default_streaming_codec_uses_cross_vendor_h265() {
        let settings = CaptureSettings::default();
        let chain = build_capture_chain(&settings);

        assert_eq!(settings.codec, Codec::H265);
        assert!(chain.contains("mfh265enc"));
        assert!(chain.contains("h265parse"));
        assert!(!chain.contains("low-latency="));
        assert!(!chain.contains("quality-vs-speed="));
    }

    #[test]
    fn capture_chain_uses_selected_encoder_independently_of_codec_identity() {
        let settings = CaptureSettings {
            codec: Codec::H265,
            encoder: "nvd3d11h265enc",
            ..CaptureSettings::default()
        };

        let chain = build_capture_chain(&settings);

        assert!(chain.contains("nvd3d11h265enc"));
        assert!(chain.contains("h265parse"));
        assert!(!chain.contains("mfh265enc"));
    }

    #[test]
    fn cursor_choice_reaches_the_capture_element_for_screens_and_windows() {
        // A checkbox that changes only the client preview does not change the
        // WGC frames sent to viewers. Inspect the element built by the real chain.
        gst::init().unwrap();
        for (hwnd, choice, expected) in [
            (0, None, true),
            (123, None, false),
            (0, Some(false), false),
            (0, Some(true), true),
            (123, Some(false), false),
            (123, Some(true), true),
        ] {
            let settings = CaptureSettings {
                hwnd,
                show_cursor: choice,
                ..CaptureSettings::default()
            };
            let bin =
                gst::parse::bin_from_description(&build_capture_chain(&settings), true).unwrap();
            let capture = bin.by_name("stream-capture").unwrap();
            assert_eq!(capture.property::<bool>("show-cursor"), expected);
        }
    }

    #[test]
    fn encoded_size_keeps_the_source_shape_inside_the_tier() {
        // The client used to send a size fixed from the window at start; the
        // child now fits every captured size itself, so these cases moved here.
        let tier = Some((1920, 1080));
        for (source, expected) in [
            ((2002, 1804), (1198, 1080)),
            ((3440, 1440), (1920, 804)),
            ((1280, 720), (1280, 720)),
            // A ceiling, never an upscale.
            ((1920, 1080), (1920, 1080)),
            // Window client areas are often odd; NV12 encoders need even.
            ((1001, 603), (1000, 602)),
            ((1, 1), (2, 2)),
        ] {
            assert_eq!(output_size(source, tier), Some(expected), "{source:?}");
        }
        assert_eq!(
            output_size((3840, 2160), Some((3840, 2160))),
            Some((3840, 2160))
        );
        assert_eq!(output_size((1001, 603), None), Some((1000, 602)));
        assert_eq!(output_size((0, 1080), tier), None);
    }

    #[test]
    fn a_dragged_window_changes_the_stream_shape_once_it_settles() {
        // WGC reports a new size on nearly every frame of a drag. Reshaping on
        // each one would reinitialize the encoder per frame and make the
        // viewer's window chase the host's mouse.
        let start = Instant::now();
        let at = |ms: u64| start + Duration::from_millis(ms);
        let mut follower = ShapeFollower::new(Some((1920, 1080)));

        assert_eq!(
            follower.source_changed((1920, 1080), at(0)),
            Some((1920, 1080))
        );
        assert_eq!(follower.frame(at(10)), None);

        // The first step of a gesture applies at once, as maximizing would.
        assert_eq!(
            follower.source_changed((1000, 800), at(1_000)),
            Some((1000, 800))
        );
        for (step, width) in (1020..1200).step_by(20).enumerate() {
            let now = at(1_016 + step as u64 * 16);
            assert_eq!(follower.source_changed((width, 800), now), None);
            assert_eq!(follower.frame(now), None, "reshaped mid-drag at {width}");
        }
        let released = at(1_016 + 8 * 16);
        assert_eq!(follower.frame(released + RESHAPE_SETTLE / 2), None);
        assert_eq!(follower.frame(released + RESHAPE_SETTLE), Some((1180, 800)));
        assert_eq!(follower.frame(released + RESHAPE_SETTLE * 2), None);

        // Returning to the size already being encoded mid-gesture is not a change.
        assert_eq!(
            follower.source_changed((1200, 800), at(2_000)),
            Some((1200, 800))
        );
        assert_eq!(follower.source_changed((1180, 800), at(2_010)), None);
        assert_eq!(follower.source_changed((1200, 800), at(2_020)), None);
        assert_eq!(follower.frame(at(3_000)), None);
    }

    #[test]
    #[ignore = "requires D3D11 hardware encoding and decoding"]
    fn resizing_the_shared_window_reaches_the_viewer_with_square_pixels() {
        // Before this, a fixed 1920x1080 output carried resized windows as
        // anamorphic pixels: 1000x800 arrived as PAR 45/64 and 1001x603 as
        // 17/48, a third of its real width. Decode after RTP, where only the
        // bitstream carries the shape, exactly as a viewer does.
        gst::init().unwrap();
        let settings = CaptureSettings {
            scale: Some((1920, 1080)),
            automatic_bitrate: true,
            ..CaptureSettings::default()
        };
        let pipeline = gst::parse::launch(&format!(
            "appsrc name=src is-live=true format=time do-timestamp=true ! d3d11upload \
             {} ! rtph265pay config-interval=-1 ! rtph265depay ! h265parse \
             ! d3d11h265dec ! appsink name=out sync=false",
            build_encode_chain(&settings)
        ))
        .unwrap()
        .downcast::<gst::Pipeline>()
        .unwrap();
        struct Stop(gst::Pipeline);
        impl Drop for Stop {
            fn drop(&mut self) {
                let _ = self.0.set_state(gst::State::Null);
            }
        }
        let _stop = Stop(pipeline.clone());
        let encoder = configure_capture_bin(pipeline.upcast_ref(), &settings).unwrap();
        let source = pipeline.by_name("src").unwrap();
        let output = pipeline.by_name("out").unwrap();
        let decoded = std::sync::Arc::new(Mutex::new(Vec::new()));
        let decoded_for_probe = decoded.clone();
        output.static_pad("sink").unwrap().add_probe(
            gst::PadProbeType::EVENT_DOWNSTREAM,
            move |_, probe| {
                if let Some(gst::PadProbeData::Event(event)) = &probe.data {
                    if let gst::EventView::Caps(caps) = event.view() {
                        let s = caps.caps().structure(0).unwrap();
                        decoded_for_probe.lock().unwrap().push((
                            s.get::<i32>("width").unwrap() as u32,
                            s.get::<i32>("height").unwrap() as u32,
                            s.get::<gst::Fraction>("pixel-aspect-ratio")
                                .unwrap_or_else(|_| gst::Fraction::new(1, 1)),
                        ));
                    }
                }
                gst::PadProbeReturn::Ok
            },
        );
        let drain = output.clone();
        std::thread::spawn(move || {
            while drain
                .emit_by_name::<Option<gst::Sample>>("pull-sample", &[])
                .is_some()
            {}
        });
        pipeline.set_state(gst::State::Playing).unwrap();
        let push = |(width, height): (u32, u32), frames: usize| {
            source.set_property(
                "caps",
                gst::Caps::builder("video/x-raw")
                    .field("format", "BGRA")
                    .field("width", width as i32)
                    .field("height", height as i32)
                    .field("framerate", gst::Fraction::new(60, 1))
                    .build(),
            );
            for _ in 0..frames {
                let frame = gst::Buffer::with_size((width * height * 4) as usize).unwrap();
                let _ = source.emit_by_name::<gst::FlowReturn>("push-buffer", &[&frame]);
                std::thread::sleep(Duration::from_millis(16));
            }
        };

        push((1920, 1080), 30);
        // A drag: a new size every frame. Only its first step, applied at once,
        // and the size it settles on may reach the viewer.
        for width in (1000..1400).step_by(40) {
            push((width, 800), 1);
        }
        for (size, expected) in [
            ((1400, 800), (1400, 800)),
            ((1001, 603), (1000, 602)),
            ((2560, 1080), (1920, 810)),
        ] {
            push(size, 40);
            let deadline = Instant::now() + Duration::from_secs(2);
            while decoded.lock().unwrap().last().map(|(w, h, _)| (*w, *h)) != Some(expected) {
                assert!(
                    Instant::now() < deadline,
                    "{size:?} never decoded as {expected:?}: {:?}",
                    decoded.lock().unwrap()
                );
                std::thread::sleep(Duration::from_millis(20));
            }
        }
        let decoded = decoded.lock().unwrap().clone();
        assert!(
            decoded
                .iter()
                .all(|(_, _, par)| *par == gst::Fraction::new(1, 1)),
            "{decoded:?}"
        );
        let sizes: Vec<_> = decoded.iter().map(|(w, h, _)| (*w, *h)).collect();
        assert!(
            sizes
                .iter()
                .all(|(w, h)| *h != 800 || *w == 1000 || *w == 1400),
            "a mid-drag size reached the viewer: {sizes:?}"
        );
        assert_eq!(
            encoder.property::<u32>("bitrate"),
            recommended_video_bitrate(1920, 810, 60).0
        );
    }

    #[test]
    #[ignore = "requires a visible Windows desktop and D3D11 hardware"]
    fn a_captured_window_resized_mid_stream_is_encoded_in_its_new_shape() {
        // The same check as above through real WGC capture, which is where the
        // new sizes come from: capture a native window, resize it, decode.
        use windows::Win32::Foundation::{HWND, RECT};
        use windows::Win32::UI::WindowsAndMessaging::{
            GetClientRect, SetWindowPos, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOZORDER,
        };

        gst::init().unwrap();
        crate::window::set_dpi_aware();
        let owner = crate::window::PlaybackWindow::spawn_connecting(
            "orange resize capture",
            crate::window::PlaybackProfile::FriendViewer { cascade: 0 },
        )
        .unwrap();
        // The joining surface animates, so WGC keeps delivering frames the
        // way a game would; an idle window may not send one for seconds.
        let playback = owner.handle();
        let hwnd = HWND(playback.hwnd().unwrap() as *mut _);
        std::thread::sleep(Duration::from_millis(300));
        let settings = CaptureSettings {
            hwnd: hwnd.0 as isize,
            scale: Some((1920, 1080)),
            automatic_bitrate: true,
            ..CaptureSettings::default()
        };
        let pipeline = gst::Pipeline::new();
        struct Stop(gst::Pipeline);
        impl Drop for Stop {
            fn drop(&mut self) {
                let _ = self.0.set_state(gst::State::Null);
            }
        }
        let _stop = Stop(pipeline.clone());
        let (capture, _) = build_capture_bin(&settings).unwrap();
        let receive = gst::parse::bin_from_description(
            "rtph265pay config-interval=-1 ! rtph265depay ! h265parse ! d3d11h265dec \
             ! appsink name=out sync=false",
            true,
        )
        .unwrap();
        pipeline
            .add_many([capture.upcast_ref::<gst::Element>(), receive.upcast_ref()])
            .unwrap();
        capture.link(&receive).unwrap();
        let decoded = std::sync::Arc::new(Mutex::new(None));
        let decoded_for_probe = decoded.clone();
        let output = receive.by_name("out").unwrap();
        output.static_pad("sink").unwrap().add_probe(
            gst::PadProbeType::EVENT_DOWNSTREAM,
            move |_, probe| {
                if let Some(gst::PadProbeData::Event(event)) = &probe.data {
                    if let gst::EventView::Caps(caps) = event.view() {
                        let s = caps.caps().structure(0).unwrap();
                        *decoded_for_probe.lock().unwrap() = Some((
                            s.get::<i32>("width").unwrap() as u32,
                            s.get::<i32>("height").unwrap() as u32,
                            s.get::<gst::Fraction>("pixel-aspect-ratio")
                                .unwrap_or_else(|_| gst::Fraction::new(1, 1)),
                        ));
                    }
                }
                gst::PadProbeReturn::Ok
            },
        );
        let drain = output.clone();
        std::thread::spawn(move || {
            while drain
                .emit_by_name::<Option<gst::Sample>>("pull-sample", &[])
                .is_some()
            {}
        });
        pipeline.set_state(gst::State::Playing).unwrap();

        for size in [None, Some((1201, 499)), Some((640, 900)), Some((1600, 900))] {
            if let Some((width, height)) = size {
                // SAFETY: the owner keeps this window alive for the whole test.
                unsafe {
                    SetWindowPos(
                        hwnd,
                        None,
                        0,
                        0,
                        width,
                        height,
                        SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE,
                    )
                }
                .unwrap();
            }
            let mut client = RECT::default();
            // SAFETY: the HWND is live and the output pointer is local.
            unsafe { GetClientRect(hwnd, &mut client) }.unwrap();
            let expected = output_size((client.right as u32, client.bottom as u32), settings.scale);
            let deadline = Instant::now() + Duration::from_secs(5);
            loop {
                // The window does not repaint on its own; ask, as the host does.
                crate::targets::request_redraw(settings.hwnd);
                let current = *decoded.lock().unwrap();
                if current.map(|(w, h, _)| (w, h)) == expected {
                    assert_eq!(current.unwrap().2, gst::Fraction::new(1, 1));
                    break;
                }
                assert!(
                    Instant::now() < deadline,
                    "client {client:?} expected {expected:?}, decoded {current:?}"
                );
                std::thread::sleep(Duration::from_millis(50));
            }
        }
    }

    #[test]
    #[ignore = "requires a visible Windows desktop and D3D11 hardware"]
    fn a_running_capture_moves_to_another_window_and_survives_its_window_closing() {
        // League's game window opens and closes mid-stream. Moving the capture
        // used to be impossible without restarting the host, and a closed
        // window failed the source and sent end-of-stream through the encoder.
        use windows::Win32::Foundation::HWND;
        use windows::Win32::UI::WindowsAndMessaging::{
            SetWindowPos, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOZORDER,
        };

        gst::init().unwrap();
        crate::window::set_dpi_aware();
        let open = |cascade, (width, height)| {
            let owner = crate::window::PlaybackWindow::spawn_connecting(
                "orange follow capture",
                crate::window::PlaybackProfile::FriendViewer { cascade },
            )
            .unwrap();
            let hwnd = owner.handle().hwnd().unwrap();
            // SAFETY: the owner keeps this window alive until it is dropped.
            unsafe {
                SetWindowPos(
                    HWND(hwnd as *mut _),
                    None,
                    0,
                    0,
                    width,
                    height,
                    SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE,
                )
            }
            .unwrap();
            (owner, hwnd)
        };
        let (client_owner, client) = open(0, (1201, 499));
        let (game_owner, game) = open(1, (640, 900));
        std::thread::sleep(Duration::from_millis(300));

        let settings = CaptureSettings {
            hwnd: client,
            scale: Some((1920, 1080)),
            ..CaptureSettings::default()
        };
        let pipeline = gst::Pipeline::new();
        pipeline.use_clock(Some(&gst::SystemClock::obtain()));
        struct Stop(gst::Pipeline);
        impl Drop for Stop {
            fn drop(&mut self) {
                let _ = self.0.set_state(gst::State::Null);
            }
        }
        let _stop = Stop(pipeline.clone());
        let (capture, _) = build_capture_bin(&settings).unwrap();
        let receive = gst::parse::bin_from_description(
            "rtph265pay config-interval=-1 ! rtph265depay ! h265parse ! d3d11h265dec \
             ! appsink name=out sync=false",
            true,
        )
        .unwrap();
        pipeline
            .add_many([capture.upcast_ref::<gst::Element>(), receive.upcast_ref()])
            .unwrap();
        capture.link(&receive).unwrap();
        hold_capture_through_window_loss(pipeline.upcast_ref()).unwrap();

        #[derive(Default)]
        struct Seen {
            size: Option<(u32, u32)>,
            frames: u64,
            last_pts: Option<gst::ClockTime>,
            ended: bool,
        }
        let seen = std::sync::Arc::new(Mutex::new(Seen::default()));
        let seen_for_probe = seen.clone();
        let output = receive.by_name("out").unwrap();
        output.static_pad("sink").unwrap().add_probe(
            gst::PadProbeType::EVENT_DOWNSTREAM | gst::PadProbeType::BUFFER,
            move |_, probe| {
                let mut seen = seen_for_probe.lock().unwrap();
                match &probe.data {
                    Some(gst::PadProbeData::Buffer(buffer)) => {
                        seen.frames += 1;
                        seen.last_pts = buffer.pts();
                    }
                    Some(gst::PadProbeData::Event(event)) => match event.view() {
                        gst::EventView::Caps(caps) => {
                            let s = caps.caps().structure(0).unwrap();
                            seen.size = Some((
                                s.get::<i32>("width").unwrap() as u32,
                                s.get::<i32>("height").unwrap() as u32,
                            ));
                        }
                        gst::EventView::Eos(_) => seen.ended = true,
                        _ => {}
                    },
                    _ => {}
                }
                gst::PadProbeReturn::Ok
            },
        );
        let drain = output.clone();
        std::thread::spawn(move || {
            while drain
                .emit_by_name::<Option<gst::Sample>>("pull-sample", &[])
                .is_some()
            {}
        });
        pipeline.set_state(gst::State::Playing).unwrap();

        let shows = |hwnd: isize| {
            let expected = crate::targets::capture_dimensions(hwnd)
                .and_then(|source| output_size(source, settings.scale));
            let (frames, pts) = {
                let seen = seen.lock().unwrap();
                (seen.frames, seen.last_pts)
            };
            let deadline = Instant::now() + Duration::from_secs(5);
            loop {
                crate::targets::request_redraw(hwnd);
                {
                    let seen = seen.lock().unwrap();
                    if seen.size == expected && seen.frames > frames + 3 {
                        assert!(seen.last_pts > pts, "the timeline went backwards");
                        assert!(!seen.ended, "end-of-stream reached the viewer");
                        return;
                    }
                    assert!(
                        Instant::now() < deadline,
                        "expected {expected:?} from {hwnd:#x}, decoding {:?} after {} frames",
                        seen.size,
                        seen.frames - frames
                    );
                }
                std::thread::sleep(Duration::from_millis(50));
            }
        };

        shows(client);
        retarget_capture(pipeline.upcast_ref(), game).unwrap();
        shows(game);

        // The match ends: its window closes under the running capture.
        drop(game_owner);
        let bus = pipeline.bus().unwrap();
        let error = bus
            .timed_pop_filtered(gst::ClockTime::from_seconds(5), &[gst::MessageType::Error])
            .expect("a closed window should fail the capture source");
        assert!(error
            .src()
            .is_some_and(|source| source.path_string().contains("stream-capture")));
        std::thread::sleep(Duration::from_millis(200));
        assert!(
            !seen.lock().unwrap().ended,
            "end-of-stream reached the viewer"
        );

        // A window can also close between being listed and being captured. The
        // host then waits for the next one, so the failed move must be reported
        // and must leave the source able to start again.
        assert!(retarget_capture(pipeline.upcast_ref(), game).is_err());

        retarget_capture(pipeline.upcast_ref(), client).unwrap();
        shows(client);
        drop(client_owner);
    }

    #[test]
    #[ignore = "requires Windows audio loopback"]
    fn rescoping_running_audio_keeps_its_timeline() {
        // Discord starting or quitting during a whole-screen share changes
        // which process tree the capture leaves out, without a new stream.
        gst::init().unwrap();
        let pipeline = gst::Pipeline::new();
        pipeline.use_clock(Some(&gst::SystemClock::obtain()));
        let chain = gst::parse::bin_from_description(
            &format!(
                "{} ! fakesink name=out sync=false",
                build_audio_chain(AudioScope::Excluding(std::process::id()))
            ),
            false,
        )
        .unwrap();
        pipeline.add(&chain).unwrap();
        let seen = std::sync::Arc::new(Mutex::new((0u64, None::<gst::ClockTime>)));
        let seen_for_probe = seen.clone();
        chain
            .by_name("out")
            .unwrap()
            .static_pad("sink")
            .unwrap()
            .add_probe(gst::PadProbeType::BUFFER, move |_, probe| {
                if let Some(gst::PadProbeData::Buffer(buffer)) = &probe.data {
                    let mut seen = seen_for_probe.lock().unwrap();
                    seen.0 += 1;
                    seen.1 = buffer.pts();
                }
                gst::PadProbeReturn::Ok
            });
        struct Stop(gst::Pipeline);
        impl Drop for Stop {
            fn drop(&mut self) {
                let _ = self.0.set_state(gst::State::Null);
            }
        }
        let _stop = Stop(pipeline.clone());
        pipeline.set_state(gst::State::Playing).unwrap();

        let flows = || {
            let (count, pts) = *seen.lock().unwrap();
            let deadline = Instant::now() + Duration::from_secs(5);
            loop {
                std::thread::sleep(Duration::from_millis(50));
                let (now_count, now_pts) = *seen.lock().unwrap();
                if now_count > count + 10 {
                    assert!(now_pts > pts, "the audio timeline went backwards");
                    return;
                }
                assert!(Instant::now() < deadline, "audio stopped flowing");
            }
        };
        flows();
        for scope in [AudioScope::Everything, AudioScope::Excluding(4)] {
            rescope_audio(pipeline.upcast_ref(), scope).unwrap();
            flows();
            let source = pipeline.by_name("stream-audio").unwrap();
            let (mode, pid) = scope.loopback().unwrap_or(("default", 0));
            assert_eq!(source.property::<u32>("loopback-target-pid"), pid);
            let mode_value = source.property_value("loopback-mode");
            let (_, current) = gst::glib::EnumValue::from_value(&mode_value).unwrap();
            assert_eq!(current.nick(), mode);
        }
        assert!(pipeline
            .bus()
            .unwrap()
            .pop_filtered(&[gst::MessageType::Error])
            .is_none());
    }

    #[test]
    fn audio_payload_is_forced_to_the_advertised_stereo_format() {
        let chain = build_audio_chain(AudioScope::Only(42));

        assert!(chain.contains("audio/x-raw,format=S16LE,rate=48000,channels=2,layout=interleaved"));
        assert!(!chain.contains("inband-fec=true"));
        assert!(chain.contains("buffer-time=100000 latency-time=20000"));
    }

    #[test]
    fn sharing_one_window_captures_only_that_window() {
        // Scoping to the shared app is what keeps voice chat and music out of
        // the stream.
        let chain = build_audio_chain(AudioScope::Only(42));
        assert!(chain.contains("loopback-mode=include-process-tree loopback-target-pid=42"));
        assert!(!chain.contains("exclude"));
    }

    #[test]
    fn sharing_the_whole_screen_captures_everything_except_one_process_tree() {
        // Whole-screen sharing is meant to pick up everything the machine
        // plays, minus the one tree `audio_scope` leaves out: Discord, or the
        // client's own cues.
        let chain = build_audio_chain(AudioScope::Excluding(7));
        assert!(chain.contains("loopback-mode=exclude-process-tree loopback-target-pid=7"));

        // Run without a client - `orange host` from a shell - and with no
        // Discord, nothing is excluded.
        let unattended = build_audio_chain(AudioScope::Everything);
        assert!(!unattended.contains("loopback-mode"));
        assert!(unattended.contains("wasapi2src name=stream-audio loopback=true"));
    }

    #[test]
    fn audio_preflight_covers_every_chain_element() {
        let chain = build_audio_chain(AudioScope::Only(42));
        for element in [
            "wasapi2src",
            "audioconvert",
            "audioresample",
            "opusenc",
            "rtpopuspay",
        ] {
            assert!(chain.contains(element), "audio chain omitted {element}");
        }
    }
}
