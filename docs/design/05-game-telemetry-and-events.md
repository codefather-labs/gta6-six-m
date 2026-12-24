# Design 05 — Expanded SIXM Game Data Read Layer & Event-Driven Callback System

> Builds on `CON-1` (adapter isolation), `CON-6` (Hybrid Two-Layer Game Event & Callback System), `journal#17`, `journal#18`, `journal#20`, and `journal#24`.

## 1. Objective

Give the **SIXM** framework a complete, gamemode-agnostic, real-time **Game Data Read API** and **Event-Driven Callback Catalog** capable of reading maximum live state from GTA VI (`1.0.2.1` Scarlett / VODKA) while keeping `sixm-protocol`, `sixm-client-core`, and `sixm-server` 100% independent of any launcher or game build.

## 2. Architecture Overview

```mermaid
flowchart LR
    G["GTA VI 1.0.2.1 (RAGE 9 script_tick)"] --> A["sixm-adapter-vodka\n(50 binary-verified natives +\nPlayerLifecycleTracker)"]
    A -->|"GameBackend::read_local_telemetry()\nGameBackend::drain_events()"| C["sixm-client-core\n(WS sync + NUI IPC)"]
    C -->|"ClientMessage::UpdateTelemetry\nClientMessage::GameEvent"| S["sixm-server\n(Authoritative EventBus +\nTelemetry Store)"]
    S -->|"GET /api/world\nGET /api/player\nGET /api/entities\nGET /api/events\nGET /api/events/catalog"| API["External Tools / Gamemodes / NUI"]
```

## 3. Protocol Additions (`sixm-protocol`)

### 3.1 Structured Telemetry DTOs
- `WorldClockDto { hours: u8, minutes: u8, seconds: u8 }`
- `PlayerMotionFlags`:
  - `is_idle: bool`, `is_still: bool`, `is_stopped: bool`
  - `is_running: bool`, `is_sprinting: bool`, `is_jumping: bool`, `is_in_air: bool`
  - `is_swimming: bool`, `is_ragdoll: bool`, `is_shooting: bool`
  - `is_in_vehicle: bool`, `is_cutscene: bool`
- `PlayerTelemetrySnapshot`:
  - `position: Vec3`, `velocity: Vec3`, `speed_mps: f32`, `heading: f32`
  - `health: u16`, `armor: u16`, `wanted_level: u8`, `weapon_hash: u32`
  - `motion: PlayerMotionFlags`, `world_clock: WorldClockDto`
  - `ped_handle_hex: String`, `tick: u64`, `timestamp_ms: i64`
- `ClientMessage::UpdateTelemetry(PlayerTelemetrySnapshot)` (additive wire variant, backwards-compatible with `UpdateTransform`).

### 3.2 Expanded `GameEventKind` Catalog (21 Typed Variants + `OnCustom`)

| Category | Event Kind | Trigger Condition |
| --- | --- | --- |
| **Session** | `on_start`, `on_connect`, `on_disconnect` | Client boot, server WS handshake, WS disconnect |
| **Lifecycle** | `on_spawn`, `on_die`, `on_respawn` | First valid ped / handle swap, HP `>0 -> 0`, dead `-> HP > 0` |
| **Combat** | `on_take_hit`, `on_take_damage`, `on_shoot`, `on_weapon_change` | HP/armor drop, `IS_PED_SHOOTING` edge, `GET_CURRENT_PED_WEAPON` hash change |
| **Movement / Anim** | `on_idle`, `on_ragdoll`, `on_swim`, `on_fly`, `on_jump`, `on_run`, `on_sprint` | Debounced `OnIdle` (`>=500ms`) & edge-triggered RAGE 9 state natives |
| **Vehicle** | `on_enter_vehicle`, `on_exit_vehicle` | `IS_PED_IN_ANY_VEHICLE` false->true / true->false edge |
| **Law / World** | `on_wanted_level_change` | `GET_PLAYER_WANTED_LEVEL` value change (`old_level -> new_level`) |
| **Extensible** | `on_custom` | Arbitrary `custom_name` + JSON payload (`rage9:*`, gamemode events) |

