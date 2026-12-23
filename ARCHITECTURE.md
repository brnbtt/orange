# Architecture

This newcomer map names the current Windows process boundaries, source
ownership, media defaults, compatibility contracts, and validation paths.

## Runtime And Processes

```text
                         HTTPS auth/update
                  +-----------------------------+
                  |                             v
+-----------------+--+       child stdout   +----------------+
| orange-client.exe  |<----------------------| orange.exe     |
| GPUI + Win32 icon  |                       | list/login     |
| UI state + prefs   |-- supervises -------->| host/watch     |
| friends + presence |                       +-------+--------+
+----+----------+----+                               |
     |          | update handoff                     | WebSocket signalling
     |          v                                    v
     |  +--------------------+           +----------------------+
     |  | orange-updater.exe |           | orange-relay         |
     |  | waits for client,  |           | HTTP + /ws           |
     |  | runs installer,    |           | rooms in RAM         |
     |  | starts successor   |           | sessions in Table    |
     |  +--------------------+           +----------+-----------+
     |                                              |
      +---- GET /presence?ids= (bearer, long-poll) --+

 host orange.exe  ===== WebRTC media, peer to peer =====> watch orange.exe
                  (relay forwards SDP/ICE, never media)
```

- `orange-client` is the long-lived desktop coordinator. It invokes list and
  login commands plus separate `orange.exe host` and `orange.exe watch` children.
- A host child owns capture, one encoder, and one WebRTC branch per viewer.
- Each watch child owns one native playback window and receive pipeline.
- The updater is a temporary successor that waits, installs, and reopens the client.
- `orange-relay` is the production relay entry point; `orange serve` exposes the
  same signal server for local use.
- Direct ICE media and public STUN are implemented. No TURN configuration exists, so TURN-required networks are unsupported.

The production relay serves `wss://relay.brnbtt.com/ws`, and Discord returns to
`https://relay.brnbtt.com/auth/callback`. The generated Azure hostname still
routes to the same Container App for existing desktop builds. Both callbacks
remain registered in Discord, while `DISCORD_REDIRECT_URI` selects the one the
relay uses for new sign-ins. The `relay` CNAME at Squarespace points directly
to the generated Azure hostname, and `asuid.relay` holds Azure's verification
record for the custom domain and managed certificate.

## Crates

| Crate | Artifact | Responsibility |
| --- | --- | --- |
| `orange` | `orange.exe` | CLI, Windows capture, hardware encoding, WebRTC peers, playback window, overlay, local media diagnostics |
| `orange-client` | `orange-tray.exe` (see below) | GPUI desktop UI, Win32 notification icon, child supervision, preferences, friends list and presence polling, update client |
| `orange-signal` | library | Signal wire format, client, room relay, presence, Discord identity, durable sessions, HTTP/WebSocket server |
| `orange-relay` | `orange-relay` | Small production process that binds `PORT` and runs `orange_signal::serve` |
| `orange-updater` | `orange-updater.exe` | Verifies handoff, waits for the client, runs Inno Setup silently, reopens the client |

Compile dependencies point `orange -> orange-signal <- orange-relay`; client/updater communicate through processes/files and have no workspace crate dependency.

### Layout Conventions

- A module with submodules is a `foo.rs` file beside a `foo/` directory, never
  a `foo/mod.rs`. The facade file names its submodules and says what each one
  owns, so the directory listing and the file agree.
- Shared source assets live in the workspace `assets/` directory. `icon.ico` is
  compiled into both executables and is why it is not in either crate.
- Tests are inline `#[cfg(test)] mod tests` blocks, except where the block grew
  past roughly 450 lines and stopped being readable next to the code it covers.
  Those live in a `<module>_tests.rs` sibling pulled in with
  `#[cfg(test)] #[path = "..."] mod tests;`, which keeps the test paths and the
  privacy exactly as they were: `relay.rs`, `window.rs`,
  `media_diagnostics/writer.rs`, `peer/host_branch.rs` and
  `orange-client/src/update.rs`. They stay as unit-test submodules rather than
  moving to `tests/` because they cover private items that integration tests
  cannot reach; `orange` and `orange-client` are also binary-only crates.
- `docs/` holds point-in-time specs and plans. This file is the current-state
  document; nothing in `docs/` supersedes it.

The `orange-client` crate still builds an artifact named `orange-tray.exe`, set
by `[[bin]]` in its `Cargo.toml`. The updater that performs an upgrade is the
one already installed, so it only learns the new name from the release that
teaches it, and `orange.iss` has no `[InstallDelete]` — renaming the artifact
before every install carries that updater would leave both binaries present and
reopen the older one, which would find the same update waiting and loop.
`crates/orange-updater/src/main.rs` already accepts both names.

## Client Source Map

| File | Authoritative responsibility |
| --- | --- |
| `crates/orange-client/src/main.rs` | Application state machine, GPUI startup, polling, child lifecycle, picker actions, update handoff, top-level notification-icon ownership |
| `crates/orange-client/src/view.rs` | The shared frame, Tab/Shift-Tab focus traversal, the entry animation, and the dispatch from `Screen` to its renderer |
| `crates/orange-client/src/view/chrome.rs` | Custom titlebar, breadcrumb, window controls |
| `crates/orange-client/src/view/toast.rs` | The floating notice layer: update banner and error toast |
| `crates/orange-client/src/view/home.rs` | Signed-out screen, home screen, friend rows and contextual actions |
| `crates/orange-client/src/view/pick.rs` | Share picker: quality choice, whole-display row, window cards |
| `crates/orange-client/src/view/stream.rs` | Streaming and watching screens |
| `crates/orange-client/src/view/settings.rs` | Settings: labelled groups of rows, segmented choices, the interface-sounds switch, updates, diagnostics and troubleshooting |
| `crates/orange-client/src/ui.rs` | Design-layer facade: what each `ui/` file owns and the rule that keeps them apart |
| `crates/orange-client/src/ui/theme.rs` | Design tokens: colour, type, metrics, motion. No elements |
| `crates/orange-client/src/ui/controls.rs` | Reusable GPUI controls: buttons, segmented controls, switches, grouped rows, width-stable labels, cards, titlebar |
| `crates/orange-client/src/ui/focus_ring.rs` | Keyboard-only focus rings: input-modality tracking and `focus_ring()`, since GPUI 0.2 has no focus-visible |
| `crates/orange-client/src/ui/mark.rs` | The neon-ring logo (`assets/logo.png`, matching `assets/icon.ico`), its states, and the ring-shaped glow behind it |
| `crates/orange-client/src/ui/decor.rs`, `ui/decor/field.rs` | Ambient layer: pointer-reactive orange ASCII field that winds down and up with window focus, controller motifs, soft edge and corner shading |
| `crates/orange-client/src/sound.rs`, `sound/synth.rs` | Every cue (stream events and interface knocks) on one deep wooden voice in D major pentatonic, their synthesis and shared playback priority. No hover sounds |
| `crates/orange-client/src/background.rs` | Owned discovery, thumbnail and avatar jobs; nonblocking cancellation, coalesced replacement, joined cleanup, bounded avatar download/decode and failed-avatar retry backoff |
| `crates/orange-client/src/background_tests.rs` | Background-job ownership, cancellation, retry and HTTP reuse regression tests |
| `crates/orange-client/src/presence.rs` | Bounded `/presence` long-polling off the UI thread with a reusable HTTP client, legacy polling fallback, signed-out versus unreachable, decoding friend state and profile |
| `crates/orange-client/src/friends.rs` | Serialized friend snapshot/mutation polling, cancellable account resets, request revision tracking |
| `crates/orange-client/src/view/requests.rs` | Home request inbox, incoming Accept/Decline and outgoing Pending/Cancel |
| `crates/orange-client/src/capture.rs` | `PrintWindow` window stills, primary-screen stills, BGRA buffers, GPUI image conversion |
| `crates/orange-client/src/supervisor.rs` | Finds GStreamer (bundled copy first), launches `orange.exe`, bounds/cancels window enumeration and owns its output readers, parses child stdout/stderr, resolution/frame-rate choices, diagnostic retention. Puts host and watch children in a kill-on-close job so they end with the client |
| `crates/orange-client/src/supervisor_list_tests.rs` | Real-child tests of enumeration output, cancellation, deadlines and errors |
| `crates/orange-client/src/troubleshoot.rs` | On-demand Settings checks, owned diagnostic and repair child jobs, schema 1/2 report validation, last-connection summary and copyable results |
| `crates/orange-client/src/troubleshoot/history.rs` | Bounded recent JSONL tails, per-connection historical outcomes and sanitized build/timestamp evidence |
| `crates/orange-client/src/troubleshoot/logs.rs` | Explicit-upload log attachments: bounded tails, preserved session correlation, allowlisted metadata and payloads |
| `crates/orange-client/src/troubleshoot/upload.rs` | Authenticated support report POST, transport/body/receipt bounds and fixed error classification |
| `crates/orange-client/src/i18n.rs` | UI language: `Locale`, a compile-checked catalog, English and Brazilian Portuguese copy. Views look up strings here rather than embedding them. Also turns a child's final error line into a translated notice |
| `crates/orange-client/src/problems.rs` | Technical detail behind a plain-language failure notice, kept in `orange-client.log` beside the session diagnostics. Bounded, repeats dropped for five minutes, never uploaded |
| `crates/orange-client/src/i18n/en.rs`, `i18n/pt_br.rs` | The two catalogs. Adding a field to `Catalog` is a compile error until both files fill it |
| `crates/orange-client/src/session.rs` | Reads CLI session JSON including the relay token; atomically reads/writes client preferences and the friend roster |
| `crates/orange-client/src/client.rs` | Native notification icon, message-only HWND/thread, events, bounded cleanup, fail-fast ownership policy |
| `crates/orange-client/src/update.rs` | Beta checks (at startup, hourly, and when the relay names a newer version), fixed-host/manifest validation, SHA-256 download verification, jobs, updater handoff, and noticing a failed install from the updater's `%LOCALAPPDATA%\orange\update-error.txt` |
| `crates/orange-client/src/update_tests.rs` | The `update.rs` test module, in a sibling file because it outgrew the module |

