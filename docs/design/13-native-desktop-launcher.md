# 13 — Native Windows Desktop Client Launcher (`sixm-desktop.exe`, Rust + `tao` + `wry` WebView2)

**Status:** Planned  
**Architecture Alignment:** **CON-2** (pure Rust native binary, zero Electron/Node.js at runtime), **CON-3** (Rust owns all state & server/VODKA logic; UI is strictly presentation), **CON-7** (strictly client-only — zero server admin APIs or embedded `sixm-server`).

---

## 1. Standalone Native Windows Desktop Application

- **Binary:** `framework/crates/sixm-desktop` (`sixm-desktop.exe`) — a real standalone native Win32 desktop window (`1240×720`, centered, dark titlebar, `"6M — Leonida RP Framework"`) embedding Microsoft Edge **WebView2** (`tao` + `wry`).
- **Zero External Server Needed to Open:** The UI bundle (`index.html`, `styles.css`, `app.js`) is served directly by the desktop app's in-process loopback bridge (no browser tab, no URL bar, no Electron).
- **Real Server & VODKA Integration:**
  - Connects to remote/local `sixm-server` HTTP APIs (`/api/status`, `/api/catalog/*`, `/api/player/assets`, `/api/phone/*`) — strictly CON-7 player-safe routes, zero `/api/admin/*`!
  - `PLAY / LAUNCH VIA VODKA` stages `sixm_adapter_vodka.asi` with SHA-256 verification and launches/clicks `PLAY` in VODKA Launcher directly from Rust!
  - Native window controls (`Minimize`, `Maximize`, `Close`) wired via `window.ipc.postMessage` -> `tao::Window`!
- **Full MCP Automation Support:** Keeps the loopback automation bridge (`127.0.0.1:7795`) active inside the native desktop process so our stdio MCP server (`sixm-launcher-mcp.mjs`) can click every button and watch the real desktop window update live!

---

## 2. Verification Contracts & Planned Callbacks

1. `sixm-desktop-build`: `cargo build -p sixm-desktop` & unit tests verifying native window config, embedded asset bundling, and CON-7 client-only boundary.
2. `sixm-desktop-live`: Launch real `sixm-desktop.exe` desktop window on Windows, verify `Get-Process sixm-desktop` has a live native Win32 `MainWindowHandle`, click tabs/buttons via MCP (`launcher_verify_all_buttons`), capture live desktop window screenshot, and send to Telegram.
