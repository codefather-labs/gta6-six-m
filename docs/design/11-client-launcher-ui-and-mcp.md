# 11 — SIXM Client Launcher UI & Full Button MCP Control Plane

**Status:** Planned  
**Visual Reference:** [`docs/assets/sixm-launcher-ui.jpg`](../assets/sixm-launcher-ui.jpg)  
**Architecture Alignment:** CON-1 (Core Agnosticism), CON-2 (Rust host, read-only `Game/` & `VodkaLauncher/`), CON-3 (Rust holds all state & business logic; HTML/CSS/TS is strictly presentation), **CON-7 (Strict Client vs Server Admin Security Boundary — end-user client launcher has ZERO admin mutation handles; all `/api/admin/*` endpoints live strictly on `sixm-server` behind `SIXM_ADMIN_TOKEN` Bearer auth).**

---

## 1. Visual & UX Design (1:1 Faithful to `sixm-launcher-ui.jpg`)

- **Theme:** Deep Leonida dark obsidian (`#0D1017` canvas, `#131823` sidebar/cards, `#1D2434` 1px borders), neon cyan-to-magenta gradient (`#22E3FF` → `#FF3BB5`) on the **6M** brand mark, active sidebar pill, primary CTA (`PLAY / LAUNCH VIA VODKA`), and `Connect` button gradient borders.
- **Left Navigation Rail (6 Interactive Views):**
  1. `Home` — Quick-launch overview, live `sixm-server` status, live GTA VI telemetry summary, and recent callback feed.
  2. `Servers` *(Default Active)* — Hero banner (`6M — Leonida RP Framework`, Miami Vice sunset skyline SVG/CSS art, `PLAY / LAUNCH VIA VODKA` CTA + `ws://127.0.0.1:7777` quick-connect input with copy button) + **SERVER BROWSER** (`Vice Life RP [DEV]` live-pinged from `127.0.0.1:7777`, `Leonida State Roleplay`, `6M Official Sandbox + Bots`, `Vice Beach Drift & RP`, search/tag filter, gradient `Connect` buttons).
  3. `Story/Freeroam` — Local player launch mode selector (Multiplayer Freeroam vs Local Sandbox), Spawn Point preview, and read-only world status (ZERO server admin mutation controls per CON-7).
  4. `Mods & Cache` — Live `sixm_adapter_vodka.asi` SHA-256 verification, 97-native badge, `Re-Stage ASI` & `Clear Cache` buttons, and read-only Catalog Inspector (324 Vehicles, 711 Weapon Mods, 4,573 Apparel & Jewelry).
  5. `Settings` — Runner variant (`VODKA` / `VODKA RDNA`), Server WebSocket URL, Driver mode (`auto`/`direct`/`vise`/`fallback`), Direct Launch Auto-Start toggle, `Save Settings`.
  6. `Profile` — `codefather-labs` profile card, read-only owned Businesses/Properties/Vehicles (`/api/player/assets`), and player Mobile Phone Contacts & SMS inbox (`/api/phone/contacts`, `/api/phone/sms`).
- **Bottom Status Bar:** Live runner status (`Runner: VODKA Ready (Scarlett 1.0.2.1)`), adapter verification (`Adapter: sixm_adapter_vodka.asi Verified`), and launch mode (`Direct Launch: Auto-Start`).

---

## 2. Rust Launcher Control API (`sixm-launcher`, `127.0.0.1:7795`)

Every button in the UI maps 1:1 to a deterministic `action_id` handled by Rust:
- `GET /api/launcher/state` — Full live UI + backend state (active tab, server list, settings, ASI SHA-256, runner status, last action result, action history).
- `GET /api/launcher/actions` — Self-describing manifest of every clickable button (`id`, `label`, `tab`, `description`, `params_schema`).
- `POST /api/launcher/action` — Invokes any button by `id` + `params`, broadcasts the updated state over `ws://127.0.0.1:7795/ws/launcher` so the live UI updates instantaneously, and returns `{ ok, action_id, message, data, state }`.
- `GET/POST /api/launcher/server/*` — Same-origin proxy to the configured `sixm-server` HTTP API (`127.0.0.1:7777`).

### Button Action Registry (16 Player-Safe Client Actions — Zero Admin Handles per CON-7)
`nav.home`, `nav.servers`, `nav.freeroam`, `nav.mods`, `nav.settings`, `nav.profile`, `hero.play`, `hero.copy_url`, `hero.set_url`, `server.refresh`, `server.connect`, `freeroam.set_mode`, `mods.restage_asi`, `mods.clear_cache`, `settings.save`, `phone.add_contact`, `phone.send_sms`.

---

## 2.5 CON-7 Security Boundary: Server-Only Admin API (`sixm-server`)

- All `/api/admin/*` routes live **exclusively** on `sixm-server` behind Bearer auth middleware (`Authorization: Bearer <SIXM_ADMIN_TOKEN>`).
- In production/non-dev mode, if `SIXM_ADMIN_TOKEN` is unset or mismatched, `/api/admin/*` MUST return `401 Unauthorized`.
- `sixm-launcher` client UI proxy ONLY forwards read-only public/player endpoints (`/api/status`, `/api/catalog/*`, `/api/player/assets`, `/api/phone/*`) and **explicitly blocks** any `/api/admin/*` path (`403 Forbidden`).

---

## 3. Stdio MCP Server (`framework/mcp/sixm-launcher-mcp.mjs`)

Zero-dependency Node.js MCP server (JSON-RPC 2.0 over stdio) exposing:
- `launcher_get_state`
- `launcher_list_buttons`
- `launcher_click_button` (`action_id`, `params`)
- `launcher_navigate` (`tab`)
- `launcher_connect_server` (`server_id` or `url`)
- `launcher_stage_and_launch` (`dry_run`)
- `launcher_verify_all_buttons` (automated self-test clicking every safe button & verifying state transitions)

---

## 4. Verification Contracts & Planned Callbacks

1. `sixm-launcher-api`: `cargo test -p sixm-launcher` E2E test verifying `/api/launcher/state`, `/api/launcher/actions` (all 18 actions), and `/api/launcher/action` execution.
2. `sixm-launcher-ui`: `npm run build` + `npm test` in `framework/launcher-ui/`.
3. `sixm-launcher-mcp`: Automated stdio MCP JSON-RPC 2.0 test verifying `initialize`, `tools/list`, `launcher_list_buttons`, and `launcher_verify_all_buttons`.
4. `sixm-launcher-live-verified`: Live `sixm-launcher` UI opened in Chrome, driven via MCP/API across all 6 tabs, screenshot captured & sent to Telegram.
