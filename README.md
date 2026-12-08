<p align="center">
  <img src="assets/logo.png" width="88" alt="orange">
</p>

<h1 align="center">orange</h1>

<p align="center">
  Low-overhead Windows game and window streaming for friends, with direct
  peer-to-peer media and a small signalling relay.
</p>

## Status

Eleven core product milestones are implemented:

| # | Milestone | State |
| --- | --- | --- |
| 1 | Window enumeration, D3D11 capture, hardware encoding | done |
| 2 | WebRTC transport without a production-path re-encode | done |
| 3 | Signalling relay with separate host/watch processes | done |
| 4 | Multiple viewers sharing one host encode | done |
| 5 | Single-replica Azure relay deployment | done |
| 6 | Native borderless viewer window with embedded video | done |
| 7 | Window process-tree audio and whole-screen system audio | done |
| 8 | GPU-composited viewer controls | done |
| 9 | Optional Discord identity | done |
| 10 | Client UI, installer, beta update checks and SHA-256 download verification | done |
| 11 | Friends list with live presence, replacing per-stream code pasting | done |

Autostart is not implemented. Current local installed acceptance covers H.265
streaming checks, preview, and file output. Direct two-machine WAN remains an
external acceptance gate. Networks that require TURN are currently unsupported.

## Architecture

See [ARCHITECTURE.md](ARCHITECTURE.md) for process boundaries, crate and source
maps, media flows, teardown rules, compatibility contracts, limits, and the
authoritative validation commands.

## Troubleshooting

Open **Settings > System > Troubleshooting > Troubleshoot** if sharing or
watching is not working. Each item has a short explanation: green means the
check passed; red means it needs attention or could not finish. Try a stream
with a friend to check picture and sound.

Orange checks its connection options and Windows connection settings as well
as basic server access. **Last connection** shows the outcome of the most recent
recorded stream separately from those checks. If a repairable Windows setting
is found, choose **Fix connection** and approve Windows' permission prompt.
Orange checks the settings again afterward; try your stream to confirm it works.

When an initial direct connection fails, Orange automatically tries one fresh
connection before showing a troubleshooting message.

Choose **Send report** to send the detailed results and recent Orange logs to
our team. You need to be signed in. Nothing is uploaded automatically, and the
app confirms when the report has been sent. If sending is unavailable, use
**Copy report** to share the details another way.

For a command-line report, run `orange troubleshoot --server <WebSocket URL>`.
The report omits raw addresses, room codes, account identities and tokens.

If RivaTuner Statistics Server (RTSS) shows its FPS or hardware counters over
the Orange player, add `%LOCALAPPDATA%\Programs\orange\orange.exe` in RTSS and
set **Application detection level** to **None** for that profile. Reopen the
stream so RTSS applies the change to the new player window. Use the same
setting for `orange-tray.exe` if the counters also appear in the Orange app.

## Identity And Access

Discord identity is optional in the signalling protocol and CLI. It adds names
and avatars and authorizes support report uploads; anonymous peers can still
host and watch when the relay is not configured for Discord.

```text
client -> browser -> Discord consent
                     |
                     v
             relay /auth/callback       client_secret stays on relay
                     |
                     v
               session token
                     ^
                     |
client polls /auth/poll?state=...          no local callback port
```

```powershell
orange login
orange logout
```

The desktop receives an Orange session token, never the Discord client secret.
The browser callback lands on the relay because Discord redirect URIs must match
exactly; the desktop polls with the generated state value.

Identity is not authorization to a room. The room code is the access credential:
anyone who has it can attempt to join and can share it with someone else.

Identity does decide **discovery**. A host tells the relay which Discord ids may
see it go live, drawn from the friend list on its own machine, and those people
are handed the code without being told it. That replaces pasting a code for
every stream with pasting one invite per friend, once. Someone not on the list
is told the host is offline, which is deliberately the same answer as a host who
genuinely is not streaming.

To add friends without streaming, use **Copy my friend code** on Home. Your
friend copies it, clicks **Add friend**, and sends a request. Open **Requests**
to accept or decline; acceptance adds both accounts automatically. Sent
requests show Pending and can be cancelled. Personal codes are separate from
stream join codes. You can also send requests to people you meet while hosting
or watching, even after closing that stream.

Friendships and requests persist in the existing Azure Table Storage account,
so requests can be accepted after either person returns online. The client
checks for changes every 15 seconds; accepted friends can discover streams
that are already running. Removing a friend updates both lists and revokes
automatic discovery. Existing local-only friends become suggestions to send
requests. Local caches are separated by Discord account.

