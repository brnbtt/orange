//! Asking Windows for captured frames as often as the stream needs them.
//!
//! Since Windows 11 24H2 a Windows Graphics Capture session delivers at most
//! about one frame every 16.6 ms unless the application sets its
//! `MinUpdateInterval`. Delivery then lands on the next display refresh, so
//! the rate a host reached depended on its monitor: measured here, a 240 fps
//! source captured at 60, 120 and 240 fps always arrived at 59.8 on a 239 Hz
//! display. The same rounding gives 55 on 165 Hz and 48 on 144 Hz, and viewers
//! of other hosts had logged a steady 54 to 55.
//!
//! `d3d11screencapturesrc` neither sets the interval nor exposes its session
//! (still true of GStreamer's main branch when this was written). The session
//! object does come from a COM class whose method table is shared by every
//! session of that class in the process, so this replaces the `StartCapture`
//! entry with one that sets the documented property and then starts the capture
//! as before. Windows and screens are captured by separate classes, each with
//! its own table. This affects this process only, and if anything about it is
//! unavailable the capture is left exactly as GStreamer configured it. Remove
//! this once GStreamer can set the interval itself.

use anyhow::{Context, Result};
use std::ffi::c_void;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::OnceLock;
use windows::core::{IUnknown, Interface, HRESULT, PCWSTR};
use windows::Foundation::TimeSpan;
use windows::Graphics::Capture::{
    Direct3D11CaptureFramePool, GraphicsCaptureItem, GraphicsCaptureSession,
    IGraphicsCaptureSession_Vtbl,
};
use windows::Graphics::DirectX::Direct3D11::IDirect3DDevice;
use windows::Graphics::DirectX::DirectXPixelFormat;
use windows::Win32::Foundation::{HMODULE, HWND, POINT};
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_WARP;
use windows::Win32::Graphics::Direct3D11::{
    D3D11CreateDevice, D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_SDK_VERSION,
};
use windows::Win32::Graphics::Dxgi::IDXGIDevice;
use windows::Win32::Graphics::Gdi::{MonitorFromPoint, MONITOR_DEFAULTTOPRIMARY};
use windows::Win32::System::LibraryLoader::{
    GetModuleHandleExW, GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS, GET_MODULE_HANDLE_EX_FLAG_PIN,
};
use windows::Win32::System::Memory::{VirtualProtect, PAGE_PROTECTION_FLAGS, PAGE_READWRITE};
use windows::Win32::System::WinRT::Direct3D11::CreateDirect3D11DeviceFromDXGIDevice;
use windows::Win32::System::WinRT::Graphics::Capture::IGraphicsCaptureItemInterop;

type StartCapture = unsafe extern "system" fn(*mut c_void) -> HRESULT;

/// In 100 ns units, as the property takes it.
static INTERVAL: AtomicI64 = AtomicI64::new(0);

struct SessionClass {
    original: OnceLock<StartCapture>,
    installed: OnceLock<std::result::Result<(), String>>,
    replacement: StartCapture,
}

impl SessionClass {
    const fn new(replacement: StartCapture) -> Self {
        Self {
            original: OnceLock::new(),
            installed: OnceLock::new(),
            replacement,
        }
    }
}

static WINDOWS: SessionClass = SessionClass::new(start_window_capture);
static SCREENS: SessionClass = SessionClass::new(start_screen_capture);

/// Half the frame interval.
///
/// Asking for exactly the stream's interval would still be rounded up to the
/// next refresh and lose frames the same way. The capture source keeps a
/// single frame and reads it at the stream's rate, so asking twice as often
/// does not make it copy twice as many.
fn interval_for(fps: u32) -> i64 {
    10_000_000 / i64::from(fps.max(1)) / 2
}

