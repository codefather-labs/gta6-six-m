use crate::driver::{select_driver, DriverSelection, ScarlettDriver};
use crate::guard::CircuitBreaker;
use crate::queue::{GameTickCommand, TickCommandQueue};
use crate::signatures::scarlett_1_0_2_1::SCARLETT_PROFILE;
use sixm_client_core::{GameBackend, LocalPlayerSample};
use sixm_protocol::{EntityTransform, GameEvent};
use std::collections::HashMap;
use std::sync::RwLock;
use uuid::Uuid;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AdapterMode {
    /// Safe diagnostic/telemetry mode when native hooks are not yet attached
    /// (or when loaded in the standalone DLL test harness outside VODKA).
    DiagnosticFallback,
    /// Active hook mode once Scarlett/VISE native addresses are bound.
    HooksActive,
}

#[derive(Debug, Clone)]
pub struct VodkaRemoteMirror {
    pub display_name: String,
    pub transform: EntityTransform,
    pub health: u16,
    pub armor: u16,
    pub motion: sixm_protocol::PlayerMotionFlags,
    pub weapon_hash: u32,
    pub model_hash: u32,
}

/// Swappable `GameBackend` implementation for `Game/game_scarlett_master.exe` under VODKA.
/// Uses `TickCommandQueue` (bounded + coalesced), `CircuitBreaker`, and `ScarlettDriver`.
pub struct VodkaGameBackend {
    mode: RwLock<AdapterMode>,
    driver: RwLock<Box<dyn ScarlettDriver>>,
    breaker: CircuitBreaker,
    queue: TickCommandQueue,
    local_sample: RwLock<LocalPlayerSample>,
    remotes: RwLock<HashMap<Uuid, VodkaRemoteMirror>>,
    nui_focus: RwLock<(bool, bool)>,
}

impl Default for VodkaGameBackend {
    fn default() -> Self {
        Self::with_selection(DriverSelection::from_env())
    }
}

impl VodkaGameBackend {
    pub fn new(mode: AdapterMode) -> Self {
        let sel = match mode {
            AdapterMode::DiagnosticFallback => DriverSelection::Fallback,
            AdapterMode::HooksActive => DriverSelection::Auto,
        };
        Self::with_selection(sel)
    }

    pub fn with_selection(selection: DriverSelection) -> Self {
        let driver = select_driver(selection);
        let mode = if driver.is_live_hooked() {
            AdapterMode::HooksActive
        } else {
            AdapterMode::DiagnosticFallback
        };
        Self {
            mode: RwLock::new(mode),
            driver: RwLock::new(driver),
            breaker: CircuitBreaker::new(),
            queue: TickCommandQueue::new(1024),
            local_sample: RwLock::new(LocalPlayerSample::default()),
            remotes: RwLock::new(HashMap::new()),
            nui_focus: RwLock::new((false, false)),
        }
    }

    /// Attempts to upgrade from `DiagnosticFallback` to a live hooked driver once VODKA
    /// finishes mapping `game_scarlett_master.exe` (~1-3s after `.asi` `DllMain`).
    pub fn try_upgrade_live_driver(&self, selection: DriverSelection) -> bool {
        if selection == DriverSelection::Fallback
            || self.breaker.is_tripped()
            || *self.mode.read().unwrap() == AdapterMode::HooksActive
        {
            return false;
        }
        let candidate = select_driver(selection);
        if candidate.is_live_hooked() {
            let name = candidate.driver_name();
            *self.driver.write().unwrap() = candidate;
            *self.mode.write().unwrap() = AdapterMode::HooksActive;
            crate::append_log_line(&format!(
                "[sixm-adapter-vodka] deferred live attach SUCCEEDED driver={name} mode=HooksActive"
            ));
            return true;
        }
        false
    }

    pub fn mode(&self) -> AdapterMode {
        if self.breaker.is_tripped() {
            return AdapterMode::DiagnosticFallback;
        }
        *self.mode.read().unwrap()
    }

