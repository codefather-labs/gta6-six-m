# SixM Server Admin HTTP API Reference (`CON-7`)

All `/api/admin/*` endpoints live **strictly on `sixm-server`** (default `http://127.0.0.1:7777`) behind Bearer token authentication (`SIXM_ADMIN_TOKEN`). Per **CON-7**, end-user client binaries (`sixm-desktop`, `sixm-launcher`, `nui-ui`, `sixm-adapter-vodka`) never expose, proxy, or embed admin credentials or admin routes.

A dedicated server-only **Admin Web Dashboard** exposing every endpoint below with interactive controls is served directly by `sixm-server` at `GET /admin` (and `GET /admin/`).

## Two-Layer Zero-Trust In-Game Admin Security (`CON-7` Amendment + `AC-ADMIN-01`)
1. **Layer 1 (Client Rendering Gate):** `accounts.is_admin` (SQLite, default `false`, configurable via `server.toml` `admin_usernames`, `SIXM_ADMIN_USERS`, or `POST /api/admin/accounts/role`) is sent in `ServerMessage::AuthResult`. The GTA V-style in-game Admin Trainer Overlay (`nui-ui`) is **never rendered** when `is_admin == false`.
2. **Layer 2 (Server Enforcement + Instant Auto-Ban):** Every `ClientMessage::AdminInvoke` arriving over WebSocket is verified against `session.is_admin == true`. Any non-admin attempting to invoke it is **immediately banned** (`AC-ADMIN-01`, score 100, persisted in SQLite `bans`), disconnected via `kick_tx`, and rejected on reconnect.

## Custom Spawn Points & Account Roles

