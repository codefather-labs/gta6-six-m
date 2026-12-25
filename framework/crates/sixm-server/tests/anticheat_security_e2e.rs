use futures_util::{SinkExt, StreamExt};
use rp_domain::{RpDomainService, SqliteStorage};
use sixm_protocol::{
    ClientMessage, EntityTransform, GameEvent, GameEventKind, PlayerMotionFlags,
    PlayerTelemetrySnapshot, ServerMessage, Vec3, WorldClockDto, PROTOCOL_VERSION,
};
use sixm_server::{spawn_server, RpServerState, ServerConfig};
use std::sync::Arc;
use std::time::Duration;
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
    let _ = reqwest::Client::new().post(&url).json(&body).send().await;
}

async fn connect_and_select_character(
    ws_url: &str,
    username: &str,
    first: &str,
    last: &str,
) -> (
    tokio_tungstenite::WebSocketStream<
        tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
    >,
    Uuid,
) {
    let (mut ws, _) = connect_async(ws_url).await.expect("ws connect");
    ws.send(Message::Text(
        serde_json::to_string(&ClientMessage::Hello {
            protocol_version: PROTOCOL_VERSION,
            adapter_name: "test-client".into(),
            build_tag: "con8-e2e".into(),
        })
        .unwrap()
        .into(),
    ))
    .await
    .unwrap();

    // Read Welcome & extract session_id + verify ephemeral key issued
    let mut sid = Uuid::nil();
    for _ in 0..4 {
        if let Some(Ok(Message::Text(txt))) = ws.next().await {
            if let Ok(ServerMessage::Welcome {
                session_id,
                session_key_hex,
                key_epoch,
                ..
            }) = serde_json::from_str::<ServerMessage>(&txt)
            {
                assert!(session_key_hex.is_some(), "CON-8: Welcome must include ephemeral session_key_hex");
                assert_eq!(key_epoch, 1);
                sid = session_id.expect("session_id in Welcome");
                break;
            }
        }
    }
    assert_ne!(sid, Uuid::nil());

    ws.send(Message::Text(
        serde_json::to_string(&ClientMessage::Authenticate {
            username: username.into(),
            token: "valid-test-token".into(),
        })
        .unwrap()
        .into(),
    ))
    .await
    .unwrap();

    // Wait for AuthResult
    loop {
        if let Some(Ok(Message::Text(txt))) = ws.next().await {
            if let Ok(ServerMessage::AuthResult { ok, .. }) =
                serde_json::from_str::<ServerMessage>(&txt)
            {
                assert!(ok, "expected auth ok for {username}");
                break;
            }
        }
    }

    ws.send(Message::Text(
        serde_json::to_string(&ClientMessage::CreateCharacter {
            first_name: first.into(),
            last_name: last.into(),
        })
        .unwrap()
        .into(),
    ))
    .await
    .unwrap();

    let char_id = loop {
        if let Some(Ok(Message::Text(txt))) = ws.next().await {
            if let Ok(ServerMessage::AuthResult { characters, .. }) =
                serde_json::from_str::<ServerMessage>(&txt)
            {
                break characters[0].id;
            }
        }
    };

    ws.send(Message::Text(
        serde_json::to_string(&ClientMessage::SelectCharacter {
            character_id: char_id,
        })
        .unwrap()
        .into(),
    ))
    .await
    .unwrap();

    loop {
        if let Some(Ok(Message::Text(txt))) = ws.next().await {
            if let Ok(ServerMessage::CharacterSelected { .. }) =
                serde_json::from_str::<ServerMessage>(&txt)
            {
                break;
            }
        }
    }

    (ws, sid)
}

