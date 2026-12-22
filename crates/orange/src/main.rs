//! orange - low-overhead window streaming for friends.

mod audio_scope;
mod auth;
mod capture_interval;
mod connection;
mod encoder_characterization;
mod firewall;
mod follow;
mod language;
mod media_diagnostics;
mod motion;
mod network_diagnostics;
mod overlay;
mod peer;
mod pipeline;
mod targets;
#[cfg(test)]
mod test_support;
mod text;
mod troubleshoot;
mod webrtc;
mod window;

use orange_signal as signal;

use anyhow::{Context, Result};
use clap::{Parser, Subcommand};
use gst::prelude::*;
use gstreamer as gst;
use gstreamer_video::prelude::VideoOverlayExtManual;
use pipeline::{CaptureSettings, Codec};
use std::io::{self, Write};
use std::time::{Duration, Instant};

const fn watch_window_title() -> &'static str {
    "orange - viewer"
}

#[derive(Parser)]
#[command(name = "orange", about = "Low-overhead window streaming for friends")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// List windows that can be captured.
    List {
        /// Emit JSON, for the client UI to consume.
        #[arg(long)]
        json: bool,
    },
    /// Record a window to a file. Diagnostic for the capture path.
    Record {
        #[arg(long)]
        hwnd: isize,
        #[arg(long, default_value = "orange-capture.mkv")]
        out: String,
        #[command(flatten)]
        quality: QualityArgs,
        #[arg(long, default_value_t = 10)]
        seconds: u64,
    },
    /// Send a window over WebRTC and receive it back in the same process.
    /// Diagnostic for the transport path, with no signalling involved.
    Loopback {
        #[arg(long)]
        hwnd: isize,
        /// Render the received stream in a window instead of writing a file.
        #[arg(long)]
        show: bool,
        #[arg(long, default_value = "orange-loopback.mkv")]
        out: String,
        #[command(flatten)]
        quality: QualityArgs,
        #[arg(long, default_value_t = 10)]
        seconds: u64,
    },
    /// Characterize H.265 bitrate changes while the encoder is PLAYING.
    CharacterizeBitrate {
        /// Test one encoder; omitted tests each available H.265 encoder independently.
        #[arg(long)]
        encoder: Option<String>,
    },
    #[command(hide = true)]
    CharacterizeBitrateWorker {
        #[arg(long)]
        encoder: String,
    },
    /// Run the signalling relay. Carries handshakes only, never video.
    Serve {
        #[arg(long, default_value = "0.0.0.0:9000")]
        addr: String,
    },
    /// Share a window. Prints a code for viewers to join with.
    Host {
        #[arg(long)]
        hwnd: isize,
        #[arg(long, default_value = "ws://127.0.0.1:9000/ws", env = "ORANGE_SERVER")]
        server: String,
        /// Discord ids allowed to see this stream in their friends list and be
        /// handed the code without being told it. The roster lives with the
        /// client, which owns preferences; this process is only the messenger.
        #[arg(long, value_delimiter = ',')]
        visible_to: Vec<String>,
        #[command(flatten)]
        quality: QualityArgs,
    },
    /// Sign in with Discord, so viewers and hosts see names instead of ids.
    Login {
        #[arg(long, default_value = "ws://127.0.0.1:9000/ws", env = "ORANGE_SERVER")]
        server: String,
    },
    /// Forget the stored Discord session.
    Logout,
    /// Watch a shared window by code.
    Watch {
        #[arg(long)]
        code: String,
        #[arg(long, default_value = "ws://127.0.0.1:9000/ws", env = "ORANGE_SERVER")]
        server: String,
        /// Write to a file instead of rendering. For headless verification.
        #[arg(long)]
        out: Option<String>,
        /// Offset this viewer from earlier viewer windows.
        #[arg(long, default_value_t = 0)]
        cascade: u32,
        /// Playback behavior for an ordinary viewer or the local live monitor.
        #[arg(long, value_enum, default_value_t = PlaybackKind::Friend)]
        profile: PlaybackKind,
        /// Language of the viewer window, such as en or pt-BR. Follows
        /// Windows when missing or not one Orange has.
        #[arg(long)]
        language: Option<String>,
    },
    /// Run local troubleshooting checks without joining a room.
    Troubleshoot {
        #[arg(long, default_value = "ws://127.0.0.1:9000/ws", env = "ORANGE_SERVER")]
        server: String,
    },
    /// Repair a detected local Windows firewall block for Orange.
    RepairNetwork {
        #[arg(long, hide = true)]
        elevated: bool,
        #[arg(long, hide = true)]
        requester: Option<u32>,
        #[arg(long, hide = true)]
        requester_created: Option<u64>,
    },
    /// Open the viewer window with a synthetic stream. Design harness.
    ///
    /// Same window, same overlay, same sink as `watch`, but with no capture,
    /// no encode and no network - so the controls can be iterated on in
    /// seconds rather than by waiting out a full loopback.
    Preview {
        /// Stream resolution to design against, e.g. 3840x2160. This is the
        /// overlay's coordinate space, so the controls scale with it.
        #[arg(long, default_value = "1920x1080")]
        size: String,
        /// The viewer window's size on screen.
        #[arg(long, default_value = "1280x720")]
        window: String,
        /// videotestsrc pattern: smpte, ball, snow, black, white, gradient.
        #[arg(long, default_value = "smpte")]
        pattern: String,
        /// Use a still image as the backdrop instead, so the controls can be
        /// judged over real content rather than colour bars.
        #[arg(long)]
        image: Option<String>,
        /// Synthetic preview rate. Real capture follows the source display.
        #[arg(long, default_value_t = 60)]
        fps: u32,
        /// Hold the controls open instead of fading after pointer activity stops.
        #[arg(long)]
        pin: bool,
        /// Edge shade behind the controls: soft (default), deep for very
        /// bright content, or off.
        #[arg(long, value_enum, default_value_t = overlay::Vignette::default())]
        vignette: overlay::Vignette,
        /// Stand-in viewer count for the persistent status cluster.
        #[arg(long, default_value_t = 5)]
        viewers: usize,
        /// Draw the overlay as if at this display scaling (1.0 = 100%), to
        /// review it at scalings this monitor does not use.
        #[arg(long, hide = true)]
        overlay_scale: Option<f32>,
        /// Hold the video back and walk the joining surface through its six
        /// stages first, then reveal the picture with the real transition.
        #[arg(long)]
        connecting: bool,
        /// Seconds each joining stage stays on screen with --connecting.
        #[arg(long, default_value_t = 1.2)]
        stage_seconds: f32,
        /// With --connecting, fail at this stage instead of revealing video.
        #[arg(long, value_enum, requires = "connecting")]
        fail_at: Option<PreviewStage>,
    },
}

