use sixm_protocol::{AmbientSyncMode, Vec3};

#[derive(Debug, Clone)]
pub struct ServerConfig {
    pub server_name: String,
    pub bind_addr: String,
    pub tick_rate_hz: u16,
    pub spatial_cell_size: f32,
    pub default_spawn: Vec3,
    pub ambient_sync_mode: AmbientSyncMode,
    pub db_path: Option<String>,
    /// Strictly opt-in debug mode (`MULTITOOL_DEBUG_MODE=1`, default false).
    pub debug_mode: bool,
    /// Strictly opt-in step-debug breakpoints (`MULTITOOL_STEP_DEBUG=1`, default false).
    pub step_debug: bool,
    /// Bearer token for `/debug/*` endpoints when `debug_mode == true`.
    pub debug_token: String,
    /// Optional harness callback URL for debug notifications.
    pub callback_url: Option<String>,
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            server_name: "GTA VI RP Framework Server".into(),
            bind_addr: "127.0.0.1:7777".into(),
            tick_rate_hz: 20,
            spatial_cell_size: 150.0,
            default_spawn: Vec3 {
                x: 0.0,
                y: 0.0,
                z: 10.0,
            },
            ambient_sync_mode: AmbientSyncMode::LocalOnly,
            db_path: None,
            debug_mode: false,
            step_debug: false,
            debug_token: "dev-debug-token".into(),
            callback_url: None,
        }
    }
}

impl ServerConfig {
    pub fn from_env() -> Self {
        let mut cfg = Self::default();
        if let Ok(v) = std::env::var("RP_SERVER_NAME") {
            cfg.server_name = v;
        }
        if let Ok(v) = std::env::var("RP_BIND_ADDR") {
            cfg.bind_addr = v;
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
        if let (Ok(x), Ok(y), Ok(z)) = (
            std::env::var("RP_SPAWN_X").and_then(|s| s.parse::<f32>().map_err(|_| std::env::VarError::NotPresent)),
            std::env::var("RP_SPAWN_Y").and_then(|s| s.parse::<f32>().map_err(|_| std::env::VarError::NotPresent)),
            std::env::var("RP_SPAWN_Z").and_then(|s| s.parse::<f32>().map_err(|_| std::env::VarError::NotPresent)),
        ) {
            cfg.default_spawn = Vec3 { x, y, z };
        }
        cfg.debug_mode = std::env::var("MULTITOOL_DEBUG_MODE").unwrap_or_default() == "1";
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
        cfg
    }
}
