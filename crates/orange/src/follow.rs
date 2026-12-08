//! Following a game from its client into the match and back.
//!
//! League of Legends is two programs: the client, where people queue and pick
//! champions, and a separate game window that opens when the match loads and
//! closes when it ends. Sharing the client used to show viewers a frozen lobby
//! for the whole match, and sharing the game ended the stream when the match
//! did, because its window was gone. A host now shares the family: the stream
//! moves to the game when it opens and back to the client when it closes,
//! without viewers rejoining.

use std::cmp::Reverse;
use std::time::{Duration, Instant};

use crate::targets::CaptureTarget;

/// Programs that are one thing to the person streaming them. Each lists its
/// executables from the window to prefer down.
const FAMILIES: &[&[&str]] = &[&["League of Legends.exe", "LeagueClientUx.exe"]];

/// How often the host looks for a better window in the family.
pub(crate) const FOLLOW_INTERVAL: Duration = Duration::from_secs(1);

/// How long a stream waits for another family window after the shared one
/// closes. Leaving a League match can relaunch the client from scratch, which
/// takes a while on a slow disk.
const LOST_GRACE: Duration = Duration::from_secs(90);

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Follow {
    Stay,
    Switch(CaptureTarget),
    /// The shared window closed and nothing in its family replaced it.
    GiveUp,
}

#[derive(Debug)]
pub(crate) struct WindowFollower {
    family: &'static [&'static str],
    current: isize,
    rank: usize,
    lost_since: Option<Instant>,
}

impl WindowFollower {
    /// A follower for a shared window, when its program belongs to a family.
    pub(crate) fn for_window(hwnd: isize, process: &str) -> Option<Self> {
        FAMILIES.iter().find_map(|family| {
            Some(Self {
                family,
                current: hwnd,
                rank: rank_in(family, process)?,
                lost_since: None,
            })
        })
    }

    pub(crate) fn current(&self) -> isize {
        self.current
    }

    /// Decide whether to move the stream, given the windows that could be
    /// captured right now and whether the shared one still exists.
    ///
    /// A window the person is still using is left alone unless a window that
    /// ranks higher opens: alt-tabbing out of the match minimizes the game, and
    /// bouncing the stream to the lobby and back each time would be worse than
    /// the frozen frame.
    pub(crate) fn poll(
        &mut self,
        windows: &[CaptureTarget],
        current_alive: bool,
        now: Instant,
    ) -> Follow {
        let best = windows
            .iter()
            .filter_map(|window| Some((rank_in(self.family, &window.process)?, window)))
            .min_by_key(|(rank, window)| {
                (
                    *rank,
                    Reverse(i64::from(window.width) * i64::from(window.height)),
                )
            });
        match best {
            Some((rank, window))
                if window.hwnd != self.current && (!current_alive || rank < self.rank) =>
            {
                self.current = window.hwnd;
                self.rank = rank;
                self.lost_since = None;
                Follow::Switch(window.clone())
            }
            _ if current_alive => {
                self.lost_since = None;
                Follow::Stay
            }
            _ => {
                let since = *self.lost_since.get_or_insert(now);
                if now.saturating_duration_since(since) >= LOST_GRACE {
                    Follow::GiveUp
                } else {
                    Follow::Stay
                }
            }
        }
    }
}

fn rank_in(family: &[&str], process: &str) -> Option<usize> {
    family
        .iter()
        .position(|member| member.eq_ignore_ascii_case(process))
}

#[cfg(test)]
mod tests {
    use super::*;

    const CLIENT: &str = "LeagueClientUx.exe";
    const GAME: &str = "League of Legends.exe";

    fn window(hwnd: isize, process: &str, width: i32, height: i32) -> CaptureTarget {
        CaptureTarget {
            hwnd,
            pid: hwnd as u32,
            title: "League of Legends".to_string(),
            process: process.to_string(),
            width,
            height,
        }
    }

    #[test]
    fn only_windows_of_a_known_family_are_followed() {
        assert!(WindowFollower::for_window(1, CLIENT).is_some());
        assert!(WindowFollower::for_window(1, "league of legends.exe").is_some());
        assert!(WindowFollower::for_window(1, "chrome.exe").is_none());
        assert!(WindowFollower::for_window(1, "").is_none());
    }

    #[test]
    fn the_stream_moves_to_the_match_when_it_loads() {
        // Sharing the League client used to show viewers the lobby, frozen,
        // for the whole match.
        let now = Instant::now();
        let mut follower = WindowFollower::for_window(1, CLIENT).unwrap();
        let client = window(1, CLIENT, 1280, 720);
        let game = window(2, GAME, 1920, 1080);
        let browser = window(3, "chrome.exe", 2560, 1440);

        assert_eq!(
            follower.poll(&[client.clone(), browser.clone()], true, now),
            Follow::Stay
        );
        assert_eq!(
            follower.poll(&[browser, client, game.clone()], true, now),
            Follow::Switch(game)
        );
        assert_eq!(follower.current(), 2);
    }

    #[test]
    fn the_stream_returns_to_the_client_when_the_match_ends() {
        // The game window closing used to end the stream outright.
        let now = Instant::now();
        let mut follower = WindowFollower::for_window(2, GAME).unwrap();
        let client = window(1, CLIENT, 1280, 720);

        // While the match runs, the client stays in the background.
        assert_eq!(
            follower.poll(std::slice::from_ref(&client), true, now),
            Follow::Stay
        );
        assert_eq!(
            follower.poll(std::slice::from_ref(&client), false, now),
            Follow::Switch(client)
        );
    }

    #[test]
    fn a_minimized_match_keeps_the_stream_on_the_game() {
        // A fullscreen game minimizes on alt-tab and drops out of the window
        // list; flipping viewers to the lobby each time would be jarring.
        let now = Instant::now();
        let mut follower = WindowFollower::for_window(2, GAME).unwrap();
        assert_eq!(
            follower.poll(&[window(1, CLIENT, 1280, 720)], true, now),
            Follow::Stay
        );
        assert_eq!(follower.current(), 2);
    }

    #[test]
    fn a_closed_window_waits_for_its_family_before_giving_up() {
        // Leaving a match can relaunch the client, which takes seconds; the
        // stream holds its last frame meanwhile instead of ending.
        let start = Instant::now();
        let mut follower = WindowFollower::for_window(2, GAME).unwrap();
        let client = window(5, CLIENT, 1280, 720);

        assert_eq!(follower.poll(&[], false, start), Follow::Stay);
        assert_eq!(
            follower.poll(&[], false, start + Duration::from_secs(10)),
            Follow::Stay
        );
        assert_eq!(
            follower.poll(
                std::slice::from_ref(&client),
                false,
                start + Duration::from_secs(20)
            ),
            Follow::Switch(client)
        );

        let mut abandoned = WindowFollower::for_window(2, GAME).unwrap();
        assert_eq!(abandoned.poll(&[], false, start), Follow::Stay);
        assert_eq!(
            abandoned.poll(&[], false, start + LOST_GRACE),
            Follow::GiveUp
        );
    }

    #[test]
    fn the_largest_window_of_the_best_program_wins() {
        let now = Instant::now();
        let mut follower = WindowFollower::for_window(9, CLIENT).unwrap();
        let small = window(3, GAME, 640, 480);
        let large = window(4, GAME, 1920, 1080);
        assert_eq!(
            follower.poll(&[small, large.clone()], false, now),
            Follow::Switch(large)
        );
    }
}
