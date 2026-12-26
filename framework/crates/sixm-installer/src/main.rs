#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use sixm_installer::{
    auto_detect_game_root, default_install_dir, run_install, InstallOptions,
    EMBEDDED_ADAPTER_ASI, EMBEDDED_DESKTOP_EXE, HAS_BUNDLED_RELEASE_PAYLOADS,
};
use std::path::PathBuf;
use tao::{
    dpi::LogicalSize,
    event::{Event, WindowEvent},
    event_loop::{ControlFlow, EventLoopBuilder},
    window::{Theme, WindowBuilder},
};
use wry::WebViewBuilder;

#[derive(Debug)]
enum SetupCmd {
    Close,
    LaunchInstalled(PathBuf),
}

fn parse_cli_options() -> InstallOptions {
    let args: Vec<String> = std::env::args().collect();
    let mut opts = InstallOptions {
        install_dir: default_install_dir(),
        game_root: auto_detect_game_root()
            .unwrap_or_else(|| PathBuf::from(r"D:\gta6\Grand Theft Auto VI")),
        directory_url: std::env::var("SIXM_DIRECTORY_URL")
            .unwrap_or_else(|_| "http://127.0.0.1:7799".into()),
        create_shortcuts: true,
        silent: false,
    };

    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "--silent" | "/S" => opts.silent = true,
            "--no-shortcuts" => opts.create_shortcuts = false,
            "--install-dir" if i + 1 < args.len() => {
                opts.install_dir = PathBuf::from(&args[i + 1]);
                i += 1;
            }
            "--game-root" if i + 1 < args.len() => {
                opts.game_root = PathBuf::from(&args[i + 1]);
                i += 1;
            }
            "--directory-url" if i + 1 < args.len() => {
                opts.directory_url = args[i + 1].clone();
                i += 1;
            }
            _ => {}
        }
        i += 1;
    }
    opts
}

