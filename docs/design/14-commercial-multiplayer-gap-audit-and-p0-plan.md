# SIXM Commercial Readiness Gap Audit & P0 Multiplayer Freeroam Roadmap

> **Date:** 2026-12-25  
> **Scope:** Complete 3-domain engineering audit (`Multiplayer Sync`, `Server & Hosting`, `Client UX & In-Game Overlay`) comparing what SIXM already has live-verified in GTA VI 1.0.2.1 against what is required to ship:
> 1. **P0 — Basic Playable Vice City Multiplayer Freeroam** (2+ real players running & driving around Vice City together smoothly, seeing each other with animations/weapons/vehicles/blips, sharing world time & weather, using a standalone desktop launcher + real in-game transparent NUI overlay).
> 2. **P1 — Full Commercial RP Framework** (gamemode/resource scripting SDK, persistent DB/ownership/phones, PvP combat sync, multi-resource NUI sandbox, proximity VoIP, master-list & Prometheus ops).

---

## 1. What SIXM Already Has (Verified & Live-Tested in GTA VI 1.0.2.1)

SIXM already has a strong, hexagonal, pure-Rust multiplayer & security foundation (`CON-1`–`CON-8`):

| Subsystem | Current Verified Capability |
|---|---|
| **RAGE 9 1.0.2.1 Adapter (`sixm-adapter-vodka`)** | 97 binary-verified RAGE 9 natives (`scarlett_1_0_2_1.rs`), `script_tick` detour (`0x03DE2550`), `EntityHandle128` + `ScrVec3` ABI, live-verified 72-entity stress probe (24/24 vehicles across 13 classes, 24/24 weapons+mods, 24/24 `male_mr1` apparel/jewelry/watches, 0 crashes at 27 fps). |
| **Event & Telemetry Pipeline (`CON-6`)** | 21 typed `GameEventKind` callbacks + `OnCustom`, 5Hz `PlayerTelemetrySnapshot`, `PlayerLifecycleTracker`, read-only HTTP telemetry API (`/api/world`, `/api/player`, `/api/entities`, `/api/events`). |
| **Story Suppression (`CON-4`) & Phone** | 137-mission catalog, live script thread listing & termination, ambient Vice City traffic/peds preserved; live phone & SMS telemetry (`MOBILE::`/`MISC::`). |
| **Security & Anti-Cheat (`CON-7` & `CON-8`)** | Strict client/server admin boundary (`SIXM_ADMIN_TOKEN` Bearer auth on `/api/admin/*`, launcher proxy 403 block), pure-Rust SHA-256 + RFC 2104 HMAC-SHA256 `CommandAuthProof` + `SessionKeyRing` key rotation, dedicated async `tokio::spawn` `AntiCheatWorker` (12 logical rules + `AuthorizedLedger` + `BanRegistry` + instant WS kick). |
| **Native Desktop Launcher (`sixm-desktop.exe`)** | Frameless pure-Rust `tao 0.32` + `wry 0.50` (WebView2) desktop app with custom neon 6M UI (6 tabs, 17 action buttons), native drag/minimize/maximize/close IPC, VODKA `PLAY`/`STOP` automation, and Stdio MCP server (7 tools, 13/13 live button verification). |

---

## 2. P0 Gaps — Basic Playable Vice City Multiplayer Freeroam

To let **2+ real players** download `sixm-desktop.exe`, connect to a dedicated `sixm-server` over LAN/Internet, and smoothly run, drive, and chat together in Vice City, **5 critical P0 gaps** must be closed:

