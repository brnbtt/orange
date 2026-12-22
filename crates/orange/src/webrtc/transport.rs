use anyhow::{Context, Result};
use gst::prelude::*;
use gstreamer as gst;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use super::received::{Media, ReceivedPackets};
use crate::pipeline::Codec;

const VIDEO_PAYLOAD: u8 = 96;
const VIDEO_RTX_PAYLOAD: u8 = 97;
const AUDIO_PAYLOAD: u8 = 111;
const LATENCY_MS: u32 = 100;
/// The first repeated packet starts a stream of its own, and until the next
/// regular report the session may not send another request early. With the
/// usual five seconds between reports the picture broke up for one to four.
const REPORT_INTERVAL_NS: u64 = 100_000_000;

pub(crate) fn video_rtp_caps(codec: Codec, frame_rate: u32) -> gst::Caps {
    let builder = gst::Caps::builder("application/x-rtp")
        .field("media", "video")
        .field("encoding-name", codec.rtp_encoding())
        .field("payload", i32::from(VIDEO_PAYLOAD))
        .field("clock-rate", 90_000i32)
        .field("a-framerate", frame_rate.to_string());
    match codec {
        Codec::H264 => builder.field("packetization-mode", "1").build(),
        Codec::Av1 | Codec::H265 => builder.build(),
    }
}

pub(crate) fn audio_rtp_caps() -> gst::Caps {
    gst::Caps::builder("application/x-rtp")
        .field("media", "audio")
        .field("encoding-name", "OPUS")
        .field("payload", i32::from(AUDIO_PAYLOAD))
        .field("clock-rate", 48_000i32)
        .field("encoding-params", "2")
        .build()
}

pub(crate) fn configure_receive_transport(
    bin: &gst::Element,
    live_output: bool,
) -> Result<Arc<ReceivedPackets>> {
    let packets = Arc::new(ReceivedPackets::default());
    if !live_output {
        return Ok(packets);
    }
    bin.set_property("latency", LATENCY_MS);
    let rtpbin = bin
        .dynamic_cast_ref::<gst::Bin>()
        .context("webrtcbin is not a GstBin")?
        .by_name("rtpbin")
        .context("webrtcbin has no internal rtpbin")?;
    rtpbin.set_property("latency", LATENCY_MS);
    rtpbin.set_property("drop-on-latency", false);
    let packets_for_buffers = packets.clone();
    rtpbin.connect("new-jitterbuffer", false, move |values| {
        let Ok(jitterbuffer) = values[1].get::<gst::Element>() else {
            return None;
        };
        prepare_media_jitterbuffer(&jitterbuffer, packets_for_buffers.clone());
        None
    });
    if std::env::var("ORANGE_RTP_BUFFER_MODE").as_deref() == Ok("none") {
        rtpbin.set_property_from_str("buffer-mode", "none");
        rtpbin.set_property_from_str("rtcp-sync", "never");
    }
    Ok(packets)
}

fn prepare_media_jitterbuffer(jitterbuffer: &gst::Element, packets: Arc<ReceivedPackets>) {
    jitterbuffer.set_property("latency", LATENCY_MS);
    jitterbuffer.set_property("do-lost", true);
    // Bundled audio and video can share one RTP session index. Default to no
    // silent drops until the first RTP packet identifies its payload type.
    jitterbuffer.set_property("drop-on-latency", false);
    let jitterbuffer_weak = jitterbuffer.downgrade();
    let classified = AtomicBool::new(false);
    if let Some(sink) = jitterbuffer.static_pad("sink") {
        sink.add_probe(
            gst::PadProbeType::EVENT_DOWNSTREAM | gst::PadProbeType::BUFFER,
            move |_, info| {
                match &info.data {
                    Some(gst::PadProbeData::Buffer(buffer)) => {
                        let Some(packet) = buffer
                            .map_readable()
                            .ok()
                            .and_then(|map| RtpHeader::parse(map.as_slice()))
                        else {
                            return gst::PadProbeReturn::Ok;
                        };
                        if !classified.load(Ordering::Relaxed) {
                            let known = jitterbuffer_weak.upgrade().is_some_and(|jitterbuffer| {
                                configure_jitterbuffer_for_payload(&jitterbuffer, packet.payload)
                            });
                            classified.store(known, Ordering::Relaxed);
                        }
                        let media = match packet.payload {
                            VIDEO_PAYLOAD => Media::Video,
                            AUDIO_PAYLOAD => Media::Audio,
                            _ => return gst::PadProbeReturn::Ok,
                        };
                        packets.record(media, &jitterbuffer_weak, packet.ssrc, packet.timestamp);
                    }
                    Some(gst::PadProbeData::Event(event)) => {
                        if let gst::EventView::Caps(caps) = event.view() {
                            if let Some(jitterbuffer) = jitterbuffer_weak.upgrade() {
                                configure_jitterbuffer_for_caps(&jitterbuffer, caps.caps());
                            }
                        }
                    }
                    _ => {}
                }
                gst::PadProbeReturn::Ok
            },
        );
    }
}

