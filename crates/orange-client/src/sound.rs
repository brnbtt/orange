//! Every sound the client makes, and the shared Windows playback slot.
//!
//! There are two families, and the split is the design:
//!
//! - [`Cue`]s mark things that happen to a stream - going live, someone
//!   arriving, a friend starting, a failure. They are played on a soft mallet
//!   instrument and always play, because they often arrive while the user is
//!   looking at a game rather than at this window.
//! - [`UiCue`]s answer a handful of deliberate actions in the window: moving
//!   between screens and confirming something that has no other visible
//!   result. They are a short wooden knock, and the Settings switch turns them
//!   off.
//!
//! Hovering makes no sound, and most buttons do not either. Earlier builds gave
//! every control a hover voice and a press sound; sweeping the pointer across
//! the friends list became a stream of ticks, and the cues that actually meant
//! something were lost in it. Fewer sounds, each one worth hearing, is the rule
//! any new call site should follow.

mod synth;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};
use synth::{add_room, finish, wav, Bell, Knock};
use windows::core::PCWSTR;
use windows::Win32::Media::Audio::{PlaySoundW, SND_ASYNC, SND_FLAGS, SND_MEMORY, SND_NODEFAULT};

static INTERFACE_SOUNDS: AtomicBool = AtomicBool::new(true);
/// When the most recent stream cue stops needing the slot to itself.
static NOTIFICATION_UNTIL: Mutex<Option<Instant>> = Mutex::new(None);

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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum UiCue {
    /// Arriving somewhere: a screen, a panel.
    Open,
    /// Leaving it again.
    Back,
    /// An action that worked but changed nothing on screen to prove it, like
    /// copying a code or sending a friend request.
    Confirm,
}

#[derive(Clone, Copy)]
enum Note {
    Bell(Bell),
    Knock(Knock),
}

impl Note {
    fn at_ms(&self) -> u32 {
        match self {
            Note::Bell(bell) => bell.at_ms,
            Note::Knock(knock) => knock.at_ms,
        }
    }

    fn end_ms(&self) -> u32 {
        match self {
            Note::Bell(bell) => bell.end_ms(),
            Note::Knock(knock) => knock.end_ms(),
        }
    }

    fn mix(&self, out: &mut [f32]) {
        match self {
            Note::Bell(bell) => bell.mix(out),
            Note::Knock(knock) => knock.mix(out),
        }
    }
}

const fn bell(at_ms: u32, hz: f32, level: f32, ring: f32) -> Note {
    Note::Bell(Bell {
        at_ms,
        hz,
        level,
        ring,
    })
}

const fn knock(at_ms: u32, hz: f32, level: f32) -> Note {
    Note::Knock(Knock { at_ms, hz, level })
}

/// What a cue plays and how loud it ends up.
struct Score {
    notes: &'static [Note],
    /// Peak sample, as a fraction of full scale, after normalising.
    peak: f32,
    /// How much of the shared room to mix in.
    room: f32,
    /// How long the room may ring after the last note.
    tail_ms: u32,
}

// Pitches. The stream cues share one key, D major, so any two of them heard
// back to back - a friend going live, then you joining - sound related.
const B4: f32 = 493.88;
const D5: f32 = 587.33;
const FS5: f32 = 739.99;
const A5: f32 = 880.00;
const B5: f32 = 987.77;
const E6: f32 = 1_318.51;

const FADE_MS: u32 = 12;
/// How long after its last strike a stream cue keeps interface cues out of
/// the slot. Long enough that the chord is heard whole; the ring after it can
/// be cut by a click without anyone missing it.
const NOTIFICATION_HOLD: Duration = Duration::from_millis(260);

