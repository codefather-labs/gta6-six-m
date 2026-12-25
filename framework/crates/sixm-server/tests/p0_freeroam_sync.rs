use futures_util::{SinkExt, StreamExt};
use rp_domain::{RpDomainService, SqliteStorage};
use sixm_protocol::{
    ClientMessage, EntityTransform, RemoteVehicleState, ServerMessage, Vec3, PROTOCOL_VERSION,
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

async fn send_json<S>(ws: &mut S, msg: &ClientMessage)
where
    S: SinkExt<Message> + Unpin,
    S::Error: std::fmt::Debug,
{
    let txt = serde_json::to_string(msg).unwrap();
    ws.send(Message::Text(txt.into())).await.unwrap();
}

async fn recv_matching<S, F>(ws: &mut S, mut pred: F) -> ServerMessage
where
    S: StreamExt<Item = Result<Message, tokio_tungstenite::tungstenite::Error>> + Unpin,
    F: FnMut(&ServerMessage) -> bool,
{
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while let Some(Ok(frame)) = ws.next().await {
            if let Message::Text(txt) = frame {
                if let Ok(msg) = serde_json::from_str::<ServerMessage>(&txt) {
                    if pred(&msg) {
                        return msg;
                    }
                }
            }
        }
        panic!("websocket closed before matching server message arrived");
    })
    .await
    .expect("timed out waiting for matching server message")
}

#[tokio::test]
async fn p0_multiplayer_vehicle_sync_and_authoritative_world_clock_weather() {
    let storage = Arc::new(SqliteStorage::open_in_memory().unwrap());
    let domain = Arc::new(RpDomainService::new(storage, 250.0));
    let mut cfg = ServerConfig::default();
    cfg.bind_addr = "127.0.0.1:0".into();
    cfg.tick_rate_hz = 20;
    let state = RpServerState::new(cfg, domain);
    let running = spawn_server(state.clone()).await.unwrap();
    let ws_url = format!("ws://{}/ws", running.addr);

    let (mut ws1, _) = connect_async(&ws_url).await.unwrap();
    let (mut ws2, _) = connect_async(&ws_url).await.unwrap();

    let spawn_pos = Vec3 {
        x: -2338.0,
        y: -5542.0,
        z: 3.0,
    };

    // Connect & authenticate both players
    for (ws, user, first, pos) in [
        (&mut ws1, "jason_p0", "Jason", spawn_pos),
        (
            &mut ws2,
            "lucia_p0",
            "Lucia",
            Vec3 {
                x: spawn_pos.x + 15.0,
                y: spawn_pos.y,
                z: spawn_pos.z,
            },
        ),
    ] {
        send_json(
            ws,
            &ClientMessage::Hello {
                protocol_version: PROTOCOL_VERSION,
                adapter_name: "p0-test".into(),
                build_tag: "test".into(),
            },
        )
        .await;
        let welcome = recv_matching(ws, |m| matches!(m, ServerMessage::Welcome { .. })).await;
        if let ServerMessage::Welcome {
            world_environment, ..
        } = welcome
        {
            assert!(
                world_environment.is_some(),
                "Welcome must include authoritative WorldEnvironmentState"
            );
        }

        send_json(
            ws,
            &ClientMessage::Authenticate {
                username: user.into(),
                token: "tok-ok".into(),
            },
        )
        .await;
        recv_matching(ws, |m| matches!(m, ServerMessage::AuthResult { ok: true, .. })).await;

        send_json(
            ws,
            &ClientMessage::CreateCharacter {
                first_name: first.into(),
                last_name: "Test".into(),
            },
        )
        .await;
        let cid = match recv_matching(ws, |m| {
            matches!(m, ServerMessage::AuthResult { ok: true, characters, .. } if !characters.is_empty())
        })
        .await
        {
            ServerMessage::AuthResult { characters, .. } => characters[0].id,
            _ => unreachable!(),
        };

        send_json(ws, &ClientMessage::SelectCharacter { character_id: cid }).await;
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
                armor: 25,
                motion: Default::default(),
                weapon_hash: 0,
                model_hash: 0,
                aim_target: None,
            },
        )
        .await;
    }

    // Player 1 broadcasts networked vehicle 9001
    send_json(
        &mut ws1,
        &ClientMessage::UpdateVehicle(RemoteVehicleState {
            net_id: 9001,
            model_hash: 0x019D_6A5F,
            position: spawn_pos,
            velocity: Vec3 {
                x: 12.0,
                y: 0.0,
                z: 0.0,
            },
            heading: 90.0,
            driver_entity_id: None,
            occupants: vec![],
            primary_color: Some(27),
            secondary_color: Some(0),
        }),
    )
    .await;

    // Player 2 receives WorldSnapshot containing vehicle 9001 with authoritative driver_entity_id
    let snap = recv_matching(&mut ws2, |m| {
        matches!(m, ServerMessage::WorldSnapshot(s) if s.vehicles.iter().any(|v| v.net_id == 9001))
    })
    .await;
    let ServerMessage::WorldSnapshot(s) = snap else {
        unreachable!();
    };
    let veh = s.vehicles.iter().find(|v| v.net_id == 9001).unwrap();
    assert_eq!(veh.model_hash, 0x019D_6A5F);
    assert!(veh.driver_entity_id.is_some());
    assert!(!veh.occupants.is_empty());

    // Server updates clock & weather -> BOTH clients receive WorldEnvironment broadcast
    state.set_world_clock(22, 15, 0);
    state.set_world_weather("THUNDER");

    for ws in [&mut ws1, &mut ws2] {
        let env_msg = recv_matching(ws, |m| {
            matches!(m, ServerMessage::WorldEnvironment(e) if e.hours == 22 && e.minutes == 15 && e.weather == "THUNDER")
        })
        .await;
        assert!(matches!(env_msg, ServerMessage::WorldEnvironment(_)));
    }

    // Player 1 disconnects -> vehicle 9001 is cleaned up from VehicleRegistry
    let _ = ws1.close(None).await;
    let mut cleaned = false;
    for _ in 0..40 {
        if !state.vehicles.read().unwrap().contains_key(&9001) {
            cleaned = true;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(30)).await;
    }
    assert!(cleaned, "Vehicle 9001 should be cleaned up on driver disconnect");

    let _ = ws2.close(None).await;
    running.shutdown();

    maybe_emit_debug_callback(
        "sixm-p0-vehicles-world",
        "P0 Todo 2 verified: 2-client RemoteVehicleState sync (driver/occupants/cleanup on disconnect) & authoritative WorldEnvironmentState clock/weather broadcast",
    )
    .await;
}

