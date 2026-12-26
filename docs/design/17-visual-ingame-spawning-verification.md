# Design 17: Live Visual In-Game Spawning Fixes & Screenshot Verification (Weapons, Cash, Vehicles, NPCs/Bots)

**Status:** Planned (Planning Pipeline)
**Related:** `journal#134` (Ped `typeHandle` & `currency_cash` handoff), Map #6 (Vehicle/Weapon/Apparel Compatibility), Map #13 (Client Distribution & Nameplates)
**Constraints Enforced:** `CON-2` (Read-Only Game/VODKA Staging), `CON-7` (Admin mutations strictly on `sixm-server` `/api/admin/*` behind Bearer token), `CON-8` (Async Anti-Cheat & Dynamic Command Auth)

---

## 1. Goal & Autonomous Visual Verification Protocol

Every spawning mechanic in GTA VI 1.0.2.1 (`sixm-adapter-vodka` + `sixm-server`) must not only return a non-zero handle in logs — it must be **visually verified in-game via before/after desktop screenshots** (`mcp_harness_computer_screenshot`) inside our permanent 32-second zero-UAC `-skipToIIS` launch loop (`docs/protocols/sixm-autonomous-launch.md`):

1. **Weapons on Jason** — visible in Jason's hands or slung on his back.
2. **Inventory Cash (`currency_cash` `0x7c407083`)** — real wallet balance increase visible in HUD / inventory (not just NPC drop money `PED::SET_PED_MONEY`).
3. **Vehicles Near Jason** — spawned vehicle visibly sitting on the ground ~5m in front of Jason.
4. **NPCs / Bots Near Jason (+ Overhead Nameplates)** — spawned ped/bot visibly standing ~4m in front of Jason with floating overhead nameplate (excluding local Jason), crash-free at 30+ FPS.

---

## 2. Task Breakdown & Verification Contracts

### Todo 1: Visually Verify & Fix Weapons on Jason
- Inspect & ensure `AdminAction::GiveWeaponWithMods` (`WEAPON::_GIVE_WEAPON_TO_PED_WITH_OPTIONS` `0x04A87F20` + `SET_CURRENT_PED_WEAPON`) equips the requested weapon (e.g., AK-47 `0x5dd5e66d`, Pump Shotgun `0xf238661c`) visibly into Jason's hands or onto his back.
- Verification contract: unit test + live GTA VI 32s launch -> before/after screenshots showing weapon visibly equipped on Jason + planned callback `sixm-spawn-weapon-visual`.

### Todo 2: Fix & Visually Verify Inventory Cash (`currency_cash` `0x7c407083`)
- Run static RE (`re_money.mjs` / `INVENTORY::_INVENTORY_COMMIT_ITEM_REQUEST` `0x03E898E0`, `_INVENTORY_ADD_ITEM_BY_GUID` `0x03E89270`, or underlying C++ inventory add near `0x00B1EF00`) to determine the exact RAGE 9 ABI for adding `currency_cash` (`0x7c407083`) to Jason's real inventory wallet.
- Wire into `AdminAction::SetCash` in `sixm-adapter-vodka/src/driver.rs` with unit tests + live GTA VI verification (`+$50,000`) + before/after screenshot showing updated money in HUD/inventory + planned callback `sixm-spawn-cash-visual`.

### Todo 3: Fix & Visually Verify Vehicles Near Jason
- Audit & fix `AdminAction::SpawnVehicle` (`REQUEST_MODEL` -> `HAS_MODEL_LOADED` -> `VEHICLE::_CREATE_VEHICLE_ASYNC` `0x04A801F0` + `SET_VEHICLE_ON_GROUND_PROPERLY` `0x04A94020`) including async model streaming queue & `Task<Handle>` ABI safety so calling `/api/admin/vehicle/spawn` places a real 3D vehicle ~5m in front of Jason without crashing.
- Verification contract: unit test + live GTA VI before/after screenshot showing spawned vehicle right next to Jason + planned callback `sixm-spawn-vehicle-visual`.

### Todo 4: Fix & Visually Verify NPCs / Bots Near Jason + Overhead Nameplates
- Run `re_typehandle.mjs` / static RE on `PED::_CREATE_PED_WITH_FLAGS` (`0x04BC9040`) and `PED::_CLONE_PED_ASYNC` (`0x04BC8A50`) to resolve the non-zero managed `Ped` `typeHandle` (fixing `0x558f29b -> 0xfd0132` null-deref crash from `journal#133`) or invoke the underlying C++ ped-creation routine safely.
- Spawn a real visible ped/bot ~4m in front of Jason (plus verify overhead nameplate projection via `NuiEnvelope::Nameplates` without a nameplate on local Jason).
- Verification contract: unit test + live GTA VI crash-free 30+ FPS session + before/after screenshot showing visible spawned NPC/bot next to Jason + Telegram visual proof report + planned callback `sixm-spawn-ped-visual`.
