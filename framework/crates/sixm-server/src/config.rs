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
    pub server_name: String,
    pub bind_addr: String,
    pub tick_rate_hz: u16,
    pub spatial_cell_size: f32,
    pub default_spawn: Vec3,
    pub default_spawn_heading: f32,
    pub auto_teleport_on_idle: bool,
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
    /// CON-7: Server-only Bearer token guarding all `/api/admin/*` routes (`SIXM_ADMIN_TOKEN`).
    pub admin_token: Option<String>,
    /// CON-7: When true, `/api/admin/*` refuses requests unless `admin_token` is set & matched.
    pub require_admin_auth: bool,
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            server_name: "GTA VI RP Framework Server".into(),
            bind_addr: "127.0.0.1:7777".into(),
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
            db_path: None,
            debug_mode: false,
            step_debug: false,
            debug_token: "dev-debug-token".into(),
            callback_url: None,
            admin_token: None,
            require_admin_auth: false,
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
        cfg
    }
}
