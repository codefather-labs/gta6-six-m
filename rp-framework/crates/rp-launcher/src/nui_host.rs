use crate::vodka::{detect_vodka_install, DetectedInstall};
use axum::{
    extract::{Path as AxumPath, State},
    http::{header, StatusCode},
    response::IntoResponse,
    routing::get,
    Json, Router,
};
use serde::Serialize;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use tokio::net::TcpListener;
use tokio::task::JoinHandle;

#[derive(Debug, Clone)]
pub struct NuiHostConfig {
    pub bind_addr: String,
    pub nui_dist_dir: PathBuf,
    pub game_root: PathBuf,
    pub default_server_ws_url: String,
    pub default_nui_ipc_url: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct LauncherConfigResponse {
    pub default_server_ws_url: String,
    pub default_nui_ipc_url: String,
    pub install: DetectedInstall,
}

pub struct RunningNuiHost {
    pub addr: SocketAddr,
    pub task: JoinHandle<()>,
}

impl RunningNuiHost {
    pub fn shutdown(self) {
        self.task.abort();
    }
}

fn content_type_for(path: &str) -> &'static str {
    if path.ends_with(".html") {
        "text/html; charset=utf-8"
    } else if path.ends_with(".js") {
        "application/javascript; charset=utf-8"
    } else if path.ends_with(".css") {
        "text/css; charset=utf-8"
    } else if path.ends_with(".svg") {
        "image/svg+xml"
    } else if path.ends_with(".png") {
        "image/png"
    } else {
        "application/octet-stream"
    }
}

async fn handle_index(State(cfg): State<Arc<NuiHostConfig>>) -> impl IntoResponse {
    let idx = cfg.nui_dist_dir.join("index.html");
    match tokio::fs::read(&idx).await {
        Ok(bytes) => (
            StatusCode::OK,
            [(header::CONTENT_TYPE, "text/html; charset=utf-8")],
            bytes,
        )
            .into_response(),
        Err(_) => (StatusCode::NOT_FOUND, "NUI dist/index.html not built").into_response(),
    }
}

async fn handle_asset(
    State(cfg): State<Arc<NuiHostConfig>>,
    AxumPath(name): AxumPath<String>,
) -> impl IntoResponse {
    if name.contains("..") || name.contains('/') || name.contains('\\') {
        return StatusCode::BAD_REQUEST.into_response();
    }
    let full = cfg.nui_dist_dir.join("assets").join(&name);
    match tokio::fs::read(&full).await {
        Ok(bytes) => (
            StatusCode::OK,
            [(header::CONTENT_TYPE, content_type_for(&name))],
            bytes,
        )
            .into_response(),
        Err(_) => StatusCode::NOT_FOUND.into_response(),
    }
}

async fn handle_launcher_config(
    State(cfg): State<Arc<NuiHostConfig>>,
) -> Json<LauncherConfigResponse> {
    Json(LauncherConfigResponse {
        default_server_ws_url: cfg.default_server_ws_url.clone(),
        default_nui_ipc_url: cfg.default_nui_ipc_url.clone(),
        install: detect_vodka_install(&cfg.game_root),
    })
}

pub async fn spawn_nui_host(config: NuiHostConfig) -> Result<RunningNuiHost, std::io::Error> {
    let listener = TcpListener::bind(&config.bind_addr).await?;
    let addr = listener.local_addr()?;
    let shared = Arc::new(config);
    let app = Router::new()
        .route("/", get(handle_index))
        .route("/assets/{name}", get(handle_asset))
        .route("/api/launcher/config", get(handle_launcher_config))
        .with_state(shared);

    let task = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    Ok(RunningNuiHost { addr, task })
}
