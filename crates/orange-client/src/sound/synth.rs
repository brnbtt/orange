//! The one instrument every cue is played on, and the small room it sits in.
//!
//! Every sound in Orange is the same deep wooden "thock" - a felt-tipped strike
//! on a hollow block, an octave below the first knock the app shipped with -
//! played at different pitches. Cues used to mix a mallet bell for stream
//! events with a wooden knock for the interface, and the two families never
//! sounded like they belonged to one app. One voice, one key (D major
//! pentatonic, so any two cues heard back to back agree), and the meaning
//! carried by pitch, count and direction instead.

use std::f32::consts::TAU;

pub(super) const SAMPLE_RATE: f32 = 44_100.0;

pub(super) fn samples_for_ms(ms: u32) -> usize {
    (SAMPLE_RATE * ms as f32 / 1000.0) as usize
}

/// One strike of the block.
#[derive(Clone, Copy)]
pub(super) struct Knock {
    pub at_ms: u32,
    pub hz: f32,
    pub level: f32,
}

/// The block's modes: ratio to the fundamental, level, and decay in seconds.
/// The second mode is what a laptop speaker actually plays of the lower
/// pitches, so it stays strong enough to carry the note on its own.
pub(super) const PARTIALS: [(f32, f32, f32); 3] =
    [(1.0, 1.0, 0.038), (2.4, 0.22, 0.014), (3.9, 0.05, 0.007)];
/// The hollow body, an octave down and gone in a few hundred samples: the
/// weight behind the "thock".
const BODY: (f32, f32) = (0.55, 0.020);
/// A struck block starts sharp and settles; the bend is most of what makes
/// this read as wood rather than as a sine with an envelope.
const BEND: f32 = 0.16;
/// The felt tip: a few milliseconds of soft, low-passed noise at contact.
const FELT: f32 = 0.18;
const LENGTH_MS: u32 = 90;
/// A strike is cut off at 90 ms even though its fundamental is still ringing.
/// Taper only the end so that cutoff does not introduce a click inside a cue.
const RELEASE_MS: u32 = 12;
/// A raised-cosine onset, long enough that no strike starts with a step.
const ONSET_S: f32 = 0.0012;

impl Knock {
    pub(super) fn end_ms(&self) -> u32 {
        self.at_ms + LENGTH_MS
    }

    pub(super) fn mix(&self, out: &mut [f32]) {
        let start = samples_for_ms(self.at_ms);
        let length = samples_for_ms(LENGTH_MS);
        let release = samples_for_ms(RELEASE_MS);
        let Some(out) = out.get_mut(start..(start + length).min(out.len())) else {
            return;
        };
        let mut phases = [0.0_f32; PARTIALS.len()];
        let mut body = 0.0_f32;
        // Seeded by the note, so a cue renders identically every time.
        let mut seed = 0x9E37_79B9_u32 ^ (self.hz as u32).wrapping_mul(2_654_435_761) ^ self.at_ms;
        let mut felt = 0.0_f32;
        for (index, sample) in out.iter_mut().enumerate() {
            let t = index as f32 / SAMPLE_RATE;
            let bend = 1.0 + BEND * (-t / 0.005).exp();
            let mut value = 0.0;
            for ((ratio, level, decay), phase) in PARTIALS.iter().zip(&mut phases) {
                *phase = (*phase + TAU * self.hz * ratio * bend / SAMPLE_RATE) % TAU;
                value += level * (-t / decay).exp() * phase.sin();
            }
            body = (body + TAU * self.hz * 0.5 * bend / SAMPLE_RATE) % TAU;
            value += BODY.0 * (-t / BODY.1).exp() * body.sin();
            felt += 0.25 * (white(&mut seed) - felt);
            value += FELT * felt * (-t / 0.0025).exp();
            let release_gain = if index < length - release {
                1.0
            } else {
                let remaining = (length - 1 - index) as f32 / (release - 1) as f32;
                0.5 - 0.5 * (std::f32::consts::PI * remaining).cos()
            };
            *sample += self.level * onset(t) * release_gain * value;
        }
    }
}

