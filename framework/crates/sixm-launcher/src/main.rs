use sixm_adapter_mock::bot::{spawn_bot_swarm, BotSwarmConfig};
use rp_domain::{RpDomainService, SqliteStorage};
use sixm_launcher::{
    build_launch_plan, detect_vodka_install, spawn_launcher_ui_server, spawn_nui_host,
    stage_asi_adapter, LauncherUiConfig, NuiHostConfig, RunnerVariant,
};
use sixm_server::{spawn_server, RpServerState, ServerConfig};
use std::path::PathBuf;
use std::sync::Arc;
use tracing::info;

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "info".into()),
        )
        .init();

    let args: Vec<String> = std::env::args().collect();
    let dev_slice = args.iter().any(|a| a == "--dev-slice");
    let ui_only = args.iter().any(|a| a == "--ui-only");
    let launch_vodka = args.iter().any(|a| a == "--launch-vodka");
    let use_rdna = args.iter().any(|a| a == "--rdna");
    let sync_mode_arg = args
        .windows(2)
        .find(|w| w[0] == "--sync-mode")
        .map(|w| w[1].clone());
    let driver_arg = args
        .windows(2)
        .find(|w| w[0] == "--driver")
        .map(|w| w[1].clone())
        .unwrap_or_else(|| "auto".into());

    let game_root = PathBuf::from(
        std::env::var("RP_GAME_ROOT").unwrap_or_else(|_| r"D:\gta6\Grand Theft Auto VI".into()),
    );
    let nui_dist_dir = PathBuf::from(
        std::env::var("RP_NUI_DIST").unwrap_or_else(|_| "nui-ui/dist".into()),
    );
    let launcher_ui_dist_dir = PathBuf::from(
        std::env::var("SIXM_LAUNCHER_UI_DIST").unwrap_or_else(|_| {
            game_root
                .join("framework/launcher-ui/dist")
                .to_string_lossy()
                .into_owned()
        }),
    );

    if ui_only {
        let server_http = std::env::var("SIXM_SERVER_HTTP_URL")
            .unwrap_or_else(|_| "http://127.0.0.1:7777".into());
        let server_ws = std::env::var("SIXM_SERVER_WS_URL")
            .unwrap_or_else(|_| "ws://127.0.0.1:7777/ws".into());
        let bind_addr = std::env::var("SIXM_LAUNCHER_UI_BIND")
            .unwrap_or_else(|_| "127.0.0.1:7795".into());
        let ui = spawn_launcher_ui_server(LauncherUiConfig {
            bind_addr,
            ui_dist_dir: launcher_ui_dist_dir,
            game_root: game_root.clone(),
            default_server_ws_url: server_ws,
            default_server_http_url: server_http,
        })
        .await?;
        info!(launcher_ui_url = %format!("http://{}/", ui.addr), "SIXM Client Launcher UI ready (CON-7 pure client mode)");
        tokio::signal::ctrl_c().await?;
        ui.shutdown();
        return Ok(());
    }

    if dev_slice {
        info!("Starting SixM Vertical Slice #1 (sixm-server + 3 sixm-bots + NUI host + VODKA staging)");

        let mut scfg = ServerConfig::from_env();
        if let Some(ref mode_str) = sync_mode_arg {
            if let Some(mode) = sixm_protocol::AmbientSyncMode::from_str_opt(mode_str) {
                scfg.ambient_sync_mode = mode;
            }
        }
        let storage = Arc::new(SqliteStorage::open_in_memory()?);
        let domain = Arc::new(RpDomainService::new(storage, scfg.spatial_cell_size));
        let server_state = RpServerState::new(scfg.clone(), domain);
        server_state.events.on_any(|ctx, ev| {
            info!(
                target: "sixm_events",
                event = %ev.event_name(),
                session = %ctx.session_id,
                payload = %ev.payload,
                "[SIXM-EVENT] live callback received"
            );
        });
        let server = spawn_server(server_state).await?;
        let ws_url = format!("ws://{}/ws", server.addr);
        info!(%ws_url, events_api = %format!("http://{}/api/events", server.addr), "SIXM sixm-server listening");

        let swarm = spawn_bot_swarm(BotSwarmConfig {
            server_ws_url: ws_url.clone(),
            count: 3,
            center: scfg.default_spawn,
            radius: 6.0,
            angular_speed_rad_s: 0.8,
            prefix: "SixMBot".into(),
            emit_rp_chat: true,
            pvp_duel: false,
        })
        .await?;
        info!(bots = swarm.bots.len(), "Test bots orbiting near spawn");

        let host = spawn_nui_host(NuiHostConfig {
            bind_addr: "127.0.0.1:7790".into(),
            nui_dist_dir,
            game_root: game_root.clone(),
            default_server_ws_url: ws_url.clone(),
            default_nui_ipc_url: "ws://127.0.0.1:7780/nui".into(),
        })
        .await?;
        info!(nui_url = %format!("http://{}/", host.addr), "SixM NUI overlay host ready");

        let _launcher_ui = spawn_launcher_ui_server(LauncherUiConfig {
            bind_addr: std::env::var("SIXM_LAUNCHER_UI_BIND")
                .unwrap_or_else(|_| "127.0.0.1:7795".into()),
            ui_dist_dir: launcher_ui_dist_dir,
            game_root: game_root.clone(),
            default_server_ws_url: ws_url.clone(),
            default_server_http_url: format!("http://{}", server.addr),
        })
        .await?;
        info!(launcher_ui_url = %format!("http://{}/", _launcher_ui.addr), "SixM Client Launcher UI & MCP API ready");

        let asi_src = game_root
            .join("framework")
            .join("target")
            .join("release")
            .join("sixm_adapter_vodka.asi");
        let staging_dir = std::env::var("LOCALAPPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(|_| std::env::temp_dir())
            .join("LeonidaRP")
            .join("staging")
            .join("mods");

        if asi_src.exists() {
            let staged = stage_asi_adapter(&asi_src, &staging_dir)?;
            let install = detect_vodka_install(&game_root);
            let variant = if use_rdna {
                RunnerVariant::VodkaRdna
            } else {
                RunnerVariant::Vodka
            };
            let mut plan = build_launch_plan(
                &install,
                variant,
                &staged.staging_dir,
                &ws_url,
                "127.0.0.1:7780",
            )?;
            plan.env.insert("RP_VODKA_DRIVER".into(), driver_arg.clone());
            info!(
                exe = ?plan.executable,
                sha256 = %staged.sha256_hex,
                staging = ?staged.staging_dir,
                driver = %driver_arg,
                sync_mode = ?scfg.ambient_sync_mode,
                "SixM VODKA direct-launch plan ready"
            );
            if launch_vodka {
                let mut cmd = std::process::Command::new(&plan.executable);
                cmd.args(&plan.args);
                for (k, v) in &plan.env {
                    cmd.env(k, v);
                }
                let _child = cmd.spawn()?;
                info!("Spawned VODKA game process via SixM direct-launch");
            }
        }

        tokio::signal::ctrl_c().await?;
        host.shutdown();
        swarm.shutdown();
        server.shutdown();
        return Ok(());
    }

    let cfg = NuiHostConfig {
        bind_addr: std::env::var("RP_LAUNCHER_BIND").unwrap_or_else(|_| "127.0.0.1:7790".into()),
        nui_dist_dir,
        game_root,
        default_server_ws_url: std::env::var("RP_SERVER_URL")
            .unwrap_or_else(|_| "ws://127.0.0.1:7777/ws".into()),
        default_nui_ipc_url: std::env::var("RP_NUI_IPC_URL")
            .unwrap_or_else(|_| "ws://127.0.0.1:7780/nui".into()),
    };
    let running = spawn_nui_host(cfg).await?;
    info!(url = %format!("http://{}/", running.addr), "SixM Launcher & NUI host listening");
    tokio::signal::ctrl_c().await?;
    running.shutdown();
    Ok(())
}
