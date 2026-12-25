use sixm_protocol::{AdminAction, EntityTransform, GameEvent, PlayerTelemetrySnapshot, Vec3};
use uuid::Uuid;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LocalPlayerSample {
    pub transform: EntityTransform,
    pub health: u16,
    pub armor: u16,
}

impl Default for LocalPlayerSample {
    fn default() -> Self {
        Self {
            transform: EntityTransform::default(),
            health: 100,
            armor: 0,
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
}