Friend stream status updates through a waiting presence request as soon as the
relay detects a change. A short sound plays when a friend starts streaming;
open that friend's **…** menu and choose **Mute stream alerts** to silence it.
Mutes are remembered for your account on this device. Use the Home friends
panel's disclosure control to fold away the add-friend tools; the friend list
and **Requests** remain accessible, and Orange remembers your choice.

Existing valid Discord logins continue working after this update. Expired or
rejected sessions automatically return to sign-in; network and Azure storage
failures show a retryable error instead. Signing out closes that account's
active streams and viewer windows.

Relay OAuth sessions are stored in Azure Table Storage, so a restart, deploy or
revision switch no longer signs users out. Rooms are still in memory and are
still interrupted, because a room belongs to a connection either way.

### Relay OAuth configuration

```powershell
az containerapp secret set --name orange-relay --resource-group orange-rg `
  --secrets discord-secret=<SECRET>

az containerapp update --name orange-relay --resource-group orange-rg `
  --set-env-vars DISCORD_CLIENT_ID=<ID> `
                 DISCORD_CLIENT_SECRET=secretref:discord-secret `
                 DISCORD_REDIRECT_URI=https://<fqdn>/auth/callback
```

Without this configuration, anonymous signalling remains available and
`/auth/start` returns a readable service-unavailable response.

## Media Path

The client production policy prefers zero-copy H.265. It first tries Windows
Media Foundation, then NVIDIA, and falls back to a compatible zero-copy H.264
encoder when neither H.265 encoder can accept D3D11 textures:

```text
d3d11screencapturesrc -> d3d11convert -> one selected branch:
  -> mfh265enc (preferred) ------> h265parse -> rtph265pay
  -> nvd3d11h265enc (fallback) --> h265parse -> rtph265pay
  -> mfh264enc (fallback) --------> h264parse -> rtph264pay
  -> nvd3d11h264enc (fallback) ---> h264parse -> rtph264pay
  -> webrtcbin ===== peer to peer ===== webrtcbin
  -> matching RTP depayloader -> parser -> D3D11 decoder
  -> overlaycomposition -> d3d11videosink
```

The host captures and hardware-encodes once. A tee creates an RTP/WebRTC branch
per viewer, so GPU encode cost stays largely flat while host upload bandwidth
grows once per viewer. `webrtcbin` accepts encoded RTP; `webrtcsink` would own
an encoder and require raw video, causing another encode.

D3D11 frames stay GPU-resident through capture, conversion, and the hardware
encoder. CPU conversion elements such as `videoconvert` or `videoscale` in that
production chain would change its performance profile.

The CLI default remains explicit Media Foundation H.265. `--codec auto` uses
the client policy; explicit `h265`, `h264`, and `av1` choices never fall back to a
different factory or codec.

### Audio scope

For a window, `wasapi2src` includes only the owning process tree, excluding
voice chat, music, notifications, and other applications:

```text
wasapi2src loopback=true loopback-mode=include-process-tree \
  loopback-target-pid=<game> -> opusenc -> rtpopuspay
```

Whole-screen sharing includes system output audio, except orange's own process
tree: the client plays short cues when a viewer arrives or leaves, and those are
for the person hosting rather than for the people watching them. Pass
`--no-audio` to disable audio. Failure while constructing optional audio
disables it and leaves video running; a later audio error in the shared host
pipeline can end the session.

### Sound

Streaming happens while you are looking at the game, so a viewer arriving, or
the stream you are watching ending, is invisible unless the client is in front of
you. Every sound is the same deep wooden "thock", synthesised in
`crates/orange-client/src/sound/synth.rs` rather than shipped as audio files,
played at different pitches of D major pentatonic so any two cues agree.

Pitch direction and note count carry the meaning: rising means arriving or
starting, falling means leaving or ending, and the more notes the more it
matters. Your own stream starting and ending are the same three notes forward
and backward; a viewer arriving is a single step; a friend going live is a
wider leap; a friend request is a knock-knock; a failure is two low, slow knocks.

The window is mostly quiet. Changing screens, choosing an option, opening a
menu and confirming something invisible (copying a code, sending a request)
each get one or two quieter knocks; hovering makes no sound. Settings ->
Audio haptics turns those off; stream cues always play.

### Historical diagnostic measurement

An earlier AV1/NVIDIA RTX 4080 SUPER diagnostic run captured a live UE5 game at
3840x2160 60 fps and about 29 Mbps. It measured about 1.03 CPU-seconds over
11.5 seconds wall time (roughly 9% of one core) with no in-game FPS loss
observed in that run. This is historical characterization, not the active codec
or a cross-vendor performance guarantee.

