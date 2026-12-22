//! Technical detail behind the failures the interface reports in plain words.
//!
//! The interface says what happened and what to do about it, in the user's
//! language. The error it came from is English, often a system message, and
//! used to be spliced into that sentence. It goes here instead: a small text
//! file beside the session diagnostics, which Settings -> Diagnostics -> Open
//! folder shows. Nothing uploads it; reports attach only `orange-media-*` logs.

use std::fmt::Display;
use std::io::Write;
use std::path::Path;
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const FILE: &str = "orange-client.log";
const PREVIOUS: &str = "orange-client.previous.log";
const MAX_BYTES: u64 = 128 * 1024;
const MAX_DETAIL_CHARS: usize = 1_000;
/// An unreachable relay fails every poll. Saying so once in a while is enough.
const REPEAT_AFTER: Duration = Duration::from_secs(5 * 60);

/// Record why `what` failed. Never fails itself: losing a line of detail must
/// not cost the user the message that prompted it.
pub(crate) fn note(what: &'static str, detail: impl Display) {
    static RECENT: Mutex<Vec<(&'static str, String, Instant)>> = Mutex::new(Vec::new());

    let detail = detail.to_string();
    {
        let mut recent = RECENT.lock().unwrap_or_else(|error| error.into_inner());
        recent.retain(|(_, _, at)| at.elapsed() < REPEAT_AFTER);
        if recent
            .iter()
            .any(|(known, text, _)| *known == what && *text == detail)
        {
            return;
        }
        recent.push((what, detail.clone(), Instant::now()));
    }
    // Tests fail on purpose, and must not write that into a real log.
    if cfg!(test) {
        return;
    }
    if let Some(directory) = crate::supervisor::diagnostics_directory() {
        let _ = append(&directory, what, &detail);
    }
}

fn append(directory: &Path, what: &str, detail: &str) -> std::io::Result<()> {
    std::fs::create_dir_all(directory)?;
    let path = directory.join(FILE);
    if path.metadata().is_ok_and(|file| file.len() > MAX_BYTES) {
        std::fs::rename(&path, directory.join(PREVIOUS))?;
    }
    let at = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis();
    let detail: String = detail
        .chars()
        .map(|character| {
            if character.is_control() {
                ' '
            } else {
                character
            }
        })
        .take(MAX_DETAIL_CHARS)
        .collect();
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)?;
    writeln!(
        file,
        "{at}\t{}\t{what}\t{detail}",
        crate::update::build_label()
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn details_are_kept_one_per_line_in_a_file_that_cannot_grow_forever() {
        // An error can span lines and an offline machine fails for days.
        let directory = tempfile::tempdir().unwrap();
        append(directory.path(), "friends", "dns error\nCaused by: no host").unwrap();
        append(directory.path(), "login", "timed out").unwrap();
        let path = directory.path().join(FILE);
        let text = std::fs::read_to_string(&path).unwrap();
        let lines: Vec<_> = text.lines().collect();
        assert_eq!(lines.len(), 2);
        assert!(lines[0].ends_with("friends\tdns error Caused by: no host"));

        std::fs::write(&path, vec![b'x'; MAX_BYTES as usize + 1]).unwrap();
        append(directory.path(), "friends", "again").unwrap();
        assert!(path.metadata().unwrap().len() < 200);
        assert!(directory.path().join(PREVIOUS).is_file());
    }
}
