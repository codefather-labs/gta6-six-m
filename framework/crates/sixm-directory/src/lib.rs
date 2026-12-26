use axum::{
    extract::{Query, State},
    http::{header::AUTHORIZATION, StatusCode},
    response::IntoResponse,
    routing::{get, post},
    Json, Router,
};
use chrono::Utc;
use serde::{Deserialize, Serialize};
use sixm_protocol::{
    constant_time_eq, generate_ed25519_keypair_pkcs8, hash_password_pbkdf2,
    public_key_b64_from_pkcs8, sign_sso_token, verify_password_pbkdf2, verify_sso_token,
    SsoClaims, SsoPublicKeyDto, SSO_DEFAULT_TTL_MS, SSO_ISSUER,
};
use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};
use tokio::net::TcpListener;
use tokio::task::JoinHandle;
use tracing::{info, warn};
use uuid::Uuid;

/// Configuration for the CON-7 client-facing Master Server Directory (`sixm-directory`).
#[derive(Debug, Clone)]
pub struct DirectoryConfig {
    pub bind_addr: String,
    pub state_file: Option<PathBuf>,
    /// Seconds without a heartbeat before a server is pruned from `GET /api/servers`.
    pub server_ttl_secs: u64,
    /// Strictly opt-in debug mode (`MULTITOOL_DEBUG_MODE=1`, off by default).
    pub debug_mode: bool,
    pub debug_token: String,
    pub callback_url: Option<String>,
}

impl Default for DirectoryConfig {
    fn default() -> Self {
        Self {
            bind_addr: "127.0.0.1:7799".into(),
            state_file: Some(PathBuf::from("data/sixm-directory.json")),
            server_ttl_secs: 45,
            debug_mode: false,
            debug_token: "dev-debug-token".into(),
            callback_url: None,
        }
    }
}