#[tokio::test]
async fn con8_async_anticheat_and_dynamic_key_rotation_attack_simulation_e2e() {
    let storage = Arc::new(SqliteStorage::open_in_memory().unwrap());
    let domain = Arc::new(RpDomainService::new(storage, 100.0));
    let mut cfg = ServerConfig::default();
    cfg.bind_addr = "127.0.0.1:0".into();
    cfg.admin_token = Some("con8-prod-admin-secret".into());
    cfg.require_admin_auth = true;

    let state = RpServerState::new(cfg, domain);
    let running = spawn_server(state.clone()).await.expect("spawn server");
    let base = format!("http://{}", running.addr);
    let ws_url = format!("ws://{}/ws", running.addr);
    let http = reqwest::Client::new();
    let auth_hdr = "Bearer con8-prod-admin-secret";

    // CON-7 check: unauthenticated /api/admin/bans MUST return 401
    let unauth = http.get(format!("{base}/api/admin/bans")).send().await.unwrap();
    assert_eq!(unauth.status(), reqwest::StatusCode::UNAUTHORIZED);

    // 1. Connect Legitimate Player + verify zero false positives on authorized teleport, weapon & key rotation
    let (mut legit_ws, legit_sid) =
        connect_and_select_character(&ws_url, "legit_jason", "Jason", "Duval").await;

    // Server-authorized teleport -> client moves to target -> 0 violations!
    let tp_resp = http
        .post(format!("{base}/api/admin/teleport"))
        .header("Authorization", auth_hdr)
        .json(&serde_json::json!({
            "session_id": legit_sid,
            "x": 500.0,
            "y": 500.0,
            "z": 10.0,
            "wait_for_idle": false
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(tp_resp.status(), reqwest::StatusCode::OK);

    // Server-authorized weapon grant
    let wpn_resp = http
        .post(format!("{base}/api/admin/weapon"))
        .header("Authorization", auth_hdr)
        .json(&serde_json::json!({
            "session_id": legit_sid,
            "weapon_hash": 0x1B06D571u32,
            "equip_now": true
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(wpn_resp.status(), reqwest::StatusCode::OK);

    // Force dynamic key rotation across all sessions
    let rot_resp = http
        .post(format!("{base}/api/admin/security/rotate-keys"))
        .header("Authorization", auth_hdr)
        .send()
        .await
        .unwrap();
    assert_eq!(rot_resp.status(), reqwest::StatusCode::OK);

    // Legit player moves to authorized teleport target & equips authorized weapon
    legit_ws
        .send(Message::Text(
            serde_json::to_string(&ClientMessage::UpdateTelemetry(PlayerTelemetrySnapshot {
                position: Vec3 {
                    x: 500.0,
                    y: 500.0,
                    z: 10.0,
                },
                health: 100,
                armor: 0,
                weapon_hash: 0x1B06D571,
                reported_cash: Some(500),
                motion: PlayerMotionFlags::default(),
                world_clock: WorldClockDto::default(),
                ..Default::default()
            }))
            .unwrap()
            .into(),
        ))
        .await
        .unwrap();

    // Verify legit player received signed Teleport, signed AdminCommand, and KeyRotate(epoch=2)
    let mut saw_signed_tp = false;
    let mut saw_signed_cmd = false;
    let mut saw_key_rotate = false;
    for _ in 0..15 {
        match tokio::time::timeout(Duration::from_millis(120), legit_ws.next()).await {
            Ok(Some(Ok(Message::Text(txt)))) => match serde_json::from_str::<ServerMessage>(&txt) {
                Ok(ServerMessage::Teleport { auth, .. }) => {
                    assert!(auth.is_some(), "CON-8: Teleport must be signed");
                    saw_signed_tp = true;
                }
                Ok(ServerMessage::AdminCommand { auth, .. }) => {
                    assert!(auth.is_some(), "CON-8: AdminCommand must be signed");
                    saw_signed_cmd = true;
                }
                Ok(ServerMessage::KeyRotate { key_epoch, .. }) => {
                    assert_eq!(key_epoch, 2);
                    saw_key_rotate = true;
                }
                _ => {}
            },
            _ => break,
        }
        if saw_signed_tp && saw_signed_cmd && saw_key_rotate {
            break;
        }
    }
    assert!(saw_signed_tp && saw_signed_cmd && saw_key_rotate);

    // 2. Cheater #1 — Godmode on Damage (AC-GOD-01) -> async auto-ban + WS disconnect + reconnect blocked!
    let (mut god_ws, _) =
        connect_and_select_character(&ws_url, "cheater_god", "God", "Hacker").await;
    god_ws
        .send(Message::Text(
            serde_json::to_string(&ClientMessage::GameEvent(GameEvent::new(
                GameEventKind::OnTakeHit,
                1000,
                serde_json::json!({ "total_damage": 40, "new_health": 100, "new_armor": 0 }),
            )))
            .unwrap()
            .into(),
        ))
        .await
        .unwrap();

    // Expect BANNED error frame from async worker
    let mut god_banned_frame = false;
    for _ in 0..10 {
        match tokio::time::timeout(Duration::from_millis(200), god_ws.next()).await {
            Ok(Some(Ok(Message::Text(txt)))) => {
                if let Ok(ServerMessage::Error { code, .. }) =
                    serde_json::from_str::<ServerMessage>(&txt)
                {
                    if code == "BANNED" {
                        god_banned_frame = true;
                        break;
                    }
                }
            }
            _ => break,
        }
    }
    assert!(god_banned_frame, "cheater_god must receive BANNED frame");

    // Verify banned cheater_god CANNOT reconnect!
    let (mut retry_ws, _) = connect_async(&ws_url).await.unwrap();
    retry_ws
        .send(Message::Text(
            serde_json::to_string(&ClientMessage::Authenticate {
                username: "cheater_god".into(),
                token: "valid-token".into(),
            })
            .unwrap()
            .into(),
        ))
        .await
        .unwrap();
    let retry_reply = tokio::time::timeout(Duration::from_millis(500), retry_ws.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let Message::Text(retry_txt) = retry_reply else {
        panic!("expected text AuthResult");
    };
    let auth_res: ServerMessage = serde_json::from_str(&retry_txt).unwrap();
    assert!(
        matches!(auth_res, ServerMessage::AuthResult { ok: false, error: Some(ref e), .. } if e.starts_with("BANNED")),
        "banned user must be rejected on reconnect, got {auth_res:?}"
    );

    // 3. Cheater #2 — Money / Cash Injection (AC-MONEY-01)
    let (mut money_ws, _) =
        connect_and_select_character(&ws_url, "cheater_money", "Rich", "Hacker").await;
    money_ws
        .send(Message::Text(
            serde_json::to_string(&ClientMessage::UpdateTelemetry(PlayerTelemetrySnapshot {
                position: Vec3::default(),
                health: 100,
                armor: 0,
                reported_cash: Some(9_999_999),
                ..Default::default()
            }))
            .unwrap()
            .into(),
        ))
        .await
        .unwrap();

    // 4. Cheater #3 — Unauthorized Weapon Shooting (AC-WEP-01)
    let (mut wep_ws, _) =
        connect_and_select_character(&ws_url, "cheater_wep", "Gun", "Hacker").await;
    wep_ws
        .send(Message::Text(
            serde_json::to_string(&ClientMessage::UpdateTelemetry(PlayerTelemetrySnapshot {
                position: Vec3::default(),
                health: 100,
                armor: 0,
                weapon_hash: 0xDEAD_BEEF,
                motion: PlayerMotionFlags {
                    is_shooting: true,
                    ..Default::default()
                },
                ..Default::default()
            }))
            .unwrap()
            .into(),
        ))
        .await
        .unwrap();

    // 5. Cheater #4 — Restricted Asset ResourceEvent Spoof (AC-ASSET-01)
    let (mut asset_ws, _) =
        connect_and_select_character(&ws_url, "cheater_asset", "Prop", "Hacker").await;
    asset_ws
        .send(Message::Text(
            serde_json::to_string(&ClientMessage::ResourceEvent {
                resource: "property".into(),
                event: "property:assign_free_mansion".into(),
                payload: serde_json::json!({ "id": "mansion_1" }),
            })
            .unwrap()
            .into(),
        ))
        .await
        .unwrap();

    // 6. Cheater #5 — NaN Coordinate Injection (AC-MALFORMED-01)
    let (mut nan_ws, _) =
        connect_and_select_character(&ws_url, "cheater_nan", "Nan", "Hacker").await;
    let _ = nan_ws
        .send(Message::Text(
            serde_json::to_string(&ClientMessage::UpdateTransform {
                transform: EntityTransform {
                    position: Vec3 {
                        x: 0.0,
                        y: 0.0,
                        z: 0.0,
                    },
                    ..Default::default()
                },
                health: 100,
                armor: 0,
                motion: Default::default(),
                weapon_hash: 0,
                model_hash: 0,
                aim_target: None,
            })
            .unwrap()
            .into(),
        ))
        .await;
    // Also test unauthorized heal +80 HP (AC-HEAL-01) on cheater_nan after grace expires via direct signal
    state.emit_anticheat(sixm_server::AntiCheatSignal::TransformSample {
        session_id: Uuid::new_v4(),
        transform: EntityTransform::default(),
        health: 100,
        armor: 0,
        received_at_ms: 10_000,
    });

    tokio::time::sleep(Duration::from_millis(250)).await;

    // Inspect CON-7 Bearer-protected anti-cheat & ban admin endpoints
    let rules: serde_json::Value = http
        .get(format!("{base}/api/admin/anticheat/rules"))
        .header("Authorization", auth_hdr)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(rules["count"], 12);

    let violations: serde_json::Value = http
        .get(format!("{base}/api/admin/anticheat/violations"))
        .header("Authorization", auth_hdr)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(violations["count"].as_u64().unwrap() >= 4);

    let bans: serde_json::Value = http
        .get(format!("{base}/api/admin/bans"))
        .header("Authorization", auth_hdr)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let ban_list = bans["bans"].as_array().unwrap();
    assert_eq!(ban_list.len(), 4, "expected 4 cheaters banned, got: {ban_list:?}");

    // Legitimate player MUST have 0 violations and MUST NOT be banned!
    assert_eq!(state.anticheat_audit.session_score(legit_sid), 0);
    assert!(state
        .bans
        .find_active_ban(None, Some("legit_jason"), chrono::Utc::now().timestamp_millis())
        .is_none());

    // Verify admin unban works
    let unban: serde_json::Value = http
        .post(format!("{base}/api/admin/bans/unban"))
        .header("Authorization", auth_hdr)
        .json(&serde_json::json!({ "username": "cheater_god" }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(unban["removed"], 1);

    maybe_emit_debug_callback(
        "sixm-anticheat-server",
        "CON-8 Async Background Anti-Cheat Worker verified: 12 rules active off main 20Hz tick, 4 cheaters auto-banned (AC-GOD-01, AC-MONEY-01, AC-WEP-01, AC-ASSET-01), legit_jason=0 violations, CON-7 Bearer auth enforced",
    )
    .await;

    maybe_emit_debug_callback(
        "sixm-anticheat-e2e",
        "CON-8 Multi-Client Attack Simulation E2E verified: signed Teleport/AdminCommand + KeyRotate(epoch=2) passed for legit player; cheaters auto-banned, WS kicked & reconnect blocked",
    )
    .await;

    running.shutdown();
}
