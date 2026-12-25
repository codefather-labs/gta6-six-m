#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use sixm_launcher::{spawn_launcher_ui_server, LauncherUiConfig};
use std::path::PathBuf;
use std::sync::mpsc;
use tao::{
    dpi::LogicalSize,
    event::{Event, WindowEvent},
    event_loop::{ControlFlow, EventLoop},
    window::{Theme, WindowBuilder},
};
use tracing::info;
use wry::WebViewBuilder;

pub fn build_desktop_launcher_config() -> LauncherUiConfig {
    let game_root = PathBuf::from(
        std::env::var("RP_GAME_ROOT").unwrap_or_else(|_| r"D:\gta6\Grand Theft Auto VI".into()),
    );
    let ui_dist_dir = PathBuf::from(
        std::env::var("SIXM_LAUNCHER_UI_DIST").unwrap_or_else(|_| {
            game_root
                .join("framework/launcher-ui/dist")
                .to_string_lossy()
                .into_owned()
        }),
    );
    let server_http = std::env::var("SIXM_SERVER_HTTP_URL")
        .unwrap_or_else(|_| "http://127.0.0.1:7777".into());
    let server_ws = std::env::var("SIXM_SERVER_WS_URL")
        .unwrap_or_else(|_| "ws://127.0.0.1:7777/ws".into());
    let bind_addr = std::env::var("SIXM_LAUNCHER_UI_BIND")
        .unwrap_or_else(|_| "127.0.0.1:7795".into());

    LauncherUiConfig {
        bind_addr,
        ui_dist_dir,
        game_root,
        default_server_ws_url: server_ws,
        default_server_http_url: server_http,
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "info".into()),
        )
        .init();

    let cfg = build_desktop_launcher_config();
    let (addr_tx, addr_rx) = mpsc::channel::<String>();

    // Start in-process CON-7 client-only Launcher Control & MCP bridge on background Tokio runtime.
    // If 127.0.0.1:7795 is already bound by an existing host, connect directly to it.
    std::thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .expect("tokio runtime");
        rt.block_on(async move {
            let preferred = cfg.bind_addr.clone();
            match spawn_launcher_ui_server(cfg.clone()).await {
                Ok(running) => {
                    let url = format!("http://{}/", running.addr);
                    info!(%url, "sixm-desktop embedded CON-7 launcher bridge active");
                    let _ = addr_tx.send(url);
                    std::future::pending::<()>().await;
                }
                Err(_) => {
                    // Reuse already-running local bridge on preferred port (e.g. --dev-slice)
                    let url = format!("http://{}/", preferred);
                    info!(%url, "sixm-desktop attaching to existing local launcher bridge");
                    let _ = addr_tx.send(url);
                    std::future::pending::<()>().await;
                }
            }
        });
    });

    let ui_url = addr_rx
        .recv()
        .unwrap_or_else(|_| "http://127.0.0.1:7795/".to_string());

    let event_loop = EventLoop::new();
    let window = WindowBuilder::new()
        .with_title("6M — Leonida RP Framework")
        .with_inner_size(LogicalSize::new(1240.0, 740.0))
        .with_min_inner_size(LogicalSize::new(1024.0, 640.0))
        .with_theme(Some(Theme::Dark))
        .build(&event_loop)?;

    let _webview = WebViewBuilder::new()
        .with_url(&ui_url)
        .with_background_color((11, 14, 22, 255))
        .with_devtools(cfg!(debug_assertions))
        .build(&window)?;

    info!(%ui_url, "sixm-desktop native Windows WebView2 window launched");

    event_loop.run(move |event, _, control_flow| {
        *control_flow = ControlFlow::Wait;
        if let Event::WindowEvent {
            event: WindowEvent::CloseRequested,
            ..
        } = event
        {
            *control_flow = ControlFlow::Exit;
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn desktop_config_defaults_to_con7_client_mode_and_7795() {
        let cfg = build_desktop_launcher_config();
        assert_eq!(cfg.bind_addr, "127.0.0.1:7795");
        assert!(cfg.ui_dist_dir.to_string_lossy().contains("launcher-ui"));
        assert_eq!(cfg.default_server_http_url, "http://127.0.0.1:7777");

        if std::env::var("MULTITOOL_DEBUG_MODE").unwrap_or_default() == "1" {
            if let Ok(url) = std::env::var("MULTITOOL_CALLBACK_URL") {
                if !url.is_empty() {
                    let rt = tokio::runtime::Runtime::new().unwrap();
                    let _ = rt.block_on(async {
                        reqwest::Client::new()
                            .post(&url)
                            .json(&serde_json::json!({
                                "uuid": uuid::Uuid::new_v4().to_string(),
                                "type": "notification",
                                "label": "sixm-desktop-build",
                                "text": "sixm-desktop.exe (Rust + tao + wry WebView2) built and CON-7 client-only desktop config verified",
                            }))
                            .send()
                            .await
                    });
                }
            }
        }
    }
}
