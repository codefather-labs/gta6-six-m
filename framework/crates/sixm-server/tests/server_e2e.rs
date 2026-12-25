use futures_util::{SinkExt, StreamExt};
use rp_domain::{RpDomainService, SqliteStorage};
use sixm_protocol::{
    ChatChannel, ClientMessage, DamageEventData, DeathEventData, EntityTransform, GameEvent,
    GameEventKind, HitEventData, ServerMessage, SpawnEventData, Vec3, PROTOCOL_VERSION,
};
use sixm_server::{spawn_server, DebugStatus, RpServerState, ServerConfig};
use std::sync::{
    atomic::{AtomicUsize, Ordering},
    Arc,
};
use tokio_tungstenite::{connect_async, tungstenite::Message};
use uuid::Uuid;

async fn send_json(
    ws: &mut tokio_tungstenite::WebSocketStream<
        tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
    >,
    msg: &ClientMessage,
) {
    let txt = serde_json::to_string(msg).unwrap();
    ws.send(Message::Text(txt.into())).await.unwrap();
}

async fn recv_matching<F>(
    ws: &mut tokio_tungstenite::WebSocketStream<
        tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
    >,
    mut pred: F,
) -> ServerMessage
where
    F: FnMut(&ServerMessage) -> bool,
{
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        let next = tokio::time::timeout_at(deadline, ws.next())
            .await
            .expect("timed out waiting for server message")
            .expect("ws stream ended")
            .expect("ws error");
        if let Message::Text(txt) = next {
            let msg: ServerMessage = serde_json::from_str(&txt).unwrap();
            if pred(&msg) {
                return msg;
            }
        }
    }
}

