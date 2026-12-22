//! Decide when a low frame rate is the network's doing, and whose side of it.
//!
//! The frame rate alone says nothing: a paused game or a 30 fps source looks
//! the same as a full connection. What only the network does is lose packets
//! or deliver them ever later than their own timestamps. A source that makes
//! fewer frames still delivers each of them on time.

use super::received::{Media, ReceivedPackets, StreamSample};
use crate::overlay::NetworkTrouble;
use anyhow::{Context, Result};
use std::collections::VecDeque;
use std::net::{SocketAddr, ToSocketAddrs, UdpSocket};
use std::sync::{mpsc, Arc};
use std::time::{Duration, Instant};

const SECOND: Duration = Duration::from_secs(1);
/// Falling behind by this much in a second is a frame rate about 6% low.
/// The host's own queues hold a few frames, far less than three such seconds.
const FALLING_BEHIND_MS: i64 = 60;
/// Trouble in three of five seconds is more than one stall.
const RECENT_SECONDS: usize = 5;
const TROUBLED_SECONDS: usize = 3;
/// Longer than it takes to show, so a link on the edge does not flicker.
const CLEAR_SECONDS: u32 = 10;
/// How many checks of this viewer's own connection a verdict needs.
const LINE_CHECKS: usize = 3;
const LINE_HISTORY: usize = 10;
/// Waiting longer than this for those checks is worse than an unclear notice.
const LINE_PATIENCE: u32 = 3;
/// More than a healthy home connection varies, less than a filled one adds.
const LINE_SLOWER: Duration = Duration::from_millis(30);

/// One second of evidence.
#[derive(Clone, Copy, Debug, Default)]
struct Second {
    lost: u64,
    /// How much later than before media arrives.
    behind_ms: Option<i64>,
    /// Whether this viewer's connection was slow or lossy to somewhere else
    /// too. Unknown without enough answers to compare.
    line_troubled: Option<bool>,
}

impl Second {
    fn troubled(self) -> bool {
        self.lost > 0
            || self
                .behind_ms
                .is_some_and(|behind| behind >= FALLING_BEHIND_MS)
    }
}

#[derive(Default)]
struct Detector {
    recent: VecDeque<bool>,
    line: VecDeque<bool>,
    quiet: u32,
    waited: u32,
    shown: NetworkTrouble,
}

impl Detector {
    /// Something may be starting, so check the connection more often.
    fn suspicious(&self) -> bool {
        self.shown != NetworkTrouble::None || self.recent.contains(&true)
    }

    fn observe(&mut self, second: Second) -> NetworkTrouble {
        let troubled = second.troubled();
        self.recent.push_back(troubled);
        if self.recent.len() > RECENT_SECONDS {
            self.recent.pop_front();
        }
        self.quiet = if troubled { 0 } else { self.quiet + 1 };
        if !self.suspicious() || self.quiet >= CLEAR_SECONDS {
            self.line.clear();
            self.waited = 0;
            self.shown = NetworkTrouble::None;
            return self.shown;
        }
        // Answers are judged a second after they were due. Once the stream is
        // fine again they say nothing about what was wrong with it.
        if let Some(line) = second.line_troubled.filter(|_| self.quiet <= 1) {
            self.line.push_back(line);
            if self.line.len() > LINE_HISTORY {
                self.line.pop_front();
            }
        }
        if self.shown == NetworkTrouble::None {
            let lasting = self.recent.iter().filter(|bad| **bad).count() >= TROUBLED_SECONDS;
            if !lasting {
                self.waited = 0;
                return self.shown;
            }
            self.waited += 1;
            if self.line.len() < LINE_CHECKS && self.waited <= LINE_PATIENCE {
                return self.shown;
            }
        }
        // Only trouble on this connection in most of the same seconds may
        // blame this viewer. Anything less stays unclear.
        let slow = self.line.iter().filter(|bad| **bad).count();
        self.shown = if slow >= LINE_CHECKS && slow * 3 >= self.line.len() * 2 {
            NetworkTrouble::Viewer
        } else {
            NetworkTrouble::Unclear
        };
        self.shown
    }
}

