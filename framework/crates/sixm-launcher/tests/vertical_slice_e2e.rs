use sixm_adapter_mock::bot::{spawn_bot_swarm, BotSwarmConfig};
use rp_domain::{RpDomainService, SqliteStorage};
use sixm_launcher::{
    build_launch_plan, detect_vodka_install, spawn_nui_host, stage_asi_adapter, NuiHostConfig,
    RunnerVariant,
};
use sixm_protocol::Vec3;
use sixm_server::{spawn_server, RpServerState, ServerConfig};
use std::ffi::{c_char, c_void, CString};
use std::path::PathBuf;
use std::sync::Arc;
use uuid::Uuid;

#[cfg(windows)]
extern "system" {
    fn LoadLibraryW(lp_lib_file_name: *const u16) -> *mut c_void;
    fn GetProcAddress(h_module: *mut c_void, lp_proc_name: *const c_char) -> *mut c_void;
    fn FreeLibrary(h_lib_module: *mut c_void) -> i32;
}

async fn maybe_emit_debug_callback(label: &str, text: &str) {
    let debug_on = std::env::var("MULTITOOL_DEBUG_MODE").unwrap_or_default() == "1";
    let Ok(url) = std::env::var("MULTITOOL_CALLBACK_URL") else {
        return;
    };
    if !debug_on || url.is_empty() {
        return;
    }
    let body = serde_json::json!({
        "uuid": Uuid::new_v4().to_string(),
        "type": "notification",
        "label": label,
        "text": text,
    });
    let client = reqwest::Client::new();
    let resp = client.post(&url).json(&body).send().await;
    assert!(resp.is_ok(), "failed to post debug callback to {url}: {resp:?}");
}

#[cfg(windows)]
#[tokio::test]
async fn vertical_slice_one_full_e2e_server_bots_staged_asi_and_sixm_nui_host() {
    // 1. Live sixm-server
    let storage = Arc::new(SqliteStorage::open_in_memory().unwrap());
    let domain = Arc::new(RpDomainService::new(storage, 150.0));
    let mut scfg = ServerConfig::default();
    scfg.bind_addr = "127.0.0.1:0".into();
    let server_state = RpServerState::new(scfg, domain);
    let server = spawn_server(server_state.clone()).await.unwrap();
    let ws_url = format!("ws://{}/ws", server.addr);

    // 2. Spawn 3 orbiting test bots
    let swarm = spawn_bot_swarm(BotSwarmConfig {
        server_ws_url: ws_url.clone(),
        count: 3,
        center: Vec3 { x: 0.0, y: 0.0, z: 10.0 },
        radius: 6.0,
        angular_speed_rad_s: 1.0,
        prefix: "SliceBot".into(),
        emit_rp_chat: false,
        pvp_duel: false,
    })
    .await
    .unwrap();

    // 3. Stage release sixm_adapter_vodka.asi into isolated temp staging dir & verify SHA-256
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let release_asi = manifest_dir
        .join("..")
        .join("..")
        .join("target")
        .join("release")
        .join("sixm_adapter_vodka.asi");
    assert!(release_asi.exists(), "build release sixm_adapter_vodka.asi first");

    let staging_dir = std::env::temp_dir().join(format!("6m-vs1-e2e-{}", Uuid::new_v4()));
    let staged = stage_asi_adapter(&release_asi, &staging_dir).unwrap();

    // Verify SixM LaunchPlan for VODKA
    let install = detect_vodka_install(r"D:\gta6\Grand Theft Auto VI");
    let plan = build_launch_plan(
        &install,
        RunnerVariant::Vodka,
        &staged.staging_dir,
        &ws_url,
        "127.0.0.1:0",
    )
    .unwrap();
    assert_eq!(plan.env.get("RP_VODKA_AUTOSTART").map(String::as_str), Some("1"));
    assert_eq!(plan.env.get("LARP_MODS_DIR_ONLY").map(String::as_str), Some("1"));

    // 4. Load the staged .asi via Win32 LoadLibraryW and connect to live sixm-server
    let wide: Vec<u16> = staged
        .staged_asi_path
        .to_string_lossy()
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let module = unsafe { LoadLibraryW(wide.as_ptr()) };
    assert!(!module.is_null(), "LoadLibraryW failed on staged .asi");

    type InitFn = unsafe extern "C" fn(*const c_char, *const c_char) -> i32;
    type ReadyFn = extern "C" fn() -> i32;
    type PortFn = extern "C" fn() -> u16;
    type ShutdownFn = extern "C" fn();

    let init_fn: InitFn =
        unsafe { std::mem::transmute(GetProcAddress(module, CString::new("rp_vodka_init_safe").unwrap().as_ptr())) };
    let ready_fn: ReadyFn =
        unsafe { std::mem::transmute(GetProcAddress(module, CString::new("rp_vodka_is_ready").unwrap().as_ptr())) };
    let port_fn: PortFn =
        unsafe { std::mem::transmute(GetProcAddress(module, CString::new("rp_vodka_nui_port").unwrap().as_ptr())) };
    let shutdown_fn: ShutdownFn =
        unsafe { std::mem::transmute(GetProcAddress(module, CString::new("rp_vodka_shutdown_safe").unwrap().as_ptr())) };

    let c_ws = CString::new(ws_url.clone()).unwrap();
    let c_ipc = CString::new("127.0.0.1:0").unwrap();
    assert_eq!(unsafe { init_fn(c_ws.as_ptr(), c_ipc.as_ptr()) }, 1);

    let mut ready = false;
    for _ in 0..50 {
        if ready_fn() == 1 && server_state.status_snapshot().connected_sessions >= 4 {
            ready = true;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(40)).await;
    }
    assert!(ready, "expected 3 bots + 1 staged .asi client connected to sixm-server");
    let ipc_port = port_fn();
    let ipc_url = format!("ws://127.0.0.1:{ipc_port}/nui");

    // 5. Boot SixM NUI overlay host and verify HTTP response
    let dist_dir = manifest_dir
        .join("..")
        .join("..")
        .join("nui-ui")
        .join("dist");
    let host = spawn_nui_host(NuiHostConfig {
        bind_addr: "127.0.0.1:0".into(),
        nui_dist_dir: dist_dir,
        game_root: PathBuf::from(r"D:\gta6\Grand Theft Auto VI"),
        default_server_ws_url: ws_url,
        default_nui_ipc_url: ipc_url.clone(),
    })
    .await
    .unwrap();

    let html = reqwest::get(format!("http://{}/", host.addr))
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(html.contains("nui-root"));

    let status = server_state.status_snapshot();
    assert_eq!(status.connected_sessions, 4);
    assert_eq!(status.active_characters, 3);

    maybe_emit_debug_callback(
        "vs1-e2e-ready",
        &format!(
            "SixM Vertical Slice #1 E2E verified: sixm-server ({} sessions, 3 orbiting bots) + staged sixm_adapter_vodka.asi (sha256={}..) + NUI IPC {} + NUI host http://{}/",
            status.connected_sessions,
            &staged.sha256_hex[..12],
            ipc_url,
            host.addr
        ),
    )
    .await;

    host.shutdown();
    shutdown_fn();
    unsafe {
        FreeLibrary(module);
    }
    swarm.shutdown();
    server.shutdown();
    let _ = std::fs::remove_dir_all(&staging_dir);
}
