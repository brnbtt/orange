//! Stream notifications and the shared Windows playback gate for UI sounds.

mod interaction;

pub(crate) use interaction::{HoverCue, HoverStyle, UiCue};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};
use windows::core::PCWSTR;
use windows::Win32::Media::Audio::{
    PlaySoundW, SND_ASYNC, SND_FLAGS, SND_MEMORY, SND_NODEFAULT, SND_NOSTOP,
};

const SAMPLE_RATE: f32 = 44_100.0;
const TAP_MS: u32 = 90;
const SESSION_PEAK: f32 = 0.39;
const PEER_PEAK: f32 = 0.28;
const ALERT_PEAK: f32 = 0.32;
const HOVER_INTERVAL: Duration = Duration::from_millis(55);
static HAPTICS_ENABLED: AtomicBool = AtomicBool::new(true);
static PLAYBACK: Mutex<Playback> = Mutex::new(Playback {
    last_hover: None,
    notification_until: None,
});

#[derive(Default)]
struct Playback {
    last_hover: Option<Instant>,
    notification_until: Option<Instant>,
}

impl Playback {
    fn allow_hover(&mut self, now: Instant) -> bool {
        if self.notification_active(now)
            || self
                .last_hover
                .is_some_and(|last| now.duration_since(last) < HOVER_INTERVAL)
        {
            return false;
        }
        self.last_hover = Some(now);
        true
    }

    fn allow_interaction(&mut self, now: Instant) -> bool {
        if self.notification_active(now) {
            return false;
        }
        // A pointer entering the new screen should not produce a bonus tick.
        self.last_hover = Some(now);
        true
    }

    fn notification_active(&self, now: Instant) -> bool {
        self.notification_until.is_some_and(|until| now < until)
    }
}

#[derive(Clone, Copy)]
struct Tap {
    at_ms: u32,
    hz: f32,
    level: f32,
    /// How much low resonance to mix underneath the contact sound.
    weight: f32,
}

const fn tap(at_ms: u32, hz: f32, level: f32, weight: f32) -> Tap {
    Tap {
        at_ms,
        hz,
        level,
        weight,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cue {
    /// You went live, or joined someone's stream.
    Live,
    /// Your stream stopped, or the one you were watching ended.
    Ended,
    /// Somebody started watching you.
    Joined,
    /// Somebody stopped watching you.
    Left,
    /// A friend started streaming.
    FriendLive,
    /// Something failed.
    Alert,
}

// Faster contacts ending in a firm snap, like a small latch catching.
const LIVE: &[Tap] = &[
    tap(0, 620.0, 0.72, 0.18),
    tap(42, 760.0, 0.85, 0.24),
    tap(86, 920.0, 1.0, 0.46),
];
const ENDED: &[Tap] = &[
    tap(0, 920.0, 0.62, 0.14),
    tap(45, 760.0, 0.76, 0.23),
    tap(101, 620.0, 1.0, 0.55),
];
// A close pair of small taps for peers; a more spacious pickup for a friend.
const JOINED: &[Tap] = &[tap(0, 900.0, 0.68, 0.09), tap(31, 1_030.0, 1.0, 0.17)];
const LEFT: &[Tap] = &[tap(0, 1_030.0, 0.72, 0.09), tap(36, 900.0, 0.92, 0.15)];
const FRIEND_LIVE: &[Tap] = &[tap(0, 640.0, 0.73, 0.20), tap(73, 960.0, 1.0, 0.33)];
// A deliberate gap between low knocks distinguishes an alert without an alarm tone.
const ALERT: &[Tap] = &[tap(0, 540.0, 0.86, 0.62), tap(104, 540.0, 1.0, 0.68)];

impl Cue {
    fn taps(self) -> &'static [Tap] {
        match self {
            Cue::Live => LIVE,
            Cue::Ended => ENDED,
            Cue::Joined => JOINED,
            Cue::Left => LEFT,
            Cue::FriendLive => FRIEND_LIVE,
            Cue::Alert => ALERT,
        }
    }

    fn peak(self) -> f32 {
        match self {
            Cue::Live | Cue::Ended => SESSION_PEAK,
            Cue::Joined | Cue::Left | Cue::FriendLive => PEER_PEAK,
            Cue::Alert => ALERT_PEAK,
        }
    }

    /// The rendered WAV, built once and kept for the life of the process.
    ///
    /// `SND_ASYNC` returns before playback finishes and reads the buffer as it
    /// goes, so the bytes have to outlive the call. A static is the only way to
    /// promise that without tracking when the sound stopped.
    fn wave(self) -> &'static [u8] {
        static WAVES: OnceLock<[Vec<u8>; 6]> = OnceLock::new();
        let waves = WAVES.get_or_init(|| {
            [
                Cue::Live,
                Cue::Ended,
                Cue::Joined,
                Cue::Left,
                Cue::FriendLive,
                Cue::Alert,
            ]
            .map(render)
        });
        match self {
            Cue::Live => &waves[0],
            Cue::Ended => &waves[1],
            Cue::Joined => &waves[2],
            Cue::Left => &waves[3],
            Cue::FriendLive => &waves[4],
            Cue::Alert => &waves[5],
        }
    }
}

