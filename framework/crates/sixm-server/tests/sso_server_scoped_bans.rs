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

fn make_independent_server(
    server_id: &str,
    sso_pub_b64: &str,
    admins: Vec<&str>,
) -> Arc<RpServerState<SqliteStorage>> {
    let storage = Arc::new(SqliteStorage::open_in_memory().unwrap());
    let domain = Arc::new(RpDomainService::new(storage, 150.0));
    let mut cfg = ServerConfig::default();
    cfg.server_id = server_id.into();
    cfg.require_player_auth = true;
    cfg.require_admin_auth = true;
    cfg.admin_token = Some(format!("{server_id}-admin-secret"));
    cfg.sso_public_key_b64 = Some(sso_pub_b64.to_string());
    cfg.admin_usernames = admins.into_iter().map(|s| s.to_string()).collect();
    RpServerState::new(cfg, domain)
}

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
async fn global_sso_works_across_servers_and_bans_are_strictly_server_scoped() {
    // 1. Single Global SSO IdP Ed25519 keypair (only public key given to game servers!)
    let idp_pkcs8 = generate_ed25519_keypair_pkcs8();
    let idp_pub_b64 = public_key_b64_from_pkcs8(&idp_pkcs8).unwrap();

    // 2. Two completely independent SixM community servers trusting the same SSO public key
    let server_a = make_independent_server("vice-rp-a", &idp_pub_b64, vec!["BossAdmin"]);
    let server_b = make_independent_server("leonida-freeroam-b", &idp_pub_b64, vec!["OtherOwner"]);

    let now_ms = chrono::Utc::now().timestamp_millis();
    let player_uid = Uuid::new_v4();
    let player_token = sign_sso_token(
        &idp_pkcs8,
        &SsoClaims {
            v: 1,
            iss: SSO_ISSUER.into(),
            sub: player_uid,
            nickname: "ViceTraveler".into(),
            iat_ms: now_ms,
            exp_ms: now_ms + SSO_DEFAULT_TTL_MS,
            jti: Uuid::new_v4(),
        },
    )
    .unwrap();

    let admin_uid = Uuid::new_v4();
    let admin_token = sign_sso_token(
        &idp_pkcs8,
        &SsoClaims {
            v: 1,
            iss: SSO_ISSUER.into(),
            sub: admin_uid,
            nickname: "BossAdmin".into(),
            iat_ms: now_ms,
            exp_ms: now_ms + SSO_DEFAULT_TTL_MS,
            jti: Uuid::new_v4(),
        },
    )
    .unwrap();

    // 3. BossAdmin connects to BOTH Server A and Server B with the exact same SSO token:
    //    is_admin == true on Server A, is_admin == false on Server B (strictly server-scoped roles!)
    let (a_adm_sid, mut a_adm_rx, _) = attach_session(&server_a);
    server_a.handle_client_message(
        a_adm_sid,
        ClientMessage::Authenticate {
            username: "BossAdmin".into(),
            token: admin_token.clone(),
        },
    );
    assert!(matches!(
        a_adm_rx.try_recv().unwrap(),
        ServerMessage::AuthResult {
            ok: true,
            account_id: Some(aid),
            is_admin: true,
            ..
        } if aid == admin_uid
    ));

    let (b_adm_sid, mut b_adm_rx, _) = attach_session(&server_b);
    server_b.handle_client_message(
        b_adm_sid,
        ClientMessage::Authenticate {
            username: "BossAdmin".into(),
            token: admin_token,
        },
    );
    assert!(matches!(
        b_adm_rx.try_recv().unwrap(),
        ServerMessage::AuthResult {
            ok: true,
            account_id: Some(aid),
            is_admin: false,
            ..
        } if aid == admin_uid
    ));

    // 4. ViceTraveler connects to Server A with SSO token -> succeeds with immutable global UUID
    let (a_p_sid, mut a_p_rx, _) = attach_session(&server_a);
    server_a.handle_client_message(
        a_p_sid,
        ClientMessage::Authenticate {
            username: "ViceTraveler".into(),
            token: player_token.clone(),
        },
    );
    assert!(matches!(
        a_p_rx.try_recv().unwrap(),
        ServerMessage::AuthResult {
            ok: true,
            account_id: Some(aid),
            is_admin: false,
            ..
        } if aid == player_uid
    ));

    // 5. Server A's admin bans ViceTraveler via Server A's HTTP /api/admin/bans
    let app_a = build_router(server_a.clone());
    let listener_a = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr_a = listener_a.local_addr().unwrap();
    let srv_a = tokio::spawn(async move {
        axum::serve(listener_a, app_a).await.unwrap();
    });
    let client = reqwest::Client::new();
    let ban_res: serde_json::Value = client
        .post(format!("http://{addr_a}/api/admin/bans"))
        .bearer_auth("vice-rp-a-admin-secret")
        .json(&serde_json::json!({
            "username": "ViceTraveler",
            "reason": "Broke RP rules on Server A"
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(ban_res["ok"], true);

    // 6. ViceTraveler tries to reconnect to Server A -> REJECTED (BANNED)!
    let (a_re_sid, mut a_re_rx, _) = attach_session(&server_a);
    server_a.handle_client_message(
        a_re_sid,
        ClientMessage::Authenticate {
            username: "ViceTraveler".into(),
            token: player_token.clone(),
        },
    );
    match a_re_rx.try_recv().unwrap() {
        ServerMessage::AuthResult { ok, error, .. } => {
            assert!(!ok);
            assert!(error.unwrap_or_default().contains("BANNED"));
        }
        other => panic!("expected BANNED AuthResult on Server A, got {other:?}"),
    }

    // 7. ViceTraveler connects to Server B with the EXACT SAME SSO token -> ALLOWED!
    let (b_p_sid, mut b_p_rx, _) = attach_session(&server_b);
    server_b.handle_client_message(
        b_p_sid,
        ClientMessage::Authenticate {
            username: "ViceTraveler".into(),
            token: player_token.clone(),
        },
    );
    assert!(matches!(
        b_p_rx.try_recv().unwrap(),
        ServerMessage::AuthResult {
            ok: true,
            account_id: Some(aid),
            is_admin: false,
            ..
        } if aid == player_uid
    ));

    // 8. Forged SSO token signed with a different Ed25519 key is REJECTED on Server B
    let rogue_pkcs8 = generate_ed25519_keypair_pkcs8();
    let forged_tok = sign_sso_token(
        &rogue_pkcs8,
        &SsoClaims {
            v: 1,
            iss: SSO_ISSUER.into(),
            sub: Uuid::new_v4(),
            nickname: "ForgedHacker".into(),
            iat_ms: now_ms,
            exp_ms: now_ms + SSO_DEFAULT_TTL_MS,
            jti: Uuid::new_v4(),
        },
    )
    .unwrap();
    let (b_rogue_sid, mut b_rogue_rx, _) = attach_session(&server_b);
    server_b.handle_client_message(
        b_rogue_sid,
        ClientMessage::Authenticate {
            username: "ForgedHacker".into(),
            token: forged_tok,
        },
    );
    assert!(matches!(
        b_rogue_rx.try_recv().unwrap(),
        ServerMessage::AuthResult { ok: false, .. }
    ));

    // Emit Debug Pipeline callback if enabled
    if std::env::var("MULTITOOL_DEBUG_MODE").as_deref() == Ok("1") {
        if let Ok(cb_url) = std::env::var("MULTITOOL_CALLBACK_URL") {
            let _ = client
                .post(&cb_url)
                .json(&serde_json::json!({
                    "uuid": Uuid::new_v4().to_string(),
                    "type": "notification",
                    "label": "sixm-sso-server-bans",
                    "text": "Todo 2 (#181) verified: 2 independent servers verified same Ed25519 SSO token; Server A ban blocked Server A only while Server B allowed the same player; Server A admin did not leak to Server B; forged key rejected."
                }))
                .send()
                .await;
        }
    }

    srv_a.abort();
}
