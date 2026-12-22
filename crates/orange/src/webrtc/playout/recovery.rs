//! Giving back the delay a stall added, once the link has shown it can.
//!
//! A late stream moves both outputs later so nothing is thrown away. That
//! delay used to last for the rest of the session: one viewer went from 197 ms
//! to 986 over 34 minutes and three stalls. This decides how much of it is no
//! longer needed, and `shorten` takes it out of the audio without a skip.

use std::collections::VecDeque;

const SECOND: i64 = 1_000_000_000;
/// What the worst arrival must still have in hand: the lead a correction aims
/// for, plus decoding.
const TARGET_SLACK: i64 = 80_000_000;
/// Not worth speeding playback up for less than this.
const START_EXCESS: i64 = 40_000_000;
/// Two percent faster. A second of delay is gone in under a minute, and the
/// change of pace is not noticeable in the picture or in speech.
const SPEEDUP: i64 = 50;
const SHORTEST_CALM: i64 = 10 * SECOND;
const LONGEST_CALM: i64 = 160 * SECOND;
/// A stall this soon after giving delay back means it was given back too soon.
const TOO_SOON: i64 = 60 * SECOND;
/// This long without a stall forgets that the link was ever unsteady.
const FORGIVEN: i64 = 300 * SECOND;
/// The least early arrival is remembered per second.
const BUCKET: i64 = SECOND;

/// The least early arrivals of one stream, relative to a playout offset of zero.
#[derive(Default)]
struct Arrivals(VecDeque<(i64, i64)>);

impl Arrivals {
    fn record(&mut self, now: i64, slack: i64) {
        match self.0.back_mut() {
            Some((at, least)) if now - *at < BUCKET => *least = slack.min(*least),
            _ => self.0.push_back((now, slack)),
        }
        while self
            .0
            .front()
            .is_some_and(|(at, _)| now - *at > LONGEST_CALM + BUCKET)
        {
            self.0.pop_front();
        }
    }

    fn least_since(&self, since: i64) -> Option<i64> {
        self.0
            .iter()
            .filter(|(at, _)| *at >= since)
            .map(|(_, least)| *least)
            .min()
    }
}

pub(super) struct Recovery {
    arrivals: [Arrivals; 2],
    /// When both streams were last known to need the current delay.
    calm_since: Option<i64>,
    /// How long the link must stay calm. It grows when delay was given back
    /// only for the next stall to need it, so a link that stalls regularly
    /// keeps its delay instead of stuttering each time.
    calm: i64,
    lowered_at: Option<i64>,
    lowering: bool,
}

impl Default for Recovery {
    fn default() -> Self {
        Self {
            arrivals: Default::default(),
            calm_since: None,
            calm: SHORTEST_CALM,
            lowered_at: None,
            lowering: false,
        }
    }
}

impl Recovery {
    /// A buffer arrived `slack` before its deadline at an offset of zero.
    pub(super) fn arrived(&mut self, audio: bool, now: i64, slack: i64) {
        self.calm_since.get_or_insert(now);
        self.arrivals[usize::from(audio)].record(now, slack);
    }

    /// The delay had to grow.
    pub(super) fn raised(&mut self, now: i64) {
        let last = self.calm_since.unwrap_or(now);
        match self.lowered_at {
            Some(lowered) if lowered > last && now - lowered < TOO_SOON => {
                self.calm = (self.calm * 2).min(LONGEST_CALM);
            }
            _ if now - last > FORGIVEN => self.calm = SHORTEST_CALM,
            _ => {}
        }
        self.calm_since = Some(now);
        self.lowering = false;
    }

    /// How much of `offset` nothing in the calm period needed.
    pub(super) fn spare(&mut self, now: i64, offset: i64) -> i64 {
        let start = now - self.calm;
        let calm = self.calm_since.is_some_and(|since| since <= start);
        let least = self
            .arrivals
            .iter()
            .filter_map(|arrivals| arrivals.least_since(start))
            .min();
        let spare = match least {
            Some(least) if calm => (least + offset - TARGET_SLACK).min(offset).max(0),
            _ => 0,
        };
        if spare == 0 || (!self.lowering && spare < START_EXCESS) {
            self.lowering = false;
            return 0;
        }
        self.lowering = true;
        spare
    }

    pub(super) fn lowered(&mut self, now: i64) {
        self.lowered_at = Some(now);
    }

    pub(super) fn lowering(&self) -> bool {
        self.lowering
    }
}