/// Play a cue, returning immediately.
///
/// `PlaySound` has one slot per process, so a second cue cuts the first short.
/// For sounds this brief that is the behaviour you want: rapid events collapse
/// into the most recent one rather than queuing into a stutter.
pub fn play(cue: Cue) {
    let wave = cue.wave();
    let mut playback = PLAYBACK.lock().unwrap_or_else(|error| error.into_inner());
    if play_wave(wave, SND_FLAGS(0)) {
        let last = cue.taps().last().expect("every cue has at least one tap");
        // Allow a little time for the device to start the asynchronous buffer.
        let duration = Duration::from_millis(u64::from(last.at_ms + TAP_MS + 12));
        playback.notification_until = Some(Instant::now() + duration);
    }
}

pub(crate) fn set_haptics_enabled(enabled: bool) {
    HAPTICS_ENABLED.store(enabled, Ordering::Relaxed);
}

/// A pointer transition is lower priority than a session or error cue. Native
/// windows and desktop controls share this limit, so crossing a row can't make
/// the same process play a burst of ticks.
pub(crate) fn hover(cue: HoverCue) {
    if !HAPTICS_ENABLED.load(Ordering::Relaxed) {
        return;
    }
    let Ok(mut playback) = PLAYBACK.try_lock() else {
        return;
    };
    if playback.allow_hover(Instant::now()) {
        play_wave(cue.wave(), SND_NOSTOP);
    }
}

/// A deliberate action can interrupt a hover so an immediate click still
/// feels responsive. Stream and alert feedback keeps priority over both.
pub(crate) fn interact(cue: UiCue) {
    if !HAPTICS_ENABLED.load(Ordering::Relaxed) {
        return;
    }
    let Ok(mut playback) = PLAYBACK.try_lock() else {
        return;
    };
    if playback.allow_interaction(Instant::now()) {
        play_wave(cue.wave(), SND_FLAGS(0));
    }
}

fn play_wave(wave: &'static [u8], flags: SND_FLAGS) -> bool {
    // SAFETY: the buffer is static, so it stays valid for the whole
    // asynchronous playback. SND_MEMORY means the pointer is data rather than a
    // name, so the PCWSTR type is only how PlaySound spells "some bytes".
    unsafe {
        PlaySoundW(
            PCWSTR(wave.as_ptr().cast()),
            None,
            SND_MEMORY | SND_ASYNC | SND_NODEFAULT | flags,
        )
        .as_bool()
    }
}

fn samples_for_ms(ms: u32) -> usize {
    (SAMPLE_RATE * ms as f32 / 1000.0) as usize
}

/// Mix the taps into a 16-bit mono cue. Each has a short, dry decay, so later
/// contacts can start before earlier ones have finished without any echo.
fn render(cue: Cue) -> Vec<u8> {
    render_taps(cue.taps(), TAP_MS, cue.peak(), mix_tap)
}

fn render_taps(
    taps: &[Tap],
    tap_ms: u32,
    target_peak: f32,
    mix: impl Fn(&mut [f32], &Tap, &mut u32),
) -> Vec<u8> {
    let tap_len = samples_for_ms(tap_ms);
    let last = taps.last().expect("every cue has at least one tap");
    let mut buffer = vec![0.0; samples_for_ms(last.at_ms) + tap_len];
    let mut seed = 0x5EED_1234u32;
    for tap in taps {
        let start = samples_for_ms(tap.at_ms);
        mix(&mut buffer[start..start + tap_len], tap, &mut seed);
    }

    let peak = buffer
        .iter()
        .fold(0.0_f32, |peak, sample| peak.max(sample.abs()));
    if peak > 0.0 {
        let gain = target_peak / peak;
        for sample in &mut buffer {
            *sample *= gain;
        }
    }
    wav(&buffer)
}

