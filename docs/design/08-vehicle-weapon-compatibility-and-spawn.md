# 08 — Vehicle & Weapon Compatibility Matrix, Crash-Safe Admin Spawning & Live Matrix Probe

**Status:** Planned  
**Builds on:** `06-admin-control-api.md` (`journal#40..#52`), `07-gta6-asset-catalog-audit.md` (`journal#53`)  
**Constraint Alignment:** CON-1 (Core Agnosticism — all RAGE 9 Scarlett native bindings live strictly in `sixm-adapter-vodka`), CON-6 (Hybrid Two-Layer Event & Callback System).

---

## 1. Motivation & Goals

1. **Per-Vehicle Tuning Linkage (`vehicle_compatibility.json`):** Link every vehicle model (324 models across 12 classes) to its compatible tuning mods (`vehiclemod_*`), presets (`vehiclespec_*`), colours (`vehicle_colour`), plates (`vehicle_plate`), and runtime-verified mod slots so the Admin API knows exactly which tuning options are safe for each vehicle and prevents crash-inducing combinations.
2. **Per-Weapon Attachment Linkage (`weapon_compatibility.json`):** Link every weapon (79 `weaponspec_*` + 112 `weapon` hashes across 62 families) to its compatible `weaponmod_*` attachments (711/711 statically matched, 0 unmatched), `weaponkit_*` presets (170), and `ammo` types, grouped by slot (`barrel`, `grip`, `mag`, `optic`, `flash`, `muzzle`, `accs`, `camo`, `kit`).
3. **Crash-Safe Admin Spawn & Equip API:** Add `POST /api/admin/spawn-vehicle` and `POST /api/admin/give-weapon` in `sixm-server` with strict compatibility-matrix validation (HTTP `400` on incompatible mod/attachment unless `force_probe: true`), plus read-only catalog inspection endpoints (`GET /api/catalog/vehicles`, `GET /api/catalog/vehicles/:model/tuning`, `GET /api/catalog/weapons`, `GET /api/catalog/weapons/:weapon/mods`).
4. **Apparel, Clothing & Jewelry Linkage (`apparel_compatibility.json`):** Distill all **4,573** `garment_*` + **34** `cosmetic_*` + **12** `groom_*` items by body type (`mr1` male / `fr1` female / universal) and slot (tops, bottoms, footwear, jewelry, watches, glasses, hats, armor, bags), and equip safely via binary-verified RAGE 9 outfit collection natives (`MISC::_COPY_PED_OUTFIT_TO_COLLECTION` `0x03E83710`, `_INSERT_OUTFIT_COLLECTION_ITEM` `0x03E82810`, `_REMOVE_CONFLICTING_OUTFIT_COLLECTION_ITEMS` `0x03E8EF60`, `_FORCE_APPLY_OUTFIT_FROM_COLLECTION_TO_PED` `0x03E84630`, `_RELEASE_OUTFIT_COLLECTION` `0x03E8EE50`) and `POST /api/admin/equip-apparel`.
5. **Property, Garage, Business & Vehicle Ownership (`POST /api/admin/assign-business`, `/assign-property`, `/assign-vehicle`):** Reverse-engineer `MISC::_GET_PROPERTY_INFO` (`0x0445E990`) + `INVENTORY::_INVENTORY_ADD_ITEM_BY_GUID` (`0x03E89270`) / `_INVENTORY_EQUIP_ITEM_WITH_GUID` (`0x03E89DC0`) and implement authoritative server-side ownership assignment in `sixm-server` (linking any player to any of the 35 properties, 18 garages, 175 businesses, 44 banks/gang ops, and owned vehicles) with `GET /api/player/assets`.
6. **Live Multi-Entity Stress Probe:** Build a crash-tolerant live probe runner that spawns **20–30 diverse vehicles** near the player with varying tuning kits/mods, equips **20–30 diverse weapons** with varying attachment configs, and tests **20+ clothing/jewelry items** + business/property assignment in live GTA VI (1.0.2.1), writing a pre-call breadcrumb log so any crash immediately identifies the exact offending hash, and persisting all verified compatibility results back into the catalog JSONs.

---

## 2. Static + Runtime Compatibility Schemas

### 2.1 `framework/data/catalog/vehicle_compatibility.json`
```json
{
  "schema_version": 1,
  "vehicles": {
    "italirsx": {
      "hash": "0xbb78956a",
      "display_name": "Itali RSX",
      "make": "Grotti",
      "class": "Supercars",
      "allowed_mod_hashes": ["0x83dc4aa8", "..."],
      "allowed_spec_hashes": [],
      "universal_mod_hashes": ["0x859b862b", "..."],
      "probe_status": "untested | safe | partial | crash_risk",
      "verified_mods": [],
      "rejected_mods": [],
      "last_probed_at": null
    }
  }
}
```

