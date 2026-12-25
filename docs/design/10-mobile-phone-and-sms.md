# 10 — Mobile Phone, SMS, Contacts & Native Phone Control (RAGE 9 1.0.2.1)

**Status:** Binary-Verified & Implemented  
**Game Build:** GTA VI 1.0.2.1 (`game_scarlett_master.exe`, RAGE 9 Scarlett amd64)

---

## 1. Binary RE Findings (`Game/game_scarlett_master.exe`)

GTA VI (RAGE 9) splits the mobile phone into two subsystems:
1. **Physical 3D Phone & Camera Subsystem (`MOBILE::`, 20 binary-verified natives):** Per-ped phone model (`phone_*`, 9 cataloged models), active state, mode, task state, and camera lenses/filters.
2. **MVVM UI / SMS Inbox Subsystem (`UIEVENTS::` 16 natives + `DATABINDING::` 17 natives + `MISC::_GET_TEXT_MESSAGE_*` 3 natives):** Native single-player SMS messages are data-bound via `DATABINDING` and read via `MISC::_GET_TEXT_MESSAGE_SLOT_COUNT` / `_GET_TEXT_MESSAGE_DATA` (no raw string-sending native exists for arbitrary multiplayer text).

### 9 Newly Binary-Verified Phone Natives (97 Total in `sixm-adapter-vodka`)

| Namespace | Native Name | 64-bit Hash | `.text` RVA | Verified ABI |
|---|---|---|---|---|
| `MOBILE` | `_IS_PED_MOBILE_PHONE_ACTIVE` | `0x7030AF245D52AA90` | `0x04C18200` | `(EntityHandle128 ped) -> bool` |
| `MOBILE` | `_CAN_PED_USE_MOBILE_PHONE` | `0xC8FCA87ACD4A3FA2` | `0x04C12660` | `(EntityHandle128 ped) -> bool` |
| `MOBILE` | `_GET_MOBILE_PHONE_STATE_FOR_PED` | `0xA0567FFC02A30D36` | `0x04C135F0` | `(EntityHandle128 ped) -> i32` |
| `MOBILE` | `_SET_MOBILE_PHONE_STATE_FOR_PED` | `0xC0E4642E65478112` | `0x04C16E80` | `(EntityHandle128 ped, i32 state) -> void` |
| `MOBILE` | `_GET_PLAYER_MOBILE_PHONE_MODE` | `0xEE08AEB317290C94` | `0x04C13B90` | `(EntityHandle128 ped) -> i32` |
| `MOBILE` | `_SET_PLAYER_MOBILE_PHONE_MODE` | `0xFB2F78A04FC0C8EE` | `0x04C17990` | `(EntityHandle128 ped, i32 mode) -> void` |
| `MOBILE` | `_GET_MOBILE_PHONE_MODEL_FOR_PED` | `0xC9C4698B309482AE` | `0x04C18300` | `(EntityHandle128 ped) -> u32` |
| `MOBILE` | `_DESTROY_MOBILE_PHONE_FOR_PED` | `0x90BBF18029130F9D` | `0x04C12E30` | `(EntityHandle128 ped, bool p1, bool p2) -> void` |
| `MISC` | `_GET_TEXT_MESSAGE_SLOT_COUNT` | `0x1E39988B8EE0911D` | `0x03CD3550` | `() -> i32` |

---

## 2. SIXM Hybrid Phone & SMS API (`sixm-server`)

- **Physical Phone Controls (RAGE 9):**
  - `POST /api/admin/phone/state` — read live phone telemetry (`is_active`, `can_use`, `state`, `mode`, `model_hash`, `sms_slot_count` -> `GameEvent::custom("phone_state")`) or set physical phone `state` / `mode` / `destroy`.
- **Multiplayer Contacts & SMS (Server-Authoritative + NUI + Optional Physical Phone Trigger):**
  - `POST /api/phone/contacts` / `GET /api/phone/contacts?player=...` — create & list player contacts.
  - `POST /api/phone/sms` / `GET /api/phone/sms?player=...` — send & read SMS messages (emits `GameEvent::custom("phone_sms")` to client & NUI; optional `open_phone: true` triggers the physical phone animation).
  - **Auto-Welcome SMS on `OnConnect`:** automatically delivers a welcome SMS from `"Leonida Dispatch"` into the connecting player's inbox.
