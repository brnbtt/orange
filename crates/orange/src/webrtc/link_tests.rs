//! A stream over a link with less room than it needs, simulated by a UDP
//! forwarder between two real WebRTC peers. No system setting is touched.

use super::*;
use crate::overlay::NetworkTrouble::{self, None as Fine, Unclear, Viewer};
use std::collections::VecDeque;
use std::net::{SocketAddr, UdpSocket};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

const MBPS: u64 = 1_000_000;
const STREAM: u64 = 18 * MBPS;

struct StopPipeline(gst::Pipeline);
impl Drop for StopPipeline {
    fn drop(&mut self) {
        let _ = self.0.set_state(gst::State::Null);
    }
}

#[derive(Clone, Copy)]
struct Shape {
    bits_per_second: u64,
    /// How long a packet waits when the queue is full. More are dropped.
    queue_ms: u64,
    /// Lose one packet in this many regardless of load.
    lose_one_in: Option<u64>,
    /// Downloads sharing the link, each growing until it loses a packet.
    downloads: usize,
}

const OPEN: Shape = Shape {
    bits_per_second: 1_000 * MBPS,
    queue_ms: 1_000,
    lose_one_in: None,
    downloads: 0,
};

enum Packet {
    Ours(Vec<u8>, Arc<UdpSocket>, SocketAddr),
    Download(usize),
}

impl Packet {
    fn len(&self) -> usize {
        match self {
            Self::Ours(bytes, _, _) => bytes.len(),
            Self::Download(_) => 1_450,
        }
    }
}

#[derive(Clone, Copy)]
struct Download {
    window: f64,
    in_flight: usize,
    backed_off: Option<Instant>,
}

/// One direction of a link: a rate, a queue in front of it, and drops when
/// that is full. Everything sharing it waits in the same queue.
struct Link {
    shape: Mutex<Shape>,
    queue: Mutex<(VecDeque<Packet>, usize)>,
    running: AtomicBool,
}

const TRAVEL: Duration = Duration::from_millis(15);

impl Link {
    fn new() -> Arc<Self> {
        let link = Arc::new(Self {
            shape: Mutex::new(OPEN),
            queue: Mutex::default(),
            running: AtomicBool::new(true),
        });
        let sending = link.clone();
        std::thread::spawn(move || sending.run());
        link
    }

    fn run(&self) {
        let mut last = Instant::now();
        let mut credit = 0.0f64;
        let mut travelling = VecDeque::new();
        let mut acknowledged: VecDeque<(Instant, usize)> = VecDeque::new();
        let mut downloads = [Download {
            window: 10.0,
            in_flight: 0,
            backed_off: None,
        }; 8];
        while self.running.load(Ordering::Relaxed) {
            std::thread::sleep(Duration::from_millis(1));
            let shape = *self.shape.lock().unwrap();
            let now = Instant::now();
            let rate = shape.bits_per_second as f64 / 8.0;
            credit = (credit + (now - last).as_secs_f64() * rate).min((rate * 0.01).max(3_000.0));
            last = now;
            while acknowledged.front().is_some_and(|(at, _)| *at <= now) {
                let download = &mut downloads[acknowledged.pop_front().unwrap().1];
                download.in_flight -= 1;
                download.window += if download.backed_off.is_none() {
                    1.0
                } else {
                    1.0 / download.window
                };
            }
            let mut queue = self.queue.lock().unwrap();
            for (index, download) in downloads.iter_mut().take(shape.downloads).enumerate() {
                while download.in_flight < download.window as usize {
                    if !Self::push(&mut queue, shape, Packet::Download(index)) {
                        if download
                            .backed_off
                            .is_none_or(|at| now - at > TRAVEL * 2 + Duration::from_millis(50))
                        {
                            download.window = (download.window * 0.7).max(2.0);
                            download.backed_off = Some(now);
                        }
                        break;
                    }
                    download.in_flight += 1;
                }
            }
            while queue
                .0
                .front()
                .is_some_and(|packet| packet.len() as f64 <= credit)
            {
                let packet = queue.0.pop_front().unwrap();
                queue.1 -= packet.len();
                credit -= packet.len() as f64;
                travelling.push_back((now + TRAVEL, packet));
            }
            drop(queue);
            while travelling.front().is_some_and(|(at, _)| *at <= now) {
                match travelling.pop_front().unwrap().1 {
                    Packet::Ours(bytes, from, to) => {
                        let _ = from.send_to(&bytes, to);
                    }
                    Packet::Download(index) => acknowledged.push_back((now + TRAVEL, index)),
                }
            }
        }
    }