### 2.2 `framework/data/catalog/weapon_compatibility.json`
```json
{
  "schema_version": 1,
  "weapons": {
    "weaponspec_autorifle_assault_default": {
      "hash": "0x5dd5e66d",
      "family": "autorifle_assault",
      "label": "Kozlov KZ-59",
      "mods_by_slot": {
        "barrel": [{ "hash": "0xaaed2f06", "name": "weaponmod_autorifle_assault_barrel_regular_01", "label": "16\" Standard" }],
        "accs": [{ "hash": "0xc5495d25", "name": "weaponmod_autorifle_assault_accs_flash_01", "label": "Brighthour Tactical" }]
      },
      "kits": [],
      "probe_status": "untested | safe | partial | crash_risk",
      "verified_attachments": [],
      "rejected_attachments": [],
      "last_probed_at": null
    }
  }
}
```

---

## 3. Protocol & Adapter Architecture

### 3.1 `sixm-protocol` Additions
- `AdminAction::SpawnVehicle { model_hash: u32, x: f32, y: f32, z: f32, heading: f32, mod_kit: Option<i32>, mod_hashes: Vec<u32>, primary_colour: Option<i32>, secondary_colour: Option<i32>, livery: Option<i32>, delete_previous: bool }`
- `AdminAction::DeleteSpawnedVehicle`
- `AdminAction::GiveWeaponWithMods { weapon_hash: u32, ammo: i32, attachment_hashes: Vec<u32>, equip_now: bool }`
- `ProbeOutcomeDto { probe_id: String, domain: String, target_hash: u32, mod_hashes: Vec<u32>, accepted_mods: Vec<u32>, rejected_mods: Vec<u32>, spawned_ok: bool, note: String }`

### 3.2 `sixm-adapter-vodka` Native Pipeline (RAGE 9 1.0.2.1)
Exact machine-code ABIs verified from `Game/game_scarlett_master.exe` before invoking:
- **Vehicle Streaming & Spawning:** `VEHICLE::_VEHICLE_IS_VALID_MODEL_HASH` (`0x04A96E20`), `STREAMING::REQUEST_MODEL` (`0x04461060`), `STREAMING::HAS_MODEL_LOADED` (`0x044695E0`), `VEHICLE::_CREATE_VEHICLE_ASYNC` (`0x04A801F0`), `VEHICLE::SET_VEHICLE_ON_GROUND_PROPERLY` (`0x04A94020`), `VEHICLE::SET_VEHICLE_MOD_KIT` (`0x04A93DF0`), `VEHICLE::_GET_MOD_ITEMS_FOR_SLOT` (`0x04A84430`), `VEHICLE::SET_VEHICLE_LIVERY` (`0x04A8C7D0`), `VEHICLE::DELETE_VEHICLE` (`0x04A80530`), `STREAMING::SET_MODEL_AS_NO_LONGER_NEEDED` (`0x04460770`).
- **Weapon & Attachment Probing:** `WEAPON::_GIVE_WEAPON_TO_PED_WITH_OPTIONS` (`0x04A87F20`), `WEAPON::_GET_PED_EQUIPPED_WEAPON_GUID` (`0x04A85010`), `WEAPON::_CAN_WEAPON_GUID_ACCEPT_COMPONENT` (`0x04A7F750`), `WEAPON::_ADD_WEAPON_OBJECT_COMPONENTS` (`0x04A7E7C0`), `WEAPON::SET_CURRENT_PED_WEAPON` (`0x04A8ECA0`).
- **Pre-Call Crash Breadcrumb:** Before every spawn/mod native call, flush a single JSON line (`{ts, action, model_hash, mod_hashes}`) to `sixm_probe_breadcrumb.jsonl` so even a hard game crash pinpoints the exact offending hash.

---

## 4. Verification & Planned Callbacks

1. `sixm-compat-catalog`: Static linkage generator + validation tests verifying 324 vehicles & 711/711 weapon mods linked with 0 orphans.
2. `sixm-compat-proto`: Round-trip JSON & MsgPack tests for `SpawnVehicle`, `DeleteSpawnedVehicle`, `GiveWeaponWithMods`.
3. `sixm-compat-vodka`: Mocked `NativeInvoker` tests verifying async model streaming state machine, mod kit application, `_CAN_WEAPON_GUID_ACCEPT_COMPONENT` gating, and pre-call breadcrumb logging.
4. `sixm-compat-server`: Live E2E HTTP tests verifying `/api/catalog/vehicles/:model/tuning`, `/api/catalog/weapons/:weapon/mods`, rejection (`400`) of invalid tuning/attachment combos, and valid dispatch of `POST /api/admin/spawn-vehicle` & `POST /api/admin/give-weapon`.
5. `sixm-compat-live-probe`: Live GTA VI probe across 20–30 diverse vehicles and 20–30 diverse weapons with multiple tuning/attachment configs, confirming zero crashes and persisting verified results to `vehicle_compatibility.json` & `weapon_compatibility.json`.
