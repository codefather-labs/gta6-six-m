pub mod bot;

use sixm_client_core::{GameBackend, LocalPlayerSample};
use sixm_protocol::{
    AdminAction, CharacterStateEventData, DamageEventData, DeathEventData, EntityTransform,
    GameEvent, GameEventKind, HitEventData, PlayerMotionFlags, PlayerTelemetrySnapshot,
    RemoteVehicleState, SpawnEventData, WeaponChangeEventData, WorldClockDto,
    WorldEnvironmentState,
};
use std::collections::HashMap;
use std::sync::RwLock;
use std::time::{SystemTime, UNIX_EPOCH};
use uuid::Uuid;

#[derive(Debug, Clone)]
pub struct MockRemoteEntity {
    pub entity_id: Uuid,
    pub display_name: String,
    pub transform: EntityTransform,
    pub health: u16,
    pub armor: u16,
    pub motion: PlayerMotionFlags,
    pub weapon_hash: u32,
    pub model_hash: u32,
    pub update_count: u64,
}

/// Headless mock `GameBackend` for automated E2E tests and multi-bot simulation
/// without launching GTA VI.
pub struct MockGameBackend {
    name: String,
    local: RwLock<LocalPlayerSample>,
    remotes: RwLock<HashMap<Uuid, MockRemoteEntity>>,
    remote_vehicles: RwLock<HashMap<u64, RemoteVehicleState>>,
    world_environment: RwLock<Option<WorldEnvironmentState>>,
    notifications: RwLock<Vec<String>>,
    nui_focus: RwLock<(bool, bool)>,
    pending_events: RwLock<Vec<GameEvent>>,
}

impl MockGameBackend {
    pub fn new(name: impl Into<String>, initial_local: LocalPlayerSample) -> Self {
        Self {
            name: name.into(),
            local: RwLock::new(initial_local),
            remotes: RwLock::new(HashMap::new()),
            remote_vehicles: RwLock::new(HashMap::new()),
            world_environment: RwLock::new(None),
            notifications: RwLock::new(Vec::new()),
            nui_focus: RwLock::new((false, false)),
            pending_events: RwLock::new(Vec::new()),
        }
    }

    pub fn push_event(&self, event: GameEvent) {
        self.pending_events.write().unwrap().push(event);
    }

    pub fn simulate_spawn(&self) {
        let local = *self.local.read().unwrap();
        if let Ok(ev) = GameEvent::with_typed_payload(
            GameEventKind::OnSpawn,
            now_unix_ms(),
            &SpawnEventData {
                position: local.transform.position,
                heading: local.transform.heading,
                health: local.health,
                armor: local.armor,
                ped_handle: 1,
            },
        ) {
            self.push_event(ev);
        }
    }

    pub fn simulate_hit_and_damage(&self, health_loss: u16, armor_loss: u16) {
        let mut local = self.local.write().unwrap();
        let prev_health = local.health;
        let prev_armor = local.armor;
        let actual_armor_loss = armor_loss.min(prev_armor);
        let actual_health_loss = health_loss.min(prev_health);
        local.armor = prev_armor.saturating_sub(actual_armor_loss);
        local.health = prev_health.saturating_sub(actual_health_loss);
        let fatal = prev_health > 0 && local.health == 0;
        let pos = local.transform.position;
        let new_health = local.health;
        let new_armor = local.armor;
        drop(local);

        let ts = now_unix_ms();
        let total = actual_health_loss.saturating_add(actual_armor_loss);
        if total > 0 {
            if let Ok(hit) = GameEvent::with_typed_payload(
                GameEventKind::OnTakeHit,
                ts,
                &HitEventData {
                    total_damage: total,
                    new_health,
                    new_armor,
                    position: pos,
                    body_part: 0,
                },
            ) {
                self.push_event(hit);
            }
            if let Ok(dmg) = GameEvent::with_typed_payload(
                GameEventKind::OnTakeDamage,
                ts,
                &DamageEventData {
                    health_loss: actual_health_loss,
                    armor_loss: actual_armor_loss,
                    new_health,
                    new_armor,
                    fatal,
                    position: pos,
                },
            ) {
                self.push_event(dmg);
            }
            if fatal {
                if let Ok(die) = GameEvent::with_typed_payload(
                    GameEventKind::OnDie,
                    ts,
                    &DeathEventData {
                        position: pos,
                        last_health: prev_health,
                        last_armor: prev_armor,
                    },
                ) {
                    self.push_event(die);
                }
            }
        }
    }