### P0.1 — Remote Ped RAGE 9 ABI Bug, Smooth Interpolation, Locomotion, Weapons & Blips
- **Critical ABI Bug (`sixm-adapter-vodka/src/driver.rs`):** `RemotePedSlot::Spawned` still stores `handle: i32` instead of `EntityHandle128`, and `apply_entity_transform` / `CreatePedWithFlags` / `DeleteEntity` still pass `i32` + 3 raw `f32`s instead of `push_handle(EntityHandle128)` + `push_vec3` + trailing `f32(0.0)`. Remote peds will fail or crash in live GTA VI until migrated to the verified `EntityHandle128` + `ScrVec3` ABI used by `apply_local_teleport`.
- **Stuttering Interpolation (`sixm-client-core/src/interpolation.rs`, `runtime.rs`):** Currently applies a static `lerp(..., 0.5)` only when a 20Hz WebSocket `WorldSnapshot` arrives. Must be replaced with a per-entity timestamped `SnapshotBuffer` (100ms render delay, velocity-assisted interpolation + bounded dead-reckoning up to 250ms) sampled every `script_tick` (60Hz+).
- **Missing Remote State & Visuals (`sixm-protocol`, `sixm-adapter-vodka`):**
  - Extend `UpdateTransform` and `RemoteEntityState` with `#[serde(default)]` fields: `motion: PlayerMotionFlags`, `weapon_hash: u32`, `model_hash: u32`, `aim_target: Option<Vec3>`.
  - Resolve missing RAGE 9 1.0.2.1 RVAs in `scarlett_1_0_2_1.rs` (via static RE on `Game/game_scarlett_master.exe` or safe fallback where needed): `TASK_GO_STRAIGHT_TO_COORD`, `SET_PED_TO_RAGDOLL`, `ADD_BLIP_FOR_ENTITY`, `REMOVE_BLIP`, `SET_BLIP_SPRITE`, `SET_BLIP_COLOUR`, `GET_VEHICLE_PED_IS_IN`, `GET_ENTITY_MODEL`, `GET_ENTITY_ROTATION` / `SET_ENTITY_ROTATION`, `GET_PED_IN_VEHICLE_SEAT`.
  - Apply held weapon (`GiveWeaponToPed` / `SetCurrentPedWeapon`), movement locomotion tasks, and player map blips to spawned remote peds.

### P0.2 — Multiplayer Vehicle Sync & Authoritative World Clock/Weather
- **Vehicle Sync (`sixm-protocol`, `sixm-server`, `sixm-adapter-vodka`):**
  - Add `RemoteVehicleState` (`net_id`, `model_hash`, `position`, `rotation_deg`, `velocity`, `heading_deg`, `driver_entity_id`, `occupants: Vec<(i8, u64)>`, `primary_color`, `secondary_color`) and `vehicles: Vec<RemoteVehicleState>` to `WorldSnapshot`.
  - Add `vehicle_net_id: Option<u64>` and `seat_index: Option<i8>` to `UpdateTransform` / `EntityTransform`.
  - Add server-side `VehicleRegistry` in `sixm-server` (authoritative driver ownership + occupancy tracking + cleanup on disconnect).
  - Add client-side `remote_vehicles` state machine in `sixm-adapter-vodka/src/driver.rs` (async model request -> `CreateVehicle` with `EntityHandle128` -> smooth transform/heading/rotation interpolation -> `SetPedIntoVehicle` for remote driver/passengers).
- **Authoritative World Clock & Weather (`sixm-protocol`, `sixm-server`, `sixm-client-core`):**
  - Add `WorldEnvironmentState` (`hour`, `minute`, `second`, `weather_hash`, `time_scale`, `paused`) ticked authoritatively in `sixm-server`, sent in `Welcome`, and broadcast as `ServerMessage::WorldEnvironment` on change or periodic sync.
  - Wire `/api/admin/clock` and `/api/admin/weather` to update `WorldEnvironmentState` and broadcast to all connected sessions instead of targeting only one session.

### P0.3 — Standalone Dedicated Server Readiness, Persistence, Real Auth & DoS Hardening
- **Configuration & Persistence (`sixm-server`, `examples/rp`):**
  - Add `server.toml` loader (`bind_addr = "0.0.0.0:7777"`, `max_players`, `server_name`, `db_path = "data/sixm.db"`, `admin_token`, `tick_hz`, `default_weather`, `time_scale`).
  - Switch default SQLite storage from silent `open_in_memory()` to file-backed `data/sixm.db` with `PRAGMA journal_mode=WAL; PRAGMA synchronous=NORMAL;`.
  - Persist `BanRegistry` into SQLite `bans` table (loaded on startup, written on `enforce_ban`/unban).
  - Persist character last transform/position on WS disconnect and implement Axum graceful shutdown (`tokio::signal::ctrl_c`) flushing active state.
