//! A small always-mixing output, so cues overlap instead of cutting each other.
//!
//! `PlaySound` has one slot per process: a second cue stops the first wherever
//! its waveform happens to be, and that hard stop is itself an audible click.
//! Pressing two controls in quick succession clicked every time. Here each
//! cue is a voice summed into one waveOut stream, a cue repeated before it
//! finished fades its earlier copy out over a few milliseconds instead of
//! chopping it, and the sum goes through a soft limiter so stacked cues can
//! never clip.
//!
//! The device is opened on the first cue and closed again after two seconds
//! of silence, so an idle app holds no audio stream open (an open stream can
//! keep some machines from sleeping).

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Condvar, Mutex, OnceLock};
use windows::core::{PCWSTR, PSTR};
use windows::Win32::Foundation::CloseHandle;
use windows::Win32::Media::Audio::{
    waveOutClose, waveOutOpen, waveOutPrepareHeader, waveOutReset, waveOutUnprepareHeader,
    waveOutWrite, CALLBACK_EVENT, HWAVEOUT, WAVEFORMATEX, WAVEHDR, WAVE_FORMAT_PCM, WAVE_MAPPER,
    WHDR_DONE,
};
use windows::Win32::System::Threading::{CreateEventW, WaitForSingleObject};

const RATE: u32 = 44_100;
/// 10 ms blocks, four in flight: about 40 ms from a call to the speaker on
/// top of the device's own buffering, close to what `PlaySound` managed.
const BLOCK: usize = 441;
const BLOCKS: usize = 4;
/// Silence, in blocks, before the device is released.
const IDLE_BLOCKS: u32 = 200;
/// How quickly a replaced copy of a cue fades out: long enough to be
/// click-free, short enough that it reads as the new press taking over.
const HANDOFF: usize = 330;
/// More than this many sounding at once is noise, not information.
const MAX_VOICES: usize = 6;

struct Voice {
    /// The cue's PCM bytes, 16-bit little-endian mono.
    pcm: &'static [u8],
    position: usize,
    gain: f32,
    /// Samples left in a fade-out, out of `HANDOFF`.
    fading: Option<usize>,
}

impl Voice {
    fn identity(&self) -> *const u8 {
        self.pcm.as_ptr()
    }

    fn finished(&self) -> bool {
        self.position * 2 >= self.pcm.len() || self.fading == Some(0)
    }

    fn fade(&mut self) {
        if self.fading.is_none() {
            self.fading = Some(HANDOFF);
        }
    }
}

static VOICES: Mutex<Vec<Voice>> = Mutex::new(Vec::new());
static WAKE: Condvar = Condvar::new();
static UNAVAILABLE: AtomicBool = AtomicBool::new(false);
static WORKER: OnceLock<bool> = OnceLock::new();

/// Whether the mixer can play; false once the device has refused to open,
/// and the caller should fall back to `PlaySound`.
pub(super) fn available() -> bool {
    !UNAVAILABLE.load(Ordering::Relaxed)
        && *WORKER.get_or_init(|| {
            std::thread::Builder::new()
                .name("orange-sound-mixer".into())
                .spawn(run)
                .is_ok()
        })
}

/// Start a cue. `pcm` is the data chunk of one of the cue WAVs.
pub(super) fn play(pcm: &'static [u8], gain: f32) -> bool {
    if !available() {
        return false;
    }
    let mut voices = VOICES.lock().unwrap_or_else(|error| error.into_inner());
    for voice in voices
        .iter_mut()
        .filter(|voice| voice.identity() == pcm.as_ptr())
    {
        voice.fade();
    }
    let sounding = voices.iter().filter(|voice| voice.fading.is_none()).count();
    if sounding >= MAX_VOICES {
        if let Some(oldest) = voices.iter_mut().find(|voice| voice.fading.is_none()) {
            oldest.fade();
        }
    }
    voices.push(Voice {
        pcm,
        position: 0,
        gain,
        fading: None,
    });
    WAKE.notify_one();
    true
}

fn run() {
    loop {
        {
            let mut voices = VOICES.lock().unwrap_or_else(|error| error.into_inner());
            while voices.is_empty() {
                voices = WAKE.wait(voices).unwrap_or_else(|error| error.into_inner());
            }
        }
        if !stream() {
            UNAVAILABLE.store(true, Ordering::Relaxed);
            VOICES
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .clear();
            return;
        }
    }
}

