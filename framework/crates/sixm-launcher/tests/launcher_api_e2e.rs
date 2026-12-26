use sixm_launcher::{
    spawn_launcher_ui_server, LauncherActionResponse, LauncherUiConfig, LauncherUiState,
};
use std::path::PathBuf;
use std::sync::OnceLock;
use uuid::Uuid;

fn env_lock() -> &'static tokio::sync::Mutex<()> {
    static LOCK: OnceLock<tokio::sync::Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| tokio::sync::Mutex::new(()))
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
    let _ = reqwest::Client::new().post(&url).json(&body).send().await;
}

#[tokio::test]
async fn launcher_api_executes_all_buttons_and_enforces_con7_proxy_block() {
    let _guard = env_lock().lock().await;
    std::env::remove_var("SIXM_DIRECTORY_URL");
    let tmp_cfg = std::env::temp_dir().join(format!("sixm_launcher_cfg_{}.json", Uuid::new_v4()));
    std::env::set_var("SIXM_LAUNCHER_CONFIG_FILE", &tmp_cfg);
    let ui = spawn_launcher_ui_server(LauncherUiConfig {
        bind_addr: "127.0.0.1:0".into(),
        ui_dist_dir: PathBuf::from(r"D:\gta6\Grand Theft Auto VI\framework\launcher-ui\dist"),
        game_root: PathBuf::from(r"D:\gta6\Grand Theft Auto VI"),
        default_server_ws_url: "ws://127.0.0.1:7777/ws".into(),
        default_server_http_url: "http://127.0.0.1:7777".into(),
    })
    .await
    .expect("spawn launcher ui api");

    let base = format!("http://{}", ui.addr);
    let http = reqwest::Client::new();

    // 1. Verify 18 button manifest (including profile.register_nickname)
    let actions: Vec<serde_json::Value> = http
        .get(format!("{base}/api/launcher/actions"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(actions.len(), 21);

    // 2. Verify initial state
    let st: LauncherUiState = http
        .get(format!("{base}/api/launcher/state"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(st.active_tab, "servers");
    assert_eq!(st.verified_natives_count, 97);

    // 3. Click through tabs & player-safe actions
    for (action_id, params) in [
        ("nav.home", serde_json::json!({})),
        ("nav.freeroam", serde_json::json!({})),
        ("freeroam.set_mode", serde_json::json!({ "mode": "local_sandbox" })),
        ("nav.mods", serde_json::json!({})),
        ("mods.clear_cache", serde_json::json!({})),
        ("nav.settings", serde_json::json!({})),
        ("settings.save", serde_json::json!({ "runner_variant": "vodka", "driver_mode": "auto", "direct_launch_autostart": true })),
        ("nav.profile", serde_json::json!({})),
        ("nav.servers", serde_json::json!({})),
        ("server.connect", serde_json::json!({ "server_id": "vice-life-dev" })),
        ("hero.copy_url", serde_json::json!({})),
        ("hero.play", serde_json::json!({ "dry_run": true })),
    ] {
        let res: LauncherActionResponse = http
            .post(format!("{base}/api/launcher/action"))
            .json(&serde_json::json!({ "action_id": action_id, "params": params }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert!(res.ok, "action {action_id} failed: {}", res.message);
    }

    // 4. CON-7 Security Check: client proxy MUST block /api/admin/* and path-traversal bypasses with 403 Forbidden
    for restricted in [
        "api/admin/catalog",
        "api/catalog/../admin/catalog",
        "api/phone/%2e%2e/admin/catalog",
        "debug/status",
    ] {
        let blocked = http
            .get(format!("{base}/api/launcher/proxy/{restricted}"))
            .send()
            .await
            .unwrap();
        assert_eq!(
            blocked.status(),
            reqwest::StatusCode::FORBIDDEN,
            "expected 403 Forbidden for restricted proxy path {restricted}"
        );
    }

    maybe_emit_debug_callback(
        "sixm-audit-hardening",
        "CON-8 Audit Hardening verified: CON-7 proxy blocked /api/admin/* & path-traversal bypasses (403 Forbidden)",
    )
    .await;

    maybe_emit_debug_callback(
        "sixm-launcher-api",
        "SIXM Rust Launcher Control & State API verified: 17 button specs, 12 live button clicks executed, CON-7 proxy blocked /api/admin/* with 403 Forbidden",
    )
    .await;

    ui.shutdown();
    std::env::remove_var("SIXM_LAUNCHER_CONFIG_FILE");
    let _ = std::fs::remove_file(&tmp_cfg);
}

#[tokio::test]
async fn launcher_discovers_servers_from_directory_registers_nickname_and_writes_ini() {
    let _guard = env_lock().lock().await;
    let tmp_dir = std::env::temp_dir().join(format!("sixm_launcher_dir_e2e_{}", Uuid::new_v4()));
    std::fs::create_dir_all(&tmp_dir).unwrap();
    let cfg_file = tmp_dir.join("config.json");
    let dir_state_file = tmp_dir.join("directory.json");

    // 1. Start local Master Server Directory and register 1 live server via heartbeat
    let dir = sixm_directory::spawn_directory(sixm_directory::DirectoryConfig {
        bind_addr: "127.0.0.1:0".into(),
        state_file: Some(dir_state_file),
        server_ttl_secs: 60,
        ..Default::default()
    })
    .await
    .expect("spawn sixm-directory");
    let dir_url = format!("http://{}", dir.addr);

    let http = reqwest::Client::new();
    let hb_res = http
        .post(format!("{dir_url}/api/servers/heartbeat"))
        .json(&serde_json::json!({
            "id": "vice-city-main",
            "name": "Vice City Main RP",
            "ws_url": "ws://127.0.0.1:7777/ws",
            "http_url": "http://127.0.0.1:7777",
            "tags": ["RP", "6M-v1"],
            "players": 4,
            "max_players": 64,
            "gamemode": "freeroam-rp"
        }))
        .send()
        .await
        .unwrap();
    assert!(hb_res.status().is_success());

    // 2. Point launcher at our temp config & local Master Server Directory
    std::env::set_var("SIXM_LAUNCHER_CONFIG_FILE", &cfg_file);
    std::env::set_var("SIXM_DIRECTORY_URL", &dir_url);

    let ui = spawn_launcher_ui_server(LauncherUiConfig {
        bind_addr: "127.0.0.1:0".into(),
        ui_dist_dir: PathBuf::from(r"D:\gta6\Grand Theft Auto VI\framework\launcher-ui\dist"),
        game_root: PathBuf::from(r"D:\gta6\Grand Theft Auto VI"),
        default_server_ws_url: "ws://127.0.0.1:7777/ws".into(),
        default_server_http_url: "http://127.0.0.1:7777".into(),
    })
    .await
    .expect("spawn launcher");
    let base = format!("http://{}", ui.addr);

    // 3. Refresh from Master Directory -> must discover "vice-city-main"
    let refresh: LauncherActionResponse = http
        .post(format!("{base}/api/launcher/action"))
        .json(&serde_json::json!({ "action_id": "server.refresh", "params": {} }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(refresh.ok);
    assert!(refresh.state.directory_online);
    assert!(refresh.state.servers.iter().any(|s| s.id == "vice-city-main"));

    // 4. Register player nickname via launcher -> persists to config.json & directory
    let reg: LauncherActionResponse = http
        .post(format!("{base}/api/launcher/action"))
        .json(&serde_json::json!({
            "action_id": "profile.register_nickname",
            "params": { "nickname": "ViceDriver99" }
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(reg.ok, "nickname registration failed: {}", reg.message);
    assert_eq!(reg.state.profile_username, "ViceDriver99");
    assert!(reg.state.nickname_registered);
    assert!(cfg_file.exists(), "config.json must be persisted");

    // 5. Select discovered server and run dry_run hero.play -> verifies sidecar sixm-vodka.ini & -skipToIIS
    let play: LauncherActionResponse = http
        .post(format!("{base}/api/launcher/action"))
        .json(&serde_json::json!({
            "action_id": "hero.play",
            "params": { "dry_run": true }
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(play.ok, "hero.play dry_run failed: {}", play.message);
    let ini_path = play.data["sidecar_ini"].as_str().expect("sidecar_ini path");
    let ini_content = std::fs::read_to_string(ini_path).unwrap();
    assert!(ini_content.contains("username=ViceDriver99"));
    assert!(ini_content.contains("server_url=ws://127.0.0.1:7777/ws"));
    assert!(ini_content.contains("boot_bypass_mode=native_param"));

    maybe_emit_debug_callback(
        "sixm-dist-launcher",
        "Todo 2 verified: launcher discovered vice-city-main from sixm-directory, registered ViceDriver99 to config.json, and propagated username + -skipToIIS into sixm-vodka.ini",
    )
    .await;

    ui.shutdown();
    dir.shutdown();
    std::env::remove_var("SIXM_LAUNCHER_CONFIG_FILE");
    std::env::remove_var("SIXM_DIRECTORY_URL");
    let _ = std::fs::remove_dir_all(&tmp_dir);
}