#[tokio::test]
async fn live_server_two_clients_sync_commands_and_debug_router() {
    let storage = Arc::new(SqliteStorage::open_in_memory().unwrap());
    let domain = Arc::new(RpDomainService::new(storage, 150.0));

    let mut cfg = ServerConfig::from_env();
    cfg.bind_addr = "127.0.0.1:0".into();
    cfg.tick_rate_hz = 20;
    cfg.debug_mode = true;
    cfg.step_debug = true;
    cfg.debug_token = "test-secret-token".into();

    let state = RpServerState::new(cfg.clone(), domain);
    let running = spawn_server(state).await.unwrap();
    let base_http = format!("http://{}", running.addr);
    let ws_url = format!("ws://{}/ws", running.addr);

    let http = reqwest::Client::new();

    // 1. Verify /debug/status requires bearer auth (401 without token, 200 with token)
    let unauth = http.get(format!("{base_http}/debug/status")).send().await.unwrap();
    assert_eq!(unauth.status(), reqwest::StatusCode::UNAUTHORIZED);

    let auth_status = http
        .get(format!("{base_http}/debug/status"))
        .bearer_auth(&cfg.debug_token)
        .send()
        .await
        .unwrap();
    assert_eq!(auth_status.status(), reqwest::StatusCode::OK);
    let st: DebugStatus = auth_status.json().await.unwrap();
    assert!(!st.waiting);

    // 409 Conflict when approving while nothing is waiting
    let conflict = http
        .post(format!("{base_http}/debug/approve"))
        .bearer_auth(&cfg.debug_token)
        .send()
        .await
        .unwrap();
    assert_eq!(conflict.status(), reqwest::StatusCode::CONFLICT);

    // 2. Connect 2 simulated WS clients
    let (mut ws1, _) = connect_async(&ws_url).await.unwrap();
    let (mut ws2, _) = connect_async(&ws_url).await.unwrap();

    for (ws, user, first, last, pos) in [
        (
            &mut ws1,
            "jason_rp",
            "Jason",
            "Duval",
            Vec3 { x: 100.0, y: 200.0, z: 12.0 },
        ),
        (
            &mut ws2,
            "lucia_rp",
            "Lucia",
            "Caminos",
            Vec3 { x: 112.0, y: 205.0, z: 12.0 },
        ),
    ] {
        send_json(
            ws,
            &ClientMessage::Hello {
                protocol_version: PROTOCOL_VERSION,
                adapter_name: "mock-ws-test".into(),
                build_tag: "test".into(),
            },
        )
        .await;
        recv_matching(ws, |m| matches!(m, ServerMessage::Welcome { .. })).await;

        send_json(
            ws,
            &ClientMessage::Authenticate {
                username: user.into(),
                token: "valid-token".into(),
            },
        )
        .await;
        recv_matching(ws, |m| matches!(m, ServerMessage::AuthResult { ok: true, .. })).await;

        send_json(
            ws,
            &ClientMessage::CreateCharacter {
                first_name: first.into(),
                last_name: last.into(),
            },
        )
        .await;
        let char_id = match recv_matching(ws, |m| {
            matches!(m, ServerMessage::AuthResult { ok: true, characters, .. } if !characters.is_empty())
        })
        .await
        {
            ServerMessage::AuthResult { characters, .. } => characters[0].id,
            _ => unreachable!(),
        };

        send_json(ws, &ClientMessage::SelectCharacter { character_id: char_id }).await;
        recv_matching(ws, |m| matches!(m, ServerMessage::CharacterSelected { .. })).await;

        send_json(
            ws,
            &ClientMessage::UpdateTransform {
                transform: EntityTransform {
                    position: pos,
                    heading: 90.0,
                    on_foot: true,
                    ..Default::default()
                },
                health: 100,
                armor: 50,
                motion: sixm_protocol::PlayerMotionFlags::default(),
                weapon_hash: 0,
                model_hash: 0,
                aim_target: None,
            },
        )
        .await;
    }

    // 3. Wait for the step-debug breakpoint on sixm-server-sync-gate, then approve via /debug/approve
    let mut paused = false;
    for _ in 0..40 {
        let st: DebugStatus = http
            .get(format!("{base_http}/debug/status"))
            .bearer_auth(&cfg.debug_token)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        if st.waiting {
            assert_eq!(st.instance.as_deref(), Some("sixm-server-sync-gate"));
            assert_eq!(st.node, Some(16));
            paused = true;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    assert!(paused, "expected debug router to pause on sixm-server-sync-gate");

    let approved: DebugStatus = http
        .post(format!("{base_http}/debug/approve"))
        .bearer_auth(&cfg.debug_token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(!approved.waiting);

    // 4. Confirm both clients receive WorldSnapshot containing the other player
    let snap1 = recv_matching(&mut ws1, |m| {
        matches!(m, ServerMessage::WorldSnapshot(s) if !s.entities.is_empty())
    })
    .await;
    if let ServerMessage::WorldSnapshot(s) = snap1 {
        assert_eq!(s.entities[0].display_name, "Lucia Caminos");
    }

    // 5. Execute `/me` and `/pay` RP commands
    send_json(
        &mut ws1,
        &ClientMessage::SendChat {
            text: "/me hands Lucia a stack of cash".into(),
        },
    )
    .await;
    let me_msg = recv_matching(&mut ws2, |m| {
        matches!(m, ServerMessage::ChatBroadcast(c) if c.channel == ChatChannel::Me)
    })
    .await;
    if let ServerMessage::ChatBroadcast(c) = me_msg {
        assert_eq!(c.sender_name, "Jason Duval");
        assert!(c.text.contains("stack of cash"));
    }

    send_json(
        &mut ws1,
        &ClientMessage::SendChat {
            text: "/pay Lucia 150".into(),
        },
    )
    .await;
    let updated_lucia = recv_matching(&mut ws2, |m| {
        matches!(m, ServerMessage::CharacterUpdated { character, .. } if character.cash == 650)
    })
    .await;
    assert!(matches!(
        updated_lucia,
        ServerMessage::CharacterUpdated { .. }
    ));

    // Give callback HTTP POST a brief moment to complete before shutting down
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    running.shutdown();
}

#[tokio::test]
async fn server_event_bus_dispatches_authoritative_lifecycle_and_custom_callbacks() {
    let storage = Arc::new(SqliteStorage::open_in_memory().unwrap());
    let domain = Arc::new(RpDomainService::new(storage, 150.0));

    let mut cfg = ServerConfig::from_env();
    cfg.bind_addr = "127.0.0.1:0".into();
    cfg.tick_rate_hz = 20;
    cfg.debug_mode = false;
    cfg.step_debug = false;
    cfg.require_admin_auth = false;

    let state = RpServerState::new(cfg, domain);

    // Subscribe gamemode-agnostic callbacks via EventBus (CON-6)
    let connect_hits = Arc::new(AtomicUsize::new(0));
    let disconnect_hits = Arc::new(AtomicUsize::new(0));
    let die_hits = Arc::new(AtomicUsize::new(0));
    let custom_hits = Arc::new(AtomicUsize::new(0));
    let any_hits = Arc::new(AtomicUsize::new(0));

    {
        let c = connect_hits.clone();
        state.events.on(GameEventKind::OnConnect, move |_ctx, _ev| {
            c.fetch_add(1, Ordering::SeqCst);
        });
        let d = disconnect_hits.clone();
        state
            .events
            .on(GameEventKind::OnDisconnect, move |_ctx, _ev| {
                d.fetch_add(1, Ordering::SeqCst);
            });
        let die = die_hits.clone();
        state.events.on(GameEventKind::OnDie, move |_ctx, _ev| {
            die.fetch_add(1, Ordering::SeqCst);
        });
        let cust = custom_hits.clone();
        state
            .events
            .on_custom("sixm:robbery_alarm", move |_ctx, _ev| {
                cust.fetch_add(1, Ordering::SeqCst);
            });
        let any = any_hits.clone();
        state.events.on_any(move |_ctx, _ev| {
            any.fetch_add(1, Ordering::SeqCst);
        });
    }

    let running = spawn_server(state.clone()).await.unwrap();
    let base_http = format!("http://{}", running.addr);
    let ws_url = format!("ws://{}/ws", running.addr);

    let (mut ws1, _) = connect_async(&ws_url).await.unwrap();
    let (mut ws2, _) = connect_async(&ws_url).await.unwrap();

    for ws in [&mut ws1, &mut ws2] {
        send_json(
            ws,
            &ClientMessage::Hello {
                protocol_version: PROTOCOL_VERSION,
                adapter_name: "vodka-scarlett".into(),
                build_tag: "1.0.2.1".into(),
            },
        )
        .await;
        recv_matching(ws, |m| matches!(m, ServerMessage::Welcome { .. })).await;
    }

    // Client 1 sends spoofed source_session_id — server MUST overwrite with real session_id!
    let spoofed_id = Uuid::new_v4();
    let pos = Vec3 { x: 12.0, y: 34.0, z: 5.0 };

    let mut events_to_send = vec![
        GameEvent::new(GameEventKind::OnStart, 1, serde_json::json!({})),
        GameEvent::with_typed_payload(
            GameEventKind::OnSpawn,
            2,
            &SpawnEventData { position: pos, heading: 90.0, health: 100, armor: 50, ped_handle: 42 },
        )
        .unwrap(),
        GameEvent::with_typed_payload(
            GameEventKind::OnTakeHit,
            3,
            &HitEventData { total_damage: 100, new_health: 0, new_armor: 50, position: pos, body_part: 0 },
        )
        .unwrap(),
        GameEvent::with_typed_payload(
            GameEventKind::OnTakeDamage,
            4,
            &DamageEventData { health_loss: 100, armor_loss: 0, new_health: 0, new_armor: 50, fatal: true, position: pos },
        )
        .unwrap(),
        GameEvent::with_typed_payload(
            GameEventKind::OnDie,
            5,
            &DeathEventData { position: pos, last_health: 100, last_armor: 50 },
        )
        .unwrap(),
        GameEvent::custom("sixm:robbery_alarm", 6, serde_json::json!({ "shop": "ocean_beach" })),
    ];
    for ev in &mut events_to_send {
        ev.source_session_id = Some(spoofed_id);
        send_json(&mut ws1, &ClientMessage::GameEvent(ev.clone())).await;
    }

    // Verify client 2 receives the broadcasted custom event with authoritative (non-spoofed) session_id
    let custom_msg = recv_matching(&mut ws2, |m| {
        matches!(m, ServerMessage::GameEvent(ev) if ev.event_name() == "sixm:robbery_alarm")
    })
    .await;
    if let ServerMessage::GameEvent(ev) = custom_msg {
        assert!(ev.source_session_id.is_some());
        assert_ne!(ev.source_session_id, Some(spoofed_id));
    }

    // Drop client 1 -> triggers authoritative OnDisconnect
    drop(ws1);
    let _ = recv_matching(&mut ws2, |m| {
        matches!(m, ServerMessage::GameEvent(ev) if ev.kind == GameEventKind::OnDisconnect)
    })
    .await;

    assert_eq!(connect_hits.load(Ordering::SeqCst), 2);
    assert_eq!(die_hits.load(Ordering::SeqCst), 1);
    assert_eq!(custom_hits.load(Ordering::SeqCst), 1);
    assert_eq!(disconnect_hits.load(Ordering::SeqCst), 1);
    assert!(any_hits.load(Ordering::SeqCst) >= 9);

    // Verify GET /api/events HTTP inspection endpoint
    let http = reqwest::Client::new();
    let ev_json: serde_json::Value = http
        .get(format!("{base_http}/api/events"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(ev_json["total_dispatched"].as_u64().unwrap() >= 9);
    assert!(!ev_json["recent"].as_array().unwrap().is_empty());

    // Emit debug callback sixm-events-server when MULTITOOL_DEBUG_MODE=1
    if std::env::var("MULTITOOL_DEBUG_MODE").unwrap_or_default() == "1" {
        if let Ok(url) = std::env::var("MULTITOOL_CALLBACK_URL") {
            if !url.is_empty() {
                let body = serde_json::json!({
                    "uuid": Uuid::new_v4().to_string(),
                    "type": "notification",
                    "label": "sixm-events-server",
                    "text": format!(
                        "SixM authoritative EventBus verified: total={} (connect={}, die={}, custom={}, disconnect={}), anti-spoof session stamping & /api/events active",
                        ev_json["total_dispatched"],
                        connect_hits.load(Ordering::SeqCst),
                        die_hits.load(Ordering::SeqCst),
                        custom_hits.load(Ordering::SeqCst),
                        disconnect_hits.load(Ordering::SeqCst),
                    ),
                });
                let _ = http.post(&url).json(&body).send().await;
            }
        }
    }

    drop(ws2);
    running.shutdown();
}

#[tokio::test]
async fn server_read_only_game_data_api_serves_world_player_entities_and_filtered_events() {
    let storage = Arc::new(SqliteStorage::open_in_memory().unwrap());
    let domain = Arc::new(RpDomainService::new(storage, 150.0));

    let mut cfg = ServerConfig::from_env();
    cfg.bind_addr = "127.0.0.1:0".into();
    cfg.tick_rate_hz = 20;
    cfg.debug_mode = false;
    cfg.step_debug = false;
    cfg.require_admin_auth = false;

    let state = RpServerState::new(cfg, domain);
    let running = spawn_server(state.clone()).await.unwrap();
    let base_http = format!("http://{}", running.addr);
    let ws_url = format!("ws://{}/ws", running.addr);

    let (mut ws, _) = connect_async(&ws_url).await.unwrap();
    send_json(
        &mut ws,
        &ClientMessage::Hello {
            protocol_version: PROTOCOL_VERSION,
            adapter_name: "vodka-scarlett".into(),
            build_tag: "scarlett-vodka-1.0.2.1".into(),
        },
    )
    .await;
    let _ = recv_matching(&mut ws, |m| matches!(m, ServerMessage::Welcome { .. })).await;

    // Stream live PlayerTelemetrySnapshot + OnShoot callback
    let http = reqwest::Client::new();
    // Authorize weapon 0x1B06D571 via server admin API before telemetry reports shooting it (CON-8)
    let _ = http
        .post(format!("{base_http}/api/admin/weapon"))
        .json(&serde_json::json!({ "weapon_hash": 0x1B06D571u32, "equip_now": true }))
        .send()
        .await;
    tokio::time::sleep(std::time::Duration::from_millis(30)).await;

    send_json(
        &mut ws,
        &ClientMessage::UpdateTelemetry(sixm_protocol::PlayerTelemetrySnapshot {
            position: Vec3 {
                x: -2338.396,
                y: -5542.957,
                z: 2.922,
            },
            velocity: Vec3 {
                x: 2.0,
                y: 0.0,
                z: 0.0,
            },
            speed_mps: 2.0,
            heading: 4.20,
            health: 170,
            armor: 30,
            wanted_level: 2,
            weapon_hash: 0x1B06D571,
            motion: sixm_protocol::PlayerMotionFlags {
                is_running: true,
                is_shooting: true,
                ..Default::default()
            },
            world_clock: sixm_protocol::WorldClockDto {
                hours: 18,
                minutes: 25,
                seconds: 40,
            },
            ped_handle_hex: "0x000200036b2da6d3:0f75da0b4d70cbb6".into(),
            tick: 4200,
            timestamp_ms: 1798155000000,
            ..Default::default()
        }),
    )
    .await;

    send_json(
        &mut ws,
        &ClientMessage::GameEvent(GameEvent::new(
            GameEventKind::OnShoot,
            1798155000001,
            serde_json::json!({ "state": "shoot" }),
        )),
    )
    .await;

    tokio::time::sleep(std::time::Duration::from_millis(80)).await;

    // 1. GET /api/world
    let world: serde_json::Value = http
        .get(format!("{base_http}/api/world"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(world["connected_sessions"].as_u64(), Some(1));
    assert_eq!(world["world_clock"]["hours"].as_u64(), Some(18));
    assert_eq!(world["world_clock"]["minutes"].as_u64(), Some(25));

    // 2. GET /api/player
    let player: serde_json::Value = http
        .get(format!("{base_http}/api/player"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(player["health"].as_u64(), Some(170));
    assert_eq!(player["telemetry"]["wanted_level"].as_u64(), Some(2));
    assert_eq!(player["telemetry"]["weapon_hash"].as_u64(), Some(0x1B06D571));
    assert_eq!(player["telemetry"]["motion"]["is_shooting"].as_bool(), Some(true));

    // 3. GET /api/entities
    let entities: serde_json::Value = http
        .get(format!("{base_http}/api/entities"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(entities.as_array().unwrap().len(), 1);

    // 4. GET /api/events/catalog
    let catalog: serde_json::Value = http
        .get(format!("{base_http}/api/events/catalog"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(catalog["total_kinds"].as_u64(), Some(21));

    // 5. GET /api/events?kind=on_shoot&limit=5
    let filtered: serde_json::Value = http
        .get(format!("{base_http}/api/events?kind=on_shoot&limit=5"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(filtered["recent"].as_array().unwrap().len(), 1);
    assert_eq!(filtered["recent"][0]["kind"].as_str(), Some("on_shoot"));

    if std::env::var("MULTITOOL_DEBUG_MODE").unwrap_or_default() == "1" {
        if let Ok(url) = std::env::var("MULTITOOL_CALLBACK_URL") {
            if !url.is_empty() {
                let body = serde_json::json!({
                    "uuid": Uuid::new_v4().to_string(),
                    "type": "notification",
                    "label": "sixm-telemetry-server",
                    "text": format!(
                        "SixM read-only Game Data HTTP API verified: /api/world (clock 18:25), /api/player (wanted=2, weapon=0x1b06d571, shooting=true), /api/entities (1), /api/events/catalog ({} kinds), filtered /api/events?kind=on_shoot",
                        catalog["total_kinds"]
                    ),
                });
                let _ = http.post(&url).json(&body).send().await;
            }
        }
    }

    drop(ws);
    running.shutdown();
}

#[tokio::test]
async fn server_admin_control_api_dispatches_all_state_mutations_and_catalog() {
    let storage = Arc::new(SqliteStorage::open_in_memory().unwrap());
    let domain = Arc::new(RpDomainService::new(storage, 150.0));

    let mut cfg = ServerConfig::from_env();
    cfg.bind_addr = "127.0.0.1:0".into();
    cfg.tick_rate_hz = 20;
    cfg.debug_mode = false;
    cfg.step_debug = false;
    cfg.require_admin_auth = false;

    let state = RpServerState::new(cfg, domain);
    let running = spawn_server(state.clone()).await.unwrap();
    let base_http = format!("http://{}", running.addr);
    let ws_url = format!("ws://{}/ws", running.addr);

    let (mut ws, _) = connect_async(&ws_url).await.unwrap();
    send_json(
        &mut ws,
        &ClientMessage::Hello {
            protocol_version: PROTOCOL_VERSION,
            adapter_name: "vodka-scarlett".into(),
            build_tag: "scarlett-vodka-1.0.2.1".into(),
        },
    )
    .await;
    let _ = recv_matching(&mut ws, |m| matches!(m, ServerMessage::Welcome { .. })).await;

    let http = reqwest::Client::new();

    // 1. GET /api/admin/catalog
    let catalog: serde_json::Value = http
        .get(format!("{base_http}/api/admin/catalog"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(catalog.as_array().unwrap().len(), 9);

    // 2. Dispatch health, damage, clock, wanted, weapon, action (jump)
    for (path, payload) in [
        ("/api/admin/health", serde_json::json!({ "health": 150 })),
        (
            "/api/admin/damage",
            serde_json::json!({ "health_damage": 20, "armor_damage": 5 }),
        ),
        (
            "/api/admin/clock",
            serde_json::json!({ "hours": 21, "minutes": 30, "seconds": 0 }),
        ),
        ("/api/admin/wanted", serde_json::json!({ "clear": true })),
        (
            "/api/admin/weapon",
            serde_json::json!({ "weapon_hash": 0x1B06D571u32, "equip_now": true }),
        ),
        ("/api/admin/action", serde_json::json!({ "action": "jump" })),
    ] {
        let resp: serde_json::Value = http
            .post(format!("{base_http}{path}"))
            .json(&payload)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(resp["ok"].as_bool(), Some(true), "failed endpoint {path}");

        let msg = recv_matching(&mut ws, |m| matches!(m, ServerMessage::AdminCommand { .. })).await;
        assert!(matches!(msg, ServerMessage::AdminCommand { .. }));
    }

    if std::env::var("MULTITOOL_DEBUG_MODE").unwrap_or_default() == "1" {
        if let Ok(url) = std::env::var("MULTITOOL_CALLBACK_URL") {
            if !url.is_empty() {
                let body = serde_json::json!({
                    "uuid": Uuid::new_v4().to_string(),
                    "type": "notification",
                    "label": "sixm-admin-server",
                    "text": "SixM Admin Control HTTP API verified: /api/admin/catalog (9 endpoints) + live WS AdminCommand dispatch for health, damage, clock, wanted, weapon, jump",
                });
                let _ = http.post(&url).json(&body).send().await;
            }
        }
    }

    drop(ws);
    running.shutdown();
}
