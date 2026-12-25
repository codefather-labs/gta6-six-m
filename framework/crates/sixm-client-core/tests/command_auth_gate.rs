use axum::{
    extract::ws::{Message, WebSocket, WebSocketUpgrade},
    routing::get,
    Router,
};
use futures_util::{SinkExt, StreamExt};
use sixm_client_core::{start_client_runtime, ClientConfig, GameBackend, LocalPlayerSample};
use sixm_protocol::{
    canonical_admin_action_payload, AdminAction, AmbientSyncMode, ClientMessage, ServerMessage,
    SessionKeyRing, CMD_KIND_ADMIN_ACTION, DEFAULT_COMMAND_TTL_MS, PROTOCOL_VERSION,
};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::net::TcpListener;
use uuid::Uuid;

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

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

struct RecordingBackend {
    actions: Mutex<Vec<AdminAction>>,
}

impl RecordingBackend {
    fn new() -> Self {
        Self {
            actions: Mutex::new(Vec::new()),
        }
    }
    fn executed(&self) -> Vec<AdminAction> {
        self.actions.lock().unwrap().clone()
    }
}

impl GameBackend for RecordingBackend {
    fn adapter_name(&self) -> &'static str {
        "con8-recording-backend"
    }
    fn build_tag(&self) -> &'static str {
        "con8-test"
    }
    fn read_local_player(&self) -> LocalPlayerSample {
        LocalPlayerSample::default()
    }
    fn spawn_remote_entity(&self, _: Uuid, _: &str, _: sixm_protocol::EntityTransform) {}
    fn update_remote_entity(&self, _: Uuid, _: sixm_protocol::EntityTransform, _: u16, _: u16) {}
    fn despawn_remote_entity(&self, _: Uuid) {}
    fn show_native_notification(&self, _: &str) {}
    fn set_nui_focus(&self, _: bool, _: bool) {}
    fn execute_admin_action(&self, action: AdminAction) {
        self.actions.lock().unwrap().push(action);
    }
}

