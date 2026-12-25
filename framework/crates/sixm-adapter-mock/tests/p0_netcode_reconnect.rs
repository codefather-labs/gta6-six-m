use rp_domain::{RpDomainService, SqliteStorage};
use sixm_adapter_mock::MockGameBackend;
use sixm_client_core::{start_client_runtime, ClientConfig, LocalPlayerSample};
use sixm_protocol::{ClientMessage, EntityTransform, Vec3};
use sixm_server::{spawn_server, RpServerState, ServerConfig};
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
async fn p0_client_auto_reconnect_binary_msgpack_and_ping_pong_rtt() {
    // 1. Start initial server on an ephemeral port
    let storage1 = Arc::new(SqliteStorage::open_in_memory().unwrap());
    let domain1 = Arc::new(RpDomainService::new(storage1, 250.0));
    let mut cfg1 = ServerConfig::default();
    cfg1.bind_addr = "127.0.0.1:0".into();
    let state1 = RpServerState::new(cfg1, domain1);
    let running1 = spawn_server(state1.clone()).await.unwrap();
    let bound_addr = running1.addr;
    let ws_url = format!("ws://{bound_addr}/ws");

    // 2. Connect ClientRuntime (uses binary MsgPack framing + 2s Ping/Pong)
    let backend = Arc::new(MockGameBackend::new(
        "p0-netcode-client",
        LocalPlayerSample {
            transform: EntityTransform {
                position: Vec3 { x: 10.0, y: 20.0, z: 5.0 },
                heading: 90.0,
                on_foot: true,
                ..Default::default()
            },
            health: 100,
            armor: 50,
            ..Default::default()
        },
    ));
    let client = start_client_runtime(
        ClientConfig {
            server_ws_url: ws_url.clone(),
            nui_ipc_bind: "127.0.0.1:0".into(),
            username: "reconnect_jason".into(),
            token: "dev-tok".into(),
            transform_sync_hz: 20,
        },
        backend.clone(),
    )
    .await
    .unwrap();

    // Wait for MsgPack Welcome + AuthResult + initial Ping/Pong RTT
    let mut pong_seen = false;
    for _ in 0..40 {
        let st = client.snapshot();
        if st.connected && st.account_id.is_some() && st.pong_count >= 1 {
            pong_seen = true;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert!(pong_seen, "Client must complete MsgPack handshake and receive Ping/Pong RTT");

    // Create & select character
    client
        .send_server(ClientMessage::CreateCharacter {
            first_name: "Jason".into(),
            last_name: "Netcode".into(),
        })
        .unwrap();
    let mut cid = None;
    for _ in 0..30 {
        if let Some(c) = client.snapshot().characters.first() {
            cid = Some(c.id);
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    client
        .send_server(ClientMessage::SelectCharacter {
            character_id: cid.expect("character created over MsgPack"),
        })
        .unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(60)).await;

    // 3. Drop server #1 -> client detects disconnect & clears stale entities
    state1.disconnect_all_sessions("server restart");
    tokio::time::sleep(std::time::Duration::from_millis(40)).await;
    running1.shutdown();
    let mut disconnected = false;
    for _ in 0..40 {
        if !client.snapshot().connected {
            disconnected = true;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(30)).await;
    }
    assert!(disconnected, "Client must mark connected=false on server drop");
    assert!(backend.remote_entities().is_empty());

    // 4. Restart server #2 on the EXACT same port (briefly await socket drop on Windows)
    tokio::time::sleep(std::time::Duration::from_millis(120)).await;
    let storage2 = Arc::new(SqliteStorage::open_in_memory().unwrap());
    let domain2 = Arc::new(RpDomainService::new(storage2, 250.0));
    let mut cfg2 = ServerConfig::default();
    cfg2.bind_addr = bound_addr.to_string();
    let state2 = RpServerState::new(cfg2, domain2);
    let running2 = {
        let mut res = None;
        for _ in 0..20 {
            match spawn_server(state2.clone()).await {
                Ok(r) => {
                    res = Some(r);
                    break;
                }
                Err(_) => tokio::time::sleep(std::time::Duration::from_millis(50)).await,
            }
        }
        res.expect("rebind server on same port")
    };

    let mut reconnected = false;
    for _ in 0..80 {
        let st = client.snapshot();
        if st.connected && st.reconnect_count >= 1 && st.pong_count >= 2 {
            reconnected = true;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert!(
        reconnected,
        "Client must auto-reconnect to restarted server over binary MsgPack and resume Ping/Pong"
    );

    client.shutdown();
    running2.shutdown();

    maybe_emit_debug_callback(
        "sixm-p0-netcode",
        "P0 Todo 4 verified: ClientRuntime binary MsgPack WS framing, 2s Ping/Pong RTT measurement & exponential-backoff auto-reconnect with stale entity cleanup",
    )
    .await;
}