/// How much sooner something lasting `duration` may finish.
pub(super) fn allowance(duration: i64) -> i64 {
    duration / SPEEDUP
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Sample {
    F32,
    I16,
    I32,
}

#[derive(Clone, Copy, Debug)]
pub(super) struct Layout {
    pub(super) sample: Sample,
    pub(super) channels: usize,
    pub(super) rate: usize,
}

impl Layout {
    const fn width(self) -> usize {
        match self.sample {
            Sample::I16 => 2,
            Sample::F32 | Sample::I32 => 4,
        }
    }

    pub(super) const fn frame(self) -> usize {
        self.width() * self.channels
    }

    fn read(self, bytes: &[u8]) -> f32 {
        match self.sample {
            Sample::F32 => f32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]),
            Sample::I16 => f32::from(i16::from_le_bytes([bytes[0], bytes[1]])) / 32_768.0,
            Sample::I32 => {
                i32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) as f32
                    / 2_147_483_648.0
            }
        }
    }

    fn write(self, value: f32, bytes: &mut [u8]) {
        match self.sample {
            Sample::F32 => bytes.copy_from_slice(&value.to_le_bytes()),
            Sample::I16 => bytes.copy_from_slice(&((value * 32_768.0) as i16).to_le_bytes()),
            Sample::I32 => {
                bytes.copy_from_slice(&((value * 2_147_483_648.0) as i32).to_le_bytes());
            }
        }
    }
}

/// Take 2.5 to 5 ms out of a buffer by fading from its start into the later
/// part that resembles it most, the way a repeated pitch period can be dropped
/// from speech. Both ends stay continuous with their neighbours. Returns the
/// shorter buffer and how many frames went, or nothing when no part matches
/// well enough, unless `force` accepts the best there is.
pub(super) fn shorten(bytes: &[u8], layout: Layout, force: bool) -> Option<(Vec<u8>, usize)> {
    const ALIKE: f32 = 0.6;
    const SILENT: f32 = 1e-7;

    let frame = layout.frame();
    let fade = layout.rate / 200;
    let (shortest, longest) = (layout.rate / 400, layout.rate / 200);
    if frame == 0 || shortest == 0 || bytes.len() / frame < fade + longest {
        return None;
    }
    let mono: Vec<f32> = bytes[..(fade + longest) * frame]
        .chunks_exact(frame)
        .map(|frame| {
            frame
                .chunks_exact(layout.width())
                .map(|sample| layout.read(sample))
                .sum::<f32>()
                / layout.channels as f32
        })
        .collect();
    let power = |part: &[f32]| part.iter().map(|value| value * value).sum::<f32>();
    let head = &mono[..fade];
    let head_power = power(head);
    let (gap, alike) = (shortest..=longest)
        .map(|gap| {
            let later = &mono[gap..gap + fade];
            let later_power = power(later);
            let quiet = SILENT * fade as f32;
            if head_power < quiet && later_power < quiet {
                return (gap, 1.0);
            }
            let product: f32 = head.iter().zip(later).map(|(a, b)| a * b).sum();
            let scale = (head_power * later_power).sqrt().max(f32::MIN_POSITIVE);
            (gap, product / scale)
        })
        .max_by(|a, b| a.1.total_cmp(&b.1))?;
    if alike < ALIKE && !force {
        return None;
    }

    let mut out = Vec::with_capacity(bytes.len() - gap * frame);
    out.extend_from_slice(&bytes[..fade * frame]);
    for (index, out) in out.chunks_exact_mut(layout.width()).enumerate() {
        let weight = (index / layout.channels) as f32 / fade as f32;
        let later = &bytes[gap * frame + index * layout.width()..][..layout.width()];
        layout.write(
            layout.read(out) * (1.0 - weight) + layout.read(later) * weight,
            out,
        );
    }
    out.extend_from_slice(&bytes[(fade + gap) * frame..]);
    Some((out, gap))
}

#[cfg(test)]
mod tests {
    use super::*;

    const MS: i64 = 1_000_000;

    /// Plays `seconds` of a link whose packets arrive with `jitter` to spare at
    /// no delay, except that everything sent during a stall arrives together
    /// at its end. Returns the delay each second and how often it had to grow.
    fn play(seconds: i64, jitter: i64, stalls: &[(i64, i64)]) -> (Vec<i64>, usize) {
        let mut recovery = Recovery::default();
        let (mut offset, mut raised, mut budget) = (0i64, 0, 0i64);
        let mut history = Vec::new();
        for packet in 0..seconds * 100 {
            let sent = packet * 10 * MS;
            let held = stalls
                .iter()
                .find(|(at, long)| (at * SECOND..at * SECOND + long * MS).contains(&sent))
                .map_or(0, |(at, long)| at * SECOND + long * MS - sent);
            let slack = jitter - (packet % 7) * MS - held;
            let now = sent + held;
            recovery.arrived(true, now, slack);
            recovery.arrived(false, now, slack);
            if slack + offset < 20 * MS {
                offset = 60 * MS - slack;
                raised += 1;
                recovery.raised(now);
            }
            budget += allowance(10 * MS);
            let spare = recovery.spare(now, offset);
            if spare > 0 && budget >= 5 * MS {
                offset -= spare.min(5 * MS);
                recovery.lowered(now);
                budget = 0;
            }
            budget = budget.min(5 * MS);
            if packet % 100 == 99 {
                history.push(offset);
            }
        }
        (history, raised)
    }

