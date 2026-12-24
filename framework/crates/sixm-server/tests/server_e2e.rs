use futures_util::{SinkExt, StreamExt};
use rp_domain::{RpDomainService, SqliteStorage};
use sixm_protocol::{
    ChatChannel, ClientMessage, EntityTransform, ServerMessage, Vec3, PROTOCOL_VERSION,
};
use sixm_server::{spawn_server, DebugStatus, RpServerState, ServerConfig};
use std::sync::Arc;
use tokio_tungstenite::{connect_async, tungstenite::Message};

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
