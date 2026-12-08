# Ashcord Status / Verification

## Current milestone: real Discord shell + real voice signaling/calls (media transport pending)

Native desktop client on Rust + `iced` (no Electron/WebView), organized as a
workspace with strict layers:

- `crates/ashcord-core` — settings, app paths, theme model/loader, Discord REST + Gateway workers.
- `crates/ashcord-media` — cpal capture engine + RNNoise (`nnnoiseless`) DSP, gate, VAD, level meter, mic-test loopback.
- `crates/ashcord-plugins` — manifest/permissions/scan/enable-disable/reload/logs + capability checks.
- `crates/ashcord-ui` — iced UI (Discord-like shell + settings screens).
- `apps/ashcord-desktop` — desktop entrypoint.

### Real data only

The app ships no demo guilds, channels, friends, or messages. Every list is
populated from the logged-in Discord account:

- REST: guilds, channels, message history/send/attachments, relationships,
  accept/remove friend, DM channels (list/create), and file upload.
- Gateway: READY, MESSAGE_CREATE, PRESENCE_UPDATE, GUILD_CREATE member/role
  snapshots + initial voice states, GUILD_MEMBERS_CHUNK (op 8), VOICE_STATE_UPDATE,
  VOICE_SERVER_UPDATE, and direct-message call signaling (op 13).
- Friends page mirrors Discord: nav (Friends/Pending/Blocked), DM list, tabs
  (Friends/Online/All/Add Friend), search, `ONLINE — N` / `OFFLINE — N` sections,
  per-row message/accept/ignore/cancel/remove actions, and a real Add Friend form.
- Member list comes from GuildSnapshot/MemberChunk; right sidebar shows real
  members, roles, and presence.
- Voice/calls: clicking a guild voice channel joins via `VOICE_STATE_UPDATE`;
  starting a DM call sends `CALL_CONNECT` (op 13). The call surface shows every
  participant reported by the Gateway, mute/deafen/stream flags, a live call
  timer, and a speaking indicator driven by the local mic level. The user panel
  shows the connected call (channel, duration, camera/share/activity/soundboard
  buttons) above the avatar/mute/deafen/settings row.
- Mute/deafen changes are pushed back to Discord so other clients see them.
- Mic test loopback is sample-rate matched to the capture device, prebuffered to
  avoid underruns, and uses the raw (not frame-gated) signal, so you no longer
  hear yourself pitch-shifted or choppy.

### What is intentionally not implemented yet

1. Real Discord Gateway resume/reconnect and full event coverage (typing, read
   state). Basic identify + READY + live events are implemented.
2. Real Discord voice **media** transport (voice websocket keying + UDP/RTP/Opus
   encode/decode/mix). Signaling, local capture, metering and the call UI exist,
   and remote participants are listed, but their audio is not received yet.
3. Plugin runtime execution (WASM/native sandbox with host functions); currently
   declarative manifests plus manager lifecycle.
4. Media transport for camera/screen share (buttons currently toggle state only).
5. Secure token storage (OS keychain) and OAuth2 login flow.
6. Applying theme tokens to every iced style (tokens are loaded/selectable; the
   palette is still mostly built-in).

## Verification (actual commands)

Run from `D:\ashcord`:

- `cargo check --workspace --message-format=short` — PASS
- `cargo clippy --workspace --message-format=short -- -D warnings` — PASS
- `cargo test --workspace --message-format=short` — PASS
  - `ashcord-core`: 7 passed (settings round-trip, theme validation, token presence, REST token/channel classification)
  - `ashcord-media`: 6 passed (gate closes on silence, denoise frame, bypass, chunking, exact-length streaming, engine spawn/stop)
  - `ashcord-plugins`: 3 passed (capability check, contribution registration, scan/enable)
- `cargo build -p ashcord-desktop --message-format=short` — PASS
- Smoke run: `target\debug\ashcord-desktop.exe` starts and stays running
  (verified via `Start-Process`, process alive after 8s, then stopped).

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
