//! Every sound the client makes, and the shared Windows playback slot.
//!
//! All of them are the same deep wooden "thock" (see `synth`) at different
//! pitches in D major pentatonic, so any two heard back to back agree. There
//! are two families:
//!
//! - [`Cue`]s mark things that happen to you rather than things you did: going
//!   live, a viewer arriving, a friend starting, a request landing, a failure.
//!   They always play, because they often arrive while the user is looking at
//!   a game rather than at this window.
//! - [`UiCue`]s answer deliberate actions in the window: moving between
//!   screens, choosing an option, opening a menu, confirming something that
//!   has no other visible result. They are quieter, and Settings -> Audio
//!   haptics turns them off.
//!
//! Meaning is carried the same way everywhere: rising means arriving or
//! starting, falling means leaving or ending, and the more notes a cue plays
//! the more it matters. Hovering makes no sound; sweeping the pointer across a
//! list used to tick on every row and buried the cues that meant something.

mod mixer;
mod synth;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};
use synth::{add_room, finish, wav, Knock};
use windows::core::PCWSTR;
use windows::Win32::Media::Audio::{PlaySoundW, SND_ASYNC, SND_FLAGS, SND_MEMORY, SND_NODEFAULT};

static INTERFACE_SOUNDS: AtomicBool = AtomicBool::new(true);
/// When the most recent stream cue stops needing the slot to itself.
static NOTIFICATION_UNTIL: Mutex<Option<Instant>> = Mutex::new(None);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cue {
    /// You went live.
    Live,
    /// Your stream stopped, or the one you were watching ended.
    Ended,
    /// The stream you joined connected and is about to appear.
    Connected,
    /// Somebody started watching you.
    Joined,
    /// Somebody stopped watching you.
    Left,
    /// A friend started streaming.
    FriendLive,
    /// Somebody sent you a friend request.
    RequestIn,
    /// A friendship was made: your request was accepted, or you accepted one.
    FriendAdded,
    /// Something failed.
    Alert,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum UiCue {
    /// Arriving somewhere: a screen.
    Open,
    /// Leaving it again.
    Back,
    /// An action that worked but changed nothing on screen to prove it, like
    /// sending a friend request.
    Confirm,
    /// Something landed on the clipboard.
    Copied,
    /// A different option, tab or switch position was chosen.
    Select,
    /// A menu opened.
    MenuOpen,
    /// A menu went away without anything being chosen.
    MenuClose,
}

const fn knock(at_ms: u32, hz: f32, level: f32) -> Knock {
    Knock { at_ms, hz, level }
}

/// What a cue plays and how loud it ends up.
struct Score {
    notes: &'static [Knock],
    /// Peak sample, as a fraction of full scale, after normalising.
    peak: f32,
    /// How much of the shared room to mix in.
    room: f32,
    /// How long the room may ring after the last note.
    tail_ms: u32,
}

// D major pentatonic, in the register the deep block sounds best in.
const B2: f32 = 123.47;
const D3: f32 = 146.83;
const E3: f32 = 164.81;
const FS3: f32 = 185.00;
const A3: f32 = 220.00;
const B3: f32 = 246.94;
const D4: f32 = 293.66;
const E4: f32 = 329.63;
const FS4: f32 = 369.99;

const FADE_MS: u32 = 12;
/// How long after its last strike a stream cue keeps interface cues out of
/// the slot. Long enough that the phrase is heard whole.
const NOTIFICATION_HOLD: Duration = Duration::from_millis(200);

// Your own stream: the whole triad, rising to start and the same three notes
// falling, at the same pace and weight, to end. One is the other reversed.
const LIVE: &[Knock] = &[
    knock(0, D3, 0.75),
    knock(90, FS3, 0.85),
    knock(180, A3, 1.0),
];
const ENDED: &[Knock] = &[
    knock(0, A3, 1.0),
    knock(90, FS3, 0.85),
    knock(180, D3, 0.75),
];
// Joining someone else's stream lands a step above going live yourself, a
// little quicker: the same idea, arriving rather than starting.
const CONNECTED: &[Knock] = &[
    knock(0, FS3, 0.75),
    knock(70, A3, 0.85),
    knock(140, D4, 1.0),
];
// Somebody else: a single close step, so it can sit under a game.
const JOINED: &[Knock] = &[knock(0, A3, 0.8), knock(70, D4, 1.0)];
const LEFT: &[Knock] = &[knock(0, D4, 1.0), knock(70, A3, 0.8)];
// A friend going live: a wider leap with more air, the one worth looking up for.
const FRIEND_LIVE: &[Knock] = &[knock(0, A3, 0.8), knock(130, E4, 1.0)];
// Knock, knock: someone at the door.
const REQUEST_IN: &[Knock] = &[knock(0, D4, 0.9), knock(110, D4, 1.0)];
// A small rising flourish, brighter than anything else in the set.
const FRIEND_ADDED: &[Knock] = &[knock(0, A3, 0.7), knock(60, D4, 0.85), knock(120, FS4, 1.0)];
// Two dull knocks, low and slow: told apart by register, not by alarm.
const ALERT: &[Knock] = &[knock(0, B2, 1.0), knock(150, B2, 0.9)];

// Interface cues, quieter. One knock up to arrive, a fourth below to leave.
const OPEN: &[Knock] = &[knock(0, A3, 1.0)];
const BACK: &[Knock] = &[knock(0, E3, 1.0)];
const CONFIRM: &[Knock] = &[knock(0, A3, 0.7), knock(45, D4, 1.0)];
const COPIED: &[Knock] = &[knock(0, D4, 0.75), knock(40, FS4, 1.0)];
const SELECT: &[Knock] = &[knock(0, B3, 1.0)];
const MENU_OPEN: &[Knock] = &[knock(0, FS3, 0.75), knock(32, A3, 1.0)];
const MENU_CLOSE: &[Knock] = &[knock(0, A3, 1.0), knock(32, FS3, 0.75)];

impl Cue {
    const ALL: [Cue; 9] = [
        Cue::Live,
        Cue::Ended,
        Cue::Connected,
        Cue::Joined,
        Cue::Left,
        Cue::FriendLive,
        Cue::RequestIn,
        Cue::FriendAdded,
        Cue::Alert,
    ];

    fn score(self) -> Score {
        let (notes, peak) = match self {
            Cue::Live | Cue::Ended => (if self == Cue::Live { LIVE } else { ENDED }, 0.34),
            Cue::Connected => (CONNECTED, 0.32),
            Cue::Joined | Cue::Left => (if self == Cue::Joined { JOINED } else { LEFT }, 0.25),
            Cue::FriendLive => (FRIEND_LIVE, 0.30),
            Cue::RequestIn => (REQUEST_IN, 0.27),
            Cue::FriendAdded => (FRIEND_ADDED, 0.30),
            Cue::Alert => (ALERT, 0.30),
        };
        Score {
            notes,
            peak,
            room: 0.12,
            tail_ms: 160,
        }
    }

    /// The rendered WAV, built once and kept for the life of the process.
    ///
    /// `SND_ASYNC` returns before playback finishes and reads the buffer as it
    /// goes, so the bytes have to outlive the call. A static is the only way to
    /// promise that without tracking when the sound stopped.
    fn wave(self) -> &'static [u8] {
        static WAVES: OnceLock<[Vec<u8>; Cue::ALL.len()]> = OnceLock::new();
        &WAVES.get_or_init(|| Cue::ALL.map(|cue| render(&cue.score())))[self as usize]
    }
}