impl DirectoryConfig {
    pub fn from_env() -> Self {
        let mut cfg = Self::default();
        if let Ok(v) = std::env::var("SIXM_DIRECTORY_BIND") {
            if !v.trim().is_empty() {
                cfg.bind_addr = v;
            }
        }
        if let Ok(v) = std::env::var("SIXM_DIRECTORY_STATE_FILE") {
            if v == ":memory:" {
                cfg.state_file = None;
            } else if !v.trim().is_empty() {
                cfg.state_file = Some(PathBuf::from(v));
            }
        }
        if let Ok(v) = std::env::var("SIXM_DIRECTORY_SERVER_TTL_SECS") {
            if let Ok(s) = v.parse::<u64>() {
                cfg.server_ttl_secs = s.clamp(5, 3600);
            }
        }
        cfg.debug_mode = std::env::var("MULTITOOL_DEBUG_MODE").unwrap_or_default() == "1";
        if let Ok(v) = std::env::var("MULTITOOL_DEBUG_TOKEN") {
            if !v.trim().is_empty() {
                cfg.debug_token = v;
            }
        }
        if cfg.debug_mode {
            if let Ok(url) = std::env::var("MULTITOOL_CALLBACK_URL") {
                if !url.trim().is_empty() {
                    cfg.callback_url = Some(url);
                }
            }
        }
        cfg
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RegisteredServerEntry {
    pub id: String,
    pub name: String,
    pub ws_url: String,
    pub http_url: String,
    pub tags: Vec<String>,
    pub players: u32,
    pub max_players: u32,
    pub gamemode: String,
    pub online: bool,
    pub last_heartbeat_ms: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ServerHeartbeatRequest {
    pub id: String,
    pub name: String,
    pub ws_url: String,
    pub http_url: String,
    #[serde(default)]
    pub tags: Vec<String>,
    pub players: u32,
    pub max_players: u32,
    #[serde(default = "default_gamemode")]
    pub gamemode: String,
}

fn default_gamemode() -> String {
    "freeroam-rp".into()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RegisteredPlayerRecord {
    pub player_id: Uuid,
    pub nickname: String,
    pub normalized: String,
    pub session_token: String,
    pub registered_at_ms: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RegisterNicknameRequest {
    pub nickname: String,
    #[serde(default)]
    pub client_id: Option<Uuid>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RegisterNicknameResponse {
    pub ok: bool,
    pub player_id: Option<Uuid>,
    pub nickname: String,
    pub session_token: Option<String>,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CheckNicknameResponse {
    pub valid: bool,
    pub available: bool,
    pub normalized: String,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SsoUserRecord {
    pub global_user_id: Uuid,
    pub nickname: String,
    pub normalized: String,
    pub salt_hex: String,
    pub password_hash_hex: String,
    pub created_at_ms: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SsoAuthRequest {
    pub nickname: String,
    pub password: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SsoRefreshRequest {
    pub sso_token: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SsoAuthResponse {
    pub ok: bool,
    pub global_user_id: Option<Uuid>,
    pub nickname: String,
    pub sso_token: Option<String>,
    pub expires_at_ms: Option<i64>,
    pub error: Option<String>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct PersistedDirectoryFile {
    #[serde(default)]
    players: Vec<RegisteredPlayerRecord>,
    #[serde(default)]
    ed25519_pkcs8_b64: Option<String>,
    #[serde(default)]
    sso_users: Vec<SsoUserRecord>,
}

/// Validates a player nickname: 3..=24 ASCII characters (`A-Z`, `a-z`, `0-9`, `_`, `-`, `.`),
/// cannot start/end with punctuation, and rejects reserved system names.
pub fn validate_nickname(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.len() < 3 {
        return Err("Nickname must be at least 3 characters".into());
    }
    if trimmed.len() > 24 {
        return Err("Nickname must be at most 24 characters".into());
    }
    if !trimmed
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))
    {
        return Err("Nickname may only contain letters, digits, '_', '-', and '.'".into());
    }
    let first = trimmed.chars().next().unwrap();
    let last = trimmed.chars().last().unwrap();
    if !first.is_ascii_alphanumeric() || !last.is_ascii_alphanumeric() {
        return Err("Nickname must start and end with a letter or digit".into());
    }
    let lower = trimmed.to_ascii_lowercase();
    if matches!(lower.as_str(), "admin" | "server" | "system" | "console" | "root") {
        return Err("Nickname is reserved".into());
    }
    Ok(trimmed.to_string())
}

pub struct DirectoryState {
    pub config: DirectoryConfig,
    pub servers: RwLock<HashMap<String, RegisteredServerEntry>>,
    pub players_by_norm: RwLock<HashMap<String, RegisteredPlayerRecord>>,
    pub sso_users_by_norm: RwLock<HashMap<String, SsoUserRecord>>,
    pub ed25519_pkcs8_b64: String,
    pub sso_public_key_b64: String,
    pub debug_approved: RwLock<bool>,
}

impl DirectoryState {
    pub fn new(config: DirectoryConfig) -> Arc<Self> {
        let mut players_by_norm = HashMap::new();
        let mut sso_users_by_norm = HashMap::new();
        let mut loaded_pkcs8: Option<String> = None;
        if let Some(path) = config.state_file.as_deref() {
            if let Ok(raw) = std::fs::read_to_string(path) {
                if let Ok(file) = serde_json::from_str::<PersistedDirectoryFile>(&raw) {
                    for rec in file.players {
                        players_by_norm.insert(rec.normalized.clone(), rec);
                    }
                    for u in file.sso_users {
                        sso_users_by_norm.insert(u.normalized.clone(), u);
                    }
                    loaded_pkcs8 = file.ed25519_pkcs8_b64;
                }
            }
        }
        let ed25519_pkcs8_b64 = loaded_pkcs8
            .filter(|k| public_key_b64_from_pkcs8(k).is_ok())
            .unwrap_or_else(generate_ed25519_keypair_pkcs8);
        let sso_public_key_b64 = public_key_b64_from_pkcs8(&ed25519_pkcs8_b64)
            .expect("valid Ed25519 public key from generated PKCS#8");
        let state = Arc::new(Self {
            config,
            servers: RwLock::new(HashMap::new()),
            players_by_norm: RwLock::new(players_by_norm),
            sso_users_by_norm: RwLock::new(sso_users_by_norm),
            ed25519_pkcs8_b64,
            sso_public_key_b64,
            debug_approved: RwLock::new(false),
        });
        state.persist_players();
        state
    }

    fn persist_players(&self) {
        let Some(path) = self.config.state_file.as_deref() else {
            return;
        };
        let players: Vec<RegisteredPlayerRecord> = self
            .players_by_norm
            .read()
            .unwrap()
            .values()
            .cloned()
            .collect();
        let sso_users: Vec<SsoUserRecord> = self
            .sso_users_by_norm
            .read()
            .unwrap()
            .values()
            .cloned()
            .collect();
        if let Err(e) = write_persisted_file(
            path,
            &PersistedDirectoryFile {
                players,
                ed25519_pkcs8_b64: Some(self.ed25519_pkcs8_b64.clone()),
                sso_users,
            },
        ) {
            warn!(error = %e, path = %path.display(), "failed to persist sixm-directory state");
        }
    }

    pub fn sso_public_key_dto(&self) -> SsoPublicKeyDto {
        SsoPublicKeyDto {
            kid: "sixm-sso-ed25519-v1".into(),
            alg: "Ed25519".into(),
            public_key_b64: self.sso_public_key_b64.clone(),
        }
    }

    fn issue_sso_token(&self, user: &SsoUserRecord) -> Result<(String, i64), String> {
        let now_ms = Utc::now().timestamp_millis();
        let exp_ms = now_ms + SSO_DEFAULT_TTL_MS;
        let claims = SsoClaims {
            v: 1,
            iss: SSO_ISSUER.into(),
            sub: user.global_user_id,
            nickname: user.nickname.clone(),
            iat_ms: now_ms,
            exp_ms,
            jti: Uuid::new_v4(),
        };
        let tok = sign_sso_token(&self.ed25519_pkcs8_b64, &claims).map_err(|e| e.to_string())?;
        Ok((tok, exp_ms))
    }

    pub fn sso_register(
        &self,
        raw_nickname: &str,
        password: &str,
    ) -> Result<(SsoUserRecord, String, i64), (StatusCode, String)> {
        let clean = validate_nickname(raw_nickname).map_err(|e| (StatusCode::BAD_REQUEST, e))?;
        if password.len() < 6 {
            return Err((
                StatusCode::BAD_REQUEST,
                "Password must be at least 6 characters".into(),
            ));
        }
        let norm = clean.to_ascii_lowercase();
        let (salt_hex, password_hash_hex) = hash_password_pbkdf2(password);
        let rec = {
            let mut users = self.sso_users_by_norm.write().unwrap();
            if users.contains_key(&norm) {
                return Err((
                    StatusCode::CONFLICT,
                    format!("Nickname '{clean}' is already registered"),
                ));
            }
            let rec = SsoUserRecord {
                global_user_id: Uuid::new_v4(),
                nickname: clean,
                normalized: norm.clone(),
                salt_hex,
                password_hash_hex,
                created_at_ms: Utc::now().timestamp_millis(),
            };
            users.insert(norm, rec.clone());
            rec
        };
        self.persist_players();
        let (tok, exp) = self
            .issue_sso_token(&rec)
            .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e))?;
        Ok((rec, tok, exp))
    }

    pub fn sso_login(
        &self,
        raw_nickname: &str,
        password: &str,
    ) -> Result<(SsoUserRecord, String, i64), (StatusCode, String)> {
        let norm = raw_nickname.trim().to_ascii_lowercase();
        let rec = {
            let users = self.sso_users_by_norm.read().unwrap();
            users.get(&norm).cloned()
        };
        let Some(user) = rec else {
            return Err((
                StatusCode::UNAUTHORIZED,
                "Invalid nickname or password".into(),
            ));
        };
        if !verify_password_pbkdf2(password, &user.salt_hex, &user.password_hash_hex) {
            return Err((
                StatusCode::UNAUTHORIZED,
                "Invalid nickname or password".into(),
            ));
        }
        let (tok, exp) = self
            .issue_sso_token(&user)
            .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e))?;
        Ok((user, tok, exp))
    }

    /// Removes servers whose last heartbeat is older than `server_ttl_secs`.
    pub fn prune_stale_servers(&self, now_ms: i64) -> usize {
        let ttl_ms = (self.config.server_ttl_secs as i64) * 1000;
        let mut map = self.servers.write().unwrap();
        let before = map.len();
        map.retain(|_, srv| now_ms.saturating_sub(srv.last_heartbeat_ms) <= ttl_ms);
        before.saturating_sub(map.len())
    }

    pub fn upsert_heartbeat(&self, req: ServerHeartbeatRequest, now_ms: i64) -> RegisteredServerEntry {
        let entry = RegisteredServerEntry {
            id: req.id.clone(),
            name: req.name,
            ws_url: req.ws_url,
            http_url: req.http_url,
            tags: req.tags,
            players: req.players,
            max_players: req.max_players,
            gamemode: req.gamemode,
            online: true,
            last_heartbeat_ms: now_ms,
        };
        self.servers
            .write()
            .unwrap()
            .insert(req.id, entry.clone());
        entry
    }

    pub fn active_servers(&self, now_ms: i64) -> Vec<RegisteredServerEntry> {
        self.prune_stale_servers(now_ms);
        let mut list: Vec<RegisteredServerEntry> =
            self.servers.read().unwrap().values().cloned().collect();
        list.sort_by(|a, b| b.players.cmp(&a.players).then_with(|| a.name.cmp(&b.name)));
        list
    }

    pub fn register_nickname(
        &self,
        raw_nickname: &str,
        client_id: Option<Uuid>,
    ) -> Result<RegisteredPlayerRecord, (StatusCode, String)> {
        let clean = validate_nickname(raw_nickname).map_err(|e| (StatusCode::BAD_REQUEST, e))?;
        let norm = clean.to_ascii_lowercase();

        {
            let map = self.players_by_norm.read().unwrap();
            if let Some(existing) = map.get(&norm) {
                if client_id == Some(existing.player_id) {
                    return Ok(existing.clone());
                }
                return Err((
                    StatusCode::CONFLICT,
                    format!("Nickname '{clean}' is already taken"),
                ));
            }
        }

        let player_id = client_id.unwrap_or_else(Uuid::new_v4);
        let record = RegisteredPlayerRecord {
            player_id,
            nickname: clean,
            normalized: norm.clone(),
            session_token: format!("sixm-dir-{}", Uuid::new_v4().simple()),
            registered_at_ms: Utc::now().timestamp_millis(),
        };
        self.players_by_norm
            .write()
            .unwrap()
            .insert(norm, record.clone());
        self.persist_players();
        Ok(record)
    }
}

fn write_persisted_file(path: &Path, data: &PersistedDirectoryFile) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let json = serde_json::to_string_pretty(data)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    std::fs::write(path, json)
}

async fn health_handler(State(state): State<Arc<DirectoryState>>) -> impl IntoResponse {
    let now_ms = Utc::now().timestamp_millis();
    let active_servers = state.active_servers(now_ms).len();
    let registered_players = state.players_by_norm.read().unwrap().len();
    Json(serde_json::json!({
        "status": "ok",
        "service": "sixm-directory",
        "version": env!("CARGO_PKG_VERSION"),
        "active_servers": active_servers,
        "registered_players": registered_players,
    }))
}

async fn list_servers_handler(State(state): State<Arc<DirectoryState>>) -> impl IntoResponse {
    let now_ms = Utc::now().timestamp_millis();
    let servers = state.active_servers(now_ms);
    Json(serde_json::json!({ "servers": servers }))
}

async fn heartbeat_handler(
    State(state): State<Arc<DirectoryState>>,
    Json(req): Json<ServerHeartbeatRequest>,
) -> impl IntoResponse {
    if req.id.trim().is_empty() || req.ws_url.trim().is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "ok": false, "error": "id and ws_url are required" })),
        );
    }
    let now_ms = Utc::now().timestamp_millis();
    let entry = state.upsert_heartbeat(req, now_ms);
    let active_servers = state.active_servers(now_ms).len();
    (
        StatusCode::OK,
        Json(serde_json::json!({
            "ok": true,
            "server_id": entry.id,
            "active_servers": active_servers,
        })),
    )
}

