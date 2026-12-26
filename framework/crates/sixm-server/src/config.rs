use serde::Deserialize;
use sixm_protocol::{AmbientSyncMode, Vec3};
use std::path::PathBuf;

#[derive(Debug, Deserialize)]
struct SpawnPointsFile {
    #[serde(default)]
    spawn_points: Vec<SpawnPointEntry>,
}

#[derive(Debug, Deserialize)]
struct SpawnPointEntry {
    #[serde(default = "default_true")]
    enabled: bool,
    #[serde(default)]
    is_default: bool,
    position: Vec3,
    #[serde(default)]
    heading: f32,
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone)]
pub struct ServerConfig {
    pub server_id: String,
    pub server_name: String,
    pub bind_addr: String,
    /// Optional Master Server Directory URL (`SIXM_DIRECTORY_URL`, e.g. `http://127.0.0.1:7799`).
    pub directory_url: Option<String>,
    /// Optional public WebSocket URL advertised to the Master Directory (defaults to `ws://<bind_addr>/ws`).
    pub public_ws_url: Option<String>,
    /// Optional public HTTP URL advertised to the Master Directory (defaults to `http://<bind_addr>`).
    pub public_http_url: Option<String>,
    pub max_players: usize,
    pub tick_rate_hz: u16,
    pub spatial_cell_size: f32,
    pub default_spawn: Vec3,
    pub default_spawn_heading: f32,
    pub auto_teleport_on_idle: bool,
    pub ambient_sync_mode: AmbientSyncMode,
    pub default_weather: String,
    pub time_scale: f32,
    pub db_path: Option<String>,
    /// P0: When true, `Authenticate` requires a valid HMAC-signed token from `/api/auth/login` or `/api/auth/register`.
    pub require_player_auth: bool,
    /// P0: HMAC-SHA256 secret used to sign & verify player session tokens.
    pub auth_signing_secret: String,
    /// Strictly opt-in debug mode (`MULTITOOL_DEBUG_MODE=1`, default false).
    pub debug_mode: bool,
    /// Strictly opt-in step-debug breakpoints (`MULTITOOL_STEP_DEBUG=1`, default false).
    pub step_debug: bool,
    /// Bearer token for `/debug/*` endpoints when `debug_mode == true`.
    pub debug_token: String,
    /// Optional harness callback URL for debug notifications.
    pub callback_url: Option<String>,
    /// CON-7: Server-only Bearer token guarding all `/api/admin/*` routes (`SIXM_ADMIN_TOKEN`).
    pub admin_token: Option<String>,
    /// CON-7: When true, `/api/admin/*` refuses requests unless `admin_token` is set & matched.
    pub require_admin_auth: bool,
    /// Server-authoritative list of usernames automatically granted `is_admin = true` on login (`SIXM_ADMIN_USERS` CSV or `admin_usernames` in `server.toml`).
    pub admin_usernames: Vec<String>,
    /// Optional base64 Ed25519 public key of the SixM Global SSO IdP (`SIXM_SSO_PUBLIC_KEY` or auto-fetched from `{directory_url}/api/sso/public-key`).
    pub sso_public_key_b64: Option<String>,
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            server_id: "vice-life-dev".into(),
            server_name: "Vice Life RP [Official]".into(),
            bind_addr: "127.0.0.1:7777".into(),
            directory_url: None,
            public_ws_url: None,
            public_http_url: None,
            max_players: 64,
            tick_rate_hz: 20,
            spatial_cell_size: 150.0,
            default_spawn: Vec3 {
                x: -2338.396,
                y: -5542.957,
                z: 2.922,
            },
            default_spawn_heading: 4.20,
            // Disabled by default so premature Teleport/LOAD_SCENE_START during loading slides
            // never stalls GTA VI's initial scene transition (journal#95). Opt-in via RP_AUTO_TELEPORT_ON_IDLE=1.
            auto_teleport_on_idle: false,
            ambient_sync_mode: AmbientSyncMode::LocalOnly,
            default_weather: "EXTRASUNNY".into(),
            time_scale: 1.0,
            db_path: None,
            require_player_auth: false,
            auth_signing_secret: "sixm-dev-auth-signing-secret-change-in-prod".into(),
            debug_mode: false,
            step_debug: false,
            debug_token: "dev-debug-token".into(),
            callback_url: None,
            admin_token: None,
            require_admin_auth: false,
            admin_usernames: Vec::new(),
            sso_public_key_b64: None,
        }
    }
}