    #[test]
    fn delay_added_by_a_stall_is_given_back_within_a_minute() {
        // It used to stay for the rest of the session.
        let (delay, _) = play(120, 40 * MS, &[(20, 900)]);
        assert!(delay[21] > 850 * MS, "the stall was not absorbed");
        assert!(delay[80] < 100 * MS, "{} ms remained", delay[80] / MS);
    }

    #[test]
    fn a_link_that_stalls_regularly_keeps_its_delay_instead_of_stuttering() {
        // Giving the delay back before every stall would freeze the picture
        // each time, which is worse than the constant delay it replaces.
        let stalls: Vec<_> = (1..40).map(|n| (n * 30, 500)).collect();
        let (delay, raised) = play(1_200, 40 * MS, &stalls);
        let bursts = delay
            .windows(2)
            .filter(|pair| pair[1] > pair[0] + 50 * MS)
            .count();
        assert!(bursts <= 4, "{bursts} of 39 stalls were visible");
        assert!(raised > 0);
        assert!(delay[1_190] > 400 * MS);
    }

    #[test]
    fn ordinary_jitter_never_touches_the_delay() {
        let (delay, raised) = play(300, 90 * MS, &[]);
        assert_eq!(raised, 0);
        assert!(delay.iter().all(|delay| *delay == 0));
    }

    #[test]
    fn delay_that_the_slowest_stream_still_needs_is_kept() {
        // Audio on time says nothing about video that arrives later.
        let mut recovery = Recovery::default();
        for tick in 0..3_000 {
            recovery.arrived(true, tick * 10 * MS, 300 * MS);
            recovery.arrived(false, tick * 10 * MS, -420 * MS);
        }
        assert_eq!(recovery.spare(30 * SECOND, 500 * MS), 0);
    }

    fn tone(layout: Layout, frames: std::ops::Range<usize>, hz: f32) -> Vec<u8> {
        let mut bytes = Vec::new();
        for index in frames {
            let phase = index as f32 * hz * std::f32::consts::TAU / layout.rate as f32;
            for _ in 0..layout.channels {
                let mut sample = vec![0; layout.width()];
                layout.write(phase.sin() * 0.5, &mut sample);
                bytes.extend(sample);
            }
        }
        bytes
    }

    #[test]
    fn shortened_audio_has_no_step_a_listener_could_hear() {
        // A plain cut leaves a jump of up to twice the amplitude: a click.
        for sample in [Sample::F32, Sample::I16, Sample::I32] {
            let layout = Layout {
                sample,
                channels: 2,
                rate: 48_000,
            };
            let hz = 440.0;
            let (short, gone) =
                shorten(&tone(layout, 480..960, hz), layout, false).expect("a tone repeats");
            assert!((120..=240).contains(&gone));
            assert_eq!(short.len(), (480 - gone) * layout.frame());

            let mut joined = tone(layout, 0..480, hz);
            joined.extend(short);
            joined.extend(tone(layout, 960..1_440, hz));
            let left: Vec<f32> = joined
                .chunks_exact(layout.frame())
                .map(|frame| layout.read(&frame[..layout.width()]))
                .collect();
            let steepest = 0.5 * hz * std::f32::consts::TAU / layout.rate as f32;
            let step = left
                .windows(2)
                .map(|pair| (pair[1] - pair[0]).abs())
                .fold(0.0, f32::max);
            assert!(step < steepest * 1.5, "{sample:?} jumped by {step}");
        }
    }

    #[test]
    fn audio_that_does_not_repeat_is_left_alone_until_forced() {
        let layout = Layout {
            sample: Sample::F32,
            channels: 1,
            rate: 48_000,
        };
        let mut seed = 1u32;
        let noise: Vec<u8> = (0..480)
            .flat_map(|_| {
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                ((seed >> 8) as f32 / 8_388_608.0 - 1.0).to_le_bytes()
            })
            .collect();
        assert!(shorten(&noise, layout, false).is_none());
        assert!(shorten(&noise, layout, true).is_some());
        assert!(shorten(&noise[..200], layout, true).is_none());
    }
}
