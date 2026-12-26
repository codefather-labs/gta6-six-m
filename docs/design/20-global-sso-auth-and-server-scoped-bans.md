# Design 20: SixM Global SSO Authentication (Nickname + Password, Ed25519) & Strictly Server-Scoped Bans

## 1. Security & Product Goals
- **One Global Identity Across All SixM Servers:** A player registers or logs in **once** in the SixM Launcher using `nickname` + `password` and receives an asymmetric Ed25519-signed SSO token usable on every SixM server.
- **Zero Shared Secrets Between Servers:** `sixm-directory` holds the Ed25519 private key and publishes `GET /api/sso/public-key`. Game servers (`sixm-server`) verify `sixm_sso.v1.*` tokens locally with the public key — no community server can forge tokens or impersonate users.
- **Strictly Server-Scoped Bans & Admin Roles:**
  - `sixm-directory` stores **identity only** (never bans, never server admin roles).
  - Each `sixm-server` stores its own SQLite `bans` table (keyed by immutable `global_user_id` + `nickname`) and its own `accounts.is_admin`.
  - Banning a player on Server A blocks them on Server A only; they can still connect to Server B using the exact same SSO token.

## 2. Token Format & Verification (`sixm-protocol::sso`)
```json
{
  "v": 1,
  "iss": "sixm-sso",
  "sub": "550e8400-e29b-41d4-a716-446655440000",
  "nickname": "ViceJason",
  "iat_ms": 1798300000000,
  "exp_ms": 1798904800000,
  "jti": "9b1deb4d-3b7d-4bad-9bdd-2b0d7b3dcb6d"
}
```
Wire format: `sixm_sso.v1.<base64url_nopad(json)>.<base64url_nopad(ed25519_sig_64bytes)>`.
- Verified via `sixm_protocol::sso::verify_sso_token(public_key_b64, token, expected_nickname, now_ms) -> Result<SsoClaims, SsoVerifyError>`.
- Password hashing: 16-byte random salt + PBKDF2-HMAC-SHA256 (100,000 iterations via `ring::pbkdf2`), verified in constant time.

## 3. Component Responsibilities
1. **`sixm-protocol` (`src/sso.rs`):** Shared `SsoClaims`, `SsoPublicKeyDto`, `verify_sso_token`, `sign_sso_token`, `hash_password_pbkdf2`, `verify_password_pbkdf2` (using `ring` + `base64`).
2. **`sixm-directory` (Global SSO IdP):**
   - Persists `ed25519_pkcs8_b64` + `sso_users` (`global_user_id`, `nickname`, `normalized`, `salt_hex`, `password_hash_hex`, `created_at_ms`).
   - Endpoints:
     - `GET /api/sso/public-key`
     - `POST /api/sso/register` (`{ nickname, password }`)
     - `POST /api/sso/login` (`{ nickname, password }`)
     - `POST /api/sso/refresh` (`{ sso_token }`)
     - `GET /api/sso/me` (`Authorization: Bearer <sso_token>`)
3. **`sixm-server` (Relying Party + Server-Scoped Bans):**
   - `ServerConfig.sso_public_key_b64: Option<String>` + automatic startup/background fetch from `{directory_url}/api/sso/public-key` into `RwLock<Option<String>>`.
   - `ClientMessage::Authenticate { username, token }`:
     - Recognizes `sixm_sso.v1.*` tokens, verifies Ed25519 signature + `exp_ms` + `nickname == username`.
     - Upserts/loads local account pinned to `claims.sub` (`global_user_id`) via `StoragePort::get_or_create_account_with_id(global_user_id, nickname, now_ms)` so bans by `account_id` match the immutable global UUID even across reconnects.
     - Enforces ONLY local `self.bans` (Server A ban never affects Server B).
4. **`sixm-launcher` + `launcher-ui` (Unified Launcher SSO UX):**
   - Persists `global_user_id`, `username`, `sso_token`, `sso_expires_at_ms`, `sso_authenticated` in `%APPDATA%\LeonidaRP\config.json`.
   - Actions: `auth.register`, `auth.login`, `auth.logout` (replacing/upgrading legacy nickname-only onboarding with Nickname + Password SSO).
   - `hero.play` automatically writes `username` + `token=<sso_token>` into `sixm-vodka.ini` for whichever server is selected in the Server Browser.

## 4. Planned Callbacks (Instrumented in Debug Pipeline)
1. `sixm-sso-idp` — verifies Ed25519 keypair, PBKDF2 password hashing, `POST /api/sso/register`, `POST /api/sso/login`, `GET /api/sso/me`, `GET /api/sso/public-key`, duplicate nickname rejection, wrong password rejection.
2. `sixm-sso-server-bans` — verifies two independent `sixm-server` instances (Server A & Server B) both trusting the same `sixm-directory` Ed25519 public key: user logs in once, connects to both servers, gets banned on Server A -> rejected on Server A, STILL connects cleanly to Server B!
3. `sixm-sso-launcher-ui` — verifies launcher SSO register/login/logout persistence in `config.json`, `sixm-vodka.ini` token propagation, and live visual screenshot of the Launcher SSO UI.