    pub fn driver_name(&self) -> &'static str {
        if self.breaker.is_tripped() {
            "diagnostic-fallback (breaker-tripped)"
        } else {
            self.driver.read().unwrap().driver_name()
        }
    }

    pub fn remote_count(&self) -> usize {
        self.remotes.read().unwrap().len()
    }

    pub fn breaker(&self) -> &CircuitBreaker {
        &self.breaker
    }

    /// Drains up to `max_commands` from the bounded `Tokio -> GameTick` queue and executes
    /// them on the game script thread (guarded by `CircuitBreaker`).
    pub fn pump_game_tick(&self, max_commands: usize) -> usize {
        let batch = self.queue.drain_batch(max_commands);
        let count = batch.len();
        for cmd in &batch {
            match cmd {
                GameTickCommand::SpawnRemote {
                    entity_id,
                    display_name,
                    transform,
                } => {
                    self.remotes.write().unwrap().insert(
                        *entity_id,
                        VodkaRemoteMirror {
                            display_name: display_name.clone(),
                            transform: *transform,
                            health: 100,
                            armor: 0,
                            motion: sixm_protocol::PlayerMotionFlags::default(),
                            weapon_hash: 0,
                            model_hash: 0,
                        },
                    );
                }
                GameTickCommand::UpdateRemote {
                    entity_id,
                    transform,
                    health,
                    armor,
                    motion,
                    weapon_hash,
                    model_hash,
                    ..
                } => {
                    if let Some(ent) = self.remotes.write().unwrap().get_mut(entity_id) {
                        ent.transform = *transform;
                        ent.health = *health;
                        ent.armor = *armor;
                        ent.motion = *motion;
                        ent.weapon_hash = *weapon_hash;
                        ent.model_hash = *model_hash;
                    }
                }
                GameTickCommand::DespawnRemote { entity_id } => {
                    self.remotes.write().unwrap().remove(entity_id);
                }
                GameTickCommand::SetNuiFocus {
                    has_focus,
                    has_cursor,
                } => {
                    *self.nui_focus.write().unwrap() = (*has_focus, *has_cursor);
                }
                GameTickCommand::TeleportLocal {
                    position,
                    heading,
                    ..
                } => {
                    let mut sample = self.local_sample.write().unwrap();
                    sample.transform.position = *position;
                    if let Some(h) = heading {
                        sample.transform.heading = *h;
                    }
                }
                GameTickCommand::AdminAction(_)
                | GameTickCommand::SyncVehicles(_)
                | GameTickCommand::ApplyWorldEnvironment(_) => {}
            }
        }
        if self
            .breaker
            .run_guarded(std::panic::AssertUnwindSafe(|| {
                let drv = self.driver.read().unwrap();
                drv.apply_tick_commands(&batch);
            }))
            .is_none()
        {
            *self.mode.write().unwrap() = AdapterMode::DiagnosticFallback;
        }
        count
    }
}

impl GameBackend for VodkaGameBackend {
    fn adapter_name(&self) -> &str {
        "vodka-scarlett"
    }

    fn build_tag(&self) -> &str {
        SCARLETT_PROFILE.build_tag
    }

    fn read_local_player(&self) -> LocalPlayerSample {
        let fallback = *self.local_sample.read().unwrap();
        self.breaker
            .run_guarded(std::panic::AssertUnwindSafe(|| {
                let drv = self.driver.read().unwrap();
                drv.read_local_sample(fallback)
            }))
            .unwrap_or(fallback)
    }

    fn spawn_remote_entity(&self, entity_id: Uuid, display_name: &str, transform: EntityTransform) {
        self.queue
            .push_spawn(entity_id, display_name.to_string(), transform);
    }

    fn update_remote_entity(
        &self,
        entity_id: Uuid,
        transform: EntityTransform,
        health: u16,
        armor: u16,
    ) {
        self.queue.push_update(entity_id, transform, health, armor);
    }

    fn update_remote_entity_state(&self, state: &sixm_protocol::RemoteEntityState) {
        self.queue.push_update_full(
            state.entity_id,
            state.transform,
            state.health,
            state.armor,
            state.motion,
            state.weapon_hash,
            state.model_hash,
            state.appearance.clone(),
        );
    }

    fn despawn_remote_entity(&self, entity_id: Uuid) {
        self.queue.push_despawn(entity_id);
    }

    fn set_nui_focus(&self, has_focus: bool, has_cursor: bool) {
        self.queue.push_focus(has_focus, has_cursor);
    }

    fn show_native_notification(&self, text: &str) {
        tracing::info!(target: "sixm_adapter_vodka", "native_notification: {text}");
    }

    fn drain_events(&self) -> Vec<GameEvent> {
        self.breaker
            .run_guarded(std::panic::AssertUnwindSafe(|| {
                let drv = self.driver.read().unwrap();
                drv.drain_events()
            }))
            .unwrap_or_default()
    }

    fn read_local_telemetry(&self) -> Option<sixm_protocol::PlayerTelemetrySnapshot> {
        self.breaker
            .run_guarded(std::panic::AssertUnwindSafe(|| {
                let drv = self.driver.read().unwrap();
                drv.read_local_telemetry()
            }))
            .flatten()
    }

    fn teleport_local(&self, position: sixm_protocol::Vec3, heading: Option<f32>, wait_for_idle: bool) {
        self.queue.push_teleport(position, heading, wait_for_idle);
    }

    fn execute_admin_action(&self, action: sixm_protocol::AdminAction) {
        self.queue.push_admin_action(action);
    }

    fn sync_remote_vehicles(&self, vehicles: &[sixm_protocol::RemoteVehicleState]) {
        self.queue.push_sync_vehicles(vehicles.to_vec());
    }

    fn apply_world_environment(&self, env: &sixm_protocol::WorldEnvironmentState) {
        self.queue.push_world_environment(env.clone());
    }
}
