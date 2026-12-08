# Ashcord Status / Verification

## Current milestone: Step A complete, Step B (text) in progress

Native desktop client on Rust + `iced` (no Electron/WebView), organized as a
workspace with strict layers:

- `crates/ashcord-core` — settings, app paths, theme model/loader, Discord client seam/events.
- `crates/ashcord-media` — cpal capture engine + RNNoise (`nnnoiseless`) DSP, gate, VAD, level meter, mic-test loopback.
- `crates/ashcord-plugins` — manifest/permissions/scan/enable-disable/reload/logs + capability checks.
- `crates/ashcord-ui` — iced UI (Discord-like shell + settings screens).
- `apps/ashcord-desktop` — desktop entrypoint.

### What the UI currently has (mock data, step A)

- Discord-style layout ported from `ref.html`: top app bar (ASHCORD logo, Chat /
  Sound / Plugins tabs, Gateway status, Friends), 64px server rail, 232px
  channel sidebar, compact chat header, rounded composer, 20px feed padding,
  `ref.html` neutral-dark palette with amber accent, member list and bottom user
  panel (mute/deafen/settings).
- Mock guilds/channels/messages used only to exercise layout; sending a draft
  appends a local message.
- Voice/Noise settings: RNNoise on/off, strength, gate threshold, VAD threshold,
  mic test (loopback), live RMS/peak/VAD meters and gate state.
- Appearance: theme picker (JSON/TOML), density, hide Nitro ads, hide gift button,
  automatic theme hot-reload via directory mtime polling + manual reload.
- Plugins: scan, enable/disable, reload, per-plugin logs/errors, permissions shown.
- Account: local Discord token paste/save/clear, a "Connect" button that starts
  the real REST connection when a token exists, and an **email/password login form**
  (password masked, used once for the request, never persisted) with MFA-code
  field and fallback token option.
- Step B (text, partial): `crates/ashcord-core/src/rest.rs` implements a Discord
  REST v10 client + background worker for `users/@me/guilds`,
  `guilds/{id}/channels`, `channels/{id}/messages`, message send, file upload
  (multipart), guild members, relationships (friends), and DM channels
  (`users/@me/channels` + `POST users/@me/channels`). After a token is
  saved/logged in the UI switches from mock data to real servers, channels,
  message history, sending, members, friends, and DMs.
- Step B (Gateway, partial): `crates/ashcord-core/src/gateway.rs` is a minimal
  Gateway worker (identify, heartbeat, READY, `MESSAGE_CREATE`,
  `VOICE_STATE_UPDATE`, `VOICE_SERVER_UPDATE`). It powers live chat updates and
  the voice *signaling* (join/leave) path.
- DMs/friends UI: the DM view lists DM channels and friends; clicking a friend
  opens/creates a DM and loads history; messages/files send to the selected DM.
- Photos/files: attachments are parsed (`DiscordAttachment`) and image
  attachments render inline after background download into `cache/images`;
  avatars/guild icons render in the rail, sidebars, member list, and messages.
- Voice (partial): clicking a voice channel joins/leaves and sends a real
  Discord `VOICE_STATE_UPDATE` over the Gateway, while local mic capture/noise
  suppression runs. Audio media transport (voice ws + UDP/RTP/Opus) is not
  implemented yet, so remote participants are not audible.
- Theme asset: `assets/themes/ashcord-dark.json`.

### What is intentionally not implemented yet (step B+)

1. Real Discord Gateway resume/reconnect, and full event coverage (presence,
   typing, read state). Basic identify + READY + MESSAGE_CREATE is implemented.
2. Real Discord voice **media** transport (voice websocket keying + UDP/RTP/Opus
   encode/decode/mix). Only signaling (`VOICE_STATE_UPDATE`) and local mic
   capture/loopback/meter exist.
3. Plugin runtime execution (WASM/native sandbox with host functions); currently
   declarative manifests plus manager lifecycle.
4. Device picker for input/output; engine uses system default devices.
5. Secure token storage (OS keychain) and OAuth2 login flow.
6. Applying theme tokens to every iced style (tokens are loaded/selectable; the
   palette is still mostly built-in).

## Verification (actual commands)

Run from `D:\ashcord`:

- `cargo check --workspace --message-format=short` — PASS
- `cargo clippy --workspace --message-format=short -- -D warnings` — PASS
- `cargo test --workspace --message-format=short` — PASS
  - `ashcord-core`: 7 passed (settings round-trip, theme validation, token presence, REST token/channel classification)
  - `ashcord-media`: 5 passed (gate closes on silence, denoise frame, bypass, chunking, engine spawn/stop)
  - `ashcord-plugins`: 3 passed (capability check, contribution registration, scan/enable)
- `cargo build -p ashcord-desktop --message-format=short` — PASS
- Smoke run: `target\debug\ashcord-desktop.exe` starts and stays running
  (verified via `Start-Process`, process alive after 3s, then stopped).

Binary: `D:\ashcord\target\debug\ashcord-desktop.exe`.

## Discord token / login note (for step B)

The token is a **Discord user account token** (not a bot token, not an app
client secret). It can be obtained either by the in-app email/password login or
pasted manually in the Account screen. It is stored in Ashcord's local settings
file. Treat it like a password: do not share it, and revoke/change it if exposed.

Password login caveats: Discord may answer with an MFA requirement (handled:
ticket + 2FA code field) or a captcha/anti-abuse challenge (not handled; the UI
reports it and suggests using the token fallback). Discord may also reject
logins that lack the usual web client fingerprint (`X-Super-Properties`), so
password login is best-effort in this MVP. Production builds should use OAuth2
and the OS keychain instead of plain settings.