async fn register_nickname_handler(
    State(state): State<Arc<DirectoryState>>,
    Json(req): Json<RegisterNicknameRequest>,
) -> impl IntoResponse {
    match state.register_nickname(&req.nickname, req.client_id) {
        Ok(rec) => (
            StatusCode::OK,
            Json(RegisterNicknameResponse {
                ok: true,
                player_id: Some(rec.player_id),
                nickname: rec.nickname,
                session_token: Some(rec.session_token),
                error: None,
            }),
        ),
        Err((status, msg)) => (
            status,
            Json(RegisterNicknameResponse {
                ok: false,
                player_id: None,
                nickname: req.nickname,
                session_token: None,
                error: Some(msg),
            }),
        ),
    }
}

#[derive(Debug, Deserialize)]
struct CheckQuery {
    nickname: String,
}

async fn check_nickname_handler(
    State(state): State<Arc<DirectoryState>>,
    Query(q): Query<CheckQuery>,
) -> impl IntoResponse {
    match validate_nickname(&q.nickname) {
        Ok(clean) => {
            let norm = clean.to_ascii_lowercase();
            let taken = state.players_by_norm.read().unwrap().contains_key(&norm);
            Json(CheckNicknameResponse {
                valid: true,
                available: !taken,
                normalized: norm,
                error: None,
            })
        }
        Err(err) => Json(CheckNicknameResponse {
            valid: false,
            available: false,
            normalized: q.nickname.trim().to_ascii_lowercase(),
            error: Some(err),
        }),
    }
}