## Install

Download the latest Windows beta from the [Orange website](https://orangealpha0d8d5893e69a3.z15.web.core.windows.net/).
Website source and deployment instructions live in [website/README.md](website/README.md).

The beta uses a one-click per-user installer. Open
`orange-setup-<version>.exe`; it installs Orange under
`%LOCALAPPDATA%\Programs\orange`, creates a Start menu shortcut, and opens the
app. Rust, Visual Studio, and the source tree are not required on the receiving
machine.

Setup never reaches the network. Earlier builds downloaded the official
GStreamer runtime during install, which is a 504 MB file from a host with no CDN
behind it, so a first install could take several minutes or fail outright.
Orange loads about 38 MB of that runtime, and `package.ps1` now stages exactly
that slice into the installer: it asks GStreamer which plugin provides each
element the pipelines need, walks the import tables to collect their dependent
DLLs, and refuses to build unless every element resolves from the staged tree
alone. The result installs offline from a single 17 MB file.

Installed beta builds check the public update channel at startup and every six
hours. `Update now` downloads from the fixed release host, enforces size and
manifest rules, verifies SHA-256, hands off to `orange-updater.exe`, closes the
client and media children, applies the installer silently, and reopens the client.
Failed checks and downloads do not stop streaming.

The installer is not yet Authenticode-signed. HTTPS host restrictions constrain
the download origin and the manifest SHA-256 detects corruption, but neither
authenticates the publisher if the origin or manifest is compromised. Public
production promotion remains blocked on a trusted Authenticode certificate.

Build the installer with:

```powershell
.\package.ps1
```

The output is `dist\orange-setup-<version>.exe`. The current target is 64-bit
Windows 10/11.

### Releasing

Ship a new release with one command. It bumps the version, runs the full test
suite, commits, pushes, builds the installer, and publishes:

```powershell
.\ship.ps1 -Notes "Fixes audio dropping out when the game loses focus."
.\ship.ps1 -Minor -Notes "Adds a settings screen."
```

Everything that can fail cheaply runs first, so a failure never leaves you with
a committed-and-pushed version bump to unwind. `-Notes` is required: users see
that text in the update banner.

Versions are plain `MAJOR.MINOR.PATCH`. There is no `-beta` suffix, because the
leading `0` already means "unstable" in semver and the update manifest carries
`"channel": "beta"` separately. `.\ship.ps1` bumps the patch by default, since
most releases are fixes; `-Minor` is for a release that adds something, and
`-Major` is how `1.0.0` arrives once Orange is production ready. `-Version` sets
the number outright for anything those cannot express.

If the publish itself fails partway, do **not** re-run `ship.ps1` — it would
bump the version again. Re-run the publisher directly instead; it is idempotent
and converges on the same commit:

```powershell
.\publish-beta.ps1 -Publish -Notes "<same notes>"
```

### Automated release

Pushing a version tag runs the same publish in CI (`.github/workflows/release.yml`):
it checks the tag against `Cargo.toml`, runs the contract tests and the full
suite, builds the installer, links it in a prerelease, and — when the repo has
the `AZURE_STORAGE_KEY` secret — uploads the installer and the update manifest
to the beta channel. Without the secret the run still produces the installer
and the GitHub release.

```powershell
# Cargo.toml already bumped, committed and pushed on main, then:
git tag -a v1.0.10 -m "One line users see in the update banner."
git push origin v1.0.10
```

The tag message is the release notes: at most 500 bytes, no line breaks. Tags
and installers are immutable — a bad release is fixed by a newer tag, never by
moving one. Releases stay prereleases; marking a `Latest` is an owner decision.

Build an installer locally without publishing anything:

```powershell
.\package.ps1
```

Installers are immutable. A published version can never be replaced, only
superseded, and clients ignore any manifest version older than the one they are
running — so a bad release is fixed by publishing a newer one, not by rolling
the manifest back.

### Diagnostics

Every session writes structured JSONL counters and timings to
`%LOCALAPPDATA%\orange\diagnostics`. Nothing is uploaded. When someone reports a
problem, ask them for those files: **Settings → Diagnostics → Open folder**.

Records contain counters, timings, and build identifiers — not media, tokens,
room codes, SDP, ICE, or window titles.

## Build

```powershell
winget install gstreamerproject.gstreamer Rustlang.Rustup pkgconf.pkgconf
winget install Microsoft.VisualStudio.2022.BuildTools --override "--quiet --wait --add Microsoft.VisualStudio.Workload.VCTools"

. .\dev.ps1
cargo build --locked
```

Install the pre-push hook once. It runs formatting, Clippy, and the media-free
crate tests in about fifteen seconds; bypass it with `git push --no-verify`:

```powershell
git config core.hooksPath packaging/hooks
```

Run the complete validation matrix from [ARCHITECTURE.md#validation](ARCHITECTURE.md#validation).

## Usage

```powershell
orange list
orange list --json

# Capture and encode only; H.265 and bitrate selection are automatic.
orange record --hwnd 395876 --scale 2560x1440 --seconds 8 --out test.mkv

# Capture, WebRTC transport, decode, and local render.
orange loopback --hwnd 395876 --scale 1280x720 --show

# Local relay and two peer processes.
orange serve
orange host --hwnd 395876 --scale 1920x1080
# Share this code: BC2-VH3
orange watch --code BC2-VH3

# Let named Discord ids discover the stream through /presence instead.
orange host --hwnd 395876 --visible-to 182991943402389505,441122334455667788
```

Point host and watch at another relay with `--server ws://host:9000/ws` or set
`ORANGE_SERVER`. `record` isolates capture/encode; `loopback` adds the media
transport without the network relay.

The CLI defaults to H.265 and derives a measured video bitrate ceiling from the
encoded resolution and frame rate. The anchor is 18 Mbps at 1080p60; pixel
growth is sublinear, frame-rate growth is linear, values are rounded to 500
kbps, and the automatic ceiling is capped at 80 Mbps. `--bitrate` remains
available as an advanced override.

## Relay Limits And Deployment

The relay forwards signalling only. SDP and ICE pass through it; media remains
peer to peer. The process is deliberately bounded to 512 concurrent WebSocket
connections and 16 viewers per room. Each peer has a 64-message outbound queue;
inbound signalling permits 256 text messages per 10 seconds, and each WebSocket
message is capped at 64 KiB.

Host upload remains the practical media limit because every viewer receives a
separate peer-to-peer stream:

| 1080p rate | Per viewer | 2 viewers | 4 viewers | 8 viewers |
| --- | ---: | ---: | ---: | ---: |
| 30 fps | 9 Mbps | 18 Mbps | 36 Mbps | 72 Mbps |
| 60 fps | 18 Mbps | 36 Mbps | 72 Mbps | 144 Mbps |
| 120 fps | 36 Mbps | 72 Mbps | 144 Mbps | 288 Mbps |

Rooms and auth sessions are process-local memory. `deploy/azure.ps1` therefore
pins `min-replicas = max-replicas = 1`. Deploying or restarting that one replica
drops active rooms and signs users out. Horizontal scaling would require shared
room and auth state; Orange makes no current multi-replica claim.

Public STUN (`stun.l.google.com:19302`) is configured for address discovery.
There is no TURN configuration. Peers must establish a direct ICE path; networks
that require TURN are currently unsupported.

Deploy the relay with a cloud source build:

```powershell
az login
.\deploy\azure.ps1
```

The script uses `az containerapp up --source .`; local Docker availability is
not evidence for or against the source or deployment design.

The optional daily usage report setup is documented in
[docs/operations/daily-usage-report.md](docs/operations/daily-usage-report.md).
It reports authenticated-account and Azure storage activity, while identifying
the anonymous download and stream-usage measurements the current deployment
does not collect.

## Gotchas

- Backslashes are escapes in GStreamer parse strings. File sinks are created
  programmatically, and preview paths are normalized.
- Windows Graphics Capture can stop producing frames when a window is idle or
  minimized. Timed diagnostics and late-join redraw requests account for this.
- Capture framerate caps belong directly after `d3d11screencapturesrc` because
  `d3d11convert` does not perform framerate conversion.
- Pipelines must reach `Null` before their native playback HWND owner drops.

## License

MIT — see [LICENSE](LICENSE). GPUI is Apache-2.0.

The installer redistributes part of the GStreamer runtime, dynamically linked
and unmodified: LGPL-2.1-or-later for GStreamer itself and most plugins,
MPL-2.0 for the AV1 RTP payloader from `gst-plugins-rs`, BSD-2-Clause for
`dav1d`, Apache-2.0 for OpenSSL. Upstream's licence texts ship alongside the
binaries in `gstreamer\share\licenses`, and sources are at
<https://gitlab.freedesktop.org/gstreamer/gstreamer>.
