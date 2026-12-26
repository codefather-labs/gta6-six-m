use futures_util::{SinkExt, StreamExt};
use sixm_adapter_mock::MockGameBackend;
use sixm_client_core::{start_client_runtime, ClientConfig, GameBackend, LocalPlayerSample};
use rp_domain::{RpDomainService, SqliteStorage};
use sixm_protocol::{
    ChatChannel, ClientMessage, EntityTransform, GameEvent, GameEventKind, NuiEnvelope, Vec3,
};
use sixm_server::{spawn_server, RpServerState, ServerConfig};
use std::sync::Arc;
use tokio_tungstenite::{connect_async, tungstenite::Message};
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
async fn two_mock_clients_sync_via_server_and_drive_nui_ipc() {
    // 1. Start live sixm-server (in-memory SQLite)
    let storage = Arc::new(SqliteStorage::open_in_memory().unwrap());
    let domain = Arc::new(RpDomainService::new(storage, 150.0));
    let mut scfg = ServerConfig::default();
    scfg.bind_addr = "127.0.0.1:0".into();
    scfg.tick_rate_hz = 20;
    let server_state = RpServerState::new(scfg, domain);
    let server = spawn_server(server_state).await.unwrap();
    let ws_url = format!("ws://{}/ws", server.addr);

    // 2. Start 2 headless Rust clients using MockGameBackend
    let backend1 = Arc::new(MockGameBackend::new(
        "mock-jason",
        LocalPlayerSample {
            transform: EntityTransform {
                position: Vec3 { x: 50.0, y: 50.0, z: 10.0 },
                heading: 45.0,
                on_foot: true,
                ..Default::default()
            },
            health: 100,
            armor: 50,
            ..Default::default()
        },
    ));
    let backend2 = Arc::new(MockGameBackend::new(
        "mock-lucia",
        LocalPlayerSample {
            transform: EntityTransform {
                position: Vec3 { x: 62.0, y: 55.0, z: 10.0 },
                heading: 225.0,
                on_foot: true,
                ..Default::default()
            },
            health: 100,
            armor: 25,
            ..Default::default()
        },
    ));

    let client1 = start_client_runtime(
        ClientConfig {
            server_ws_url: ws_url.clone(),
            nui_ipc_bind: "127.0.0.1:0".into(),
            username: "jason_client".into(),
            token: "tok1".into(),
            transform_sync_hz: 20,
        },
        backend1.clone(),
    )
    .await
    .unwrap();

    let client2 = start_client_runtime(
        ClientConfig {
            server_ws_url: ws_url,
            nui_ipc_bind: "127.0.0.1:0".into(),
            username: "lucia_client".into(),
            token: "tok2".into(),
            transform_sync_hz: 20,
        },
        backend2.clone(),
    )
    .await
    .unwrap();

    // 3. Connect simulated NUI overlay to client1's local WebSocket IPC
    let nui_url = format!("ws://{}/nui", client1.nui_ipc_addr);
    let (mut nui_ws, _) = connect_async(&nui_url).await.unwrap();

    // Wait briefly for auth to settle, then create & select characters on both clients
    tokio::time::sleep(std::time::Duration::from_millis(120)).await;
    client1
        .send_server(ClientMessage::CreateCharacter {
            first_name: "Jason".into(),
            last_name: "Duval".into(),
        })
        .unwrap();
    client2
        .send_server(ClientMessage::CreateCharacter {
            first_name: "Lucia".into(),
            last_name: "Caminos".into(),
        })
        .unwrap();

    let mut c1_id = None;
    let mut c2_id = None;
    for _ in 0..30 {
        if let Some(c) = client1
            .snapshot()
            .characters
            .iter()
            .find(|c| c.first_name == "Jason")
        {
            c1_id = Some(c.id);
        }
        if let Some(c) = client2
            .snapshot()
            .characters
            .iter()
            .find(|c| c.first_name == "Lucia")
        {
            c2_id = Some(c.id);
        }
        if c1_id.is_some() && c2_id.is_some() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(30)).await;
    }

    // Select client1 character via NUI IPC (proving NUI -> Rust client backend routing!)
    let select_env = NuiEnvelope::RequestSelectCharacter {
        character_id: c1_id.expect("jason character created"),
    };
    nui_ws
        .send(Message::Text(serde_json::to_string(&select_env).unwrap().into()))
        .await
        .unwrap();

    client2
        .send_server(ClientMessage::SelectCharacter {
            character_id: c2_id.expect("lucia character created"),
        })
        .unwrap();

    // 4. Wait until both MockGameBackends have spawned each other (with Lucia Caminos selected on client2)
    let mut synced = false;
    for _ in 0..40 {
        let jason_sees_lucia = backend1
            .remote_entities()
            .values()
            .any(|e| e.display_name == "Lucia Caminos");
        if jason_sees_lucia && backend2.remote_entities().len() == 1 {
            synced = true;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(40)).await;
    }
    assert!(synced, "expected both MockGameBackends to spawn remote entities");
    let remote_seen_by_jason = backend1.remote_entities().values().next().unwrap().display_name.clone();
    assert_eq!(remote_seen_by_jason, "Lucia Caminos");

    maybe_emit_debug_callback(
        "rp-client-sync",
        &format!(
            "2 headless Rust clients synced via GameBackend: Jason spawned remote '{}' (updates={})",
            remote_seen_by_jason,
            backend1.remote_entities().values().next().unwrap().update_count
        ),
    )
    .await;

    // 5. Submit RP chat + focus toggle from simulated NUI overlay -> Rust client backend -> server -> NUI ChatLine
    let focus_env = NuiEnvelope::SetFocus {
        has_focus: true,
        has_cursor: true,
    };
    nui_ws
        .send(Message::Text(serde_json::to_string(&focus_env).unwrap().into()))
        .await
        .unwrap();

    let chat_env = NuiEnvelope::SubmitChat {
        text: "/me adjusts the rearview mirror".into(),
    };
    nui_ws
        .send(Message::Text(serde_json::to_string(&chat_env).unwrap().into()))
        .await
        .unwrap();

    let mut got_hud = false;
    let mut got_chat = false;
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(4);
    while !(got_hud && got_chat) {
        let frame = tokio::time::timeout_at(deadline, nui_ws.next())
            .await
            .expect("timed out waiting for NUI IPC events")
            .unwrap()
            .unwrap();
        if let Message::Text(txt) = frame {
            if let Ok(env) = serde_json::from_str::<NuiEnvelope>(&txt) {
                match env {
                    NuiEnvelope::HudState {
                        connected: true,
                        nearby_count,
                        character: Some(_),
                        ..
                    } if nearby_count >= 1 => {
                        got_hud = true;
                    }
                    NuiEnvelope::ChatLine(c)
                        if c.channel == ChatChannel::Me
                            && c.text.contains("rearview mirror") =>
                    {
                        got_chat = true;
                    }
                    _ => {}
                }
            }
        }
    }
    assert_eq!(backend1.nui_focus(), (true, true));

    maybe_emit_debug_callback(
        "rp-nui-ipc",
        "NUI IPC bridge verified: NUI -> Rust client backend (SelectCharacter, SetFocus, SubmitChat /me) -> sixm-server -> NUI HudState + ChatLine",
    )
    .await;

    client1.shutdown();
    client2.shutdown();
    server.shutdown();
}

