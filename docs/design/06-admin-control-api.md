# Design 06 — SIXM Admin Control & State-Mutation API

> Builds on `CON-1` (adapter isolation), `CON-6` (Hybrid Event/Callback System), `docs/design/05-game-telemetry-and-events.md`, `journal#24`, and `journal#40`.

## 1. Objective

Provide a complete, gamemode-agnostic **Admin Control & State-Mutation HTTP API** in `sixm-server` backed by `ServerMessage::AdminCommand(AdminAction)` and 60 binary-verified RAGE 9 (`1.0.2.1`) native handlers in `sixm-adapter-vodka`, enabling both:
1. Full server-side gameplay administration (teleport, health, damage, invincibility, wanted level, weapons, world clock, velocity/jump/freeze/tasks, RP money).
2. Autonomous end-to-end live verification of every SIXM callback (`on_fly`, `on_jump`, `on_ragdoll`, `on_take_hit`, `on_take_damage`, `on_die`, `on_respawn`, `on_weapon_change`, `on_wanted_level_change`, `on_idle`) without requiring manual controller input.

## 2. Protocol Contract (`sixm-protocol`)

```rust
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum AdminAction {
    SetHealth { health: u16 },
    ApplyDamage { health_damage: u16, armor_damage: u16 },
    SetInvincible { invincible: bool },
    SetClockTime { hours: u8, minutes: u8, seconds: u8 },
    ClearWantedLevel,
    SetWantedDisabled { disabled: bool },
    SetMaxWantedLevel { max_level: u8 },
    SetCurrentWeapon { weapon_hash: u32, equip_now: bool },
    TaskJump,
    SetVelocity { velocity: Vec3 },
    FreezePosition { frozen: bool },
    ClearTasks,
}
```
Delivered via `ServerMessage::AdminCommand { target_entity_id: Option<Uuid>, action: AdminAction }`.

## 3. Binary-Verified State-Mutating RAGE 9 1.0.2.1 Natives (10 New, 60 Total)

| Native | Hash (64-bit) | RVA | Verified RAGE 9 ABI |
| --- | --- | --- | --- |
| `ENTITY::SET_ENTITY_HEALTH` | `0x742054EA53D89812` | `0x03C13BE0` | `(EntityHandle128, u16 health, EntityHandle128 killer, bool, bool) -> void` |
| `PED::APPLY_DAMAGE_TO_PED` | `0x29C0E72B968EA831` | `0x04BD88B0` | `(EntityHandle128, i32 dmg, i32 armorDmg, EntityHandle128 killer, bool, u32 weapon) -> void` |
| `CLOCK::SET_CLOCK_TIME` | `0x04D21127C5AD3A60` | `0x03CD69A0` | `(i32 hour, i32 minute, i32 second, bool) -> void` |
| `CLOCK::ADVANCE_CLOCK_TIME_TO` | `0x1772F4E2FE7B8AF5` | `0x03CCD7E0` | `(i32 hour, i32 minute, i32 second) -> void` |
| `WEAPON::SET_CURRENT_PED_WEAPON` | `0xAB6883F352096D4D` | `0x04A8ECA0` | `(EntityHandle128, u32 hash, bool equipNow, i32 attachPt, bool, bool, i32) -> void` |
| `PLAYER::CLEAR_PLAYER_WANTED_LEVEL` | `0x6D738559B1B46693` | `0x03E83400` | `(EntityHandle128) -> void` |
| `PLAYER::_SET_DISABLE_PLAYER_WANTED_LEVEL` | `0xC6E004E4798B2EC7` | `0x03E91860` | `(EntityHandle128, bool) -> void` |
| `PLAYER::_SET_MAX_WANTED_LEVEL_2` | `0xEA51341D15921F32` | `0x03E90BC0` | `(i32 maxLevel) -> void` |
| `TASK::TASK_JUMP` | `0xFB1F984EF51BF79E` | `0x044C6EF0` | `(EntityHandle128) -> void` |
| `PED::SET_PED_INTO_VEHICLE` | `0x61E3F9C208A4F29D` | `0x04BF8EA0` | `(EntityHandle128 ped, EntityHandle128 veh, i32 seat) -> void` |

## 4. Admin Control HTTP Endpoints (`sixm-server`)

| Endpoint | Method | Purpose | Triggered Callbacks / Effects |
| --- | --- | --- | --- |
| `/api/admin/teleport` | `POST` | Teleport player/NPC (`wait_for_idle`) | `on_fly`, `on_idle` |
| `/api/admin/health` | `POST` | Set ped health | `on_take_hit`, `on_take_damage`, `on_die`, `on_respawn` |
| `/api/admin/damage` | `POST` | Apply health/armor damage | `on_take_hit`, `on_take_damage`, `on_die` |
| `/api/admin/invincible` | `POST` | Toggle player/ped godmode | Enables/disables damage |
| `/api/admin/clock` | `POST` | Set in-game world clock (`HH:MM:SS`) | Updates `GET /api/world` `world_clock` |
| `/api/admin/wanted` | `POST` | Clear / disable / cap wanted level | `on_wanted_level_change` |
| `/api/admin/weapon` | `POST` | Equip weapon hash on ped | `on_weapon_change` |
| `/api/admin/action` | `POST` | `jump`, `velocity`, `freeze`, `unfreeze`, `clear_tasks` | `on_jump`, `on_fly`, `on_idle` |
| `/api/admin/money` | `POST` | Adjust RP character cash/bank | Updates `rp-domain` & `CharacterUpdated` |
| `/api/admin/catalog` | `GET` | Machine-readable list of all admin endpoints | Framework documentation |
