use sixm_protocol::{
    AdminAction, EntityTransform, GameEvent, PlayerMotionFlags, PlayerTelemetrySnapshot,
    RemoteEntityState, RemoteVehicleState, Vec3, WorldEnvironmentState,
};
use uuid::Uuid;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LocalPlayerSample {
    pub transform: EntityTransform,
    pub health: u16,
    pub armor: u16,
    pub motion: PlayerMotionFlags,
    pub weapon_hash: u32,
    pub model_hash: u32,
}

impl Default for LocalPlayerSample {
    fn default() -> Self {
        Self {
            transform: EntityTransform::default(),
            health: 100,
            armor: 0,
            motion: PlayerMotionFlags::default(),
            weapon_hash: 0,
            model_hash: 0,
        }
    }
}

/// Strictly isolated boundary between the game-agnostic Rust client backend
/// (`sixm-client-core`) and any concrete game build adapter (`sixm-adapter-mock`,
/// `sixm-adapter-vodka`, or a future `sixm-adapter-pc`).
pub trait GameBackend: Send + Sync + 'static {
    fn adapter_name(&self) -> &str;
    fn build_tag(&self) -> &str;
    fn read_local_player(&self) -> LocalPlayerSample;
    fn spawn_remote_entity(&self, entity_id: Uuid, display_name: &str, transform: EntityTransform);
    fn update_remote_entity(
        &self,
        entity_id: Uuid,
        transform: EntityTransform,
        health: u16,
        armor: u16,
    );
    /// Richer P0 remote-entity update delivering interpolated transform alongside locomotion flags,
    /// held weapon hash, and model hash. Defaults to `update_remote_entity` for backwards compatibility.
    fn update_remote_entity_state(&self, state: &RemoteEntityState) {
        self.update_remote_entity(state.entity_id, state.transform, state.health, state.armor);
    }
    fn despawn_remote_entity(&self, entity_id: Uuid);
    fn set_nui_focus(&self, has_focus: bool, has_cursor: bool);
    fn show_native_notification(&self, text: &str);

    /// Drains any pending in-game lifecycle/combat/custom callback events produced
    /// by the adapter since the previous tick (CON-6).
    fn drain_events(&self) -> Vec<GameEvent> {
        Vec::new()
    }

    /// Reads the latest full player + world telemetry snapshot (`PlayerTelemetrySnapshot`)
    /// captured by the adapter, if available.
    fn read_local_telemetry(&self) -> Option<PlayerTelemetrySnapshot> {
        None
    }

    /// Requests teleporting the local player ped to `position` (and optional `heading`).
    /// When `wait_for_idle` is true, the adapter defers teleport until the character enters `OnIdle`.
    fn teleport_local(&self, _position: Vec3, _heading: Option<f32>, _wait_for_idle: bool) {}

    /// Executes an authoritative server-dispatched `AdminAction` on the local game adapter.
    fn execute_admin_action(&self, _action: AdminAction) {}

    /// Synchronizes nearby networked vehicles (spawn/interpolate/occupants/despawn) on the adapter.
    fn sync_remote_vehicles(&self, _vehicles: &[RemoteVehicleState]) {}

    /// Applies authoritative server world clock & weather (`WorldEnvironmentState`).
    fn apply_world_environment(&self, _env: &WorldEnvironmentState) {}
}
