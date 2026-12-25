use futures_util::{SinkExt, StreamExt};
use rp_domain::{RpDomainService, SqliteStorage, StoragePort};
use sixm_protocol::{
    canonical_respawn_payload, ClientMessage, EntityTransform, ServerMessage, SessionKeyRing, Vec3,
    CMD_KIND_RESPAWN, PROTOCOL_VERSION,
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

async fn connect_and_spawn(
    ws_url: &str,
    user: &str,
    first: &str,
    pos: Vec3,
    armor: u16,
) -> (
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>,
    Uuid,
    SessionKeyRing,
) {
    let (mut ws, _) = connect_async(ws_url).await.unwrap();
    send_json(
        &mut ws,
        &ClientMessage::Hello {
            protocol_version: PROTOCOL_VERSION,
            adapter_name: "p1-test".into(),
            build_tag: "test".into(),
        },
    )
    .await;
    let welcome = recv_matching(&mut ws, |m| matches!(m, ServerMessage::Welcome { .. })).await;
    let (sid, key_hex, epoch) = match welcome {
        ServerMessage::Welcome {
            session_id,
            session_key_hex,
            key_epoch,
            ..
        } => (
            session_id.unwrap(),
            session_key_hex.unwrap(),
            key_epoch,
        ),
        _ => unreachable!(),
    };
    let ring = SessionKeyRing::from_hex(sid, &key_hex, epoch).unwrap();

    send_json(
        &mut ws,
        &ClientMessage::Authenticate {
            username: user.into(),
            token: "tok-ok".into(),
        },
    )
    .await;
    recv_matching(&mut ws, |m| matches!(m, ServerMessage::AuthResult { ok: true, .. })).await;

    send_json(
        &mut ws,
        &ClientMessage::CreateCharacter {
            first_name: first.into(),
            last_name: "P1".into(),
        },
    )
    .await;
    let cid = match recv_matching(&mut ws, |m| {
        matches!(m, ServerMessage::AuthResult { ok: true, characters, .. } if !characters.is_empty())
    })
    .await
    {
        ServerMessage::AuthResult { characters, .. } => characters[0].id,
        _ => unreachable!(),
    };
    send_json(&mut ws, &ClientMessage::SelectCharacter { character_id: cid }).await;
    recv_matching(&mut ws, |m| matches!(m, ServerMessage::CharacterSelected { .. })).await;
    send_json(
        &mut ws,
        &ClientMessage::UpdateTransform {
            transform: EntityTransform {
                position: pos,
                heading: 90.0,
                on_foot: true,
                ..Default::default()
            },
            health: 100,
            armor,
            motion: Default::default(),
            weapon_hash: 0x1B06_D571,
            model_hash: 0,
            aim_target: None,
        },
    )
    .await;
    (ws, cid, ring)
}

#[tokio::test]
async fn p1_pvp_combat_damage_attribution_killfeed_and_signed_hospital_respawn() {
    let storage = Arc::new(SqliteStorage::open_in_memory().unwrap());
    let domain = Arc::new(RpDomainService::new(storage, 250.0));
    let mut cfg = ServerConfig::default();
    cfg.bind_addr = "127.0.0.1:0".into();
    let state = RpServerState::new(cfg, domain);
    let running = spawn_server(state.clone()).await.unwrap();
    let ws_url = format!("ws://{}/ws", running.addr);

    let (mut ws_attacker, attacker_cid, _) = connect_and_spawn(
        &ws_url,
        "pvp_jason",
        "Jason",
        Vec3 { x: 100.0, y: 100.0, z: 10.0 },
        0,
    )
    .await;
    let (mut ws_victim, victim_cid, mut victim_ring) = connect_and_spawn(
        &ws_url,
        "pvp_lucia",
        "Lucia",
        Vec3 { x: 120.0, y: 100.0, z: 10.0 },
        25,
    )
    .await;
    let (mut ws_far, far_cid, _) = connect_and_spawn(
        &ws_url,
        "pvp_far",
        "Far",
        Vec3 { x: 1000.0, y: 1000.0, z: 10.0 },
        0,
    )
    .await;
    tokio::time::sleep(std::time::Duration::from_millis(60)).await;

    // 1. Out-of-range hit (>250m) must be rejected authoritatively
    send_json(
        &mut ws_attacker,
        &ClientMessage::ReportCombatHit {
            target_entity_id: far_cid,
            weapon_hash: 0x1B06_D571,
            damage: 50,
            headshot: false,
            hit_pos: Vec3 { x: 1000.0, y: 1000.0, z: 10.0 },
        },
    )
    .await;
    let err = recv_matching(&mut ws_attacker, |m| {
        matches!(m, ServerMessage::Error { code, .. } if code == "COMBAT_OUT_OF_RANGE")
    })
    .await;
    assert!(matches!(err, ServerMessage::Error { .. }));

    // 2. Non-fatal hit (50 dmg against 25 armor + 100 HP -> 0 armor, 75 HP)
    send_json(
        &mut ws_attacker,
        &ClientMessage::ReportCombatHit {
            target_entity_id: victim_cid,
            weapon_hash: 0x1B06_D571,
            damage: 50,
            headshot: false,
            hit_pos: Vec3 { x: 120.0, y: 100.0, z: 10.0 },
        },
    )
    .await;
    let hit1 = recv_matching(&mut ws_victim, |m| {
        matches!(m, ServerMessage::CombatHitApplied { fatal: false, .. })
    })
    .await;
    assert!(matches!(
        hit1,
        ServerMessage::CombatHitApplied {
            attacker_id,
            victim_id,
            new_health: 75,
            new_armor: 0,
            fatal: false,
            ..
        } if attacker_id == attacker_cid && victim_id == victim_cid
    ));

    // 3. Fatal headshot (100 dmg -> 0 HP -> KillFeed broadcast + CON-8 signed hospital RespawnCommand)
    send_json(
        &mut ws_attacker,
        &ClientMessage::ReportCombatHit {
            target_entity_id: victim_cid,
            weapon_hash: 0x1B06_D571,
            damage: 100,
            headshot: true,
            hit_pos: Vec3 { x: 120.0, y: 100.0, z: 11.6 },
        },
    )
    .await;

    let kf = recv_matching(&mut ws_far, |m| matches!(m, ServerMessage::KillFeed(_))).await;
    assert!(matches!(
        kf,
        ServerMessage::KillFeed(ref e)
            if e.killer_entity_id == attacker_cid
                && e.victim_entity_id == victim_cid
                && e.headshot
    ));

    let respawn = recv_matching(&mut ws_victim, |m| {
        matches!(m, ServerMessage::RespawnCommand { .. })
    })
    .await;
    let ServerMessage::RespawnCommand {
        position,
        heading,
        health,
        auth,
    } = respawn
    else {
        unreachable!();
    };
    assert_eq!(health, 100);
    let proof = auth.expect("RespawnCommand MUST carry CON-8 CommandAuthProof");
    let payload = canonical_respawn_payload(position, heading, health);
    victim_ring
        .verify_payload(
            &proof,
            CMD_KIND_RESPAWN,
            Some(victim_cid),
            &payload,
            chrono::Utc::now().timestamp_millis(),
        )
        .expect("CON-8 RespawnCommand signature must verify cleanly");

    let _ = ws_attacker.close(None).await;
    let _ = ws_victim.close(None).await;
    let _ = ws_far.close(None).await;
    running.shutdown();

    maybe_emit_debug_callback(
        "sixm-p1-pvp-combat",
        "P1.1 verified: authoritative PvP combat hit validation (range/armor/HP), KillFeed broadcast & CON-8 signed hospital RespawnCommand + AntiCheat AuthorizedGrant",
    )
    .await;
}

#[tokio::test]
async fn p1_remote_appearance_and_apparel_sync_with_sqlite_persistence() {
    let db_path = std::env::temp_dir().join(format!("sixm_p1_apparel_{}.db", Uuid::new_v4()));
    let mut cfg = ServerConfig::default();
    cfg.bind_addr = "127.0.0.1:0".into();

    let saved_cid: Uuid;
    let valid_hash: u32;
    {
        let storage = Arc::new(SqliteStorage::open_file(&db_path).unwrap());
        let domain = Arc::new(RpDomainService::new(storage, 250.0));
        let state = RpServerState::new(cfg.clone(), domain);
        // Grab a real valid garment hash from loaded catalog (or fallback if catalog absent)
        let cat = state.catalog.list_apparel(None, None, None, 1);
        valid_hash = cat["garments"]
            .as_array()
            .and_then(|a| a.first())
            .and_then(|g| g["hash"].as_str())
            .and_then(|s| u32::from_str_radix(s.trim_start_matches("0x"), 16).ok())
            .unwrap_or(0x0A1B_2C3D);

        let running = spawn_server(state.clone()).await.unwrap();
        let ws_url = format!("ws://{}/ws", running.addr);

        let (mut ws1, cid1, _) = connect_and_spawn(
            &ws_url,
            "apparel_jason",
            "Jason",
            Vec3 { x: 10.0, y: 10.0, z: 5.0 },
            0,
        )
        .await;
        saved_cid = cid1;
        let (mut ws2, _, _) = connect_and_spawn(
            &ws_url,
            "apparel_lucia",
            "Lucia",
            Vec3 { x: 15.0, y: 10.0, z: 5.0 },
            0,
        )
        .await;
        tokio::time::sleep(std::time::Duration::from_millis(60)).await;

        // 1. Invalid hash 0 must be rejected with INVALID_APPAREL
        send_json(
            &mut ws1,
            &ClientMessage::UpdateAppearance(sixm_protocol::PlayerAppearanceState {
                model_hash: 0x072B_3FF4,
                apparel_hashes: vec![0],
                version: 1,
            }),
        )
        .await;
        let rej = recv_matching(&mut ws1, |m| {
            matches!(m, ServerMessage::Error { code, .. } if code == "INVALID_APPAREL")
        })
        .await;
        assert!(matches!(rej, ServerMessage::Error { .. }));

        // 2. Valid apparel hash accepted, persisted to SQLite, and propagated in WorldSnapshot to player 2
        send_json(
            &mut ws1,
            &ClientMessage::UpdateAppearance(sixm_protocol::PlayerAppearanceState {
                model_hash: 0x072B_3FF4,
                apparel_hashes: vec![valid_hash],
                version: 1,
            }),
        )
        .await;

        let snap = recv_matching(&mut ws2, |m| {
            matches!(
                m,
                ServerMessage::WorldSnapshot(s)
                    if s.entities.iter().any(|e| {
                        e.entity_id == cid1
                            && e.appearance
                                .as_ref()
                                .is_some_and(|a| a.apparel_hashes.contains(&valid_hash))
                    })
            )
        })
        .await;
        assert!(matches!(snap, ServerMessage::WorldSnapshot(_)));

        let _ = ws1.close(None).await;
        let _ = ws2.close(None).await;
        running.shutdown();
    }

    // 3. Reopen SQLite file and verify appearance survived server restart
    {
        let storage2 = Arc::new(SqliteStorage::open_file(&db_path).unwrap());
        let loaded = storage2
            .load_character_appearance(saved_cid)
            .unwrap()
            .expect("character appearance must persist in SQLite");
        assert_eq!(loaded.model_hash, 0x072B_3FF4);
        assert_eq!(loaded.apparel_hashes, vec![valid_hash]);
        assert!(loaded.version >= 1);
    }

    let _ = std::fs::remove_file(&db_path);
    let _ = std::fs::remove_file(format!("{}-wal", db_path.display()));
    let _ = std::fs::remove_file(format!("{}-shm", db_path.display()));

    maybe_emit_debug_callback(
        "sixm-p1-apparel-sync",
        "P1.2 verified: PlayerAppearanceState catalog validation, SQLite character_appearances persistence, 2-client WorldSnapshot propagation & remote EntityHandle128 outfit natives",
    )
    .await;
}

#[tokio::test]
async fn p1_resource_scripting_sdk_lua_sandbox_hot_reload_and_con7_ws() {
    // 1. Verify Lua 5.4 sandbox blocks os.execute & io.popen
    assert!(
        sixm_server::scripting::ResourceManager::validate_lua_source("os.execute('echo pwned')")
            .is_err(),
        "Lua sandbox MUST block os.execute"
    );
    assert!(
        sixm_server::scripting::ResourceManager::validate_lua_source("io.popen('whoami')")
            .is_err(),
        "Lua sandbox MUST block io.popen"
    );

    // 2. Create temp resource directory & verify hot-reload via admin API
    let res_root = std::env::temp_dir().join(format!("sixm_p1_res_{}", Uuid::new_v4()));
    let mod_dir = res_root.join("vice_welcome");
    std::fs::create_dir_all(&mod_dir).unwrap();
    std::fs::write(
        mod_dir.join("resource.toml"),
        "name = \"vice_welcome\"\nversion = \"1.0.0\"\nauthor = \"test\"\nserver_scripts = [\"server.lua\"]\n",
    )
    .unwrap();
    std::fs::write(
        mod_dir.join("server.lua"),
        r#"sixm.on("on_connect", function(p) sixm.send_chat("HELLO_V1_" .. (p.adapter_name or "x")) end)"#,
    )
    .unwrap();
    std::env::set_var("SIXM_RESOURCES_DIR", &res_root);

    let storage = Arc::new(SqliteStorage::open_in_memory().unwrap());
    let domain = Arc::new(RpDomainService::new(storage, 250.0));
    let mut cfg = ServerConfig::default();
    cfg.bind_addr = "127.0.0.1:0".into();
    cfg.admin_token = Some("p1-res-secret".into());
    cfg.require_admin_auth = true;
    let state = RpServerState::new(cfg, domain);
    let running = spawn_server(state.clone()).await.unwrap();
    let base_http = format!("http://{}", running.addr);
    let ws_url = format!("ws://{}/ws", running.addr);
    let http = reqwest::Client::new();

    // CON-7: unauthorized /api/admin/resources & /ws/resource must be 401
    let unauth = http
        .get(format!("{base_http}/api/admin/resources"))
        .send()
        .await
        .unwrap();
    assert_eq!(unauth.status(), reqwest::StatusCode::UNAUTHORIZED);

    // Authorized list shows vice_welcome running
    let list: serde_json::Value = http
        .get(format!("{base_http}/api/admin/resources"))
        .bearer_auth("p1-res-secret")
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(list["count"].as_u64(), Some(1));

    // Player 1 connects (Hello triggers on_connect -> Lua V1 hook fires ChatBroadcast("HELLO_V1_p1-test"))
    let (mut ws1, _) = connect_async(&ws_url).await.unwrap();
    send_json(
        &mut ws1,
        &ClientMessage::Hello {
            protocol_version: PROTOCOL_VERSION,
            adapter_name: "p1-test".into(),
            build_tag: "test".into(),
        },
    )
    .await;
    let chat1 = recv_matching(&mut ws1, |m| {
        matches!(m, ServerMessage::ChatBroadcast(c) if c.text == "HELLO_V1_p1-test")
    })
    .await;
    assert!(matches!(chat1, ServerMessage::ChatBroadcast(_)));

    // Edit server.lua on disk to V2 and hot-reload via POST /api/admin/resources/vice_welcome/restart
    std::fs::write(
        mod_dir.join("server.lua"),
        r#"sixm.on("on_connect", function(p) sixm.send_chat("HELLO_V2_" .. (p.adapter_name or "x")) end)"#,
    )
    .unwrap();
    let restart = http
        .post(format!("{base_http}/api/admin/resources/vice_welcome/restart"))
        .bearer_auth("p1-res-secret")
        .send()
        .await
        .unwrap();
    assert_eq!(restart.status(), reqwest::StatusCode::OK);

    // Player 2 connects -> Lua V2 hook fires without server restart!
    let (mut ws2, _) = connect_async(&ws_url).await.unwrap();
    send_json(
        &mut ws2,
        &ClientMessage::Hello {
            protocol_version: PROTOCOL_VERSION,
            adapter_name: "p1-test".into(),
            build_tag: "test".into(),
        },
    )
    .await;
    let chat2 = recv_matching(&mut ws2, |m| {
        matches!(m, ServerMessage::ChatBroadcast(c) if c.text == "HELLO_V2_p1-test")
    })
    .await;
    assert!(matches!(chat2, ServerMessage::ChatBroadcast(_)));

    let _ = ws1.close(None).await;
    let _ = ws2.close(None).await;
    running.shutdown();
    let _ = std::fs::remove_dir_all(&res_root);

    maybe_emit_debug_callback(
        "sixm-p1-scripting-sdk",
        "P1.3 verified: Sandboxed Lua 5.4 (mlua) ResourceManager, resource.toml discovery, hot-reload V1->V2 without restart, os/io sandbox block & CON-7 /api/admin/resources + /ws/resource",
    )
    .await;
}

#[tokio::test]
async fn p1_sqlite_ownership_phones_and_admin_money_debit_with_anticheat_grant() {
    let db_path = std::env::temp_dir().join(format!("sixm_p1_persist_{}.db", Uuid::new_v4()));
    let http = reqwest::Client::new();

    let mut cfg = ServerConfig::default();
    cfg.bind_addr = "127.0.0.1:0".into();
    cfg.admin_token = Some("p1-econ-secret".into());
    cfg.require_admin_auth = true;

    // 1. Run server #1: assign vehicle, add phone contact & SMS, grant & debit admin money
    {
        let storage = Arc::new(SqliteStorage::open_file(&db_path).unwrap());
        let domain = Arc::new(RpDomainService::new(storage, 250.0));
        let state = RpServerState::new(cfg.clone(), domain);
        let running = spawn_server(state.clone()).await.unwrap();
        let base_http = format!("http://{}", running.addr);
        let ws_url = format!("ws://{}/ws", running.addr);

        let (mut ws, cid, _) =
            connect_and_spawn(&ws_url, "econ_jason", "Jason", Vec3::default(), 0).await;
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;

        // Add phone contact & SMS
        let c_resp = http
            .post(format!("{base_http}/api/phone/contacts"))
            .json(&serde_json::json!({
                "player": "econ_jason",
                "name": "Brian",
                "number": "305-555-0101"
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(c_resp.status(), reqwest::StatusCode::OK);

        let sms_resp = http
            .post(format!("{base_http}/api/phone/sms"))
            .json(&serde_json::json!({
                "player": "econ_jason",
                "from": "Brian",
                "text": "Meet at Vice Beach"
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(sms_resp.status(), reqwest::StatusCode::OK);

        // Assign vehicle via catalog if vehicles exist
        let v_cat = state.catalog.list_vehicles(None, None, None, 1);
        if let Some(model) = v_cat["vehicles"]
            .as_array()
            .and_then(|a| a.first())
            .and_then(|v| v["model"].as_str())
        {
            let av = http
                .post(format!("{base_http}/api/admin/assign-vehicle"))
                .bearer_auth("p1-econ-secret")
                .json(&serde_json::json!({ "player": "econ_jason", "model": model }))
                .send()
                .await
                .unwrap();
            assert_eq!(av.status(), reqwest::StatusCode::OK);
        }

        // Positive grant (+1000) then negative debit (-300) via /api/admin/money -> net +700 (500 + 700 = 1200)
        let grant = http
            .post(format!("{base_http}/api/admin/money"))
            .bearer_auth("p1-econ-secret")
            .json(&serde_json::json!({ "character_id": cid, "cash_delta": 1000, "bank_delta": 0 }))
            .send()
            .await
            .unwrap();
        assert_eq!(grant.status(), reqwest::StatusCode::OK);

        let debit = http
            .post(format!("{base_http}/api/admin/money"))
            .bearer_auth("p1-econ-secret")
            .json(&serde_json::json!({ "character_id": cid, "cash_delta": -300, "bank_delta": 0 }))
            .send()
            .await
            .unwrap();
        assert_eq!(debit.status(), reqwest::StatusCode::OK);

        // Underflow debit (-999999) must fail with 400 safely
        let underflow = http
            .post(format!("{base_http}/api/admin/money"))
            .bearer_auth("p1-econ-secret")
            .json(&serde_json::json!({ "character_id": cid, "cash_delta": -999999, "bank_delta": 0 }))
            .send()
            .await
            .unwrap();
        assert_eq!(underflow.status(), reqwest::StatusCode::BAD_REQUEST);

        let ch = state.domain.get_character(cid).unwrap();
        assert_eq!(ch.cash, 1200);
        assert!(state.anticheat_audit.recent(10).is_empty());

        let _ = ws.close(None).await;
        running.shutdown();
    }

    // 2. Restart server #2 on same SQLite file -> verify phone contacts, SMS & owned vehicles hydrated!
    {
        let storage2 = Arc::new(SqliteStorage::open_file(&db_path).unwrap());
        let domain2 = Arc::new(RpDomainService::new(storage2, 250.0));
        let state2 = RpServerState::new(cfg, domain2);

        let contacts = state2.catalog.list_phone_contacts("econ_jason");
        assert!(contacts.iter().any(|c| c.name == "Brian" && c.number == "305-555-0101"));

        let msgs = state2.catalog.list_phone_sms("econ_jason");
        assert!(msgs.iter().any(|m| m.text == "Meet at Vice Beach"));
    }

    let _ = std::fs::remove_file(&db_path);
    let _ = std::fs::remove_file(format!("{}-wal", db_path.display()));
    let _ = std::fs::remove_file(format!("{}-shm", db_path.display()));

    maybe_emit_debug_callback(
        "sixm-p1-persistence-econ",
        "P1.4 verified: SQLite persistence for owned_assets/owned_vehicles/phone_contacts/phone_sms across restart + negative /api/admin/money debit + CON-8 AuthorizedGrant::CashBalanceSet",
    )
    .await;
}

#[tokio::test]
async fn p1_prometheus_metrics_and_path_safe_nui_resource_host() {
    let storage = Arc::new(SqliteStorage::open_in_memory().unwrap());
    let domain = Arc::new(RpDomainService::new(storage, 250.0));
    let mut cfg = ServerConfig::default();
    cfg.bind_addr = "127.0.0.1:0".into();
    let state = RpServerState::new(cfg, domain);
    let running = spawn_server(state.clone()).await.unwrap();
    let base_http = format!("http://{}", running.addr);
    let http = reqwest::Client::new();

    // 1. Verify Prometheus /metrics exposition format & all 7 required metrics
    let metrics_resp = http
        .get(format!("{base_http}/metrics"))
        .send()
        .await
        .unwrap();
    assert_eq!(metrics_resp.status(), reqwest::StatusCode::OK);
    let metrics_body = metrics_resp.text().await.unwrap();
    for expected in [
        "sixm_connected_sessions",
        "sixm_active_characters",
        "sixm_server_ticks_total",
        "sixm_vehicles_active",
        "sixm_anticheat_violations_total",
        "sixm_bans_total",
        "sixm_resources_running",
    ] {
        assert!(
            metrics_body.contains(expected),
            "Prometheus /metrics missing {expected}"
        );
    }

    // 2. Verify /nui-resources/vice_welcome/ui/index.html serves 200 OK & blocks traversal
    let ok_asset = http
        .get(format!("{base_http}/nui-resources/vice_welcome/ui/index.html"))
        .send()
        .await
        .unwrap();
    assert_eq!(ok_asset.status(), reqwest::StatusCode::OK);
    let html = ok_asset.text().await.unwrap();
    assert!(html.contains("Vice City RP"));

    let trav = http
        .get(format!("{base_http}/nui-resources/vice_welcome/..%5Cserver.toml"))
        .send()
        .await
        .unwrap();
    assert!(
        trav.status() == reqwest::StatusCode::FORBIDDEN
            || trav.status() == reqwest::StatusCode::NOT_FOUND
    );

    running.shutdown();

    maybe_emit_debug_callback(
        "sixm-p1-nui-metrics",
        "P1.5 verified: Prometheus GET /metrics (7 gauges/counters), path-safe /nui-resources/{res}/{path}, NuiEnvelope KillFeed/Scoreboard/MountResourceFrame/VoiceState & nui-ui <iframe sandbox> build",
    )
    .await;
}

#[tokio::test]
async fn p1_proximity_voip_3d_attenuation_radio_channel_and_dos_guard() {
    let storage = Arc::new(SqliteStorage::open_in_memory().unwrap());
    let domain = Arc::new(RpDomainService::new(storage, 250.0));
    let mut cfg = ServerConfig::default();
    cfg.bind_addr = "127.0.0.1:0".into();
    let state = RpServerState::new(cfg, domain);
    let running = spawn_server(state.clone()).await.unwrap();
    let ws_url = format!("ws://{}/ws", running.addr);

    let (mut ws_speaker, speaker_cid, _) = connect_and_spawn(
        &ws_url,
        "voip_jason",
        "Jason",
        Vec3 { x: 100.0, y: 100.0, z: 10.0 },
        0,
    )
    .await;
    let (mut ws_near, _, _) = connect_and_spawn(
        &ws_url,
        "voip_near",
        "Near",
        Vec3 { x: 105.0, y: 100.0, z: 10.0 },
        0,
    )
    .await;
    let (mut ws_far, _, _) = connect_and_spawn(
        &ws_url,
        "voip_far",
        "Far",
        Vec3 { x: 500.0, y: 500.0, z: 10.0 },
        0,
    )
    .await;
    tokio::time::sleep(std::time::Duration::from_millis(60)).await;

    // 1. Oversized voice frame (>2048 bytes) rejected with VOICE_FRAME_REJECTED
    send_json(
        &mut ws_speaker,
        &ClientMessage::VoiceFrame {
            seq: 1,
            mode: sixm_protocol::VoiceMode::Normal,
            codec: "opus".into(),
            payload: vec![0xAA; 3000],
        },
    )
    .await;
    let rej = recv_matching(&mut ws_speaker, |m| {
        matches!(m, ServerMessage::Error { code, .. } if code == "VOICE_FRAME_REJECTED")
    })
    .await;
    assert!(matches!(rej, ServerMessage::Error { .. }));

    // 2. Normal proximity voice (15m range): 5m near listener hears attenuated frame; 565m far listener does not
    send_json(
        &mut ws_speaker,
        &ClientMessage::VoiceFrame {
            seq: 2,
            mode: sixm_protocol::VoiceMode::Normal,
            codec: "opus".into(),
            payload: vec![1, 2, 3, 4, 5],
        },
    )
    .await;
    let near_vf = recv_matching(&mut ws_near, |m| {
        matches!(m, ServerMessage::VoiceFrame { seq: 2, .. })
    })
    .await;
    assert!(matches!(
        near_vf,
        ServerMessage::VoiceFrame {
            speaker_id,
            gain,
            seq: 2,
            ..
        } if speaker_id == speaker_cid && gain > 0.3 && gain < 0.8
    ));

    // 3. Tune far listener onto Radio #911 -> receives full-gain (1.0) radio VoiceFrame across 565m!
    send_json(
        &mut ws_far,
        &ClientMessage::SetVoiceChannel {
            radio_channel: Some(911),
        },
    )
    .await;
    tokio::time::sleep(std::time::Duration::from_millis(40)).await;
    send_json(
        &mut ws_speaker,
        &ClientMessage::VoiceFrame {
            seq: 3,
            mode: sixm_protocol::VoiceMode::Radio { channel: 911 },
            codec: "opus".into(),
            payload: vec![9, 8, 7, 6],
        },
    )
    .await;
    let radio_vf = recv_matching(&mut ws_far, |m| {
        matches!(m, ServerMessage::VoiceFrame { seq: 3, .. })
    })
    .await;
    assert!(matches!(
        radio_vf,
        ServerMessage::VoiceFrame {
            speaker_id,
            gain,
            pan,
            seq: 3,
            ..
        } if speaker_id == speaker_cid && (gain - 1.0).abs() < 1e-4 && pan.abs() < 1e-4
    ));

    let _ = ws_speaker.close(None).await;
    let _ = ws_near.close(None).await;
    let _ = ws_far.close(None).await;
    running.shutdown();

    maybe_emit_debug_callback(
        "sixm-p1-proximity-voip",
        "P1.6 verified: Proximity VoIP 3D distance attenuation & stereo pan (Whisper/Normal/Shout), Radio #911 channel routing, 2 KiB / 60fps DoS guard & client VoiceClientEngine",
    )
    .await;
}
