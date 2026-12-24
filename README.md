<div align="center">

![SIXM — Next-Gen Open Source Multiplayer Framework for GTA VI](docs/assets/sixm-banner.jpg)

# SIXM — Next-Gen Open Source Multiplayer Framework for GTA VI

**A clean, Hexagonal-architecture, FiveM-inspired multiplayer framework built in Rust + presentation-only TypeScript NUI.**  
*Build Roleplay, Freeroam, Racing, Deathmatch, or any custom gamemode — completely decoupled from GTA VI build specifics.*

[![CI](https://github.com/codefather-labs/gta6-six-m/actions/workflows/ci.yml/badge.svg)](https://github.com/codefather-labs/gta6-six-m/actions/workflows/ci.yml)
[![Rust](https://img.shields.io/badge/Rust-2021%20Workspace-orange?logo=rust)](framework/Cargo.toml)
[![TypeScript](https://img.shields.io/badge/NUI-TypeScript%20%2B%20Vite-3178C6?logo=typescript)](framework/nui-ui/package.json)
[![License: MIT](https://img.shields.io/badge/License-MIT-38E8FF.svg)](LICENSE)
[![Architecture](https://img.shields.io/badge/Architecture-Hexagonal%20%2F%20Swappable%20Adapter-FF5EBC)](docs/ARCHITECTURE.md)

[Architecture](docs/ARCHITECTURE.md) · [Design Plans](docs/design/README.md) · [Specifications](docs/spec/README.md) · [Scarlett RE Notes](docs/RE_SCARLETT_NOTES.md) · [Contributing](CONTRIBUTING.md) · [codefather.dev](https://codefather.dev)

</div>

---

## Why SIXM?

- **Gamemode-Agnostic Multiplayer Core (`CON-4`)** — Roleplay (`rp-domain`) is only the first gamemode built on top of SIXM. The networking, spatial interest management, resource bus, launcher, and `GameBackend` support any server type.
- **Zero GTA VI Coupling in Server & Client Core (`CON-1`)** — `sixm-protocol`, `sixm-server`, and `sixm-client-core` compile and run **100% headlessly** with zero game binaries. Only the thin `sixm-adapter-*` driver touches the game process:
  - **Today (Stage 1):** `sixm-adapter-vodka` (`.dll`/`.asi`) targeting the Xbox Series X|S Scarlett (`1.0.2.1`) build under VODKA.
  - **Future Official PC Release:** Drop in `sixm-adapter-pc` against the unchanged `GameBackend` trait — zero rewrites to your server, scripts, or NUI.
- **Pure Rust Client Backend + Presentation-Only NUI (`CON-3`)** — All client logic (networking, interpolation, state, hooks) runs natively in Rust. Rich FiveM-style overlays (`nui-ui`) are pure HTML/CSS/TypeScript over local WebSocket IPC — never Node.js runtime logic.
- **Living World Preserved by Default (`CON-4`)** — Street NPCs, traffic, aircraft, helicopters, wildlife, and police/wanted mechanics remain alive like single-player, suppressing **only** story-campaign missions and intro cutscenes.
- **Headless Multi-Bot Testing Out of the Box** — Spin up a live server + orbiting test bots (`sixm-bot`) + NUI overlay + Win32 `LoadLibraryW` DLL harness in seconds without launching GTA VI.

---

## Visual Concept — SIXM Launcher & NUI Overlay

| SIXM Client Launcher & Server Browser | Launch Pipeline & Transparent In-Game NUI |
| :---: | :---: |
| ![SIXM Client Launcher UI](docs/assets/sixm-launcher-ui.jpg) | ![SIXM Launch & NUI Overlay](docs/assets/sixm-nui-overlay.jpg) |

---

## Architecture Overview

```mermaid
flowchart LR
    NUI["SIXM NUI Overlay<br/>(HTML/CSS/TS · WebView2)"] <-->|"Local WS IPC (/nui)<br/>Presentation Only"| CORE["sixm-client-core<br/>(Pure Rust Client Backend)"]
    CORE <-->|"GameBackend Trait<br/>(Swappable)"| ADAPTER["Adapter Driver<br/>• sixm-adapter-mock (Tests/Bots)<br/>• sixm-adapter-vodka (.asi / Scarlett)<br/>• sixm-adapter-pc (Future PC)"]
    CORE <-->|"sixm-protocol (v1 RP6V)<br/>JSON / MsgPack WS"| SERVER["sixm-server<br/>(Authoritative Tokio · 20Hz Tick)"]
    SERVER <-->|"Hexagonal Ports"| DOMAIN["rp-domain + SQLite<br/>(Spatial Grid · ResourceBus · RP Core)"]
```

---

## Workspace Crates

| Crate / Package | Role | Game Coupling |
| --- | --- | --- |
| [`sixm-protocol`](framework/crates/sixm-protocol) | Versioned wire protocol (`RP6V` v1, JSON + MsgPack framing) & `NuiEnvelope` IPC types | None |
| [`examples/rp` (`rp-domain`)](examples/rp) | Reference Roleplay gamemode domain (Accounts, Characters, atomic SQLite Economy/Ledger, Inventory, SpatialGrid, RP Commands, `ResourceBus`) | None |
| [`sixm-server`](framework/crates/sixm-server) | Authoritative async Tokio/Axum WebSocket server, 20 Hz spatial snapshots, 3-tier `AmbientSyncMode`, HTTP status API, env-gated Debug Router | None |
| [`sixm-client-core`](framework/crates/sixm-client-core) | Game-agnostic Rust client backend, `GameBackend` trait, entity interpolation, local `/nui` WebSocket IPC | None |
| [`sixm-adapter-mock`](framework/crates/sixm-adapter-mock) | Headless `GameBackend` + runnable `sixm-bot` CLI spawner (orbiting test bots around spawn) | None |
| [`sixm-launcher`](framework/crates/sixm-launcher) | `sixm-launcher` — VODKA / VodkaRdna auto-detection, isolated SHA-256 `.asi` staging (`LARP_MODS_DIR_ONLY=1`), NUI static host, `--dev-slice` | Launcher paths only |
| [`sixm-adapter-vodka`](framework/crates/sixm-adapter-vodka) | Windows x64 `.dll`/`.asi` mod (`DirectScarlettDriver`, RAGE 9 `NativeContext`, x64 trampoline detour `@ 0x03DE2550`, `BuildFingerprintGuard`, SEH Circuit Breaker) | Isolated in `signatures/` |
| [`nui-ui`](framework/nui-ui) | Presentation-only FiveM-style NUI overlay (RP HUD, color-coded RP chat, Character Select, Inventory, IPC Debug) | None |

---

## Quick Start

### 1. Run All Headless Tests (No GTA VI Required)

```powershell
cd framework
cargo test -p sixm-protocol -p rp-domain -p sixm-server -p sixm-client-core -p sixm-adapter-mock

cd nui-ui
npm ci
npm run typecheck
npm test
npm run build
```

### 2. Build the Release VODKA `.asi` Adapter

```powershell
cd framework
cargo build --release -p sixm-adapter-vodka
Copy-Item target\release\sixm_adapter_vodka.dll target\release\sixm_adapter_vodka.asi -Force
```

### 3. Launch Vertical Slice #1 (Server + 3 Orbiting Bots + NUI Host + VODKA Staging)

```powershell
cd framework
# Dry run (server + 3 bots + NUI host at http://127.0.0.1:7790/ + stages .asi)
cargo run -p sixm-launcher --bin sixm-launcher -- --dev-slice

# Direct launch into GTA VI via VODKA (add --rdna for AMD Radeon, --sync-mode local|hybrid|onesync)
cargo run -p sixm-launcher --bin sixm-launcher -- --dev-slice --launch-vodka
```

---

## Documentation

- **[Architecture Blueprint](docs/ARCHITECTURE.md)** & **[Overview](docs/architecture/overview.md)**
- **[Detailed 4-Contour Design Plans](docs/design/README.md)** — Server/Domain, Client Netcode/OneSync, Scarlett RE/Adapter, SIXM Launcher/NUI
- **[Specifications & Constraints](docs/spec/README.md)** — `CON-1..CON-4`, `INV-1..INV-3`, `P-1..P-2`, `IF-1..IF-3`, [Roadmap](docs/spec/roadmap.md)
- **[Static RE Notes (Scarlett 1.0.2.1 & VODKA)](docs/RE_SCARLETT_NOTES.md)** — REA-verified PE32+ sections, exports, and hook roadmap

---

## Legal Notice

**This repository contains zero game files, game assets, saves, caches, or proprietary SDK binaries.** You must provide your own legal copy of Grand Theft Auto VI. SIXM is an independent open-source project and is not affiliated with or endorsed by Rockstar Games or Take-Two Interactive.
