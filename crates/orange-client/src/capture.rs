//! Window thumbnails.
//!
//! Captured with `PrintWindow`, which asks a window to draw itself into a
//! device context. `PW_RENDERFULLCONTENT` is what makes it work for modern
//! composited and hardware-accelerated windows; without it many apps come back
//! blank.
//!
//! This is a still, taken on demand. Live previews would mean DWM thumbnails,
//! which are composited by the system into a target region and do not
//! cooperate with GPUI's renderer.

use gpui::{App, RenderImage, Window};
use image::imageops::FilterType;
use image::{Frame, ImageBuffer, Rgba, RgbaImage};
use std::cell::RefCell;
use std::sync::Arc;
use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::Graphics::Gdi::{
    BitBlt, CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, GdiFlush, GetDC,
    ReleaseDC, SelectObject, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, HBITMAP, HDC,
    HGDIOBJ, SRCCOPY,
};
use windows::Win32::Storage::Xps::{PrintWindow, PRINT_WINDOW_FLAGS};
use windows::Win32::UI::WindowsAndMessaging::{
    GetSystemMetrics, GetWindowRect, SM_CXSCREEN, SM_CYSCREEN,
};

/// Render the full window including hardware-accelerated content.
const PW_RENDERFULLCONTENT: PRINT_WINDOW_FLAGS = PRINT_WINDOW_FLAGS(0x0000_0002);

/// Raw thumbnail pixels: width, height, BGRA bytes.
///
/// Deliberately not a `RenderImage`: capture runs on a background thread, and
/// keeping the result as plain data avoids requiring GPUI's image types to be
/// `Send`. The UI thread turns it into an image when it arrives.
pub type Thumbnail = (u32, u32, Vec<u8>);

pub fn screen_size() -> Option<(i32, i32)> {
    let width = unsafe { GetSystemMetrics(SM_CXSCREEN) };
    let height = unsafe { GetSystemMetrics(SM_CYSCREEN) };
    (width > 0 && height > 0).then_some((width, height))
}

/// Capture a window and scale it to fit within `max_w` x `max_h`.
///
/// Returns `None` for windows that refuse to draw, which is common enough
/// (elevated processes, some protected surfaces) that callers must have a
/// fallback rather than treating it as an error.
pub fn thumbnail(hwnd: isize, max_w: u32, max_h: u32) -> Option<Thumbnail> {
    let hwnd = HWND(hwnd as *mut _);

    let (width, height) = unsafe {
        let mut rect = RECT::default();
        GetWindowRect(hwnd, &mut rect).ok()?;
        (
            (rect.right - rect.left).max(0) as u32,
            (rect.bottom - rect.top).max(0) as u32,
        )
    };
    if width == 0 || height == 0 || width > 16_384 || height > 16_384 {
        return None;
    }

    unsafe {
        capture_scaled(width, height, max_w, max_h, |dc, _| {
            PrintWindow(hwnd, dc, PW_RENDERFULLCONTENT).as_bool()
        })
    }
}

/// Capture the whole primary screen, for the "Entire screen" option.
pub fn screen_thumbnail(max_w: u32, max_h: u32) -> Option<Thumbnail> {
    let (width, height) = screen_size()?;
    unsafe {
        capture_scaled(width as u32, height as u32, max_w, max_h, |dc, screen| {
            // BitBlt from the screen rather than PrintWindow: there is no single
            // window to ask, and this composites whatever is actually on display.
            BitBlt(dc, 0, 0, width, height, Some(screen), 0, 0, SRCCOPY).is_ok()
        })
    }
}

thread_local! {
    /// Images the app has let go of whose GPU copies still have to be freed.
    static RETIRED: RefCell<Vec<Arc<RenderImage>>> = const { RefCell::new(Vec::new()) };
}

/// Mark images as finished with. Must run on the UI thread.
///
/// Dropping the last `Arc` is not enough: GPUI keeps an image's pixels in the
/// window's texture atlas until told otherwise, so every visit to the share
/// picker left a full set of window previews in GPU memory for the life of
/// the process. An image still on screen elsewhere is simply uploaded again.
pub fn retire_images(images: impl IntoIterator<Item = Arc<RenderImage>>) {
    RETIRED.with(|retired| retired.borrow_mut().extend(images));
}

/// Free retired images. Call at the start of a render, so the scene that still
/// refers to them is replaced before it can be presented again.
pub fn release_retired_images(window: &mut Window, cx: &mut App) {
    for image in RETIRED.with(|retired| std::mem::take(&mut *retired.borrow_mut())) {
        cx.drop_image(image, Some(window));
    }
}

#[cfg(test)]
pub fn retired_image_count() -> usize {
    RETIRED.with(|retired| retired.borrow().len())
}

