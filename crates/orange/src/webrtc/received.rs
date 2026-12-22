//! What reached this PC, counted where packets enter the jitterbuffers.
//!
//! webrtcbin can report the same figures, but only for streams whose offer
//! named their SSRC. Ours does not, and it then reports a plain zero.

use gst::prelude::*;
use gstreamer as gst;
use std::sync::Mutex;
use std::time::Instant;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Media {
    Video,
    Audio,
}

impl Media {
    fn clock_rate(self) -> i64 {
        match self {
            Self::Video => 90_000,
            Self::Audio => 48_000,
        }
    }
}

struct Stream {
    ssrc: u32,
    jitterbuffer: gst::glib::WeakRef<gst::Element>,
    timestamp: u32,
    /// `timestamp` without its wrap-around, in clock ticks.
    position: i64,
    earliest: Option<i64>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct StreamSample {
    /// How far the most punctual packet since the last sample trailed its own
    /// timestamp. Only changes mean anything: the two clocks are unrelated.
    pub(super) lateness_ms: Option<i64>,
    /// Packets given up on, so not those that a retransmission replaced.
    pub(super) lost: u64,
}

pub(crate) struct ReceivedPackets {
    started: Instant,
    streams: [Mutex<Option<Stream>>; 2],
}

impl Default for ReceivedPackets {
    fn default() -> Self {
        Self {
            started: Instant::now(),
            streams: Default::default(),
        }
    }
}

impl ReceivedPackets {
    fn stream(&self, media: Media) -> std::sync::MutexGuard<'_, Option<Stream>> {
        self.streams[media as usize]
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    pub(super) fn record(
        &self,
        media: Media,
        jitterbuffer: &gst::glib::WeakRef<gst::Element>,
        ssrc: u32,
        timestamp: u32,
    ) {
        let now = self.started.elapsed().as_nanos() as i64;
        let mut stream = self.stream(media);
        let stream = match &mut *stream {
            Some(stream) if stream.ssrc == ssrc => stream,
            other => other.insert(Stream {
                ssrc,
                jitterbuffer: jitterbuffer.clone(),
                timestamp,
                position: 0,
                earliest: None,
            }),
        };
        stream.position += i64::from(timestamp.wrapping_sub(stream.timestamp) as i32);
        stream.timestamp = timestamp;
        let due = stream.position * 1_000_000 / (media.clock_rate() / 1_000);
        let lateness = now - due;
        stream.earliest = Some(
            stream
                .earliest
                .map_or(lateness, |other| other.min(lateness)),
        );
    }

    pub(super) fn sample(&self, media: Media) -> StreamSample {
        let (lateness, jitterbuffer) = {
            let mut stream = self.stream(media);
            let Some(stream) = &mut *stream else {
                return StreamSample::default();
            };
            (stream.earliest.take(), stream.jitterbuffer.upgrade())
        };
        StreamSample {
            lateness_ms: lateness.map(|lateness| lateness / 1_000_000),
            lost: jitterbuffer
                .and_then(|buffer| {
                    buffer
                        .property::<gst::Structure>("stats")
                        .get("num-lost")
                        .ok()
                })
                .unwrap_or(0),
        }
    }

    /// The media an SSRC carries, with its jitterbuffer's own statistics.
    pub(crate) fn statistics(&self, ssrc: u32) -> Option<(Media, gst::Structure)> {
        [Media::Video, Media::Audio].into_iter().find_map(|media| {
            let jitterbuffer = {
                let stream = self.stream(media);
                let stream = stream.as_ref().filter(|stream| stream.ssrc == ssrc)?;
                stream.jitterbuffer.upgrade()?
            };
            Some((media, jitterbuffer.property("stats")))
        })
    }
}
