# Design 19: Server Admin Web Dashboard, GTA V-Style In-Game Admin Trainer Overlay & Custom Spawn Points

## 1. Goals & User Requirements
1. **Two Admin Frontends over One Server-Authoritative Admin Engine:**
   - **Server-Only Web Admin Dashboard (`/admin` on `sixm-server`)**: Remote browser dashboard behind Bearer auth (`SIXM_ADMIN_TOKEN`) allowing server operators to manage every connected player individually and the global world across all `/api/admin/*` endpoints.
   - **GTA V-Style In-Game Admin Trainer Overlay (`nui-ui`)**: Classic top-left semi-transparent black overlay (`rgba(10, 12, 16, 0.86)`) with a crisp header bar, player selector (Self or any connected player), categorized submenus (Player, World, Vehicles, Weapons, Props & Pickups, Animals & Peds, Ownership & Relationships, Custom Spawn Points, Anti-Cheat & Bans), keyboard (`F4`, `Up/Down/Left/Right`, `Enter`, `Backspace`) and mouse control.
2. **Two-Layer Zero-Trust Admin Security (CON-7 Amendment + CON-8 Integration):**
   - **Layer 1 (Client Rendering Gate)**: `accounts.is_admin` (SQLite `INTEGER NOT NULL DEFAULT 0`) is authoritative on `sixm-server`. `ServerMessage::AuthResult` includes `is_admin: bool`. `sixm-client-core` forwards `NuiEnvelope::AdminState { is_admin, players, spawn_points }` to `nui-ui`. When `is_admin == false`, the trainer overlay DOM node is **never mounted/rendered** and `F4` does nothing. When `is_admin == true`, it is mounted and immediately available.
   - **Layer 2 (Server Enforcement + Instant Auto-Ban `AC-ADMIN-01`)**: `ClientMessage::AdminInvoke { target_session_id, command }` is handled on `sixm-server`. If the sender session does NOT have server-authoritative `is_admin == true`, the server **never executes the action** and immediately emits `AntiCheatSignal::UnauthorizedAdminAttempt` → CON-8 `AC-ADMIN-01` (score 100) → instant SQLite ban + `ServerMessage::Error { code: "BANNED" }` + `kick_tx` WebSocket disconnect + reconnect rejection!
3. **Custom Per-Server Spawn Points ("Сохранить локацию для спавна"):**
   - Admins walk around Vice City / Leonida Keys in-game, stop at any spot, open the top-left black trainer overlay, and press **"Save Spawn Location"** (with optional name & category like `default`, `hospital`, `police`, `gang`, `custom`).
   - The client sends `ClientMessage::AdminInvoke { command: AdminInvokeCommand::SaveSpawnPoint { name, category, position, heading } }`, which `sixm-server` persists in SQLite `custom_spawn_points` and broadcasts updated spawn points to admin sessions.
   - Both the Web Admin Dashboard and In-Game Trainer can list, teleport to, and delete saved spawn points.

## 2. Protocol & Data Model Changes
- **`examples/rp/src/models.rs` & `storage.rs`:**
  - `Account.is_admin: bool` (`ALTER TABLE accounts ADD COLUMN is_admin INTEGER NOT NULL DEFAULT 0` migration-safe).
  - `CustomSpawnPoint { id: Uuid, name: String, category: String, x: f32, y: f32, z: f32, heading: f32, created_by: String, created_at_ms: i64 }` stored in `custom_spawn_points` SQLite table.
  - `StoragePort` methods: `set_account_admin(username, is_admin)`, `list_accounts()`, `save_spawn_point(...)`, `list_spawn_points()`, `delete_spawn_point(id)`.
- **`sixm-protocol/src/lib.rs`:**
  - Add `#[serde(default)] pub is_admin: bool` to `ServerMessage::AuthResult`.
  - Add `CustomSpawnPointDto` and `AdminPlayerSummaryDto`.
  - Add `ClientMessage::AdminInvoke { target_session_id: Option<Uuid>, command: AdminInvokeCommand }` (covering all admin mutations + `SaveSpawnPoint` + `DeleteSpawnPoint` + `TeleportToSpawnPoint`).
  - Add `ServerMessage::AdminStateSync { is_admin: bool, players: Vec<AdminPlayerSummaryDto>, spawn_points: Vec<CustomSpawnPointDto>, last_notice: Option<String> }`.
  - Add `NuiEnvelope::AdminState { is_admin: bool, players: Vec<AdminPlayerSummaryDto>, spawn_points: Vec<CustomSpawnPointDto>, last_notice: Option<String> }` and `NuiEnvelope::AdminInvoke { target_session_id: Option<Uuid>, command: AdminInvokeCommand }`.
- **`sixm-server/src/anticheat.rs`:**
  - Add rule `AC-ADMIN-01` (`score: 100`, category: `"integrity"`, `"Unauthorized non-admin attempted to invoke admin API or WS AdminInvoke"`).
  - Add `AntiCheatSignal::UnauthorizedAdminAttempt { session_id, account_id, username, action }`.
- **`sixm-server/src/server.rs`:**
  - `ServerConfig.admin_usernames: Vec<String>` (loaded from `server.toml` + `SIXM_ADMIN_USERS` CSV env var; automatically grants `is_admin = true` on login).
  - Endpoints:
    - `GET /admin` & `GET /admin/` — serves the embedded single-page Server Admin Web Dashboard (`sixm-server/src/admin_ui.html`).
    - `GET /api/admin/spawn-points`, `POST /api/admin/spawn-points`, `DELETE /api/admin/spawn-points/{id}`
    - `GET /api/admin/accounts`, `POST /api/admin/accounts/role` (toggle `is_admin` for any player account live, syncing `AdminStateSync` to active sessions!)
    - `GET /api/spawn-points` (public read-only list of server custom spawn points).
  - `ClientMessage::AdminInvoke`: checks `session.is_admin == true`; if false → instant `AC-ADMIN-01` ban + disconnect; if true → executes the exact same shared server dispatch helpers used by `/api/admin/*` (zero duplicated business logic!) and returns updated `AdminStateSync`.

## 3. Planned Callbacks (to be instrumented in Debug Pipeline)
1. `sixm-admin-auth-ban` — verifies `is_admin` DB persistence, `AuthResult.is_admin`, authorized `ClientMessage::AdminInvoke`, and instant `AC-ADMIN-01` auto-ban + WS disconnect + reconnect block on non-admin attempt.
2. `sixm-spawn-points-crud` — verifies `custom_spawn_points` SQLite persistence, REST CRUD (`/api/admin/spawn-points`), and in-game `SaveSpawnPoint` capture.
3. `sixm-admin-web-dashboard` — verifies `/admin` HTML delivery, Bearer auth gating, per-player remote control actions, and live API parity across all admin domains.
4. `sixm-ingame-admin-overlay` — verifies `nui-ui` GTA V-style top-left black trainer overlay: hidden/unmounted when `is_admin == false`, rendered and interactive when `is_admin == true`, player target switching, and "Save Spawn Location" capture.
5. `sixm-admin-live-e2e` — live verification with running `sixm-server` + `sixm-launcher`/NUI overlay + browser/screenshot proof of both the Web Admin Dashboard and the GTA V-style In-Game Admin Trainer Overlay.