/// A joining stage the design harness can stop at, and the failure it shows.
#[derive(Clone, Copy, PartialEq, Eq, Debug, clap::ValueEnum)]
enum PreviewStage {
    Joining,
    Exchanging,
    Route,
    Securing,
    Media,
}

impl PreviewStage {
    const ORDER: [Self; 5] = [
        Self::Joining,
        Self::Exchanging,
        Self::Route,
        Self::Securing,
        Self::Media,
    ];

    /// The tracker event that moves the surface into this stage.
    fn event(self) -> Option<connection::ConnectionEvent> {
        use connection::ConnectionEvent;
        match self {
            Self::Joining => None,
            Self::Exchanging => Some(ConnectionEvent::StreamInfo),
            Self::Route => Some(ConnectionEvent::IceChecking),
            Self::Securing => Some(ConnectionEvent::IceConnected),
            Self::Media => Some(ConnectionEvent::PeerConnected),
        }
    }

    /// The failure a real join most plausibly reports at this stage.
    fn failure(self) -> connection::ConnectionFailure {
        use connection::ConnectionFailure;
        match self {
            Self::Joining => ConnectionFailure::Room,
            Self::Exchanging => ConnectionFailure::Negotiation,
            Self::Route | Self::Securing => ConnectionFailure::Network,
            Self::Media => ConnectionFailure::Playback,
        }
    }
}

#[derive(Clone, Copy, clap::ValueEnum)]
enum PlaybackKind {
    Friend,
    Monitor,
}

#[derive(clap::Args)]
struct QualityArgs {
    /// Disable audio capture.
    #[arg(long)]
    no_audio: bool,
    #[arg(long, default_value = "h265")]
    codec: String,
    /// Override the resolution/FPS-derived video bitrate, in kilobits per second.
    #[arg(long)]
    bitrate: Option<u32>,
    /// Upper bound for the automatic video bitrate, in kilobits per second.
    /// Ignored with `--bitrate`.
    #[arg(
        long,
        default_value_t = pipeline::DEFAULT_MAX_VIDEO_KBPS,
        value_parser = clap::value_parser!(u32).range(500..)
    )]
    max_bitrate: u32,
    /// Frames per second, capped at 120. Defaults to the captured window's
    /// display refresh, capped the same way.
    #[arg(long)]
    fps: Option<u32>,
    /// Largest encoded size on the GPU, e.g. 1920x1080. The window keeps its
    /// own shape inside it, including after a resize, and is never upscaled.
    #[arg(long)]
    scale: Option<String>,
    /// Show the cursor in captured video; omitted uses the source default.
    #[arg(long, value_name = "BOOL", action = clap::ArgAction::Set)]
    show_cursor: Option<bool>,
}

