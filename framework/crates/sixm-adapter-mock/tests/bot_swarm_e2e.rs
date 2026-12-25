use sixm_adapter_mock::bot::{spawn_bot_swarm, BotSwarmConfig};
use sixm_adapter_mock::MockGameBackend;
use sixm_client_core::{start_client_runtime, ClientConfig, LocalPlayerSample};
use rp_domain::{RpDomainService, SqliteStorage};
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
async fn three_orbiting_bots_sync_to_local_player_in_world_snapshot() {
    let storage = Arc::new(SqliteStorage::open_in_memory().unwrap());
    let domain = Arc::new(RpDomainService::new(storage, 150.0));
    let mut scfg = ServerConfig::default();
    scfg.bind_addr = "127.0.0.1:0".into();
    scfg.tick_rate_hz = 20;
    let server = spawn_server(RpServerState::new(scfg, domain)).await.unwrap();
    let ws_url = format!("ws://{}/ws", server.addr);

    let spawn_center = Vec3 {
        x: 10.0,
        y: 20.0,
        z: 10.0,
    };

    // 1. Spawn 3 orbiting test bots around spawn_center
    let swarm = spawn_bot_swarm(BotSwarmConfig {
        server_ws_url: ws_url.clone(),
        count: 3,
        center: spawn_center,
        radius: 6.0,
        angular_speed_rad_s: 1.5,
        prefix: "LeonidaBot".into(),
        emit_rp_chat: false,
        pvp_duel: false,
    })
    .await
    .unwrap();

    // 2. Connect 1 local player at spawn_center
    let local_backend = Arc::new(MockGameBackend::new(
        "local-player",
        LocalPlayerSample {
            transform: EntityTransform {
                position: spawn_center,
                heading: 0.0,
                on_foot: true,
                ..Default::default()
            },
            health: 100,
            armor: 50,
            ..Default::default()
        },
    ));
    let local_client = start_client_runtime(
        ClientConfig {
            server_ws_url: ws_url,
            nui_ipc_bind: "127.0.0.1:0".into(),
            username: "local_dev".into(),
            token: "dev-tok".into(),
            transform_sync_hz: 20,
        },
        local_backend.clone(),
    )
    .await
    .unwrap();

    tokio::time::sleep(std::time::Duration::from_millis(80)).await;
    local_client
        .send_server(ClientMessage::CreateCharacter {
            first_name: "Jason".into(),
            last_name: "Local".into(),
        })
        .unwrap();

    let mut cid = None;
    for _ in 0..30 {
        if let Some(c) = local_client.snapshot().characters.first() {
            cid = Some(c.id);
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    local_client
        .send_server(ClientMessage::SelectCharacter {
            character_id: cid.expect("local character created"),
        })
        .unwrap();

    // 3. Wait until local player sees all 3 nearby bots and observe their coordinates moving
    let mut first_positions: Option<Vec<(Uuid, Vec3)>> = None;
    let mut moved = false;
    for _ in 0..50 {
        let remotes = local_backend.remote_entities();
        if remotes.len() == 3 {
            let cur: Vec<(Uuid, Vec3)> = remotes
                .iter()
                .map(|(id, e)| (*id, e.transform.position))
                .collect();
            if let Some(ref prev) = first_positions {
                let any_moved = cur.iter().any(|(id, pos)| {
                    prev.iter().any(|(pid, ppos): &(Uuid, Vec3)| {
                        pid == id
                            && ((pos.x - ppos.x).abs() > 0.05 || (pos.y - ppos.y).abs() > 0.05)
                    })
                });
                if any_moved {
                    moved = true;
                    break;
                }
            } else {
                first_positions = Some(cur);
            }
        }
        tokio::time::sleep(std::time::Duration::from_millis(40)).await;
    }
    assert!(moved, "expected local player to see all 3 nearby bots moving in orbit");

    maybe_emit_debug_callback(
        "vs1-bots-sync",
        "Vertical Slice #1 bots verified: local player sees all 3 orbiting LeonidaBot entities with live moving coordinates",
    )
    .await;

    local_client.shutdown();
    swarm.shutdown();
    server.shutdown();
}