impl ServerConfig {
    /// Parses a standalone `server.toml` configuration file (flat or sectioned `key = value` format).
    pub fn apply_toml_str(&mut self, raw: &str) {
        for line in raw.lines() {
            let trimmed = line.trim();
            if trimmed.is_empty() || trimmed.starts_with('#') || trimmed.starts_with('[') {
                continue;
            }
            let Some((k, v_raw)) = trimmed.split_once('=') else {
                continue;
            };
            let key = k.trim();
            // Strip inline comments outside quotes and unquote strings
            let v_trimmed = v_raw.trim();
            let val = if let Some(stripped) = v_trimmed.strip_prefix('"') {
                stripped.split('"').next().unwrap_or("").to_string()
            } else {
                v_trimmed
                    .split('#')
                    .next()
                    .unwrap_or("")
                    .trim()
                    .to_string()
            };
            match key {
                "server_id" => {
                    if !val.is_empty() {
                        self.server_id = val;
                    }
                }
                "server_name" => self.server_name = val,
                "bind_addr" => self.bind_addr = val,
                "directory_url" => {
                    if !val.is_empty() {
                        self.directory_url = Some(val);
                    }
                }
                "public_ws_url" => {
                    if !val.is_empty() {
                        self.public_ws_url = Some(val);
                    }
                }
                "public_http_url" => {
                    if !val.is_empty() {
                        self.public_http_url = Some(val);
                    }
                }
                "max_players" => {
                    if let Ok(n) = val.parse::<usize>() {
                        self.max_players = n.clamp(1, 2048);
                    }
                }
                "tick_rate_hz" => {
                    if let Ok(hz) = val.parse::<u16>() {
                        self.tick_rate_hz = hz.clamp(1, 60);
                    }
                }
                "db_path" => {
                    if !val.is_empty() {
                        self.db_path = Some(val);
                    }
                }
                "admin_token" => {
                    if !val.is_empty() {
                        self.admin_token = Some(val);
                    }
                }
                "require_admin_auth" => {
                    self.require_admin_auth = val.eq_ignore_ascii_case("true") || val == "1";
                }
                "require_player_auth" => {
                    self.require_player_auth = val.eq_ignore_ascii_case("true") || val == "1";
                }
                "auth_signing_secret" => {
                    if !val.is_empty() {
                        self.auth_signing_secret = val;
                    }
                }
                "default_weather" => {
                    if !val.is_empty() {
                        self.default_weather = val.to_ascii_uppercase();
                    }
                }
                "time_scale" => {
                    if let Ok(ts) = val.parse::<f32>() {
                        if ts.is_finite() && ts >= 0.0 {
                            self.time_scale = ts;
                        }
                    }
                }
                "ambient_sync_mode" => {
                    if let Some(m) = AmbientSyncMode::from_str_opt(&val) {
                        self.ambient_sync_mode = m;
                    }
                }
                "admin_usernames" => {
                    self.admin_usernames = val
                        .split(',')
                        .map(|s| s.trim().to_string())
                        .filter(|s| !s.is_empty())
                        .collect();
                }
                "sso_public_key_b64" => {
                    if !val.trim().is_empty() {
                        self.sso_public_key_b64 = Some(val);
                    }
                }
                _ => {}
            }
        }
    }