fn verify_debug_bearer(headers: &axum::http::HeaderMap, expected: &str) -> bool {
    let Some(val) = headers.get(AUTHORIZATION).and_then(|v| v.to_str().ok()) else {
        return false;
    };
    let Some(tok) = val.strip_prefix("Bearer ") else {
        return false;
    };
    constant_time_eq(tok.as_bytes(), expected.as_bytes())
}

async fn debug_status_handler(
    State(state): State<Arc<DirectoryState>>,
    headers: axum::http::HeaderMap,
) -> impl IntoResponse {
    if !verify_debug_bearer(&headers, &state.config.debug_token) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(serde_json::json!({ "error": "unauthorized" })),
        );
    }
    let now_ms = Utc::now().timestamp_millis();
    (
        StatusCode::OK,
        Json(serde_json::json!({
            "service": "sixm-directory",
            "debug_mode": state.config.debug_mode,
            "approved": *state.debug_approved.read().unwrap(),
            "active_servers": state.active_servers(now_ms).len(),
            "registered_players": state.players_by_norm.read().unwrap().len(),
        })),
    )
}

async fn debug_approve_handler(
    State(state): State<Arc<DirectoryState>>,
    headers: axum::http::HeaderMap,
) -> impl IntoResponse {
    if !verify_debug_bearer(&headers, &state.config.debug_token) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(serde_json::json!({ "error": "unauthorized" })),
        );
    }
    *state.debug_approved.write().unwrap() = true;
    (StatusCode::OK, Json(serde_json::json!({ "approved": true })))
}