#[tokio::test]
async fn client_command_gate_accepts_signed_and_blocks_unsigned_forged_replayed_commands() {
    let alerts: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let alerts_srv = alerts.clone();

    let app = Router::new().route(
        "/ws",
        get(move |ws: WebSocketUpgrade| {
            let alerts_inner = alerts_srv.clone();
            async move {
                ws.on_upgrade(move |socket: WebSocket| async move {
                    let (mut tx, mut rx) = socket.split();
                    let sid = Uuid::new_v4();
                    let mut ring = SessionKeyRing::new_random(sid);

                    // Wait for Hello
                    let _ = rx.next().await;

                    // 1. Send Welcome with ephemeral key (epoch 1)
                    let welcome = ServerMessage::Welcome {
                        protocol_version: PROTOCOL_VERSION,
                        server_name: "CON-8 Mock Security Server".into(),
                        tick_rate_hz: 20,
                        ambient_sync_mode: AmbientSyncMode::LocalOnly,
                        session_id: Some(sid),
                        session_key_hex: Some(ring.current_key_hex()),
                        key_epoch: ring.current_epoch,
                        world_environment: None,
                    };
                    let _ = tx
                        .send(Message::Text(serde_json::to_string(&welcome).unwrap().into()))
                        .await;

                    let t0 = now_ms();

                    // 2. Valid signed SetHealth(175) -> MUST EXECUTE
                    let a_valid = AdminAction::SetHealth { health: 175 };
                    let proof_valid = ring.sign_payload(
                        CMD_KIND_ADMIN_ACTION,
                        None,
                        &canonical_admin_action_payload(&a_valid),
                        t0,
                        DEFAULT_COMMAND_TTL_MS,
                    );
                    let m1 = ServerMessage::AdminCommand {
                        target_entity_id: None,
                        action: a_valid,
                        auth: Some(proof_valid.clone()),
                    };
                    let _ = tx
                        .send(Message::Text(serde_json::to_string(&m1).unwrap().into()))
                        .await;

                    // 3. Unsigned SetInvincible(true) -> MUST BE DROPPED
                    let m_unsigned = ServerMessage::AdminCommand {
                        target_entity_id: None,
                        action: AdminAction::SetInvincible { invincible: true },
                        auth: None,
                    };
                    let _ = tx
                        .send(Message::Text(
                            serde_json::to_string(&m_unsigned).unwrap().into(),
                        ))
                        .await;

                    // 4. Replayed proof_valid with SetInvincible(true) -> MUST BE DROPPED
                    let m_replay = ServerMessage::AdminCommand {
                        target_entity_id: None,
                        action: AdminAction::SetInvincible { invincible: true },
                        auth: Some(proof_valid),
                    };
                    let _ = tx
                        .send(Message::Text(
                            serde_json::to_string(&m_replay).unwrap().into(),
                        ))
                        .await;

                    // 5. Forged signature -> MUST BE DROPPED
                    let mut forged = ring.sign_payload(
                        CMD_KIND_ADMIN_ACTION,
                        None,
                        &canonical_admin_action_payload(&AdminAction::SetHealth { health: 50 }),
                        t0 + 10,
                        DEFAULT_COMMAND_TTL_MS,
                    );
                    forged.signature_hex = "0".repeat(64);
                    let m_forged = ServerMessage::AdminCommand {
                        target_entity_id: None,
                        action: AdminAction::SetHealth { health: 50 },
                        auth: Some(forged),
                    };
                    let _ = tx
                        .send(Message::Text(
                            serde_json::to_string(&m_forged).unwrap().into(),
                        ))
                        .await;

                    // 6. Dynamic Key Rotation (epoch 1 -> 2) + valid epoch-2 signed TaskJump -> MUST EXECUTE
                    let (new_epoch, new_key_hex) = ring.rotate_random(t0 + 20);
                    let rot = ServerMessage::KeyRotate {
                        key_epoch: new_epoch,
                        new_key_hex,
                        issued_at_ms: t0 + 20,
                    };
                    let _ = tx
                        .send(Message::Text(serde_json::to_string(&rot).unwrap().into()))
                        .await;

                    let a_jump = AdminAction::TaskJump;
                    let proof_ep2 = ring.sign_payload(
                        CMD_KIND_ADMIN_ACTION,
                        None,
                        &canonical_admin_action_payload(&a_jump),
                        t0 + 30,
                        DEFAULT_COMMAND_TTL_MS,
                    );
                    let m_jump = ServerMessage::AdminCommand {
                        target_entity_id: None,
                        action: a_jump,
                        auth: Some(proof_ep2),
                    };
                    let _ = tx
                        .send(Message::Text(serde_json::to_string(&m_jump).unwrap().into()))
                        .await;

                    // Collect incoming client security alerts (supports binary MsgPack & JSON text)
                    while let Some(Ok(frame)) = rx.next().await {
                        let parsed = match frame {
                            Message::Binary(bin) => sixm_protocol::decode_frame::<ClientMessage>(&bin)
                                .ok()
                                .map(|(_, _, m)| m),
                            Message::Text(txt) => serde_json::from_str::<ClientMessage>(&txt).ok(),
                            _ => None,
                        };
                        if let Some(ClientMessage::GameEvent(ev)) = parsed {
                            if ev.event_name() == "client_security_alert" {
                                alerts_inner.lock().unwrap().push(ev.payload.to_string());
                            }
                        }
                    }
                })
            }
        }),
    );

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let srv = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let backend = Arc::new(RecordingBackend::new());
    let handle = start_client_runtime(
        ClientConfig {
            server_ws_url: format!("ws://{addr}/ws"),
            nui_ipc_bind: "127.0.0.1:0".into(),
            username: "con8_tester".into(),
            token: "test-token".into(),
            transform_sync_hz: 10,
        },
        backend.clone(),
    )
    .await
    .expect("start client runtime");

    tokio::time::sleep(Duration::from_millis(350)).await;

    let executed = backend.executed();
    // ONLY the 2 validly signed commands (SetHealth(175) on epoch 1, TaskJump on epoch 2) executed!
    assert_eq!(
        executed,
        vec![AdminAction::SetHealth { health: 175 }, AdminAction::TaskJump],
        "expected only validly signed commands to execute, got: {executed:?}"
    );
    let recorded_alerts = alerts.lock().unwrap().clone();
    assert_eq!(
        recorded_alerts.len(),
        3,
        "expected 3 client_security_alert reports (unsigned, replay, forged), got: {recorded_alerts:?}"
    );

    maybe_emit_debug_callback(
        "sixm-sec-client",
        "CON-8 Client Command Gate verified: 2 signed commands executed (epoch 1 + rotated epoch 2), 3 unsigned/replayed/forged commands dropped & reported via client_security_alert",
    )
    .await;

    handle.shutdown();
    srv.abort();
}
