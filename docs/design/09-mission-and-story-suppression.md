# 09 — Single-Player Mission & Story Suppression Architecture (CON-4)

**Status:** Binary-Verified & Implemented  
**Game Build:** GTA VI 1.0.2.1 (`game_scarlett_master.exe`, RAGE 9 Scarlett amd64)  
**Catalog:** [`framework/data/catalog/missions_and_scripts.json`](../../framework/data/catalog/missions_and_scripts.json) (**137** story missions & optional tasks)

---

## 1. Critical RAGE 9 ABI Discovery

Disassembly of `SCRIPT::GET_NAME_OF_SCRIPT_WITH_THIS_ID` (`0xCA4D7C2F8DB34762`, RVA `0x0445E410`) in `Game/game_scarlett_master.exe`:
```asm
mov rax, [rsi]      ; args_ptr
mov ecx, [rax]      ; thread_id: i32
call inner          ; returns u32 script_name_hash in eax
mov rcx, [rsi+8]    ; result_ptr
mov eax, eax        ; zero-extend u32 -> u64
mov [rcx], rax      ; returns u32 hash (NOT const char*!)
```
In RAGE 9 (GTA VI 1.0.2.1), `0xCA4D7C2F8DB34762` is `_GET_HASH_OF_THREAD(i32 thread_id) -> u32`. Enumerating live threads via `SCRIPT_THREAD_ITERATOR_RESET` -> `SCRIPT_THREAD_ITERATOR_GET_NEXT_THREAD_ID` -> `_GET_HASH_OF_THREAD` safely yields every active `(thread_id, script_hash)` pair without dereferencing a pointer.

---

## 2. Binary-Verified Mission & Story Suppression Natives (9 New -> 88 Total)

| Namespace | Native Name | 64-bit Hash | `.text` RVA | Verified ABI | Purpose |
|---|---|---|---|---|---|
| `MISC` | `SET_MISSION_FLAG` | `0x37A6A63FE57FA549` | `0x03E90DF0` | `(bool toggle) -> void` | Blocks SP mission launchers, story triggers, random encounters & autosaves when `true` |
| `SCRIPT` | `_REQUEST_THREAD_EXIT` | `0xA8529B93821B9BCE` | `0x04461290` | `(i32 thread_id) -> void` | Graceful cleanup & exit of a story/mission script thread |
| `SCRIPT` | `TERMINATE_THREAD` | `0xBF15E5AD7812AD51` | `0x04468B10` | `(i32 thread_id) -> void` | Hard-kill a script thread immediately |
| `SCRIPT` | `SET_NO_LOADING_SCREEN` | `0x55FC706AA347CEA9` | `0x04460930` | `(bool toggle) -> void` | Suppresses story loading screens |
| `HUD` | `_SET_MISSION_HUD_LIST_VISIBLE` | `0x17C0A88F751A05B8` | `0x044CDB00` | `(bool visible) -> void` | Hides SP mission objective list |
| `HUD` | `_SET_MISSION_HUD_NOTIFICATION_VISIBLE` | `0x63DCA37ACEEB4F2E` | `0x044CDBA0` | `(bool visible) -> void` | Hides SP mission popups/banners |
| `HUD` | `_RELEASE_MISSION_HUD` | `0x450048896ACC781D` | `0x044CC2B0` | `() -> void` | Releases active SP mission HUD |
| `MAP` | `_SET_OBJECTIVE_BLIP_ACTIVE` | `0x08D576189DCC9F68` | `0x044C3790` | `(i32 idx, bool active) -> bool` | Disables story objective blips |
| `MAP` | `_SET_BLIP_TYPE_ENABLED` | `0xF2E464A4CC623307` | `0x044C2B70` | `(i32 blip_type, bool enabled) -> void` | Disables entire blip categories (mission/stranger markers) on map & minimap |
| `PLAYER` | `_SET_STORY_CHARACTER_TEMPERAMENT_SUPPRESSED` | `0x7EC277E8679C958F` | `0x04508D00` | `(bool suppressed) -> void` | Suppresses SP temperament/morality triggers |

---

## 3. HTTP Admin & Inspection Handles (`sixm-server`)

- `GET /api/catalog/missions` — list all 137 GTA VI story missions & optional tasks (`content_id`, `title`, `mission_id`, `kind`).
- `POST /api/admin/missions/suppress` — toggles `MISC::SET_MISSION_FLAG`, hides mission HUD list & notifications, releases active mission HUD, suppresses story temperament, and disables loading screens.
- `POST /api/admin/scripts/list` — enumerates every live `(thread_id, script_hash)` running in GTA VI and emits `GameEvent::custom("script_threads", ...)` readable via `GET /api/events?kind=script_threads`.
- `POST /api/admin/scripts/terminate` — terminates any specific `thread_id` (graceful via `_REQUEST_THREAD_EXIT` or hard via `TERMINATE_THREAD`).
- `POST /api/admin/blips/type` — enables/disables a map blip category via `MAP::_SET_BLIP_TYPE_ENABLED`.