    fn push(queue: &mut (VecDeque<Packet>, usize), shape: Shape, packet: Packet) -> bool {
        let room = shape.bits_per_second / 8 * shape.queue_ms / 1_000;
        if (queue.1 + packet.len()) as u64 > room {
            return false;
        }
        queue.1 += packet.len();
        queue.0.push_back(packet);
        true
    }

    fn send(&self, packet: &[u8], from: &Arc<UdpSocket>, to: SocketAddr, count: u64) {
        let shape = *self.shape.lock().unwrap();
        if shape
            .lose_one_in
            .is_some_and(|every| count.wrapping_mul(2_654_435_761).is_multiple_of(every))
        {
            return;
        }
        let packet = Packet::Ours(packet.to_vec(), from.clone(), to);
        Self::push(&mut self.queue.lock().unwrap(), shape, packet);
    }
}

fn socket() -> Arc<UdpSocket> {
    let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
    socket
        .set_read_timeout(Some(Duration::from_millis(100)))
        .unwrap();
    Arc::new(socket)
}

/// Sits between the peers: each is told the other lives at one of our ports.
struct Forwarder {
    /// Index 0 faces the host, 1 the viewer.
    facing: [Arc<UdpSocket>; 2],
    peers: [Mutex<Option<SocketAddr>>; 2],
}

impl Forwarder {
    fn new(to_viewer: &Arc<Link>, to_host: &Arc<Link>) -> Arc<Self> {
        let forwarder = Arc::new(Self {
            facing: [socket(), socket()],
            peers: Default::default(),
        });
        for (heard, link) in [(0, to_viewer), (1, to_host)] {
            let link = link.clone();
            let forwarder = forwarder.clone();
            std::thread::spawn(move || {
                let mut packet = [0u8; 2_048];
                let mut count = 0u64;
                while link.running.load(Ordering::Relaxed) {
                    let Ok((size, _)) = forwarder.facing[heard].recv_from(&mut packet) else {
                        continue;
                    };
                    let Some(to) = *forwarder.peers[1 - heard].lock().unwrap() else {
                        continue;
                    };
                    count += 1;
                    link.send(&packet[..size], &forwarder.facing[1 - heard], to, count);
                }
            });
        }
        forwarder
    }

    fn rewrite(&self, peer: usize, candidate: &str) -> Option<String> {
        let mut words: Vec<_> = candidate.split(' ').map(str::to_owned).collect();
        if !words.get(2)?.eq_ignore_ascii_case("udp") {
            return None;
        }
        let port: u16 = words[5].parse().ok()?;
        *self.peers[peer].lock().unwrap() = Some(SocketAddr::from(([127, 0, 0, 1], port)));
        words[5] = self.facing[1 - peer]
            .local_addr()
            .unwrap()
            .port()
            .to_string();
        Some(words.join(" "))
    }
}

/// Answers the viewer's connection checks, through `link` like all else that
/// this viewer receives.
fn stun_server(link: Arc<Link>) -> String {
    let server = socket();
    let address = server.local_addr().unwrap();
    std::thread::spawn(move || {
        let mut packet = [0u8; 512];
        while link.running.load(Ordering::Relaxed) {
            if let Ok((size, from)) = server.recv_from(&mut packet) {
                packet[..2].copy_from_slice(&[0x01, 0x01]);
                link.send(&packet[..size], &server, from, 1);
            }
        }
    });
    format!("stun://{address}")
}

/// Send packets shaped like Orange's, stamped with when they were made.
fn send_media(
    source: gst::Element,
    payload: u8,
    clock_rate: u64,
    running: Arc<AtomicBool>,
    // The frames a second and the bits a second at this moment.
    pace: impl Fn(Duration) -> (u64, u64) + Send + 'static,
) {
    std::thread::spawn(move || {
        let started = Instant::now();
        let mut due = Duration::ZERO;
        let mut sequence = 0u16;
        while running.load(Ordering::Relaxed) {
            std::thread::sleep(due.saturating_sub(started.elapsed()));
            let (frames, bits) = pace(due);
            if frames == 0 {
                due += Duration::from_millis(20);
                continue;
            }
            let packets = (bits / 8 / frames).div_ceil(1_200);
            for index in 0..packets {
                let mut packet = vec![0u8; 1_200.min((bits / 8 / frames) as usize)];
                packet[0] = 0x80;
                packet[1] = payload | if index + 1 == packets { 0x80 } else { 0 };
                packet[2..4].copy_from_slice(&sequence.to_be_bytes());
                let timestamp = (due.as_micros() as u64 * clock_rate / 1_000_000) as u32;
                packet[4..8].copy_from_slice(&timestamp.to_be_bytes());
                packet[8..12].copy_from_slice(&(1_000 + u32::from(payload)).to_be_bytes());
                sequence = sequence.wrapping_add(1);
                let mut buffer = gst::Buffer::from_mut_slice(packet);
                let pts = gst::ClockTime::from_nseconds(due.as_nanos() as u64);
                buffer.get_mut().unwrap().set_pts(pts);
                let sent = source.emit_by_name::<gst::FlowReturn>("push-buffer", &[&buffer]);
                if sent != gst::FlowReturn::Ok {
                    return;
                }
            }
            due += Duration::from_nanos(1_000_000_000 / frames);
        }
    });
}