fn mix_tap(out: &mut [f32], tap: &Tap, seed: &mut u32) {
    use std::f32::consts::TAU;

    // The difference between two low-pass filters gives the click a soft
    // midrange edge instead of the full bandwidth of raw noise.
    let low_pass = |hz: f32| 1.0 - (-TAU * hz / SAMPLE_RATE).exp();
    let fast = low_pass(3_900.0 - 750.0 * tap.weight);
    let slow = low_pass(1_250.0);
    let (mut leading_edge, mut smoothed_edge) = (0.0, 0.0);
    let mut phase = 0.0;
    let body_decay = 0.015 + 0.009 * tap.weight;
    let last = out.len() - 1;

    for (index, sample) in out.iter_mut().enumerate() {
        let t = index as f32 / SAMPLE_RATE;
        let frequency = tap.hz * (1.0 + 0.14 * (-t / 0.004).exp());
        phase += TAU * frequency / SAMPLE_RATE;
        let body = phase.sin() * (-t / body_decay).exp();
        let weight = tap.weight * (phase * 0.5).sin() * (-t / 0.021).exp();

        let noise = white(seed);
        leading_edge += fast * (noise - leading_edge);
        smoothed_edge += slow * (noise - smoothed_edge);
        let contact =
            (0.50 - 0.29 * tap.weight) * (leading_edge - smoothed_edge) * (-t / 0.0045).exp();

        let attack = (t / 0.0015).min(1.0);
        let tail = ((last - index) as f32 / (SAMPLE_RATE * 0.007)).min(1.0);
        *sample += tap.level * attack * tail * (body + weight + contact);
    }
}

fn white(seed: &mut u32) -> f32 {
    *seed ^= *seed << 13;
    *seed ^= *seed >> 17;
    *seed ^= *seed << 5;
    (*seed as f32 / 2_147_483_648.0) - 1.0
}

