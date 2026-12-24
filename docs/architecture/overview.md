# Architecture Overview

See [../ARCHITECTURE.md](../ARCHITECTURE.md) for the complete blueprint and [../RE_SCARLETT_NOTES.md](../RE_SCARLETT_NOTES.md) for static reverse-engineering evidence on `Game/game_scarlett_master.exe` and `VodkaLauncher/vodka.exe`.

- **Server & Domain (Rust):** `rp-protocol` -> `rp-domain` (SQLite) -> `rp-server` (Tokio/Axum WebSocket, 20 Hz spatial tick, env-gated Debug Router).
- **Client Backend (Rust):** `rp-client-core` (`GameBackend` trait, entity interpolation, local `/nui` WebSocket IPC) + `rp-adapter-mock` / `rp-adapter-vodka` (`.dll`/`.asi`).
- **Launcher & NUI Overlays:** `rp-launcher` (Rust VODKA launcher + static NUI host) serving `rp-nui-ui` (presentation-only HTML/CSS/TS Vite bundle).
