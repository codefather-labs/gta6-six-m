use sixm_client_core::LocalPlayerSample;
use sixm_protocol::{
    DamageEventData, DeathEventData, GameEvent, GameEventKind, HitEventData, SpawnEventData,
};
use std::collections::VecDeque;
use std::time::{SystemTime, UNIX_EPOCH};

/// Bounded capacity for pending adapter-side events to prevent unbounded growth
/// if the game ticks faster than the Tokio network pump drains them.
pub const MAX_BUFFERED_EVENTS: usize = 512;

/// Extension point for native RAGE 9 polling event queues (`rage::fwEvent` / `CGameEvent`,
/// e.g. `SCRIPT::GET_NUMBER_OF_EVENTS` / `GET_EVENT_AT_INDEX` / `GET_EVENT_DATA`)
/// as additional `1.0.2.1` handler RVAs are verified (CON-6).
pub trait NativeEventTap: Send + Sync {
    fn tap_name(&self) -> &'static str;
    fn poll_native_events(&self) -> Vec<GameEvent>;
}

pub struct NoopNativeEventTap;

impl NativeEventTap for NoopNativeEventTap {
    fn tap_name(&self) -> &'static str {
        "noop-rage9-event-tap"
    }

    fn poll_native_events(&self) -> Vec<GameEvent> {
        Vec::new()
    }
}

/// Deterministic per-tick player lifecycle & combat detector (CON-6).
/// Runs on every `script_tick` sample (`PLAYER_PED_ID`, `GET_ENTITY_COORDS`,
/// `GET_ENTITY_HEALTH`, `GET_PED_ARMOUR_ON_BODY_PART`) and emits edge-triggered
/// `GameEvent`s without firing duplicates on steady-state ticks.
pub struct PlayerLifecycleTracker {
    started: bool,
    last_ped_handle: Option<i32>,
    last_health: u16,
    last_armor: u16,
    is_dead: bool,
    buffer: VecDeque<GameEvent>,
}

impl Default for PlayerLifecycleTracker {
    fn default() -> Self {
        Self::new()
    }
}

impl PlayerLifecycleTracker {
    pub fn new() -> Self {
        Self {
            started: false,
            last_ped_handle: None,
            last_health: 0,
            last_armor: 0,
            is_dead: false,
            buffer: VecDeque::with_capacity(64),
        }
    }

    pub fn push_event(&mut self, event: GameEvent) {
        if self.buffer.len() >= MAX_BUFFERED_EVENTS {
            self.buffer.pop_front();
        }
        self.buffer.push_back(event);
    }

    pub fn record_start(&mut self, adapter_name: &str, build_tag: &str) {
        if self.started {
            return;
        }
        self.started = true;
        self.push_event(GameEvent::new(
            GameEventKind::OnStart,
            now_unix_ms(),
            serde_json::json!({
                "adapter_name": adapter_name,
                "build_tag": build_tag,
            }),
        ));
    }

    /// Observes the current tick's local ped handle + health/armor/transform sample
    /// and emits edge-triggered `OnSpawn`, `OnTakeHit`, `OnTakeDamage`, `OnDie`, `OnRespawn`.
    pub fn observe_local_player(&mut self, ped_handle: i32, sample: LocalPlayerSample) {
        if ped_handle <= 0 {
            return;
        }
        let ts = now_unix_ms();
        let pos = sample.transform.position;
        let heading = sample.transform.heading;

        match self.last_ped_handle {
            None => {
                // First valid ped observed -> OnSpawn
                self.last_ped_handle = Some(ped_handle);
                self.last_health = sample.health;
                self.last_armor = sample.armor;
                self.is_dead = sample.health == 0;
                if let Ok(ev) = GameEvent::with_typed_payload(
                    GameEventKind::OnSpawn,
                    ts,
                    &SpawnEventData {
                        position: pos,
                        heading,
                        health: sample.health,
                        armor: sample.armor,
                        ped_handle,
                    },
                ) {
                    self.push_event(ev);
                }
            }
            Some(prev_ped) => {
                if self.is_dead && sample.health > 0 {
                    // Transitioned from dead -> alive -> OnRespawn
                    self.is_dead = false;
                    self.last_ped_handle = Some(ped_handle);
                    self.last_health = sample.health;
                    self.last_armor = sample.armor;
                    if let Ok(ev) = GameEvent::with_typed_payload(
                        GameEventKind::OnRespawn,
                        ts,
                        &SpawnEventData {
                            position: pos,
                            heading,
                            health: sample.health,
                            armor: sample.armor,
                            ped_handle,
                        },
                    ) {
                        self.push_event(ev);
                    }
                    return;
                }

                if prev_ped != ped_handle && !self.is_dead {
                    // Ped handle swapped (e.g., model switch / fresh spawn) -> OnSpawn
                    self.last_ped_handle = Some(ped_handle);
                    self.last_health = sample.health;
                    self.last_armor = sample.armor;
                    self.is_dead = sample.health == 0;
                    if let Ok(ev) = GameEvent::with_typed_payload(
                        GameEventKind::OnSpawn,
                        ts,
                        &SpawnEventData {
                            position: pos,
                            heading,
                            health: sample.health,
                            armor: sample.armor,
                            ped_handle,
                        },
                    ) {
                        self.push_event(ev);
                    }
                    return;
                }

                // Check for hit / damage / death transitions
                let health_loss = self.last_health.saturating_sub(sample.health);
                let armor_loss = self.last_armor.saturating_sub(sample.armor);
                let total_damage = health_loss.saturating_add(armor_loss);
                let fatal = !self.is_dead && self.last_health > 0 && sample.health == 0;

                if total_damage > 0 {
                    if let Ok(hit) = GameEvent::with_typed_payload(
                        GameEventKind::OnTakeHit,
                        ts,
                        &HitEventData {
                            total_damage,
                            new_health: sample.health,
                            new_armor: sample.armor,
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
                            health_loss,
                            armor_loss,
                            new_health: sample.health,
                            new_armor: sample.armor,
                            fatal,
                            position: pos,
                        },
                    ) {
                        self.push_event(dmg);
                    }
                }

                if fatal {
                    let prev_hp = self.last_health;
                    let prev_arm = self.last_armor;
                    self.is_dead = true;
                    if let Ok(die) = GameEvent::with_typed_payload(
                        GameEventKind::OnDie,
                        ts,
                        &DeathEventData {
                            position: pos,
                            last_health: prev_hp,
                            last_armor: prev_arm,
                        },
                    ) {
                        self.push_event(die);
                    }
                }

                self.last_ped_handle = Some(ped_handle);
                self.last_health = sample.health;
                self.last_armor = sample.armor;
            }
        }
    }

    pub fn drain_events(&mut self) -> Vec<GameEvent> {
        self.buffer.drain(..).collect()
    }
}

fn now_unix_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}