struct Scenario {
    shape: Shape,
    /// Whether everything else this viewer does shares the limited link.
    viewers_own: bool,
    during: std::ops::Range<u64>,
    seconds: u64,
    video: fn(Duration) -> (u64, u64),
}

/// What the viewer was told, and how many whole frames arrived, each second.
fn play(scenario: Scenario) -> Vec<(NetworkTrouble, u64)> {
    gst::init().unwrap();
    let links = [Link::new(), Link::new(), Link::new()];
    let [to_viewer, to_host, elsewhere] = &links;
    let forwarder = Forwarder::new(to_viewer, to_host);
    let stun = stun_server(if scenario.viewers_own {
        to_viewer.clone()
    } else {
        elsewhere.clone()
    });
    let send_pipeline = gst::Pipeline::new();
    let receive_pipeline = gst::Pipeline::new();
    let stop = [
        StopPipeline(send_pipeline.clone()),
        StopPipeline(receive_pipeline.clone()),
    ];
    let [sender, receiver] = [&send_pipeline, &receive_pipeline].map(|pipeline| {
        let bin = gst::ElementFactory::make("webrtcbin")
            .property_from_str("bundle-policy", "max-bundle")
            .build()
            .unwrap();
        crate::test_support::keep_on_loopback(&bin);
        pipeline.add(&bin).unwrap();
        bin
    });
    let packets = configure_receive_transport(&receiver, true).unwrap();
    crate::peer::enable_incoming_video_nack(&receiver);

    let running = Arc::new(AtomicBool::new(true));
    let mut pads = Vec::new();
    let mut sources = Vec::new();
    for caps in [rtp_caps(Codec::H265, 60), audio_rtp_caps()] {
        let source = gst::ElementFactory::make("appsrc")
            .property("caps", &caps)
            .property("is-live", true)
            .property_from_str("format", "time")
            .build()
            .unwrap();
        send_pipeline.add(&source).unwrap();
        let pad = link_loopback_sender(&sender, &source.static_pad("src").unwrap()).unwrap();
        pads.push(pad);
        sources.push(source);
    }
    pads[0]
        .sink_pad
        .property::<gst_webrtc::WebRTCRTPTransceiver>("transceiver")
        .set_property("do-nack", true);

    let whole_frames = Arc::new(AtomicU64::new(0));
    let frames = whole_frames.clone();
    let weak = receive_pipeline.downgrade();
    receiver.connect_pad_added(move |_, pad| {
        let Some(pipeline) = weak.upgrade() else {
            return;
        };
        let sink = gst::ElementFactory::make("fakesink")
            .property("sync", false)
            .property("async", false)
            .build()
            .unwrap();
        pipeline.add(&sink).unwrap();
        sink.sync_state_with_parent().unwrap();
        pad.link(&sink.static_pad("sink").unwrap()).unwrap();
        if encoding_name(pad).as_deref() != Some("H265") {
            return;
        }
        let frames = frames.clone();
        let order = Mutex::new((0u16, true));
        pad.add_probe(gst::PadProbeType::BUFFER, move |_, info| {
            if let Some(gst::PadProbeData::Buffer(buffer)) = &info.data {
                let map = buffer.map_readable().unwrap();
                let sequence = u16::from_be_bytes([map[2], map[3]]);
                let mut order = order.lock().unwrap();
                order.1 &= sequence == order.0.wrapping_add(1);
                order.0 = sequence;
                if map[1] & 0x80 != 0 {
                    frames.fetch_add(u64::from(order.1), Ordering::Relaxed);
                    order.1 = true;
                }
            }
            gst::PadProbeReturn::Ok
        });
    });
    connect_descriptions(&sender, &receiver);
    for (peer, from, to) in [(0, &sender, &receiver), (1, &receiver, &sender)] {
        let to = to.downgrade();
        let forwarder = forwarder.clone();
        from.connect("on-ice-candidate", false, move |values| {
            let line = values[1].get::<u32>().unwrap();
            let candidate = values[2].get::<String>().unwrap();
            if let Some(candidate) = forwarder.rewrite(peer, &candidate) {
                to.upgrade()?
                    .emit_by_name::<()>("add-ice-candidate", &[&line, &candidate]);
            }
            None
        });
    }
    receive_pipeline.set_state(gst::State::Playing).unwrap();
    send_pipeline.set_state(gst::State::Playing).unwrap();
    let audio = sources.pop().unwrap();
    let video = sources.pop().unwrap();
    send_media(video, 96, 90_000, running.clone(), scenario.video);
    send_media(audio, 111, 48_000, running.clone(), |_| (100, 128_000));

    let told = Arc::new(Mutex::new(Fine));
    let telling = told.clone();
    let worker = NetworkTroubleWorker::spawn(packets, stun, move |trouble| {
        *telling.lock().unwrap() = trouble;
    })
    .unwrap();
    let started = Instant::now();
    let heard = (0..scenario.seconds)
        .map(|second| {
            *to_viewer.shape.lock().unwrap() = if scenario.during.contains(&second) {
                scenario.shape
            } else {
                OPEN
            };
            std::thread::sleep(Duration::from_secs(second + 1).saturating_sub(started.elapsed()));
            (
                *told.lock().unwrap(),
                whole_frames.swap(0, Ordering::Relaxed),
            )
        })
        .collect();
    drop(worker);
    running.store(false, Ordering::Relaxed);
    drop(stop);
    for link in links {
        link.running.store(false, Ordering::Relaxed);
    }
    heard
}