async fn sso_public_key_handler(State(state): State<Arc<DirectoryState>>) -> impl IntoResponse {
    Json(state.sso_public_key_dto())
}

async fn sso_register_handler(
    State(state): State<Arc<DirectoryState>>,
    Json(req): Json<SsoAuthRequest>,
) -> impl IntoResponse {
    match state.sso_register(&req.nickname, &req.password) {
        Ok((user, tok, exp)) => (
            StatusCode::OK,
            Json(SsoAuthResponse {
                ok: true,
                global_user_id: Some(user.global_user_id),
                nickname: user.nickname,
                sso_token: Some(tok),
                expires_at_ms: Some(exp),
                error: None,
            }),
        ),
        Err((status, msg)) => (
            status,
            Json(SsoAuthResponse {
                ok: false,
                global_user_id: None,
                nickname: req.nickname,
                sso_token: None,
                expires_at_ms: None,
                error: Some(msg),
            }),
        ),
    }
}

async fn sso_login_handler(
    State(state): State<Arc<DirectoryState>>,
    Json(req): Json<SsoAuthRequest>,
) -> impl IntoResponse {
    match state.sso_login(&req.nickname, &req.password) {
        Ok((user, tok, exp)) => (
            StatusCode::OK,
            Json(SsoAuthResponse {
                ok: true,
                global_user_id: Some(user.global_user_id),
                nickname: user.nickname,
                sso_token: Some(tok),
                expires_at_ms: Some(exp),
                error: None,
            }),
        ),
        Err((status, msg)) => (
            status,
            Json(SsoAuthResponse {
                ok: false,
                global_user_id: None,
                nickname: req.nickname,
                sso_token: None,
                expires_at_ms: None,
                error: Some(msg),
            }),
        ),
    }
}

async fn sso_refresh_handler(
    State(state): State<Arc<DirectoryState>>,
    Json(req): Json<SsoRefreshRequest>,
) -> impl IntoResponse {
    let now_ms = Utc::now().timestamp_millis();
    let claims = match verify_sso_token(&state.sso_public_key_b64, &req.sso_token, None, now_ms) {
        Ok(c) => c,
        Err(e) => {
            return (
                StatusCode::UNAUTHORIZED,
                Json(SsoAuthResponse {
                    ok: false,
                    global_user_id: None,
                    nickname: String::new(),
                    sso_token: None,
                    expires_at_ms: None,
                    error: Some(e.to_string()),
                }),
            );
        }
    };
    let norm = claims.nickname.to_ascii_lowercase();
    let user = state.sso_users_by_norm.read().unwrap().get(&norm).cloned();
    let Some(user) = user else {
        return (
            StatusCode::UNAUTHORIZED,
            Json(SsoAuthResponse {
                ok: false,
                global_user_id: None,
                nickname: claims.nickname,
                sso_token: None,
                expires_at_ms: None,
                error: Some("SSO account not found".into()),
            }),
        );
    };
    match state.issue_sso_token(&user) {
        Ok((tok, exp)) => (
            StatusCode::OK,
            Json(SsoAuthResponse {
                ok: true,
                global_user_id: Some(user.global_user_id),
                nickname: user.nickname,
                sso_token: Some(tok),
                expires_at_ms: Some(exp),
                error: None,
            }),
        ),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(SsoAuthResponse {
                ok: false,
                global_user_id: None,
                nickname: user.nickname,
                sso_token: None,
                expires_at_ms: None,
                error: Some(e),
            }),
        ),
    }
}

