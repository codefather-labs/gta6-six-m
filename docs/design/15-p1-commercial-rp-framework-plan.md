# SIXM P1 Commercial RP Framework — 6-Pillar Architecture & Implementation Plan

> **Date:** 2026-12-25  
> **Builds on:** P0 Vice City Multiplayer Freeroam (`journal#102`, `#108`–`#113`, commit `b433c1e`), CON-6 (`journal#8`), CON-7 (`journal#75`), CON-8 (`journal#80`–`#81`).  
> **Decision:** `journal#114` — Full 6-pillar P1 Commercial RP Framework including Proximity VoIP.

---

## 1. Pillar Overview

| # | Pillar | Key Deliverables | Planned Callback |
|---|---|---|---|
| **P1.1** | **PvP Combat, Damage Attribution, Killfeed & Hospital Respawn** | `ReportCombatHit`, server-authoritative damage/range/alive validation, `CombatHitApplied`, `KillFeedEntry`, authoritative hospital `RespawnCommand` with CON-8 `CommandAuthProof` + `AuthorizedGrant` | `sixm-p1-pvp-combat` |
| **P1.2** | **Remote Character Model & Apparel/Outfit Sync** | `PlayerAppearanceState` (`model_hash`, `apparel_hashes`, `version`), catalog validation against `apparel_compatibility.json`, SQLite `character_appearances` persistence, remote ped outfit application via `CopyPedOutfitToCollection` -> `InsertOutfitCollectionItem` -> `ForceApplyOutfitFromCollectionToPed` (`EntityHandle128`) | `sixm-p1-apparel-sync` |
| **P1.3** | **Gamemode & Resource Scripting SDK** | `resources/<name>/resource.toml` loader, `ResourceManager` (`start`/`stop`/`restart` hot-reload), sandboxed embedded Lua 5.4 (`mlua`, vendored, no `os`/`io`), external WS Resource SDK (`/ws/resource`, CON-7 Bearer), sample `vice_welcome` resource | `sixm-p1-scripting-sdk` |
| **P1.4** | **Persistent SQLite Ownership, Phones & Economy Hardening** | Migrate `CatalogRegistry` ownership (`owned_assets`, `owned_vehicles`) & phones (`phone_contacts`, `phone_sms`) to WAL SQLite; fix negative admin money debits & emit `AuthorizedGrant` to `AntiCheatWorker` | `sixm-p1-persistence-econ` |
| **P1.5** | **Multi-Resource NUI Sandbox, Scoreboard/Killfeed HUD & Prometheus `/metrics`** | Prometheus text exposition `GET /metrics`, path-safe `/nui-resources/{res}/{*path}`, `nui-ui` live `Tab` scoreboard + killfeed toast stack + `<iframe sandbox="allow-scripts">` multi-resource host with `postMessage` bridge | `sixm-p1-nui-metrics` |
| **P1.6** | **Proximity VoIP Engine** | `VoiceMode` (`Whisper` 4m / `Normal` 15m / `Shout` 35m / `Radio(ch)`), 3D spatial distance attenuation & stereo pan, server `VoiceRouter` with 60 fps / 2 KiB DoS guard, client `VoiceEngine` + PTT (`N`) + NUI `VoiceState` talking indicator | `sixm-p1-proximity-voip` |

---

## 2. Security & Architectural Invariants Preserved

- **CON-1 (Hexagonal Adapter Isolation):** All game-engine natives stay strictly inside `sixm-adapter-vodka`; `sixm-server` and `sixm-client-core` remain 100% engine-agnostic and testable headlessly.
- **CON-7 (Client vs Server Admin Boundary):** Resource management (`/api/admin/resources*`) and external resource WS (`/ws/resource`) live strictly on `sixm-server` behind `SIXM_ADMIN_TOKEN` Bearer auth; `sixm-desktop`/`sixm-launcher` never proxy them.
- **CON-8 (Dynamic Command Auth & Async Anti-Cheat):** Respawn teleports/heals and admin economy adjustments emit `CommandAuthProof` and `AuthorizedGrant` to the non-blocking `AntiCheatWorker` so legitimate PvP respawns and admin payouts never cause false-positive bans.
- **Debug Pipeline Gate:** All planned callbacks (`sixm-p1-*`) are strictly gated behind `MULTITOOL_DEBUG_MODE=1` and built/instrumented in Debug Pipeline.

---

## 3. Verification Contracts (Todos 1–6)

1. **Todo 1 (`sixm-p1-pvp-combat`):** 2-client PvP integration test verifying valid hit -> damage -> fatal killfeed -> hospital respawn with signed `CommandAuthProof`, plus rejection of out-of-range/dead-attacker hits.
2. **Todo 2 (`sixm-p1-apparel-sync`):** Integration test verifying `UpdateAppearance` catalog validation (valid `male_mr1` hash accepted, unknown/crash hash rejected), SQLite persistence across restart, `WorldSnapshot` propagation, and `DirectScarlettEngine` calling `CopyPedOutfitToCollection`/`InsertOutfitCollectionItem`/`ForceApplyOutfitFromCollectionToPed` on remote `EntityHandle128`.
3. **Todo 3 (`sixm-p1-scripting-sdk`):** Integration test loading `resources/vice_welcome/resource.toml` + `server.lua`, verifying Lua `sixm.on("on_connect", ...)` fires on player connect, `restart` hot-reloads script without server restart, sandbox blocks `os.execute`, and `/ws/resource` streams events with CON-7 Bearer auth.
4. **Todo 4 (`sixm-p1-persistence-econ`):** Restart-persistence test confirming assigned business/property/vehicle + phone contact/SMS survive SQLite reopen, negative `/api/admin/money` debit succeeds safely without underflow, and `AuthorizedGrant` prevents anti-cheat false positives.
5. **Todo 5 (`sixm-p1-nui-metrics`):** HTTP test asserting Prometheus `GET /metrics` exposes all counters/gauges, `/nui-resources/{res}/{path}` blocks `..` traversal, `nui-ui` builds cleanly (`npm.cmd run build`) with `Tab` scoreboard, killfeed & `<iframe sandbox>` host.
6. **Todo 6 (`sixm-p1-proximity-voip`):** Unit tests for 3D attenuation & stereo pan (`Whisper`/`Normal`/`Shout`/`Radio`) + 2-client voice routing integration test (near listener receives attenuated `VoiceFrame`, far listener receives nothing, same radio channel receives full gain, oversized/flood frames dropped).
