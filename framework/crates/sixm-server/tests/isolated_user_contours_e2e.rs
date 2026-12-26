use rp_domain::{RpDomainService, SqliteStorage};
use sixm_protocol::{
    generate_ed25519_keypair_pkcs8, public_key_b64_from_pkcs8, sign_sso_token, ClientMessage,
    EntityTransform, ServerMessage, SsoClaims, SSO_DEFAULT_TTL_MS, SSO_ISSUER,
};
use sixm_server::config::ServerConfig;
use sixm_server::server::{
    build_router, BoundedSessionTx, ConnectedSession, RpServerState, SESSION_OUTBOUND_CAPACITY,
};
use std::sync::{Arc, Mutex};
use tokio::sync::{mpsc, oneshot};
use uuid::Uuid;

fn attach_session(
    state: &Arc<RpServerState<SqliteStorage>>,
) -> (Uuid, mpsc::Receiver<ServerMessage>, oneshot::Receiver<String>) {
    let sid = Uuid::new_v4();
    let (raw_tx, rx) = mpsc::channel(SESSION_OUTBOUND_CAPACITY);
    let (kick_tx, kick_rx) = oneshot::channel();
    state.sessions.write().unwrap().insert(
        sid,
        ConnectedSession {
            session_id: sid,
            account_id: None,
            username: None,
            is_admin: false,
            character_id: None,
            display_name: None,
            transform: EntityTransform::default(),
            health: 100,
            armor: 0,
            motion: Default::default(),
            weapon_hash: 0,
            model_hash: 0,
            aim_target: None,
            appearance: None,
            radio_channel: None,
            auto_spawn_teleported: false,
            idle_callback_sent: false,
            telemetry: None,
            key_ring: sixm_protocol::SessionKeyRing::new_random(sid),
            kick_tx: Arc::new(Mutex::new(Some(kick_tx))),
            tx: BoundedSessionTx(raw_tx),
        },
    );
    (sid, rx, kick_rx)
}