impl UiCue {
    const ALL: [UiCue; 7] = [
        UiCue::Open,
        UiCue::Back,
        UiCue::Confirm,
        UiCue::Copied,
        UiCue::Select,
        UiCue::MenuOpen,
        UiCue::MenuClose,
    ];

    fn score(self) -> Score {
        let (notes, peak) = match self {
            UiCue::Open => (OPEN, 0.17),
            UiCue::Back => (BACK, 0.15),
            UiCue::Confirm => (CONFIRM, 0.19),
            UiCue::Copied => (COPIED, 0.18),
            UiCue::Select => (SELECT, 0.11),
            UiCue::MenuOpen => (MENU_OPEN, 0.13),
            UiCue::MenuClose => (MENU_CLOSE, 0.12),
        };
        // A trace of room, so a knock sounds like it happened somewhere
        // rather than inside the headphones.
        Score {
            notes,
            peak,
            room: 0.06,
            tail_ms: 80,
        }
    }

    fn wave(self) -> &'static [u8] {
        static WAVES: OnceLock<[Vec<u8>; UiCue::ALL.len()]> = OnceLock::new();
        &WAVES.get_or_init(|| UiCue::ALL.map(|cue| render(&cue.score())))[self as usize]
    }
}

fn render(score: &Score) -> Vec<u8> {
    let end = score.notes.iter().map(Knock::end_ms).max().unwrap_or(0);
    let mut samples = vec![0.0; synth::samples_for_ms(end)];
    for note in score.notes {
        note.mix(&mut samples);
    }
    if score.room > 0.0 {
        add_room(&mut samples, score.room, score.tail_ms);
    }
    wav(&finish(samples, score.peak, FADE_MS))
}