impl QualityArgs {
    fn settings(&self, hwnd: isize) -> Result<CaptureSettings> {
        // Capped before the bitrate is derived from it, so an uncapped display
        // refresh cannot inflate the bitrate for frames that never get encoded.
        let fps = capture_fps(self.fps.or_else(|| window::target_refresh_rate(hwnd)))?;
        let requested = if self.codec.eq_ignore_ascii_case("auto") {
            None
        } else {
            Some(Codec::parse(&self.codec)?)
        };
        let (codec, encoder) = pipeline::select_encoder(requested)?;
        if requested.is_none() && encoder != "mfh265enc" {
            println!("Encoder auto-selected {codec:?} via {encoder} zero-copy fallback.");
        }
        let scale = self.scale.as_deref().map(parse_scale).transpose()?;
        let (width, height) = targets::capture_dimensions(hwnd)
            .and_then(|source| pipeline::output_size(source, scale))
            .or(scale)
            .unwrap_or((1920, 1080));
        let (recommended_bitrate, constrained) =
            pipeline::automatic_video_bitrate(width, height, fps, Some(self.max_bitrate));
        let bitrate = self.bitrate.unwrap_or(recommended_bitrate);
        if self.bitrate.is_none() {
            println!(
                "Video bitrate set automatically to {bitrate} kbps for {width}x{height} at {fps} fps."
            );
            if constrained {
                let message = format!(
                    "Automatic quality is limited to {} Mbps at {width}x{height} and {fps} fps",
                    bitrate / 1_000
                );
                println!(
                    "[quality-status] {}",
                    serde_json::json!({
                        "event": "automatic-bitrate-constrained",
                        "message": message,
                    })
                );
                eprintln!(
                    "[quality] automatic video bitrate capped at {bitrate} kbps; {width}x{height} at {fps} fps is quality-constrained"
                );
            }
        }
        Ok(CaptureSettings {
            hwnd,
            codec,
            encoder,
            bitrate,
            automatic_bitrate: self.bitrate.is_none(),
            max_bitrate: Some(self.max_bitrate),
            fps,
            scale,
            show_cursor: self.show_cursor,
            // Scope audio to the captured window's process, so voice chat and
            // music stay out of the stream. Whole-screen sharing captures
            // everything except one process tree; see `audio_scope`.
            audio_pid: if self.no_audio {
                None
            } else if hwnd == 0 {
                Some(0)
            } else {
                targets::pid_for_hwnd(hwnd)
            },
        })
    }
}

/// Resolve the capture rate. `None` means nothing asked for one and the display
/// did not report a usable refresh rate.
///
/// The cap applies to a display's refresh rate as much as to an explicit
/// `--fps`, because the display is where the high rates came from.
fn capture_fps(requested: Option<u32>) -> Result<u32> {
    let fps = requested.unwrap_or(60);
    if fps == 0 {
        anyhow::bail!("fps must be greater than zero");
    }
    Ok(fps.min(pipeline::MAX_FPS))
}

fn parse_scale(s: &str) -> Result<(u32, u32)> {
    let (w, h) = s
        .split_once(['x', 'X'])
        .context("scale must look like 1920x1080")?;
    let size: (u32, u32) = (w.trim().parse()?, h.trim().parse()?);
    if size.0 == 0 || size.1 == 0 {
        anyhow::bail!("scale must be larger than zero in both dimensions");
    }
    Ok(size)
}

fn format_error_chain(error: &anyhow::Error) -> String {
    format!("Error: {error:#}").replace(['\r', '\n'], " ")
}

fn write_error_chain(error: &anyhow::Error) -> io::Result<()> {
    writeln!(io::stderr().lock(), "{}", format_error_chain(error))
}

fn main() {
    if let Err(error) = entry() {
        let _ = write_error_chain(&error);
        std::process::exit(1);
    }
}

fn entry() -> Result<()> {
    // Set before GStreamer or our native window code can present any UI.
    if let Err(error) = window::set_taskbar_identity() {
        eprintln!("[window] could not set taskbar identity: {error}");
    }
    let cli = Cli::parse();
    // An elevated repair must not write to a diagnostics path inherited from
    // the caller's environment. It returns only the fixed repair exit code.
    let _diagnostics = (!matches!(&cli.command, Command::RepairNetwork { .. }))
        .then(media_diagnostics::DiagnosticWriter::new);
    run(cli)
}

