//! Original menu cues: a damped case resonance under a small contact, with
//! short rising and falling pairs for opening and leaving a screen.

use super::{render_taps, tap, white, Tap, SAMPLE_RATE};
use std::f32::consts::TAU;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::OnceLock;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum HoverStyle {
    Control,
    Navigation,
    Choice,
    Action,
    Playback,
    Dismiss,
}

impl HoverStyle {
    pub(super) const COUNT: usize = Self::Dismiss as usize + 1;

    fn voice(self) -> HoverVoice {
        match self {
            Self::Control => HoverVoice::new(510.0, 0.53, 26, 0.086),
            // Slightly brighter for navigation, within the same knock family.
            Self::Navigation => HoverVoice::new(610.0, 0.42, 26, 0.088),
            Self::Choice => HoverVoice::new(485.0, 0.57, 24, 0.092),
            Self::Action => HoverVoice::new(463.0, 0.72, 30, 0.100),
            Self::Playback => HoverVoice::new(558.0, 0.48, 25, 0.086),
            Self::Dismiss => HoverVoice::new(397.0, 0.69, 28, 0.083),
        }
    }
}

struct HoverVoice {
    hz: f32,
    weight: f32,
    duration_ms: u32,
    peak: f32,
}

impl HoverVoice {
    const fn new(hz: f32, weight: f32, duration_ms: u32, peak: f32) -> Self {
        Self {
            hz,
            weight,
            duration_ms,
            peak,
        }
    }
}

#[derive(Clone, Copy)]
struct Surface {
    grain: f32,
    attack: f32,
    decay: f32,
}

impl Surface {
    const fn new(grain: f32, attack: f32, decay: f32) -> Self {
        Self {
            grain,
            attack,
            decay,
        }
    }
}

const PITCHES: [f32; 8] = [0.85, 0.91, 0.96, 1.00, 1.05, 1.11, 1.17, 1.24];
const SURFACES: [Surface; 4] = [
    Surface::new(0.31, 0.00090, 0.0076),
    Surface::new(0.46, 0.00062, 0.0065),
    Surface::new(0.22, 0.00115, 0.0083),
    Surface::new(0.40, 0.00078, 0.0072),
];
pub(super) const HOVER_VARIANTS: usize = PITCHES.len() * SURFACES.len() * 2;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct HoverCue {
    style: HoverStyle,
    variant: u8,
}

impl HoverCue {
    pub(crate) const fn with_variant(style: HoverStyle, variant: u8) -> Self {
        Self {
            style,
            variant: variant % HOVER_VARIANTS as u8,
        }
    }

    pub(crate) fn for_control(style: HoverStyle, key: impl Hash) -> Self {
        let mut hasher = DefaultHasher::new();
        key.hash(&mut hasher);
        Self::with_variant(style, hasher.finish() as u8)
    }

    pub(super) fn wave(self) -> &'static [u8] {
        // The asynchronous player borrows its buffer. Keep the finite bank
        // alive without collecting arbitrary IDs as friend and source rows change.
        static WAVES: [OnceLock<Vec<u8>>; HoverStyle::COUNT * HOVER_VARIANTS] =
            [const { OnceLock::new() }; HoverStyle::COUNT * HOVER_VARIANTS];
        let index = self.style as usize * HOVER_VARIANTS + usize::from(self.variant);
        WAVES[index].get_or_init(|| self.render())
    }

    fn render(self) -> Vec<u8> {
        let voice = self.style.voice();
        let variant = usize::from(self.variant);
        let pitch = PITCHES[variant % PITCHES.len()];
        let surface = SURFACES[variant / PITCHES.len() % SURFACES.len()];
        let (extra_ms, extra_weight) = if variant < HOVER_VARIANTS / 2 {
            (0, 0.0)
        } else {
            (5, 0.15)
        };
        impacts(
            &[tap(0, voice.hz * pitch, 1.0, voice.weight + extra_weight)],
            voice.duration_ms + extra_ms,
            voice.peak,
            surface,
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum UiCue {
    Press,
    Confirm,
    Back,
    OpenScreen,
    BackScreen,
}

impl UiCue {
    pub(super) const ALL: [Self; 5] = [
        Self::Press,
        Self::Confirm,
        Self::Back,
        Self::OpenScreen,
        Self::BackScreen,
    ];

    pub(super) fn wave(self) -> &'static [u8] {
        static WAVES: OnceLock<[Vec<u8>; 5]> = OnceLock::new();
        &WAVES.get_or_init(|| Self::ALL.map(Self::render))[self as usize]
    }

    fn render(self) -> Vec<u8> {
        const BUTTON: Surface = Surface::new(0.43, 0.00064, 0.0094);
        const RETURN: Surface = Surface::new(0.32, 0.00084, 0.0088);
        const SCREEN: Surface = Surface::new(0.28, 0.00086, 0.0093);

        match self {
            Self::Press => impacts(&[tap(0, 450.0, 1.0, 0.72)], 37, 0.156, BUTTON),
            Self::Confirm => impacts(&[tap(0, 511.0, 1.0, 0.84)], 40, 0.180, BUTTON),
            Self::Back => impacts(&[tap(0, 375.0, 1.0, 0.77)], 36, 0.140, RETURN),
            Self::OpenScreen => impacts(
                &[tap(0, 430.0, 0.71, 0.80), tap(26, 585.0, 1.0, 0.62)],
                40,
                0.164,
                SCREEN,
            ),
            Self::BackScreen => impacts(
                &[tap(0, 564.0, 0.76, 0.59), tap(24, 390.0, 1.0, 0.81)],
                38,
                0.154,
                SCREEN,
            ),
        }
    }
}

fn impacts(taps: &[Tap], duration_ms: u32, peak: f32, surface: Surface) -> Vec<u8> {
    render_taps(taps, duration_ms, peak, |out, tap, seed| {
        mix_impact(out, tap, seed, surface);
    })
}

fn mix_impact(out: &mut [f32], tap: &Tap, seed: &mut u32, surface: Surface) {
    let low_pass = |hz: f32| 1.0 - (-TAU * hz / SAMPLE_RATE).exp();
    let (edge_filter, body_filter) = (low_pass(2_450.0), low_pass(640.0));
    let (mut edge, mut smooth, mut phase): (f32, f32, f32) = (0.0, 0.0, 0.0);
    let last = out.len() - 1;

    for (index, sample) in out.iter_mut().enumerate() {
        let t = index as f32 / SAMPLE_RATE;
        // A brief bend and an inharmonic low mode read as a struck surface.
        // The upper mode makes the knock legible on a small laptop speaker.
        let hz = tap.hz * (1.0 + 0.18 * (-t / 0.0024).exp());
        phase += TAU * hz / SAMPLE_RATE;
        let case = phase.sin() + tap.weight * (phase * 0.67).sin();
        let rim = 0.34 * (phase * 2.13).sin() * (-t / 0.0038).exp();

        let noise = white(seed);
        edge += edge_filter * (noise - edge);
        smooth += body_filter * (noise - smooth);
        let grain = surface.grain * (edge - smooth) * (-t / 0.0026).exp();

        let attack = (t / surface.attack).min(1.0);
        let tail = ((last - index) as f32 / (SAMPLE_RATE * 0.006)).min(1.0);
        *sample += tap.level * attack * tail * (case * (-t / surface.decay).exp() + rim + grain);
    }
}
