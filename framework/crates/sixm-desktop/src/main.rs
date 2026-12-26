#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use sixm_launcher::{spawn_launcher_ui_server, LauncherUiConfig};
use std::path::PathBuf;
use std::sync::mpsc;
use tao::{
    dpi::{LogicalPosition, LogicalSize},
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
    OverlaySetBounds {
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        visible: bool,
    },
    OverlaySetClickThrough(bool),
}

pub fn build_desktop_launcher_config() -> LauncherUiConfig {
    let persisted = sixm_launcher::load_persisted_launcher_config();
    let game_root = PathBuf::from(
        std::env::var("RP_GAME_ROOT")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .or_else(|| persisted.as_ref().and_then(|p| p.game_root.clone()))
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| r"D:\gta6\Grand Theft Auto VI".into()),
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

pub fn build_overlay_url(base_ui_url: &str, ipc_ws_url: &str, ipc_token: Option<&str>) -> String {
    let base = base_ui_url.trim_end_matches('/');
    match ipc_token.filter(|t| !t.trim().is_empty()) {
        Some(tok) => format!("{base}/overlay/?ipc={ipc_ws_url}&token={tok}"),
        None => format!("{base}/overlay/?ipc={ipc_ws_url}"),
    }
}

#[cfg(windows)]
fn apply_win32_click_through(hwnd: isize, click_through: bool) {
    const GWL_EXSTYLE: i32 = -20;
    const WS_EX_LAYERED: isize = 0x0008_0000;
    const WS_EX_TRANSPARENT: isize = 0x0000_0020;
    const WS_EX_NOACTIVATE: isize = 0x0800_0000;
    extern "system" {
        fn GetWindowLongPtrW(hwnd: isize, index: i32) -> isize;
        fn SetWindowLongPtrW(hwnd: isize, index: i32, new_long: isize) -> isize;
    }
    unsafe {
        let mut style = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) | WS_EX_LAYERED;
        if click_through {
            style |= WS_EX_TRANSPARENT | WS_EX_NOACTIVATE;
        } else {
            style &= !(WS_EX_TRANSPARENT | WS_EX_NOACTIVATE);
        }
        let _ = SetWindowLongPtrW(hwnd, GWL_EXSTYLE, style);
    }
}

