use sixm_client_core::LocalPlayerSample;
use sixm_protocol::{
    CharacterStateEventData, DamageEventData, DeathEventData, GameEvent, GameEventKind,
    HitEventData, SpawnEventData, VehicleEventData, WantedLevelEventData, WeaponChangeEventData,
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

/// Per-tick character animation, locomotion, combat, vehicle & law state flags sampled from RAGE 9 natives.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CharacterStateFlags {
    pub is_ragdoll: bool,
    pub is_swimming: bool,
    pub is_in_air: bool,
    pub is_still: bool,
    pub is_stopped: bool,
    pub is_cutscene: bool,
    pub is_running: bool,
    pub is_sprinting: bool,
    pub is_jumping: bool,
    pub is_shooting: bool,
    pub is_in_vehicle: bool,
    pub wanted_level: u8,
    pub weapon_hash: u32,
}

/// Deterministic per-tick player lifecycle & combat detector (CON-6).
/// Runs on every `script_tick` sample (`PLAYER_PED_ID`, `GET_ENTITY_COORDS`,
/// `GET_ENTITY_HEALTH`, `GET_PED_ARMOUR_ON_BODY_PART`, `IS_PED_RAGDOLL`,
/// `IS_PED_SWIMMING`, `IS_ENTITY_IN_AIR`, `IS_PED_STILL`, `IS_PED_STOPPED`)
/// and emits edge-triggered `GameEvent`s without firing duplicates on steady-state ticks.
pub struct PlayerLifecycleTracker {
    started: bool,
    last_ped_handle: Option<i32>,
    last_health: u16,
    last_armor: u16,
    is_dead: bool,
    is_idle: bool,
    idle_streak: u32,
    idle_since_ms: Option<i64>,
    is_ragdoll: bool,
    is_swimming: bool,
    is_in_air: bool,
    is_running: bool,
    is_sprinting: bool,
    is_jumping: bool,
    is_shooting: bool,
    is_in_vehicle: bool,
    last_wanted_level: Option<u8>,
    last_weapon_hash: Option<u32>,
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
            is_idle: false,
            idle_streak: 0,
            idle_since_ms: None,
            is_ragdoll: false,
            is_swimming: false,
            is_in_air: false,
            is_running: false,
            is_sprinting: false,
            is_jumping: false,
            is_shooting: false,
            is_in_vehicle: false,
            last_wanted_level: None,
            last_weapon_hash: None,
            buffer: VecDeque::with_capacity(64),
        }
    }

    pub fn is_idle(&self) -> bool {
        self.is_idle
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
        if ped_handle == 0 {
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

    /// Observes character animation / movement physics flags and emits edge-triggered
    /// `OnIdle`, `OnRagdoll`, `OnSwim`, and `OnFly` events.
    pub fn observe_character_state(
        &mut self,
        ped_handle: i32,
        sample: LocalPlayerSample,
        flags: CharacterStateFlags,
    ) {
        if ped_handle == 0 || self.is_dead {
            self.idle_streak = 0;
            self.idle_since_ms = None;
            self.is_idle = false;
            return;
        }
        let ts = now_unix_ms();
        let pos = sample.transform.position;
        let heading = sample.transform.heading;

        if flags.is_ragdoll && !self.is_ragdoll {
            if let Ok(ev) = GameEvent::with_typed_payload(
                GameEventKind::OnRagdoll,
                ts,
                &CharacterStateEventData {
                    position: pos,
                    heading,
                    state: "ragdoll".into(),
                    ped_handle,
                },
            ) {
                self.push_event(ev);
            }
        }
        self.is_ragdoll = flags.is_ragdoll;

        if flags.is_swimming && !self.is_swimming {
            if let Ok(ev) = GameEvent::with_typed_payload(
                GameEventKind::OnSwim,
                ts,
                &CharacterStateEventData {
                    position: pos,
                    heading,
                    state: "swim".into(),
                    ped_handle,
                },
            ) {
                self.push_event(ev);
            }
        }
        self.is_swimming = flags.is_swimming;

        if flags.is_in_air && !self.is_in_air {
            if let Ok(ev) = GameEvent::with_typed_payload(
                GameEventKind::OnFly,
                ts,
                &CharacterStateEventData {
                    position: pos,
                    heading,
                    state: "fly".into(),
                    ped_handle,
                },
            ) {
                self.push_event(ev);
            }
        }
        self.is_in_air = flags.is_in_air;

        if flags.is_jumping && !self.is_jumping {
            if let Ok(ev) = GameEvent::with_typed_payload(
                GameEventKind::OnJump,
                ts,
                &CharacterStateEventData {
                    position: pos,
                    heading,
                    state: "jump".into(),
                    ped_handle,
                },
            ) {
                self.push_event(ev);
            }
        }
        self.is_jumping = flags.is_jumping;

        if flags.is_running && !self.is_running {
            if let Ok(ev) = GameEvent::with_typed_payload(
                GameEventKind::OnRun,
                ts,
                &CharacterStateEventData {
                    position: pos,
                    heading,
                    state: "run".into(),
                    ped_handle,
                },
            ) {
                self.push_event(ev);
            }
        }
        self.is_running = flags.is_running;

        if flags.is_sprinting && !self.is_sprinting {
            if let Ok(ev) = GameEvent::with_typed_payload(
                GameEventKind::OnSprint,
                ts,
                &CharacterStateEventData {
                    position: pos,
                    heading,
                    state: "sprint".into(),
                    ped_handle,
                },
            ) {
                self.push_event(ev);
            }
        }
        self.is_sprinting = flags.is_sprinting;

        if flags.is_shooting && !self.is_shooting {
            if let Ok(ev) = GameEvent::with_typed_payload(
                GameEventKind::OnShoot,
                ts,
                &CharacterStateEventData {
                    position: pos,
                    heading,
                    state: "shoot".into(),
                    ped_handle,
                },
            ) {
                self.push_event(ev);
            }
        }
        self.is_shooting = flags.is_shooting;

        if flags.is_in_vehicle && !self.is_in_vehicle {
            if let Ok(ev) = GameEvent::with_typed_payload(
                GameEventKind::OnEnterVehicle,
                ts,
                &VehicleEventData {
                    in_vehicle: true,
                    position: pos,
                    heading,
                    ped_handle,
                },
            ) {
                self.push_event(ev);
            }
        } else if !flags.is_in_vehicle && self.is_in_vehicle {
            if let Ok(ev) = GameEvent::with_typed_payload(
                GameEventKind::OnExitVehicle,
                ts,
                &VehicleEventData {
                    in_vehicle: false,
                    position: pos,
                    heading,
                    ped_handle,
                },
            ) {
                self.push_event(ev);
            }
        }
        self.is_in_vehicle = flags.is_in_vehicle;

        if let Some(prev_wanted) = self.last_wanted_level {
            if prev_wanted != flags.wanted_level {
                if let Ok(ev) = GameEvent::with_typed_payload(
                    GameEventKind::OnWantedLevelChange,
                    ts,
                    &WantedLevelEventData {
                        old_level: prev_wanted,
                        new_level: flags.wanted_level,
                        position: pos,
                        ped_handle,
                    },
                ) {
                    self.push_event(ev);
                }
            }
        }
        self.last_wanted_level = Some(flags.wanted_level);

        if let Some(prev_weapon) = self.last_weapon_hash {
            if prev_weapon != flags.weapon_hash {
                if let Ok(ev) = GameEvent::with_typed_payload(
                    GameEventKind::OnWeaponChange,
                    ts,
                    &WeaponChangeEventData {
                        old_weapon_hash: prev_weapon,
                        new_weapon_hash: flags.weapon_hash,
                        position: pos,
                        ped_handle,
                    },
                ) {
                    self.push_event(ev);
                }
            }
        }
        self.last_weapon_hash = Some(flags.weapon_hash);

        let idle_candidate = !flags.is_cutscene
            && !flags.is_ragdoll
            && !flags.is_swimming
            && !flags.is_in_air
            && !flags.is_running
            && !flags.is_sprinting
            && !flags.is_jumping
            && (flags.is_still || flags.is_stopped);

        if idle_candidate {
            self.idle_streak = self.idle_streak.saturating_add(1);
            let since = *self.idle_since_ms.get_or_insert(ts);
            if self.idle_streak >= 10 && ts.saturating_sub(since) >= 500 && !self.is_idle {
                self.is_idle = true;
                if let Ok(ev) = GameEvent::with_typed_payload(
                    GameEventKind::OnIdle,
                    ts,
                    &CharacterStateEventData {
                        position: pos,
                        heading,
                        state: "idle".into(),
                        ped_handle,
                    },
                ) {
                    self.push_event(ev);
                }
            }
        } else {
            self.idle_streak = 0;
            self.idle_since_ms = None;
            self.is_idle = false;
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