fn steady(_: Duration) -> (u64, u64) {
    (60, STREAM)
}

#[test]
fn lost_packets_are_asked_for_again() {
    // No released viewer ever did. One lost packet in two hundred was enough
    // to take a 60 fps stream down to between 1 and 35.
    let seconds = play(Scenario {
        shape: Shape {
            lose_one_in: Some(50),
            ..OPEN
        },
        viewers_own: true,
        during: 2..10,
        seconds: 10,
        video: steady,
    });
    eprintln!(
        "whole frames: {:?}",
        seconds.iter().map(|s| s.1).collect::<Vec<_>>()
    );
    // The first request may take a moment, but not several seconds.
    let settled: u64 = seconds[4..].iter().map(|(_, frames)| frames).sum();
    assert!(settled >= 345, "only {settled} of 360 frames were whole");
}

#[test]
#[ignore = "takes a minute"]
fn the_notice_follows_the_network_and_nothing_else() {
    let full = |bits_per_second, queue_ms| Shape {
        bits_per_second,
        queue_ms,
        ..OPEN
    };
    let scenario = |shape, viewers_own| Scenario {
        shape,
        viewers_own,
        during: 12..28,
        seconds: 50,
        video: steady,
    };
    let slow: fn(Duration) -> (u64, u64) = |at| match at.as_secs() {
        0..12 => (60, STREAM),
        12..28 => (12, STREAM / 5),
        _ => (60, STREAM),
    };
    let paused: fn(Duration) -> (u64, u64) = |at| match at.as_secs() {
        12..28 => (0, 0),
        _ => (60, STREAM),
    };
    let runs = [
        (
            "viewer's link, short queue",
            scenario(full(12 * MBPS, 50), true),
        ),
        (
            "viewer's link, long queue",
            scenario(full(14 * MBPS, 1_500), true),
        ),
        (
            "host's upload, short queue",
            scenario(full(12 * MBPS, 50), false),
        ),
        (
            "host's upload, long queue",
            scenario(full(14 * MBPS, 1_500), false),
        ),
        ("steady", scenario(OPEN, true)),
        (
            "downloads that leave enough room",
            scenario(
                Shape {
                    downloads: 6,
                    ..full(100 * MBPS, 30)
                },
                true,
            ),
        ),
        (
            "slow source",
            Scenario {
                video: slow,
                ..scenario(OPEN, true)
            },
        ),
        (
            "paused source",
            Scenario {
                video: paused,
                ..scenario(OPEN, true)
            },
        ),
    ];
    let results: Vec<_> = runs
        .map(|(name, scenario)| (name, std::thread::spawn(move || play(scenario))))
        .into_iter()
        .map(|(name, run)| (name, run.join().unwrap()))
        .collect();
    for (name, seconds) in &results {
        let states: String = seconds
            .iter()
            .map(|(state, _)| match state {
                Fine => '.',
                Unclear => 'U',
                Viewer => 'V',
            })
            .collect();
        let frames: Vec<_> = seconds.iter().map(|(_, frames)| *frames).collect();
        eprintln!("{name:<34} {states} {frames:?}");
    }
    for (index, (name, seconds)) in results.iter().enumerate() {
        let told = |state| seconds.iter().any(|(told, _)| *told == state);
        assert_eq!(told(Viewer), index < 2, "{name}: blamed the viewer");
        assert_eq!(
            told(Unclear) || told(Viewer),
            index < 4,
            "{name}: said something"
        );
        let calm = seconds[..13].iter().chain(&seconds[45..]);
        assert!(
            calm.clone().all(|(told, _)| *told == Fine),
            "{name}: kept saying it"
        );
    }
}