    pub fn simulate_respawn(&self, health: u16, armor: u16) {
        let mut local = self.local.write().unwrap();
        local.health = health;
        local.armor = armor;
        let pos = local.transform.position;
        let heading = local.transform.heading;
        drop(local);

        if let Ok(ev) = GameEvent::with_typed_payload(
            GameEventKind::OnRespawn,
            now_unix_ms(),
            &SpawnEventData {
                position: pos,
                heading,
                health,
                armor,
                ped_handle: 2,
            },
        ) {
            self.push_event(ev);
        }
    }

    pub fn set_local_player(&self, sample: LocalPlayerSample) {
        *self.local.write().unwrap() = sample;
    }

    pub fn remote_entities(&self) -> HashMap<Uuid, MockRemoteEntity> {
        self.remotes.read().unwrap().clone()
    }

    pub fn remote_vehicles(&self) -> HashMap<u64, RemoteVehicleState> {
        self.remote_vehicles.read().unwrap().clone()
    }

    pub fn world_environment(&self) -> Option<WorldEnvironmentState> {
        self.world_environment.read().unwrap().clone()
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
                motion: PlayerMotionFlags::default(),
                weapon_hash: 0,
                model_hash: 0,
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

    fn update_remote_entity_state(&self, state: &sixm_protocol::RemoteEntityState) {
        if let Some(ent) = self.remotes.write().unwrap().get_mut(&state.entity_id) {
            ent.transform = state.transform;
            ent.health = state.health;
            ent.armor = state.armor;
            ent.motion = state.motion;
            ent.weapon_hash = state.weapon_hash;
            ent.model_hash = state.model_hash;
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

    fn sync_remote_vehicles(&self, vehicles: &[RemoteVehicleState]) {
        let mut g = self.remote_vehicles.write().unwrap();
        g.clear();
        for v in vehicles {
            g.insert(v.net_id, v.clone());
        }
    }

    fn apply_world_environment(&self, env: &WorldEnvironmentState) {
        *self.world_environment.write().unwrap() = Some(env.clone());
    }

    fn drain_events(&self) -> Vec<GameEvent> {
        let mut guard = self.pending_events.write().unwrap();
        std::mem::take(&mut *guard)
    }

    fn read_local_telemetry(&self) -> Option<PlayerTelemetrySnapshot> {
        let local = *self.local.read().unwrap();
        let vx = local.transform.velocity.x;
        let vy = local.transform.velocity.y;
        let vz = local.transform.velocity.z;
        let speed = (vx * vx + vy * vy + vz * vz).sqrt();
        Some(PlayerTelemetrySnapshot {
            position: local.transform.position,
            velocity: local.transform.velocity,
            speed_mps: speed,
            heading: local.transform.heading,
            health: local.health,
            armor: local.armor,
            wanted_level: 0,
            weapon_hash: 0,
            motion: PlayerMotionFlags {
                is_idle: speed < 0.05,
                is_still: speed < 0.05,
                is_stopped: speed < 0.05,
                is_running: speed >= 0.05,
                ..Default::default()
            },
            world_clock: WorldClockDto {
                hours: 12,
                minutes: 0,
                seconds: 0,
            },
            ped_handle_hex: "0x0000000000000000:0000000000000001".into(),
            tick: 1,
            timestamp_ms: now_unix_ms(),
            ..Default::default()
        })
    }

    fn execute_admin_action(&self, action: AdminAction) {
        let ts = now_unix_ms();
        match action {
            AdminAction::SetHealth { health } => {
                let mut local = self.local.write().unwrap();
                local.health = health;
            }
            AdminAction::ApplyDamage {
                health_damage,
                armor_damage,
            } => {
                self.simulate_hit_and_damage(health_damage, armor_damage);
            }
            AdminAction::TaskJump => {
                let local = *self.local.read().unwrap();
                if let Ok(ev) = GameEvent::with_typed_payload(
                    GameEventKind::OnJump,
                    ts,
                    &CharacterStateEventData {
                        position: local.transform.position,
                        heading: local.transform.heading,
                        state: "jump".into(),
                        ped_handle: 1,
                    },
                ) {
                    self.push_event(ev);
                }
            }
            AdminAction::SetCurrentWeapon { weapon_hash, .. } => {
                let local = *self.local.read().unwrap();
                if let Ok(ev) = GameEvent::with_typed_payload(
                    GameEventKind::OnWeaponChange,
                    ts,
                    &WeaponChangeEventData {
                        old_weapon_hash: 0,
                        new_weapon_hash: weapon_hash,
                        position: local.transform.position,
                        ped_handle: 1,
                    },
                ) {
                    self.push_event(ev);
                }
            }
            AdminAction::SetVelocity { velocity } => {
                self.local.write().unwrap().transform.velocity = velocity;
            }
            AdminAction::SpawnVehicle {
                model_hash,
                mod_hashes,
                probe_id,
                ..
            } => {
                self.push_event(GameEvent::custom(
                    "probe_result",
                    ts,
                    serde_json::json!({
                        "probe_id": probe_id.unwrap_or_default(),
                        "domain": "vehicle",
                        "target_hash": format!("0x{:08x}", model_hash),
                        "accepted_mods": mod_hashes.iter().map(|h| format!("0x{:08x}", h)).collect::<Vec<_>>(),
                        "rejected_mods": Vec::<String>::new(),
                        "ok": true,
                    }),
                ));
            }
            AdminAction::DeleteSpawnedVehicle => {
                self.push_event(GameEvent::custom(
                    "vehicle_deleted",
                    ts,
                    serde_json::json!({ "ok": true }),
                ));
            }
            AdminAction::GiveWeaponWithMods {
                weapon_hash,
                attachment_hashes,
                probe_id,
                ..
            } => {
                let local = *self.local.read().unwrap();
                if let Ok(ev) = GameEvent::with_typed_payload(
                    GameEventKind::OnWeaponChange,
                    ts,
                    &WeaponChangeEventData {
                        old_weapon_hash: 0,
                        new_weapon_hash: weapon_hash,
                        position: local.transform.position,
                        ped_handle: 1,
                    },
                ) {
                    self.push_event(ev);
                }
                self.push_event(GameEvent::custom(
                    "probe_result",
                    ts,
                    serde_json::json!({
                        "probe_id": probe_id.unwrap_or_default(),
                        "domain": "weapon",
                        "target_hash": format!("0x{:08x}", weapon_hash),
                        "accepted_mods": attachment_hashes.iter().map(|h| format!("0x{:08x}", h)).collect::<Vec<_>>(),
                        "rejected_mods": Vec::<String>::new(),
                        "ok": true,
                    }),
                ));
            }
            AdminAction::EquipApparel {
                item_hashes,
                probe_id,
            } => {
                self.push_event(GameEvent::custom(
                    "probe_result",
                    ts,
                    serde_json::json!({
                        "probe_id": probe_id.unwrap_or_default(),
                        "domain": "apparel",
                        "accepted_mods": item_hashes.iter().map(|h| format!("0x{:08x}", h)).collect::<Vec<_>>(),
                        "rejected_mods": Vec::<String>::new(),
                        "ok": true,
                    }),
                ));
            }
            _ => {}
        }
    }
}

fn now_unix_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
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