/// Make captures of windows, or of the screen when `hwnd` is zero, started from
/// now on deliver at least `fps` frames a second. Returns why not when Windows
/// or the capture class does not allow it.
pub(crate) fn request(hwnd: isize, fps: u32) -> std::result::Result<(), String> {
    INTERVAL.store(interval_for(fps), Ordering::Release);
    let class = if hwnd == 0 { &SCREENS } else { &WINDOWS };
    class
        .installed
        .get_or_init(|| install(class, hwnd).map_err(|error| format!("{error:#}")))
        .clone()
}
/// A session that is never started, only used to find the shared method table.
fn template_session(hwnd: isize) -> Result<GraphicsCaptureSession> {
    let mut device = None;
    // SAFETY: a software device with no adapter or window; the only output
    // pointer is a live local.
    unsafe {
        D3D11CreateDevice(
            None,
            D3D_DRIVER_TYPE_WARP,
            HMODULE::default(),
            D3D11_CREATE_DEVICE_BGRA_SUPPORT,
            None,
            D3D11_SDK_VERSION,
            Some(&mut device),
            None,
            None,
        )
    }
    .context("no software device")?;
    let device: IDXGIDevice = device.context("no software device")?.cast()?;
    // SAFETY: the DXGI device outlives the call, which takes its own reference.
    let device: IDirect3DDevice =
        unsafe { CreateDirect3D11DeviceFromDXGIDevice(&device) }?.cast()?;
    let interop = windows::core::factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>()?;
    // SAFETY: a stale window or missing monitor is reported as an error; the
    // handles are not dereferenced here.
    let item: GraphicsCaptureItem = unsafe {
        if hwnd == 0 {
            interop.CreateForMonitor(MonitorFromPoint(POINT::default(), MONITOR_DEFAULTTOPRIMARY))
        } else {
            interop.CreateForWindow(HWND(hwnd as *mut _))
        }
    }?;
    let pool = Direct3D11CaptureFramePool::CreateFreeThreaded(
        &device,
        DirectXPixelFormat::B8G8R8A8UIntNormalized,
        1,
        item.Size()?,
    )?;
    Ok(pool.CreateCaptureSession(&item)?)
}

fn install(class: &SessionClass, hwnd: isize) -> Result<()> {
    let session = template_session(hwnd).context("no capture session")?;
    session
        .MinUpdateInterval()
        .context("this Windows version has no capture interval")?;

    // SAFETY: a COM interface pointer points at its method table pointer, and
    // `GraphicsCaptureSession` is this class's `IGraphicsCaptureSession`.
    let entry = unsafe {
        let table = *(session.as_raw() as *mut *mut IGraphicsCaptureSession_Vtbl);
        std::ptr::addr_of_mut!((*table).StartCapture)
    };
    let mut module = HMODULE::default();
    // SAFETY: `entry` lies inside the module that implements the class. Pinning
    // it keeps the replaced entry valid after the template session is gone.
    unsafe {
        GetModuleHandleExW(
            GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_PIN,
            PCWSTR(entry as *const u16),
            &mut module,
        )
    }
    .context("the capture class is not in a module")?;

    // SAFETY: `entry` is a live, aligned method table entry. The original is
    // published before the replacement can be reached, and the page stays
    // readable throughout, so a concurrent caller sees one or the other.
    unsafe {
        let _ = class.original.set(entry.read());
        let size = std::mem::size_of::<StartCapture>();
        let mut previous = PAGE_PROTECTION_FLAGS::default();
        VirtualProtect(entry.cast(), size, PAGE_READWRITE, &mut previous)
            .context("the capture method table is not writable")?;
        entry.write_volatile(class.replacement);
        let _ = VirtualProtect(entry.cast(), size, previous, &mut previous);
    }
    Ok(())
}

unsafe extern "system" fn start_window_capture(this: *mut c_void) -> HRESULT {
    // SAFETY: COM calls this with a live session of this class.
    unsafe { start_capture(&WINDOWS, this) }
}

unsafe extern "system" fn start_screen_capture(this: *mut c_void) -> HRESULT {
    // SAFETY: COM calls this with a live session of this class.
    unsafe { start_capture(&SCREENS, this) }
}