#[tokio::test]
async fn isolated_multi_user_contours_jason_lucia_cal_e2e() {
    let idp_pkcs8 = generate_ed25519_keypair_pkcs8();
    let idp_pub = public_key_b64_from_pkcs8(&idp_pkcs8).unwrap();

    let storage = Arc::new(SqliteStorage::open_in_memory().unwrap());
    let domain = Arc::new(RpDomainService::new(storage, 150.0));
    let mut cfg = ServerConfig::default();
    cfg.require_player_auth = true;
    cfg.require_admin_auth = true;
    cfg.admin_token = Some("contour-admin-secret".into());
    cfg.sso_public_key_b64 = Some(idp_pub);
    let state = RpServerState::new(cfg, domain);

    let app = build_router(state.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let srv = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    let http = reqwest::Client::new();
    let base = format!("http://{addr}");

    let jason_uid = Uuid::new_v4();
    let lucia_uid = Uuid::new_v4();
    let cal_uid = Uuid::new_v4();

    // Provision 3 completely isolated user contours (different skins, nearby-but-distinct spawns,
    // different balances, health/armor/stats, inventories, businesses, properties, vehicles & relationships)
    let users = vec![
        serde_json::json!({
            "username": "Jason_VC",
            "global_user_id": jason_uid,
            "is_admin": true,
            "first_name": "Jason",
            "last_name": "Duval",
            "skin_name": "Jason Duval",
            "model_hash": 0x1580CE30u32,
            "spawn_label": "Leonida Keys Wooden Pier",
            "spawn_x": -2031.1, "spawn_y": -5676.6, "spawn_z": 3.02, "spawn_heading": 4.20,
            "cash": 45000, "bank": 185000,
            "job_id": "mechanic", "job_grade": 4,
            "health": 200, "armor": 100, "max_health": 250, "stamina": 100.0, "temperament": 0.85,
            "relationship_level": 100, "relationship_state": 2, "relationship_partner": "Lucia Caminos",
            "status_note": "Rested / Armed",
            "inventory": [
                { "item_id": "tool_crowbar", "label": "Prybar", "quantity": 1, "weight_grams": 1800 },
                { "item_id": "medkit", "label": "First Aid Kit", "quantity": 3, "weight_grams": 450 }
            ],
            "businesses": ["ammunation_tw10_04b_sg8692"],
            "properties": ["property_apartment_bayside"],
            "vehicles": ["rancher"]
        }),
        serde_json::json!({
            "username": "Lucia_VC",
            "global_user_id": lucia_uid,
            "is_admin": false,
            "first_name": "Lucia",
            "last_name": "Caminos",
            "skin_name": "Lucia Caminos",
            "model_hash": 0x0B029D4Du32,
            "spawn_label": "Keys Marina Boat Ramp",
            "spawn_x": -2008.5, "spawn_y": -5652.0, "spawn_z": 3.10, "spawn_heading": 1.57,
            "cash": 12500, "bank": 64000,
            "job_id": "freelancer", "job_grade": 2,
            "health": 150, "armor": 50, "max_health": 200, "stamina": 90.0, "temperament": 0.65,
            "relationship_level": 75, "relationship_state": 2, "relationship_partner": "Jason Duval",
            "status_note": "On Bail / Hustling",
            "inventory": [
                { "item_id": "tool_key_cloner", "label": "Key Cloner", "quantity": 1, "weight_grams": 320 },
                { "item_id": "energy_drink", "label": "Sprunk Fuel", "quantity": 4, "weight_grams": 350 }
            ],
            "businesses": ["ammunation_sn_45_sg11284"],
            "properties": ["property_bil_penthouse"],
            "vehicles": ["cheetah"]
        }),
        serde_json::json!({
            "username": "Cal_Hustler",
            "global_user_id": cal_uid,
            "is_admin": false,
            "first_name": "Cal",
            "last_name": "Hampton",
            "skin_name": "Cal Hampton",
            "model_hash": 0x3A21E701u32,
            "spawn_label": "Keys Roadside Overlook",
            "spawn_x": -2054.0, "spawn_y": -5698.4, "spawn_z": 3.35, "spawn_heading": 0.45,
            "cash": 2400, "bank": 8200,
            "job_id": "civilian", "job_grade": 1,
            "health": 100, "armor": 0, "max_health": 150, "stamina": 70.0, "temperament": 0.40,
            "relationship_level": 25, "relationship_state": 1, "relationship_partner": "Jason Duval",
            "status_note": "Neutral / Street",
            "inventory": [
                { "item_id": "beer_patriot", "label": "Patriot Beer", "quantity": 6, "weight_grams": 400 }
            ],
            "businesses": [],
            "properties": [],
            "vehicles": []
        }),
    ];

    for u in &users {
        let res: serde_json::Value = http
            .post(format!("{base}/api/admin/users/provision"))
            .bearer_auth("contour-admin-secret")
            .json(u)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(res["ok"], true, "provision failed: {res}");
    }

    // Verify GET /api/admin/users/contours returns all 3 isolated contours
    let contours: serde_json::Value = http
        .get(format!("{base}/api/admin/users/contours"))
        .bearer_auth("contour-admin-secret")
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(contours["count"], 3);

    // Connect Jason_VC and Lucia_VC simultaneously via Ed25519 SSO tokens and verify complete isolation!
    let now_ms = chrono::Utc::now().timestamp_millis();
    let jason_tok = sign_sso_token(
        &idp_pkcs8,
        &SsoClaims {
            v: 1,
            iss: SSO_ISSUER.into(),
            sub: jason_uid,
            nickname: "Jason_VC".into(),
            iat_ms: now_ms,
            exp_ms: now_ms + SSO_DEFAULT_TTL_MS,
            jti: Uuid::new_v4(),
        },
    )
    .unwrap();
    let lucia_tok = sign_sso_token(
        &idp_pkcs8,
        &SsoClaims {
            v: 1,
            iss: SSO_ISSUER.into(),
            sub: lucia_uid,
            nickname: "Lucia_VC".into(),
            iat_ms: now_ms,
            exp_ms: now_ms + SSO_DEFAULT_TTL_MS,
            jti: Uuid::new_v4(),
        },
    )
    .unwrap();

    let (j_sid, mut j_rx, _) = attach_session(&state);
    state.handle_client_message(
        j_sid,
        ClientMessage::Authenticate {
            username: "Jason_VC".into(),
            token: jason_tok,
        },
    );
    let j_cid = match j_rx.try_recv().unwrap() {
        ServerMessage::AuthResult {
            ok: true,
            is_admin: true,
            characters,
            ..
        } => {
            assert_eq!(characters.len(), 1);
            assert_eq!(characters[0].cash, 45_000);
            assert_eq!(characters[0].bank, 185_000);
            assert!((characters[0].transform.position.x - (-2031.1)).abs() < 0.01);
            characters[0].id
        }
        other => panic!("unexpected Jason AuthResult: {other:?}"),
    };
    let _ = j_rx.try_recv(); // AdminStateSync
    state.handle_client_message(j_sid, ClientMessage::SelectCharacter { character_id: j_cid });
    match j_rx.try_recv().unwrap() {
        ServerMessage::CharacterSelected { character, inventory } => {
            assert_eq!(character.health, 200);
            assert_eq!(character.armor, 100);
            assert_eq!(inventory.items.len(), 2);
        }
        other => panic!("unexpected Jason CharacterSelected: {other:?}"),
    }

    let (l_sid, mut l_rx, _) = attach_session(&state);
    state.handle_client_message(
        l_sid,
        ClientMessage::Authenticate {
            username: "Lucia_VC".into(),
            token: lucia_tok,
        },
    );
    let l_cid = match l_rx.try_recv().unwrap() {
        ServerMessage::AuthResult {
            ok: true,
            is_admin: false,
            characters,
            ..
        } => {
            assert_eq!(characters.len(), 1);
            assert_eq!(characters[0].cash, 12_500);
            assert_eq!(characters[0].bank, 64_000);
            assert!((characters[0].transform.position.x - (-2008.5)).abs() < 0.01);
            characters[0].id
        }
        other => panic!("unexpected Lucia AuthResult: {other:?}"),
    };
    state.handle_client_message(l_sid, ClientMessage::SelectCharacter { character_id: l_cid });
    match l_rx.try_recv().unwrap() {
        ServerMessage::CharacterSelected { character, inventory } => {
            assert_eq!(character.health, 150);
            assert_eq!(character.armor, 50);
            assert_eq!(inventory.items.len(), 2);
            assert!(inventory.items.iter().any(|i| i.item_id == "tool_key_cloner"));
        }
        other => panic!("unexpected Lucia CharacterSelected: {other:?}"),
    }

    // Verify distinct skins are loaded on their live sessions
    {
        let sessions = state.sessions.read().unwrap();
        assert_eq!(sessions.get(&j_sid).unwrap().model_hash, 0x1580CE30);
        assert_eq!(sessions.get(&l_sid).unwrap().model_hash, 0x0B029D4D);
        // Verify Lucia cannot select Jason's character (strict contour isolation!)
    }
    state.handle_client_message(l_sid, ClientMessage::SelectCharacter { character_id: j_cid });
    assert!(matches!(
        l_rx.try_recv().unwrap(),
        ServerMessage::Error { ref code, .. } if code == "FORBIDDEN"
    ));

    srv.abort();
}
