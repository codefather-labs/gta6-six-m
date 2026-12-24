# Roadmap

## Completed Foundation (MVP)
- [x] **Milestone 1 (`journal#5`):** Rust workspace (`framework/`) + versioned `sixm-protocol` (JSON/MsgPack) + presentation-only `nui-ui` scaffold.
- [x] **Milestone 2 (`journal#6`):** Game-independent Hexagonal `rp-domain` (accounts, characters, atomic SQLite economy/ledger, weight-limited inventory, spatial grid, RP commands, FiveM-style `ResourceBus`).
- [x] **Milestone 3 (`journal#7`):** Authoritative async Rust `sixm-server` (Tokio/Axum WebSocket, 20 Hz spatial tick, HTTP status API, env-gated Debug Router).
- [x] **Milestone 4 (`journal#8`):** Rust client backend (`sixm-client-core`), strict swappable `GameBackend` trait, `sixm-adapter-mock`, and local `/nui` WebSocket IPC.
- [x] **Milestone 5 (`journal#9`):** FiveM-style NUI overlays (`nui-ui`: HUD, RP chat, character select, inventory, IPC debug) + Rust `sixm-launcher` (VODKA detection, `LARP_MODS_DIR`, static NUI host).
- [x] **Milestone 6 (`journal#10`):** Native x64 `sixm-adapter-vodka` (`.dll`/`.asi`), AOB signature scanner, isolated Scarlett `1.0.2.1` build profile, static RE report (`docs/RE_SCARLETT_NOTES.md`), and Win32 `LoadLibraryW` DLL harness.

## Next Phase (Live In-Game Integration)
- [ ] **Scarlett Dynamic RE & Native Hooks:** Resolve `NativeRegistrationTable`, `CPedFactory`, and entity pool pointers in `game_scarlett_master.exe` (or VISE/ViceHook ABI) inside `sixm-adapter-vodka/src/signatures/scarlett_1_0_2_1.rs`.
- [ ] **In-Game Ped & Vehicle Sync:** Switch `VodkaGameBackend` from `DiagnosticFallback` to `HooksActive` for 2-player live sync under VODKA.
- [ ] **Native Transparent WebView2 Overlay:** Attach borderless click-through WebView2 window over the VODKA game window for zero-friction NUI rendering.
- [ ] **Future Official PC Release:** Implement `sixm-adapter-pc` against the unchanged `GameBackend` trait without modifying `sixm-server`, `rp-domain`, `sixm-client-core`, or `nui-ui`.
