//! Anonymous room occupancy per UTC minute, logged as each minute completes and
//! once more when the relay stops. No media or identity data.

use serde::Serialize;
use std::{
    sync::{Arc, Mutex},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

const MINUTE_MS: u64 = 60_000;

pub(crate) enum Change {
    RoomOpened,
    ViewerJoined { first: bool },
    ViewerLeft { last: bool },
    RoomClosed { viewers: u64 },
}

pub(crate) struct Meter(Mutex<Timeline>);

impl Meter {
    pub(crate) fn from_env() -> Option<Arc<Self>> {
        (std::env::var("ORANGE_USAGE_LOGS").as_deref() == Ok("1"))
            .then(|| Arc::new(Self(Mutex::new(Timeline::new(unix_ms())))))
    }

    pub(crate) fn record(&self, change: Change) {
        let mut timeline = self.0.lock().unwrap_or_else(|error| error.into_inner());
        timeline.record(unix_ms(), change, emit);
    }

    pub(crate) async fn flush_completed_minutes(self: Arc<Self>) {
        loop {
            let remaining = MINUTE_MS - unix_ms() % MINUTE_MS;
            tokio::time::sleep(Duration::from_millis(remaining)).await;
            self.0
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .advance(unix_ms(), emit);
        }
    }
}

/// Logs the unfinished minute when the server stops. Every deploy used to drop
/// it, along with any room opened or viewer joined since the last boundary.
pub(crate) struct FlushOnDrop(pub(crate) Arc<Meter>);

impl Drop for FlushOnDrop {
    fn drop(&mut self) {
        self.0
             .0
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .flush(unix_ms(), emit);
    }
}

#[derive(Debug, Default, PartialEq, Eq, Serialize)]
struct Bucket {
    start_ms: u64,
    end_ms: u64,
    room_ms: u64,
    viewer_ms: u64,
    watched_room_ms: u64,
    streams_started: u64,
    viewer_joins: u64,
    peak_rooms: u64,
    peak_viewers: u64,
}

struct Timeline {
    rooms: u64,
    viewers: u64,
    watched_rooms: u64,
    measured_until: u64,
    bucket: Bucket,
}

impl Timeline {
    fn new(now: u64) -> Self {
        Self {
            rooms: 0,
            viewers: 0,
            watched_rooms: 0,
            measured_until: now,
            bucket: Bucket {
                start_ms: now,
                end_ms: next_boundary(now),
                ..Bucket::default()
            },
        }
    }

    fn record(&mut self, now: u64, change: Change, emit: impl FnMut(Bucket)) {
        // Accrue the previous occupancy through the moment the room map changes.
        self.advance(now, emit);
        match change {
            Change::RoomOpened => {
                self.rooms += 1;
                self.bucket.streams_started += 1;
            }
            Change::ViewerJoined { first } => {
                self.viewers += 1;
                self.watched_rooms += u64::from(first);
                self.bucket.viewer_joins += 1;
            }
            Change::ViewerLeft { last } => {
                self.viewers -= 1;
                self.watched_rooms -= u64::from(last);
            }
            Change::RoomClosed { viewers } => {
                self.rooms -= 1;
                self.viewers -= viewers;
                self.watched_rooms -= u64::from(viewers != 0);
            }
        }
        self.bucket.peak_rooms = self.bucket.peak_rooms.max(self.rooms);
        self.bucket.peak_viewers = self.bucket.peak_viewers.max(self.viewers);
    }

    fn advance(&mut self, now: u64, mut emit: impl FnMut(Bucket)) {
        if now < self.measured_until {
            return;
        }
        // A suspended process or forward clock step must not backfill a long
        // unobserved span with the count that happened to be held before it.
        if now - self.measured_until >= 2 * MINUTE_MS {
            self.measured_until = now;
            self.bucket = self.new_bucket(now);
            return;
        }
        while now >= self.bucket.end_ms {
            let boundary = self.bucket.end_ms;
            self.accrue(boundary);
            let next = self.new_bucket(boundary);
            emit(std::mem::replace(&mut self.bucket, next));
        }
        self.accrue(now);
    }

    fn flush(&mut self, now: u64, mut emit: impl FnMut(Bucket)) {
        self.advance(now, &mut emit);
        let end = self.measured_until;
        if end > self.bucket.start_ms {
            let next = self.new_bucket(end);
            let last = std::mem::replace(&mut self.bucket, next);
            emit(Bucket {
                end_ms: end,
                ..last
            });
        }
    }

    fn accrue(&mut self, through: u64) {
        let elapsed = through - self.measured_until;
        self.bucket.room_ms += self.rooms * elapsed;
        self.bucket.viewer_ms += self.viewers * elapsed;
        self.bucket.watched_room_ms += self.watched_rooms * elapsed;
        self.measured_until = through;
    }

    fn new_bucket(&self, now: u64) -> Bucket {
        Bucket {
            start_ms: now,
            end_ms: next_boundary(now),
            peak_rooms: self.rooms,
            peak_viewers: self.viewers,
            ..Bucket::default()
        }
    }
}

fn next_boundary(now: u64) -> u64 {
    (now / MINUTE_MS + 1) * MINUTE_MS
}

fn unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

fn emit(bucket: Bucket) {
    if let Ok(json) = serde_json::to_string(&bucket) {
        println!("[orange_usage_v1] {json}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rolls_over_open_rooms_and_removes_all_viewers_when_the_host_leaves() {
        let mut timeline = Timeline::new(1_000);
        let mut buckets = Vec::new();
        let mut emit = |bucket| buckets.push(bucket);
        timeline.record(5_000, Change::RoomOpened, &mut emit);
        timeline.record(20_000, Change::ViewerJoined { first: true }, &mut emit);
        timeline.record(40_000, Change::ViewerJoined { first: false }, &mut emit);
        timeline.advance(60_000, &mut emit);
        timeline.record(70_000, Change::ViewerLeft { last: false }, &mut emit);
        timeline.record(90_000, Change::RoomClosed { viewers: 1 }, &mut emit);
        timeline.advance(120_000, &mut emit);
        assert_eq!(
            buckets,
            vec![
                Bucket {
                    start_ms: 1_000,
                    end_ms: 60_000,
                    room_ms: 55_000,
                    viewer_ms: 60_000,
                    watched_room_ms: 40_000,
                    streams_started: 1,
                    viewer_joins: 2,
                    peak_rooms: 1,
                    peak_viewers: 2
                },
                Bucket {
                    start_ms: 60_000,
                    end_ms: 120_000,
                    room_ms: 30_000,
                    viewer_ms: 40_000,
                    watched_room_ms: 30_000,
                    peak_rooms: 1,
                    peak_viewers: 2,
                    ..Bucket::default()
                },
            ]
        );
    }

    #[test]
    fn stopping_mid_minute_logs_what_was_counted_since_the_last_boundary() {
        let mut timeline = Timeline::new(0);
        let mut buckets = Vec::new();
        let mut emit = |bucket| buckets.push(bucket);
        timeline.record(70_000, Change::RoomOpened, &mut emit);
        timeline.record(80_000, Change::ViewerJoined { first: true }, &mut emit);
        timeline.flush(95_000, &mut emit);
        // Nothing has elapsed since, so a second flush has nothing to say.
        timeline.flush(95_000, &mut emit);
        assert_eq!(
            buckets,
            vec![
                Bucket {
                    start_ms: 0,
                    end_ms: 60_000,
                    ..Bucket::default()
                },
                Bucket {
                    start_ms: 60_000,
                    end_ms: 95_000,
                    room_ms: 25_000,
                    viewer_ms: 15_000,
                    watched_room_ms: 15_000,
                    streams_started: 1,
                    viewer_joins: 1,
                    peak_rooms: 1,
                    peak_viewers: 1,
                },
            ]
        );
    }

    #[test]
    fn an_idle_minute_is_covered_and_a_large_clock_jump_creates_a_gap() {
        let mut timeline = Timeline::new(0);
        let mut buckets = Vec::new();
        let mut emit = |bucket| buckets.push(bucket);
        timeline.advance(60_000, &mut emit);
        timeline.advance(400_000, &mut emit);
        timeline.advance(420_000, &mut emit);
        assert_eq!(
            buckets,
            vec![
                Bucket {
                    start_ms: 0,
                    end_ms: 60_000,
                    ..Bucket::default()
                },
                Bucket {
                    start_ms: 400_000,
                    end_ms: 420_000,
                    ..Bucket::default()
                },
            ]
        );
    }
}
