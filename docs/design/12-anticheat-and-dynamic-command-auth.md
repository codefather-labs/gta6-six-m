# 12 — Dynamic Session Key Authorization & Server-Authoritative Anti-Cheat Engine (`CON-8`)

**Status:** Planned  
**Constraint:** **CON-8** (Defense-in-Depth for Open-Source Multiplayer Clients: Dynamic Server-Signed Command Envelopes + Server-Authoritative Anti-Cheat Validation & Auto-Ban Engine).

---

## 0. Three-Agent Security Audit Findings (Closed by `CON-8`)

A 3-agent read-only security audit across `sixm-server`, `rp-domain`, `sixm-protocol`, `sixm-client-core`, `sixm-adapter-vodka`, and `sixm-launcher` identified the following critical/high vulnerabilities that MUST be closed as part of `CON-8`:

| ID | Severity | Location | Vulnerability | Mandatory Fix |
|---|---|---|---|---|
| **AUD-C1** | CRITICAL | `sixm-launcher/src/launcher_api.rs:545-617` | `api/catalog/../admin/...` passes `starts_with("api/catalog/")` and normalizes to `/api/admin/*` in `reqwest` (CON-7 bypass) | Strict segment-by-segment path validation rejecting `..`, `.`, `%`, `\`, `\0`, `?`, `#`, `@` + canonical path containment |
| **AUD-C2** | CRITICAL | `sixm-server/src/server.rs:581-606` | `/setjob` in player `SendChat` allows any player to change jobs on self or others without admin authority | Block `/setjob` in unprivileged player chat (server-only admin mutation) |
| **AUD-C3** | CRITICAL | `sixm-server/src/server.rs:2159-2197` | Public `POST /api/phone/sms` with `open_phone: true` calls `dispatch_admin_to_session(AdminAction::SetPhoneState)` outside `/api/admin/*` and broadcasts private SMS to all sessions | Remove `dispatch_admin_to_session` from public `/api/phone/sms`; never globally broadcast private SMS |
| **AUD-C4** | CRITICAL | `sixm-server/src/server.rs:614-680` | `ClientMessage::ResourceEvent` and `ClientMessage::GameEvent` blindly rebroadcast unauthenticated/reserved events (`OnConnect`, `OnStart`, `phone_sms`, `anticheat_ban`, `economy:*`, `property:*`) | Enforce reserved-event/resource blocklist at ingress; trigger `AC-SPOOF-01` / `AC-ASSET-01` / `AC-MONEY-01` instant ban |
| **AUD-C5** | CRITICAL | `sixm-adapter-vodka/src/driver.rs:155, 264-275` | `FreeroamBootstrapConfig::default().invincible = true` grants unilateral client-side godmode without server confirmation | Set `invincible: false` by default; only allow invincibility via server-signed `AdminAction::SetInvincible` |
| **AUD-H1** | HIGH | `sixm-server/src/server.rs:381-426, 2224-2280` | `UpdateTransform`/`UpdateTelemetry` accept `NaN`/`Inf` & arbitrary HP; removing a session doesn't drop its live WS loop | Reject non-finite floats (`AC-MALFORMED-01`); add `kick_tx: oneshot::Sender<String>` to `ConnectedSession` wired into `handle_ws_connection`'s `tokio::select!` |
| **AUD-H2** | HIGH | `sixm-server/src/server.rs:2290` | Non-constant-time Bearer token comparison (`==`) | Use constant-time byte comparison in `require_admin_bearer` |

---

## 1. Threat Model for an Open-Source Multiplayer Framework

Because SIXM's client source code is open-source, any attacker can inspect the wire protocol and client APIs or attempt to recompile a modified client. Security therefore requires **two complementary layers**:

1. **Layer 1 — Dynamic Ephemeral Session Keys & HMAC-SHA256 Command Signatures (`sixm-protocol` + `sixm-client-core` + `sixm-server`):**
   - Prevents local API injection, packet replay, MITM forgery, and unauthorized triggering of privileged `AdminAction` / `Teleport` commands on legitimate clients.
   - On `ClientMessage::Hello`, `sixm-server` generates a cryptographically random 256-bit ephemeral `session_key` (`key_epoch = 1`) and sends it in `ServerMessage::Welcome`.
   - Keys rotate dynamically via `ServerMessage::KeyRotate { key_epoch, new_key_hex, issued_at_ms }` (periodic or on-demand via `POST /api/admin/security/rotate-keys`).
   - Every `ServerMessage::AdminCommand` and `ServerMessage::Teleport` carries `auth: Option<CommandAuthProof>` containing `{ key_epoch, seq, expires_at_ms, signature_hex }` computed via pure-Rust RFC 2104 **HMAC-SHA256**.
   - `sixm-client-core`'s `SessionCommandVerifier` rejects any command with a missing, invalid, expired, or non-monotonic `seq` signature and reports a `security_alert` event to the server.