/// Mix the next block of every voice into `out`, dropping finished voices.
/// Returns whether anything was audible.
fn mix(out: &mut [i16]) -> bool {
    let mut sum = [0.0_f32; BLOCK];
    let mut voices = VOICES.lock().unwrap_or_else(|error| error.into_inner());
    for voice in voices.iter_mut() {
        for slot in sum.iter_mut() {
            let byte = voice.position * 2;
            if byte + 1 >= voice.pcm.len() || voice.fading == Some(0) {
                break;
            }
            let mut sample =
                f32::from(i16::from_le_bytes([voice.pcm[byte], voice.pcm[byte + 1]])) / 32_768.0;
            if let Some(left) = voice.fading.as_mut() {
                let level = *left as f32 / HANDOFF as f32;
                sample *= level * level;
                *left -= 1;
            }
            *slot += sample * voice.gain;
            voice.position += 1;
        }
    }
    voices.retain(|voice| !voice.finished());
    let audible = !voices.is_empty() || sum.iter().any(|sample| *sample != 0.0);
    drop(voices);
    for (out, sample) in out.iter_mut().zip(sum) {
        *out = (limit(sample) * 32_767.0) as i16;
    }
    audible
}

/// Transparent below 0.8 of full scale, then bending smoothly toward 1.0, so
/// several cues landing on the same instant thicken instead of clipping.
fn limit(sample: f32) -> f32 {
    const KNEE: f32 = 0.8;
    let magnitude = sample.abs();
    if magnitude <= KNEE {
        sample
    } else {
        sample.signum() * (KNEE + (1.0 - KNEE) * ((magnitude - KNEE) / (1.0 - KNEE)).tanh())
    }
}

/// Run one device session: open, play until silent for a while, close.
/// False only when the device could not be opened at all.
fn stream() -> bool {
    // SAFETY: the event, device, headers and buffers all live on this stack
    // frame (the buffers are boxed so their addresses never move) and are
    // reset, unprepared and closed before it returns.
    unsafe {
        let Ok(event) = CreateEventW(None, false, false, PCWSTR::null()) else {
            return false;
        };
        let format = WAVEFORMATEX {
            wFormatTag: WAVE_FORMAT_PCM as u16,
            nChannels: 1,
            nSamplesPerSec: RATE,
            nAvgBytesPerSec: RATE * 2,
            nBlockAlign: 2,
            wBitsPerSample: 16,
            cbSize: 0,
        };
        let mut device = HWAVEOUT::default();
        if waveOutOpen(
            Some(&mut device),
            WAVE_MAPPER,
            &format,
            Some(event.0 as usize),
            None,
            CALLBACK_EVENT,
        ) != 0
        {
            let _ = CloseHandle(event);
            return false;
        }

        let mut buffers: Vec<Box<[i16; BLOCK]>> =
            (0..BLOCKS).map(|_| Box::new([0; BLOCK])).collect();
        let mut headers: Box<[WAVEHDR; BLOCKS]> =
            Box::new(std::array::from_fn(|_| WAVEHDR::default()));
        let header_size = std::mem::size_of::<WAVEHDR>() as u32;
        for (header, buffer) in headers.iter_mut().zip(buffers.iter_mut()) {
            header.lpData = PSTR(buffer.as_mut_ptr().cast());
            header.dwBufferLength = (BLOCK * 2) as u32;
            waveOutPrepareHeader(device, header, header_size);
            mix(&mut buffer[..]);
            waveOutWrite(device, header, header_size);
        }

        let mut silent = 0;
        while silent < IDLE_BLOCKS {
            let _ = WaitForSingleObject(event, 100);
            for (header, buffer) in headers.iter_mut().zip(buffers.iter_mut()) {
                if header.dwFlags & WHDR_DONE == 0 {
                    continue;
                }
                if mix(&mut buffer[..]) {
                    silent = 0;
                } else {
                    silent += 1;
                }
                header.dwFlags &= !WHDR_DONE;
                waveOutWrite(device, header, header_size);
            }
        }

        waveOutReset(device);
        for header in headers.iter_mut() {
            waveOutUnprepareHeader(device, header, header_size);
        }
        waveOutClose(device);
        let _ = CloseHandle(event);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_limiter_is_transparent_for_one_cue_and_never_exceeds_full_scale() {
        // A single cue peaks at 0.36 and must pass untouched; any number of
        // them landing together must stay inside full scale.
        assert_eq!(limit(0.36), 0.36);
        assert_eq!(limit(-0.5), -0.5);
        for stacked in [0.9_f32, 1.5, 3.0, 10.0] {
            assert!(limit(stacked) <= 1.0 && limit(stacked) > 0.8, "{stacked}");
            assert!(limit(-stacked) >= -1.0, "{stacked}");
        }
    }

    #[test]
    fn a_replaced_voice_fades_out_instead_of_stopping_dead() {
        // A hard stop mid-waveform is the click this module exists to remove.
        static PCM: [u8; 4_000] = [0x40; 4_000];
        let mut voice = Voice {
            pcm: &PCM,
            position: 0,
            gain: 1.0,
            fading: None,
        };
        voice.fade();
        assert_eq!(voice.fading, Some(HANDOFF));
        assert!(!voice.finished());
    }
}