The client requests automatic zero-copy encoder selection and leaves bitrate selection to the media child after output resolution and frame rate are known. The measured automatic policy anchors at 18 Mbps for 1080p60, scales sublinearly with pixels and linearly with frame rate, and caps at 80 Mbps with a client-visible quality warning. A default `--max-bitrate` of 20 Mbps then lowers it silently, because the stream has no congestion control and one encoder feeds every viewer: 1440p, 4K and 120 fps rates exceeded slower viewers' links and arrived as low FPS. 1080p60 is unaffected. Selection prefers H.265 (Media Foundation, then NVIDIA) and falls back to H.264 (Media Foundation, then NVIDIA). The CLI defaults to explicit Media Foundation H.265; `--bitrate` remains an advanced override.

Picker enumeration and capture run off the UI thread. Navigation requests
cancellation without waiting for an in-flight native capture or avatar request;
the job owner retains and reaps the worker, discards stale results, and coalesces
replacement work instead of accumulating threads. Final shutdown still joins
owned workers. Avatar batches reuse an HTTP client and failed friend-avatar
requests wait 30 seconds before retrying (changed URLs are eligible immediately).
Decorative live dots use the same active-window
animation gate as the grid and logo aura.

## Media CLI Source Map

| File | Authoritative responsibility |
| --- | --- |
| `crates/orange/src/main.rs` | CLI schema and dispatch for list, record, loopback, serve, login/logout, host/watch, preview; timed pipeline shutdown |
| `crates/orange/src/pipeline.rs` | Codec mapping, zero-copy encoder compatibility selection, capture/audio chains, encoded size following the captured shape, encoder settings, record pipeline |
| `crates/orange/src/capture_interval.rs` | Lifts Windows 11 24H2's default limit of about 60 captured frames a second by setting `MinUpdateInterval` on GStreamer's capture session, which does not expose it |
| `crates/orange/src/peer.rs` | Peer facade and shared signalling/WebRTC helpers, STUN setting, bus and connection-state reporting |
| `crates/orange/src/peer/host.rs` | Host session, shared capture/audio tees, viewer map, idle redraw, keyframe cadence, signal loop, final teardown |
| `crates/orange/src/peer/host_branch.rs` | Per-viewer WebRTC branches, request-pad ownership, offer creation, startup keyframes, blocked branch removal worker |
| `crates/orange/src/peer/host_branch_tests.rs` | The `host_branch.rs` test module, in a sibling file because it outgrew the module |
| `crates/orange/src/peer/watch.rs` | Viewer join, offer/answer handling, dynamic receive pads, playback ownership, receive teardown. Ends a join after 45 seconds without an answer from the relay, or 30 without an offer from the host |
| `crates/orange/src/webrtc.rs` | WebRTC facade, loopback graph, payloaders, output ownership split, accepted-pad dispatch |
| `crates/orange/src/webrtc/receive.rs` | Transactional dynamic video/audio receive branches, decoder/sink construction, rollback |
| `crates/orange/src/webrtc/playout.rs` | Shared live playout correction, segment-to-running-time deadlines, audio resynchronization and expired-timeline fallback to unsynchronized output |
| `crates/orange/src/webrtc/playout/recovery.rs` | When delay added by a stall is no longer needed, and shortening audio without a click to give it back |
| `crates/orange/src/webrtc/receive_playout_tests.rs`, `crates/orange/src/webrtc/playout_webrtc_tests.rs` | Hardware marker tests comparing D3D presentation with actual process-loopback audio output, through direct RTP and two WebRTC peers |
| `crates/orange/src/webrtc/workers.rs` | First audio/video pad claims, audio-control and bitrate workers, cancellation, probe removal, joining |
| `crates/orange/src/webrtc/transport.rs` | RTP payload/caps constants, live jitterbuffer policy, and asking again for lost video packets |
| `crates/orange/src/webrtc/received.rs` | Per-stream packet arrival times and jitterbuffer statistics, for diagnostics and the network notice |
| `crates/orange/src/webrtc/network_trouble.rs` | Deciding when the network holds a stream back and whether it is this viewer's connection |
| `crates/orange/src/webrtc/link_tests.rs` | Two WebRTC peers over a simulated link with limited rate, queue and loss |
| `crates/orange/src/window.rs` | Playback owner versus passive handle, dedicated window thread, DPI/refresh helpers, bounded shutdown policy |
| `crates/orange/src/window_tests.rs` | The `window.rs` test module, in a sibling file because it outgrew the module |
| `crates/orange/src/window/native.rs` | Win32 class/window/message loop, input, sizing/fullscreen, HWND context installation and destruction |
| `crates/orange/src/overlay.rs` | Shared overlay state, visibility, hit testing, volume/fullscreen/close state, scale and cache identity; eased transitions for every state change, hover-opened co-viewer list, focus-aware persistent status opacity |
| `crates/orange/src/overlay/raster.rs` | Tiny-skia layout and rasterization of overlay clusters, including the always-visible LIVE/viewer-count status cluster; fixed icon artwork cached independently of animation alpha, bounded to 32 rasters / 1 MiB per drawing thread; `raster/vignette.rs` is the neutral edge shade behind the controls |
| `crates/orange/src/overlay/notice.rs` | The notice that the network is holding the stream back: its wording in each language, what is wanted against what is shown, and `set_network_trouble`, which the media code calls |
| `crates/orange/src/overlay/raster/notice.rs` | Drawing that notice as a pill under LIVE, shortened or wrapped to fit the window |
| `crates/orange/src/language.rs` | The viewer window's language: the one the client passes, otherwise the Windows one, otherwise English. Only the network notice is translated so far |
| `crates/orange/src/overlay/gst.rs` | `overlaycomposition` callbacks, caps-to-overlay state, source aspect notification, composition draw callback |
| `crates/orange/src/media_diagnostics.rs` | Facade for diagnostic writer, operation timing, progress probes, WebRTC monitor |
| `crates/orange/src/media_diagnostics/writer.rs` | Bounded JSONL queue/file writer, metadata, size cap, process-global sink, joined shutdown |
| `crates/orange/src/media_diagnostics/writer_tests.rs` | The `writer.rs` test module, in a sibling file because it outgrew the module |
| `crates/orange/src/media_diagnostics/operation.rs` | Started/finished timing records around media graph operations |
| `crates/orange/src/media_diagnostics/progress.rs` | RTP/depay/parsed/decoded pad counters, keyframes, queue overruns |
| `crates/orange/src/media_diagnostics/decode_timeline.rs` | Reports a decoder whose output PTS stalls or falls behind its input, rate-limited |
| `crates/orange/src/media_diagnostics/webrtc_monitor.rs` | Periodic sanitized WebRTC statistics and UI/media progress worker |
| `crates/orange/src/auth.rs` | Desktop OAuth polling and atomic `%APPDATA%\orange\session.json` ownership |
| `crates/orange/src/targets.rs` | Capturable-window enumeration/filtering, HWND-to-PID and executable lookup, late-join redraw request |
| `crates/orange/src/follow.rs` | Which windows count as one game (League's client and its match window), and when the host moves the stream between them |
| `crates/orange/src/audio_scope.rs` | Which process tree the host's audio keeps or leaves out, including finding Discord's root process for whole-screen sharing |
| `crates/orange/src/text.rs` | System font loading (Segoe UI, Bahnschrift, Cascadia Mono), with a fallback font chosen by script for characters those lack, and glyph rasterization for the overlay and connection surface. Fallbacks load on first use, because the CJK ones are 10-20 MB each |
| `crates/orange/src/connection.rs` | Privacy-safe connection progress stages and failures shared by signalling, WebRTC and playback |
| `crates/orange/src/troubleshoot.rs` | Diagnostic command: media component availability, signalling, STUN, isolated ICE gathering and Windows firewall inspection |
| `crates/orange/src/network_diagnostics.rs` | Bounded metadata-only candidate lifecycle events, selected-route stats correlation, native runtime version and isolated ICE gathering probe |
| `crates/orange/src/firewall.rs` | Windows application-policy inspection and scoped local repair through a separately elevated process |
| `crates/orange/src/window/connection_surface.rs` | What the viewer window draws before media arrives: the neon brand ring drawing itself around the host's portrait or initial as the six stages pass, step bar, stage copy, failure state, close hit tests; `connection_surface/timeline.rs` clocks its motion and paces the stage copy so fast joins do not flicker through labels |
| `crates/orange/src/overlay/raster/reveal.rs` | The joining surface dissolving over the first video frames, started by the sink's first present |
| `crates/orange/src/motion.rs` | The viewer's shared motion vocabulary: durations, easing curves, retargetable tweens |
| `crates/orange/src/encoder_characterization.rs` | Developer-only `characterize-bitrate` subcommand. It sits outside `media_diagnostics/` on purpose: that tree instruments live sessions, this one benchmarks encoders in a throwaway process and never runs for a user |
| `crates/orange/src/test_support.rs` | `#[cfg(test)]` only: runs a test in a deadline-bounded child process |

## Signal And Entry Source Map

| File | Authoritative responsibility |
| --- | --- |
| `crates/orange-signal/src/lib.rs` | Media-free facade exporting `Signal`, `SignalClient`/`connect`, and `serve` |
| `crates/orange-signal/src/protocol.rs` | Serde-tagged `Signal` protocol and relay-controlled peer routing IDs |
| `crates/orange-signal/src/client.rs` | WebSocket tasks/channels, heartbeat, graceful-close request, task await/reap, abort fallback |
| `crates/orange-signal/src/relay.rs` | Room codes, in-memory rooms, role rules, routing, viewer cap, queues and rate limit |
| `crates/orange-signal/src/relay/roster.rs`, `relay/avatar.rs` | Co-viewer snapshots and profile visibility; bounded Discord avatar download and normalization |
| `crates/orange-signal/src/usage.rs` | Anonymous room and viewer occupancy, logged per minute and on shutdown for the daily report |
| `crates/orange-signal/src/versions.rs`, `crates/orange-signal/src/store/versions.rs` | Newest client version and last-seen day per account, for the daily report; written in the background only when one changes |
| `crates/orange-signal/src/releases.rs` | Reads the public update manifest every minute on the deployed relay and names its version on `GET /friends`, so an open app checks for the update soon after a release |
| `crates/orange-signal/src/relay_tests.rs` | The `relay.rs` test module, in a sibling file because it outgrew the module |
| `crates/orange-signal/src/server.rs` | Axum routes, 512-connection semaphore, OAuth HTTP endpoints, `/ws` |
| `crates/orange-signal/src/auth.rs` | Discord OAuth exchange, pending attempts, opaque sessions cached in memory over a durable store, expiration and capacities |
| `crates/orange-signal/src/store.rs` | Azure Table Storage session rows: Shared Key Lite signing, hashed row keys, upsert/get/delete, optional configuration |
| `crates/orange-signal/src/diagnostics.rs`, `crates/orange-signal/src/store/diagnostics.rs` | Support upload validation/admission and private Azure Blob persistence using server-only account credentials |
| `crates/orange-signal/src/social.rs` | Canonical mutual relationships, request transitions, revisions and account admission bounds |
| `crates/orange-signal/src/store/social.rs` | Profile and friendship entities in the existing table, ETag conditional writes and paginated queries |
| `crates/orange-relay/src/main.rs` | Production relay entry, `PORT`, Ctrl-C and SIGTERM shutdown |
| `crates/orange-updater/src/main.rs` | Updater argument parser, parent wait, checksum, silent installer, restart/failure record |

## Friends And Presence

Joining used to require the host to send a room code and the viewer to have it
on the clipboard. The code is still the join capability and the media path is
unchanged; what changed is that the client can now obtain the code itself.

```text
host client            relay                       viewer client
    |                    |                              |
    |-- Host{visible_to} ->  Room{host_id, host_avatar,  |
    |   (legacy fallback) |       visible_to, code}      |
    |                     |<-- GET /presence?ids= -------|  bounded wait, bearer
    |                     |                              |
    |                     |--- per id, authorized by     |
    |                         the mutual friendship:     |
    |              offline | live{code} | full | watching |
    |                                                    |
    |<========== ordinary code join with that code ======|
```

- The relay owns the roster. `GET /friends` returns accepted friends and
  incoming/outgoing requests. `POST /friends` takes an action, target id and
  request revision; only the recipient can accept or decline, and only the
  sender can cancel. Either friend can remove an accepted relationship.
- The configured session table is reused: `profile` rows hold authenticated
  Discord profiles; `friendship` rows hold one canonical sorted-id pair. A
  single ETag-conditional transition makes acceptance mutual without a two-row
  partial write. Repeated actions are idempotent; request revisions reject
  stale Accept actions after cancellation and a new request.
- Clients poll every 15 seconds and after mutations, using the existing HTTP
  worker/connection pool. One worker serializes snapshots and mutations. Account
  resets discard cancelled results. `preferences.json` caches roster and
  suggestions by Discord account; legacy device-wide friends migrate once as
  suggestions, never as accepted cloud friendships.
- `GET /friends` is also how an open app hears of a release: every signed-in
  client polls it, with or without friends, so a header there arrives within 15
  seconds and no held presence request has to be woken. The relay reads the
  manifest on its own task and keeps the last valid version, so a slow or broken
  manifest never affects a reply. The client waits a random 0 to 30 seconds and
  then runs its ordinary check. Each advertised version gets one such check per
  run of the app, for at most 16 versions, whatever the manifest answers. Checks
  the user did not ask for fail silently and leave any existing offer in place.
- A manually rearranged friends list is saved locally per Discord account.
  The relay remains authoritative for membership and profiles; snapshots
  preserve the saved order for existing friends and append new ones. The order
  is not synced between devices. The row grip supports dragging, and the friend
  menu offers Move up/Move down for keyboard navigation.
- Stream presence uses a separate bounded HTTP long-poll: `wait=20` opts into
  a `revision` in the response, and `since=<revision>` waits for the caller's
  visible snapshot to change. The relay checks in-memory room state every
  250 ms during the wait, skipping the check without taking the room lock
  when the table's change count has not moved, releases the social I/O permit
  while idle, and rechecks authentication and relationships before returning.
  Idle waits do not issue Azure Table queries. Legacy requests retain their
  original JSON; clients talking to an older relay retain 15-second polling.
  Faster discovery requires both the updated relay and updated desktop client.
  Already-admitted waits queue up to five seconds for a social I/O permit on
  refresh, so a burst of simultaneous wakeups does not immediately reject
  everyone beyond the 32 active readers.
- A short cue marks an observed transition from offline or watching to
  streaming, including a stream already full when observed. Initial snapshots,
  room-capacity changes, and transitions into watching are silent. Per-friend
  stream-alert mutes are stored by signed-in account on this device. Home keeps
  both friend-code actions above the Friends and Requests lists and shows
  clipboard guidance when Add friend needs it.
- `watching=true` opts into the `watching` presence state. It is derived from
  an authenticated viewer's attachment to another stream and is shown only
  to accepted friends who have no visible live or full room for that account.
  The reply identifies neither the watched room nor its host. Watching ends
  once no qualifying attachment remains, whether viewers leave or rooms close.
- `visible_to` is not an access boundary on the room. Anyone holding the code
  can still join. It decides only who is *handed* the code without being told
  it, so the security model is unchanged and the discovery model is new.
- Offline and "live but not visible to you" are deliberately indistinguishable.
  Reporting them differently would leak the fact hiding was meant to hide.
- `full` is distinct from `live` because a viewer shown a join button that
  immediately fails on `ROOM_VIEWER_CAPACITY` was misled by the button.
- Authenticated friends sync registers the caller's profile, reusing existing
  valid sessions without another Discord login. A target must open the updated
  client once to register. Relationship rows cache both profiles; live presence
  can refresh the local display. Confirmed 401 responses clear the desktop
  session and return to sign-in; Azure lookup failures remain 503, not signout.
- Personal friend codes (`orange-friend:1:<Discord id>:<display name>`) allow
  sending requests from Home without a stream. They carry a shared name,
  not proof of identity, a session token, or an avatar download URL. The client
  bounds and validates pasted codes and shows the profile before sending a
  request. The server resolves the target from its authenticated profile row,
  not from the name in the code.
- Code joins also offer friendship: `StreamInfo` carries the host's identity
  to the viewer and `ViewerJoined` carries the viewer's to the host. Child
  status queues distinct profiles; the UI drains them inside its tick into a
  bounded, in-memory offer list. Offers survive child teardown and appear on
  Home, Watching, and Streaming until added, dismissed, or the app exits.
  Keeping the offer state on the UI thread lets its before/after digest detect
  arrivals rather than reading an already-updated child mutex twice.
- The joining surface uses the authenticated host's portrait when available.
  The relay uses the co-viewer avatar path's canonical Discord URL validation,
  bounded download and normalization, then includes fixed-size RGBA pixels in
  opted-in roster snapshots. For the host it asks Discord for 128 px and also
  sends a 96 × 96 copy (`host_portrait_large`), because the 24 × 24 one was
  enlarged up to 4.7× on high-DPI screens; older viewers ignore it. The surface
  cuts the circle at the size it draws. Authenticated names and avatars are visible to
  every other roster-capable viewer in the same room by default, regardless of
  friendship. Anonymous connections appear as `Guest`. The account's relay-
  verified identity supplies the name and canonical Discord avatar; peer JSON
  cannot replace it. A roster-capable viewer has `Hide from co-viewers` and
  `Show to co-viewers` controls. Both actions use the detail `Host still sees
  your profile`. Hide/re-enable
  updates the room snapshot immediately.
  Hiding removes only the relay-verified name and pixels from other roster-
  capable viewers' `WatchRoster`; it does not retract or change the host's
  existing `ViewerJoined` notification, which carries authenticated name/id/avatar
  URL at join. It does not change room access or discovery.
- Legacy/headless joins with `watch_roster=false` can be authenticated and are
  then included by default in roster snapshots sent to current roster-capable
  viewers in that same room. The relay never sends a roster snapshot to a legacy
  client and the legacy protocol has no hide/re-enable message, so legacy and
  headless users cannot hide through Orange and the UI never offers or claims
  that control for them. This is a limitation of the legacy client protocol,
  not a silent opt-out: current clients display the authenticated legacy
  identity in the room, no identity is synthesized or supplied by peer JSON,
  and unrelated rooms receive no profile state. If authentication is expired or
  failed, legacy/headless joins remain anonymous and render as `Guest`.
- Co-viewer portrait fetching does not delay stream negotiation. Failures,
  unavailable or invalid portraits and old relays retain the name or host
  initial. The first-video dissolve uses the portrait last painted on the native
  surface, or the initial if none was painted. A later portrait does not change
  that handoff or appear over the video once the dissolve has finished.
- Accepted relationships authorize discovery even for already-running rooms.
  Pending and closed rows override `visible_to`, including removal tombstones.
  Only pairs with no canonical row use the old room visibility list. Friend
  removal does not evict existing viewers or invalidate a known room code.
- Social HTTP requests have 32 shared permits, 60 reads/minute/account and 30
  changes/minute/account. Active relationships cap at 256; pair history caps at
  4,096 before inserting a new pair, preserving bounded complete reads. Queries
  follow continuation tokens and fail rather than returning partial inboxes.
  The single-replica relay serializes mutation admission to protect per-account
  limits across distinct pair writes. Multi-replica writers would need atomic
  account quotas. Filtered partition scans are deliberate at the current scale.

## Host Media Flow

The production client policy prefers H.265 and falls back to H.264 only when no
H.265 factory can statically link to D3D11 input. Frames remain D3D11-backed
through capture, GPU conversion, and hardware encoding:

```text
d3d11screencapturesrc
  -> video/x-raw(memory:D3D11Memory),framerate=...
  -> leaky queue -> d3d11convert (add-borders) -> stream-shape caps
  -> selected zero-copy encoder:
       mfh265enc (preferred) | nvd3d11h265enc (fallback)
       mfh264enc (fallback)  | nvd3d11h264enc (fallback)
  -> matching h265parse/h264parse -> tee
  -> per-viewer leaky queue -> matching RTP payloader/caps -> webrtcbin
```

- The shared tee is after the parser: capture and hardware encode happen once.
- Windows 11 24H2 and later deliver at most about 60 captured frames a second
  unless the session asks for more, rounded up to a display refresh.
  `capture_interval.rs` asks for half the stream's frame interval before the
  source starts. Older Windows has no such limit and is left alone. The
  `capture-interval` diagnostic records what was applied, and `encoder-gop`
  records captured, encoded and requested frames, so a source that produced
  fewer frames can be told from frames Orange dropped.
- `--scale` is a ceiling, and the client passes the quality tier itself. The
  encoded size is the captured size fitted inside it with square pixels, even
  dimensions and no upscaling, and it follows the window when it is resized.
  A one-off change (maximize, a game switching resolution) applies at once;
  sizes arriving mid-drag wait until one holds for 250 ms, letterboxed into the
  current size meanwhile, so the encoder is not reinitialized per frame. The
  automatic bitrate is re-derived for each new size, under the same
  `--max-bitrate` limit; an explicit `--bitrate`
  stays fixed. A fixed size used to carry a resized window as anamorphic
  pixels, which did not survive the encoder intact.
- With no viewers, capture and encoding keep running. The tee allows unlinked
  pads, so idle hosting drops encoded buffers instead of restarting WGC, the
  encoder, and WASAPI. A barrier on the serial teardown worker finishes the
  last branch removal before the host handles the next join.
- Every viewer receives its own payloader, RTP stream, WebRTC peer, offer, ICE, startup keyframe worker, diagnostics handle, and requested pads.
- NACK, periodic keyframes, and redraw requests support recovery and late joins, including windows that are not repainting.
- `--codec auto` tries `mfh265enc`, `nvd3d11h265enc`, `mfh264enc`, then `nvd3d11h264enc`; explicit CLI codec choices retain their fixed factories without fallback.

- The source picker offers a cursor checkbox on each source. Before a choice,
  whole-screen capture shows the cursor and window capture hides it, matching
  the historical behavior. The desktop sends an explicit `--show-cursor true|false`
  to the initial host child; CLI users that omit the option retain source-specific
  defaults. This setting is applied only when the host child starts; the person
  hosting cannot switch source or cursor mid-stream.
- League of Legends is followed as one game. Sharing its client or its match
  window moves the stream to the match when it loads and back to the client
  when it closes, with the audio scope moving too (`follow.rs`). The host
  restarts only `d3d11screencapturesrc`, so the encoder, tees and every
  viewer's WebRTC branch keep running and the viewer window reshapes as for a
  resize. A window that is still open is left alone unless a higher-ranked one
  opens, so alt-tabbing out of a match does not bounce viewers to the lobby.
  When the shared window closes, the capture source's end-of-stream is dropped
  and the stream holds its last frame for up to 90 seconds while the family
  reopens a window; after that, or for any other program, a closed window ends
  the stream as before.

Audio construction failure disables optional audio. Once linked into the shared pipeline, a later audio error can end the host session.

```text
wasapi2src loopback=true [process-tree scope]
  -> leaky queue -> audioconvert -> audioresample -> stereo 48 kHz
  -> opusenc 128 kbps -> rtpopuspay -> caps -> tee
  -> per-viewer leaky queue -> webrtcbin
```

Window capture keeps only its process tree, so other applications stay out.
Whole-screen capture records everything the machine plays except one process
tree, because Windows process loopback can leave out only one: Discord's,
whenever it is running, so friends in the host's call do not hear themselves
echoed back; otherwise the client's own cues (`ORANGE_UI_PID`). While Discord
holds that slot the client's cues do reach viewers. The host rechecks every
second and restarts only `wasapi2src` when the answer changes. The host
pipeline runs on the system clock, not the audio source's, so that restart
does not take the pipeline clock with it.

## Watch Media Flow

```text
webrtcbin RTP pad
  -> rtph265depay -> h265parse -> bounded compressed queue -> d3d11h265dec
  -> overlaycomposition -> clocked d3d11videosink -> owned HWND

webrtcbin OPUS pad
  -> rtpopusdepay -> bounded compressed queue -> opusdec -> audioconvert -> audioresample
  -> volume -> wasapi2sink (fallback: wasapisink)
```

- The receive registry accepts only the first supported video and Opus pads; video consumes the one output target.
- Dynamic receive construction blocks the pad, links and synchronizes all elements, then removes the probe; failure unlinks, sets Null, removes elements, and removes the probe.
- The viewer turns retransmission on itself, on the video jitterbuffer.
  `webrtcbin` does so only for streams whose SSRC the offer names, and ours
  names none; for the same reason its own loss figures are a constant zero, so
  diagnostics read the jitterbuffers directly.
- The network notice needs lost packets, or media arriving at least 60 ms later
  each second than the second before, in three of the last five seconds. It
  clears after ten seconds without. The frame rate is never consulted: a slow
  source still delivers what it makes on time. The viewer's own connection is
  named only when STUN round trips slowed or failed in most of those seconds.
  `network-trouble` records each change with its evidence.
- Live receive latency is 100 ms. Video/RTX jitterbuffers drop at the live edge;
  Opus does not silently drop late packets and uses decoder packet-loss concealment.
- Live outputs use `sync=true`, `async=false`, and one fixed system clock.
  If media arrives too late for its scheduled playback, both sinks receive the
  same positive `ts-offset` correction and the next real audio buffer receives
  `RESYNC`. The correction leaves 60 ms of scheduling headroom and is capped at
  one second. Isolated expired buffers are discarded; one second of continuously
  expired input gives up synchronizing that one output — `sync` is cleared so it
  plays unsynchronized rather than being discarded as late — instead of failing
  the whole session, because a late audio branch used to tear down healthy video.
  The audio and video reservoirs are before decode, each bounded to 1.5 seconds
  / 16 MB of compressed media, rather than retaining decoded GPU surfaces.
- A correction is given back once the link has been calm for ten seconds: how
  early media reaches both reservoirs shows how much delay nothing needed, and
  playback runs about 2% faster until it is gone. Audio loses 2.5 to 5 ms
  slices faded into the part they resemble, so neither pitch nor continuity
  changes, and video follows the same offset. A stall within a minute of giving
  delay back doubles the calm required, up to 160 seconds, so a link that
  stalls regularly keeps its delay. `playout-recovery` records start and end.
- `media-progress.av_offset_ms` subtracts the last sink-input PTS values. It
  precedes rendering and device buffering and is not a perceptual lip-sync
  measurement. `playout-correction` records the observed running time, buffer
  running time, configured sink latency and shared correction when it changes.
- Overlay composition cache hits hash borrowed metadata and displayed numeric
  buckets without formatting labels. One connection-stage snapshot supplies
  the key and any labels drawn on a miss; collapsed status skips unused text.
  A live-dot breath step repaints only the status chip and reuses every other
  rectangle, so D3D11 keeps their textures.
- Overlay rectangles, hit testing and window aspect use D3D11's pixel-aspect-
  corrected display dimensions. Encoded dimensions are kept separately for the
  quality label. Orange's own host sends square pixels, but other senders and
  the overlay harness can use non-square ones.
- When the stream changes shape mid-session the viewer window keeps its area
  on screen and takes the new shape, staying on its monitor; only the first
  shape fits the opening envelope.

## Ownership And Teardown

- Unique owners initiate teardown: `PlaybackWindow`, `Client`, `Supervisor`, `SignalClient`, `ViewerBranch`, `ReceiveWorkerRegistry`, and job handles.
- Passive `PlaybackWindowHandle` clones may inspect the HWND/alive state and
  overlay, but dropping a handle never destroys the window.
- Playback owners are declared before pipelines. Receive pipelines reach
  `gst::State::Null` before the owner destroys its HWND.
- Client and playback HWNDs are created, messaged, and destroyed on their native
  creator threads. Incomplete native cleanup is fail-fast; detaching a thread
  with unprovable HWND/context ownership is not allowed.
- `SignalClient::close` requests graceful WebSocket close and awaits/reaps tasks; abort handles unfinished work and drop fallback. Other workers are cancelled/disconnected and joined.
- Host and watch children also belong to a kill-on-close job object held by the
  client, because an abort or a kill from Task Manager runs no drops and used to
  leave a host streaming with nothing to stop it. `orange login` is left out: a
  browser it opens could join the job and be closed with Orange.
- Requested `webrtcbin` and tee pads are owned by branch guards and released.
  Temporary block/idle and bitrate probes are removed on rollback or teardown.
- Teardown combines primary and cleanup errors rather than hiding either one.

## Environment Variables

Application, media-runtime and deployment variables read by shipped code are
listed below. Ordinary Windows location variables (`APPDATA`, `LOCALAPPDATA`,
`ProgramFiles`, `PATH` and `WINDIR`) and Cargo's standard build variables are
omitted. Names beginning `ORANGE_TEST_` and not listed here belong to individual
tests, which use them to mark the child half of a bounded subprocess run; they
are named in the test that owns them. `orange-client` tests keep their session
and preferences files in a temporary directory, or in `ORANGE_TEST_DATA_DIR`
when it is set, never in the real profile.

| Variable | Read by | Meaning |
| --- | --- | --- |
| `ORANGE_SERVER` | `crates/orange/src/main.rs`, `crates/orange-client/src/main.rs` | Override the relay URL. The desktop defaults to `wss://relay.brnbtt.com/ws`; standalone CLI commands default to loopback. An explicit CLI `--server` wins |
| `GSTREAMER_1_0_ROOT_MSVC_X86_64` | `crates/orange-client/src/supervisor.rs` | Development GStreamer root. The bundled runtime wins when present; this is the next lookup before installed locations |
| `ORANGE_UI_PID` | `crates/orange/src/peer/host.rs` | Client PID, so whole-screen capture can exclude the client's own cues when Discord is not running. Set by the supervisor |
| `ORANGE_MEDIA_DIAGNOSTICS` | `crates/orange-client/src/supervisor.rs`, `crates/orange/src/media_diagnostics/writer.rs` | Directory for the JSONL diagnostic log. The client supplies its default to media children; absent in a media child disables the log |
| `ORANGE_BUILD_ID` | `crates/orange-client/src/update.rs` and `crates/orange-client/src/supervisor.rs` (compile time), `crates/orange/src/media_diagnostics/writer.rs` | Release commit baked into the client and stamped on diagnostic records. It is what a log should be read against |
| `ORANGE_RUN_ID`, `ORANGE_DEVICE_ID`, `ORANGE_TEST_PROFILE` | `crates/orange/src/media_diagnostics/writer.rs` | Optional run, machine and test-profile metadata stamped on diagnostic records |
| `ORANGE_RTP_BUFFER_MODE` | `crates/orange/src/webrtc/transport.rs` | `none` disables jitterbuffer smoothing and RTCP sync. A latency experiment, not a supported setting |
| `ORANGE_AV1_DECODER` | `crates/orange/src/webrtc/receive.rs` | `software` selects dav1d for live AV1 diagnostic comparisons. File output and every other value keep the D3D11 decoder |
| `ORANGE_UPDATE_CHANNEL` | `crates/orange-client/src/update.rs` (compile time) | `beta` enables update checks. Baked in by `package.ps1`, so a local build never checks |
| `ORANGE_TABLE_ACCOUNT`, `ORANGE_TABLE_KEY`, `ORANGE_TABLE_NAME` | `crates/orange-signal/src/store.rs` | Azure Table Storage for durable sessions. All three absent runs the relay with memory-only sessions |
| `ORANGE_DIAGNOSTICS_CONTAINER` | `crates/orange-signal/src/store/diagnostics.rs` | Enables private support report uploads using the same `ORANGE_TABLE_ACCOUNT` and `ORANGE_TABLE_KEY`; provisioned as `diagnostics` by `deploy/azure.ps1` |
| `DISCORD_CLIENT_ID`, `DISCORD_CLIENT_SECRET`, `DISCORD_REDIRECT_URI` | `crates/orange-signal/src/auth.rs` | Discord OAuth. Absent leaves identity off and peers anonymous |
| `ORANGE_GOOGLE_SITE_VERIFICATION` | `crates/orange-signal/src/server.rs` | Optional Google Search Console verification filename, served at its exact root-level path |
| `ORANGE_USAGE_LOGS` | `crates/orange-signal/src/usage.rs` | `1` logs anonymous occupancy per minute. Set in the `Dockerfile`; absent elsewhere |
| `ORANGE_RELEASE_MANIFEST` | `crates/orange-signal/src/releases.rs` | URL of the public update manifest to watch. Set in the `Dockerfile`; absent elsewhere, so the relay the desktop runs locally never polls it |
| `PORT` | `crates/orange-relay/src/main.rs` | Listen port, injected by Container Apps. Defaults to 9000 |

## Compatibility Contracts

| Contract | Authority |
| --- | --- |
| Signal JSON tags, fields, defaults, and peer stamping | `crates/orange-signal/src/protocol.rs` |
| `WatchRoster` and `ShareViewerProfile`: authenticated roster identities default visible, names/avatars are relay-verified, `watch_roster=false` is an older/headless client that receives no snapshot and has no hide control | `crates/orange-signal/src/protocol.rs`, `crates/orange-signal/src/relay/roster.rs` |
| Client window discovery JSON from `orange list --json` | producer: `crates/orange/src/main.rs`; consumer: `crates/orange-client/src/supervisor.rs` |
| Client child commands/flags: `list --json`; `login --server`; `host --hwnd --server --codec --scale --fps --show-cursor --visible-to`; `watch --code --server --cascade --profile --language` | producer: `crates/orange-client/src/supervisor.rs`; consumer: `crates/orange/src/main.rs` |
| `GET /presence?ids=` request, bearer auth, and `{friends:[{id,name,avatar_url,state,code}]}` reply; `wait`/`since` opt into bounded waiting and a response `revision`, `watching=true` opts into the `watching` state | producer: `crates/orange-signal/src/server.rs`; consumer: `crates/orange-client/src/presence.rs` |
| `User-Agent: orange/<version>` on signed-in `/friends` and `/presence` requests, and the `client` table rows made from it | producer: `crates/orange-client/src/presence.rs`; consumers: `crates/orange-signal/src/versions.rs`, `automation/daily-usage-report.mjs` |
| `orange-latest-version: MAJOR.MINOR.PATCH` on every `GET /friends` reply, error replies included. Absent until the relay has read a valid manifest; apps before 1.6.1 ignore it. A hint only: it can start a check, never choose what is offered | producer: `crates/orange-signal/src/releases.rs`; consumer: `crates/orange-client/src/friends.rs`, `update.rs` |
| Host stdout markers `Share this code:` and `[host-status] <json>`, whose `joined` event carries `id` and `avatar_url` | producer: `crates/orange/src/peer/host.rs`; consumer: `crates/orange-client/src/supervisor.rs` |
| Final stderr line `Error: <cause: cause: ...>` with exit code 1 from host, watch and login children. The client recognises known ones by how they start; a test in `i18n.rs` reads the producers' source so a reworded message is noticed | producer: `crates/orange/src/main.rs` (`format_error_chain`), `peer.rs`, `peer/`, `auth.rs`, and relay errors; consumer: `crates/orange-client/src/i18n.rs` (`child_error`) |
| Automatic bitrate cap marker `[quality-status] <json>` | producer: `crates/orange/src/main.rs`; consumer: `crates/orange-client/src/supervisor.rs` |
| Watch stdout markers `[watch-status] ended`, `[watch-host] <json>` and exact `[watch] ice: Failed/Connected/Completed` lines; normal exit 1 qualifies initial ICE failure for one client retry | producer: `crates/orange/src/peer.rs`, `peer/watch.rs`; consumer: `crates/orange-client/src/supervisor.rs` and `main.rs` |
| `ORANGE_TABLE_ACCOUNT`, `ORANGE_TABLE_KEY`, `ORANGE_TABLE_NAME`, and the session row schema | producer: `deploy/azure.ps1`; consumer: `crates/orange-signal/src/store.rs` |
| `ORANGE_UI_PID`, so whole-screen capture can exclude the client's own cues when Discord is not running | producer: `crates/orange-client/src/supervisor.rs`; consumer: `crates/orange/src/peer/host.rs` |
| Session file `%APPDATA%\orange\session.json` | writer: `crates/orange/src/auth.rs`; reader: `crates/orange-client/src/session.rs` |
| Preferences `%APPDATA%\orange\preferences.json` | `crates/orange-client/src/session.rs` |
| Beta manifest schema/host/name/hash | producer: `publish-beta.ps1`; consumers: `crates/orange-client/src/update.rs`, `crates/orange-signal/src/releases.rs` (version only) |
| Updater flags `--installer --sha256 --parent --install-dir` | producer: `crates/orange-client/src/update.rs`; consumer: `crates/orange-updater/src/main.rs` |
| RTP video payload 96, RTX 97, Opus 111, clocks and 100 ms receive latency | `crates/orange/src/webrtc/transport.rs` |
| Local diagnostic JSONL fields and `ORANGE_*` metadata | producer: `crates/orange/src/media_diagnostics/writer.rs`; consumer: a human, via Settings -> Diagnostics -> Open folder |
| `orange troubleshoot --server <url>` JSON (`schema: 2`, nine unique check IDs, `pass`/`fail`/`inconclusive` statuses and sanitized detail; optional true `repairable` only on a failed firewall check). Desktop also accepts legacy schema 1's exact seven-check set | producer: `crates/orange/src/troubleshoot.rs`; consumer: `crates/orange-client/src/troubleshoot.rs` |
| `orange repair-network`, with internal `--elevated --requester <pid> --requester-created <FILETIME>` dispatch; fixed exit codes 0 changed/verified, 2 no change, 3 not locally repairable, 4 permission declined, 5 failed, 6 cancelled | producer: `crates/orange-client/src/troubleshoot.rs`; consumer: `crates/orange/src/main.rs`, `firewall.rs` |
| `POST /diagnostics`, bearer auth, `{schema:1, report, logs:[{name,contents,truncated}]}`; HTTP 201 `{report_id}` | desktop producer: `troubleshoot/upload.rs`; relay consumer: `orange-signal/src/server.rs` and `diagnostics.rs` |

## Where Do I Change...?

| Change | Start here |
| --- | --- |
| CLI flags/defaults and client child invocations | `crates/orange/src/main.rs`, `crates/orange-client/src/supervisor.rs` |
| Capture elements, encoder choice, Opus send chain | `crates/orange/src/pipeline.rs` |
| Host fan-out, late join, keyframe behavior | `crates/orange/src/peer/host.rs`, `crates/orange/src/peer/host_branch.rs` |
| Viewer negotiation and session lifetime | `crates/orange/src/peer/watch.rs` |
| Decoder, depayloader, sinks, receive rollback | `crates/orange/src/webrtc/receive.rs` |
| RTP payloads, jitterbuffer latency/drop policy | `crates/orange/src/webrtc/transport.rs` |
| Native viewer behavior and HWND lifetime | `crates/orange/src/window.rs`, `crates/orange/src/window/native.rs` |
| Overlay behavior/layout | `crates/orange/src/overlay.rs`, `crates/orange/src/overlay/raster.rs`, `crates/orange/src/overlay/gst.rs` |
| Client screens | `crates/orange-client/src/view/` — one file per screen |
| Friends list, presence polling, add/remove | `crates/orange-client/src/presence.rs`, `crates/orange-client/src/view/home.rs`, `crates/orange-client/src/main.rs` |
| Who may discover a stream | `visible_to` on `Signal::Host`, set in `crates/orange-client/src/main.rs`, filtered in `crates/orange-signal/src/relay.rs` |
| Client colors/components | `crates/orange-client/src/ui/theme.rs`, `crates/orange-client/src/ui/controls.rs` |
| Logo, glow, ambient ASCII field | `crates/orange-client/src/ui/mark.rs`, `crates/orange-client/src/ui/decor.rs` |
| Client sound cues | `crates/orange-client/src/sound.rs` |
| Client quality tiers and child log parsing | `crates/orange-client/src/supervisor.rs` |
| Frame-rate options and the 120 fps cap | `crates/orange-client/src/supervisor.rs` (`FRAME_RATES`), `crates/orange/src/pipeline.rs` (`MAX_FPS`) |
| Session/preferences persistence | `crates/orange/src/auth.rs`, `crates/orange-client/src/session.rs` |
| Signal wire format | `crates/orange-signal/src/protocol.rs` |
| Relay room policy and limits | `crates/orange-signal/src/relay.rs`, `crates/orange-signal/src/server.rs` |
| Discord OAuth/session policy | `crates/orange-signal/src/auth.rs` |
| Session durability, table schema, request signing | `crates/orange-signal/src/store.rs`, `deploy/azure.ps1` |
| Local media diagnostic records | `crates/orange/src/media_diagnostics/writer.rs` |
| Update manifest/client handoff | `publish-beta.ps1`, `crates/orange-client/src/update.rs`, `crates/orange-updater/src/main.rs` |
| Installer contents/prerequisites | `package.ps1`, `packaging/windows/orange.iss` |
| Which GStreamer elements ship in the installer | `packaging/windows/stage-gstreamer.ps1` |
| Release procedure (bump, test, commit, push, publish) | `ship.ps1` |
| Pre-push gate | `packaging/hooks/pre-push.ps1` |
| Continuous integration | `.github/workflows/ci.yml`, `.github/workflows/windows.yml` |
| Application icon or logo | `assets/` |
| Azure single-replica deployment | `deploy/azure.ps1` |
| Public website and live Windows download | `website/`, `deploy/website.ps1`; hosting and preview instructions in `website/README.md` |

## Validation

Settings presents friendly green/red check results; the technical report and
historical evidence are retained for Copy report or explicit Send report.
Upload collection inspects bounded log tails, retains up to three attachments
of 128 KiB each and preserves the initial opaque diagnostic-session ID when
tailing a longer file. Export allowlists exclude credentials, raw SDP/candidates,
network addresses and optional device/run metadata. Invalid/truncated records
are omitted. The report itself is bounded to 32 KiB.

The upload worker uses an authenticated HTTPS POST to the configured relay
(HTTP loopback is allowed for development), disables redirects and bounds the
response to 4 KiB. Uploads have a separate 20-second cleanup deadline covering
the 15-second HTTP timeout. Signing out clears UI results immediately and retains
the cancelled worker until it can be reaped; old receipts cannot update a new run.

The relay accepts at most four concurrent uploads and three per minute per
account, bounds the body to 2 MiB, and returns a receipt only after Blob storage
accepts the write. Support objects live at `diagnostics/reports/<report_id>.json`
in the existing Azure account, with a receipt timestamp and hashed authenticated
account ID. There is no public report download endpoint. The deployment script
creates the private container and enables the route's storage configuration;
an unconfigured relay returns 503 without affecting normal streaming.

Settings troubleshooting is an on-demand, cancellable diagnostic child rather
than a readiness gate for normal use. Factory/link compatibility checks do not
start screen capture or physical playback. A signalling handshake and a STUN
response do not establish ICE connectivity to a particular friend. Historical
log findings are separate from current checks and carry their originating build
and record timestamp; no raw candidate, address, token or identity is copied.

For client chrome changes, also run `website/capture/test-chrome.py` against a
prepared disposable capture fixture (see `website/capture/README.md`). This
Windows desktop check uses real mouse input and measures window movement:
`HTCAPTION` alone still passed when the 1.0.1 focus handler blocked dragging.
`website/capture/test-friend-controls.py` uses native mouse/keyboard input and
checks friend-menu focus, dismissal and saved per-friend mute changes. GPUI
already dispatches Enter and Space through its click handlers.

Run from a PowerShell prompt at the repository root:

```powershell
. .\dev.ps1

# Target the package changed during development.
cargo test --locked -p orange

# Full local source gates.
cargo test --locked --workspace --all-features
cargo clippy --locked --workspace --all-targets --all-features -- -D warnings
cargo fmt --all -- --check
cargo build --locked --release --workspace --all-features

# Hardware A/V acceptance: quiet audio markers captured from Windows loopback,
# D3D presentation, 60/120 fps, and two WebRTC peers including high-bitrate H.265.
cargo test --locked -p orange delayed_audio_is_audible -- --ignored --nocapture --test-threads=1
cargo test --locked -p orange webrtc_audio_is_audible -- --ignored --nocapture --test-threads=1

# Viewer delay given back after a stall (a quiet 40 second tone), and capture at the
# requested rate (needs a display above 120 Hz and Windows 11 24H2).
cargo test --locked -p orange delay_from_a_stall -- --ignored --nocapture --test-threads=1
cargo test --locked -p orange capture_reaches_the_requested_rate -- --ignored --nocapture --test-threads=1

# Overlay acceptance: screen-captured D3D11 hover pixels and native hit testing
# with non-square source pixels, letterboxing and 100-200% overlay scaling.
cargo test --locked -p orange displayed_close_button -- --ignored --nocapture --test-threads=1

# Builds and validates the per-user installer; requires Inno Setup 6.
.\package.ps1
```

The fast subset of the source gates runs automatically on `git push` once
`git config core.hooksPath packaging/hooks` is set. See
`packaging/hooks/pre-push.ps1` for what it covers and what it deliberately
leaves to the full matrix above. `.github/workflows/ci.yml` runs the same
subset on GitHub so the gate holds whether or not that hook is installed.
`.github/workflows/windows.yml` runs the whole workspace suite on pull requests,
covering the crates that need GStreamer and Win32.

Direct PowerShell contract tests do not publish or deploy:

```powershell
.\deploy\test-azure-script.ps1
.\deploy\test-website-script.ps1
.\packaging\windows\test-build-environment.ps1
.\packaging\windows\test-installer.ps1
.\packaging\windows\test-package-provenance.ps1
.\packaging\windows\test-beta-publish.ps1
.\packaging\windows\test-ship.ps1
```

External gates are installed interactive media acceptance on required GPU
vendors, direct two-machine WAN, deployment, publication, and signing.
`deploy/azure.ps1` uses a cloud source build, so local Docker availability is
not a source-level result.

## Deployment Model And Boundaries

- The public landing page is plain HTML/CSS/JavaScript in the existing release storage account's `$web` container. `deploy/website.ps1` uploads twenty-one allowlisted assets, including self-hosted identity fonts and native gaming/friend-flow captures with demo data, and adds an origin-scoped Blob CORS rule. The browser resolves the latest download from the live beta manifest. Each site deploy also snapshots that manifest's public Azure installer into the HTML for failed checks or disabled JavaScript; the Azure copy is the one the app updates from, so the site does not depend on GitHub. Normal browser downloads follow app releases automatically; redeploying refreshes the fallback snapshot. Hosting has no fixed compute charge, with storage, operations and bandwidth metered.
- Azure is deliberately pinned to one always-on replica in `deploy/azure.ps1`.
- Sessions are durable in Azure Table Storage, so a deploy no longer signs users out. Memory is a read-through cache in front of it; the store is consulted only on a miss. Login and durable restoration share the same 4,096-entry eviction policy; replacing a cached token neither evicts another entry nor renews its original expiration.
- Rooms and pending OAuth attempts are still in memory. A revision switch, deploy, or restart interrupts every active room. There is no horizontal-scaling claim: rooms are per-process, so two replicas behind one ingress could put host and viewer on different instances.
- Unreachable session storage degrades rather than fails: a failed lookup leaves a WebSocket peer anonymous and answers HTTP requests with 503, never as proof that a session is absent, and a login that cannot be persisted still succeeds for the life of the process.
- The process accepts at most 512 concurrent WebSocket connections and each room accepts at most 16 viewers.
- Each peer has a 64-message outbound queue. Inbound signalling permits 256 text messages per 10-second fixed window; WebSocket messages and frames cap at 64 KiB. The relay pings every 25 seconds and drops a peer after 80 seconds without any frame, so a host that vanished stops being listed.
- Only SDP and ICE are routed between peers. Every other message type is the relay's own and is ignored when a peer sends it.
- Auth memory is bounded to 1,024 pending attempts and 4,096 cached sessions, with 10-minute pending and 30-day session lifetimes. The session bound is a cache limit, not a user limit: eviction drops the memory copy and the row survives.
- Presence uses bounded HTTP long-polls independently of the 512 streaming WebSocket permits. Up to 512 presence waits may be idle; the 32 social I/O permits still bound authentication and relationship reads. Updated clients renew a completed wait immediately, with 15-second retry/legacy fallback. Discovery latency includes the 250 ms room check, HTTP/storage latency and the client's 500 ms UI tick.
- Direct ICE and public Google STUN are configured, the latter also for the viewer's connection checks (`network_trouble.rs`); no TURN configuration exists, so TURN-required networks are unsupported.
- HTTPS host restrictions constrain download origin and the manifest SHA-256 detects corruption, but neither authenticates the publisher if the origin or manifest is compromised. Production promotion remains blocked on a trusted Authenticode certificate.