#[derive(Debug, PartialEq, Eq)]
struct RtpHeader {
    payload: u8,
    timestamp: u32,
    ssrc: u32,
}

impl RtpHeader {
    fn parse(packet: &[u8]) -> Option<Self> {
        let header = packet.first_chunk::<12>()?;
        let word = |at: usize| u32::from_be_bytes([0, 1, 2, 3].map(|byte| header[at + byte]));
        (header[0] >> 6 == 2).then(|| Self {
            payload: header[1] & 0x7f,
            timestamp: word(4),
            ssrc: word(8),
        })
    }
}

/// Ask again for lost packets instead of showing nothing until a keyframe.
///
/// webrtcbin does this itself only for streams whose SSRC the offer names.
/// Orange's offers never did, so no viewer ever asked, and half a percent of
/// loss took a 60 fps stream down to between 1 and 35.
fn request_lost_packets(jitterbuffer: &gst::Element) {
    jitterbuffer.set_property("do-retransmission", true);
    // Ask only once a later packet shows a gap. Guessing from when the next
    // one is due asked for thousands that a busy link had merely delayed.
    jitterbuffer.set_property("rtx-next-seqnum", false);
    let sessions = jitterbuffer
        .parent()
        .and_downcast::<gst::Bin>()
        .into_iter()
        .flat_map(|rtpbin| rtpbin.children())
        .filter(|child| child.has_property("rtcp-min-interval"));
    for session in sessions {
        session.set_property("rtcp-min-interval", REPORT_INTERVAL_NS);
    }
}

fn configure_jitterbuffer_for_payload(jitterbuffer: &gst::Element, payload: u8) -> bool {
    match payload {
        AUDIO_PAYLOAD => {
            jitterbuffer.set_property("drop-on-latency", false);
            true
        }
        VIDEO_PAYLOAD | VIDEO_RTX_PAYLOAD => {
            jitterbuffer.set_property("drop-on-latency", true);
            if payload == VIDEO_PAYLOAD {
                request_lost_packets(jitterbuffer);
            }
            true
        }
        _ => false,
    }
}

