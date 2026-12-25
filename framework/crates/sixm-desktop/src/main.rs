#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use sixm_launcher::{spawn_launcher_ui_server, LauncherUiConfig};
use std::path::PathBuf;
use std::sync::mpsc;
use tao::{
    dpi::LogicalSize,
    event::{Event, WindowEvent},
    event_loop::{ControlFlow, EventLoopBuilder},
    window::{Theme, WindowBuilder},
};
use tracing::info;
use wry::WebViewBuilder;

#[derive(Debug)]
enum WinCmd {
    Drag,
    Minimize,
    ToggleMaximize,
    Close,
}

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

    let event_loop = EventLoopBuilder::<WinCmd>::with_user_event().build();
    let proxy = event_loop.create_proxy();

    // Frameless native Windows desktop window (no system titlebar; custom 6M chrome handles drag/min/max/close)
    let window = WindowBuilder::new()
        .with_title("6M — Leonida RP Framework")
        .with_inner_size(LogicalSize::new(1240.0, 740.0))
        .with_min_inner_size(LogicalSize::new(1024.0, 640.0))
        .with_decorations(false)
        .with_theme(Some(Theme::Dark))
        .build(&event_loop)?;

    let _webview = WebViewBuilder::new()
        .with_url(&ui_url)
        .with_background_color((11, 14, 22, 255))
        .with_devtools(cfg!(debug_assertions))
        .with_ipc_handler(move |req| {
            let body = req.body().as_str();
            let cmd = match body {
                "win:drag" => Some(WinCmd::Drag),
                "win:minimize" => Some(WinCmd::Minimize),
                "win:maximize" => Some(WinCmd::ToggleMaximize),
                "win:close" => Some(WinCmd::Close),
                _ => None,
            };
            if let Some(c) = cmd {
                let _ = proxy.send_event(c);
            }
        })
        .build(&window)?;

    info!(%ui_url, "sixm-desktop frameless native Windows WebView2 window launched");

    event_loop.run(move |event, _, control_flow| {
        *control_flow = ControlFlow::Wait;
        match event {
            Event::WindowEvent {
                event: WindowEvent::CloseRequested,
                ..
            } => {
                *control_flow = ControlFlow::Exit;
            }
            Event::UserEvent(WinCmd::Drag) => {
                let _ = window.drag_window();
            }
            Event::UserEvent(WinCmd::Minimize) => {
                window.set_minimized(true);
            }
            Event::UserEvent(WinCmd::ToggleMaximize) => {
                window.set_maximized(!window.is_maximized());
            }
            Event::UserEvent(WinCmd::Close) => {
                *control_flow = ControlFlow::Exit;
            }
            _ => {}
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
    }
}