| Method & Path | Purpose |
|---|---|
| `GET /admin` | Server-only Admin Web Dashboard HTML (per-player & global control of all `/api/admin/*` endpoints) |
| `GET /api/admin/spawn-points` | List all server custom spawn points persisted in SQLite (`custom_spawn_points`) |
| `POST /api/admin/spawn-points` | Save a custom spawn point (captures target player's live `(x, y, z, heading)` or explicit coords) |
| `DELETE /api/admin/spawn-points/{id}` | Delete a saved custom spawn point by UUID |
| `GET /api/spawn-points` | Public read-only list of server custom spawn points |
| `GET /api/admin/accounts` | List registered accounts (`is_admin`) and online player summaries |
| `POST /api/admin/accounts/role` | Grant or revoke `is_admin` for `{ "username": "...", "is_admin": true/false }` with live session sync |

## Authentication

Every `/api/admin/*` request must include:

```http
Authorization: Bearer <SIXM_ADMIN_TOKEN>
Content-Type: application/json
```

All mutation endpoints return `200 OK` with `{ "ok": true, ... }` or `400/401/404` with `{ "ok": false, "message" | "error": "..." }`.

---

## 1. Entity Spawning (Vehicles, Weapons, Props, Pickups, Peds & Wildlife)

### `POST /api/admin/spawn-vehicle`
Spawn any GTA VI 1.0.2.1 vehicle near the player or at explicit coordinates. Resolves 64-bit hashes against the live `CModelInfo` table (`0x076D5CD0`) and classifies all 8 vehicle categories via `VEHICLE::IS_THIS_MODEL_A_*`.

| Field | Type | Required | Description |
|---|---|---|---|
| `model` | string | yes | Catalog name, hex hash (`0x...`), or category preset: `category:car`, `category:bike`, `category:bicycle`, `category:quadbike`, `category:boat`, `category:heli`, `category:plane`, `category:bus` |
| `x`, `y`, `z`, `heading` | float | no | World coordinates (defaults to 4.5m in front of player) |
| `mod_kit`, `livery` | int | no | Optional vehicle mod kit / livery index |
| `mod_hashes` | string[] | no | Optional mod hex hashes |
| `session_id` | UUID | no | Target session (defaults to active player session) |
| `probe_id` | string | no | Optional telemetry probe ID |

### `POST /api/admin/delete-vehicle`
Deletes the last admin-spawned vehicle (`VEHICLE::DELETE_VEHICLE`). Body: `{ "session_id": null }`.

### `POST /api/admin/spawn-ground-weapon`
Spawns a physical, lootable weapon directly onto the ground near the player (via `WEAPON::_GIVE_WEAPON_TO_PED_WITH_OPTIONS` + `WEAPON::MAKE_PED_DROP_WEAPON` `0x04A8BCE0` + `ENTITY::SET_ENTITY_COORDS_NO_OFFSET`).

| Field | Type | Required | Description |
|---|---|---|---|
| `weapon` | string | yes | Weapon name (`ak47`, `shotgun`, `rpg`, `mg`, `bat`, etc.) or hex hash (`0x...`) |
| `x`, `y`, `z` | float | no | Ground placement coordinates |
| `session_id`, `probe_id` | UUID/string | no | Optional target session & probe ID |

### `POST /api/admin/give-weapon` / `POST /api/admin/weapon`
Gives a weapon (with optional ammo and attachments) directly to the player ped.

### `POST /api/admin/spawn-object`
Spawns an interactive world prop, tool, consumable, or dynamic `CModelInfo` object near the player (`OBJECT::_CREATE_KIT_OBJECT_ASYNC` `0x03E838F0` for kit items; `STREAMING::REQUEST_MODEL` + `OBJECT::CREATE_OBJECT` `0x04C12A70` for world props).

| Field | Type | Required | Description |
|---|---|---|---|
| `model` | string | yes | Kit presets: `crowbar`, `parachute`, `scanner`, `screwdriver`, `key_cloner`, `slim_jim`, `cutoff_tool`, `snap_gun`, `beer`, `coffee`, `soda`, `energy_drink`, `protein_shake`; Dynamic world prop presets: `prop`, `ball`, `basketball`, `crate`, `barrel`; or hex hash (`0x...`) |
| `x`, `y`, `z` | float | no | World coordinates |
| `dynamic` | bool | no | Physics-enabled dynamic object (default `true`) |
| `is_kit_item` | bool | no | Force kit-item async path for custom hex hashes |

### `POST /api/admin/spawn-pickup`
Spawns a lootable world pickup (`OBJECT::CREATE_PICKUP` `0x04C12CA0`).

| Field | Type | Required | Description |
|---|---|---|---|
| `pickup` | string | yes | `health`, `ammo_rifle`, `ammo_pistol`, `ammo_shotgun`, `ammo_smg`, `ammo_sniper`, `ammo_mg`, `money`, `grenade`, `molotov`, `generic`, or hex hash |
| `amount` | int | no | Pickup amount (default `120`) |
| `x`, `y`, `z` | float | no | World coordinates |

### `POST /api/admin/spawn-ped`
Spawns a remote NPC/bot clone (`PED::_CLONE_PED_ASYNC` `0x04BC8A50`) or any ped/animal species (`STREAMING::IS_MODEL_A_PED` + `REQUEST_MODEL` + `HAS_MODEL_LOADED` + `PED::_CREATE_PED_WITH_FLAGS` `0x04BC9040`).

| Field | Type | Required | Description |
|---|---|---|---|
| `species` | string | no | Wildlife preset: `alligator`, `dog`, `boar`, `deer`, `flamingo`, `bear`, `panther`, `iguana`, `raccoon`, `shark`, `horse`, `chicken`, `frog` |
| `model_hash` | u32 | no | Explicit ped model hash (`0` or `0x1580ce30` clones local Jason) |
| `position` | `{x,y,z}` | no | Explicit world coordinates |
| `heading` | float | no | Facing heading in radians |

---

## 2. Ownership (Businesses, Properties, Vehicles) & Economy

### `POST /api/admin/assign-business`
Assigns a catalog business (from `framework/data/catalog/properties_and_businesses.json`, 175 businesses + 44 gang operations/banks) to a player and persists it to SQLite.

```json
{ "player": "Jason Duval", "id": "business_id_or_name" }
```

### `POST /api/admin/assign-property`
Assigns a catalog property (35 properties, e.g. `property_apartment_bayside`, `property_bil_penthouse`) to a player and persists it to SQLite.

```json
{ "player": "Jason Duval", "id": "property_apartment_bayside" }
```

### `POST /api/admin/assign-vehicle`
Assigns a validated catalog vehicle (+ optional mods) to a player's garage in SQLite.

### `POST /api/admin/money`
Sets or adjusts player pocket cash (`INVENTORY::_INVENTORY_ADD_ITEM_WITH_GUID` `currency_cash` `0x7C407083` into Pocket Cash slot `0xA1768710`).

---

## 3. Character Stats & Inter-Character Relationships

### `POST /api/admin/character-stats`
Mutates character attributes & temperament live in GTA VI (`PED::SET_PED_MAX_HEALTH` `0x04BD9830`, `PED::_FORCE_SET_PED_ARMOUR_ON_BODY_PART` `0x04BCA200`, `PED::CHANGE_PED_STAMINA` `0x04BC75B0`, `PLAYER::_SET_STORY_CHARACTER_TEMPERAMENT_VALUE` `0x04508D50`).

| Field | Type | Required | Description |
|---|---|---|---|
| `character` | string | no | `"jason"` (default), `"lucia"`, or hex hash |
| `max_health` | int | no | Max ped health (e.g. `200`, `300`) |
| `armour` | float | no | Torso armour value (`0.0`..`100.0`) |
| `stamina_delta` | float | no | Stamina delta (`-100.0`..`100.0`) |
| `temperament` | float | no | Story character temperament float value |

### `POST /api/admin/relationship`
Mutates Jason↔Lucia protagonist relationship level/state (`PLAYER::_SET_RELATIONSHIP_VALUE` `0x04508950`, `PLAYER::_SET_RELATIONSHIP_STATE` `0x04508860`), persistent character relationship scores (`PERSCHAR::_SET_PERSCHAR_RELATIONSHIP_SCORE` `0x04507090`), and ped relationship groups (`PED::SET_RELATIONSHIP_BETWEEN_GROUPS` `0x04BDB410`).

| Field | Type | Required | Description |
|---|---|---|---|
| `level` | int | no | Protagonist Jason↔Lucia relationship level (e.g. `100`) |
| `state` | int | no | Protagonist relationship state integer |
| `perschar` | string | no | Persistent character (`"lucia"`, `"jason"`, or hex hash) |
| `perschar_score` | int | no | Persistent character relationship score |
| `group_relationship` | int | no | `0`=Companion, `1`=Respect, `2`=Like, `3`=Neutral, `4`=Dislike, `5`=Hate |
| `group1`, `group2` | string | no | Hex hashes of relationship groups |

---

## 4. Player, World, Apparel, Phone & Mission Controls

| Method & Path | Purpose |
|---|---|
| `GET /api/admin/catalog` | Returns server catalog summary |
| `POST /api/admin/teleport` | Teleport player to `{ x, y, z, heading }` |
| `POST /api/admin/health` | Set player health (`ENTITY::SET_ENTITY_HEALTH`) |
| `POST /api/admin/damage` | Apply damage (`PED::APPLY_DAMAGE_TO_PED`) |
| `POST /api/admin/invincible` | Toggle invincibility (`SET_ENTITY_INVINCIBLE` + `SET_PLAYER_INVINCIBLE`) |
| `POST /api/admin/clock` | Set world clock `{ hours, minutes, seconds }` |
| `POST /api/admin/weather` | Set world weather preset |
| `POST /api/admin/wanted` | Clear/set wanted level |
| `POST /api/admin/action` | Trigger ped task/action (`jump`, etc.) |
| `POST /api/admin/equip-apparel` | Equip outfit/apparel collection items |
| `POST /api/admin/missions/suppress` | Toggle CON-4 story/mission suppression |
| `POST /api/admin/scripts/list` | List active RAGE script threads |
| `POST /api/admin/scripts/terminate` | Terminate a named RAGE script thread |
| `POST /api/admin/blips/type` | Enable/disable map blip types |
| `POST /api/admin/phone/state` | Control in-game mobile phone state/mode |
| `POST /api/admin/probe/record` | Record a probe result |

---

## 5. Anti-Cheat, Bans, Security & Resource Runtime (`CON-8`, P1.3)

| Method & Path | Purpose |
|---|---|
| `GET /api/admin/anticheat/rules` | List active async anti-cheat validation rules |
| `GET /api/admin/anticheat/violations` | Query recent anti-cheat violation verdicts |
| `GET /api/admin/bans` / `POST /api/admin/bans` | List or add player bans |
| `POST /api/admin/bans/unban` | Unban a player |
| `POST /api/admin/security/rotate-keys` | Rotate per-session ephemeral HMAC-SHA256 command keys (`CON-8`) |
| `GET /api/admin/resources` | List loaded Lua/JS/Rust gamemode resources |
| `POST /api/admin/resources/{name}/start` | Start a resource |
| `POST /api/admin/resources/{name}/stop` | Stop a resource |
| `POST /api/admin/resources/{name}/restart` | Hot-restart a resource |
| `GET /ws/resource` | Resource SDK WebSocket bridge |