- **Authentication & Endpoint Hardening:**
  - Add `/api/auth/register` and `/api/auth/login` (salted password hash + signed session token), enforce single active WS session per `account_id` / `character_id`, and reject unauthenticated/forged `Connect` when auth is enabled.
  - Gate sensitive read endpoints (`/api/sessions`, `/api/player*`, `/api/entities`, `/api/events`, `/api/phone/*`) behind valid session or admin Bearer token while keeping public `/api/status` & `/api/server/info` safe for launcher server browsing.
- **Network DoS Hardening:**
  - Replace `mpsc::unbounded_channel()` per-session outbound queues with bounded `mpsc::channel(256)` (drop/kick slow consumers instead of OOM).
  - Cap Axum WebSocket `max_message_size` and `max_frame_size` at 1 MiB, enforce `max_players` limit, and add per-session message rate limiting.

### P0.4 — Client Auto-Reconnect, Binary MsgPack Framing & Ping/Pong RTT
- **Auto-Reconnect (`sixm-client-core/src/runtime.rs`):**
  - Wrap WS connection loop in jittered exponential backoff (`500ms -> 1s -> 2s -> ... -> 15s`), despawn all stale remote entities/vehicles on disconnect, re-run `Connect`/`Welcome` + `SessionKeyRing` handshake on reconnect, and gate `sync_task` on active connection state.
- **Binary MsgPack Transport & RTT (`sixm-client-core`, `sixm-server`):**
  - Switch WS client/server send path to binary `Message::Binary(encode_frame(...))` (MsgPack) while keeping `decode_frame` backwards-compatible with JSON text frames for dev tools.
  - Add 2-second `Ping`/`Pong` keepalive + moving-average RTT ms exposed to client telemetry and launcher/overlay HUD.

### P0.5 — Standalone `sixm-desktop.exe` Distribution & Real In-Game Transparent NUI Overlay
- **Standalone Desktop Distribution (`sixm-desktop`, `sixm-launcher`):**
  - Embed `launcher-ui/dist/*` and `nui-ui/dist/*` via `include_bytes!` inside `sixm-desktop.exe` (zero hardcoded `D:\gta6\...` filesystem dependencies).
  - Persist user launcher config in `%APPDATA%\LeonidaRP\config.json` (last server URL, nickname, session token, VODKA path, graphics/overlay toggles).
  - On `PLAY`, write `sixm-vodka.ini` (`server_url`, `username`, `token`, `nui_ipc_bind`, `nui_ipc_token`) into the staged adapter config path so the user's selected server in the launcher actually propagates to `sixm_adapter_vodka.asi`.
  - Replace the 4 hardcoded mock servers with real HTTP status probe + concurrent multi-server ping (supporting custom server favorites & master-list URL).
- **Real In-Game Transparent NUI Overlay (`sixm-desktop`, `nui-ui`):**
  - Spawn a second borderless, transparent, click-through Win32 + WebView2 overlay window (`WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_NOACTIVATE | WS_EX_TOPMOST`, transparent background `(0,0,0,0)`) tracking `vodka.exe`'s client rect.
  - Global hotkey toggle: `T` opens chat input (removes `WS_EX_TRANSPARENT`, focuses overlay), `Tab` shows live player list / ping, `Esc` or `Enter` returns focus to `vodka.exe` and restores click-through.
  - Fix `nui-ui/src/main.ts` destructive `root.innerHTML` full-DOM re-render (preserve chat input focus/cursor via incremental DOM patching) and authenticate `/nui` WebSocket with `RP_NUI_IPC_TOKEN`.

---

## 3. P1 Gaps — Full Commercial RP Framework (Post-P0 Freeroam)

Once P0 Vice City Multiplayer Freeroam is solid and playable with 2+ real clients, P1 delivers the full commercial RP platform:

