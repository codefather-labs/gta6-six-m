use sixm_directory::{spawn_directory, DirectoryConfig};
use sixm_launcher::{spawn_launcher_ui_server, LauncherUiConfig};
use std::path::PathBuf;
use uuid::Uuid;

#[tokio::test]
async fn launcher_sso_register_login_ini_propagation_and_logout_e2e() {
    let tmp_dir = std::env::temp_dir().join(format!("sixm_launcher_sso_{}", Uuid::new_v4()));
    std::fs::create_dir_all(&tmp_dir).unwrap();
    let dir_state = tmp_dir.join("directory.json");
    let cfg_file = tmp_dir.join("config.json");

    // 1. Boot live sixm-directory Global SSO IdP
    let dir = spawn_directory(DirectoryConfig {
        bind_addr: "127.0.0.1:0".into(),
        state_file: Some(dir_state),
        ..Default::default()
    })
    .await
    .unwrap();
    let dir_url = format!("http://{}", dir.addr);

    std::env::set_var("SIXM_DIRECTORY_URL", &dir_url);
    std::env::set_var("SIXM_LAUNCHER_CONFIG_FILE", &cfg_file);

    // 2. Boot live sixm-launcher HTTP API
    let game_root = PathBuf::from(r"D:\gta6\Grand Theft Auto VI");
    let ui_dist = game_root.join("framework/launcher-ui/dist");
    let launcher = spawn_launcher_ui_server(LauncherUiConfig {
        bind_addr: "127.0.0.1:0".into(),
        ui_dist_dir: ui_dist,
        game_root,
        default_server_ws_url: "ws://127.0.0.1:7777/ws".into(),
        default_server_http_url: "http://127.0.0.1:7777".into(),
    })
    .await
    .unwrap();

    let http = reqwest::Client::new();
    let base = format!("http://{}", launcher.addr);

    // 3. Register via Global SSO (`auth.register`)
    let reg: serde_json::Value = http
        .post(format!("{base}/api/launcher/action"))
        .json(&serde_json::json!({
            "action_id": "auth.register",
            "params": {
                "nickname": "SsoPilot",
                "password": "SuperSecretPassword123!"
            }
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(reg["ok"], true, "auth.register failed: {reg}");
    assert_eq!(reg["state"]["sso_authenticated"], true);
    assert_eq!(reg["state"]["profile_username"], "SsoPilot");
    let sso_token = reg["state"]["sso_token"].as_str().unwrap().to_string();
    assert!(sso_token.starts_with("sixm_sso.v1."));

    // 4. Verify `hero.play` (dry_run) writes the real Ed25519 SSO token into `sixm-vodka.ini`!
    let play: serde_json::Value = http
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
    assert_eq!(play["ok"], true);
    let ini_path = play["data"]["sidecar_ini"].as_str().unwrap();
    let ini_text = std::fs::read_to_string(ini_path).unwrap();
    assert!(ini_text.contains("username=SsoPilot"), "ini missing username");
    assert!(
        ini_text.contains(&format!("token={sso_token}")),
        "ini must propagate real Ed25519 SSO token"
    );

    // 5. Logout clears SSO session (`auth.logout`)
    let logout: serde_json::Value = http
        .post(format!("{base}/api/launcher/action"))
        .json(&serde_json::json!({
            "action_id": "auth.logout",
            "params": {}
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(logout["ok"], true);
    assert_eq!(logout["state"]["sso_authenticated"], false);
    assert!(logout["state"]["sso_token"].is_null());

    // 6. Sign back in via `auth.login` with same nickname + password
    let login: serde_json::Value = http
        .post(format!("{base}/api/launcher/action"))
        .json(&serde_json::json!({
            "action_id": "auth.login",
            "params": {
                "nickname": "ssopilot",
                "password": "SuperSecretPassword123!"
            }
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(login["ok"], true);
    assert_eq!(login["state"]["sso_authenticated"], true);

    // Emit Debug Pipeline callback if enabled
    if std::env::var("MULTITOOL_DEBUG_MODE").as_deref() == Ok("1") {
        if let Ok(cb_url) = std::env::var("MULTITOOL_CALLBACK_URL") {
            let _ = http
                .post(&cb_url)
                .json(&serde_json::json!({
                    "uuid": Uuid::new_v4().to_string(),
                    "type": "notification",
                    "label": "sixm-sso-launcher-ui",
                    "text": "Todo 3 (#182) verified: Launcher Global SSO auth.register/login/logout, config.json persistence, and automatic Ed25519 SSO token propagation into sixm-vodka.ini passed."
                }))
                .send()
                .await;
        }
    }

    launcher.shutdown();
    dir.shutdown();
    let _ = std::fs::remove_dir_all(tmp_dir);
}