fn run(cli: Cli) -> Result<()> {
    // Before anything creates a window or asks Windows about the screen.
    window::set_dpi_aware();

    match cli.command {
        Command::List { json } => cmd_list(json),
        Command::Record {
            hwnd,
            out,
            quality,
            seconds,
        } => {
            gst::init()?;
            let settings = quality.settings(hwnd)?;
            println!(
                "Recording hwnd {hwnd} as {:?} at {} kbps / {} fps -> {out}",
                settings.codec, settings.bitrate, settings.fps
            );
            let pipeline = pipeline::build_record_pipeline(&settings, &out)?;
            run_pipeline(&pipeline, seconds)?;
            report_file(&out)
        }
        Command::Loopback {
            hwnd,
            show,
            out,
            quality,
            seconds,
        } => {
            gst::init()?;
            let settings = quality.settings(hwnd)?;
            println!(
                "Loopback hwnd {hwnd} as {:?} at {} kbps / {} fps",
                settings.codec, settings.bitrate, settings.fps
            );
            let output = if show {
                let playback = window::PlaybackWindow::spawn(
                    "orange - loopback",
                    window::PlaybackProfile::FriendViewer { cascade: 0 },
                )?;
                webrtc::Output::Window(playback)
            } else {
                webrtc::Output::File(out.clone())
            };
            webrtc::run_loopback(&settings, output, seconds)?;
            if show {
                Ok(())
            } else {
                report_file(&out)
            }
        }
        Command::CharacterizeBitrate { encoder } => {
            gst::init()?;
            encoder_characterization::run(encoder.as_deref())
        }
        Command::CharacterizeBitrateWorker { encoder } => {
            gst::init()?;
            encoder_characterization::run_worker(&encoder)
        }
        Command::Serve { addr } => runtime()?.block_on(signal::serve(&addr)),
        Command::Login { server } => runtime()?.block_on(async {
            let session = auth::login(&server).await?;
            println!("Signed in as {}", session.name);
            Ok(())
        }),
        Command::Logout => {
            auth::clear_session()?;
            println!("Signed out.");
            Ok(())
        }
        Command::Host {
            hwnd,
            server,
            visible_to,
            quality,
        } => {
            gst::init()?;
            let settings = quality.settings(hwnd)?;
            println!(
                "Hosting hwnd {hwnd} as {:?} at {} kbps / {} fps",
                settings.codec, settings.bitrate, settings.fps
            );
            runtime()?.block_on(peer::run_host(&settings, &server, visible_to))
        }
        Command::Watch {
            code,
            server,
            out,
            cascade,
            profile,
            language,
        } => {
            let output = match out {
                Some(path) => webrtc::Output::File(path),
                None => {
                    let playback_profile = match profile {
                        PlaybackKind::Friend => window::PlaybackProfile::FriendViewer { cascade },
                        PlaybackKind::Monitor => window::PlaybackProfile::LiveMonitor,
                    };
                    // Reveal the local joining surface before GStreamer scans
                    // plugins or any signaling request can wait on the host.
                    let playback = window::PlaybackWindow::spawn_connecting(
                        watch_window_title(),
                        playback_profile,
                    )?;
                    playback
                        .handle()
                        .set_language(language::Language::choose(language.as_deref()));
                    webrtc::Output::Window(playback)
                }
            };
            gst::init()?;
            runtime()?.block_on(peer::run_watch(&code, &server, output))
        }
        Command::Troubleshoot { server } => runtime()?.block_on(troubleshoot::run(&server)),
        Command::RepairNetwork {
            elevated,
            requester,
            requester_created,
        } => {
            std::process::exit(firewall::repair(elevated, requester, requester_created));
        }
        Command::Preview {
            size,
            window: window_size,
            pattern,
            image,
            fps,
            pin,
            vignette,
            viewers,
            overlay_scale,
            connecting,
            stage_seconds,
            fail_at,
        } => {
            gst::init()?;
            let (vw, vh) = parse_scale(&size)?;
            let (ww, wh) = parse_scale(&window_size)?;
            if fps == 0 {
                anyhow::bail!("fps must be greater than zero");
            }
            if !(stage_seconds.is_finite() && stage_seconds > 0.0) {
                anyhow::bail!("stage-seconds must be a positive number");
            }

            // Declared before the pipeline so its Drop runs only after the
            // sink and callbacks are stopped and released.
            let playback_owner =
                window::PlaybackWindow::spawn_preview("orange - preview", ww as i32, wh as i32)?;
            let playback = playback_owner.handle();
            {
                let mut state = playback.overlay().lock().unwrap();
                state.pinned = pin;
                state.vignette = vignette;
                // Stand-in values so the status cluster has something to lay
                // out. The real viewer fills these from the stream; with
                // --connecting the name arrives with the stream details.
                if !connecting {
                    state.host = Some(String::from(PREVIEW_HOST));
                }
                state.bitrate_kbps = Some(29_000);
                state.viewers = Some(viewers);
                if let Some(scale) = overlay_scale.filter(|scale| *scale > 0.0) {
                    state.dpi = scale;
                }
                let profile = |name: &str| {
                    Some(orange_signal::WatchProfile {
                        name: name.into(),
                        avatar: None,
                    })
                };
                state.set_watch_roster(Some(orange_signal::WatchRoster {
                    others: vec![profile("Maya"), None, profile("João"), profile("Sam")],
                    can_share_profile: true,
                    sharing_profile: true,
                    host_portrait: None,
                    host_portrait_large: None,
                }));
            }

            println!("Preview: {vw}x{vh} at {fps} fps in a {ww}x{wh} window.");
            println!(
                "Move the mouse to wake the controls{}. Esc or the X closes.",
                if pin { " (pinned open)" } else { "" }
            );

            if connecting {
                let step = std::time::Duration::from_secs_f32(stage_seconds);
                if !walk_preview_connection(&playback, step, fail_at) {
                    // A failure stays up, as it does for a real viewer,
                    // until it is closed.
                    while playback.is_alive() {
                        std::thread::sleep(std::time::Duration::from_millis(50));
                    }
                    return Ok(());
                }
            }

            let pipeline = build_preview_pipeline(
                (vw, vh),
                fps,
                &pattern,
                image.as_deref(),
                &playback,
                connecting,
            )?;
            run_until_closed(&pipeline, &playback)
        }
    }
}

const PREVIEW_HOST: &str = "brnbtt";

/// Drive the joining surface the way a real join does, one stage per `step`.
/// Returns false if the walk stopped at a failure or the window closed.
fn walk_preview_connection(
    playback: &window::PlaybackWindowHandle,
    step: std::time::Duration,
    fail_at: Option<PreviewStage>,
) -> bool {
    let wait = |duration: std::time::Duration| {
        let deadline = std::time::Instant::now() + duration;
        while playback.is_alive() && std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        playback.is_alive()
    };
    playback.begin_connection();
    playback.reveal();
    println!("Joining: walking the connection stages every {step:?}.");
    for stage in PreviewStage::ORDER {
        if stage == PreviewStage::Exchanging {
            // Stream details carry the host's name, as in run_watch.
            if let Ok(mut state) = playback.overlay().lock() {
                state.host = Some(String::from(PREVIEW_HOST));
            }
        }
        if let Some(event) = stage.event() {
            playback.connection_event(event);
        }
        if !wait(step) {
            return false;
        }
        if fail_at == Some(stage) {
            playback.connection_event(connection::ConnectionEvent::Failed(stage.failure()));
            println!("Joining: failed at {stage:?}. Close the window to exit.");
            return false;
        }
    }
    true
}