/// Play a stream cue, returning immediately.
///
/// Cues mix rather than replace each other (see `mixer`); a stream cue also
/// marks a short window in which interface cues play quieter beneath it.
pub fn play(cue: Cue) {
    let mut until = NOTIFICATION_UNTIL
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    if play_wave(cue.wave(), 1.0) {
        let last = cue
            .score()
            .notes
            .iter()
            .map(|note| note.at_ms)
            .max()
            .unwrap_or(0);
        *until = Some(Instant::now() + Duration::from_millis(u64::from(last)) + NOTIFICATION_HOLD);
    }
}
pub(crate) fn set_interface_sounds(enabled: bool) {
    INTERFACE_SOUNDS.store(enabled, Ordering::Relaxed);
}

/// Render every cue ahead of time, on a thread of its own.
///
/// The cues are synthesized on first use, and `play` and `interact` are
/// called from the window's thread. Left lazy, the first stream cue of a
/// session spent the whole stream table's synthesis - about 13 ms in a release
/// build, most of a frame - inside an update, a hitch at exactly the moment
/// something happened. A cue requested before this finishes waits for it
/// rather than rendering twice.
pub(crate) fn prepare() {
    let _ = std::thread::Builder::new()
        .name("orange-sound-prepare".into())
        .spawn(|| {
            // Asking for one cue renders its whole table.
            Cue::Live.wave();
            UiCue::Open.wave();
        });
}

/// Answer a deliberate action. While a stream cue is still being heard the
/// knock plays underneath it at a lower level: a friend going live matters
/// more than the click that happened alongside it.
pub(crate) fn interact(cue: UiCue) {
    if !INTERFACE_SOUNDS.load(Ordering::Relaxed) {
        return;
    }
    let Ok(until) = NOTIFICATION_UNTIL.try_lock() else {
        return;
    };
    let under_a_stream_cue = notification_holds(*until, Instant::now());
    drop(until);
    if !under_a_stream_cue {
        play_wave(cue.wave(), 1.0);
    } else if mixer::available() {
        play_wave(cue.wave(), 0.5);
    }
}
fn notification_holds(until: Option<Instant>, now: Instant) -> bool {
    until.is_some_and(|until| now < until)
}

fn play_wave(wave: &'static [u8], gain: f32) -> bool {
    if mixer::play(&wave[44..], gain) {
        return true;
    }
    // No audio device the mixer could open: fall back to the system player,
    // which cannot overlap cues but at least plays them.
    // SAFETY: the buffer is static, so it stays valid for the whole
    // asynchronous playback. SND_MEMORY means the pointer is data rather than a
    // name, so the PCWSTR type is only how PlaySound spells "some bytes".
    unsafe {
        PlaySoundW(
            PCWSTR(wave.as_ptr().cast()),
            None,
            SND_MEMORY | SND_ASYNC | SND_NODEFAULT | SND_FLAGS(0),
        )
        .as_bool()
    }
}
#[cfg(test)]
mod tests {
    use super::synth::{samples_for_ms, PARTIALS};
    use super::*;

