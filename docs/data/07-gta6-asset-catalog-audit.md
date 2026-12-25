# 07 — GTA VI (RAGE 9 1.0.2.1) Asset, Entity & Identifier Catalog Audit

**Status:** Verified & Cataloged  
**Game Build:** GTA VI 1.0.2.1 (`game_scarlett_master.exe`, RAGE 9 Scarlett amd64)  
**Catalog Root:** [`framework/data/catalog/`](../../framework/data/catalog/catalog_index.json)  
**Sources:** Local shipped `Game/` binary & RPF9 audit + `NotHGM/gta6-hash-database` (GTA VI 1.0.2.1 structured hash tables).

---

## 1. Purpose & Framework Integration

To enable gamemode-agnostic spawning, economy, vehicle tuning, inventory, wildlife, housing/business ownership, and zone-based gameplay in **SIXM**, the framework ships a curated, versioned JSON catalog under `framework/data/catalog/`.

All identifiers use canonical 32-bit Jenkins/JOAAT hashes (`0x` lowercase hex) alongside human-readable model/item names, display labels, classes, and world coordinates where available.

---

## 2. Master Catalog Inventory

| Catalog File | Domain | Key Counts |
|---|---|---|
| [`catalog_index.json`](../../framework/data/catalog/catalog_index.json) | Master Index | 7 domain catalogs + 6,831 native DB reference |
| [`vehicles.json`](../../framework/data/catalog/vehicles.json) | Vehicles & Classes | **324** vehicles across **12** classes (231 compendium entries) |
| [`vehicle_tuning.json`](../../framework/data/catalog/vehicle_tuning.json) | Vehicle Mods, Colours & Plates | **55** vehicle mods, **12** specs, **151** colours, **14** plates |
| [`weapons_and_ammo.json`](../../framework/data/catalog/weapons_and_ammo.json) | Weapons, Attachments & Ammo | **112** weapons, **79** weapon specs, **170** kits, **711** weapon mods, **79** ammo, **116** damage mods, **100** accuracy profiles |
| [`peds_and_animals.json`](../../framework/data/catalog/peds_and_animals.json) | Peds, Characters & Wildlife | **2,714** peds, **264** animal/creature peds (`cr*_`), **211** animal tuning profiles, **17** playable/story characters, **108** capsules |
| [`properties_and_businesses.json`](../../framework/data/catalog/properties_and_businesses.json) | Housing, Garages, Stores & Banks | **35** properties, **18** garages, **175** businesses/stores, **44** gang operations & banks |
| [`world_areas_and_radio.json`](../../framework/data/catalog/world_areas_and_radio.json) | Leonida Map Areas, Zones & Radio | **199** named areas (with `world_x, world_y`), **200** traffic zones, **29** radio stations |
| [`items_and_pickups.json`](../../framework/data/catalog/items_and_pickups.json) | Pickups, Items, Collectibles & Apparel | **768** pickups, **38** consumables, **12** tools, **9** phones, **34** cosmetics, **12** grooming, **3** currencies, **3** documents, **21** door tuning, **1,012** collectibles, **4,573** garments (count) |

---

## 3. Domain Breakdown & Examples

### 3.1 Vehicles (`vehicles.json`)
- **324** distinct vehicle models with `hash`, `model`, `display_name`, `make`, `class`, and `compendium_key`.
- **12 Compendium Classes:**
  - Bikes (29), Sedans (29), Watercraft (28), Muscle Cars (26), SUVs (23), Coupes (18), Pickups (17), Aircraft (16), Vans (14), Sports (13), Supercars (9), Utility (9).
- **Sample Supercars:**
  - `zorrusso` — *Zorrusso* (Granforma, `0xd757d97d`)
  - `cheetah2` — *'95 Cheetah* (Grotti, `0x0d4e5f4d`)
  - `italirsx` — *Itali RSX* (Grotti, `0xbb78956a`)
  - `infernus2` — *'96 Infernus* (Pegassi, `0xac33179c`)
  - `tempesta` — *Tempesta* (Pegassi, `0x1044926f`)
  - `vitello` — *Vitello* (Pegassi, `0x78529595`)

### 3.2 Vehicle Tuning & Upgrades (`vehicle_tuning.json`)
- **55** `vehiclemod_*` entries (e.g., `vehiclemod_brakedisc_sport_001` `0x83dc4aa8`, `vehiclemod_cmn_bonnet_catch_02` *Pinned Catches* `0x859b862b`, `vehiclemod_cmn_plaque_lr_10` *Vice City Car Club Alternate Plaque* `0x13cdd65c`, `vehiclemod_cmn_respray_eng_exh_tips_metal_chrome` `0xe7481c10`).
- **12** `vehiclespec_*` configurations, **151** paint/colour hashes (`vehicle_colour`), and **14** license plate styles (`vehicle_plate`).

### 3.3 Weapons, Kits, Attachments & Ammo (`weapons_and_ammo.json`)
- **112** core weapon hashes + **79** named `weaponspec_*` entries:
  - `weaponspec_autorifle_assault_default` — *Kozlov KZ-59* (`0x5dd5e66d`)
  - `weaponspec_autorifle_carbine_default` — *Duke 556* (`0x298d4e30`)
  - `weaponspec_autorifle_special_default` — *Vom Feuer VF-G1* (`0xb371b958`)
  - `weaponspec_heavy_combatmg_default` — *AdB M350* (`0xd1882243`)