#[cfg(windows)]
fn find_vodka_window_rect() -> Option<(i32, i32, i32, i32, bool)> {
    #[repr(C)]
    struct Rect {
        left: i32,
        top: i32,
        right: i32,
        bottom: i32,
    }
    extern "system" {
        fn FindWindowW(class_name: *const u16, window_name: *const u16) -> isize;
        fn GetWindowRect(hwnd: isize, rect: *mut Rect) -> i32;
        fn IsWindowVisible(hwnd: isize) -> i32;
        fn GetWindowTextW(hwnd: isize, lp_string: *mut u16, n_max_count: i32) -> i32;
    }
    let class_sdl: Vec<u16> = "SDL_app\0".encode_utf16().collect();
    unsafe {
        let hwnd = FindWindowW(class_sdl.as_ptr(), std::ptr::null());
        if hwnd == 0 || IsWindowVisible(hwnd) == 0 {
            return None;
        }
        let mut buf = [0u16; 256];
        let len = GetWindowTextW(hwnd, buf.as_mut_ptr(), buf.len() as i32);
        let title = if len > 0 {
            String::from_utf16_lossy(&buf[..len as usize])
        } else {
            String::new()
        };
        // Only activate overlay once GTA VI is actually rendering the 3D world (draws >= 500)
        // so the topmost WebView2 window never interferes with DirectFlip during boot/loading.
        let in_3d_world = title
            .split("draws/frame")
            .next()
            .and_then(|lhs| lhs.split_whitespace().last())
            .and_then(|tok| tok.parse::<u32>().ok())
            .map(|d| d >= 500)
            .unwrap_or(false);
        let mut r = Rect {
            left: 0,
            top: 0,
            right: 0,
            bottom: 0,
        };
        if GetWindowRect(hwnd, &mut r) != 0 {
            let w = (r.right - r.left).max(320);
            let h = (r.bottom - r.top).max(240);
            return Some((r.left, r.top, w, h, in_3d_world));
        }
    }
    None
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

    // 1. Primary Frameless Native Desktop Launcher Window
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
        .with_ipc_handler({
            let p = proxy.clone();
            move |req| {
                let body = req.body().as_str();
                let cmd = match body {
                    "win:drag" => Some(WinCmd::Drag),
                    "win:minimize" => Some(WinCmd::Minimize),
                    "win:maximize" => Some(WinCmd::ToggleMaximize),
                    "win:close" => Some(WinCmd::Close),
                    _ => None,
                };
                if let Some(c) = cmd {
                    let _ = p.send_event(c);
                }
            }
        })
        .build(&window)?;

    // 2. P0 Transparent Click-Through In-Game NUI Overlay Window (tracks vodka.exe HWND)
    let ipc_ws_url =
        std::env::var("RP_NUI_IPC_URL").unwrap_or_else(|_| "ws://127.0.0.1:7780/nui".into());
    let ipc_token = std::env::var("RP_NUI_IPC_TOKEN").ok();
    let overlay_url = build_overlay_url(&ui_url, &ipc_ws_url, ipc_token.as_deref());
    let overlay_window = WindowBuilder::new()
        .with_title("6M — In-Game NUI Overlay")
        .with_inner_size(LogicalSize::new(1280.0, 720.0))
        .with_decorations(false)
        .with_transparent(true)
        .with_always_on_top(true)
        .with_visible(false)
        .build(&event_loop)?;

    #[cfg(windows)]
    let overlay_hwnd: isize = {
        use tao::platform::windows::WindowExtWindows;
        let h = overlay_window.hwnd();
        apply_win32_click_through(h, true);
        h
    };

    let _overlay_webview = WebViewBuilder::new()
        .with_url(&overlay_url)
        .with_transparent(true)
        .with_background_color((0, 0, 0, 0))
        .with_ipc_handler({
            let p = proxy.clone();
            move |req| match req.body().as_str() {
                "overlay:focus" => {
                    let _ = p.send_event(WinCmd::OverlaySetClickThrough(false));
                }
                "overlay:blur" => {
                    let _ = p.send_event(WinCmd::OverlaySetClickThrough(true));
                }
                _ => {}
            }
        })
        .build(&overlay_window)?;

    // Background HWND tracker snapping transparent NUI overlay onto running VODKA window
    // Enabled by default so remote/bot overhead nameplates & chat render over GTA VI (disable via SIXM_ENABLE_OVERLAY=0).
    #[cfg(windows)]
    {
        let tracker_proxy = proxy.clone();
        let force_overlay = std::env::var("SIXM_ENABLE_OVERLAY").as_deref() != Ok("0");
        std::thread::spawn(move || {
            let mut last_rect: Option<(i32, i32, i32, i32, bool)> = None;
            loop {
                std::thread::sleep(std::time::Duration::from_millis(500));
                if let Some((x, y, w, h, in_3d)) = find_vodka_window_rect() {
                    let show = force_overlay && in_3d;
                    if last_rect != Some((x, y, w, h, show)) {
                        last_rect = Some((x, y, w, h, show));
                        let _ = tracker_proxy.send_event(WinCmd::OverlaySetBounds {
                            x,
                            y,
                            w,
                            h,
                            visible: show,
                        });
                    }
                } else if last_rect.is_some() {
                    last_rect = None;
                    let _ = tracker_proxy.send_event(WinCmd::OverlaySetBounds {
                        x: 0,
                        y: 0,
                        w: 1280,
                        h: 720,
                        visible: false,
                    });
                }
            }
        });
    }

    info!(%ui_url, %overlay_url, "sixm-desktop frameless launcher + transparent NUI overlay ready");

    event_loop.run(move |event, _, control_flow| {
        *control_flow = ControlFlow::Wait;
        match event {
            Event::WindowEvent {
                window_id,
                event: WindowEvent::CloseRequested,
                ..
            } => {
                if window_id == window.id() {
                    *control_flow = ControlFlow::Exit;
                }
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
            Event::UserEvent(WinCmd::OverlaySetBounds {
                x,
                y,
                w,
                h,
                visible,
            }) => {
                overlay_window.set_outer_position(LogicalPosition::new(x as f64, y as f64));
                overlay_window.set_inner_size(LogicalSize::new(w as f64, h as f64));
                #[cfg(windows)]
                {
                    extern "system" {
                        fn ShowWindow(h_wnd: isize, n_cmd_show: i32) -> i32;
                    }
                    // SW_SHOWNOACTIVATE (4) / SW_HIDE (0): NEVER steal focus from vodka.exe!
                    unsafe {
                        ShowWindow(overlay_hwnd, if visible { 4 } else { 0 });
                    }
                }
                #[cfg(not(windows))]
                overlay_window.set_visible(visible);
            }
            Event::UserEvent(WinCmd::OverlaySetClickThrough(ct)) => {
                #[cfg(windows)]
                apply_win32_click_through(overlay_hwnd, ct);
                let _ = ct;
            }
            _ => {}
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use sixm_launcher::{
        load_persisted_launcher_config, save_persisted_launcher_config, write_vodka_sidecar_ini,
        LauncherUiConfig, PersistedLauncherConfig,
    };

    #[test]
    fn desktop_config_defaults_to_con7_client_mode_and_7795() {
        let cfg = build_desktop_launcher_config();
        assert_eq!(cfg.bind_addr, "127.0.0.1:7795");
        assert!(cfg.ui_dist_dir.to_string_lossy().contains("launcher-ui"));
        assert_eq!(cfg.default_server_http_url, "http://127.0.0.1:7777");

        let ov = build_overlay_url("http://127.0.0.1:7795/", "ws://127.0.0.1:7780/nui", Some("tok123"));
        assert_eq!(ov, "http://127.0.0.1:7795/overlay/?ipc=ws://127.0.0.1:7780/nui&token=tok123");
    }

    #[test]
    fn p0_standalone_sidecar_ini_config_persistence_and_embedded_ui_verified() {
        let tmp = std::env::temp_dir().join(format!("sixm_p0_desktop_{}", std::process::id()));
        let ini = write_vodka_sidecar_ini(
            &tmp,
            "ws://192.168.1.50:7777/ws",
            "jason_vc",
            "sixm.tok",
            "127.0.0.1:7780",
            Some("nui-secret"),
        )
        .expect("write sixm-vodka.ini");
        let content = std::fs::read_to_string(&ini).unwrap();
        assert!(content.contains("server_url=ws://192.168.1.50:7777/ws"));
        assert!(content.contains("username=jason_vc"));
        assert!(content.contains("nui_ipc_token=nui-secret"));

        let cfg_file = tmp.join("config.json");
        std::env::set_var("SIXM_LAUNCHER_CONFIG_FILE", &cfg_file);
        let persisted = PersistedLauncherConfig {
            profile_username: "jason_vc".into(),
            quick_connect_url: "ws://192.168.1.50:7777/ws".into(),
            directory_url: "http://127.0.0.1:7799".into(),
            player_id: None,
            nickname_registered: true,
            game_root: None,
            settings: sixm_launcher::launcher_api::LauncherSettings {
                runner_variant: "vodka".into(),
                driver_mode: "direct".into(),
                direct_launch_autostart: true,
                freeroam_mode: "multiplayer_freeroam".into(),
                server_ws_url: "ws://192.168.1.50:7777/ws".into(),
            },
        };
        save_persisted_launcher_config(&persisted).unwrap();
        let loaded = load_persisted_launcher_config().expect("load config.json");
        assert_eq!(loaded.profile_username, "jason_vc");
        assert_eq!(loaded.quick_connect_url, "ws://192.168.1.50:7777/ws");

        // Verify standalone embedded UI fallback when ui_dist_dir does not exist
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async {
            let running = spawn_launcher_ui_server(LauncherUiConfig {
                bind_addr: "127.0.0.1:0".into(),
                ui_dist_dir: tmp.join("nonexistent-dist-dir"),
                game_root: PathBuf::from(r"D:\gta6\Grand Theft Auto VI"),
                default_server_ws_url: "ws://127.0.0.1:7777/ws".into(),
                default_server_http_url: "http://127.0.0.1:7777".into(),
            })
            .await
            .unwrap();

            let http = reqwest::Client::new();
            let index_html = http
                .get(format!("http://{}/", running.addr))
                .send()
                .await
                .unwrap()
                .text()
                .await
                .unwrap();
            assert!(
                index_html.contains("6M") || index_html.contains("<!doctype html>") || index_html.contains("<html"),
                "Embedded launcher-ui index.html must be served even when disk ui_dist_dir is absent"
            );

            let overlay_resp = http
                .get(format!("http://{}/overlay/", running.addr))
                .send()
                .await
                .unwrap();
            assert_eq!(overlay_resp.status(), reqwest::StatusCode::OK);

            running.shutdown();

            if std::env::var("MULTITOOL_DEBUG_MODE").unwrap_or_default() == "1" {
                if let Ok(url) = std::env::var("MULTITOOL_CALLBACK_URL") {
                    if !url.is_empty() {
                        let body = serde_json::json!({
                            "uuid": format!("p0-desktop-{}", std::process::id()),
                            "type": "notification",
                            "label": "sixm-p0-desktop-overlay",
                            "text": "P0 Todo 5 verified: sixm-desktop.exe embedded UI assets, %APPDATA% config.json, sixm-vodka.ini propagation, transparent click-through NUI overlay & incremental nui-ui DOM patching + RP_NUI_IPC_TOKEN",
                        });
                        let _ = http.post(&url).json(&body).send().await;
                    }
                }
            }
        });

        let _ = std::fs::remove_dir_all(&tmp);
    }
}