    fn samples(wave: &[u8]) -> Vec<i16> {
        wave[44..]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|pair| i16::from_le_bytes(*pair))
            .collect()
    }

    fn peak(samples: &[i16]) -> i16 {
        samples
            .iter()
            .map(|sample| sample.saturating_abs())
            .max()
            .unwrap_or(0)
    }

    fn every_wave() -> Vec<(String, &'static [u8])> {
        Cue::ALL
            .iter()
            .map(|cue| (format!("{cue:?}"), cue.wave()))
            .chain(
                UiCue::ALL
                    .iter()
                    .map(|cue| (format!("{cue:?}"), cue.wave())),
            )
            .collect()
    }

    fn every_score() -> Vec<(String, Score)> {
        Cue::ALL
            .iter()
            .map(|cue| (format!("{cue:?}"), cue.score()))
            .chain(
                UiCue::ALL
                    .iter()
                    .map(|cue| (format!("{cue:?}"), cue.score())),
            )
            .collect()
    }

    fn pitches(notes: &[Knock]) -> Vec<f32> {
        notes.iter().map(|note| note.hz).collect()
    }

    #[test]
    fn every_cue_renders_a_wav_windows_will_accept() {
        for (name, wave) in every_wave() {
            assert_eq!(&wave[0..4], b"RIFF", "{name}");
            assert_eq!(&wave[8..12], b"WAVE", "{name}");
            assert_eq!(&wave[36..40], b"data", "{name}");
            // The two lengths in the header have to agree with the buffer, or
            // PlaySound reads past the end of it.
            let riff = u32::from_le_bytes(wave[4..8].try_into().unwrap()) as usize;
            let data = u32::from_le_bytes(wave[40..44].try_into().unwrap()) as usize;
            assert_eq!(riff, wave.len() - 8, "{name}");
            assert_eq!(data, wave.len() - 44, "{name}");
        }
    }

    #[test]
    fn cues_start_and_end_at_silence() {
        // Any jump from silence is a click, which sounds like a fault in the
        // audio device rather than like a deliberate sound.
        for (name, wave) in every_wave() {
            let samples = samples(wave);
            assert_eq!(samples[0], 0, "{name} opens with a click");
            assert_eq!(samples[samples.len() - 1], 0, "{name} ends with a click");
        }
    }

    #[test]
    fn every_strike_releases_before_its_internal_cutoff() {
        // The WAV tail fades to silence, but individual notes used to stop at
        // 90 ms mid-cycle, producing a step inside overlapping phrases.
        for (name, score) in every_score() {
            for note in score.notes {
                let end = samples_for_ms(note.at_ms) + samples_for_ms(note.end_ms() - note.at_ms);
                let mut dry = vec![0.0; end + 1];
                note.mix(&mut dry);
                let jump = (dry[end] - dry[end - 1]).abs();
                assert!(jump < 0.00001, "{name} {} Hz jump={jump}", note.hz);
            }
        }
    }

    #[test]
    fn nothing_clips_and_everything_is_heard() {
        for (name, wave) in every_wave() {
            let peak = peak(&samples(wave));
            assert!(
                peak < (f32::from(i16::MAX) * 0.40) as i16,
                "{name} peaks at {peak}"
            );
            assert!(
                peak > (f32::from(i16::MAX) * 0.08) as i16,
                "{name} peaks at {peak}"
            );
        }
    }

    #[test]
    fn no_cue_outstays_the_moment_it_marks() {
        for cue in Cue::ALL {
            assert!(
                samples(cue.wave()).len() <= samples_for_ms(700),
                "{cue:?} drags on"
            );
        }
        for cue in UiCue::ALL {
            assert!(
                samples(cue.wave()).len() <= samples_for_ms(260),
                "{cue:?} drags on"
            );
        }
    }

    #[test]
    fn every_cue_sounds_different() {
        let mut heard = std::collections::HashSet::new();
        for (name, wave) in every_wave() {
            assert!(heard.insert(wave), "{name} reuses another cue's waveform");
        }
    }

    #[test]
    fn every_note_is_in_one_key() {
        // The complaint that led here was that the cues did not belong to each
        // other. D major pentatonic has no two notes that clash, so any pair
        // of cues heard back to back agrees.
        const SCALE: [f32; 9] = [B2, D3, E3, FS3, A3, B3, D4, E4, FS4];
        for (name, score) in every_score() {
            for note in score.notes {
                assert!(SCALE.contains(&note.hz), "{name} plays {} Hz", note.hz);
            }
        }
    }

    #[test]
    fn starting_and_stopping_your_stream_are_exact_mirrors() {
        // Stop sounded like a different instrument from start. Now one is the
        // other reversed: same notes, same spacing, same weights.
        let mirrored = |a: &[Knock], b: &[Knock]| {
            let reversed: Vec<(f32, f32)> = b.iter().rev().map(|n| (n.hz, n.level)).collect();
            let forward: Vec<(f32, f32)> = a.iter().map(|n| (n.hz, n.level)).collect();
            let gaps = |notes: &[Knock]| -> Vec<u32> {
                notes.windows(2).map(|w| w[1].at_ms - w[0].at_ms).collect()
            };
            forward == reversed && gaps(a) == gaps(b)
        };
        assert!(mirrored(LIVE, ENDED));
        assert!(mirrored(JOINED, LEFT));
        assert!(mirrored(MENU_OPEN, MENU_CLOSE));
        assert_eq!(Cue::Live.score().peak, Cue::Ended.score().peak);
    }

    #[test]
    fn arrivals_rise_and_departures_fall() {
        for notes in [
            LIVE,
            CONNECTED,
            JOINED,
            FRIEND_LIVE,
            FRIEND_ADDED,
            CONFIRM,
            COPIED,
            MENU_OPEN,
        ] {
            let p = pitches(notes);
            assert!(p.windows(2).all(|w| w[0] < w[1]), "{p:?} should rise");
        }
        for notes in [ENDED, LEFT, MENU_CLOSE] {
            let p = pitches(notes);
            assert!(p.windows(2).all(|w| w[0] > w[1]), "{p:?} should fall");
        }
    }

    #[test]
    fn your_own_session_says_more_than_someone_elses_arrival() {
        // How many notes a cue plays is the part of the vocabulary that
        // survives being heard from another room.
        let session = LIVE.len().min(ENDED.len());
        let peer = JOINED.len().max(LEFT.len()).max(FRIEND_LIVE.len());
        assert!(session > peer, "{session} against {peer}");
        assert!(Cue::Joined.score().peak < Cue::Live.score().peak);
    }

    #[test]
    fn interface_cues_sit_below_every_stream_cue() {
        let quietest_stream = Cue::ALL
            .iter()
            .map(|cue| cue.score().peak)
            .fold(f32::MAX, f32::min);
        for cue in UiCue::ALL {
            assert!(cue.score().peak < quietest_stream, "{cue:?}");
        }
    }

    #[test]
    fn the_alert_is_the_lowest_sound_in_the_set() {
        let lowest = |notes: &[Knock]| notes.iter().map(|n| n.hz).fold(f32::MAX, f32::min);
        for (name, score) in every_score() {
            if name != "Alert" {
                assert!(lowest(score.notes) > lowest(ALERT), "{name}");
            }
        }
    }

    #[test]
    fn every_knock_keeps_an_overtone_a_laptop_speaker_can_play() {
        // The deep block's fundamentals sit below what laptop speakers
        // reproduce (they roll off hard under ~250-450 Hz). Its second mode is
        // what those speakers actually play, so it must land above that.
        let second_mode = PARTIALS[1].0;
        for (name, score) in every_score() {
            for note in score.notes {
                assert!(note.hz * second_mode >= 290.0, "{name} at {} Hz", note.hz);
            }
        }
    }

    #[test]
    fn interface_cues_wait_for_a_stream_cue_to_be_heard() {
        let now = Instant::now();
        assert!(!notification_holds(None, now));
        assert!(notification_holds(
            Some(now + Duration::from_millis(1)),
            now
        ));
        assert!(!notification_holds(Some(now), now));
    }

    #[test]
    #[ignore = "plays sound through the default device; run with --ignored"]
    fn rapid_presses_overlap_through_the_mixer() {
        // cargo test -p orange-client rapid_presses -- --ignored --nocapture
        //
        // Five quick selections and a stream cue on top: with the mixer they
        // overlap smoothly where PlaySound used to chop each one off.
        for _ in 0..5 {
            assert!(play_wave(UiCue::Select.wave(), 1.0));
            std::thread::sleep(Duration::from_millis(60));
        }
        assert!(play_wave(Cue::Live.wave(), 1.0));
        std::thread::sleep(Duration::from_millis(1_500));
        assert!(mixer::available(), "the mixer fell back to PlaySound");
    }

    #[test]
    #[ignore = "requires GStreamer process loopback and plays cues on the default audio device"]
    fn rapid_cues_are_captured_from_windows_output() {
        // Capture the process output, not merely the samples fed to waveOut.
        // Run alone: cargo test -p orange-client rapid_cues_are_captured -- --ignored --nocapture
        use std::process::{Command, Stdio};
        let directory = tempfile::tempdir().unwrap();
        let output = directory.path().join("output.raw");
        assert!(play_wave(UiCue::Select.wave(), 1.0));
        std::thread::sleep(Duration::from_millis(150));
        let mut capture = Command::new("gst-launch-1.0.exe")
            .args([
                "wasapi2src",
                "loopback=true",
                "loopback-mode=include-process-tree",
                &format!("loopback-target-pid={}", std::process::id()),
                "!",
                "audioconvert",
                "!",
                "audioresample",
                "!",
                "audio/x-raw,format=S16LE,rate=44100,channels=1,layout=interleaved",
                "!",
                "filesink",
                "buffer-mode=unbuffered",
                "location=output.raw",
            ])
            .current_dir(directory.path())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("gst-launch-1.0 must be on PATH");
        std::thread::sleep(Duration::from_millis(800));
        let before = mixer::output_stats();
        let mut played = true;
        for _ in 0..5 {
            played &= play_wave(UiCue::Select.wave(), 1.0);
            std::thread::sleep(Duration::from_millis(60));
        }
        played &= play_wave(Cue::Live.wave(), 1.0);
        std::thread::sleep(Duration::from_millis(1_500));
        let after = mixer::output_stats();
        let _ = capture.kill();
        let result = capture.wait_with_output().unwrap();
        let bytes = std::fs::read(output).unwrap_or_default();
        let captured: Vec<i16> = bytes
            .as_chunks::<2>()
            .0
            .iter()
            .map(|pair| i16::from_le_bytes(*pair))
            .collect();
        let peak = peak(&captured);
        let max_step = captured
            .windows(2)
            .map(|pair| (i32::from(pair[1]) - i32::from(pair[0])).abs())
            .max()
            .unwrap_or(0);
        eprintln!(
            "captured {} samples, peak={peak}, max_step={max_step}, stdout={}, stderr={}",
            captured.len(),
            String::from_utf8_lossy(&result.stdout),
            String::from_utf8_lossy(&result.stderr)
        );
        assert!(played);
        assert!(mixer::available(), "the mixer fell back to PlaySound");
        eprintln!("waveOut sessions/fully drained queues: {before:?} -> {after:?}");
        assert!(
            before.0 > 0 && after.0 == before.0,
            "device restarted during rapid cues"
        );
        assert!(peak > 100, "no audible process output was captured");
        let reference = samples(Cue::Live.wave());
        let start = samples_for_ms(140);
        let end = samples_for_ms(260);
        let expected_energy: f64 = (start..end)
            .step_by(13)
            .map(|index| f64::from(reference[index]).powi(2))
            .sum();
        let mut best = (0, 0.0_f64);
        for offset in 0..captured.len().saturating_sub(reference.len()) {
            let mut dot = 0.0;
            let mut energy = 0.0;
            for index in (start..end).step_by(13) {
                let expected = f64::from(reference[index]);
                let heard = f64::from(captured[offset + index]);
                dot += expected * heard;
                energy += heard * heard;
            }
            if energy > 1_000_000.0 {
                let correlation = dot / (energy * expected_energy).sqrt();
                if correlation > best.1 {
                    best = (offset, correlation);
                }
            }
        }
        eprintln!(
            "Live capture alignment={} samples, correlation={:.3}",
            best.0, best.1
        );
        assert!(
            best.1 > 0.7,
            "could not identify Live in the output capture"
        );
        for ms in [90, 180, 270] {
            let center = best.0 + samples_for_ms(ms);
            assert!(center >= 8 && center + 9 <= captured.len());
            let step = captured[center - 8..center + 9]
                .windows(2)
                .map(|pair| (i32::from(pair[1]) - i32::from(pair[0])).abs())
                .max()
                .unwrap();
            eprintln!("Live {ms}ms cutoff neighbourhood max step={step}");
            if ms == 180 {
                // This note ends after the last selection has finished. The
                // original waveform's hard cutoff survived Windows output;
                // scale the tolerance by captured volume for different devices.
                let tolerance = (f32::from(peak) * 0.035) as i32 + 3;
                assert!(step <= tolerance, "output cutoff step {step} > {tolerance}");
            }
        }
    }

    #[test]
    #[ignore = "writes files for listening; run with --ignored"]
    fn export_cues_for_listening() {
        // cargo test -p orange-client export_cues -- --ignored --nocapture
        //
        // Audition the exact clips without launching the app or provoking events.
        let directory = std::env::temp_dir().join("orange-cues");
        std::fs::create_dir_all(&directory).unwrap();
        for (name, wave) in every_wave() {
            let path = directory.join(format!("{name}.wav").to_lowercase());
            std::fs::write(&path, wave).unwrap();
            println!("{}", path.display());
        }
    }
}

#[cfg(test)]
#[path = "sound/idle_output_tests.rs"]
mod idle_output_tests;