async fn sso_me_handler(
    State(state): State<Arc<DirectoryState>>,
    headers: axum::http::HeaderMap,
) -> impl IntoResponse {
    let token = headers
        .get(AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.strip_prefix("Bearer "))
        .unwrap_or("");
    let now_ms = Utc::now().timestamp_millis();
    match verify_sso_token(&state.sso_public_key_b64, token, None, now_ms) {
        Ok(claims) => (
            StatusCode::OK,
            Json(serde_json::json!({
                "ok": true,
                "global_user_id": claims.sub,
                "nickname": claims.nickname,
                "issued_at_ms": claims.iat_ms,
                "expires_at_ms": claims.exp_ms,
            })),
        ),
        Err(e) => (
            StatusCode::UNAUTHORIZED,
            Json(serde_json::json!({ "ok": false, "error": e.to_string() })),
        ),
    }
}

/// Builds the CON-7 client-facing Master Server Directory & Global SSO IdP router (zero `/api/admin/*` or ban routes).
pub fn build_directory_router(state: Arc<DirectoryState>) -> Router {
    let mut router = Router::new()
        .route("/health", get(health_handler))
        .route("/api/servers", get(list_servers_handler))
        .route("/api/servers/heartbeat", post(heartbeat_handler))
        .route("/api/players/register-nickname", post(register_nickname_handler))
        .route("/api/players/check", get(check_nickname_handler))
        .route("/api/sso/public-key", get(sso_public_key_handler))
        .route("/api/sso/register", post(sso_register_handler))
        .route("/api/sso/login", post(sso_login_handler))
        .route("/api/sso/refresh", post(sso_refresh_handler))
        .route("/api/sso/me", get(sso_me_handler));

    if state.config.debug_mode {
        router = router
            .route("/debug/status", get(debug_status_handler))
            .route("/debug/approve", post(debug_approve_handler));
    }

    router.with_state(state)
}

pub struct RunningDirectory {
    pub addr: SocketAddr,
    pub state: Arc<DirectoryState>,
    pub task: JoinHandle<()>,
}

impl RunningDirectory {
    pub fn shutdown(self) {
        self.task.abort();
    }
}

pub async fn spawn_directory(config: DirectoryConfig) -> Result<RunningDirectory, std::io::Error> {
    let state = DirectoryState::new(config.clone());
    let listener = TcpListener::bind(&config.bind_addr).await?;
    let addr = listener.local_addr()?;
    let app = build_directory_router(state.clone());
    info!(%addr, "SIXM Master Server Directory listening");
    let task = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    Ok(RunningDirectory { addr, state, task })
}

#[cfg(test)]
mod tests {
    use super::*;
    use rp_domain::{RpDomainService, SqliteStorage};
    use sixm_server::{spawn_server, RpServerState, ServerConfig};

    #[test]
    fn nickname_validation_enforces_rules_and_rejects_reserved() {
        assert_eq!(validate_nickname("  Jason_VC  ").unwrap(), "Jason_VC");
        assert_eq!(validate_nickname("Lucia.99").unwrap(), "Lucia.99");
        assert!(validate_nickname("ab").is_err());
        assert!(validate_nickname("a".repeat(25).as_str()).is_err());
        assert!(validate_nickname("_leading").is_err());
        assert!(validate_nickname("bad space").is_err());
        assert!(validate_nickname("Admin").is_err());
    }

    #[test]
    fn server_ttl_pruning_and_nickname_reclaim_work() {
        let tmp = std::env::temp_dir().join(format!("sixm_dir_unit_{}.json", Uuid::new_v4()));
        let state = DirectoryState::new(DirectoryConfig {
            bind_addr: "127.0.0.1:0".into(),
            state_file: Some(tmp.clone()),
            server_ttl_secs: 30,
            ..Default::default()
        });

        state.upsert_heartbeat(
            ServerHeartbeatRequest {
                id: "srv-1".into(),
                name: "Vice Life RP".into(),
                ws_url: "ws://127.0.0.1:7777/ws".into(),
                http_url: "http://127.0.0.1:7777".into(),
                tags: vec!["RP".into()],
                players: 2,
                max_players: 64,
                gamemode: "freeroam-rp".into(),
            },
            10_000,
        );
        assert_eq!(state.active_servers(25_000).len(), 1);
        // After 31s without heartbeat, server is pruned
        assert_eq!(state.active_servers(42_000).len(), 0);

        let rec = state.register_nickname("VicePlayer", None).unwrap();
        // Same client_id can re-claim its own nickname
        let same = state
            .register_nickname("viceplayer", Some(rec.player_id))
            .unwrap();
        assert_eq!(same.player_id, rec.player_id);
        // Different client_id gets 409 Conflict
        let err = state
            .register_nickname("VICEPLAYER", Some(Uuid::new_v4()))
            .unwrap_err();
        assert_eq!(err.0, StatusCode::CONFLICT);

        // Reload from disk verifies persistence
        let reloaded = DirectoryState::new(DirectoryConfig {
            bind_addr: "127.0.0.1:0".into(),
            state_file: Some(tmp.clone()),
            ..Default::default()
        });
        assert!(reloaded.players_by_norm.read().unwrap().contains_key("viceplayer"));
        let _ = std::fs::remove_file(tmp);
    }

