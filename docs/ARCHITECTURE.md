# Ashcord — Architecture & MVP Plan

## Goal
Native desktop Discord client (Rust, no Electron/WebView) evolving from the current `CrabCord` web prototype.
Functional reference: Dorion (logic/features), not its Tauri/WebView architecture.

## Current state (analyzed)
- `ashcord/` (crate name `crabcord`): Axum WebSocket chat+voice relay + static web UI.
- `ashcord/denoise-wasm/`: RNNoise (`nnnoiseless`) compiled to WASM, used by browser AudioWorklet.
- `audit/`: reference forks (Dorion, oxidcord, RustCord/gravecord) for patterns.
- No native desktop UI, no Discord API/Gateway, no plugin system, no theme system.

## Target architecture (3 layers)

```
apps/ashcord-desktop/          # native desktop binary (iced)
crates/
  ashcord-core/                # Discord gateway/REST/cache, auth/session, settings, events
  ashcord-media/               # audio devices, capture/playback, DSP (RNNoise/VAD/gate), WebRTC/voice
  ashcord-ui/                  # UI state, components, theme engine, screens
  ashcord-plugins/             # plugin manifest/runtime/permissions/manager
assets/                        # icons, default themes
docs/                          # architecture, decisions
```

### Layer boundaries
- **core**: no UI imports, no audio device imports. Owns domain models, Discord API traits/clients,
  gateway event bus, cache, persistence, settings store. Emits typed events via channels.
- **media**: no UI imports. Owns input/output device streams, DSP graph, noise suppression,
  VAD/noise gate, loopback test, level metering. Receives config commands, emits meter/events.
- **ui**: renders state and dispatches commands. No direct HTTP/WebSocket/CPAL calls; talks to
  core/media through message channels and typed commands.
- **plugins**: sandboxed extensions with explicit capability grants. No direct mutable access to
  core internals; interacts via host API (events, commands, UI contributions).

## Key feature design

### 1) Krisp-like noise suppression (native DSP)
- `nnnoiseless` (pure Rust RNNoise port) in `ashcord-media` as the denoise stage.
- Pipeline: capture (cpal) -> resample/normalize 48kHz mono frame (480 samples) ->
  noise gate (threshold) -> RNNoise process_frame -> VAD probability -> output/loopback meter.
- Controls: enable/disable, noise gate threshold, VAD threshold, mic test (loopback), live level meter.
- Runs on dedicated audio thread; UI receives meter snapshots via channel (non-blocking).

### 2) Customization without Nitro
- Theme tokens (JSON/TOML): colors, radii, spacing, fonts, density, message layout.
- Theme loader with file watch (hot-reload) + validation + safe fallback to default.
- Local customization features (client-side only): compact/cozy density, hide Nitro/gift upsells,
  custom emoji/sticker packs (local mapping/render), local profile/banner preview overrides.
- Settings UI previews changes immediately.

### Secrets / token storage
- The Discord token never goes to `settings.json`. `crates/ashcord-core/src/secrets.rs`
  stores it in the OS credential vault (Windows Credential Manager via
  `CredWriteW`/`CredReadW`, DPAPI-encrypted per user); non-Windows builds fall back
  to a `0600` file under the config dir.
- `DiscordSettings::token` is `skip_serializing`, so normal saves cannot leak it.
  `AppSettings::load_with_secrets` hydrates it from the vault and migrates a legacy
  plaintext token out of the file on first launch.
- Passwords are only used for the login request and are never persisted.

### 3) Plugin system
- Manifest (`plugin.toml`/`plugin.json`): id, name, version, api_version, permissions, entry.
- Two-phase MVP:
  - Phase A (safe, implemented now): declarative/script plugins via WASM sandbox (`wasmtime`) for
    event handlers + UI contributions; no raw filesystem/network unless granted.
  - Phase B (native ABI): versioned C ABI dynamic libs (`libloading`) for trusted plugins.
- Host API: subscribe to message/gateway/UI events, register settings panel, add toolbar/context actions,
  register message decorators. All calls capability-checked.
- Manager UI: install from local folder, enable/disable, reload, per-plugin logs/errors, crash isolation.

## MVP (this iteration)
1. Workspace scaffold + crate boundaries (`core`, `media`, `ui`, `plugins`, desktop app).
2. Real native DSP module with `nnnoiseless` + gate + VAD + tests (runs without GUI).
3. Theme model + loader + hot-reload-ready structure + default theme + density/upsell-hide settings.
4. Plugin manifest/manager/logging + WASM-ready capability model (safe stub runtime + real management).
5. Native `iced` desktop shell showing: sidebar/chat shell, settings for noise suppression, themes,
   plugin manager; live mic test meter from media layer.
6. `cargo check --workspace` and `cargo clippy --workspace` pass.

## Risks / next steps
- Gateway/REST are implemented; voice media uses Songbird (websocket + UDP/RTP/Opus + DAVE E2EE)
  on a dedicated runtime thread, reusing the app gateway for op 4 updates. Guild and DM
  calls share the media path; DMs are signalled with op 13 and use the DM channel id as
  the voice server id. `CALL_CREATE` / `CALL_UPDATE` / `CALL_DELETE` drive the incoming-call
  prompt (accept joins, decline posts `call/stop-ringing`).
- Songbird constructs its driver tasks inside `Call::from_config`; the voice
  runtime must enter its Tokio context (`Runtime::enter`) for that call or the
  voice thread panics before op 4 is ever sent. There is a unit test guarding
  this.
- Plugin WASM host API surface should be versioned before third-party plugins.