// Your own session: the whole major triad, rising to start and falling to end.
const LIVE: &[Note] = &[
    bell(0, D5, 0.70, 0.13),
    bell(80, FS5, 0.80, 0.13),
    bell(160, A5, 1.00, 0.21),
];
const ENDED: &[Note] = &[
    bell(0, A5, 0.80, 0.12),
    bell(90, FS5, 0.85, 0.12),
    bell(180, D5, 1.00, 0.19),
];
// Somebody else: a single close step, quieter, so it can sit under a game.
const JOINED: &[Note] = &[bell(0, FS5, 0.70, 0.09), bell(65, B5, 1.00, 0.16)];
const LEFT: &[Note] = &[bell(0, B5, 0.70, 0.09), bell(70, FS5, 1.00, 0.15)];
// A friend going live: a wider leap with more air between the notes, the one
// stream cue worth looking up for.
const FRIEND_LIVE: &[Note] = &[bell(0, A5, 0.75, 0.11), bell(120, E6, 1.00, 0.22)];
// Two muted knocks on the same pitch. Wood rather than the bell everything
// else uses, so a failure is told apart by its timbre without an alarm tone.
const ALERT: &[Note] = &[
    knock(0, 392.0, 1.0),
    bell(2, B4, 0.45, 0.05),
    knock(140, 392.0, 1.0),
    bell(142, B4, 0.45, 0.05),
];

// Interface cues are one knock each, pitched up to arrive and down to leave.
// Confirm adds a quiet bell on top, a small reward for an action whose only
// other result is something invisible landing on the clipboard or the relay.
const OPEN: &[Note] = &[knock(0, 560.0, 1.0), bell(0, 1_680.0, 0.18, 0.03)];
const BACK: &[Note] = &[knock(0, 415.0, 1.0)];
const CONFIRM: &[Note] = &[knock(0, 440.0, 1.0), bell(12, E6, 0.45, 0.06)];

impl Cue {
    const ALL: [Cue; 6] = [
        Cue::Live,
        Cue::Ended,
        Cue::Joined,
        Cue::Left,
        Cue::FriendLive,
        Cue::Alert,
    ];

