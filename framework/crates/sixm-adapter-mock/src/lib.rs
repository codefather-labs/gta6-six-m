pub mod bot;

use sixm_client_core::{GameBackend, LocalPlayerSample};
use sixm_protocol::EntityTransform;
use std::collections::HashMap;
use std::sync::RwLock;
use uuid::Uuid;

#[derive(Debug, Clone)]
pub struct MockRemoteEntity {
    pub entity_id: Uuid,
    pub display_name: String,
    pub transform: EntityTransform,
    pub health: u16,
    pub armor: u16,
    pub update_count: u64,
}

/// Headless mock `GameBackend` for automated E2E tests and multi-bot simulation
/// without launching GTA VI.
pub struct MockGameBackend {
    name: String,
    local: RwLock<LocalPlayerSample>,
    remotes: RwLock<HashMap<Uuid, MockRemoteEntity>>,
    notifications: RwLock<Vec<String>>,
    nui_focus: RwLock<(bool, bool)>,
}

impl MockGameBackend {
    pub fn new(name: impl Into<String>, initial_local: LocalPlayerSample) -> Self {
        Self {
            name: name.into(),
            local: RwLock::new(initial_local),
            remotes: RwLock::new(HashMap::new()),
            notifications: RwLock::new(Vec::new()),
            nui_focus: RwLock::new((false, false)),
        }
    }

    pub fn set_local_player(&self, sample: LocalPlayerSample) {
        *self.local.write().unwrap() = sample;
    }

    pub fn remote_entities(&self) -> HashMap<Uuid, MockRemoteEntity> {
        self.remotes.read().unwrap().clone()
    }

    pub fn notifications(&self) -> Vec<String> {
        self.notifications.read().unwrap().clone()
    }

    pub fn nui_focus(&self) -> (bool, bool) {
        *self.nui_focus.read().unwrap()
    }
}

impl GameBackend for MockGameBackend {
    fn adapter_name(&self) -> &str {
        &self.name
    }

    fn build_tag(&self) -> &str {
        "mock-headless-0.1"
    }

    fn read_local_player(&self) -> LocalPlayerSample {
        *self.local.read().unwrap()
    }

    fn spawn_remote_entity(&self, entity_id: Uuid, display_name: &str, transform: EntityTransform) {
        self.remotes.write().unwrap().insert(
            entity_id,
            MockRemoteEntity {
                entity_id,
                display_name: display_name.to_string(),
                transform,
                health: 100,
                armor: 0,
                update_count: 1,
            },
        );
    }

    fn update_remote_entity(
        &self,
        entity_id: Uuid,
        transform: EntityTransform,
        health: u16,
        armor: u16,
    ) {
        if let Some(ent) = self.remotes.write().unwrap().get_mut(&entity_id) {
            ent.transform = transform;
            ent.health = health;
            ent.armor = armor;
            ent.update_count += 1;
        }
    }

    fn despawn_remote_entity(&self, entity_id: Uuid) {
        self.remotes.write().unwrap().remove(&entity_id);
    }

    fn set_nui_focus(&self, has_focus: bool, has_cursor: bool) {
        *self.nui_focus.write().unwrap() = (has_focus, has_cursor);
    }

    fn show_native_notification(&self, text: &str) {
        self.notifications.write().unwrap().push(text.to_string());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sixm_protocol::Vec3;

    #[test]
    fn mock_backend_tracks_remote_lifecycle_and_focus() {
        let backend = MockGameBackend::new("mock-test", LocalPlayerSample::default());
        let id = Uuid::new_v4();
        backend.spawn_remote_entity(
            id,
            "Lucia Caminos",
            EntityTransform {
                position: Vec3 { x: 1.0, y: 2.0, z: 3.0 },
                ..Default::default()
            },
        );
        assert_eq!(backend.remote_entities().len(), 1);
        backend.update_remote_entity(
            id,
            EntityTransform {
                position: Vec3 { x: 4.0, y: 5.0, z: 6.0 },
                ..Default::default()
            },
            90,
            40,
        );
        assert_eq!(backend.remote_entities()[&id].update_count, 2);
        backend.set_nui_focus(true, true);
        assert_eq!(backend.nui_focus(), (true, true));
        backend.despawn_remote_entity(id);
        assert!(backend.remote_entities().is_empty());
    }

    #[test]
    fn bot_orbit_and_cli_arg_parsing_work() {
        let tf = bot::orbit_transform(
            Vec3 { x: 10.0, y: 20.0, z: 5.0 },
            5.0,
            0.0,
            1.0,
        );
        assert!((tf.position.x - 15.0).abs() < 1e-4);
        assert!((tf.position.y - 20.0).abs() < 1e-4);
        assert!((tf.heading - 90.0).abs() < 1e-3);

        let cfg = bot::parse_bot_cli_args(vec![
            "sixm-bot".into(),
            "--count".into(),
            "4".into(),
            "--server".into(),
            "ws://127.0.0.1:8888/ws".into(),
            "--around".into(),
            "100,200,15".into(),
            "--radius".into(),
            "8.5".into(),
            "--no-chat".into(),
        ])
        .expect("parse valid args");
        assert_eq!(cfg.count, 4);
        assert_eq!(cfg.server_ws_url, "ws://127.0.0.1:8888/ws");
        assert_eq!(cfg.center, Vec3 { x: 100.0, y: 200.0, z: 15.0 });
        assert!((cfg.radius - 8.5).abs() < 1e-4);
        assert!(!cfg.emit_rp_chat);
    }
}