#[tokio::test]
async fn mock_game_events_flow_from_backend_to_server_and_nui_with_callback() {
    use tokio::net::TcpListener;
    use tokio_tungstenite::accept_async;

    // Spin up a lightweight mocked WS server that records every ClientMessage::GameEvent & UpdateTelemetry received
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let received_events: Arc<std::sync::Mutex<Vec<GameEvent>>> =
        Arc::new(std::sync::Mutex::new(Vec::new()));
    let received_telemetry: Arc<std::sync::Mutex<Vec<sixm_protocol::PlayerTelemetrySnapshot>>> =
        Arc::new(std::sync::Mutex::new(Vec::new()));
    let srv_events = received_events.clone();
    let srv_telemetry = received_telemetry.clone();
    let srv_task = tokio::spawn(async move {
        if let Ok((stream, _)) = listener.accept().await {
            if let Ok(mut ws) = accept_async(stream).await {
                while let Some(Ok(frame)) = ws.next().await {
                    let parsed = match frame {
                        Message::Binary(bin) => sixm_protocol::decode_frame::<ClientMessage>(&bin)
                            .ok()
                            .map(|(_, _, m)| m),
                        Message::Text(txt) => serde_json::from_str::<ClientMessage>(&txt).ok(),
                        _ => None,
                    };
                    match parsed {
                        Some(ClientMessage::GameEvent(ev)) => {
                            srv_events.lock().unwrap().push(ev);
                        }
                        Some(ClientMessage::UpdateTelemetry(snap)) => {
                            srv_telemetry.lock().unwrap().push(snap);
                        }
                        _ => {}
                    }
                }
            }
        }
    });

    let backend = Arc::new(MockGameBackend::new(
        "mock-events",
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
            server_ws_url: format!("ws://{addr}"),
            nui_ipc_bind: "127.0.0.1:0".into(),
            username: "event_tester".into(),
            token: "tok".into(),
            transform_sync_hz: 50,
        },
        backend.clone(),
    )
    .await
    .unwrap();

    let mut nui_rx = client.subscribe_nui();

    // Drive full gameplay lifecycle: Spawn -> Hit+Damage (non-fatal) -> Fatal Hit+Damage+Die -> Respawn -> Custom
    backend.simulate_spawn();
    backend.simulate_hit_and_damage(25, 10);
    backend.simulate_hit_and_damage(75, 40);
    backend.simulate_respawn(100, 0);
    client
        .emit_game_event(GameEvent::custom(
            "sixm:zone_entered",
            999,
            serde_json::json!({ "zone": "Vice Beach" }),
        ))
        .unwrap();

    let mut got_all = false;
    for _ in 0..40 {
        let len = received_events.lock().unwrap().len();
        if len >= 9 {
            got_all = true;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    assert!(got_all, "expected mocked server to receive all 9 GameEvents");

    let kinds: Vec<GameEventKind> = received_events
        .lock()
        .unwrap()
        .iter()
        .map(|e| e.kind)
        .collect();
    assert!(kinds.contains(&GameEventKind::OnStart));
    assert!(kinds.contains(&GameEventKind::OnSpawn));
    assert!(kinds.contains(&GameEventKind::OnTakeHit));
    assert!(kinds.contains(&GameEventKind::OnTakeDamage));
    assert!(kinds.contains(&GameEventKind::OnDie));
    assert!(kinds.contains(&GameEventKind::OnRespawn));
    assert!(kinds.contains(&GameEventKind::OnCustom));

    // Also verify NUI broadcast channel saw GameEvents
    let mut nui_event_count = 0usize;
    while let Ok(env) = nui_rx.try_recv() {
        if matches!(env, NuiEnvelope::GameEvent { .. }) {
            nui_event_count += 1;
        }
    }
    assert!(nui_event_count >= 7, "expected NUI IPC to receive drained GameEvents");

    let telemetry_count = received_telemetry.lock().unwrap().len();
    assert!(
        telemetry_count >= 1,
        "expected mocked server to receive at least 1 UpdateTelemetry snapshot"
    );

    maybe_emit_debug_callback(
        "sixm-telemetry-client",
        &format!(
            "SixM client telemetry & event pipeline verified: {} GameEvents + {} PlayerTelemetrySnapshots delivered to server & NUI ({} NUI events)",
            kinds.len(),
            telemetry_count,
            nui_event_count
        ),
    )
    .await;

    // Also verify AdminCommand execution in MockGameBackend emits OnJump + OnWeaponChange + damage
    backend.execute_admin_action(sixm_protocol::AdminAction::TaskJump);
    backend.execute_admin_action(sixm_protocol::AdminAction::SetCurrentWeapon {
        weapon_hash: 0x1B06D571,
        equip_now: true,
    });
    backend.execute_admin_action(sixm_protocol::AdminAction::SetHealth { health: 170 });
    backend.execute_admin_action(sixm_protocol::AdminAction::ApplyDamage {
        health_damage: 30,
        armor_damage: 0,
    });
    let admin_ev: Vec<GameEventKind> = backend.drain_events().into_iter().map(|e| e.kind).collect();
    assert!(admin_ev.contains(&GameEventKind::OnJump));
    assert!(admin_ev.contains(&GameEventKind::OnWeaponChange));
    assert!(admin_ev.contains(&GameEventKind::OnTakeHit));
    assert_eq!(backend.read_local_player().health, 140);

    maybe_emit_debug_callback(
        "sixm-admin-client",
        "SixM client AdminAction pipeline verified: TaskJump -> OnJump, SetCurrentWeapon -> OnWeaponChange, SetHealth/ApplyDamage -> OnTakeHit (170->140)",
    )
    .await;

    client.shutdown();
    srv_task.abort();
}
