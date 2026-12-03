//! The two instruments every cue is played on, and the small room they share.
//!
//! The previous cues were built from filtered noise and inharmonic modes, the
//! recipe for a "click". Clicks are easy to make audible and hard to make
//! pleasant: every one is mostly transient, so the ear hears texture rather
//! than a note, and a dozen variants still read as the same tick. These are
//! notes instead. A soft mallet on a tuned bar carries the moments that matter
//! (going live, a friend arriving), and a short wooden knock carries the few
//! interface actions that still make a sound.

use std::f32::consts::TAU;

pub(super) const SAMPLE_RATE: f32 = 44_100.0;

pub(super) fn samples_for_ms(ms: u32) -> usize {
    (SAMPLE_RATE * ms as f32 / 1000.0) as usize
}

/// A mallet on a tuned bar: a clear fundamental, a quiet octave for warmth and
/// the bar's bright fourth partial, which is what makes the strike sparkle and
/// keeps the note legible on a laptop speaker without making it shrill.
#[derive(Clone, Copy)]
pub(super) struct Bell {
    pub at_ms: u32,
    pub hz: f32,
    pub level: f32,
    /// Seconds for the fundamental to fall by 1/e. The upper partials die
    /// proportionally faster, so a long ring stays round rather than tinny.
    pub ring: f32,
}

/// A short knock on a hollow wooden block, with a brief downward bend in
/// pitch and a soft low body underneath: the "thoc" rather than the "tick".
#[derive(Clone, Copy)]
pub(super) struct Knock {
    pub at_ms: u32,
    pub hz: f32,
    pub level: f32,
}

/// Each partial: frequency ratio, level, and its decay relative to the ring.
const BELL_PARTIALS: [(f32, f32, f32); 4] = [
    (1.0, 1.0, 1.0),
    (2.0, 0.10, 0.55),
    (3.93, 0.16, 0.22),
    (9.2, 0.035, 0.07),
];

/// A wood block's modes sit at roughly 1 : 2.6 : 4.3 of the fundamental.
const KNOCK_PARTIALS: [(f32, f32, f32); 3] =
    [(1.0, 1.0, 0.030), (2.6, 0.32, 0.012), (4.3, 0.09, 0.006)];

/// How long a raised-cosine onset takes. Long enough that no note starts with
/// a step, short enough that the strike still lands on the beat.
const ONSET_S: f32 = 0.0016;

impl Bell {
    /// How long until this note is effectively silent (-43 dB), from the
    /// cue's start.
    pub(super) fn end_ms(&self) -> u32 {
        self.at_ms + (self.ring * 5.0 * 1000.0) as u32
    }

    pub(super) fn mix(&self, out: &mut [f32]) {
        let start = samples_for_ms(self.at_ms);
        let length = samples_for_ms(self.end_ms() - self.at_ms);
        let Some(out) = out.get_mut(start..(start + length).min(out.len())) else {
            return;
        };
        for (ratio, level, decay) in BELL_PARTIALS {
            let hz = self.hz * ratio;
            // Partials near Nyquist alias into unrelated, audible tones.
            if hz >= SAMPLE_RATE * 0.45 {
                continue;
            }
            let step = TAU * hz / SAMPLE_RATE;
            // Per-sample decay as a multiplier: one exp per partial, not per sample.
            let fall = (-1.0 / (self.ring * decay * SAMPLE_RATE)).exp();
            let (mut phase, mut envelope) = (0.0_f32, self.level * level);
            for (index, sample) in out.iter_mut().enumerate() {
                *sample += onset(index as f32 / SAMPLE_RATE) * envelope * phase.sin();
                phase = (phase + step) % TAU;
                envelope *= fall;
            }
        }
    }
}

impl Knock {
    pub(super) fn end_ms(&self) -> u32 {
        self.at_ms + 70
    }

    pub(super) fn mix(&self, out: &mut [f32]) {
        let start = samples_for_ms(self.at_ms);
        let length = samples_for_ms(self.end_ms() - self.at_ms);
        let Some(out) = out.get_mut(start..(start + length).min(out.len())) else {
            return;
        };
        let mut phases = [0.0_f32; KNOCK_PARTIALS.len()];
        let mut body_phase = 0.0_f32;
        for (index, sample) in out.iter_mut().enumerate() {
            let t = index as f32 / SAMPLE_RATE;
            // Struck wood starts sharp and settles: a 12% bend over the first
            // few milliseconds is most of what makes this read as a knock.
            let bend = 1.0 + 0.12 * (-t / 0.005).exp();
            let mut value = 0.0;
            for ((ratio, level, decay), phase) in KNOCK_PARTIALS.iter().zip(&mut phases) {
                *phase += TAU * self.hz * ratio * bend / SAMPLE_RATE;
                value += level * (-t / decay).exp() * phase.sin();
            }
            // An octave below, very short: weight on speakers that can play it,
            // and harmless on the ones that cannot.
            body_phase += TAU * self.hz * 0.5 * bend / SAMPLE_RATE;
            value += 0.35 * (-t / 0.014).exp() * body_phase.sin();
            *sample += self.level * onset(t) * value;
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

/// A small, dark room: four damped combs into two allpasses, after Schroeder.
///
/// Mixed in quietly, it is the difference between a note that stops and a
/// note that happened somewhere. Without it the bells sound synthesized; with
/// too much they smear into each other and blur the rhythm that tells the cues
/// apart, hence a wet level well under the dry one.
pub(super) fn add_room(dry: &mut Vec<f32>, wet: f32, tail_ms: u32) {
    const COMBS: [usize; 4] = [1_031, 1_123, 1_237, 1_327];
    const ALLPASSES: [usize; 2] = [347, 113];
    const FEEDBACK: f32 = 0.72;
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