/// A stand-in for the decoded stream, feeding the real overlay and sink.
///
/// After its synthetic raw source, this uses the viewer's real overlay element
/// and D3D11 sink. It deliberately bypasses RTP, parsing, and decoding.
fn build_preview_pipeline(
    size: (u32, u32),
    fps: u32,
    pattern: &str,
    image: Option<&str>,
    playback: &window::PlaybackWindowHandle,
    announce_first_frame: bool,
) -> Result<gst::Pipeline> {
    let (w, h) = size;

    let source = match image {
        // GStreamer's parser treats backslashes as escapes, so a Windows path
        // arrives mangled. Forward slashes survive and Windows accepts them.
        Some(path) => format!(
            "filesrc location=\"{}\" ! decodebin ! imagefreeze",
            path.replace('\\', "/")
        ),
        None => format!("videotestsrc pattern={pattern}"),
    };
    let description = format!(
        "{source} ! videoconvert ! videoscale \
         ! video/x-raw,format=BGRA,width={w},height={h},framerate={fps}/1,pixel-aspect-ratio=1/1 \
         ! d3d11upload name=upload"
    );

    let pipeline = gst::Pipeline::new();
    let source = gst::parse::bin_from_description(&description, false)
        .with_context(|| format!("failed to build the preview source: {description}"))?;
    // Ghost only the output. Auto-ghosting also claims imagefreeze's sink
    // before decodebin exposes its pad, so a still image can never link.
    let output = source
        .by_name("upload")
        .and_then(|upload| upload.static_pad("src"))
        .context("preview upload output is missing")?;
    source.add_pad(&gst::GhostPad::with_target(&output)?)?;

    let composition = gst::ElementFactory::make("overlaycomposition")
        .build()
        .context("overlaycomposition missing")?;
    overlay::attach(&composition, playback)?;
    if announce_first_frame {
        // Stands in for the decoder's first-buffer probe in the real
        // receive branch: Connected lands before the overlay draws frame one.
        let first = playback.clone();
        composition
            .static_pad("sink")
            .context("overlay has no sink pad")?
            .add_probe(gst::PadProbeType::BUFFER, move |_, _| {
                first.connection_event(connection::ConnectionEvent::FirstVideoFrame);
                gst::PadProbeReturn::Remove
            });
    }

    let sink = gst::ElementFactory::make("d3d11videosink")
        // Unlike the real viewer, sync to the clock: there is no live source
        // to pace this pipeline, and without it the sink spins a core.
        .property("sync", true)
        .property("force-aspect-ratio", true)
        .build()?;
    let overlay_iface = sink
        .dynamic_cast_ref::<gstreamer_video::VideoOverlay>()
        .context("d3d11videosink does not implement GstVideoOverlay")?;
    let hwnd = playback.hwnd().context("playback window is unavailable")?;
    // SAFETY: this helper is called only with the preview session's passive
    // handle. Its unique owner is declared before the returned pipeline, and
    // run_until_closed sets that pipeline to Null before the owner can drop.
    unsafe { overlay_iface.set_window_handle(hwnd as usize) };
    if announce_first_frame {
        overlay::watch_presents(&sink, playback.overlay());
    }

    pipeline.add_many([source.upcast_ref(), &composition, &sink])?;
    gst::Element::link_many([source.upcast_ref(), &composition, &sink])?;
    Ok(pipeline)
}

/// Run until the viewer window goes away, rather than for a fixed duration.
fn run_until_closed(
    pipeline: &gst::Pipeline,
    playback: &window::PlaybackWindowHandle,
) -> Result<()> {
    let mut set_state = |state| {
        pipeline
            .set_state(state)
            .map(|_| ())
            .map_err(anyhow::Error::from)
    };
    start_pipeline_with(&mut set_state)?;
    playback.reveal();

    let bus = pipeline.bus().expect("pipeline without bus");
    let mut error = None;

    while playback.is_alive() {
        let Some(msg) = bus.timed_pop(gst::ClockTime::from_mseconds(100)) else {
            continue;
        };
        match msg.view() {
            gst::MessageView::Error(err) => {
                if playback.is_alive() {
                    error = Some(anyhow::anyhow!(
                        "{} ({})",
                        err.error(),
                        err.debug().unwrap_or_default()
                    ));
                }
                break;
            }
            gst::MessageView::Eos(_) => break,
            _ => {}
        }
    }

    let run_result = match error {
        Some(err) => Err(err),
        None => Ok(()),
    };
    stop_pipeline_with(run_result, &mut set_state)
}

/// Signalling is async; GStreamer is not. One runtime, created only when a
/// networked subcommand needs it.
fn runtime() -> Result<tokio::runtime::Runtime> {
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .context("could not start async runtime")
}

