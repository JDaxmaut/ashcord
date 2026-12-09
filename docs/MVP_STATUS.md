# Ashcord Status / Verification

## Current milestone: real Discord shell, real messages, and real voice

Native desktop client on Rust + `iced` (no Electron/WebView), organized as a
workspace with strict layers:

- `crates/ashcord-core` — settings, app paths, theme model/loader, Discord REST + Gateway workers.
- `crates/ashcord-media` — cpal capture engine + RNNoise (`nnnoiseless`) DSP, gate, VAD, level meter, mic-test loopback, and the call-playback stream.
- `crates/ashcord-plugins` — manifest/permissions/scan/enable-disable/reload/logs + capability checks.
- `crates/ashcord-ui` — iced UI (Discord-like shell + settings screens) and the Songbird-based voice runtime.
- `apps/ashcord-desktop` — desktop entrypoint.

### Real data only

The app ships no demo guilds, channels, friends, or messages. Every list is
populated from the logged-in Discord account:

- REST: guilds, channels, message history/send/edit/delete/attachments,
  relationships, accept/remove friend, DM channels (list/create), typing, and
  file upload.
- Gateway: READY + RESUME, reconnect with backoff, MESSAGE_CREATE/UPDATE/DELETE,
  TYPING_START, CHANNEL_CREATE/UPDATE/DELETE, PRESENCE_UPDATE, GUILD_CREATE
  member/role snapshots + initial voice states, GUILD_MEMBERS_CHUNK (op 8),
  VOICE_STATE_UPDATE, VOICE_SERVER_UPDATE, and direct-message call signaling
  (op 13).
- Friends page mirrors Discord: nav (Friends/Pending/Blocked), DM list, tabs
  (Friends/Online/All/Add Friend), search, `ONLINE — N` / `OFFLINE — N` sections,
  per-row message/accept/ignore/cancel/remove actions, and a real Add Friend form.
- Chat: markdown rendering (links/bold/code), local-time timestamps, day
  separators, consecutive-message grouping, Discord mention/emoji preprocessing,
  inline image attachments sized from Discord metadata with a disk cache,
  file cards with sizes, and edit/delete actions on your own messages.
- Member list comes from GuildSnapshot/MemberChunk plus the guild role list;
  the right sidebar groups real members by presence and shows top role
  name/colour.
- Voice/calls: clicking a guild voice channel joins the real voice channel via
  Songbird (voice websocket + UDP/RTP + Opus, including Discord DAVE E2EE). The
  processed 48 kHz microphone stream is sent to the call, remote voices are
  decoded and mixed into a dedicated playback stream, and joining/leaving is
  signalled through the app's own gateway (op 4). Starting a DM call sends
  `CALL_CONNECT` (op 13) and then runs the same Songbird media path, with the
  DM channel id acting as the voice server id, so private calls carry real
  audio too. Incoming private calls are parsed from `CALL_CREATE` /
  `CALL_UPDATE` / `CALL_DELETE`: a ringing call shows an Accept/Decline prompt,
  accepting joins the same media path, declining posts `call/stop-ringing`, and
  a deleted call tears the local call down. The call surface shows every
  participant reported by the Gateway,
  mute/deafen/stream flags, a live call timer, and a speaking indicator driven
  by the local mic level. The user panel shows the connected call (channel,
  duration, camera/share/activity/soundboard buttons) above the
  avatar/mute/deafen/settings row.
- Voice settings: independent input/output device pickers, input/output gain,
  RNNoise suppression strength, noise gate, VAD threshold, device sample-rate
  reporting, mic loopback test, and a live level meter. Gain and DSP settings
  apply live to both the mic-test monitor (post-DSP, so suppression and gate
  changes are audible) and the transmitted call audio.
- Mute/deafen changes are pushed back to Discord (and to the voice transport) so
  other clients see them and the mic stream is actually muted.
- Clipboard: Ctrl+V in the composer pastes clipboard images (DIB/BMP) as PNG
  attachments and pasted files (Explorer file lists) as uploads; text-only
  clipboards are left to the text field.
- Themes: the selected palette is applied to the app palette and to stock iced
  widgets through a derived theme, not only to the settings screen.

### What is intentionally not implemented yet

1. Plugin runtime execution (WASM/native sandbox with host functions); currently
   declarative manifests plus manager lifecycle.
2. Media transport for camera/screen share (buttons currently toggle state only).
3. OAuth2 login flow (token storage already uses the OS credential vault).
4. Per-server custom emoji are shown by name (`:name:`) because the bundled iced
   font has no emoji glyphs yet.

## Verification (actual commands)

Run from `D:\ashcord`:

- `cargo check --workspace --message-format=short` — PASS
- `cargo clippy --workspace --message-format=short -- -D warnings` — PASS
- `cargo test --workspace --message-format=short` — PASS
  - `ashcord-core`: 14 passed (settings round-trip, token never serialized, secret-vault round trip, theme validation/hex parse, token presence, REST token/channel classification/order, gateway backoff/resume/name resolution)
  - `ashcord-media`: 6 passed (gate close on silence, denoise frame, bypass, chunking, exact-length streaming, engine spawn/stop)
  - `ashcord-plugins`: 3 passed (capability check, contribution registration, scan/enable)
  - `ashcord-ui`: 5 passed (file sizes, timestamp/day parsing, Discord syntax preprocessing, Songbird `Call` construction inside a Tokio runtime)
- `cargo build -p ashcord-desktop --message-format=short` — PASS
- Voice media smoke test with a real account: a headless probe sent op 4,
  received its own `VOICE_STATE_UPDATE` + `VOICE_SERVER_UPDATE`, completed the
  DAVE E2EE handshake, and reported `VOICE CONNECTED (media active)` against a
  live guild voice channel.
- GUI smoke test with a real Discord account: Gateway reached READY, guilds and
  channels loaded, friend list and DMs loaded, DM history rendered with day
  separators and markdown links, guild member list loaded with presence, inline
  attachment images rendered from cache, and joining/leaving a guild voice
  channel showed/cleared the call surface and the connected-call panel.

Binary: `D:\ashcord\target\debug\ashcord-desktop.exe`.

## Discord token / login note

The token is a **Discord user account token** (not a bot token, not an app
client secret). It can be obtained either by the in-app email/password login or
pasted manually in the Account screen (input is masked). **Warning:** Discord's
Terms of Service prohibit self-botting with user tokens; accounts used this way
can be banned. Production use must go through OAuth2 or a bot account.
It is stored in the **Windows Credential Manager** (per-user, DPAPI-encrypted)
under `dev.ashcord.Ashcord/discord-token`, not in `settings.json`: the token
field is skipped when the settings file is written, and a legacy plaintext token
is migrated into the vault and stripped from the file on the next launch. Treat
it like a password: do not share it, and revoke/change it if exposed.

Password login caveats: Discord may answer with an MFA requirement (handled:
ticket + 2FA code field) or a captcha/anti-abuse challenge (not handled; the UI
reports it and suggests using the token fallback). Discord may also reject
logins that lack the usual web client fingerprint (`X-Super-Properties`), so
password login is best-effort in this MVP. Production builds should still add
OAuth2.

The password itself is used only for the login request and is never written to
settings or disk.