1. **PvP Combat & Death/Respawn Sync:** `GET_PED_SOURCE_OF_DAMAGE` attribution, remote death/ragdoll animation, authoritative killer/weapon killfeed, and hospital respawn timer.
2. **Remote Character Model & Apparel Sync:** Sync `model_hash` + `apparel_hashes` with `appearance_version` across clients using the already live-verified `MISC::_APPLY_OUTFIT_COLLECTION_ITEM` natives.
3. **Gamemode & Resource Scripting SDK:** Decouple `RpDomainService` from core `sixm-server` into an optional plugin; Phase 1 external WS/HTTP Resource SDK; Phase 2 embedded Lua (`mlua`) / WASM (`wasmtime`) with `resources/*/resource.toml` manifest & hot-reload.
4. **Persistent Ownership, Phones & Economy Hardening:** Migrate `CatalogRegistry.ownership` and `.phones` from in-memory `HashMap` to SQLite keyed by `character_id`; fix negative admin money debits and emit `AuthorizedGrant::CashBalanceSet` to `AntiCheatWorker`.
5. **Multi-Resource NUI Isolation Platform:** Custom `nui://<resource>/` scheme, SHA-256 content-addressed blob cache, Host Shell + `<iframe sandbox>` per resource + FiveM-compatible `nui-bridge.js` shim.
6. **Proximity VoIP:** `cpal`/WASAPI audio capture/playback, Opus codec, UDP/WebRTC spatial 3D attenuation + Push-To-Talk (`N`).
7. **Commercial Ops & Polish:** Public Master-List heartbeat server, Prometheus `/metrics`, SQLite `audit_log`, RBAC roles (Owner/Admin/Mod), DXGI AMD/NVIDIA GPU auto-detect, Windows DPAPI token encryption, and signed auto-updater.

---

## 4. P0 Implementation Plan (Todos 1–5 & Verification Contracts)

| Todo | Scope | Planned Callback | Verification Proof |
|---|---|---|---|
| **Todo 1** | Remote Ped `EntityHandle128` ABI fix, timestamped `SnapshotBuffer` (60Hz+ interpolation), `motion`/`weapon_hash`/`model_hash` protocol sync, locomotion/blip RAGE 9 RVAs | `sixm-p0-remote-sync` | `cargo test` unit + mocked 2-client sync tests (`SnapshotBuffer` 100ms delay, dead-reckoning cap, ABI layout assertions) + callback verified |
| **Todo 2** | Multiplayer Vehicle Sync (`RemoteVehicleState`, `VehicleRegistry`, `remote_vehicles` driver) + Authoritative World Clock/Weather broadcast | `sixm-p0-vehicles-world` | `cargo test` vehicle ownership/occupancy/interpolation + clock/weather broadcast integration tests + callback verified |
| **Todo 3** | Standalone Server Readiness (`server.toml`, WAL SQLite, persistent `bans`, disconnect save, graceful shutdown, `max_players`, bounded channels 256, 1 MiB cap, `/api/auth/{register,login}` + single-session exclusivity) | `sixm-p0-server-prod` | `cargo test` server persistence across restart, ban persistence, auth & single-session kick, DoS frame/channel cap tests + callback verified |
| **Todo 4** | Client Auto-Reconnect (exponential backoff + stale entity cleanup) + Binary MsgPack framing + 2s `Ping`/`Pong` RTT | `sixm-p0-netcode` | `cargo test` drop/reconnect integration test, MsgPack binary roundtrip & Ping/Pong RTT assertion + callback verified |
| **Todo 5** | Standalone `sixm-desktop.exe` (embedded UI assets, `%APPDATA%` config, `sixm-vodka.ini` server propagation, real server ping) + Transparent Click-Through Win32+WebView2 NUI Overlay (`T`/`Tab`/`Esc`, incremental DOM patch, `RP_NUI_IPC_TOKEN`) | `sixm-p0-desktop-overlay` | `cargo build --workspace`, `npm run build` (`nui-ui`), headless/live overlay & launcher verification + MCP button checks + callback verified |