fn cmd_list(json: bool) -> Result<()> {
    let windows = targets::list_windows()?;

    if json {
        // The client consumes this, so keep it stable.
        let items: Vec<_> = windows
            .iter()
            .map(|t| {
                serde_json::json!({
                    "hwnd": t.hwnd,
                    "pid": t.pid,
                    "title": t.title,
                    "process": t.process,
                    "width": t.width,
                    "height": t.height,
                })
            })
            .collect();
        println!("{}", serde_json::to_string(&items)?);
        return Ok(());
    }

    if windows.is_empty() {
        println!("No capturable windows found.");
        return Ok(());
    }
    println!("{:<12} {:>11}  {:<24} TITLE", "HWND", "SIZE", "PROCESS");
    for t in windows {
        let size = format!("{}x{}", t.width, t.height);
        let title: String = t.title.chars().take(48).collect();
        println!("{:<12} {:>11}  {:<24} {}", t.hwnd, size, t.process, title);
    }
    Ok(())
}

/// Run a pipeline for a fixed duration, then shut it down cleanly.
///
/// The bus is polled rather than waited on indefinitely: Windows Graphics
/// Capture produces no frames for an idle window, so a blocking wait would
/// hang with no explanation.
pub fn run_pipeline(pipeline: &gst::Pipeline, seconds: u64) -> Result<()> {
    run_pipeline_while(pipeline, seconds, None)
}

fn timed_pipeline_should_continue(before_deadline: bool, playback_alive: Option<bool>) -> bool {
    before_deadline && playback_alive != Some(false)
}

pub(crate) fn run_pipeline_while(
    pipeline: &gst::Pipeline,
    seconds: u64,
    playback: Option<&window::PlaybackWindowHandle>,
) -> Result<()> {
    run_pipeline_while_with_shutdown(pipeline, seconds, playback, || Ok(()))
}

fn combine_pipeline_results(primary: Result<()>, cleanup: Result<()>) -> Result<()> {
    match (primary, cleanup) {
        (Ok(()), Ok(())) => Ok(()),
        (Err(error), Ok(())) | (Ok(()), Err(error)) => Err(error),
        (Err(primary), Err(cleanup)) => Err(anyhow::anyhow!("{primary:#}; {cleanup:#}")),
    }
}

fn start_pipeline_with(set_state: &mut impl FnMut(gst::State) -> Result<()>) -> Result<()> {
    match set_state(gst::State::Playing) {
        Ok(()) => Ok(()),
        Err(error) => stop_pipeline_with(Err(error), set_state),
    }
}

fn stop_pipeline_with(
    primary: Result<()>,
    set_state: &mut impl FnMut(gst::State) -> Result<()>,
) -> Result<()> {
    combine_pipeline_results(primary, set_state(gst::State::Null))
}

pub(crate) fn run_pipeline_while_with_shutdown(
    pipeline: &gst::Pipeline,
    seconds: u64,
    playback: Option<&window::PlaybackWindowHandle>,
    shutdown: impl FnOnce() -> Result<()>,
) -> Result<()> {
    run_pipeline_while_with_shutdown_and_state(pipeline, seconds, playback, shutdown, |state| {
        pipeline
            .set_state(state)
            .map(|_| ())
            .map_err(anyhow::Error::from)
    })
}

fn run_pipeline_while_with_shutdown_and_state(
    pipeline: &gst::Pipeline,
    seconds: u64,
    playback: Option<&window::PlaybackWindowHandle>,
    shutdown: impl FnOnce() -> Result<()>,
    mut set_state: impl FnMut(gst::State) -> Result<()>,
) -> Result<()> {
    if let Err(error) = set_state(gst::State::Playing) {
        let shutdown_result = shutdown();
        return stop_pipeline_with(
            combine_pipeline_results(Err(error), shutdown_result),
            &mut set_state,
        );
    }

    let bus = pipeline.bus().expect("pipeline without bus");
    let started = Instant::now();
    let deadline = Duration::from_secs(seconds);
    let mut error = None;

    while timed_pipeline_should_continue(
        started.elapsed() < deadline,
        playback.map(window::PlaybackWindowHandle::is_alive),
    ) {
        let Some(msg) = bus.timed_pop(gst::ClockTime::from_mseconds(200)) else {
            continue;
        };
        match msg.view() {
            gst::MessageView::Error(err) => {
                error = Some(anyhow::anyhow!(
                    "{} ({})",
                    err.error(),
                    err.debug().unwrap_or_default()
                ));
                break;
            }
            gst::MessageView::Eos(_) => break,
            _ => {}
        }
    }

    // Clean EOS so muxers write their headers; without it the file is unplayable.
    pipeline.send_event(gst::event::Eos::new());
    let _ = bus.timed_pop_filtered(
        gst::ClockTime::from_seconds(5),
        &[gst::MessageType::Eos, gst::MessageType::Error],
    );
    let shutdown_result = shutdown();
    let run_result = match error {
        Some(err) => Err(err),
        None => Ok(()),
    };
    stop_pipeline_with(
        combine_pipeline_results(run_result, shutdown_result),
        &mut set_state,
    )
}

