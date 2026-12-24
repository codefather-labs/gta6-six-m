use sixm_adapter_mock::MockGameBackend;
use sixm_client_core::{start_client_runtime, ClientConfig, LocalPlayerSample};
use rp_domain::{RpDomainService, SqliteStorage};
use sixm_launcher::{spawn_nui_host, NuiHostConfig};
use sixm_server::{spawn_server, RpServerState, ServerConfig};
use std::path::PathBuf;
use std::sync::Arc;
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
    let client = reqwest::Client::new();
    let resp = client.post(&url).json(&body).send().await;
    assert!(resp.is_ok(), "failed to post debug callback to {url}: {resp:?}");
}

#[tokio::test]
async fn launcher_serves_nui_bundle_and_links_live_client_ipc() {
    // 1. Live sixm-server
    let storage = Arc::new(SqliteStorage::open_in_memory().unwrap());
    let domain = Arc::new(RpDomainService::new(storage, 150.0));
    let mut scfg = ServerConfig::default();
    scfg.bind_addr = "127.0.0.1:0".into();
    let server = spawn_server(RpServerState::new(scfg, domain)).await.unwrap();
    let ws_url = format!("ws://{}/ws", server.addr);

    // 2. Live sixm-client-core + MockGameBackend
    let backend = Arc::new(MockGameBackend::new(
        "mock-nui-host",
        LocalPlayerSample::default(),
    ));
    let client = start_client_runtime(
        ClientConfig {
            server_ws_url: ws_url.clone(),
            nui_ipc_bind: "127.0.0.1:0".into(),
            username: "nui_tester".into(),
            token: "tok".into(),
            transform_sync_hz: 10,
        },
        backend,
    )
    .await
    .unwrap();
    let ipc_url = format!("ws://{}/nui", client.nui_ipc_addr);

    // 3. Live sixm-launcher NUI static host serving framework/nui-ui/dist
    let dist_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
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

    let base = format!("http://{}", host.addr);
    let html = reqwest::get(format!("{base}/"))
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(html.contains("GTA VI RP — NUI Overlay"));
    assert!(html.contains("nui-root"));

    let cfg_json: serde_json::Value = reqwest::get(format!("{base}/api/launcher/config"))
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(cfg_json["default_nui_ipc_url"], ipc_url);
    assert!(cfg_json["install"]["vodka_exe"].is_string());

    maybe_emit_debug_callback(
        "rp-ui-e2e",
        &format!(
            "Launcher & NUI E2E verified: served framework/nui-ui/dist at {} linked to Rust IPC {} and detected VODKA install",
            base, ipc_url
        ),
    )
    .await;

    host.shutdown();
    client.shutdown();
    server.shutdown();
}
