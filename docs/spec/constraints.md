# Constraints

Rules, limits and constants. Sections are numbered by tens, so each can grow.

## Architecture & Stack

| Id | Constraint |
|---|---|
| **CON-1** | **Hexagonal game-independent RP core with swappable game adapter.** The RP server and domain (`rp-domain`, `sixm-server`, `sixm-protocol`) MUST have zero coupling to GTA VI build specifics; all Xbox Series/Scarlett + VODKA integration lives inside `sixm-adapter-vodka` so a future official PC release only swaps the adapter (`sixm-adapter-pc`). |
| **CON-2** | **Rust backend & server stack.** The authoritative RP server (`sixm-server`), domain (`rp-domain` + SQLite), shared wire protocol (`sixm-protocol`), launcher/host (`sixm-launcher`), and client runtime (`sixm-client-core`, `rp-adapter-*`) are implemented in Rust inside `framework/`, leaving original game and launcher files untouched. |
| **CON-3** | **Client logic strictly in Rust; presentation-only NUI overlays.** All client-side logic (networking, entity sync/interpolation, local state, resource hooks, `GameBackend` calls) MUST execute in Rust (`sixm-client-core` / `sixm-adapter-vodka`), never in Node.js. Node.js/TypeScript is strictly build-time tooling for the FiveM-style HTML/CSS/TS NUI overlay (`nui-ui`) rendered via WebView2/browser over local WebSocket IPC. |
| **CON-4** | **SixM is a gamemode-agnostic multiplayer framework; ambient world stays alive by default.** RP is only the first gamemode built on top of SixM — core networking, entity sync, resources, launcher, and `GameBackend` MUST support any server type (RP, freeroam, racing, DM, etc.). Default world policy keeps full single-player ambient life active (street NPCs, traffic, aircraft/helicopters, wildlife/animals, and police/law-enforcement mechanics = `1.0`), suppressing ONLY story campaign, story missions, mission triggers, and intro cutscenes. |
| **CON-5** | **Configurable 3-tier World & Ambient Sync Mode (`AmbientSyncMode`).** SixM servers MUST support selecting their world-synchronization model based on projected player count and gamemode: (1) `LocalOnly` — players, player vehicles, PvP/RP state synced while ambient NPCs/traffic stay local (lowest server/network cost, highest slot capacity); (2) `HybridOnInteract` — ambient starts local and promotes interacted/stolen vehicles, police, or combat NPCs to networked `NetEntityId`s; (3) `FullOneSync` — full client-delegated ownership & migration for ambient population within spatial scope (highest shared-world fidelity). |
