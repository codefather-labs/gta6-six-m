# GTA VI FiveM-like RP Framework — Architecture Blueprint

## 1. Core Architectural Principle (Hexagonal / Ports & Adapters)

The framework strictly separates **RP gameplay & server logic** from **GTA VI build-specific integration**:

- **Zero GTA VI coupling in the server or domain**: `rp-domain` and `rp-server` know nothing about Xbox Series / Scarlett, VODKA, memory offsets, or game natives.
- **Swappable Game Adapter (`GameBackend`)**: All GTA VI build-specific code lives exclusively inside `rp-adapter-vodka` (targeting `Game/game_scarlett_master.exe` via VODKA's `.dll`/`.asi` mod loader). When the official PC version of GTA VI ships, only a new `rp-adapter-pc` crate is needed — server, domain, protocol, client core, and NUI overlays remain unchanged.
- **Pure Rust Client Backend (`rp-client-core`)**: All client-side logic (networking, entity interpolation, local state, resource execution, and `GameBackend` hooks) runs natively in Rust — never in Node.js.
- **FiveM-style NUI Overlays (HTML/CSS/TypeScript + WebView2)**: Rich overlays (HUD, RP chat, character creator, inventory, menus) and the launcher UI are authored in TypeScript/HTML/CSS (bundled with Node.js/Vite tooling only at build time) and rendered via a lightweight native WebView2/browser overlay talking to the Rust client backend over local WebSocket IPC.

## 2. Repository Layout (`D:\gta6\Grand Theft Auto VI\rp-framework\`)

```text
rp-framework/
├── Cargo.toml                     # Rust workspace
├── crates/
│   ├── rp-protocol/               # Versioned game-agnostic wire protocol & NUI IPC messages
│   ├── rp-domain/                 # Pure RP domain (Accounts, Characters, Economy, Inventory, Jobs, Spatial Grid, Commands, Resource Bus, StoragePort + SQLite)
│   ├── rp-server/                 # Authoritative async Rust server (Tokio, WS gateway, 20Hz tick loop, Admin API, env-gated Debug Router)
│   ├── rp-client-core/            # Game-agnostic client runtime (GameBackend trait, net client, entity interpolation, local NUI IPC bridge)
│   ├── rp-adapter-mock/           # Headless mock GameBackend for integration tests & bot simulation
│   └── rp-adapter-vodka/          # Windows x64 .dll/.asi mod for VODKA (DllMain, pattern scanner, Scarlett hooks / VISE interop)
└── rp-launcher-ui/                # Node.js / TypeScript Client Launcher + FiveM-style NUI Overlay app
    ├── package.json
    ├── launcher/                  # Server browser & VODKA launch wrapper (LARP_MODS_DIR)
    └── nui/                       # Transparent overlay UI (HUD, RP Chat, Character Select, Inventory, Debug Inspector)
```

## 3. Data Flow

1. **Player / UI** interacts with **Node.js NUI Overlay** (`rp-launcher-ui`).
2. **NUI Overlay** sends/receives JSON events over local WebSocket IPC to **`rp-client-core`** (embedded in `rp-adapter-vodka.asi` or `rp-adapter-mock`).
3. **`rp-client-core`** reads local player state & applies remote entity updates through the **`GameBackend` trait**.
4. **`rp-client-core`** syncs with **`rp-server`** over the versioned **`rp-protocol`** WebSocket transport.
5. **`rp-server`** validates actions through **`rp-domain`**, persists state via SQLite, and broadcasts spatial snapshots at 20 Hz.

## 4. Debug & Verification Strategy (Debug Pipeline)

- **Headless E2E Testing**: `rp-adapter-mock` allows spinning up multiple simulated players + NUI clients against a live `rp-server` in CI/local tests without launching GTA VI.
- **Env-Gated Debug Router**: `rp-server` includes a step-debug HTTP router (`/debug/status`, `/debug/approve`, bearer auth) strictly gated behind `MULTITOOL_DEBUG_MODE=1` (default-off), calling real app code with zero duplicated logic.
- **Reverse-Engineering Isolation**: All `game_scarlett_master.exe` signatures, offsets, and native hooks live in `rp-adapter-vodka/src/signatures/` and are documented in `docs/RE_SCARLETT_NOTES.md`.
