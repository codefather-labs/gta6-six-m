# Design 16: Client Distribution, Master Server Directory, Nickname Registration & Remote Overhead Nameplates

**Status:** Planned (Planning Pipeline)
**Related:** `journal#107` (Standalone `sixm-desktop.exe`), `journal#138` (Permanent Zero-UAC `-skipToIIS` Launch Pipeline), Map #7 (Launcher UI), Map #10 (Desktop Launcher)
**Constraints Enforced:** `CON-1` (Core Agnosticism), `CON-2` (Read-Only Game/VODKA Staging), `CON-7` (Strict Client vs Server Admin Boundary), `CON-8` (Async Anti-Cheat & Dynamic Command Auth)

---

## 1. Goal & End-User Journey

Deliver a complete, production-ready client experience so a real end-user can:
1. Download and run **`SixM-Setup.exe`** — a self-contained Windows installer that auto-detects GTA VI / VODKA, installs `sixm-desktop.exe` + shortcuts, and installs/stages `sixm_adapter_vodka.asi` with SHA-256 verification.
2. Launch **6M Desktop Launcher (`sixm-desktop.exe`)**, which connects to our **Master Server Directory** (running locally on `http://127.0.0.1:7799` for now, configurable via `SIXM_DIRECTORY_URL` / `%APPDATA%\LeonidaRP\config.json` for future public website hosting) and fetches the live list of registered SixM servers (currently our `sixm-server` auto-registered via heartbeat).
3. Register/set their **nickname** (nickname-only for v1 per user decision; validated and persisted in `%APPDATA%\LeonidaRP\config.json` and registered with the Master Directory).
4. Select our server and click **PLAY** -> enters Vice City via our verified zero-UAC `-skipToIIS` pipeline (no Press-X / profile selection screen, 60s boot watchdog active).
5. Once in-world, see **floating 3D-projected overhead nameplates** above **other players, NPCs, and bots** (never above local Jason), rendered cleanly via `sixm-desktop.exe`'s transparent click-through NUI overlay.

---

## 2. Architecture & Component Plan

### Task 1: Master Server Directory Service (`sixm-directory`)
- **Crate:** New workspace crate `framework/crates/sixm-directory` (Axum HTTP service, default bind `127.0.0.1:7799`, SQLite or JSON-backed state).
- **Public Client Endpoints (CON-7 compliant — zero `/api/admin/*` routes):**
  - `GET /health` — liveness & version check.
  - `GET /api/servers` — returns active registered servers (`id`, `name`, `ws_url`, `http_url`, `tags`, `players`, `max_players`, `gamemode`, `online`, `last_heartbeat_ms`), pruning stale servers after TTL.
  - `POST /api/servers/heartbeat` — called periodically by `sixm-server` (background task when `SIXM_DIRECTORY_URL` is configured, default `http://127.0.0.1:7799`) to register/refresh its live IP, WS URL, player count, and status.
  - `POST /api/players/register-nickname` — validates nickname (`3..=24` chars, `[A-Za-z0-9_.-]`, case-insensitive uniqueness/re-claim with client UUID), persists player record, and returns `{ ok, player_id, nickname, session_token }`.
  - `GET /api/players/check?nickname=...` — checks nickname availability.
- **Verification & Planned Callback:**
  - Unit tests for nickname validation, server TTL pruning, heartbeat upsert.
  - Mocked HTTP integration test covering `heartbeat -> GET /api/servers -> register-nickname`.
  - Planned callback: `sixm-dist-directory`.

### Task 2: Launcher Aggregator UX, Nickname Onboarding & Live Directory Integration
- **Crates / UI:** `framework/crates/sixm-launcher`, `framework/launcher-ui/dist/{index.html,app.js,styles.css}`, `framework/crates/sixm-desktop`.
- **Changes:**
  - Add `directory_url` (default `http://127.0.0.1:7799`) and `nickname_registered: bool` / `player_id` to `PersistedLauncherConfig` (`%APPDATA%\LeonidaRP\config.json`) and `LauncherUiState`.
  - Replace hardcoded mock server rows in `LauncherRuntimeState` with live fetch from `GET {directory_url}/api/servers` (on startup and `server.refresh`, with graceful offline fallback).
  - Add clean **Nickname Registration / Profile Modal & Sidebar Pill** in `launcher-ui`: if no nickname is registered yet, prompt the user to choose their nickname before clicking PLAY; call `POST {directory_url}/api/players/register-nickname` via launcher action `profile.register_nickname`, persist to `%APPDATA%\LeonidaRP\config.json`, and propagate `username=<nickname>` + `server_url=<selected_ws_url>` into `sixm-vodka.ini` on `hero.play`.
  - Preserve permanent zero-UAC `-skipToIIS` launch flow (`vodka.exe run --execute --console series-s ... -- -skipToIIS`).
  - Enforce `CON-7`: zero `/api/admin/*` access in launcher/desktop.