fn configure_jitterbuffer_for_caps(jitterbuffer: &gst::Element, caps: &gst::CapsRef) -> bool {
    let Some(structure) = caps.structure(0) else {
        return false;
    };
    let payload = structure
        .get::<i32>("payload")
        .ok()
        .or_else(|| {
            structure
                .get::<u32>("payload")
                .ok()
                .map(|value| value as i32)
        })
        .and_then(|value| u8::try_from(value).ok());
    let encoding = structure.get::<String>("encoding-name").ok();
    if let Some(payload) = payload {
        if configure_jitterbuffer_for_payload(jitterbuffer, payload) {
            return true;
        }
    }
    let is_audio = encoding.as_deref() == Some("OPUS");
    let is_video = matches!(encoding.as_deref(), Some("AV1" | "H264" | "H265"));
    if !is_audio && !is_video {
        return false;
    }
    // Video stays at the live edge. Opus must turn late packets into GAP events
    // so opusdec can conceal them instead of joining discontinuous waveforms.
    jitterbuffer.set_property("drop-on-latency", is_video);
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    static ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    fn jitterbuffer() -> gst::Element {
        gst::ElementFactory::make("rtpjitterbuffer")
            .build()
            .unwrap()
    }

    fn payload(caps: &gst::Caps) -> i32 {
        caps.structure(0).unwrap().get::<i32>("payload").unwrap()
    }

    fn enum_property_nick(element: &gst::Element, property: &str) -> String {
        let value = element.property_value(property);
        gst::glib::EnumValue::from_value(&value)
            .unwrap()
            .1
            .nick()
            .to_string()
    }

    #[test]
    fn generated_caps_use_non_overlapping_payload_assignments() {
        gst::init().unwrap();
        for codec in [Codec::Av1, Codec::H265, Codec::H264] {
            assert_eq!(
                payload(&video_rtp_caps(codec, 60)),
                i32::from(VIDEO_PAYLOAD)
            );
        }
        assert_eq!(payload(&audio_rtp_caps()), i32::from(AUDIO_PAYLOAD));
        assert_ne!(AUDIO_PAYLOAD, VIDEO_PAYLOAD);
        assert_ne!(AUDIO_PAYLOAD, VIDEO_RTX_PAYLOAD);
    }

    #[test]
    fn none_buffer_override_disables_rtp_synchronization() {
        let lock = ENV_LOCK.lock().unwrap();
        let previous = std::env::var_os("ORANGE_RTP_BUFFER_MODE");
        std::env::set_var("ORANGE_RTP_BUFFER_MODE", "none");
        let result = std::panic::catch_unwind(|| {
            gst::init().unwrap();
            let bin = gst::ElementFactory::make("webrtcbin").build().unwrap();

            configure_receive_transport(&bin, true).unwrap();

            let rtpbin = bin
                .dynamic_cast_ref::<gst::Bin>()
                .unwrap()
                .by_name("rtpbin")
                .unwrap();
            assert_eq!(enum_property_nick(&rtpbin, "buffer-mode"), "none");
            assert_eq!(enum_property_nick(&rtpbin, "rtcp-sync"), "never");
        });
        if let Some(previous) = previous {
            std::env::set_var("ORANGE_RTP_BUFFER_MODE", previous);
        } else {
            std::env::remove_var("ORANGE_RTP_BUFFER_MODE");
        }
        drop(lock);
        result.unwrap();
    }

    #[test]
    fn receiver_transport_keeps_video_live_without_silently_dropping_audio() {
        let _lock = ENV_LOCK.lock().unwrap();
        gst::init().unwrap();
        let bin = gst::ElementFactory::make("webrtcbin")
            .name("latency-test")
            .build()
            .unwrap();

        configure_receive_transport(&bin, true).unwrap();

        assert_eq!(bin.property::<u32>("latency"), 100);
        let rtpbin = bin
            .dynamic_cast_ref::<gst::Bin>()
            .unwrap()
            .by_name("rtpbin")
            .unwrap();
        assert_eq!(rtpbin.property::<u32>("latency"), 100);
        assert!(!rtpbin.property::<bool>("drop-on-latency"));

        let video = jitterbuffer();
        prepare_media_jitterbuffer(&video, Arc::default());
        assert!(configure_jitterbuffer_for_caps(
            &video,
            video_rtp_caps(Codec::Av1, 60).as_ref(),
        ));
        assert!(video.property::<bool>("drop-on-latency"));

        let rtx = jitterbuffer();
        assert!(configure_jitterbuffer_for_payload(&rtx, VIDEO_RTX_PAYLOAD));
        assert!(rtx.property::<bool>("drop-on-latency"));

        let audio = jitterbuffer();
        prepare_media_jitterbuffer(&audio, Arc::default());
        assert!(configure_jitterbuffer_for_caps(
            &audio,
            audio_rtp_caps().as_ref(),
        ));
        assert_eq!(audio.property::<u32>("latency"), 100);
        assert!(audio.property::<bool>("do-lost"));
        assert!(!audio.property::<bool>("drop-on-latency"));

        // Video can be asked for again. The host keeps no sent audio to repeat.
        assert!(video.property::<bool>("do-retransmission"));
        assert!(!audio.property::<bool>("do-retransmission"));
        assert_eq!(
            RtpHeader::parse(&[0x80, 0xe0, 0, 1, 0, 0, 1, 0, 0, 0, 0, 7, 9]),
            Some(RtpHeader {
                payload: VIDEO_PAYLOAD,
                timestamp: 256,
                ssrc: 7,
            })
        );
        assert_eq!(RtpHeader::parse(&[0x80, 0xe0]), None);
        assert_eq!(RtpHeader::parse(&[0; 12]), None);
    }
}