- **711** `weaponmod_*` attachments (barrels, flashlights, covers, optics, grips, magazines, suppressors) + **170** `weaponkit_*` presets + **79** ammo hashes + **116** damage modifiers + **100** accuracy profiles.

### 3.4 Peds, Characters & Animals (`peds_and_animals.json`)
- **2,714** total ped hashes (human NPCs, story characters, and wildlife).
- **264** animal/wildlife ped models — GTA VI uses taxonomic `cr<class>_` prefixes:
  - `cra_*` — Amphibians (e.g. `cra_frog_bullamerican_m_00` `0xc2d5b90a`, `cra_toad_cane_m_00` `0xec77e8d3`)
  - `crb_*` — Birds (e.g. `crb_anhinga_anhinga_m_00`, `crb_cardinal_northern_m_00`, `crb_crow_american_m_00`, `crb_duck_mottled_m_00`)
  - `crm_*` / `crr_*` / `crf_*` — Mammals, Reptiles (alligators, iguanas, snakes), Marine life.
- **211** `animal_tuning` behavior profiles + **17** playable/story `character_*` entries.

### 3.5 Properties, Garages, Businesses & Banks (`properties_and_businesses.json`)
- **35** `property_*` entries (apartments, penthouses, cash storages, impounds: e.g. `property_apartment_bayside` `0x3bbf01dd`, `property_bil_penthouse` `0x01c675fb`, `property_impound_ambrosia` `0xd6b5e984`).
- **18** `garage_*` entries (including container garages & impound).
- **175** robbery/commercial business locations across 13 types:
  - `convenience` (71), `fastfood` (21), `jewelry` (20), `pawn` (15), `liquor` (14), `fleeca` (8), `payday` (7), `lombank` (6), `shorefront` (6), `ammunation` (2), `otherbank` (2), `deli` (2), `kiosk` (1).
- **44** `gang_operations_and_banks` entries (e.g., *Bank (Druthers)*, *Bank (Fleeca VCIA)*).

### 3.6 World Areas, Traffic Zones & Radio (`world_areas_and_radio.json`)
- **199** named Leonida areas with world coordinates (`world_x`, `world_y`, `zone_area_km2`), e.g. `airport` (`-2481.7, -702.6`), `ambrosiaraceway` (`-2944.8, 4721.8`), `casino` (`-3976.1, 761.3`), `panosplaza` (`-319.7, 719.2`).
- **200** traffic zone centroids with `base_z` and `height`.
- **29** radio stations (e.g. *AfroBank FM*, *Back Country Radio*, *CircoLoco Records Radio*, *Cocoteo FM*, *Dirty South Classics*).

### 3.7 Items, Pickups, Collectibles & Apparel (`items_and_pickups.json`)
- **768** world `pickup` hashes, **38** consumables, **12** tools, **9** phones, **34** cosmetics, **12** grooming items, **3** currencies, **3** documents, **21** door tuning entries, **1,012** collectibles, and **4,573** garment items (summarized by prefix count to keep repo size lean).

---

## 4. Newly Binary-Verified RAGE 9 1.0.2.1 Natives (for Catalog Spawning & Event Discovery)

Cross-checked against `D:\gta6\Grand Theft Auto VI\Game\game_scarlett_master.exe` via `.text` `48 B9 <le64 hash>` + `.pdata` function entry lookup (bringing total binary-verified natives from 60 to **69**):

| Namespace | Native Name | 64-bit Hash | `.text` Function RVA | Purpose |
|---|---|---|---|---|
| `SCRIPT` | `GET_EVENT_DATA` | `0xB43C52820BB931FC` | `0x029CC370` | Catch-all game event discovery (`journal#37`) |
| `SCRIPT` | `GET_EVENT_EXISTS` | `0x5071F60BB354A77E` | `0x03E88A30` | Catch-all game event discovery (`journal#37`) |
| `ENTITY` | `GET_ENTITY_MODEL` | `0x6DEF2C9A2589560C` | `0x03C0A460` | Resolve entity model hash against catalog |
| `ENTITY` | `GET_ENTITY_VELOCITY` | `0x27306B56B7FA2D4E` | `0x03C0AAB0` | Physics/velocity telemetry & anti-cheat |
| `STREAMING` | `REQUEST_MODEL` | `0x9DB903CF05D701C5` | `0x04461060` | Stream vehicle/ped/animal/prop model before spawn |
| `STREAMING` | `HAS_MODEL_LOADED` | `0x622A2E49ED7C4747` | `0x044695E0` | Poll model streaming completion |
| `STREAMING` | `SET_MODEL_AS_NO_LONGER_NEEDED` | `0xD742B065B5269106` | `0x04460770` | Release streamed model refcount |
| `VEHICLE` | `DELETE_VEHICLE` | `0x73B58F071DF56F62` | `0x04A80530` | Despawn vehicle entity |
| `VEHICLE` | `SET_VEHICLE_MOD_KIT` | `0x3A33F4F946FA55EE` | `0x04A93DF0` | Enable vehicle tuning/mod kit before applying mods |