- **Verification & Planned Callback:**
  - Unit + mocked directory integration tests verifying live server discovery, nickname registration persistence, and `sixm-vodka.ini` propagation.
  - Planned callback: `sixm-dist-launcher`.

### Task 3: Self-Contained Windows Client Installer (`SixM-Setup.exe`)
- **Crate:** New workspace crate `framework/crates/sixm-installer` producing `SixM-Setup.exe`.
- **Packaging:**
  - Embeds release-built `sixm-desktop.exe` and `sixm_adapter_vodka.asi` (via `build.rs` or payload bundle with embedded SHA-256 manifest) so end-users download a single `.exe`.
  - Supports **interactive native GUI** (`tao` + `wry` installer wizard) AND **`--silent --install-dir <dir> --game-root <dir> --directory-url <url>`** CLI mode for automated testing.
  - Auto-detects GTA VI / VODKA installation (`D:\gta6\Grand Theft Auto VI`, `%APPDATA%\app.skuza.vodka`, or user-selected path).
  - Extracts `sixm-desktop.exe` to `%LOCALAPPDATA%\SixM\sixm-desktop.exe`, stages `sixm_adapter_vodka.asi` to `%LOCALAPPDATA%\SixM\adapter\sixm_adapter_vodka.asi` and `%LOCALAPPDATA%\LeonidaRP\staging\sixm_adapter_vodka.asi` (respecting `CON-2`), verifies SHA-256 checksums, writes `%APPDATA%\LeonidaRP\config.json`, and creates Start Menu + Desktop `.lnk` shortcuts.
  - Outputs installer artifact at `dist/SixM-Setup.exe`.
- **Verification & Planned Callback:**
  - Automated `--silent` install test into temp directory verifying extracted binaries, SHA-256 match, `config.json`, and shortcut creation.
  - Planned callback: `sixm-dist-installer`.

### Task 4: Remote Player / NPC / Bot Overhead Nameplates (Excluding Local Jason)
- **Crates / UI:** `sixm-protocol`, `sixm-client-core`, `sixm-adapter-vodka`, `sixm-desktop`, `nui-ui`.
- **Design (Zero-Crash, Pure Projection + Transparent NUI Overlay):**
  - Add `ProjectedNameplateDto { entity_id, display_name, screen_x, screen_y, distance_m, health, is_bot }` and `NuiEnvelope::Nameplates { entries: Vec<ProjectedNameplateDto> }` to `sixm-protocol` and `nui-ui/src/protocol.ts`.
  - Add pure-Rust 3D-to-2D camera projection (`project_world_to_screen(cam_pos, cam_rot_deg, fov_deg, aspect, world_pos) -> Option<(f32, f32)>`) in `sixm-client-core`, plus optional RAGE 9 camera read (`CAMERA::GET_FINAL_RENDERED_CAM_COORD`, `GET_FINAL_RENDERED_CAM_ROT`, `GET_FINAL_RENDERED_CAM_FOV` or fallback from local player position + heading) in `sixm-adapter-vodka`.
  - **Strict Local Exclusion Rule:** Filter out local player entity (`entity_id != local_entity_id`) so **no nameplate ever renders above local Jason**, while **all remote players and spawned NPCs/bots** within 60m in front of the camera emit projected `(screen_x, screen_y)` coordinates above head height (`z + 1.05`).
  - Render floating nameplates in `nui-ui` (`#nameplates-layer`, `pointer-events: none`, distance-scaled font, subtle health bar + bot badge if `is_bot`).
  - Enable `sixm-desktop.exe`'s transparent click-through overlay by default when `vodka.exe` is detected (disableable via `SIXM_ENABLE_OVERLAY=0`), snapping cleanly to `SDL_app` HWND.
- **Verification & Planned Callback:**
  - Unit tests for 3D-to-2D projection math (front/behind camera, FOV clipping, aspect ratio) and local-player exclusion invariant.
  - Mocked NUI IPC integration test sending remote player + bot snapshots and verifying `NuiEnvelope::Nameplates` omits local player and includes remote/bot nameplates.
  - Planned callback: `sixm-dist-nameplates`.

### Task 5: Full End-to-End Client Smoke Test (Zero-Click Fresh-Client Flow)
- **Live Verification Flow:**
  1. Start `sixm-directory` (`127.0.0.1:7799`) and `sixm-server` (`127.0.0.1:7777`, auto-registering via heartbeat).
  2. Run `dist/SixM-Setup.exe --silent` into a clean test install directory and verify binaries + SHA-256.
  3. Launch installed `sixm-desktop.exe`, verify it discovers our server from `sixm-directory`, register a test nickname, select our server, and trigger `hero.play`.
  4. Confirm hands-free zero-UAC `-skipToIIS` boot into Vice City (`boot_complete` + `sixm-player-idle` callbacks within 60s), verify session connected with the registered nickname, and verify remote/bot nameplate projection stream over NUI IPC.
  5. Capture screenshot via `mcp_harness_computer_screenshot` and report full proof on Telegram.
- **Planned Callback:** `sixm-dist-e2e`.