unsafe fn start_capture(class: &SessionClass, this: *mut c_void) -> HRESULT {
    let duration = TimeSpan {
        Duration: INTERVAL.load(Ordering::Acquire),
    };
    // SAFETY: the caller passes a live session, borrowed for the call.
    let applied = unsafe { IUnknown::from_raw_borrowed(&this) }.and_then(|session| {
        let session = session.cast::<GraphicsCaptureSession>().ok()?;
        session.SetMinUpdateInterval(duration).ok()?;
        Some(session.MinUpdateInterval().ok()?.Duration)
    });
    // A refusal leaves Windows' own interval, which still captures.
    crate::media_diagnostics::emit_diagnostic(
        "capture-interval",
        "host",
        serde_json::json!({
            "requested_us": duration.Duration / 10,
            "applied_us": applied.map(|interval| interval / 10),
        }),
    );
    let original = class
        .original
        .get()
        .expect("published before the replacement");
    // SAFETY: the untouched argument goes to the implementation it was for.
    unsafe { original(this) }
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::pipeline::{build_capture_chain, CaptureSettings};
    use gst::prelude::*;
    use gstreamer as gst;
    use gstreamer_video::prelude::VideoOverlayExtManual;
    use std::sync::atomic::AtomicU64;
    use std::sync::Arc;
    use std::time::Duration;

    #[test]
    fn the_requested_interval_never_rounds_past_a_frame() {
        // Windows delivers on the first refresh after the interval. Waiting a
        // whole frame first gave 55 fps at 165 Hz and 48 at 144 Hz.
        for fps in [30, 60, 120] {
            let frame = 1.0 / f64::from(fps);
            for refresh in [60.0, 75.0, 120.0, 144.0, 165.0, 180.0, 240.0, 360.0] {
                if refresh < f64::from(fps) {
                    continue;
                }
                let interval = interval_for(fps) as f64 / 1e7;
                let delivered = (interval * refresh - 1e-6).ceil() / refresh;
                assert!(
                    delivered <= frame + 1e-6,
                    "{fps} fps at {refresh} Hz would arrive every {delivered}s"
                );
            }
        }
    }

    /// Frames a second the real capture source delivers from a window that
    /// repaints at 240 fps.
    fn captured_rate(screen: bool, fps: u32, request_interval: bool) -> f64 {
        let owner = crate::window::PlaybackWindow::spawn(
            "orange capture interval test",
            crate::window::PlaybackProfile::FriendViewer { cascade: 0 },
        )
        .unwrap();
        let playback = owner.handle();
        playback.reveal();
        let hwnd = playback.hwnd().unwrap();
        let source = gst::parse::launch(
            "videotestsrc is-live=true pattern=ball \
             ! video/x-raw,format=BGRA,width=640,height=360,framerate=240/1 \
             ! d3d11upload ! d3d11videosink name=shown sync=true",
        )
        .unwrap()
        .downcast::<gst::Pipeline>()
        .unwrap();
        // SAFETY: the owner outlives both pipelines, which are stopped below.
        unsafe {
            source
                .by_name("shown")
                .unwrap()
                .dynamic_cast_ref::<gstreamer_video::VideoOverlay>()
                .unwrap()
                .set_window_handle(hwnd as usize)
        };
        source.set_state(gst::State::Playing).unwrap();
        std::thread::sleep(Duration::from_millis(500));

        let hwnd = if screen { 0 } else { hwnd };
        if request_interval {
            request(hwnd, fps).expect("this Windows version cannot set the interval");
        }
        let chain = build_capture_chain(&CaptureSettings {
            hwnd,
            fps,
            ..CaptureSettings::default()
        });
        let capture = gst::parse::launch(&format!(
            "{} ! fakesink sync=false",
            chain.split(" ! queue").next().unwrap()
        ))
        .unwrap()
        .downcast::<gst::Pipeline>()
        .unwrap();
        let frames = Arc::new(AtomicU64::new(0));
        let counted = frames.clone();
        capture
            .by_name("stream-capture")
            .unwrap()
            .static_pad("src")
            .unwrap()
            .add_probe(gst::PadProbeType::BUFFER, move |_, _| {
                counted.fetch_add(1, Ordering::Relaxed);
                gst::PadProbeReturn::Ok
            });
        capture.set_state(gst::State::Playing).unwrap();
        std::thread::sleep(Duration::from_secs(1));
        frames.store(0, Ordering::Relaxed);
        let started = std::time::Instant::now();
        std::thread::sleep(Duration::from_secs(4));
        let rate = frames.load(Ordering::Relaxed) as f64 / started.elapsed().as_secs_f64();
        capture.set_state(gst::State::Null).unwrap();
        source.set_state(gst::State::Null).unwrap();
        rate
    }

    #[test]
    #[ignore = "requires a visible Windows desktop above 120 Hz and D3D11 hardware"]
    fn capture_reaches_the_requested_rate_instead_of_windows_default() {
        gst::init().unwrap();
        crate::window::set_dpi_aware();
        for screen in [false, true] {
            let [before_60, before_120] = [60, 120].map(|fps| captured_rate(screen, fps, false));
            let [at_60, at_120] = [60, 120].map(|fps| captured_rate(screen, fps, true));
            println!(
                "{}: 60 fps {before_60:.1} -> {at_60:.1}, 120 fps {before_120:.1} -> {at_120:.1}",
                if screen { "screen" } else { "window" }
            );
            assert!(at_120 > 115.0, "120 fps captured at {at_120:.1}");
            assert!(at_60 > 59.5, "60 fps captured at {at_60:.1}");
        }
    }
}