/// Turn captured pixels into something GPUI can draw. Must run on the UI thread.
pub fn to_image(thumb: Thumbnail) -> Option<Arc<RenderImage>> {
    let (w, h, bytes) = thumb;
    let image = RgbaImage::from_raw(w, h, bytes)?;
    Some(Arc::new(RenderImage::new(vec![Frame::new(image)])))
}

/// Let `draw` fill a top-down 32-bit DIB, then scale the result to fit within
/// `max_w` x `max_h`. `draw` receives the DIB's memory DC and the screen DC.
///
/// The scaler reads the DIB section in place. Both capture paths used to copy
/// it into a `Vec` first: one extra full-resolution allocation per window,
/// 8 MB at 1080p and 33 MB at 4K, to produce a 320x180 card.
unsafe fn capture_scaled(
    width: u32,
    height: u32,
    max_w: u32,
    max_h: u32,
    draw: impl FnOnce(HDC, HDC) -> bool,
) -> Option<Thumbnail> {
    let screen_dc = GetDC(None);
    let mem_dc = CreateCompatibleDC(Some(screen_dc));

    let info = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: width as i32,
            // Negative height requests top-down rows, matching image layout.
            biHeight: -(height as i32),
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };

    let mut bits: *mut std::ffi::c_void = std::ptr::null_mut();
    let bitmap: HBITMAP =
        match CreateDIBSection(Some(mem_dc), &info, DIB_RGB_COLORS, &mut bits, None, 0) {
            Ok(bitmap) => bitmap,
            Err(_) => {
                let _ = DeleteDC(mem_dc);
                ReleaseDC(None, screen_dc);
                return None;
            }
        };

    let previous = SelectObject(mem_dc, HGDIOBJ(bitmap.0));
    let drawn = draw(mem_dc, screen_dc);
    // GDI may batch the drawing call. A DIB section's bits are only
    // guaranteed complete once the batch is flushed.
    let _ = GdiFlush();

    let result = if drawn && !bits.is_null() {
        // SAFETY: the DIB section owns width * height 32-bit pixels at `bits`
        // until DeleteObject below, and nothing else writes to it meanwhile.
        let pixels =
            std::slice::from_raw_parts_mut(bits.cast::<u8>(), width as usize * height as usize * 4);
        // Many windows draw with a zero alpha channel, which would render the
        // thumbnail invisible. Opaque is the only sensible interpretation.
        for pixel in pixels.as_chunks_mut::<4>().0 {
            pixel[3] = 255;
        }
        // The buffer is BGRA, which is the order GPUI's renderer expects, so
        // it is deliberately *not* converted to RGBA here.
        ImageBuffer::<Rgba<u8>, &[u8]>::from_raw(width, height, &*pixels).map(|image| {
            let scale = (max_w as f32 / width as f32)
                .min(max_h as f32 / height as f32)
                .min(1.0);
            let (tw, th) = (
                ((width as f32 * scale) as u32).max(1),
                ((height as f32 * scale) as u32).max(1),
            );
            let scaled = image::imageops::resize(&image, tw, th, FilterType::Triangle);
            (tw, th, scaled.into_raw())
        })
    } else {
        None
    };

    SelectObject(mem_dc, previous);
    let _ = DeleteObject(HGDIOBJ(bitmap.0));
    let _ = DeleteDC(mem_dc);
    ReleaseDC(None, screen_dc);
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::Foundation::COLORREF;
    use windows::Win32::Graphics::Gdi::{CreateSolidBrush, FillRect};

    #[test]
    fn a_capture_is_scaled_from_the_dib_as_opaque_bgra() {
        // Scaling now reads the DIB section in place rather than a copy.
        // GDI fills leave alpha at zero, which must still come out opaque, and
        // the drawn colour must arrive in GPUI's BGRA byte order.
        let thumbnail = unsafe {
            capture_scaled(640, 360, 320, 180, |dc, _| {
                let brush = CreateSolidBrush(COLORREF(0x0000_00FF)); // red, as 0x00BBGGRR
                let area = RECT {
                    left: 0,
                    top: 0,
                    right: 640,
                    bottom: 360,
                };
                let filled = FillRect(dc, &area, brush) != 0;
                let _ = DeleteObject(brush.into());
                filled
            })
        };
        let (width, height, pixels) = thumbnail.expect("a memory DC capture");
        assert_eq!((width, height), (320, 180));
        assert_eq!(pixels.len(), 320 * 180 * 4);
        assert!(pixels
            .as_chunks::<4>()
            .0
            .iter()
            .all(|pixel| *pixel == [0, 0, 255, 255]));
    }

    #[test]
    fn a_window_that_refuses_to_draw_has_no_thumbnail() {
        assert!(unsafe { capture_scaled(64, 64, 32, 32, |_, _| false) }.is_none());
    }
}
