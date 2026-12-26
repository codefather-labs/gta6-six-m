# 18. All-Entity-Types Visual In-Game Spawning Verification (Vehicles, Ground Weapons, Interactive Props/Balls, Pickups & Animals)

## Goal
Extend the live-verified GTA VI 1.0.2.1 (`vodka.exe`, `sixm-adapter-vodka`, `sixm-server`) spawning pipeline so that **every major interactable entity class** in GTA VI can be spawned on demand via `/api/admin/*` and **visually verified with live 1920x1080 in-game before/after screenshots** (following Rule 7: ensure `vodka.exe` is foreground & fitted 1:1 to 1920x1080 before every screenshot):

1. **All Vehicle Types near Jason (`Todo 1`):**
   - Wire all 8 binary-verified `VEHICLE::IS_THIS_MODEL_A_*` natives (`CAR` `0x04A898A0`, `BIKE` `0x04A89780`, `BICYCLE` `0x04A896C0`, `QUADBIKE` `0x04A899C0`, `BOAT` `0x04A897E0`, `HELI` `0x04A89900`, `PLANE` `0x04A89960`, `BUS` `0x04A89840`).
   - Extend `resolve_live_vehicle_model_hash64()` in `sixm-adapter-vodka/src/driver.rs` to classify live 64-bit models from `CModelInfo` (`0x076D5CD0`) by category (`car`, `bike`, `bicycle`, `quadbike`, `boat`, `heli`, `plane`, `bus`) and accept category selectors in `POST /api/admin/spawn-vehicle`.
   - Spawn and visually photograph each available vehicle category right next to Jason.

2. **All Weapon Types on the Ground near Jason (`Todo 2`):**
   - Implement ground weapon spawning using binary-verified `WEAPON::_CREATE_WEAPON_OBJECT_ASYNC` (`0x04A803B0`, 20-slot ABI with `safe_th`) and/or `OBJECT::CREATE_PICKUP` (`0xC22A05A7045F73AF`) / `WEAPON::MAKE_PED_DROP_WEAPON` (`0x04A8BCE0`).
   - Add `POST /api/admin/spawn-ground-weapon` (and `AdminAction::SpawnGroundWeapon`) supporting Pistol, Shotgun, SMG, Assault Rifle, Sniper, Heavy, and Melee weapon types.
   - Spawn a visible row of multiple weapon categories directly on the ground in front of Jason and visually verify with live screenshots.

3. **Interactive Props, Sports Balls & Lootable Pickups near Jason (`Todo 3`):**
   - Disassemble and wire `OBJECT::CREATE_OBJECT` (`0x62D7F2A8EC299D67`), `OBJECT::CREATE_PICKUP` (`0xC22A05A7045F73AF`), and `OBJECT::_CREATE_KIT_OBJECT_ASYNC` (`0x38DF8677F06E106C`) with validated `safe_th`.
   - Add `POST /api/admin/spawn-object` / `POST /api/admin/spawn-pickup` (and corresponding `AdminAction` variants) + live 64-bit prop hash lookup in `CModelInfo` (`0x076D5CD0`) for dynamic physics props (basketballs, soccer/beach balls, crates/barrels/chairs) and GTA VI pickups (`pickup_health_standard`, `pickup_ammo_rifle`, consumables/tools from `items_and_pickups.json`).
   - Spawn interactive balls, physics objects, and lootable pickups right in front of Jason and visually verify on-screen.

4. **Animals / Wildlife near Jason (`Todo 4`):**
   - Wire binary-verified `PED::_CREATE_PED_WITH_FLAGS` (`0x04BC9040`, packed-`Vector3` at `+0x08..+0x17`, `safe_th` at `+0x58`) + 64-bit ped/animal model resolution from `CModelInfo` (`0x076D5CD0`) matching `peds_and_animals.json` (264 GTA VI `animal_peds`: alligators, dogs, birds, deer, boars, frogs, etc.).
   - Extend `POST /api/admin/spawn-ped` to support animal species / model hashes and spawn multiple distinct wildlife species right beside Jason with zero crashes.
   - Visually verify animals standing/moving next to Jason in 1920x1080 live screenshots.

5. **Businesses, Properties, Character Stats & Jason↔Lucia Relationships (`Todo 5`):**
   - Expose & verify full `/api/admin/*` endpoints on `sixm-server` (CON-7 server-only behind Bearer auth):
     - `POST /api/admin/assign-business` & `POST /api/admin/assign-property` (backed by `properties_and_businesses.json` + persistent SQLite ownership + live map/blip/in-game state sync).
     - `POST /api/admin/character-stats` (Criminal Profile, Sleep, Nutrition, Calories, Body Shape, Muscle, Body Fat, Strength, Stamina, Shooting, Driving, Flying, Stealth — backed by GTA VI `STATS::STAT_SET_*` / inventory/character state).
     - `POST /api/admin/relationship` (Jason↔Lucia relationship/trust/bond & inter-character relationship groups via `PED::SET_RELATIONSHIP_BETWEEN_GROUPS` / character relationship stats).
   - Live verify all endpoints on `vodka.exe` (1920x1080) with before/after screenshots of the `JASON & LUCIA` stats screen and ownership state, plus full `cargo test`.

## Architecture & Constraints
- **CON-1:** All RAGE 9 / VODKA native RVAs and memory layouts stay strictly inside `sixm-adapter-vodka`.
- **CON-2:** Never modify `Game/` files; stage compiled DLL in `%LOCALAPPDATA%\LeonidaRP\staging\mods\` and `VodkaLauncher\mods\`.
- **CON-7:** All `/api/admin/*` routes stay strictly on `sixm-server` behind Bearer auth (`SIXM_ADMIN_TOKEN`).
- **Rule 7:** Always verify `vodka.exe` is foreground (`Minimize+Restore` if needed) and fitted 1:1 (`SetProcessDPIAware` + `MoveWindow(0,0,1920,1080)`) before capturing visual proof screenshots.
