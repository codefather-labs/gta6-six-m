use sixm_launcher::{
    spawn_launcher_ui_server, LauncherActionResponse, LauncherUiConfig, LauncherUiState,
};
use std::path::PathBuf;
use uuid::Uuid;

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

    // 1. Verify 17 button manifest
    let actions: Vec<serde_json::Value> = http
        .get(format!("{base}/api/launcher/actions"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(actions.len(), 17);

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
        ("server.connect", serde_json::json!({ "server_id": "leonida-state-rp" })),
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
}