/// Wrap PCM samples in the 44-byte canonical WAV header.
fn wav(samples: &[f32]) -> Vec<u8> {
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

#[cfg(test)]
mod tests {
    use super::interaction::HOVER_VARIANTS;
    use super::*;

    const CUES: [Cue; 6] = [
        Cue::Live,
        Cue::Ended,
        Cue::Joined,
        Cue::Left,
        Cue::FriendLive,
        Cue::Alert,
    ];
    const HOVER_STYLES: [HoverStyle; HoverStyle::COUNT] = [
        HoverStyle::Control,
        HoverStyle::Navigation,
        HoverStyle::Choice,
        HoverStyle::Action,
        HoverStyle::Playback,
        HoverStyle::Dismiss,
    ];

    fn samples(cue: Cue) -> Vec<i16> {
        cue.wave()[44..]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|pair| i16::from_le_bytes(*pair))
            .collect()
    }

    #[test]
    fn every_cue_renders_a_wav_windows_will_accept() {
        for cue in CUES {
            let wave = cue.wave();
            assert_eq!(&wave[0..4], b"RIFF", "{cue:?}");
            assert_eq!(&wave[8..12], b"WAVE", "{cue:?}");
            assert_eq!(&wave[36..40], b"data", "{cue:?}");
            // The two lengths in the header have to agree with the buffer, or
            // PlaySound reads past the end of it.
            let riff = u32::from_le_bytes(wave[4..8].try_into().unwrap()) as usize;
            let data = u32::from_le_bytes(wave[40..44].try_into().unwrap()) as usize;
            assert_eq!(riff, wave.len() - 8, "{cue:?}");
            assert_eq!(data, wave.len() - 44, "{cue:?}");
        }
    }

    #[test]
    fn no_cue_outstays_the_moment_it_marks() {
        for cue in CUES {
            let samples = samples(cue);
            assert!(samples.len() <= samples_for_ms(250), "{cue:?} drags on");
        }
    }

    #[test]
    fn every_cue_is_loud_enough_and_long_enough_to_notice() {
        // Perceptibility is measured on the envelope, not by counting sine
        // samples around the zero crossing. These are dry clicks, so each tap
        // should carry at least a couple of steady windows above the floor.
        const PERCEPTIBLE: i16 = i16::MAX / 10;
        const WINDOW_MS: usize = 5;
        let window = samples_for_ms(WINDOW_MS as u32);
        for cue in CUES {
            let loud = samples(cue)
                .chunks(window)
                .filter(|slice| {
                    slice
                        .iter()
                        .any(|sample| sample.saturating_abs() > PERCEPTIBLE)
                })
                .count();
            let ms = loud * WINDOW_MS;
            assert!(
                loud >= cue.taps().len() * 2,
                "{cue:?} is audible for only {ms} ms"
            );
        }
    }

    #[test]
    fn cues_start_and_end_at_silence() {
        // Any jump from silence is a click, which sounds like a fault in the
        // audio device rather than like a deliberate sound.
        for cue in CUES {
            let samples = samples(cue);
            assert_eq!(samples[0], 0, "{cue:?} opens with a click");
            assert_eq!(samples[samples.len() - 1], 0, "{cue:?} ends with a click");
        }
    }

    #[test]
    fn nothing_clips() {
        for cue in CUES {
            let peak = samples(cue)
                .into_iter()
                .map(i16::saturating_abs)
                .max()
                .unwrap_or(0);
            let ceiling = (f32::from(i16::MAX) * 0.40) as i16;
            assert!(peak < ceiling, "{cue:?} peaks at {peak}");
        }
    }

    #[test]
    fn a_stranger_arriving_never_drowns_out_your_own_session() {
        // Peer cues fire while the user is mid-game and are ambient; session
        // cues answer a question they actually asked.
        for cue in [Cue::Joined, Cue::Left, Cue::FriendLive] {
            assert!(cue.peak() < SESSION_PEAK, "{cue:?}");
        }
    }

    #[test]
    fn the_alert_is_two_separated_low_knocks() {
        let [first, second] = Cue::Alert.taps() else {
            panic!("the alert should have two taps");
        };
        assert!(first.hz < Cue::Live.taps()[0].hz);
        assert_eq!(first.hz, second.hz);
        assert!(second.at_ms - first.at_ms >= TAP_MS);
    }

    #[test]
    fn your_own_session_always_says_more_than_someone_elses_arrival() {
        // How many times a cue speaks is load-bearing rather than decorative,
        // and it is the only part of the vocabulary that survives being heard
        // from another room with the door shut. Your stream starting or ending
        // runs the whole chord; somebody else arriving is a single step. If a
        // peer cue ever grew to match, the two would be told apart only by
        // their pitches, which is exactly what does not carry at a distance.
        let session = Cue::Live.taps().len().min(Cue::Ended.taps().len());
        let peer = Cue::Joined
            .taps()
            .len()
            .max(Cue::Left.taps().len())
            .max(Cue::FriendLive.taps().len());
        assert!(session > peer, "{session} against {peer}");

        // And the two peer cues are a step apart rather than a leap, so they
        // read as a small event next to the run the session cues make.
        for cue in [Cue::Joined, Cue::Left] {
            let taps = cue.taps();
            let step = 12.0 * (taps[1].hz / taps[0].hz).log2();
            assert!(step.abs() < 3.0, "{cue:?} moves {step:.1} semitones");
        }
    }

    #[test]
    fn beginnings_and_endings_step_in_opposite_directions() {
        // The vocabulary is only learnable if it is consistent: whatever
        // "started" sounds like, "ended" is that backwards. Same for a viewer
        // arriving and leaving.
        for (up, down) in [(Cue::Live, Cue::Ended), (Cue::Joined, Cue::Left)] {
            let rising: Vec<f32> = up.taps().iter().map(|tap| tap.hz).collect();
            let falling: Vec<f32> = down.taps().iter().map(|tap| tap.hz).collect();
            assert_eq!(
                rising,
                falling.iter().rev().copied().collect::<Vec<_>>(),
                "{up:?} against {down:?}"
            );
            assert!(rising[0] < rising[rising.len() - 1], "{up:?} has to rise");
        }
    }

    #[test]
    fn friend_alert_is_a_more_spaced_pair_than_a_peer_arrival() {
        let [first, second] = Cue::FriendLive.taps() else {
            panic!("a friend going live should have two taps");
        };
        assert!(second.hz > first.hz);
        assert!(second.at_ms - first.at_ms > Cue::Joined.taps()[1].at_ms);
    }

    #[test]
    fn every_pitch_survives_a_laptop_speaker() {
        // Laptops roll off hard below about 450 Hz - some ship a 250 Hz high
        // pass in the codec to protect the driver - and above 1500 Hz a short
        // tone stops reading as a notification and starts reading as an alarm.
        // The alert used to sit at 349 Hz, where half the machines that matter
        // would simply not have played it.
        for cue in CUES {
            for tap in cue.taps() {
                assert!(
                    (500.0..=1300.0).contains(&tap.hz),
                    "{cue:?} at {} Hz",
                    tap.hz
                );
            }
        }
    }

    #[test]
    fn desktop_and_native_hover_events_share_a_cooldown() {
        let start = Instant::now();
        let mut playback = Playback::default();
        assert!(playback.allow_hover(start));
        assert!(!playback.allow_hover(start + Duration::from_millis(6)));
        assert!(playback.allow_hover(start + HOVER_INTERVAL));
    }

    #[test]
    fn a_press_can_replace_a_hover_and_neither_can_replace_a_notification() {
        let start = Instant::now();
        let end = start + Duration::from_millis(180);
        let mut playback = Playback::default();
        assert!(playback.allow_hover(start));
        assert!(playback.allow_interaction(start + Duration::from_millis(10)));
        assert!(!playback.allow_hover(start + HOVER_INTERVAL));

        playback.notification_until = Some(end);
        assert!(!playback.allow_interaction(start + Duration::from_millis(100)));
        assert!(!playback.allow_hover(start + Duration::from_millis(100)));
        assert!(playback.allow_interaction(end));
    }

    #[test]
    fn hover_variants_are_distinct_short_quiet_and_click_free_at_the_edges() {
        let mut heard = std::collections::HashSet::new();
        for style in HOVER_STYLES {
            for variant in 0..HOVER_VARIANTS as u8 {
                let cue = HoverCue::with_variant(style, variant);
                let wave = cue.wave();
                assert!(heard.insert(wave), "reused waveform for {cue:?}");
                let samples = wave[44..].as_chunks::<2>().0;
                assert!(
                    (samples_for_ms(24)..=samples_for_ms(35)).contains(&samples.len()),
                    "{cue:?} has {} samples",
                    samples.len()
                );
                assert_eq!(samples[0], [0, 0]);
                assert_eq!(samples.last(), Some(&[0, 0]));
                let peak = samples
                    .iter()
                    .map(|bytes| i16::from_le_bytes(*bytes).saturating_abs())
                    .max()
                    .unwrap();
                assert!((2_650..3_300).contains(&peak), "{cue:?} peaks at {peak}");
            }
        }
    }

    #[test]
    fn presses_and_navigation_are_distinct_and_firmer_than_hover() {
        let mut heard = std::collections::HashSet::new();
        for cue in UiCue::ALL {
            let wave = cue.wave();
            let samples = wave[44..].as_chunks::<2>().0;
            assert!(heard.insert(wave), "reused waveform for {cue:?}");
            assert!(samples.len() <= samples_for_ms(70), "{cue:?} drags on");
            assert_eq!(samples[0], [0, 0]);
            assert_eq!(samples.last(), Some(&[0, 0]));

            let peak = |samples: &[[u8; 2]]| {
                samples
                    .iter()
                    .map(|bytes| i16::from_le_bytes(*bytes).saturating_abs())
                    .max()
                    .unwrap()
            };
            assert!((4_500..6_000).contains(&peak(samples)), "{cue:?}");
            if matches!(cue, UiCue::OpenScreen | UiCue::BackScreen) {
                // Both impacts must be audible, not just the first one and its tail.
                let gap = peak(&samples[samples_for_ms(18)..samples_for_ms(23)]);
                let arrival = peak(&samples[samples_for_ms(27)..samples_for_ms(40)]);
                assert!(arrival > gap * 2, "{cue:?} lost its second impact");
            }
        }
    }

    #[test]
    fn dynamically_created_controls_keep_their_voice_across_renders() {
        let key = String::from("friend-join-123");
        let cue = HoverCue::for_control(HoverStyle::Action, key.clone());
        let after_render = HoverCue::for_control(HoverStyle::Action, key);
        assert_eq!(cue, after_render);
        assert!(std::ptr::eq(cue.wave(), after_render.wave()));
    }

    #[test]
    #[ignore = "writes files for listening; run with --ignored"]
    fn export_cues_for_listening() {
        // cargo test -p orange-client export_cues -- --ignored --nocapture
        //
        // Audition the exact clips without launching the app or provoking events.
        let directory = std::env::temp_dir().join("orange-cues");
        std::fs::create_dir_all(&directory).unwrap();
        for cue in CUES {
            let path = directory.join(format!("{cue:?}.wav").to_lowercase());
            std::fs::write(&path, cue.wave()).unwrap();
            println!("{}", path.display());
        }
        for style in HOVER_STYLES {
            for variant in 0..HOVER_VARIANTS as u8 {
                let path =
                    directory.join(format!("hover-{style:?}-{variant:02}.wav").to_lowercase());
                std::fs::write(path, HoverCue::with_variant(style, variant).wave()).unwrap();
            }
        }
        for cue in UiCue::ALL {
            let path = directory.join(format!("ui-{cue:?}.wav").to_lowercase());
            std::fs::write(path, cue.wave()).unwrap();
        }
        println!("{} (hover voices and UI cues)", directory.display());
    }
}
