use super::{mixer, play_wave, synth, UiCue};
use std::time::Duration;

fn samples(wave: &[u8]) -> Vec<i16> {
    wave[44..]
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| i16::from_le_bytes(*pair))
        .collect()
}

// Process loopback verifies cue delivery and queue health; it cannot measure
// an analog pop from a physical output device.
#[test]
#[ignore = "requires GStreamer process loopback and plays cues on the default audio device"]
fn first_cue_after_idle_is_captured_from_windows_output() {
    use std::process::{Command, Stdio};

    let directory = tempfile::tempdir().unwrap();
    let output = directory.path().join("output.raw");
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
    std::thread::sleep(Duration::from_millis(300));

    let before = mixer::output_stats();
    assert!(play_wave(UiCue::Select.wave(), 1.0));
    std::thread::sleep(Duration::from_millis(2_500));
    let after_idle = mixer::output_stats();
    assert!(play_wave(UiCue::Select.wave(), 1.0));
    std::thread::sleep(Duration::from_millis(500));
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
    let reference = samples(UiCue::Select.wave());
    let match_range = synth::samples_for_ms(15)..synth::samples_for_ms(80);
    let expected_energy: f64 = match_range
        .clone()
        .step_by(13)
        .map(|index| f64::from(reference[index]).powi(2))
        .sum();
    let find_match = |search: std::ops::Range<usize>| {
        let mut best = (0, 0.0_f64);
        let last = captured.len().saturating_sub(reference.len());
        for offset in search.start..search.end.min(last) {
            let mut dot = 0.0;
            let mut energy = 0.0;
            for index in match_range.clone().step_by(13) {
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
        best
    };
    let first = find_match(0..synth::samples_for_ms(2_000));
    let after_idle_match = find_match(synth::samples_for_ms(2_400)..captured.len());
    let max_step = |start: usize| {
        captured[start..(start + reference.len()).min(captured.len())]
            .windows(2)
            .map(|pair| (i32::from(pair[1]) - i32::from(pair[0])).abs())
            .max()
            .unwrap_or(0)
    };

    eprintln!(
        "sessions/empty queues: {before:?} -> {after_idle:?} -> {after:?}; captured {} samples; first cue offset/correlation/step={}/{:.3}/{}; after-idle cue offset/correlation/step={}/{:.3}/{}; stdout={}, stderr={}",
        captured.len(),
        first.0,
        first.1,
        max_step(first.0),
        after_idle_match.0,
        after_idle_match.1,
        max_step(after_idle_match.0),
        String::from_utf8_lossy(&result.stdout),
        String::from_utf8_lossy(&result.stderr),
    );

    assert!(mixer::available(), "the mixer fell back to PlaySound");
    assert_eq!(
        after_idle.0,
        before.0 + 1,
        "the first output session did not open"
    );
    assert_eq!(
        after.0,
        after_idle.0 + 1,
        "the mixer did not reopen after idle"
    );
    assert_eq!(
        after.1, before.1,
        "the output queue drained during the cold-start/idle-start capture"
    );
    assert!(
        first.1 > 0.7,
        "could not identify the initial cue in loopback"
    );
    assert!(
        after_idle_match.1 > 0.7,
        "could not identify the first cue after idle in loopback"
    );
}