## 4. Binary-Verified RAGE 9 1.0.2.1 Natives (13 New, 50 Total)

| Native | Hash (64-bit) | RVA | Verified ABI |
| --- | --- | --- | --- |
| `PED::IS_PED_SHOOTING` | `0x32F80E5ECB9E97D7` | `0x04BD1930` | `(EntityHandle128) -> bool` |
| `PED::IS_PED_IN_ANY_VEHICLE` | `0xE2DA35F466854298` | `0x04BF5E90` | `(EntityHandle128, bool, bool, bool) -> bool` |
| `PED::IS_PED_JUMPING` | `0xFF5F4068312543A6` | `0x04BD0EA0` | `(EntityHandle128) -> bool` |
| `TASK::IS_PED_RUNNING` | `0xE890D75D3AD79003` | `0x044C1430` | `(EntityHandle128) -> bool` |
| `TASK::IS_PED_SPRINTING` | `0xD3F03E97A81BA832` | `0x044C14B0` | `(EntityHandle128) -> bool` |
| `CLOCK::GET_CLOCK_HOURS` | `0x3D4E6E6637D30DF7` | `0x03CD0E10` | `() -> i32` |
| `CLOCK::GET_CLOCK_MINUTES` | `0x47DC2440B1E9DDCE` | `0x03CD0E60` | `() -> i32` |
| `CLOCK::GET_CLOCK_SECONDS` | `0x9D4A0F7F49EFE541` | `0x03CD0F00` | `() -> i32` |
| `PLAYER::GET_PLAYER_WANTED_LEVEL` | `0xF6740262543ACD06` | `0x03E885A0` | `(EntityHandle128) -> i32` |
| `VEHICLE::GET_VEHICLE_BODY_HEALTH` | `0x81CC3E91BDEEC47A` | `0x04A86150` | `(EntityHandle128) -> f32` |
| `VEHICLE::GET_VEHICLE_ENGINE_HEALTH` | `0xBC4DDF7E6F240053` | `0x04A865D0` | `(EntityHandle128) -> f32` |
| `WEAPON::GET_CURRENT_PED_WEAPON` | `0x465FE2ABC5781BB4` | `0x04A82950` | `(EntityHandle128, *mut u32, i32, bool) -> bool` |
| `WEAPON::GET_BEST_PED_WEAPON` | `0x7477751D7B7C1671` | `0x04A821A0` | `(EntityHandle128, bool, bool) -> u32` |

### Hot-Tick Budget & Safety
- Fast state checks (`GET_ENTITY_COORDS`, `GET_ENTITY_HEADING`, `GET_ENTITY_HEALTH`, motion/vehicle/shooting flags) run safely on `script_tick` under `CircuitBreaker`.
- Slower-changing data (`CLOCK::GET_CLOCK_*`, `GET_CURRENT_PED_WEAPON`, `GET_PLAYER_WANTED_LEVEL`) are sampled every ~100ms (`timestamp_ms` throttle) to keep per-tick overhead negligible.
- `velocity` and `speed_mps` are computed deterministically from `(pos - prev_pos) / dt` with clamping against teleport spikes (`dt >= 16ms`, `dist < 50m`).

## 5. Read-Only Game Data HTTP API (`sixm-server`)

- `GET /api/world`: returns server name, tick count, tick rate, ambient sync mode, latest observed `world_clock` (`HH:MM:SS`), default spawn point, and connected session count.
- `GET /api/player`: returns full live `PlayerTelemetrySnapshot` for the primary non-bot player (or `?session_id=<uuid>`).
- `GET /api/entities`: returns all connected sessions/entities with live `transform`, `health`, `armor`, and optional `telemetry`.
- `GET /api/events`: supports optional `?kind=<event_name>&limit=<N>` filtering.
- `GET /api/events/catalog`: returns the full machine-readable catalog of all 21 built-in `GameEventKind` callbacks + `on_custom`.