    #[tokio::test]
    async fn directory_receives_sixm_server_heartbeat_and_registers_nickname() {
        let tmp = std::env::temp_dir().join(format!("sixm_dir_e2e_{}.json", Uuid::new_v4()));
        let dir = spawn_directory(DirectoryConfig {
            bind_addr: "127.0.0.1:0".into(),
            state_file: Some(tmp.clone()),
            server_ttl_secs: 60,
            debug_mode: true,
            debug_token: "test-debug-tok".into(),
            callback_url: None,
        })
        .await
        .expect("spawn directory");
        let dir_url = format!("http://{}", dir.addr);

        // Start real sixm-server pointing at our local sixm-directory
        let mut scfg = ServerConfig::default();
        scfg.bind_addr = "127.0.0.1:0".into();
        scfg.server_id = "vice-life-official".into();
        scfg.server_name = "Vice Life RP [Official]".into();
        scfg.directory_url = Some(dir_url.clone());

        let storage = Arc::new(SqliteStorage::open_in_memory().unwrap());
        let domain = Arc::new(RpDomainService::new(storage, scfg.spatial_cell_size));
        let server_state = RpServerState::new(scfg, domain);
        let server = spawn_server(server_state).await.expect("spawn sixm-server");

        let http = reqwest::Client::new();

        // Wait up to 3s for sixm-server's initial heartbeat to land in sixm-directory
        let mut discovered = Vec::new();
        for _ in 0..30 {
            let body: serde_json::Value = http
                .get(format!("{dir_url}/api/servers"))
                .send()
                .await
                .unwrap()
                .json()
                .await
                .unwrap();
            let list = body["servers"].as_array().cloned().unwrap_or_default();
            if !list.is_empty() {
                discovered = list;
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
        assert_eq!(discovered.len(), 1, "sixm-server must auto-register in sixm-directory");
        assert_eq!(discovered[0]["id"], "vice-life-official");
        assert_eq!(discovered[0]["name"], "Vice Life RP [Official]");
        assert_eq!(
            discovered[0]["ws_url"],
            format!("ws://{}/ws", server.addr)
        );

        // Register nickname via directory
        let reg: RegisterNicknameResponse = http
            .post(format!("{dir_url}/api/players/register-nickname"))
            .json(&RegisterNicknameRequest {
                nickname: "LeonidaRacer".into(),
                client_id: None,
            })
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert!(reg.ok);
        assert_eq!(reg.nickname, "LeonidaRacer");
        assert!(reg.player_id.is_some());

        // Check availability returns false after registration
        let chk: CheckNicknameResponse = http
            .get(format!("{dir_url}/api/players/check?nickname=LeonidaRacer"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert!(chk.valid);
        assert!(!chk.available);

        // CON-7: zero /api/admin/* endpoints on sixm-directory
        let admin_res = http
            .get(format!("{dir_url}/api/admin/state"))
            .send()
            .await
            .unwrap();
        assert_eq!(admin_res.status(), StatusCode::NOT_FOUND);

        // Debug router bearer gate check
        let unauth_dbg = http.get(format!("{dir_url}/debug/status")).send().await.unwrap();
        assert_eq!(unauth_dbg.status(), StatusCode::UNAUTHORIZED);
        let auth_dbg = http
            .get(format!("{dir_url}/debug/status"))
            .bearer_auth("test-debug-tok")
            .send()
            .await
            .unwrap();
        assert_eq!(auth_dbg.status(), StatusCode::OK);

        // Emit planned Debug Pipeline callback when MULTITOOL_DEBUG_MODE=1
        if std::env::var("MULTITOOL_DEBUG_MODE").unwrap_or_default() == "1" {
            if let Ok(cb_url) = std::env::var("MULTITOOL_CALLBACK_URL") {
                if !cb_url.trim().is_empty() {
                    let _ = http
                        .post(&cb_url)
                        .json(&serde_json::json!({
                            "uuid": format!("dist-directory-{}", Uuid::new_v4()),
                            "type": "notification",
                            "label": "sixm-dist-directory",
                            "text": format!(
                                "Todo 1 verified: sixm-directory discovered sixm-server ({}) via heartbeat, registered nickname {}, enforced CON-7 & debug bearer auth",
                                server.addr, reg.nickname
                            ),
                        }))
                        .send()
                        .await;
                }
            }
        }

        server.shutdown();
        dir.shutdown();
        let _ = std::fs::remove_file(tmp);
    }

    #[tokio::test]
    async fn sso_idp_register_login_refresh_me_and_public_key_e2e() {
        let tmp = std::env::temp_dir().join(format!("sixm_dir_sso_{}.json", Uuid::new_v4()));
        let dir = spawn_directory(DirectoryConfig {
            bind_addr: "127.0.0.1:0".into(),
            state_file: Some(tmp.clone()),
            ..Default::default()
        })
        .await
        .unwrap();
        let base = format!("http://{}", dir.addr);
        let http = reqwest::Client::new();

        // 1. Fetch public Ed25519 key
        let pk: SsoPublicKeyDto = http
            .get(format!("{base}/api/sso/public-key"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(pk.alg, "Ed25519");
        assert!(!pk.public_key_b64.is_empty());

        // 2. Register with nickname + password
        let reg: SsoAuthResponse = http
            .post(format!("{base}/api/sso/register"))
            .json(&SsoAuthRequest {
                nickname: "ViceJason".into(),
                password: "StrongPassword99!".into(),
            })
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert!(reg.ok);
        let uid = reg.global_user_id.unwrap();
        let tok = reg.sso_token.unwrap();

        // 3. Duplicate nickname rejected (409)
        let dup = http
            .post(format!("{base}/api/sso/register"))
            .json(&SsoAuthRequest {
                nickname: "vicejason".into(),
                password: "AnotherPassword123".into(),
            })
            .send()
            .await
            .unwrap();
        assert_eq!(dup.status(), StatusCode::CONFLICT);

        // 4. Wrong password rejected (401)
        let bad_pw = http
            .post(format!("{base}/api/sso/login"))
            .json(&SsoAuthRequest {
                nickname: "ViceJason".into(),
                password: "WrongPassword".into(),
            })
            .send()
            .await
            .unwrap();
        assert_eq!(bad_pw.status(), StatusCode::UNAUTHORIZED);

        // 5. Valid login + /api/sso/me + /api/sso/refresh + offline Ed25519 verify
        let login: SsoAuthResponse = http
            .post(format!("{base}/api/sso/login"))
            .json(&SsoAuthRequest {
                nickname: "vicejason".into(),
                password: "StrongPassword99!".into(),
            })
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert!(login.ok);
        assert_eq!(login.global_user_id, Some(uid));
        let login_tok = login.sso_token.unwrap();
        let claims = verify_sso_token(
            &pk.public_key_b64,
            &login_tok,
            Some("ViceJason"),
            Utc::now().timestamp_millis(),
        )
        .unwrap();
        assert_eq!(claims.sub, uid);

        let me: serde_json::Value = http
            .get(format!("{base}/api/sso/me"))
            .bearer_auth(&login_tok)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(me["ok"], true);
        assert_eq!(me["nickname"], "ViceJason");

        let refreshed: SsoAuthResponse = http
            .post(format!("{base}/api/sso/refresh"))
            .json(&SsoRefreshRequest { sso_token: tok })
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert!(refreshed.ok);
        assert_eq!(refreshed.global_user_id, Some(uid));

        // Emit Debug Pipeline callback if enabled
        if std::env::var("MULTITOOL_DEBUG_MODE").as_deref() == Ok("1") {
            if let Ok(cb_url) = std::env::var("MULTITOOL_CALLBACK_URL") {
                let _ = http
                    .post(&cb_url)
                    .json(&serde_json::json!({
                        "uuid": Uuid::new_v4().to_string(),
                        "type": "notification",
                        "label": "sixm-sso-idp",
                        "text": "Todo 1 (#180) verified: Ed25519 SSO IdP in sixm-directory (/api/sso/register, login, refresh, me, public-key) + PBKDF2-HMAC-SHA256 passed."
                    }))
                    .send()
                    .await;
            }
        }

        dir.shutdown();
        let _ = std::fs::remove_file(tmp);
    }
}
