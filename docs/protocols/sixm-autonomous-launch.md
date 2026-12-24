# SIXM Autonomous GTA VI Launch, OnIdle Spawn & Verification Protocol

**Name:** `sixm-autonomous-launch`  
**Scope:** Project reusable dev/verification pipeline (`D:\gta6\Grand Theft Auto VI`)  
**Spawn Buffer:** `examples/rp/config/spawn_points.json`  
**Automation Script:** `scripts/sixm-autonomous-launch.ps1`  

## Goal

Autonomously build, deploy, launch GTA VI (via VODKA Launcher bridge mod), advance past the post-shader-compile title screen, capture live SIXM callbacks (`on_connect`, `on_start`, `on_spawn`, `on_idle`), automatically teleport Jason to the configured persistent Spawn Point #1 on the first `OnIdle` callback, verify live telemetry with zero crashes, and optionally exit cleanly after any code change or update — requiring **zero manual clicks** from the operator.

## Rules

1. **Core Agnosticism (CON-1):** Never add VODKA-specific code into `sixm-server`, `sixm-protocol`, or `sixm-client-core`. All VODKA / RAGE 9 Scarlett bindings live exclusively inside `framework/crates/sixm-adapter-vodka` (`VodkaLauncher\mods\sixm_adapter_vodka.asi` + `sixm-vodka.ini`).
2. **Crash & Exit Monitoring:** Ensure the deduplicated `gta6-crash-watch` monitor is running before launching `vodka.exe` so any crash (`crashes.log`) or unexpected exit arrives automatically as a callback.
3. **Persistent Spawn Buffer:** Always read/write spawn coordinates in `examples/rp/config/spawn_points.json` (never keep spawn coordinates only in volatile memory). Default Spawn Point #1:
   - `id`: `spawn_001_jason_safehouse_exterior`
   - `position`: `(-2338.396, -5542.957, 2.922)`
   - `heading`: `4.20` rad
   - `wait_for_idle`: `true`
4. **Safe Teleport Gating (`OnIdle`):** Never teleport Jason while `cutscene=true` or during the initial loading blip. `PlayerLifecycleTracker` debounces `OnIdle` (`>= 500ms` continuous `!cutscene && !ragdoll && !swim && !air && (still || stopped)`), and `sixm-server` automatically dispatches `ServerMessage::Teleport { wait_for_idle: true }` upon receiving the player's first `OnIdle` callback.
5. **Clean Exit After Updates:** When running automated regression/update checks, pass `-ExitAfterVerify` so `vodka.exe` and `vodka-launcher.exe` are closed cleanly once verification passes and never stay open burning GPU/audio.

## Steps

1. **Pre-flight & Build:**
   - Stop any running `vodka`, `vodka-launcher`, and `sixm-launcher` processes so `sixm_adapter_vodka.asi` and `sixm-launcher.exe` are unlocked.
   - Run workspace tests (`cargo test -p sixm-protocol -p sixm-adapter-vodka -p sixm-server`).
   - Build `sixm-launcher` (`cargo build -p sixm-launcher`) and release bridge mod (`cargo build --release -p sixm-adapter-vodka`).
2. **Deploy Bridge Mod:**
   - Copy `framework\target\release\sixm_adapter_vodka.dll` to `VodkaLauncher\mods\sixm_adapter_vodka.asi`.
   - Clear `%LOCALAPPDATA%\LeonidaRP\staging\mods\sixm_adapter_vodka.log`.
3. **Start Server & Launch Game:**
   - Start `sixm-launcher.exe --dev-slice` (loads `examples/rp/config/spawn_points.json` automatically).
   - Start `VodkaLauncher\vodka-launcher.exe` and click the **PLAY** button via Windows UI Automation (`InvokePattern`).
4. **Advance Title Screen (Post-Shader Compile):**
   - Wait for `[direct-scarlett] hooked script_tick!` in `sixm_adapter_vodka.log`.
   - After shader compilation completes and the title splash screen appears, periodically focus `vodka.exe` and send confirm input (`Enter` / `Space` / `X`) until loading slides begin and `on_spawn` fires.
5. **Break Out of Home Activity into `OnIdle` & Auto-Teleport:**
   - Once the world renders (`on_spawn` received), Jason starts in a random home activity (bed, sofa/TV, bathroom, etc.).
   - While `on_idle` has not yet fired, send **Left / Right (`A` / `D` / `Left` / `Right`)** movement pulses to `vodka.exe` so Jason exits the home activity and enters `OnIdle` (`cutscene=false`, `still=true`, `stopped=true` for `>= 500ms`).
   - Confirm `GET http://127.0.0.1:7777/api/events` receives `on_connect` -> `on_start` -> `on_spawn` -> `on_idle`.
   - Confirm `sixm-server` automatically dispatches `ServerMessage::Teleport { wait_for_idle: true }` on first `OnIdle` and `sixm_adapter_vodka.log` reports Jason at Spawn Point #1 (`-2338.396, -5542.957, 2.922`, `heading=4.20`, `idle=true`).
6. **Clean Exit (when verifying updates):**
   - Stop `vodka.exe` and `vodka-launcher.exe` cleanly (or leave running if the user is actively playing/testing in-game).

### One-Command Execution

```powershell
# Full autonomous build + deploy + launch + title-confirm + OnIdle teleport + clean exit:
powershell -NoProfile -ExecutionPolicy Bypass -File "D:\gta6\Grand Theft Auto VI\scripts\sixm-autonomous-launch.ps1" -ExitAfterVerify

# Keep GTA VI open after Jason lands at Spawn Point #1:
powershell -NoProfile -ExecutionPolicy Bypass -File "D:\gta6\Grand Theft Auto VI\scripts\sixm-autonomous-launch.ps1"
```

## Alternatives

- If the user is already standing in-game and wants to test a new coordinate without restarting, call `POST http://127.0.0.1:7777/api/admin/teleport` directly with `{ "x": ..., "y": ..., "z": ..., "heading": ..., "wait_for_idle": true }`.
- If a home activity (e.g., sitting on the sofa watching TV) keeps the character busy before `OnIdle`, either exit the activity in-game or invoke `TASK::CLEAR_PED_TASKS_IMMEDIATELY` (`0x044B_D5C0`) on the ped if forced breakout is desired.

## Result

- [ ] Workspace unit & integration tests pass (`sixm-protocol`, `sixm-adapter-vodka`, `sixm-server`).
- [ ] `VodkaLauncher\mods\sixm_adapter_vodka.asi` deployed cleanly and `script_tick` hooked with 0 crashes.
- [ ] Live callbacks verified on `GET /api/events`: `on_connect`, `on_start`, `on_spawn`, `on_idle`.
- [ ] Jason automatically teleported on first `OnIdle` to Spawn Point #1 from `examples/rp/config/spawn_points.json` (`-2338.396, -5542.957, 2.922`, `heading=4.20`).
- [ ] Game exited cleanly after verification (if `-ExitAfterVerify` was requested).
