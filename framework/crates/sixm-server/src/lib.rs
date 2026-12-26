pub mod anticheat;
pub mod catalog;
pub mod config;
pub mod debug_router;
pub mod events;
pub mod scripting;
pub mod server;
pub mod voice;

pub use anticheat::{
    anticheat_rule_catalog, is_reserved_client_game_event, is_reserved_client_resource_event,
    spawn_anticheat_worker, AntiCheatConfig, AntiCheatRuleSpec, AntiCheatSignal, AssetKind,
    AuthorizedGrant, BanRecord, BanRegistry, BanVerdict, ViolationAuditLog, ViolationRecord,
};
pub use catalog::{CatalogRegistry, OwnedAssetRecord, OwnedVehicleRecord, PlayerOwnedAssets, ProbeRecordRequest};
pub use config::ServerConfig;
pub use debug_router::{DebugGate, DebugStatus};
pub use events::{EventBus, EventContext, EventsSnapshotResponse};
pub use server::{build_router, spawn_server, RpServerState, RunningServer, ServerStatusResponse};

#[cfg(test)]
mod tests {
    use super::*;
    use rp_domain::{RpDomainService, SqliteStorage};
    use sixm_protocol::{ClientMessage, EntityTransform, ServerMessage, Vec3};
    use std::sync::Arc;
    use tokio::sync::mpsc;
    use uuid::Uuid;

    fn test_state(debug_mode: bool) -> Arc<RpServerState<SqliteStorage>> {
        let storage = Arc::new(SqliteStorage::open_in_memory().unwrap());
        let domain = Arc::new(RpDomainService::new(storage, 100.0));
        let mut cfg = ServerConfig::default();
        cfg.bind_addr = "127.0.0.1:0".into();
        cfg.debug_mode = debug_mode;
        RpServerState::new(cfg, domain)
    }

    #[test]
    fn auth_rejects_empty_token() {
        let state = test_state(false);
        let sid = Uuid::new_v4();
        let (raw_tx, mut rx) = mpsc::channel(server::SESSION_OUTBOUND_CAPACITY);
        let tx = server::BoundedSessionTx(raw_tx);
        state.sessions.write().unwrap().insert(
            sid,
            server::ConnectedSession {
                session_id: sid,
                account_id: None,
                username: None,
                is_admin: false,
                character_id: None,
                display_name: None,
                transform: EntityTransform::default(),
                health: 100,
                armor: 0,
                motion: sixm_protocol::PlayerMotionFlags::default(),
                weapon_hash: 0,
                model_hash: 0,
                aim_target: None,
                appearance: None,
                radio_channel: None,
                auto_spawn_teleported: false,
                idle_callback_sent: false,
                telemetry: None,
                key_ring: sixm_protocol::SessionKeyRing::new_random(sid),
                kick_tx: Arc::new(std::sync::Mutex::new(None)),
                tx,
            },
        );
        state.handle_client_message(
            sid,
            ClientMessage::Authenticate {
                username: "baduser".into(),
                token: "".into(),
            },
        );
        let reply = rx.try_recv().unwrap();
        assert!(matches!(reply, ServerMessage::AuthResult { ok: false, .. }));
    }

    #[test]
    fn spatial_broadcast_filters_distant_entities() {
        let state = test_state(false);
        let mut rxs = Vec::new();
        let positions = [
            Vec3 { x: 10.0, y: 10.0, z: 0.0 },
            Vec3 { x: 25.0, y: 15.0, z: 0.0 },
            Vec3 { x: 900.0, y: 900.0, z: 0.0 },
        ];
        for (i, pos) in positions.iter().enumerate() {
            let sid = Uuid::new_v4();
            let (raw_tx, mut rx) = mpsc::channel(server::SESSION_OUTBOUND_CAPACITY);
        let tx = server::BoundedSessionTx(raw_tx);
            state.sessions.write().unwrap().insert(
                sid,
                server::ConnectedSession {
                    session_id: sid,
                    account_id: None,
                    username: None,
                    is_admin: false,
                    character_id: None,
                    display_name: None,
                    transform: EntityTransform::default(),
                    health: 100,
                    armor: 0,
                    motion: sixm_protocol::PlayerMotionFlags::default(),
                    weapon_hash: 0,
                    model_hash: 0,
                    aim_target: None,
                    appearance: None,
                    radio_channel: None,
                    auto_spawn_teleported: false,
                    idle_callback_sent: false,
                    telemetry: None,
                    key_ring: sixm_protocol::SessionKeyRing::new_random(sid),
                    kick_tx: Arc::new(std::sync::Mutex::new(None)),
                    tx,
                },
            );
            state.handle_client_message(
                sid,
                ClientMessage::Authenticate {
                    username: format!("user_{i}"),
                    token: "ok".into(),
                },
            );
            state.handle_client_message(
                sid,
                ClientMessage::CreateCharacter {
                    first_name: format!("P{i}"),
                    last_name: "Test".into(),
                },
            );
            // Drain auth + create replies to get character id
            let mut cid = None;
            while let Ok(m) = rx.try_recv() {
                if let ServerMessage::AuthResult { characters, .. } = m {
                    if let Some(c) = characters.first() {
                        cid = Some(c.id);
                    }
                }
            }
            state.handle_client_message(
                sid,
                ClientMessage::SelectCharacter {
                    character_id: cid.unwrap(),
                },
            );
            state.handle_client_message(
                sid,
                ClientMessage::UpdateTransform {
                    transform: EntityTransform {
                        position: *pos,
                        ..Default::default()
                    },
                    health: 100,
                    armor: 0,
                    motion: sixm_protocol::PlayerMotionFlags::default(),
                    weapon_hash: 0,
                    model_hash: 0,
                    aim_target: None,
                },
            );
            rxs.push(rx);
        }

        let (_tick, synced) = state.run_tick();
        assert_eq!(synced, 2, "only the 2 nearby players should see each other");

        // Drain to last WorldSnapshot for player 0 and player 2
        let mut snap0 = None;
        while let Ok(m) = rxs[0].try_recv() {
            if let ServerMessage::WorldSnapshot(s) = m {
                snap0 = Some(s);
            }
        }
        let mut snap2 = None;
        while let Ok(m) = rxs[2].try_recv() {
            if let ServerMessage::WorldSnapshot(s) = m {
                snap2 = Some(s);
            }
        }
        assert_eq!(snap0.unwrap().entities.len(), 1);
        assert_eq!(snap2.unwrap().entities.len(), 0);
    }

    #[tokio::test]
    async fn debug_router_is_absent_when_debug_mode_is_off() {
        let state = test_state(false);
        let running = spawn_server(state).await.unwrap();
        let url = format!("http://{}/debug/status", running.addr);
        let resp = reqwest::get(&url).await.unwrap();
        assert_eq!(resp.status(), reqwest::StatusCode::NOT_FOUND);
        running.shutdown();
    }
}