2. **Layer 2 — Asynchronous Background Anti-Cheat Validation & Auto-Ban Worker (`sixm-server/src/anticheat.rs`):**
   - Even if an attacker compiles a modified client binary that bypasses Layer 1, **the server trusts nothing without logical validation** against each session's `AuthorizedLedger`.
   - **Zero Main-Thread Blocking (Async Worker Architecture):** The 20Hz authoritative tick loop and WebSocket ingress handlers NEVER run heavy anti-cheat rule evaluation inline. Instead, they enqueue lightweight `AntiCheatSignal` messages (`TransformSample`, `TelemetrySample`, `GameEventSample`, `AuthorizedGrant`, `SessionDisconnected`) via a lock-free `tokio::sync::mpsc` channel to a dedicated background async `AntiCheatWorker` (`tokio::spawn`).
   - The background worker evaluates all logical rules, updates per-session `AuthorizedLedger` & risk scores, persists bans to `BanRegistry`, emits `anticheat_ban` events, and sends immediate disconnect/ban commands back to the target session asynchronously.
   - Every server-granted teleport, heal, damage, invincibility toggle, weapon grant, vehicle spawn, or cash change is logged in `AuthorizedLedger` with timestamps and grace windows.

---

## 2. Logical Anti-Cheat Rules (`sixm-server/src/anticheat.rs`)

| Rule ID | Cheat Vector | Logical Check | Default Score |
|---|---|---|---|
| `AC-TP-01` | Teleport Hack | `Δdistance > 45.0m` in a single tick without an active server-authorized teleport grace window | **100 (Instant Ban)** |
| `AC-SPEED-01` | Speedhack | Horizontal speed `> 18.0 m/s` on foot or `> 115.0 m/s` in vehicle sustained across ticks without authorized velocity/teleport | **50** |
| `AC-FLY-01` | Fly / NoClip | Sustained upward Z climb `> 12.0m` while `on_foot && !in_vehicle && !swimming` without authorized teleport/velocity | **50** |
| `AC-GOD-01` | Godmode / Health-Lock | Client reports `OnTakeHit` / `OnTakeDamage` (or server applied `ApplyDamage`), `invincible_allowed == false`, yet reported `health` did not decrease | **100 (Instant Ban)** |
| `AC-HEAL-01` | Unauthorized Heal | Reported `health` increases by `>= 15` (or `armor` increases by `>= 15`) without server-authorized `SetHealth` or `OnRespawn` | **50** |
| `AC-INV-01` | Unauthorized Invincibility | Telemetry reports `is_invincible == true` when `AuthorizedLedger.invincible_allowed == false` | **100 (Instant Ban)** |
| `AC-WEP-01` | Unauthorized Weapon Spawn | Telemetry reports a non-unarmed `current_weapon_hash` not present in `AuthorizedLedger.allowed_weapons` (when strict loadout enforcement is enabled) | **50** |
| `AC-MONEY-01` | Money / Balance Tampering | Reported cash delta exceeds server-authorized cash ledger | **100 (Instant Ban)** |
| `AC-RATE-01` | Event Flood / Packet Spam | More than 60 `GameEvent` packets/sec from a single session | **35** |

---

## 3. Violation Scoring, Auto-Ban & Server-Only Admin Controls (`CON-7`)

- Cumulative violation score per session; hitting `ban_threshold` (default `100`) triggers automatic **Ban**:
  1. Persists a `BanRecord` (`ban_id`, `account_id`, `username`, `reason`, `rule_id`, `score`, `evidence`, `banned_at_ms`, `expires_at_ms`).
  2. Emits `GameEvent::custom("anticheat_ban", ...)` on the authoritative `EventBus`.
  3. Sends `ServerMessage::Error { code: "BANNED", message }` and drops the session's WebSocket.
  4. Rejects all future `Authenticate` attempts from banned usernames/accounts.
- Protected strictly under `CON-7` Bearer auth (`SIXM_ADMIN_TOKEN`):
  - `GET /api/admin/anticheat/rules`
  - `GET /api/admin/anticheat/violations`
  - `GET /api/admin/bans`
  - `POST /api/admin/bans`
  - `POST /api/admin/bans/unban`
  - `POST /api/admin/security/rotate-keys`

---

## 4. Verification Contracts & Planned Callbacks

1. `sixm-sec-proto`: Unit + loopback tests for pure-Rust SHA-256 / HMAC-SHA256, `CommandAuthProof` signing/verification, replay rejection, TTL expiry, and key rotation.
2. `sixm-sec-client`: Mocked `ClientRuntime` integration test verifying valid signed `AdminCommand` executes, while unsigned/forged/replayed commands are dropped and emit `security_alert`.
3. `sixm-anticheat-server`: Unit + E2E tests for all anti-cheat rules, `AuthorizedLedger` grace windows (zero false positives on legitimate server teleports/heals), automatic ban + WS disconnect + reconnect block, and `CON-7` Bearer-guarded `/api/admin/anticheat/*` & `/api/admin/bans`.
4. `sixm-anticheat-e2e`: Full multi-client attack simulation test (legit player vs cheater) verifying end-to-end key rotation, forged command drop, godmode/teleport/weapon ban, and zero impact on legit players.