/// Times small questions to a server that has nothing to do with the stream.
///
/// A connection filled by the stream or by a download delays or drops those
/// answers too. The host's full upload cannot.
struct Line {
    socket: UdpSocket,
    asked: VecDeque<(Instant, [u8; 12], Option<Duration>)>,
    normal: VecDeque<Duration>,
}

impl Line {
    fn open(server: SocketAddr) -> std::io::Result<Self> {
        let local = if server.ip().is_loopback() {
            "127.0.0.1:0"
        } else {
            "0.0.0.0:0"
        };
        let socket = UdpSocket::bind(local)?;
        socket.connect(server)?;
        Ok(Self {
            socket,
            asked: VecDeque::new(),
            normal: VecDeque::new(),
        })
    }

    fn ask(&mut self) {
        let id = crate::troubleshoot::random_transaction_id();
        self.asked.push_back((Instant::now(), id, None));
        // A failure to send is an answer that never comes.
        let _ = self
            .socket
            .send(&crate::troubleshoot::stun_binding_request(id));
    }

    fn waiting(&self, now: Instant) -> bool {
        self.asked
            .iter()
            .any(|(at, _, answer)| answer.is_none() && now - *at < SECOND)
    }

    fn listen(&mut self, patience: Duration) {
        let _ = self
            .socket
            .set_read_timeout(Some(patience.max(Duration::from_millis(1))));
        let mut packet = [0u8; 512];
        let Ok(size) = self.socket.recv(&mut packet) else {
            // Windows returns at once when an earlier question was refused.
            std::thread::sleep(Duration::from_millis(1));
            return;
        };
        if size < 20 || packet[..2] != [0x01, 0x01] {
            return;
        }
        if let Some((at, _, answer)) = self
            .asked
            .iter_mut()
            .find(|(_, id, _)| packet[8..20] == *id)
        {
            answer.get_or_insert(at.elapsed());
        }
    }

    fn normal(&self) -> Option<Duration> {
        let mut sorted: Vec<_> = self.normal.iter().copied().collect();
        sorted.sort();
        (sorted.len() >= LINE_CHECKS).then(|| sorted[sorted.len() / 2])
    }

    /// Settle the questions whose second is up.
    fn check(&mut self, now: Instant, calm: bool) -> Option<bool> {
        let normal = self.normal();
        let mut answers = 0;
        let mut poor = 0;
        while self
            .asked
            .front()
            .is_some_and(|(at, _, _)| now - *at >= SECOND)
        {
            let (_, _, answer) = self.asked.pop_front()?;
            answers += 1;
            if answer.is_none_or(|time| normal.is_some_and(|normal| time > normal + LINE_SLOWER)) {
                poor += 1;
            }
            if let Some(time) = answer.filter(|_| calm) {
                self.normal.push_back(time);
                if self.normal.len() > 12 {
                    self.normal.pop_front();
                }
            }
        }
        (answers >= 2 && normal.is_some()).then_some(poor * 2 >= answers)
    }
}

fn behind(before: [StreamSample; 2], now: [StreamSample; 2]) -> Option<i64> {
    // Sound skips the host's video encoder. Requiring both to fall behind
    // keeps a struggling encoder from looking like the network.
    before
        .iter()
        .zip(now)
        .filter_map(|(before, now)| Some(now.lateness_ms? - before.lateness_ms?))
        .min()
}

pub(crate) struct NetworkTroubleWorker {
    stop: Option<mpsc::Sender<()>>,
    worker: Option<std::thread::JoinHandle<()>>,
}

impl NetworkTroubleWorker {
    /// `report` hears the state every second. `stun` is a `stun://host:port`.
    pub(crate) fn spawn(
        packets: Arc<ReceivedPackets>,
        stun: String,
        report: impl Fn(NetworkTrouble) + Send + 'static,
    ) -> Result<Self> {
        // Looking the name up can take many seconds on a bad connection, and
        // closing the viewer must not wait for that.
        let (found, server) = mpsc::channel();
        let _ = std::thread::Builder::new()
            .name("network-trouble-lookup".to_string())
            .spawn(move || {
                let address = crate::troubleshoot::parse_stun_endpoint(&stun)
                    .and_then(|name| name.to_socket_addrs().ok()?.find(SocketAddr::is_ipv4));
                let _ = address.map(|address| found.send(address));
            });
        let (stop, stopped) = mpsc::channel();
        let worker = std::thread::Builder::new()
            .name("network-trouble".to_string())
            .spawn(move || watch(&packets, &server, &stopped, report))
            .context("failed to spawn network monitor")?;
        Ok(Self {
            stop: Some(stop),
            worker: Some(worker),
        })
    }
}