fn build_wizard_html(opts: &InstallOptions) -> String {
    let install_dir = opts.install_dir.to_string_lossy().replace('\\', "\\\\");
    let game_root = opts.game_root.to_string_lossy().replace('\\', "\\\\");
    let dir_url = opts.directory_url.replace('"', "&quot;");
    let payload_badge = if HAS_BUNDLED_RELEASE_PAYLOADS {
        "Bundled Release Payload Verified"
    } else {
        "Dev Build Payload"
    };
    format!(
        r#"<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8" />
<title>6M Client Setup</title>
<style>
  * {{ box-sizing: border-box; font-family: 'Segoe UI', system-ui, sans-serif; }}
  body {{ margin:0; background:#0b0e16; color:#edf2ff; padding:26px; display:flex; flex-direction:column; height:100vh; }}
  .brand {{ font-size:30px; font-weight:900; background:linear-gradient(90deg,#22e3ff,#ff3bb5); -webkit-background-clip:text; -webkit-text-fill-color:transparent; }}
  .sub {{ color:#94a3c4; font-size:13px; margin:4px 0 18px; }}
  .field {{ margin-bottom:12px; }}
  label {{ display:block; font-size:12px; color:#a9b6d4; margin-bottom:5px; }}
  input {{ width:100%; background:#141b2c; border:1px solid #2b3652; color:#fff; padding:9px 11px; border-radius:8px; font-size:13px; }}
  .actions {{ margin-top:auto; display:flex; gap:10px; }}
  button {{ flex:1; padding:12px; border-radius:10px; border:none; font-weight:700; cursor:pointer; font-size:14px; }}
  .btn-primary {{ background:linear-gradient(90deg,#ff3bb5,#22e3ff); color:#fff; }}
  .btn-ghost {{ background:#1a2236; color:#d8e1f7; border:1px solid #2e3b59; }}
  #status {{ margin-top:10px; font-size:12.5px; color:#22e3ff; min-height:20px; }}
</style>
</head>
<body>
  <div class="brand">6M CLIENT INSTALLER</div>
  <div class="sub">Leonida RP Framework · {payload_badge} · Zero-UAC Direct Launch Ready</div>
  <div class="field"><label>GTA VI + VODKA Folder</label><input id="gameRoot" value="{game_root}" /></div>
  <div class="field"><label>6M Install Directory</label><input id="installDir" value="{install_dir}" /></div>
  <div class="field"><label>Master Server Directory URL</label><input id="dirUrl" value="{dir_url}" /></div>
  <div id="status">Ready to install 6M Launcher + sixm_adapter_vodka.asi</div>
  <div class="actions">
    <button class="btn-primary" id="btnInstall">INSTALL 6M CLIENT</button>
    <button class="btn-ghost" id="btnClose">Close</button>
  </div>
<script>
  document.getElementById('btnInstall').addEventListener('click', () => {{
    document.getElementById('status').textContent = 'Installing & verifying SHA-256 checksums...';
    window.ipc.postMessage(JSON.stringify({{
      cmd: 'install',
      game_root: document.getElementById('gameRoot').value,
      install_dir: document.getElementById('installDir').value,
      directory_url: document.getElementById('dirUrl').value
    }}));
  }});
  document.getElementById('btnClose').addEventListener('click', () => {{
    window.ipc.postMessage(JSON.stringify({{ cmd: 'close' }}));
  }});
</script>
</body>
</html>"#
    )
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let opts = parse_cli_options();
    if opts.silent {
        match run_install(&opts, EMBEDDED_DESKTOP_EXE, EMBEDDED_ADAPTER_ASI) {
            Ok(report) => {
                println!("{}", serde_json::to_string_pretty(&report)?);
                return Ok(());
            }
            Err(err) => {
                eprintln!("SixM-Setup error: {err}");
                std::process::exit(1);
            }
        }
    }

    let html = build_wizard_html(&opts);
    let event_loop = EventLoopBuilder::<SetupCmd>::with_user_event().build();
    let proxy = event_loop.create_proxy();

    let window = WindowBuilder::new()
        .with_title("6M — Client Setup")
        .with_inner_size(LogicalSize::new(560.0, 400.0))
        .with_resizable(false)
        .with_theme(Some(Theme::Dark))
        .build(&event_loop)?;

    let _webview = WebViewBuilder::new()
        .with_html(&html)
        .with_background_color((11, 14, 22, 255))
        .with_ipc_handler(move |req| {
            if let Ok(v) = serde_json::from_str::<serde_json::Value>(req.body().as_str()) {
                match v.get("cmd").and_then(|c| c.as_str()) {
                    Some("close") => {
                        let _ = proxy.send_event(SetupCmd::Close);
                    }
                    Some("install") => {
                        let install_opts = InstallOptions {
                            install_dir: PathBuf::from(
                                v.get("install_dir")
                                    .and_then(|s| s.as_str())
                                    .unwrap_or(""),
                            ),
                            game_root: PathBuf::from(
                                v.get("game_root").and_then(|s| s.as_str()).unwrap_or(""),
                            ),
                            directory_url: v
                                .get("directory_url")
                                .and_then(|s| s.as_str())
                                .unwrap_or("http://127.0.0.1:7799")
                                .to_string(),
                            create_shortcuts: true,
                            silent: false,
                        };
                        if let Ok(report) =
                            run_install(&install_opts, EMBEDDED_DESKTOP_EXE, EMBEDDED_ADAPTER_ASI)
                        {
                            let _ = proxy.send_event(SetupCmd::LaunchInstalled(report.desktop_exe));
                        }
                    }
                    _ => {}
                }
            }
        })
        .build(&window)?;

    event_loop.run(move |event, _, control_flow| {
        *control_flow = ControlFlow::Wait;
        match event {
            Event::WindowEvent {
                event: WindowEvent::CloseRequested,
                ..
            }
            | Event::UserEvent(SetupCmd::Close) => {
                *control_flow = ControlFlow::Exit;
            }
            Event::UserEvent(SetupCmd::LaunchInstalled(exe)) => {
                let _ = std::process::Command::new(exe).spawn();
                *control_flow = ControlFlow::Exit;
            }
            _ => {}
        }
    });
}