fn report_file(path: &str) -> Result<()> {
    let size = std::fs::metadata(path).map(|m| m.len()).unwrap_or(0);
    if size == 0 {
        anyhow::bail!(
            "captured nothing ({path} is empty or missing). Windows Graphics Capture \
             only produces frames when the window redraws - is it minimised or idle?"
        );
    }
    println!("Wrote {path} ({:.1} MB)", size as f64 / 1_048_576.0);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{
        capture_fps, format_error_chain, gst, pipeline, run_pipeline_while,
        run_pipeline_while_with_shutdown, run_pipeline_while_with_shutdown_and_state,
        start_pipeline_with, stop_pipeline_with, timed_pipeline_should_continue,
        watch_window_title, Cli, Command, QualityArgs,
    };
    use clap::Parser;
    use gst::prelude::*;
    use std::sync::{Arc, Mutex};
    use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
    use windows::Win32::UI::WindowsAndMessaging::{
        SendMessageTimeoutW, SMTO_ABORTIFHUNG, WM_CLOSE,
    };

    fn host_quality(args: &[&str]) -> QualityArgs {
        match Cli::try_parse_from(args).unwrap().command {
            Command::Host { quality, .. } => quality,
            _ => panic!("expected host command"),
        }
    }

    #[test]
    fn video_bitrate_override_is_optional_and_remains_available_to_the_cli() {
        let automatic = host_quality(&["orange", "host", "--hwnd", "1"]);
        let overridden = host_quality(&["orange", "host", "--hwnd", "1", "--bitrate", "100001"]);

        assert_eq!(automatic.bitrate, None);
        assert_eq!(overridden.bitrate, Some(100_001));
    }

    #[test]
    fn host_cursor_flag_accepts_both_values_and_preserves_omitted_default() {
        // The desktop must be able to send false as well as true, while older
        // CLI callers that omit the option retain their source-specific defaults.
        assert_eq!(
            host_quality(&["orange", "host", "--hwnd", "0"]).show_cursor,
            None
        );
        for value in [false, true] {
            let flag = value.to_string();
            let parsed = host_quality(&["orange", "host", "--hwnd", "1", "--show-cursor", &flag]);
            assert_eq!(parsed.show_cursor, Some(value));
        }
        assert!(Cli::try_parse_from(["orange", "host", "--hwnd", "1", "--show-cursor"]).is_err());
    }

    #[test]
    fn host_cursor_argument_reaches_the_wgc_element() {
        // Exercise the same argument-to-settings-to-element path as the host,
        // rather than proving only that clap parsed a value.
        gst::init().unwrap();
        for (hwnd, choice, expected) in [
            (0, None, true),
            (1, None, false),
            (0, Some(false), false),
            (0, Some(true), true),
            (1, Some(false), false),
            (1, Some(true), true),
        ] {
            let handle = hwnd.to_string();
            let value = choice.map(|value| if value { "true" } else { "false" });
            let mut args = vec![
                "orange",
                "host",
                "--hwnd",
                &handle,
                "--fps",
                "60",
                "--scale",
                "640x360",
                "--no-audio",
            ];
            if let Some(value) = value {
                args.extend(["--show-cursor", value]);
            }
            let settings = host_quality(&args).settings(hwnd).unwrap();
            let capture =
                gst::parse::bin_from_description(&pipeline::build_capture_chain(&settings), true)
                    .unwrap()
                    .by_name("stream-capture")
                    .unwrap();
            assert_eq!(capture.property::<bool>("show-cursor"), expected);
        }
    }

    /// The client joins the roster with commas and omits the flag entirely for an
    /// empty one, because clap reads `--visible-to` with no value as the start
    /// of the next flag. Both halves of that contract are pinned here.
    #[test]
    fn the_friend_roster_arrives_as_one_comma_separated_flag_or_not_at_all() {
        let visible_to = |args: &[&str]| match Cli::try_parse_from(args).unwrap().command {
            Command::Host { visible_to, .. } => visible_to,
            _ => panic!("expected host command"),
        };

        assert!(visible_to(&["orange", "host", "--hwnd", "1"]).is_empty());
        assert_eq!(
            visible_to(&["orange", "host", "--hwnd", "1", "--visible-to", "123,456"]),
            vec!["123".to_string(), "456".to_string()]
        );
    }

    #[test]
    fn a_high_refresh_display_is_capped_rather_than_followed() {
        // A measured 180 Hz host asked for 180 fps and delivered 53.6 to its
        // viewer with zero packets lost, so the rate the display reports is not
        // a rate worth honouring.
        assert_eq!(capture_fps(Some(180)).unwrap(), pipeline::MAX_FPS);
        assert_eq!(capture_fps(Some(240)).unwrap(), pipeline::MAX_FPS);
        assert_eq!(capture_fps(Some(120)).unwrap(), 120);
        assert_eq!(capture_fps(Some(60)).unwrap(), 60);
        // No display refresh and no flag still has to produce a rate.
        assert_eq!(capture_fps(None).unwrap(), 60);
        assert!(capture_fps(Some(0)).is_err());
    }

    #[test]
    fn viewer_window_title_never_contains_the_room_code() {
        let code = "SENSITIVE-ROOM-CODE";
        let title = watch_window_title();

        assert_eq!(title, "orange - viewer");
        assert!(!title.contains(code));
    }

    #[test]
    fn formatted_error_includes_outer_and_inner_causes_on_one_line() {
        let error = anyhow::anyhow!("inner cause").context("outer context");

        let message = format_error_chain(&error);

        assert!(message.starts_with("Error: outer context"));
        assert!(message.contains("inner cause"));
        assert_eq!(message.lines().count(), 1);
    }

    #[test]
    fn timed_pipeline_runs_only_before_deadline_and_while_playback_is_open() {
        assert!(timed_pipeline_should_continue(true, None));
        assert!(timed_pipeline_should_continue(true, Some(true)));
        assert!(!timed_pipeline_should_continue(true, Some(false)));
        assert!(!timed_pipeline_should_continue(false, None));
        assert!(!timed_pipeline_should_continue(false, Some(true)));
    }

    #[test]
    fn window_pipeline_playing_failure_attempts_null_and_combines_errors() {
        let mut states = Vec::new();

        let result = start_pipeline_with(&mut |state| {
            states.push(state);
            match state {
                gst::State::Playing => Err(anyhow::anyhow!("playing failed")),
                gst::State::Null => Err(anyhow::anyhow!("null failed")),
                _ => unreachable!(),
            }
        });

        assert_eq!(states, [gst::State::Playing, gst::State::Null]);
        let message = result.unwrap_err().to_string();
        assert!(message.contains("playing failed"));
        assert!(message.contains("null failed"));
    }

    #[test]
    fn window_pipeline_later_error_combines_with_null_failure() {
        let mut states = Vec::new();

        let result = stop_pipeline_with(Err(anyhow::anyhow!("playback failed")), &mut |state| {
            states.push(state);
            Err(anyhow::anyhow!("null failed"))
        });

        assert_eq!(states, [gst::State::Null]);
        let message = result.unwrap_err().to_string();
        assert!(message.contains("playback failed"));
        assert!(message.contains("null failed"));
    }

    #[test]
    fn timed_pipeline_playing_failure_shuts_down_workers_before_null() {
        gst::init().unwrap();
        let pipeline = gst::Pipeline::new();
        let order = Arc::new(Mutex::new(Vec::new()));
        let shutdown_order = order.clone();
        let state_order = order.clone();

        let result = run_pipeline_while_with_shutdown_and_state(
            &pipeline,
            0,
            None,
            move || {
                shutdown_order.lock().unwrap().push("shutdown");
                Err(anyhow::anyhow!("worker cleanup failed"))
            },
            move |state| {
                state_order.lock().unwrap().push(match state {
                    gst::State::Playing => "playing",
                    gst::State::Null => "null",
                    _ => unreachable!(),
                });
                Err(anyhow::anyhow!(match state {
                    gst::State::Playing => "playing failed",
                    gst::State::Null => "null failed",
                    _ => unreachable!(),
                }))
            },
        );

        assert_eq!(*order.lock().unwrap(), ["playing", "shutdown", "null"]);
        let message = result.unwrap_err().to_string();
        assert!(message.contains("playing failed"));
        assert!(message.contains("worker cleanup failed"));
        assert!(message.contains("null failed"));
    }

    #[test]
    fn remaining_peer_review_pipeline_reaches_null_after_cleanup_error() {
        gst::init().unwrap();
        let pipeline = gst::Pipeline::new();

        let result = run_pipeline_while_with_shutdown(&pipeline, 0, None, || {
            Err(anyhow::anyhow!("worker cleanup failed"))
        });

        assert_eq!(pipeline.current_state(), gst::State::Null);
        assert!(result
            .unwrap_err()
            .to_string()
            .contains("worker cleanup failed"));
    }

    #[test]
    fn watch_accepts_any_language_the_client_or_a_person_passes() {
        // A tag this build does not know must open the viewer in another
        // language, not refuse to start it.
        for (args, expected) in [
            (vec![], None),
            (vec!["--language", "pt-BR"], Some("pt-BR")),
            (vec!["--language", "fr-FR"], Some("fr-FR")),
        ] {
            let mut full = vec!["orange", "watch", "--code", "ABC-234"];
            full.extend(args);
            let Command::Watch { language, .. } = Cli::try_parse_from(full).unwrap().command else {
                panic!("not a watch command");
            };
            assert_eq!(language.as_deref(), expected);
        }
    }

    #[test]
    fn closed_playback_pipeline_reaches_null_before_owner_drop() {
        gst::init().unwrap();
        let owner = crate::window::PlaybackWindow::spawn(
            "orange pipeline cleanup test",
            crate::window::PlaybackProfile::FriendViewer { cascade: 0 },
        )
        .unwrap();
        let playback = owner.handle();
        let hwnd = playback.hwnd().unwrap();
        // SAFETY: the owner remains in this scope, and WM_CLOSE only hides the
        // window while reserving the HWND for pipeline teardown.
        let _ = unsafe {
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
        assert!(!playback.is_alive());
        let pipeline = gst::Pipeline::new();
        let source = gst::ElementFactory::make("fakesrc")
            .property("num-buffers", 1i32)
            .build()
            .unwrap();
        let sink = gst::ElementFactory::make("fakesink").build().unwrap();
        pipeline.add_many([&source, &sink]).unwrap();
        source.link(&sink).unwrap();

        run_pipeline_while(&pipeline, 30, Some(&playback)).unwrap();

        assert_eq!(pipeline.current_state(), gst::State::Null);
        drop(owner);
    }
}
