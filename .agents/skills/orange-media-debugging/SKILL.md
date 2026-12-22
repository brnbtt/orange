---
name: orange-media-debugging
description: Diagnose Orange capture, encode, WebRTC, RTP/RTCP, audio, playback, and WAN failures. Use for black video, playback stalls, late-join failures, missing audio, ICE/DTLS failures, packet loss recovery, high CPU/GPU usage, or any behavior that differs between preview, record, loopback, local host/watch, and two-machine streaming.
---

# Orange Media Debugging

Debug the narrowest failing layer before changing code. Orange is a Windows-first Rust application built around GStreamer `webrtcbin`, WGC capture, D3D11 zero-copy video, NVENC, Tokio signalling, and native playback windows.

## Non-Negotiable Invariants

- Keep capture frames in `memory:D3D11Memory` through conversion and encoding. Do not add `videoconvert`, `videoscale`, CPU filters, or a system-memory caps transition to the production capture path without measurement and explicit approval.
- Preserve the architecture where the relay carries signalling only and media flows peer to peer.
- Preserve one host encode with encoded output fanned out to per-viewer RTP/WebRTC branches.
- Do not treat `pad-added`, SDP completion, or `WebRTCPeerConnectionState::Connected` as proof that decodable media is arriving.
- Do not guess at codec, payload type, SSRC, RTX, NACK, keyframe, ICE, or GStreamer state behavior. Gather evidence from both peers.
- Treat SDP, ICE candidates, IP addresses, Discord identities, room codes, and session tokens as sensitive diagnostic data. Redact them before sharing logs.

## Relevant Code

- `crates/orange/src/pipeline.rs`: WGC capture, GPU conversion, NVENC, parser, process-scoped audio.
- `crates/orange/src/webrtc.rs`: loopback negotiation and receive branches.
- `crates/orange/src/peer.rs`: host/viewer signalling, ICE, per-viewer branches, RTP reliability, bitrate observation.
- `crates/orange/src/window.rs`: native playback window, geometry, and Win32 lifecycle.
- `crates/orange/src/overlay.rs`: GStreamer overlay composition and playback controls.
- `crates/orange-signal/src/lib.rs`: room state, signal routing, peer lifecycle.
- `crates/orange-signal/src/server.rs`: HTTP and WebSocket boundary.
- `crates/orange-tray/src/supervisor.rs`: child process supervision and output parsing.

## Diagnostic Ladder

Run the earliest applicable stage. Stop at the first failure; later stages add more components and cannot localize an earlier fault.

### 1. Build Environment and Element Availability

In PowerShell, dot-source the environment before Cargo or GStreamer commands:

```powershell
. .\dev.ps1
cargo check --workspace
gst-inspect-1.0 d3d11screencapturesrc
gst-inspect-1.0 nvd3d11av1enc
gst-inspect-1.0 webrtcbin
gst-inspect-1.0 d3d11av1dec
```

Record the Rust version, GStreamer version, GPU and driver, Windows version, source application, source resolution and refresh rate, requested codec, bitrate, FPS, scale, and whether audio is enabled.

### 2. Presentation Only

Use `preview` for window, sink, overlay, aspect-ratio, input, and layout defects:

```powershell
cargo run -p orange -- preview --size 1920x1080 --window 1280x720 --pattern smpte --pin
```

If preview fails, investigate `window.rs`, `overlay.rs`, or the D3D11 sink. Capture, encode, WebRTC, and signalling are not implicated.

### 3. Capture and Encode

Use `list` and `record` to test WGC, GPU conversion, encoder, parser, muxer, and optionally process-scoped audio:

```powershell
cargo run -p orange -- list
cargo run -p orange -- record --hwnd <HWND> --codec av1 --bitrate 25000 --seconds 10 --out orange-record.mkv
cargo run -p orange -- record --hwnd <HWND> --codec av1 --bitrate 25000 --no-audio --seconds 10 --out orange-record-no-audio.mkv
```

Keep the source visible and actively redrawing. WGC can stop producing frames for minimized or idle windows. Confirm that the output exists, has nonzero size, and plays correctly. Compare audio-enabled and `--no-audio` runs to isolate WASAPI failures.

### 4. WebRTC Without Signalling

Use loopback to add SDP negotiation, ICE, RTP/RTCP, depayloading, decoding, and either file output or native rendering:

```powershell
cargo run -p orange -- loopback --hwnd <HWND> --codec av1 --bitrate 25000 --seconds 10 --out orange-loopback.mkv
cargo run -p orange -- loopback --hwnd <HWND> --codec av1 --bitrate 25000 --seconds 10 --show
```

Interpret the split:

| Result | Likely boundary |
|---|---|
| Record fails | Capture, caps, conversion, encoder, parser, audio, or environment |
| Record passes; loopback file fails | SDP, RTP/RTCP, WebRTC, depay, parser, or decoder |
| Loopback file passes; `--show` fails | D3D11 sink, native window, overlay, or window lifecycle |
| Both loopback modes pass | Move to signalling and multi-process tests |

### 5. Local Multi-Process Signalling