fn onset(t: f32) -> f32 {
    if t >= ONSET_S {
        1.0
    } else {
        0.5 - 0.5 * (std::f32::consts::PI * t / ONSET_S).cos()
    }
}

fn white(seed: &mut u32) -> f32 {
    *seed ^= *seed << 13;
    *seed ^= *seed >> 17;
    *seed ^= *seed << 5;
    (*seed as f32 / 2_147_483_648.0) - 1.0
}

/// A small, dark room: four damped combs into two allpasses, after Schroeder.
///
/// Mixed in quietly, it is the difference between a knock that stops and a
/// knock that happened somewhere. Too much smears the rhythm that tells the
/// cues apart, hence a wet level well under the dry one.
pub(super) fn add_room(dry: &mut Vec<f32>, wet: f32, tail_ms: u32) {
    const COMBS: [usize; 4] = [1_031, 1_123, 1_237, 1_327];
    const ALLPASSES: [usize; 2] = [347, 113];
    const FEEDBACK: f32 = 0.70;
    const DAMPING: f32 = 0.38;

    dry.resize(dry.len() + samples_for_ms(tail_ms), 0.0);
    let mut room = vec![0.0_f32; dry.len()];
    for delay in COMBS {
        let mut line = vec![0.0_f32; delay];
        let mut filtered = 0.0_f32;
        for (index, (input, output)) in dry.iter().zip(room.iter_mut()).enumerate() {
            let slot = index % delay;
            let delayed = line[slot];
            filtered = delayed * (1.0 - DAMPING) + filtered * DAMPING;
            line[slot] = input + filtered * FEEDBACK;
            *output += delayed / COMBS.len() as f32;
        }
    }
    for delay in ALLPASSES {
        let mut line = vec![0.0_f32; delay];
        for (index, sample) in room.iter_mut().enumerate() {
            let slot = index % delay;
            let delayed = line[slot];
            line[slot] = *sample + delayed * 0.5;
            *sample = delayed - *sample * 0.5;
        }
    }
    for (sample, reflected) in dry.iter_mut().zip(room) {
        *sample += wet * reflected;
    }
}

/// Bring the loudest sample to `peak` and close the last few milliseconds to
/// zero, so a cue can neither clip nor end on a step.
pub(super) fn finish(mut samples: Vec<f32>, peak: f32, fade_ms: u32) -> Vec<f32> {
    let loudest = samples
        .iter()
        .fold(0.0_f32, |max, sample| max.max(sample.abs()));
    if loudest > 0.0 {
        let gain = peak / loudest;
        for sample in &mut samples {
            *sample *= gain;
        }
    }
    let fade = samples_for_ms(fade_ms).min(samples.len());
    let length = samples.len();
    for (offset, sample) in samples[length - fade..].iter_mut().enumerate() {
        let remaining = (fade - offset - 1) as f32 / fade as f32;
        *sample *= remaining * remaining;
    }
    if let Some(first) = samples.first_mut() {
        *first = 0.0;
    }
    samples
}

/// Wrap PCM samples in the 44-byte canonical WAV header.
pub(super) fn wav(samples: &[f32]) -> Vec<u8> {
    let data_bytes = (samples.len() * 2) as u32;
    let mut out = Vec::with_capacity(44 + data_bytes as usize);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + data_bytes).to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&16u32.to_le_bytes()); // PCM header length
    out.extend_from_slice(&1u16.to_le_bytes()); // uncompressed
    out.extend_from_slice(&1u16.to_le_bytes()); // mono
    out.extend_from_slice(&(SAMPLE_RATE as u32).to_le_bytes());
    out.extend_from_slice(&((SAMPLE_RATE as u32) * 2).to_le_bytes()); // bytes per second
    out.extend_from_slice(&2u16.to_le_bytes()); // bytes per frame
    out.extend_from_slice(&16u16.to_le_bytes()); // bits per sample
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_bytes.to_le_bytes());
    for sample in samples {
        let clamped = sample.clamp(-1.0, 1.0);
        out.extend_from_slice(&((clamped * f32::from(i16::MAX)) as i16).to_le_bytes());
    }
    out
}