impl Drop for NetworkTroubleWorker {
    fn drop(&mut self) {
        self.stop.take();
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

fn watch(
    packets: &ReceivedPackets,
    server: &mpsc::Receiver<SocketAddr>,
    stopped: &mpsc::Receiver<()>,
    report: impl Fn(NetworkTrouble),
) {
    let mut detector = Detector::default();
    let mut line: Option<Line> = None;
    let mut before = [StreamSample::default(); 2];
    let mut next_second = Instant::now() + SECOND;
    let mut next_question = Instant::now();
    loop {
        let now = Instant::now();
        let mut wake = next_second;
        if let Some(line) = &mut line {
            if now >= next_question {
                line.ask();
                next_question = now
                    + if detector.suspicious() {
                        Duration::from_millis(250)
                    } else if line.normal.len() < LINE_CHECKS {
                        Duration::from_millis(500)
                    } else {
                        Duration::from_secs(5)
                    };
            }
            wake = wake.min(next_question);
        }
        let until = wake.saturating_duration_since(now);
        let stop = match line.as_mut().filter(|line| line.waiting(now)) {
            Some(line) => {
                line.listen(until.min(Duration::from_millis(50)));
                stopped.try_recv() != Err(mpsc::TryRecvError::Empty)
            }
            None => stopped.recv_timeout(until) != Err(mpsc::RecvTimeoutError::Timeout),
        };
        if stop {
            return;
        }
        let now = Instant::now();
        if now < next_second {
            continue;
        }
        next_second = now + SECOND;
        if line.is_none() {
            line = server.try_recv().ok().and_then(|at| Line::open(at).ok());
        }

        let sample = [Media::Video, Media::Audio].map(|media| packets.sample(media));
        let was_suspicious = detector.suspicious();
        let second = Second {
            lost: sample
                .iter()
                .zip(before)
                .map(|(now, before)| now.lost.saturating_sub(before.lost))
                .sum(),
            behind_ms: behind(before, sample),
            line_troubled: line
                .as_mut()
                .and_then(|line| line.check(now, !was_suspicious)),
        };
        before = sample;
        let shown = detector.shown;
        let trouble = detector.observe(second);
        if detector.suspicious() && !was_suspicious {
            next_question = now;
        }
        if trouble != shown {
            crate::media_diagnostics::emit_diagnostic(
                "network-trouble",
                "watch",
                serde_json::json!({
                    "state": match trouble {
                        NetworkTrouble::None => "none",
                        NetworkTrouble::Unclear => "unclear",
                        NetworkTrouble::Viewer => "viewer",
                    },
                    "lost": second.lost,
                    "behind_ms": second.behind_ms,
                    "troubled_seconds": detector.recent.iter().filter(|bad| **bad).count(),
                    "line_checks": detector.line.len(),
                    "line_troubled": detector.line.iter().filter(|bad| **bad).count(),
                    "line_normal_ms": line
                        .as_ref()
                        .and_then(Line::normal)
                        .map(|time| time.as_millis() as u64),
                }),
            );
        }
        report(trouble);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(detector: &mut Detector, seconds: usize, second: Second) -> Vec<NetworkTrouble> {
        (0..seconds).map(|_| detector.observe(second)).collect()
    }

    const LOSING: Second = Second {
        lost: 40,
        behind_ms: Some(0),
        line_troubled: None,
    };

    #[test]
    fn a_slow_or_paused_source_never_blames_the_network() {
        // The user asked for this notice so that their connection is not
        // mistaken for a fault in Orange. Blaming it for a menu screen or a
        // 30 fps game would be the same mistake the other way round.
        let mut detector = Detector::default();
        let on_time = Second {
            behind_ms: Some(3),
            line_troubled: Some(true),
            ..Second::default()
        };
        let mut shown = run(&mut detector, 60, on_time);
        shown.extend(run(&mut detector, 60, Second::default()));
        assert!(shown.into_iter().all(|state| state == NetworkTrouble::None));

        let sample = |lateness_ms| StreamSample {
            lateness_ms,
            lost: 0,
        };
        // A host encoder falling behind leaves the sound on time.
        assert_eq!(
            behind(
                [sample(Some(0)), sample(Some(0))],
                [sample(Some(200)), sample(Some(1))]
            ),
            Some(1)
        );
        assert_eq!(behind([sample(Some(0)); 2], [sample(None); 2]), None);
    }

    #[test]
    fn one_stall_is_not_worth_a_notice_but_lasting_trouble_is() {
        let mut detector = Detector::default();
        let stall = Second {
            behind_ms: Some(700),
            ..Second::default()
        };
        run(&mut detector, 10, Second::default());
        assert_eq!(detector.observe(stall), NetworkTrouble::None);
        let after = run(&mut detector, 10, Second::default());
        assert!(after.into_iter().all(|state| state == NetworkTrouble::None));

        // Without a word on this viewer's connection it stays unclear.
        let shown = run(&mut detector, 12, LOSING);
        let first = shown
            .iter()
            .position(|state| *state != NetworkTrouble::None);
        assert!(
            first.is_some_and(|second| (3..=6).contains(&second)),
            "{shown:?}"
        );
        assert_eq!(shown[11], NetworkTrouble::Unclear);
    }

    #[test]
    fn a_stream_that_only_falls_behind_is_noticed_before_anything_is_lost() {
        let mut detector = Detector::default();
        let filling = Second {
            behind_ms: Some(FALLING_BEHIND_MS),
            ..Second::default()
        };
        assert_eq!(run(&mut detector, 8, filling)[7], NetworkTrouble::Unclear);
    }

    #[test]
    fn only_trouble_seen_on_this_connection_too_blames_the_viewer() {
        let line = |troubled| Second {
            line_troubled: Some(troubled),
            ..LOSING
        };
        let mut detector = Detector::default();
        assert_eq!(run(&mut detector, 8, line(true))[7], NetworkTrouble::Viewer);

        // The host's full upload: the stream suffers, everything else is fine.
        let mut detector = Detector::default();
        let shown = run(&mut detector, 30, line(false));
        assert!(!shown.contains(&NetworkTrouble::Viewer));
        assert_eq!(shown[29], NetworkTrouble::Unclear);

        // The verdict must not change while a recovered stream waits to clear.
        let mut detector = Detector::default();
        run(&mut detector, 8, line(true));
        let recovered = Second {
            line_troubled: Some(false),
            ..Second::default()
        };
        let clearing = run(&mut detector, CLEAR_SECONDS as usize - 1, recovered);
        assert!(clearing
            .into_iter()
            .all(|state| state == NetworkTrouble::Viewer));

        // Half the time is a guess.
        let mut detector = Detector::default();
        for _ in 0..20 {
            assert_ne!(detector.observe(line(false)), NetworkTrouble::Viewer);
            assert_ne!(detector.observe(line(true)), NetworkTrouble::Viewer);
        }
    }

    #[test]
    fn a_link_on_the_edge_does_not_flicker_and_a_recovered_one_clears() {
        let mut detector = Detector::default();
        run(&mut detector, 8, LOSING);
        for _ in 0..5 {
            let quiet = run(&mut detector, CLEAR_SECONDS as usize - 1, Second::default());
            assert!(quiet
                .into_iter()
                .all(|state| state == NetworkTrouble::Unclear));
            assert_eq!(detector.observe(LOSING), NetworkTrouble::Unclear);
        }
        let last = run(&mut detector, CLEAR_SECONDS as usize, Second::default());
        assert_eq!(last.last(), Some(&NetworkTrouble::None));
        // Old verdicts must not colour the next one.
        assert!(detector.line.is_empty());
        assert_eq!(detector.observe(LOSING), NetworkTrouble::None);
    }
}