Run relay, host, and viewer as separate processes. Test file output before the viewer window so presentation remains isolated:

```powershell
cargo run -p orange-relay
cargo run -p orange -- host --hwnd <HWND> --server ws://127.0.0.1:9000/ws
cargo run -p orange -- watch --code <CODE> --server ws://127.0.0.1:9000/ws --out orange-watch.mkv
```

Then repeat without `--out`. Test one viewer, a late-joining viewer, multiple simultaneous viewers, one viewer disconnecting, and host shutdown. Compare host, relay, and viewer timestamps rather than reading one process log in isolation.

### 6. Two-Machine and WAN

Only proceed after local multi-process streaming passes. Record this matrix for each peer:

| Layer | Evidence |
|---|---|
| Signalling | WebSocket connected; room open/join and offer/answer routed to intended peer |
| ICE gathering | Candidates gathered and forwarded with the expected media-line index |
| ICE connectivity | Selected candidate pair and ICE state transitions |
| DTLS/WebRTC | Connection state reaches connected and remains stable |
| RTP ingress | Packet/byte counters increase on the receiver RTP pad |
| Frame assembly | Depayloader/parser output advances; keyframes arrive |
| Decode | Decoder accepts negotiated caps and produces frames |
| Presentation | Sink renders while the native window remains alive |

Test same LAN, then different NATs. If host candidates work but WAN fails, investigate STUN/TURN and firewall behavior rather than codec code. Public STUN cannot guarantee connectivity; symmetric NAT or restrictive firewalls require TURN.

## Failure Classification

Use the earliest divergent observation:

- No encoded file data: source redraw, WGC, caps placement, D3D11 conversion, encoder availability, or mux finalization.
- Low frame rate with nothing lost: compare the host's `encoder-gop` fields. `captured_frames` below `requested_fps` means the source or Windows delivered fewer (check `capture-interval`); `sampled_frames` below `captured_frames` means Orange dropped them before or in the encoder.
- ICE never connects: candidate forwarding, m-line mismatch, NAT/firewall, STUN reachability, or missing TURN.
- Connected with zero RTP bytes: transceiver direction, requested sink pad, payload mapping, SSRC routing, or sender branch state.
- RTP bytes increase but no parsed frames: depayloader caps, payload type, AV1/H264/H265 packetization, packet loss, RTX mapping, or missing keyframe.
- Parsed frames but no decoded frames: decoder availability, codec profile, caps negotiation, or corrupt/incomplete keyframes.
- Decoded frames but black/frozen window: D3D11 sink, window handle lifetime, overlay composition, render thread, or clock/synchronization behavior.
- First viewer works but late viewer stalls: per-viewer payloader state, stream-start/segment/caps events, SSRC initialization, GOP/keyframe cadence, or force-key-unit handling.
- Works locally but not over WAN: ICE candidate pair, TURN absence, firewall/UDP policy, MTU/loss, or bandwidth. Do not rewrite signalling until logs show signalling is wrong.
- Video works but audio fails: process PID selection, `wasapi2src`, process-tree scope, mute behavior, Opus payload mapping, or audio transceiver direction.

## Evidence Collection

Use a bounded reproduction and write GStreamer output to a local ignored file:

```powershell
$env:GST_DEBUG = '*:2,webrtc*:6,rtp*:6,rtcp*:6'
$env:GST_DEBUG_FILE = "$env:TEMP\orange-gstreamer.log"
```

Narrow categories after the first run. Avoid leaving maximum debug logging enabled during performance measurements. For topology problems, set `GST_DEBUG_DUMP_DOT_DIR` to a temporary directory and compare graphs from the working and failing stages.

For network captures, collect only authorized traffic and prefer short captures scoped to the two peers. Inspect STUN, TURN, DTLS, RTP sequence gaps, RTCP NACK/PLI/FIR, payload types, SSRC changes, packet size, jitter, and loss. Encryption may limit payload inspection; use counters and endpoint logs rather than assuming an empty decode means no packets.

## Change Workflow

1. State one falsifiable root-cause hypothesis tied to collected evidence.
2. Add the smallest deterministic regression test possible before the fix. Extract pure state or parsing logic from callbacks only when necessary for testability.
3. Change one layer at a time. Do not combine signalling, pipeline, and window changes in one experiment.
4. Run targeted tests, then `cargo test --workspace`.
5. Repeat the earliest previously failing diagnostic stage.
6. Repeat every earlier passing stage to detect regressions.
7. For transport fixes, verify local multi-process and two-machine behavior; loopback alone is insufficient.
8. For performance-sensitive pipeline changes, compare the same workload and release build, and confirm D3D11 memory is preserved.

## Completion Evidence

Do not claim the issue is fixed without reporting:

- exact reproduction before the change;
- the layer where behavior first diverged;
- the evidence supporting the root cause;
- a regression test or why hardware/network behavior prevents one;
- commands run and their exit status;
- relevant before/after media counters or measurements;
- machines, network topology, codec, resolution, FPS, bitrate, and audio mode tested;
- any untested NAT, TURN, GPU, codec, or Windows-version combinations.
