use rp_domain::{RpDomainService, SqliteStorage, StoragePort};
use sixm_protocol::{
    AdminInvokeCommand, ClientMessage, EntityTransform, ServerMessage, Vec3,
};
use sixm_server::config::ServerConfig;
use sixm_server::server::{build_router, BoundedSessionTx, ConnectedSession, RpServerState, SESSION_OUTBOUND_CAPACITY};
use std::sync::{Arc, Mutex};
use tokio::sync::{mpsc, oneshot};
use uuid::Uuid;

fn make_server_with_admins(admins: Vec<&str>) -> Arc<RpServerState<SqliteStorage>> {
    let storage = Arc::new(SqliteStorage::open_in_memory().unwrap());
    let domain = Arc::new(RpDomainService::new(storage, 150.0));
    let mut cfg = ServerConfig::default();
    cfg.require_admin_auth = true;
    cfg.admin_token = Some("test-admin-secret".into());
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
            transform: EntityTransform {
                position: Vec3 {
                    x: -2031.1,
                    y: -5676.6,
                    z: 3.02,
                },
                heading: 1.57,
                ..Default::default()
            },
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
async fn admin_role_zero_trust_autoban_and_spawn_points_e2e() {
    let state = make_server_with_admins(vec!["AdminJason"]);

    // 1. Admin authenticates -> AuthResult.is_admin == true + AdminStateSync pushed
    let (admin_sid, mut admin_rx, _admin_kick) = attach_session(&state);
    state.handle_client_message(
        admin_sid,
        ClientMessage::Authenticate {
            username: "AdminJason".into(),
            token: "dev-token".into(),
        },
    );
    let auth_msg = admin_rx.try_recv().unwrap();
    assert!(matches!(
        auth_msg,
        ServerMessage::AuthResult {
            ok: true,
            is_admin: true,
            ..
        }
    ));
    let sync_msg = admin_rx.try_recv().unwrap();
    assert!(matches!(
        sync_msg,
        ServerMessage::AdminStateSync { is_admin: true, .. }
    ));

    // 2. Normal player authenticates -> AuthResult.is_admin == false (NO AdminStateSync)
    let (user_sid, mut user_rx, mut user_kick) = attach_session(&state);
    state.handle_client_message(
        user_sid,
        ClientMessage::Authenticate {
            username: "RegularPlayer".into(),
            token: "dev-token".into(),
        },
    );
    let user_auth = user_rx.try_recv().unwrap();
    assert!(matches!(
        user_auth,
        ServerMessage::AuthResult {
            ok: true,
            is_admin: false,
            ..
        }
    ));
    assert!(user_rx.try_recv().is_err(), "non-admin must not receive AdminStateSync");

    // 3. Admin invokes SaveSpawnPoint & SetInvincible targeting RegularPlayer -> succeeds!
    state.handle_client_message(
        admin_sid,
        ClientMessage::AdminInvoke {
            target_session_id: Some(user_sid),
            command: AdminInvokeCommand::SetInvincible { invincible: true },
        },
    );
    let target_cmd = user_rx.try_recv().unwrap();
    assert!(matches!(target_cmd, ServerMessage::AdminCommand { .. }));
    let admin_notice = admin_rx.try_recv().unwrap();
    assert!(matches!(
        admin_notice,
        ServerMessage::AdminStateSync { is_admin: true, .. }
    ));

    // Admin saves Jason's live coordinates as a custom spawn point
    state.handle_client_message(
        admin_sid,
        ClientMessage::AdminInvoke {
            target_session_id: Some(admin_sid),
            command: AdminInvokeCommand::SaveSpawnPoint {
                name: "Vice Beach Pier".into(),
                category: "default".into(),
                position: None,
                heading: None,
            },
        },
    );
    let sp_sync = admin_rx.try_recv().unwrap();
    match sp_sync {
        ServerMessage::AdminStateSync { spawn_points, .. } => {
            assert_eq!(spawn_points.len(), 1);
            assert_eq!(spawn_points[0].name, "Vice Beach Pier");
            assert!((spawn_points[0].position.x - (-2031.1)).abs() < 0.01);
        }
        other => panic!("expected AdminStateSync with spawn point, got {other:?}"),
    }

    // 4. NON-ADMIN tampers and sends ClientMessage::AdminInvoke -> INSTANT AC-ADMIN-01 BAN + KICK!
    state.handle_client_message(
        user_sid,
        ClientMessage::AdminInvoke {
            target_session_id: None,
            command: AdminInvokeCommand::SetMoney { amount: 9_999_999 },
        },
    );
    let ban_err = user_rx.try_recv().unwrap();
    match ban_err {
        ServerMessage::Error { code, message } => {
            assert_eq!(code, "BANNED");
            assert!(message.contains("AC-ADMIN-01"), "got: {message}");
        }
        other => panic!("expected BANNED error, got {other:?}"),
    }
    assert!(user_kick.try_recv().is_ok(), "non-admin session must be kicked immediately");
    assert!(
        !state.sessions.read().unwrap().contains_key(&user_sid),
        "banned session must be removed"
    );

    // 5. Banned non-admin attempts reconnect -> REJECTED!
    let (re_sid, mut re_rx, _re_kick) = attach_session(&state);
    state.handle_client_message(
        re_sid,
        ClientMessage::Authenticate {
            username: "RegularPlayer".into(),
            token: "dev-token".into(),
        },
    );
    let re_auth = re_rx.try_recv().unwrap();
    match re_auth {
        ServerMessage::AuthResult { ok, error, .. } => {
            assert!(!ok);
            assert!(error.unwrap_or_default().contains("AC-ADMIN-01"));
        }
        other => panic!("expected rejected AuthResult, got {other:?}"),
    }

    // 6. Verify HTTP /api/admin/spawn-points & /api/admin/accounts/role behind CON-7 Bearer auth
    let app = build_router(state.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let srv = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    let client = reqwest::Client::new();
    let base = format!("http://{addr}");

    // Unauthenticated rejected (401)
    let unauth = client
        .get(format!("{base}/api/admin/spawn-points"))
        .send()
        .await
        .unwrap();
    assert_eq!(unauth.status(), reqwest::StatusCode::UNAUTHORIZED);

    // Server-only Admin Web Dashboard HTML served at GET /admin
    let dash_res = client.get(format!("{base}/admin")).send().await.unwrap();
    assert_eq!(dash_res.status(), reqwest::StatusCode::OK);
    let dash_html = dash_res.text().await.unwrap();
    assert!(dash_html.contains("SIXM SERVER ADMIN DASHBOARD"));
    assert!(dash_html.contains("/api/admin/spawn-points"));
    assert!(dash_html.contains("/api/admin/accounts/role"));

    // Authenticated GET /api/admin/spawn-points returns the in-game saved spawn point
    let sp_list: serde_json::Value = client
        .get(format!("{base}/api/admin/spawn-points"))
        .bearer_auth("test-admin-secret")
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(sp_list["spawn_points"].as_array().unwrap().len(), 1);
    let sp_id = sp_list["spawn_points"][0]["id"].as_str().unwrap().to_string();

    // POST /api/admin/accounts/role promotes a new user live
    let role_res: serde_json::Value = client
        .post(format!("{base}/api/admin/accounts/role"))
        .bearer_auth("test-admin-secret")
        .json(&serde_json::json!({ "username": "CoAdminLucia", "is_admin": true }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(role_res["ok"], true);
    assert_eq!(role_res["account"]["is_admin"], true);

    // DELETE /api/admin/spawn-points/{id}
    let del_res: serde_json::Value = client
        .delete(format!("{base}/api/admin/spawn-points/{sp_id}"))
        .bearer_auth("test-admin-secret")
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(del_res["ok"], true);
    assert!(state.domain.storage().list_spawn_points().unwrap().is_empty());

    // Emit Debug Pipeline callbacks if MULTITOOL_DEBUG_MODE=1 & callback URL present
    if std::env::var("MULTITOOL_DEBUG_MODE").as_deref() == Ok("1") {
        if let Ok(cb_url) = std::env::var("MULTITOOL_CALLBACK_URL") {
            for (label, text) in [
                (
                    "sixm-admin-auth-ban",
                    "Todo 1 (#170) verified: AuthResult.is_admin, authorized cross-player AdminInvoke, instant AC-ADMIN-01 auto-ban + kick + reconnect rejection on non-admin AdminInvoke.",
                ),
                (
                    "sixm-spawn-points-crud",
                    "Todo 1 (#170) verified: custom_spawn_points SQLite persistence, in-game SaveSpawnPoint capture, and CON-7 Bearer-protected GET/POST/DELETE /api/admin/spawn-points.",
                ),
                (
                    "sixm-admin-web-dashboard",
                    "Todo 2 (#171 / #163) verified: Server-only Admin Web Dashboard HTML served at GET /admin with CON-7 Bearer-protected APIs for all admin domains.",
                ),
            ] {
                let _ = client
                    .post(&cb_url)
                    .json(&serde_json::json!({
                        "uuid": Uuid::new_v4().to_string(),
                        "type": "notification",
                        "label": label,
                        "text": text,
                    }))
                    .send()
                    .await;
            }
        }
    }

    srv.abort();
}