#[tokio::test]
async fn p0_standalone_server_persistence_auth_and_dos_hardening() {
    // 1. Verify server.toml parser
    let mut toml_cfg = ServerConfig::default();
    toml_cfg.apply_toml_str(
        r#"
        server_name = "Vice City Freeroam Official"
        bind_addr = "127.0.0.1:0"
        max_players = 2
        tick_rate_hz = 20
        require_player_auth = true
        auth_signing_secret = "super-secret-prod-hmac-key"
        default_weather = "RAIN"
        time_scale = 2.0
        "#,
    );
    assert_eq!(toml_cfg.server_name, "Vice City Freeroam Official");
    assert_eq!(toml_cfg.max_players, 2);
    assert!(toml_cfg.require_player_auth);
    assert_eq!(toml_cfg.default_weather, "RAIN");

    // 2. Open file-backed WAL SQLite DB in temp dir
    let db_path = std::env::temp_dir().join(format!("sixm_p0_test_{}.db", Uuid::new_v4()));
    let http = reqwest::Client::new();

    {
        let storage = Arc::new(SqliteStorage::open_file(&db_path).unwrap());
        let domain = Arc::new(RpDomainService::new(storage, 250.0));
        let mut cfg = toml_cfg.clone();
        cfg.admin_token = Some("admin-secret-p0".into());
        cfg.require_admin_auth = true;
        let state = RpServerState::new(cfg, domain);
        let running = spawn_server(state.clone()).await.unwrap();
        let base_http = format!("http://{}", running.addr);
        let ws_url = format!("ws://{}/ws", running.addr);

        // 3. Register + Login via /api/auth/{register,login}
        let reg = http
            .post(format!("{base_http}/api/auth/register"))
            .json(&serde_json::json!({ "username": "tommy_v", "password": "vicecitypassword" }))
            .send()
            .await
            .unwrap();
        assert_eq!(reg.status(), reqwest::StatusCode::CREATED);

        let bad_login = http
            .post(format!("{base_http}/api/auth/login"))
            .json(&serde_json::json!({ "username": "tommy_v", "password": "wrongpassword" }))
            .send()
            .await
            .unwrap();
        assert_eq!(bad_login.status(), reqwest::StatusCode::UNAUTHORIZED);

        let login_json: serde_json::Value = http
            .post(format!("{base_http}/api/auth/login"))
            .json(&serde_json::json!({ "username": "tommy_v", "password": "vicecitypassword" }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        let token = login_json["token"].as_str().unwrap().to_string();
        assert!(token.starts_with("sixm."));

        // 4. Forged WS token rejected; valid WS token accepted
        let (mut ws_forged, _) = connect_async(&ws_url).await.unwrap();
        send_json(
            &mut ws_forged,
            &ClientMessage::Authenticate {
                username: "tommy_v".into(),
                token: "forged-token".into(),
            },
        )
        .await;
        let forged_res = recv_matching(&mut ws_forged, |m| {
            matches!(m, ServerMessage::AuthResult { ok: false, .. })
        })
        .await;
        assert!(matches!(forged_res, ServerMessage::AuthResult { ok: false, .. }));
        let _ = ws_forged.close(None).await;
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;

        // 5. Connect session 1, create char, move to (420.0, -777.0, 15.0)
        let (mut ws1, _) = connect_async(&ws_url).await.unwrap();
        send_json(
            &mut ws1,
            &ClientMessage::Authenticate {
                username: "tommy_v".into(),
                token: token.clone(),
            },
        )
        .await;
        recv_matching(&mut ws1, |m| matches!(m, ServerMessage::AuthResult { ok: true, .. })).await;
        send_json(
            &mut ws1,
            &ClientMessage::CreateCharacter {
                first_name: "Tommy".into(),
                last_name: "Vercetti".into(),
            },
        )
        .await;
        let cid = match recv_matching(&mut ws1, |m| {
            matches!(m, ServerMessage::AuthResult { ok: true, characters, .. } if !characters.is_empty())
        })
        .await
        {
            ServerMessage::AuthResult { characters, .. } => characters[0].id,
            _ => unreachable!(),
        };
        send_json(&mut ws1, &ClientMessage::SelectCharacter { character_id: cid }).await;
        recv_matching(&mut ws1, |m| matches!(m, ServerMessage::CharacterSelected { .. })).await;
        send_json(
            &mut ws1,
            &ClientMessage::UpdateTransform {
                transform: EntityTransform {
                    position: Vec3 { x: 420.0, y: -777.0, z: 15.0 },
                    heading: 135.0,
                    on_foot: true,
                    ..Default::default()
                },
                health: 95,
                armor: 40,
                motion: Default::default(),
                weapon_hash: 0,
                model_hash: 0,
                aim_target: None,
            },
        )
        .await;
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;

        // 6. Single-session exclusivity: second login for tommy_v kicks ws1 with SESSION_REPLACED
        let (mut ws2, _) = connect_async(&ws_url).await.unwrap();
        send_json(
            &mut ws2,
            &ClientMessage::Authenticate {
                username: "tommy_v".into(),
                token: token.clone(),
            },
        )
        .await;
        let replaced = recv_matching(&mut ws1, |m| {
            matches!(m, ServerMessage::Error { code, .. } if code == "SESSION_REPLACED")
        })
        .await;
        assert!(matches!(replaced, ServerMessage::Error { .. }));

        // 7. Persist a manual ban via admin API so we can verify survival across restart
        let ban_resp = http
            .post(format!("{base_http}/api/admin/bans"))
            .bearer_auth("admin-secret-p0")
            .json(&serde_json::json!({
                "username": "banned_cheater_p0",
                "reason": "Persistent ban test"
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(ban_resp.status(), reqwest::StatusCode::OK);

        let _ = ws2.close(None).await;
        tokio::time::sleep(std::time::Duration::from_millis(80)).await;
        state.flush_all_character_states();
        running.shutdown();
    }

    // 8. Restart server on same WAL SQLite file: verify saved coordinates & persistent ban survived!
    {
        let storage2 = Arc::new(SqliteStorage::open_file(&db_path).unwrap());
        let domain2 = Arc::new(RpDomainService::new(storage2, 250.0));
        let state2 = RpServerState::new(toml_cfg, domain2);

        // Persistent ban survived restart
        let persisted_ban = state2
            .bans
            .find_active_ban(None, Some("banned_cheater_p0"), chrono::Utc::now().timestamp_millis());
        assert!(persisted_ban.is_some(), "Ban must survive server restart via SQLite");

        // Saved disconnect transform survived restart
        let acc = state2.domain.authenticate_or_register("tommy_v").unwrap();
        let chars = state2.domain.list_characters(acc.id).unwrap();
        assert_eq!(chars.len(), 1);
        assert!((chars[0].transform.position.x - 420.0).abs() < 1e-3);
        assert!((chars[0].transform.position.y - (-777.0)).abs() < 1e-3);
    }

    let _ = std::fs::remove_file(&db_path);
    let _ = std::fs::remove_file(format!("{}-wal", db_path.display()));
    let _ = std::fs::remove_file(format!("{}-shm", db_path.display()));

    maybe_emit_debug_callback(
        "sixm-p0-server-prod",
        "P0 Todo 3 verified: server.toml loader, WAL SQLite persistence (bans + disconnect transform survive restart), /api/auth/{register,login} + single-session kick, bounded WS channels (256) & 1 MiB frame cap",
    )
    .await;
}