    pub fn from_env_and_file() -> Self {
        let mut cfg = Self::default();
        let config_path = std::env::var("SIXM_SERVER_CONFIG")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| "server.toml".into());
        if let Ok(raw) = std::fs::read_to_string(&config_path) {
            cfg.apply_toml_str(&raw);
        }
        cfg.apply_env_overrides();
        cfg
    }

    pub fn from_env() -> Self {
        let mut cfg = Self::default();
        cfg.apply_env_overrides();
        cfg
    }

    fn apply_env_overrides(&mut self) {
        let cfg = self;
        if let Ok(v) = std::env::var("RP_MAX_PLAYERS") {
            if let Ok(n) = v.parse::<usize>() {
                cfg.max_players = n.clamp(1, 2048);
            }
        }
        if let Ok(v) = std::env::var("SIXM_REQUIRE_PLAYER_AUTH") {
            cfg.require_player_auth = v == "1" || v.eq_ignore_ascii_case("true");
        }
        if let Ok(v) = std::env::var("SIXM_AUTH_SECRET") {
            if !v.trim().is_empty() {
                cfg.auth_signing_secret = v;
            }
        }
        if let Ok(v) = std::env::var("SIXM_SERVER_ID") {
            if !v.trim().is_empty() {
                cfg.server_id = v;
            }
        }
        if let Ok(v) = std::env::var("RP_SERVER_NAME") {
            cfg.server_name = v;
        }
        if let Ok(v) = std::env::var("RP_BIND_ADDR") {
            cfg.bind_addr = v;
        }
        if let Ok(v) = std::env::var("SIXM_DIRECTORY_URL") {
            if !v.trim().is_empty() {
                cfg.directory_url = Some(v);
            }
        }
        if let Ok(v) = std::env::var("SIXM_PUBLIC_WS_URL") {
            if !v.trim().is_empty() {
                cfg.public_ws_url = Some(v);
            }
        }
        if let Ok(v) = std::env::var("SIXM_PUBLIC_HTTP_URL") {
            if !v.trim().is_empty() {
                cfg.public_http_url = Some(v);
            }
        }
        if let Ok(v) = std::env::var("RP_TICK_RATE_HZ") {
            if let Ok(hz) = v.parse::<u16>() {
                cfg.tick_rate_hz = hz.clamp(1, 60);
            }
        }
        if let Ok(v) = std::env::var("RP_AMBIENT_SYNC_MODE") {
            if let Some(mode) = AmbientSyncMode::from_str_opt(&v) {
                cfg.ambient_sync_mode = mode;
            }
        }
        if let Ok(v) = std::env::var("RP_DB_PATH") {
            if !v.is_empty() {
                cfg.db_path = Some(v);
            }
        }
        // Load persistent spawn point buffer if present (RP_SPAWN_POINTS_FILE or examples/rp/config/spawn_points.json)
        let candidate_paths: Vec<PathBuf> = std::env::var("RP_SPAWN_POINTS_FILE")
            .ok()
            .filter(|s| !s.is_empty())
            .map(PathBuf::from)
            .into_iter()
            .chain([
                PathBuf::from("examples/rp/config/spawn_points.json"),
                PathBuf::from("../examples/rp/config/spawn_points.json"),
                PathBuf::from(r"D:\gta6\Grand Theft Auto VI\examples\rp\config\spawn_points.json"),
            ])
            .collect();
        for p in candidate_paths {
            if let Ok(raw) = std::fs::read_to_string(&p) {
                if let Ok(file) = serde_json::from_str::<SpawnPointsFile>(&raw) {
                    if let Some(sp) = file
                        .spawn_points
                        .iter()
                        .find(|s| s.enabled && s.is_default)
                        .or_else(|| file.spawn_points.iter().find(|s| s.enabled))
                    {
                        cfg.default_spawn = sp.position;
                        cfg.default_spawn_heading = sp.heading;
                        break;
                    }
                }
            }
        }
        if let Ok(v) = std::env::var("RP_AUTO_TELEPORT_ON_IDLE") {
            cfg.auto_teleport_on_idle = v != "0" && !v.eq_ignore_ascii_case("false");
        }
        if let (Ok(x), Ok(y), Ok(z)) = (
            std::env::var("RP_SPAWN_X").and_then(|s| s.parse::<f32>().map_err(|_| std::env::VarError::NotPresent)),
            std::env::var("RP_SPAWN_Y").and_then(|s| s.parse::<f32>().map_err(|_| std::env::VarError::NotPresent)),
            std::env::var("RP_SPAWN_Z").and_then(|s| s.parse::<f32>().map_err(|_| std::env::VarError::NotPresent)),
        ) {
            cfg.default_spawn = Vec3 { x, y, z };
        }
        cfg.debug_mode = std::env::var("MULTITOOL_DEBUG_MODE").unwrap_or_default() == "1";
        if let Ok(v) = std::env::var("SIXM_ADMIN_USERS") {
            for u in v.split(',').map(|s| s.trim()).filter(|s| !s.is_empty()) {
                if !cfg.admin_usernames.iter().any(|x| x.eq_ignore_ascii_case(u)) {
                    cfg.admin_usernames.push(u.to_string());
                }
            }
        }
        if let Ok(v) = std::env::var("SIXM_SSO_PUBLIC_KEY") {
            if !v.trim().is_empty() {
                cfg.sso_public_key_b64 = Some(v);
            }
        }
        cfg.step_debug =
            cfg.debug_mode && std::env::var("MULTITOOL_STEP_DEBUG").unwrap_or_default() == "1";
        if let Ok(v) = std::env::var("MULTITOOL_DEBUG_TOKEN") {
            if !v.is_empty() {
                cfg.debug_token = v;
            }
        }
        if cfg.debug_mode {
            if let Ok(url) = std::env::var("MULTITOOL_CALLBACK_URL") {
                if !url.is_empty() {
                    cfg.callback_url = Some(url);
                }
            }
        }
        // CON-7: Production server requires SIXM_ADMIN_TOKEN unless SIXM_DEV_NO_ADMIN_AUTH=1
        cfg.admin_token = std::env::var("SIXM_ADMIN_TOKEN")
            .ok()
            .filter(|s| !s.trim().is_empty());
        cfg.require_admin_auth =
            std::env::var("SIXM_DEV_NO_ADMIN_AUTH").unwrap_or_default() != "1";
    }
}