    fn score(self) -> Score {
        let (notes, peak, room) = match self {
            Cue::Live => (LIVE, 0.36, 0.20),
            Cue::Ended => (ENDED, 0.32, 0.20),
            Cue::Joined => (JOINED, 0.25, 0.16),
            Cue::Left => (LEFT, 0.23, 0.16),
            Cue::FriendLive => (FRIEND_LIVE, 0.30, 0.22),
            Cue::Alert => (ALERT, 0.30, 0.08),
        };
        Score {
            notes,
            peak,
            room,
            tail_ms: 180,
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
    const ALL: [UiCue; 3] = [UiCue::Open, UiCue::Back, UiCue::Confirm];

    fn score(self) -> Score {
        let (notes, peak) = match self {
            UiCue::Open => (OPEN, 0.17),
            UiCue::Back => (BACK, 0.15),
            UiCue::Confirm => (CONFIRM, 0.19),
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
    let end = score.notes.iter().map(Note::end_ms).max().unwrap_or(0);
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
/// `PlaySound` has one slot per process, so a second cue cuts the first short.
/// For stream events that is the behaviour you want: rapid events collapse
/// into the most recent one rather than queuing into a stutter.
pub fn play(cue: Cue) {
    let mut until = NOTIFICATION_UNTIL
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    if play_wave(cue.wave()) {
        let last = cue.score().notes.iter().map(Note::at_ms).max().unwrap_or(0);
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

/// Answer a deliberate action, unless a stream cue is still being heard: a
/// friend going live matters more than the click that happened alongside it.
pub(crate) fn interact(cue: UiCue) {
    if !INTERFACE_SOUNDS.load(Ordering::Relaxed) {
        return;
    }
    let Ok(until) = NOTIFICATION_UNTIL.try_lock() else {
        return;
    };
    if !notification_holds(*until, Instant::now()) {
        play_wave(cue.wave());
    }
}

fn notification_holds(until: Option<Instant>, now: Instant) -> bool {
    until.is_some_and(|until| now < until)
}

fn play_wave(wave: &'static [u8]) -> bool {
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
    use super::synth::samples_for_ms;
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

    fn bells(notes: &[Note]) -> Vec<Bell> {
        notes
            .iter()
            .filter_map(|note| match note {
                Note::Bell(bell) => Some(*bell),
                Note::Knock(_) => None,
            })
            .collect()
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
    fn nothing_clips_and_everything_is_heard() {
        for (name, wave) in every_wave() {
            let peak = peak(&samples(wave));
            assert!(
                peak < (f32::from(i16::MAX) * 0.40) as i16,
                "{name} peaks at {peak}"
            );
            assert!(
                peak > (f32::from(i16::MAX) * 0.12) as i16,
                "{name} peaks at {peak}"
            );
        }
    }

    #[test]
    fn no_cue_outstays_the_moment_it_marks() {
        // Long enough to ring, short enough to be over before the next thing
        // happens. Interface cues answer a click and must be gone by the time
        // the next click could land.
        for cue in Cue::ALL {
            let length = samples(cue.wave()).len();
            assert!(length <= samples_for_ms(1_600), "{cue:?} drags on");
        }
        for cue in UiCue::ALL {
            let length = samples(cue.wave()).len();
            assert!(length <= samples_for_ms(450), "{cue:?} drags on");
        }
    }

    #[test]
    fn interface_cues_sit_well_below_stream_cues() {
        // A click is an answer to something you just did; it should never be
        // as loud as the news that a friend went live.
        let quietest_stream = Cue::ALL
            .iter()
            .map(|cue| cue.score().peak)
            .fold(f32::MAX, f32::min);
        for cue in UiCue::ALL {
            assert!(cue.score().peak < quietest_stream, "{cue:?}");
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
    fn a_stranger_arriving_never_drowns_out_your_own_session() {
        // Peer cues fire while the user is mid-game and are ambient; session
        // cues answer a question they actually asked.
        let session = Cue::Live.score().peak.min(Cue::Ended.score().peak);
        for cue in [Cue::Joined, Cue::Left] {
            assert!(cue.score().peak < session, "{cue:?}");
        }
    }

    #[test]
    fn your_own_session_always_says_more_than_someone_elses_arrival() {
        // How many notes a cue plays is load-bearing rather than decorative:
        // it is the only part of the vocabulary that survives being heard from
        // another room with the door shut. Your stream starting or ending runs
        // the whole chord; somebody else arriving is a single step.
        let session = LIVE.len().min(ENDED.len());
        let peer = JOINED.len().max(LEFT.len()).max(FRIEND_LIVE.len());
        assert!(session > peer, "{session} against {peer}");
    }

    #[test]
    fn beginnings_and_endings_step_in_opposite_directions() {
        // The vocabulary is only learnable if it is consistent: whatever
        // "started" sounds like, "ended" is that backwards. Same for a viewer
        // arriving and leaving.
        for (up, down) in [(LIVE, ENDED), (JOINED, LEFT)] {
            let rising: Vec<f32> = bells(up).iter().map(|bell| bell.hz).collect();
            let falling: Vec<f32> = bells(down).iter().rev().map(|bell| bell.hz).collect();
            assert_eq!(rising, falling);
            assert!(rising[0] < rising[rising.len() - 1], "has to rise");
        }
    }

    #[test]
    fn a_friend_going_live_leaps_further_and_slower_than_a_viewer_arriving() {
        let interval = |notes: &[Note]| {
            let bells = bells(notes);
            (bells[1].hz / bells[0].hz, bells[1].at_ms - bells[0].at_ms)
        };
        let (friend_leap, friend_gap) = interval(FRIEND_LIVE);
        let (peer_leap, peer_gap) = interval(JOINED);
        assert!(friend_leap > peer_leap);
        assert!(friend_gap > peer_gap);
    }

    #[test]
    fn the_alert_is_two_separated_knocks_on_one_pitch() {
        let knocks: Vec<&Knock> = ALERT
            .iter()
            .filter_map(|note| match note {
                Note::Knock(knock) => Some(knock),
                Note::Bell(_) => None,
            })
            .collect();
        let [first, second] = knocks[..] else {
            panic!("the alert should have two knocks");
        };
        assert_eq!(first.hz, second.hz);
        assert!(second.at_ms - first.at_ms >= 120);
    }

    #[test]
    fn every_bell_survives_a_laptop_speaker() {
        // Laptops roll off hard below about 450 Hz - some ship a 250 Hz high
        // pass in the codec to protect the driver - so every bell keeps its
        // fundamental above that, and below the point where a short tone stops
        // reading as a chime and starts reading as an alarm.
        for cue in Cue::ALL {
            for bell in bells(cue.score().notes) {
                assert!(
                    (450.0..=1_400.0).contains(&bell.hz),
                    "{cue:?} at {} Hz",
                    bell.hz
                );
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
