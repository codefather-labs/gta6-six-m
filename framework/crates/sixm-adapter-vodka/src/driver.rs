use crate::detour::X64TrampolineDetour;
use crate::events::{CharacterStateFlags, NativeEventTap, NoopNativeEventTap, PlayerLifecycleTracker};
use crate::guard::locate_scarlett_image_base;
use crate::natives::{DirectRvaNativeInvoker, EntityHandle128, NativeContext, NativeId, NativeInvoker};
use crate::queue::GameTickCommand;
use crate::signatures::scarlett_1_0_2_1::{
    SCARLETT_HOOK_SLOTS, SCARLETT_PROFILE, SCRIPT_TICK_PATCH_LEN, SCRIPT_TICK_PROLOGUE,
    SCRIPT_TICK_RVA,
};
use sixm_client_core::LocalPlayerSample;
use sixm_protocol::{
    AdminAction, EntityTransform, GameEvent, PlayerMotionFlags, PlayerTelemetrySnapshot,
    RemoteVehicleState, Vec3, WorldClockDto,
};
use std::cell::Cell;
use std::collections::HashMap;
use std::ffi::{c_char, c_void, CStr};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;
use uuid::Uuid;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DriverSelection {
    Auto,
    Vise,
    Direct,
    Fallback,
}

impl DriverSelection {
    pub fn from_env() -> Self {
        match std::env::var("RP_VODKA_DRIVER")
            .unwrap_or_else(|_| "auto".into())
            .to_ascii_lowercase()
            .as_str()
        {
            "vise" => Self::Vise,
            "direct" => Self::Direct,
            "fallback" => Self::Fallback,
            _ => Self::Auto,
        }
    }
}

/// Internal driver boundary inside `sixm-adapter-vodka` allowing Stage 1 (VODKA)
/// and Stage 2 (launcher-independent direct Scarlett hook) to share the exact same adapter core.
pub trait ScarlettDriver: Send + Sync {
    fn driver_name(&self) -> &'static str;
    fn is_live_hooked(&self) -> bool;
    fn read_local_sample(&self, fallback: LocalPlayerSample) -> LocalPlayerSample;
    fn apply_tick_commands(&self, commands: &[GameTickCommand]);
    fn drain_events(&self) -> Vec<GameEvent> {
        Vec::new()
    }
    fn read_local_telemetry(&self) -> Option<PlayerTelemetrySnapshot> {
        None
    }
}

pub struct DiagnosticFallbackDriver;

impl ScarlettDriver for DiagnosticFallbackDriver {
    fn driver_name(&self) -> &'static str {
        "diagnostic-fallback"
    }

    fn is_live_hooked(&self) -> bool {
        false
    }

    fn read_local_sample(&self, fallback: LocalPlayerSample) -> LocalPlayerSample {
        fallback
    }

    fn apply_tick_commands(&self, _commands: &[GameTickCommand]) {}
}

pub struct VisePluginDriver {
    hooked: bool,
}

impl VisePluginDriver {
    pub fn try_probe() -> Option<Self> {
        #[cfg(windows)]
        {
            extern "system" {
                fn GetModuleHandleW(lp_module_name: *const u16) -> *mut c_void;
            }
            let wide: Vec<u16> = "vise-core.dll"
                .encode_utf16()
                .chain(std::iter::once(0))
                .collect();
            let h = unsafe { GetModuleHandleW(wide.as_ptr()) };
            if !h.is_null() {
                return Some(Self { hooked: true });
            }
        }
        None
    }
}

impl ScarlettDriver for VisePluginDriver {
    fn driver_name(&self) -> &'static str {
        "vise-plugin-abi"
    }

    fn is_live_hooked(&self) -> bool {
        self.hooked
    }

    fn read_local_sample(&self, fallback: LocalPlayerSample) -> LocalPlayerSample {
        fallback
    }

    fn apply_tick_commands(&self, _commands: &[GameTickCommand]) {}
}

#[derive(Debug, Clone, PartialEq)]
pub enum RemoteVehicleSlot {
    PendingModelLoad {
        state: RemoteVehicleState,
    },
    Spawned {
        handle: EntityHandle128,
        model_hash: u32,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub enum RemotePedSlot {
    PendingModelLoad {
        model_hash: u32,
        display_name: String,
        transform: EntityTransform,
        weapon_hash: Option<u32>,
        wait_ticks: u16,
    },
    Spawned {
        handle: EntityHandle128,
        model_hash: u32,
        weapon_hash: u32,
        was_jumping: bool,
        applied_appearance_version: u32,
    },
}

/// Verified GTA VI 1.0.2.1 human NPC ped model hash (`0x1580ce30` = `a_m_x_aa_activewear_casual_mixed_mid_00`
/// from `peds_and_animals.json`) for clean default freeroam / bot spawning.
pub const DEFAULT_JASON_MODEL_HASH: u32 = 0x1580_CE30;

/// Story-campaign script name fragments suppressed per CON-4 (leaving ambient NPCs, traffic,
/// aircraft, wildlife, and police/wanted scripts 100% active!).
const CAMPAIGN_SCRIPT_PATTERNS: &[&str] = &[
    "story",
    "mission",
    "prologue",
    "intro",
    "cutscene",
    "flow_controller",
];

pub fn is_campaign_script_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    CAMPAIGN_SCRIPT_PATTERNS.iter().any(|p| lower.contains(p))
}

#[derive(Debug, Clone)]
pub struct FreeroamBootstrapConfig {
    pub spawn_pos: Option<Vec3>,
    pub invincible: bool,
    pub suppress_campaign_scripts: bool,
}

impl Default for FreeroamBootstrapConfig {
    fn default() -> Self {
        Self {
            spawn_pos: None,
            // CON-8 AUD-C5: Never grant unilateral local godmode; invincibility is strictly server-authorized.
            invincible: false,
            suppress_campaign_scripts: true,
        }
    }
}

#[derive(Debug, Clone)]
struct PendingVehicleSpawn {
    model_hash: u64,
    position: Vec3,
    heading: f32,
    mod_kit: Option<i32>,
    mod_hashes: Vec<u32>,
    livery: Option<i32>,
    probe_id: Option<String>,
    wait_ticks: u32,
}

#[derive(Debug, Clone)]
struct PendingPedSpawn {
    model_hash64: u64,
    position: Vec3,
    heading: f32,
    #[allow(dead_code)]
    probe_id: Option<String>,
    wait_ticks: u32,
}

#[derive(Debug, Clone)]
struct PendingObjectSpawn {
    model_hash64: u64,
    position: Vec3,
    dynamic: bool,
    probe_id: Option<String>,
    wait_ticks: u32,
}

struct EngineState {
    freeroam_unlocked: bool,
    terminated_scripts: Vec<String>,
    observed_scripts: Vec<String>,
    remote_slots: HashMap<Uuid, RemotePedSlot>,
    remote_vehicles: HashMap<u64, RemoteVehicleSlot>,
    next_synthetic_handle: i32,
    tracker: PlayerLifecycleTracker,
    native_tap: Box<dyn NativeEventTap>,
    cached_local_sample: LocalPlayerSample,
    cached_telemetry: PlayerTelemetrySnapshot,
    prev_pos: Option<(Vec3, i64)>,
    last_slow_poll_ms: i64,
    cached_clock: WorldClockDto,
    cached_wanted_level: u8,
    cached_weapon_hash: u32,
    cached_local_model_hash: u64,
    tick_count: u64,
    pending_teleport: Option<(Vec3, Option<f32>, bool)>,
    pending_handler_admin: Vec<AdminAction>,
    pending_vehicle_spawns: Vec<PendingVehicleSpawn>,
    pending_ped_spawns: Vec<PendingPedSpawn>,
    pending_object_spawns: Vec<PendingObjectSpawn>,
    pending_player_model: Option<(u64, u32)>,
    post_model_delay_ticks: u8,
    pending_ground_weapon_drops: Vec<(u32, Vec3, u32)>,
    last_spawned_vehicle: Option<EntityHandle128>,
    seen_unknown_event_sigs: std::collections::HashSet<u64>,
}

/// Game-tick state machine for `DirectScarlettDriver`, generic over `NativeInvoker`
/// so the entire local-read, remote-ped streaming, invincibility, event tracking,
/// and CON-4 campaign-suppression pipeline is 100% testable headlessly via `MockNativeInvoker`
/// and runs live on `script_tick`.
pub struct DirectScarlettEngine<I: NativeInvoker> {
    invoker: I,
    config: FreeroamBootstrapConfig,
    state: Mutex<EngineState>,
}

impl<I: NativeInvoker> DirectScarlettEngine<I> {
    pub fn new(invoker: I) -> Self {
        Self::with_config(invoker, FreeroamBootstrapConfig::default())
    }

    pub fn with_config(invoker: I, config: FreeroamBootstrapConfig) -> Self {
        Self::with_config_and_tap(invoker, config, Box::new(NoopNativeEventTap))
    }

    pub fn with_config_and_tap(
        invoker: I,
        config: FreeroamBootstrapConfig,
        native_tap: Box<dyn NativeEventTap>,
    ) -> Self {
        let mut tracker = PlayerLifecycleTracker::new();
        tracker.record_start("vodka-scarlett", SCARLETT_PROFILE.build_tag);
        Self {
            invoker,
            config,
            state: Mutex::new(EngineState {
                freeroam_unlocked: false,
                terminated_scripts: Vec::new(),
                observed_scripts: Vec::new(),
                remote_slots: HashMap::new(),
                remote_vehicles: HashMap::new(),
                next_synthetic_handle: 1000,
                tracker,
                native_tap,
                cached_local_sample: LocalPlayerSample::default(),
                cached_telemetry: PlayerTelemetrySnapshot::default(),
                prev_pos: None,
                last_slow_poll_ms: 0,
                cached_clock: WorldClockDto::default(),
                cached_wanted_level: 0,
                cached_weapon_hash: 0,
                cached_local_model_hash: 0,
                tick_count: 0,
                pending_teleport: None,
                pending_handler_admin: Vec::new(),
                pending_vehicle_spawns: Vec::new(),
                pending_ped_spawns: Vec::new(),
                pending_object_spawns: Vec::new(),
                pending_player_model: None,
                post_model_delay_ticks: 0,
                pending_ground_weapon_drops: Vec::new(),
                last_spawned_vehicle: None,
                seen_unknown_event_sigs: std::collections::HashSet::new(),
            }),
        }
    }

    pub fn drain_events(&self) -> Vec<GameEvent> {
        let mut st = self.state.lock().unwrap();
        let native_events = st.native_tap.poll_native_events();
        for ev in native_events {
            st.tracker.push_event(ev);
        }
        let drained = st.tracker.drain_events();
        for ev in &drained {
            crate::append_log_line(&format!(
                "[event] kind={} payload={}",
                ev.event_name(),
                ev.payload
            ));
        }
        drained
    }

    /// CON-4 Clean Freeroam Bootstrap:
    /// - Unlocks player control, restores normal gameplay camera, revokes screen fade-out.
    /// - Enables invincibility (`SET_PLAYER_INVINCIBLE` + `SET_ENTITY_INVINCIBLE`) if configured.
    /// - Enumerates running script threads and terminates ONLY story-campaign scripts while
    ///   leaving ambient NPCs, traffic, aircraft, wildlife, and police/wanted untouched (1.0).
    pub fn ensure_freeroam_unlocked(&self) {
        let mut st = self.state.lock().unwrap();
        if st.freeroam_unlocked {
            return;
        }
        let mut ctx = NativeContext::new();

        // 1. Local player_id is always 0 on local Scarlett client (do not invoke unverified 0x022D3120).
        let player_id: i32 = 0;

        // 2. Local ped invincibility & optional spawn teleport
        ctx.reset();
        let ped = if self.invoker.invoke(NativeId::PlayerPedId, &mut ctx) {
            ctx.result_handle()
        } else {
            EntityHandle128::default()
        };
        if self.config.invincible {
            ctx.reset();
            ctx.push_i32(player_id);
            ctx.push_bool(true);
            self.invoker.invoke(NativeId::SetPlayerInvincible, &mut ctx);

            if ped.is_valid() {
                ctx.reset();
                ctx.push_handle(ped);
                ctx.push_bool(true);
                self.invoker.invoke(NativeId::SetEntityInvincible, &mut ctx);
            }
        }
        if let (Some(pos), true) = (self.config.spawn_pos, ped.is_valid()) {
            self.apply_local_teleport(&mut ctx, ped, pos, None);
        }

        // 3. Enumerate active script threads & suppress story-campaign scripts only (CON-4)
        if self.config.suppress_campaign_scripts {
            ctx.reset();
            if self
                .invoker
                .invoke(NativeId::ScriptThreadIteratorReset, &mut ctx)
            {
                for _ in 0..256 {
                    ctx.reset();
                    if !self
                        .invoker
                        .invoke(NativeId::ScriptThreadIteratorGetNextThreadId, &mut ctx)
                    {
                        break;
                    }
                    let tid = ctx.result_i32();
                    if tid == 0 {
                        break;
                    }
                    ctx.reset();
                    ctx.push_i32(tid);
                    if self
                        .invoker
                        .invoke(NativeId::GetNameOfScriptWithThisId, &mut ctx)
                    {
                        let raw_val = ctx.result_u64();
                        if raw_val != 0 {
                            // In RAGE 9 1.0.2.1 (`0x0445E410`), _GET_HASH_OF_THREAD returns a 32-bit
                            // script hash (upper 32 bits == 0). Mock tests may return a 64-bit CStr ptr.
                            let name = if raw_val <= u32::MAX as u64 {
                                format!("0x{:08x}", raw_val as u32)
                            } else {
                                let name_ptr = raw_val as usize as *const c_char;
                                unsafe { CStr::from_ptr(name_ptr) }
                                    .to_string_lossy()
                                    .into_owned()
                            };
                            st.observed_scripts.push(name.clone());
                            if is_campaign_script_name(&name) {
                                ctx.reset();
                                ctx.push_i32(tid);
                                self.invoker.invoke(NativeId::TerminateThread, &mut ctx);
                                st.terminated_scripts.push(name);
                            }
                        }
                    }
                }
            }
        }

        st.freeroam_unlocked = true;
        crate::append_log_line(&format!(
            "[freeroam_bootstrap] unlocked=true invincible={} observed_scripts={} terminated_scripts={:?} all_scripts={:?}",
            self.config.invincible,
            st.observed_scripts.len(),
            st.terminated_scripts,
            st.observed_scripts,
        ));
    }

    pub fn cached_local_sample(&self) -> LocalPlayerSample {
        self.state.lock().unwrap().cached_local_sample
    }

    pub fn cached_telemetry(&self) -> PlayerTelemetrySnapshot {
        self.state.lock().unwrap().cached_telemetry.clone()
    }

    pub fn terminated_scripts(&self) -> Vec<String> {
        self.state.lock().unwrap().terminated_scripts.clone()
    }

    pub fn observed_scripts(&self) -> Vec<String> {
        self.state.lock().unwrap().observed_scripts.clone()
    }

    fn apply_local_teleport(
        &self,
        ctx: &mut NativeContext,
        ped: EntityHandle128,
        pos: Vec3,
        heading: Option<f32>,
    ) {
        // Binary-verified RAGE 9 SET_ENTITY_COORDS_NO_OFFSET (0x03C136D0):
        // [args+0x00..0x10] = EntityHandle128, [args+0x10..0x20] = packed ScrVec3,
        // [args+0x20..0x38] = 3 bool flags, [args+0x38] = f32 param.
        ctx.reset();
        ctx.push_handle(ped);
        ctx.push_vec3(pos);
        ctx.push_bool(false);
        ctx.push_bool(false);
        ctx.push_bool(false);
        ctx.push_f32(0.0);
        self.invoker
            .invoke(NativeId::SetEntityCoordsNoOffset, ctx);

        if let Some(hdg) = heading {
            ctx.reset();
            ctx.push_handle(ped);
            ctx.push_f32(hdg);
            self.invoker.invoke(NativeId::SetEntityHeading, ctx);
        }

        ctx.reset();
        ctx.push_handle(ped);
        ctx.push_bool(false);
        self.invoker.invoke(NativeId::FreezeEntityPosition, ctx);

        crate::append_log_line(&format!(
            "[teleport] executed ped=0x{:016x}:{:016x} pos=({:.3}, {:.3}, {:.3}) heading={:?}",
            ped.hi, ped.lo, pos.x, pos.y, pos.z, heading
        ));
    }

    /// Reads the live local player ped's coords, heading, health, armor, and animation/physics
    /// state flags on `script_tick` using GTA VI's binary-verified 128-bit `EntityHandle128`
    /// and 16-byte packed SIMD `ScrVec3` ABI.
    pub fn read_local_player_live(&self, fallback: LocalPlayerSample) -> LocalPlayerSample {
        let mut ctx = NativeContext::new();
        ctx.reset();
        if !self.invoker.invoke(NativeId::PlayerPedId, &mut ctx) {
            return fallback;
        }
        let ped = ctx.result_handle();
        if !ped.is_valid() {
            return fallback;
        }

        let mut sample = fallback;

        ctx.reset();
        ctx.push_handle(ped);
        ctx.push_bool(true);
        if self.invoker.invoke(NativeId::GetEntityCoords, &mut ctx) {
            sample.transform.position = ctx.result_vec3();
        }

        ctx.reset();
        ctx.push_handle(ped);
        if self.invoker.invoke(NativeId::GetEntityHeading, &mut ctx) {
            sample.transform.heading = ctx.result_f32();
        }

        ctx.reset();
        ctx.push_handle(ped);
        if self.invoker.invoke(NativeId::GetEntityHealth, &mut ctx) {
            let hp = ctx.result_i32().clamp(0, u16::MAX as i32) as u16;
            sample.health = hp;
        }

        ctx.reset();
        ctx.push_handle(ped);
        ctx.push_i32(0); // body part 0 (torso/default)
        if self
            .invoker
            .invoke(NativeId::GetPedArmourOnBodyPart, &mut ctx)
        {
            let arm = ctx.result_i32().clamp(0, u16::MAX as i32) as u16;
            sample.armor = arm;
        }

        // Character animation & movement state flags (binary-verified 1.0.2.1 RVAs)
        let mut flags = CharacterStateFlags::default();

        ctx.reset();
        ctx.push_handle(ped);
        if self.invoker.invoke(NativeId::IsPedRagdoll, &mut ctx) {
            flags.is_ragdoll = ctx.result_bool();
        }

        ctx.reset();
        ctx.push_handle(ped);
        if self.invoker.invoke(NativeId::IsPedSwimming, &mut ctx) {
            flags.is_swimming = ctx.result_bool();
        }

        ctx.reset();
        ctx.push_handle(ped);
        if self.invoker.invoke(NativeId::IsEntityInAir, &mut ctx) {
            flags.is_in_air = ctx.result_bool();
        }

        ctx.reset();
        ctx.push_handle(ped);
        if self.invoker.invoke(NativeId::IsPedStill, &mut ctx) {
            flags.is_still = ctx.result_bool();
        }

        ctx.reset();
        ctx.push_handle(ped);
        if self.invoker.invoke(NativeId::IsPedStopped, &mut ctx) {
            flags.is_stopped = ctx.result_bool();
        }

        ctx.reset();
        if self.invoker.invoke(NativeId::IsCutscenePlaying, &mut ctx) {
            flags.is_cutscene = ctx.result_bool();
        }

        ctx.reset();
        ctx.push_handle(ped);
        if self.invoker.invoke(NativeId::IsPedRunning, &mut ctx) {
            flags.is_running = ctx.result_bool();
        }

        ctx.reset();
        ctx.push_handle(ped);
        if self.invoker.invoke(NativeId::IsPedSprinting, &mut ctx) {
            flags.is_sprinting = ctx.result_bool();
        }

        ctx.reset();
        ctx.push_handle(ped);
        if self.invoker.invoke(NativeId::IsPedJumping, &mut ctx) {
            flags.is_jumping = ctx.result_bool();
        }

        ctx.reset();
        ctx.push_handle(ped);
        if self.invoker.invoke(NativeId::IsPedShooting, &mut ctx) {
            flags.is_shooting = ctx.result_bool();
        }

        // Binary-verified RAGE 9 IS_PED_IN_ANY_VEHICLE (0x04BF5E90): (EntityHandle128, bool, bool, bool) -> bool
        ctx.reset();
        ctx.push_handle(ped);
        ctx.push_bool(false);
        ctx.push_bool(false);
        ctx.push_bool(false);
        if self.invoker.invoke(NativeId::IsPedInAnyVehicle, &mut ctx) {
            flags.is_in_vehicle = ctx.result_bool();
        }

        let now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as i64)
            .unwrap_or(0);

        let should_poll_slow = {
            let st = self.state.lock().unwrap();
            st.last_slow_poll_ms == 0 || now_ms.saturating_sub(st.last_slow_poll_ms) >= 100
        };

        let (world_clock, wanted_level, weapon_hash) = if should_poll_slow {
            // Binary-verified PLAYER::GET_PLAYER_WANTED_LEVEL (0x03E885A0) takes EntityHandle128!
            ctx.reset();
            ctx.push_handle(ped);
            let wanted = if self.invoker.invoke(NativeId::GetPlayerWantedLevel, &mut ctx) {
                ctx.result_i32().clamp(0, 6) as u8
            } else {
                0
            };

            // Binary-verified WEAPON::GET_CURRENT_PED_WEAPON (0x04A82950): (EntityHandle128, *mut u32, i32, bool) -> bool
            let mut wep_hash: u32 = 0;
            ctx.reset();
            ctx.push_handle(ped);
            ctx.push_ptr(&mut wep_hash as *mut u32);
            ctx.push_i32(0);
            ctx.push_bool(false);
            let _ = self.invoker.invoke(NativeId::GetCurrentPedWeapon, &mut ctx);

            // Binary-verified CLOCK::GET_CLOCK_HOURS/MINUTES/SECONDS (0 args -> i32)
            ctx.reset();
            let hours = if self.invoker.invoke(NativeId::GetClockHours, &mut ctx) {
                ctx.result_i32().clamp(0, 23) as u8
            } else {
                0
            };
            ctx.reset();
            let minutes = if self.invoker.invoke(NativeId::GetClockMinutes, &mut ctx) {
                ctx.result_i32().clamp(0, 59) as u8
            } else {
                0
            };
            ctx.reset();
            let seconds = if self.invoker.invoke(NativeId::GetClockSeconds, &mut ctx) {
                ctx.result_i32().clamp(0, 59) as u8
            } else {
                0
            };

            // Binary-verified ENTITY::GET_ENTITY_MODEL (0x03C0A460): (EntityHandle128) -> u64
            ctx.reset();
            ctx.push_handle(ped);
            let local_model: u64 = if self.invoker.invoke(NativeId::GetEntityModel, &mut ctx) {
                ctx.returns[0]
            } else {
                0
            };

            let clk = WorldClockDto {
                hours,
                minutes,
                seconds,
            };
            let mut st = self.state.lock().unwrap();
            st.last_slow_poll_ms = now_ms;
            st.cached_clock = clk;
            st.cached_wanted_level = wanted;
            st.cached_weapon_hash = wep_hash;
            if local_model != 0 {
                if st.cached_local_model_hash != local_model {
                    crate::append_log_line(&format!(
                        "[telemetry] local_player_model_hash=0x{:016x} (lo32=0x{:08x})",
                        local_model, local_model as u32
                    ));
                }
                st.cached_local_model_hash = local_model;
            }
            (clk, wanted, wep_hash)
        } else {
            let st = self.state.lock().unwrap();
            (st.cached_clock, st.cached_wanted_level, st.cached_weapon_hash)
        };

        flags.wanted_level = wanted_level;
        flags.weapon_hash = weapon_hash;

        {
            let mut st = self.state.lock().unwrap();
            // Compute deterministic 3D velocity & speed from delta position / delta time
            let mut vel = Vec3::default();
            let mut speed_mps = 0.0f32;
            if let Some((prev_p, prev_ts)) = st.prev_pos {
                let dt_ms = now_ms.saturating_sub(prev_ts);
                if dt_ms >= 16 {
                    let dt = dt_ms as f32 / 1000.0;
                    let dx = sample.transform.position.x - prev_p.x;
                    let dy = sample.transform.position.y - prev_p.y;
                    let dz = sample.transform.position.z - prev_p.z;
                    let dist = (dx * dx + dy * dy + dz * dz).sqrt();
                    if dist < 50.0 {
                        vel = Vec3 {
                            x: dx / dt,
                            y: dy / dt,
                            z: dz / dt,
                        };
                        speed_mps = dist / dt;
                    }
                    st.prev_pos = Some((sample.transform.position, now_ms));
                }
            } else {
                st.prev_pos = Some((sample.transform.position, now_ms));
            }
            sample.transform.velocity = vel;
            sample.transform.on_foot = !flags.is_in_vehicle;
            let motion_flags = PlayerMotionFlags {
                is_idle: st.tracker.is_idle(),
                is_still: flags.is_still,
                is_stopped: flags.is_stopped,
                is_running: flags.is_running,
                is_sprinting: flags.is_sprinting,
                is_jumping: flags.is_jumping,
                is_in_air: flags.is_in_air,
                is_swimming: flags.is_swimming,
                is_ragdoll: flags.is_ragdoll,
                is_shooting: flags.is_shooting,
                is_in_vehicle: flags.is_in_vehicle,
                is_cutscene: flags.is_cutscene,
            };
            sample.motion = motion_flags;
            sample.weapon_hash = weapon_hash;
            if sample.model_hash == 0 {
                sample.model_hash = DEFAULT_JASON_MODEL_HASH;
            }

            st.cached_local_sample = sample;
            st.tick_count = st.tick_count.saturating_add(1);
            st.tracker.observe_local_player(ped.low_i32(), sample);
            st.tracker.observe_character_state(ped.low_i32(), sample, flags);

            st.cached_telemetry = PlayerTelemetrySnapshot {
                position: sample.transform.position,
                velocity: vel,
                speed_mps,
                heading: sample.transform.heading,
                health: sample.health,
                armor: sample.armor,
                wanted_level,
                weapon_hash,
                motion: motion_flags,
                world_clock,
                ped_handle_hex: format!("0x{:016x}:{:016x}", ped.hi, ped.lo),
                tick: st.tick_count,
                timestamp_ms: now_ms,
                ..Default::default()
            };

            if st.tick_count == 1 || st.tick_count % 300 == 0 {
                crate::append_log_line(&format!(
                    "[telemetry] tick={} ped=0x{:016x}:{:016x} pos=({:.3}, {:.3}, {:.3}) spd={:.2}m/s hdg={:.2} hp={} arm={} wanted={} wep=0x{:08x} clk={:02}:{:02}:{:02} idle={} run={} spr={} jmp={} sht={} veh={} air={} cut={}",
                    st.tick_count,
                    ped.hi,
                    ped.lo,
                    sample.transform.position.x,
                    sample.transform.position.y,
                    sample.transform.position.z,
                    speed_mps,
                    sample.transform.heading,
                    sample.health,
                    sample.armor,
                    wanted_level,
                    weapon_hash,
                    world_clock.hours,
                    world_clock.minutes,
                    world_clock.seconds,
                    st.tracker.is_idle(),
                    flags.is_running,
                    flags.is_sprinting,
                    flags.is_jumping,
                    flags.is_shooting,
                    flags.is_in_vehicle,
                    flags.is_in_air,
                    flags.is_cutscene,
                ));
            }
        }

        sample
    }

    /// Processes a drained `GameTickCommand` batch and advances the model-streaming state machine.
    /// Runs on the hooked `script_tick` thread: samples the local player safely on the
    /// script thread (caching for Tokio), runs freeroam bootstrap once the player ped
    /// is alive (`ped != 0`), and applies remote commands.
    pub fn step_tick_commands(&self, commands: &[GameTickCommand]) {
        let mut ped_ctx = NativeContext::new();
        let ped = if self.invoker.invoke(NativeId::PlayerPedId, &mut ped_ctx) {
            ped_ctx.result_handle()
        } else {
            EntityHandle128::default()
        };
        if !ped.is_valid() {
            let mut st = self.state.lock().unwrap();
            st.tick_count = st.tick_count.saturating_add(1);
            if st.tick_count == 1 || st.tick_count % 120 == 0 {
                crate::append_log_line(&format!(
                    "[script_tick] hook alive! tick={} waiting for local player ped (ped=0)",
                    st.tick_count
                ));
            }
            return;
        }
        LOCAL_PED_SPAWNED.store(true, Ordering::Release);

        // Always capture & log live local player coordinates FIRST before any bootstrap mutations
        let fallback = self.cached_local_sample();
        let _ = self.read_local_player_live(fallback);
        self.ensure_freeroam_unlocked();
        let mut st = self.state.lock().unwrap();
        let mut ctx = NativeContext::new();

        for cmd in commands {
            match cmd {
                GameTickCommand::SpawnRemote {
                    entity_id,
                    display_name,
                    transform,
                } => {
                    if !st.remote_slots.contains_key(entity_id) {
                        crate::append_log_line(&format!(
                            "[remote_ped] REQUEST_MODEL id={} hash=0x{:08x} pos=({:.1},{:.1},{:.1})",
                            entity_id,
                            DEFAULT_JASON_MODEL_HASH,
                            transform.position.x,
                            transform.position.y,
                            transform.position.z
                        ));
                        ctx.reset();
                        ctx.push_u32(DEFAULT_JASON_MODEL_HASH);
                        self.invoker.invoke(NativeId::RequestModel, &mut ctx);
                        st.remote_slots.insert(
                            *entity_id,
                            RemotePedSlot::PendingModelLoad {
                                model_hash: DEFAULT_JASON_MODEL_HASH,
                                display_name: display_name.clone(),
                                transform: *transform,
                                weapon_hash: None,
                                wait_ticks: 0,
                            },
                        );
                    }
                }
                GameTickCommand::UpdateRemote {
                    entity_id,
                    transform,
                    motion,
                    weapon_hash,
                    appearance,
                    ..
                } => match st.remote_slots.get_mut(entity_id) {
                    Some(RemotePedSlot::PendingModelLoad { transform: tf, .. }) => {
                        *tf = *transform;
                    }
                    Some(RemotePedSlot::Spawned {
                        handle,
                        weapon_hash: prev_weapon,
                        was_jumping,
                        applied_appearance_version,
                        ..
                    }) => {
                        let h = *handle;
                        self.apply_entity_transform(&mut ctx, h, *transform);
                        // Apply held weapon changes on remote ped (skip unarmed 0 / 0x5595784F)
                        if *weapon_hash != 0
                            && *weapon_hash != 0x5595_784F
                            && *weapon_hash != *prev_weapon
                        {
                            ctx.reset();
                            ctx.push_handle(h);
                            ctx.push_u32(*weapon_hash);
                            ctx.push_i32(0);
                            self.invoker
                                .invoke(NativeId::GiveWeaponCollectionToPed, &mut ctx);

                            ctx.reset();
                            ctx.push_handle(h);
                            ctx.push_u32(*weapon_hash);
                            ctx.push_bool(true);
                            self.invoker.invoke(NativeId::SetCurrentPedWeapon, &mut ctx);
                            *prev_weapon = *weapon_hash;
                        }
                        // Trigger remote ped jump locomotion on rising edge
                        if motion.is_jumping && !*was_jumping {
                            ctx.reset();
                            ctx.push_handle(h);
                            ctx.push_bool(true);
                            ctx.push_bool(false);
                            ctx.push_bool(false);
                            self.invoker.invoke(NativeId::TaskJump, &mut ctx);
                        }
                        *was_jumping = motion.is_jumping;
                        // P1.2: Apply synced remote apparel/outfit changes on version bump (verified pointer ABI, journal#96)
                        if let Some(app) = appearance {
                            if app.version > *applied_appearance_version
                                && !app.apparel_hashes.is_empty()
                            {
                                ctx.reset();
                                ctx.push_handle(h);
                                ctx.push_i32(0);
                                let col_id = if self
                                    .invoker
                                    .invoke(NativeId::CopyPedOutfitToCollection, &mut ctx)
                                {
                                    ctx.result_i32()
                                } else {
                                    -1
                                };
                                if col_id >= 0 {
                                    for &gh in &app.apparel_hashes {
                                        let mut item_struct = [0u64; 8];
                                        item_struct[0] = gh as u64;
                                        ctx.reset();
                                        ctx.push_i32(col_id);
                                        ctx.push_ptr(item_struct.as_mut_ptr());
                                        self.invoker.invoke(
                                            NativeId::RemoveConflictingOutfitCollectionItems,
                                            &mut ctx,
                                        );
                                        ctx.reset();
                                        ctx.push_i32(col_id);
                                        ctx.push_ptr(item_struct.as_mut_ptr());
                                        self.invoker
                                            .invoke(NativeId::InsertOutfitCollectionItem, &mut ctx);
                                    }
                                    ctx.reset();
                                    ctx.push_i32(col_id);
                                    ctx.push_u64(0);
                                    ctx.push_handle(h);
                                    ctx.push_i32(0);
                                    self.invoker.invoke(
                                        NativeId::ForceApplyOutfitFromCollectionToPed,
                                        &mut ctx,
                                    );
                                }
                                *applied_appearance_version = app.version;
                            }
                        }
                    }
                    None => {}
                },
                GameTickCommand::DespawnRemote { entity_id } => {
                    if let Some(RemotePedSlot::Spawned { mut handle, .. }) =
                        st.remote_slots.remove(entity_id)
                    {
                        ctx.reset();
                        ctx.push_ptr(&mut handle as *mut EntityHandle128);
                        self.invoker.invoke(NativeId::DeleteEntity, &mut ctx);
                    }
                }
                GameTickCommand::SetNuiFocus { .. } => {}
                GameTickCommand::TeleportLocal {
                    position,
                    heading,
                    wait_for_idle,
                } => {
                    if !*wait_for_idle || st.tracker.is_idle() {
                        self.apply_local_teleport(&mut ctx, ped, *position, *heading);
                        st.pending_teleport = None;
                    } else {
                        crate::append_log_line(&format!(
                            "[teleport] queued waiting for OnIdle pos=({:.3}, {:.3}, {:.3}) heading={:?}",
                            position.x, position.y, position.z, heading
                        ));
                        st.pending_teleport = Some((*position, *heading, true));
                    }
                }
                GameTickCommand::AdminAction(action) => {
                    if matches!(
                        action,
                        AdminAction::GiveWeaponWithMods { .. }
                            | AdminAction::SpawnVehicle { .. }
                            | AdminAction::SpawnPed { .. }
                            | AdminAction::SpawnGroundWeapon { .. }
                            | AdminAction::SpawnWorldObject { .. }
                            | AdminAction::SpawnPickup { .. }
                            | AdminAction::SetPlayerModel { .. }
                    ) && !can_invoke_managed_async_natives()
                    {
                        st.pending_handler_admin.push(action.clone());
                    } else {
                        self.apply_admin_action(&mut st, &mut ctx, ped, action);
                    }
                }
                GameTickCommand::ApplyWorldEnvironment(env) => {
                    ctx.reset();
                    ctx.push_i32(env.hours.min(23) as i32);
                    ctx.push_i32(env.minutes.min(59) as i32);
                    ctx.push_i32(env.seconds.min(59) as i32);
                    self.invoker.invoke(NativeId::SetClockTime, &mut ctx);
                }
                GameTickCommand::SyncVehicles(vehicles) => {
                    let incoming_ids: std::collections::HashSet<u64> =
                        vehicles.iter().map(|v| v.net_id).collect();
                    let stale_ids: Vec<u64> = st
                        .remote_vehicles
                        .keys()
                        .copied()
                        .filter(|id| !incoming_ids.contains(id))
                        .collect();
                    for stale in stale_ids {
                        if let Some(RemoteVehicleSlot::Spawned { mut handle, .. }) =
                            st.remote_vehicles.remove(&stale)
                        {
                            ctx.reset();
                            ctx.push_ptr(&mut handle as *mut EntityHandle128);
                            self.invoker.invoke(NativeId::DeleteVehicle, &mut ctx);
                        }
                    }
                    for v in vehicles {
                        match st.remote_vehicles.get_mut(&v.net_id) {
                            Some(RemoteVehicleSlot::PendingModelLoad { state }) => {
                                *state = v.clone();
                            }
                            Some(RemoteVehicleSlot::Spawned { handle, .. }) => {
                                let vh = *handle;
                                let tf = EntityTransform {
                                    position: v.position,
                                    velocity: v.velocity,
                                    heading: v.heading,
                                    on_foot: false,
                                    vehicle_id: Some(v.net_id),
                                    seat_index: None,
                                };
                                self.apply_entity_transform(&mut ctx, vh, tf);
                                // Seat any already-spawned remote occupant peds into this vehicle
                                for (seat, occ_id) in &v.occupants {
                                    if let Some(RemotePedSlot::Spawned {
                                        handle: ped_h, ..
                                    }) = st.remote_slots.get(occ_id)
                                    {
                                        ctx.reset();
                                        ctx.push_handle(*ped_h);
                                        ctx.push_handle(vh);
                                        ctx.push_i32(*seat as i32);
                                        self.invoker.invoke(NativeId::SetPedIntoVehicle, &mut ctx);
                                    }
                                }
                            }
                            None => {
                                ctx.reset();
                                ctx.push_u32(v.model_hash);
                                self.invoker.invoke(NativeId::RequestModel, &mut ctx);
                                st.remote_vehicles.insert(
                                    v.net_id,
                                    RemoteVehicleSlot::PendingModelLoad { state: v.clone() },
                                );
                            }
                        }
                    }
                }
            }
        }

        // Catch-All Unknown Game Event Discovery Tap (journal#37):
        // NOTE: In RAGE 9 1.0.2.1, SCRIPT::_GET_NUMBER_OF_EVENTS (RVA 0x029CC170) dereferences
        // TLS `scrThread::GetActiveThread()` (+0x54c), which is NULL on the top-level `script_tick`
        // manager hook (`0x03DE2550`). Only invoke inside a real scrThread context or tests!
        if (cfg!(test) || std::env::var("SIXM_ENABLE_SCRIPT_EVENT_TAP").as_deref() == Ok("1"))
            && (st.tick_count == 1 || st.tick_count % 10 == 0)
        {
            self.poll_unknown_game_events(&mut st, &mut ctx);
        }

        if can_invoke_managed_async_natives() && !st.pending_handler_admin.is_empty() {
            let deferred = std::mem::take(&mut st.pending_handler_admin);
            for action in &deferred {
                self.apply_admin_action(&mut st, &mut ctx, ped, action);
            }
        }

        if can_invoke_managed_async_natives() && !st.pending_vehicle_spawns.is_empty() {
            self.pump_pending_vehicle_spawns(&mut st, &mut ctx);
        }

        if can_invoke_managed_async_natives() && !st.pending_ped_spawns.is_empty() {
            self.pump_pending_ped_spawns(&mut st, &mut ctx);
        }

        if can_invoke_managed_async_natives() && !st.pending_object_spawns.is_empty() {
            self.pump_pending_object_spawns(&mut st, &mut ctx);
        }

        if can_invoke_managed_async_natives() {
            if let Some((model64, wait_ticks)) = st.pending_player_model {
                ctx.reset();
                ctx.push_u64(model64);
                let loaded = self.invoker.invoke(NativeId::HasModelLoaded, &mut ctx) && ctx.result_bool();
                if loaded {
                    ctx.reset();
                    let player_id = if self.invoker.invoke(NativeId::PlayerId, &mut ctx) {
                        ctx.result_i32()
                    } else {
                        0
                    };
                    ctx.reset();
                    ctx.push_handle(ped);
                    let before_model = if self.invoker.invoke(NativeId::GetEntityModel, &mut ctx) {
                        ctx.result_u64()
                    } else {
                        0
                    };
                    ctx.reset();
                    ctx.push_i32(player_id);
                    ctx.push_u64(model64);
                    ctx.push_bool(true);
                    let ok = self.invoker.invoke(NativeId::SetPlayerModel, &mut ctx);
                    crate::append_log_line(&format!(
                        "[player_model] SetPlayerModel enqueued pid={} model64=0x{:016x} flag=true wait={} ok={} old_ped=0x{:016x}:{:016x} before_model=0x{:016x}",
                        player_id, model64, wait_ticks, ok, ped.hi, ped.lo, before_model
                    ));
                    ctx.reset();
                    ctx.push_u64(model64);
                    self.invoker.invoke(NativeId::SetModelAsNoLongerNeeded, &mut ctx);
                    st.pending_player_model = None;
                    st.post_model_delay_ticks = 15;
                } else if wait_ticks < 300 {
                    if wait_ticks % 30 == 0 {
                        ctx.reset();
                        ctx.push_u64(model64);
                        self.invoker.invoke(NativeId::RequestModel, &mut ctx);
                    }
                    st.pending_player_model = Some((model64, wait_ticks + 1));
                } else {
                    crate::append_log_line(&format!(
                        "[player_model] timeout waiting for model64=0x{:016x}",
                        model64
                    ));
                    st.pending_player_model = None;
                    st.post_model_delay_ticks = 1;
                }
            } else if st.post_model_delay_ticks > 0 {
                st.post_model_delay_ticks -= 1;
                if st.post_model_delay_ticks == 0 {
                    ctx.reset();
                    let fresh_ped = if self.invoker.invoke(NativeId::PlayerPedId, &mut ctx) {
                        ctx.result_handle()
                    } else {
                        ped
                    };
                    ctx.reset();
                    ctx.push_handle(fresh_ped);
                    let live_model64 = if self.invoker.invoke(NativeId::GetEntityModel, &mut ctx) {
                        ctx.result_u64()
                    } else {
                        0
                    };
                    crate::append_log_line(&format!(
                        "[player_model] post-swap verified fresh_ped=0x{:016x}:{:016x} live_model64=0x{:016x}",
                        fresh_ped.hi, fresh_ped.lo, live_model64
                    ));
                }
            }
        }

        if !st.pending_ground_weapon_drops.is_empty() {
            let mut next_drops = Vec::new();
            for (whash, pos, ticks_left) in std::mem::take(&mut st.pending_ground_weapon_drops) {
                if ticks_left > 1 {
                    next_drops.push((whash, pos, ticks_left - 1));
                    continue;
                }
                // Equip and drop onto the ground, then position at target (x, y, z)
                ctx.reset();
                ctx.push_handle(ped);
                ctx.push_u32(whash);
                ctx.push_bool(true);
                ctx.push_i32(0);
                ctx.push_bool(false);
                ctx.push_bool(false);
                ctx.push_i32(0);
                self.invoker.invoke(NativeId::SetCurrentPedWeapon, &mut ctx);

                ctx.reset();
                ctx.push_handle(ped);
                ctx.push_bool(true);
                ctx.push_i32(0);
                ctx.push_bool(false);
                ctx.push_bool(false);
                let ok_drop = self.invoker.invoke(NativeId::MakePedDropWeapon, &mut ctx);
                let dropped = ctx.result_handle();
                if ok_drop && dropped.is_valid() {
                    self.apply_entity_transform(
                        &mut ctx,
                        dropped,
                        EntityTransform {
                            position: pos,
                            ..Default::default()
                        },
                    );
                }
                crate::append_log_line(&format!(
                    "[ground_weapon] MakePedDropWeapon hash=0x{:08x} pos=({:.1},{:.1},{:.1}) ok={} dropped=0x{:016x}:{:016x}",
                    whash, pos.x, pos.y, pos.z, ok_drop, dropped.hi, dropped.lo
                ));
            }
            st.pending_ground_weapon_drops = next_drops;
        }

        if let Some((pos, heading, _)) = st.pending_teleport {
            if st.tracker.is_idle() {
                self.apply_local_teleport(&mut ctx, ped, pos, heading);
                st.pending_teleport = None;
            }
        }

        let pending_ids: Vec<Uuid> = st
            .remote_slots
            .iter()
            .filter_map(|(id, slot)| match slot {
                RemotePedSlot::PendingModelLoad { .. } => Some(*id),
                _ => None,
            })
            .collect();

        for id in pending_ids {
            if !can_invoke_script_resource_natives() {
                break;
            }
            let Some(RemotePedSlot::PendingModelLoad {
                model_hash,
                transform,
                weapon_hash: pending_weapon,
                wait_ticks,
                ..
            }) = st.remote_slots.get(&id).cloned()
            else {
                continue;
            };
            let next_wait = wait_ticks.saturating_add(1);
            if let Some(RemotePedSlot::PendingModelLoad { wait_ticks: wt, .. }) =
                st.remote_slots.get_mut(&id)
            {
                *wt = next_wait;
            }

            // Re-issue RequestModel inside the active GtaThread script handler context on tick 1
            if next_wait == 1 {
                ctx.reset();
                ctx.push_u32(model_hash);
                self.invoker.invoke(NativeId::RequestModel, &mut ctx);
            }

            ctx.reset();
            ctx.push_u32(model_hash);
            let mut effective_model_hash: u64 = model_hash as u64;
            let mut model_ready =
                self.invoker.invoke(NativeId::HasModelLoaded, &mut ctx) && ctx.result_bool();

            // If the requested model still hasn't streamed after 15 handler-active ticks (~250ms),
            // fall back to the local player's already-resident 64-bit model hash from GET_ENTITY_MODEL.
            if !model_ready && next_wait >= 15 && st.cached_local_model_hash != 0 {
                ctx.reset();
                ctx.push_u64(st.cached_local_model_hash);
                let local_loaded =
                    self.invoker.invoke(NativeId::HasModelLoaded, &mut ctx) && ctx.result_bool();
                if next_wait == 15 {
                    crate::append_log_line(&format!(
                        "[remote_ped] FALLBACK_CHECK id={} req=0x{:08x} local=0x{:016x} local_loaded={}",
                        id, model_hash, st.cached_local_model_hash, local_loaded
                    ));
                }
                if local_loaded {
                    effective_model_hash = st.cached_local_model_hash;
                    model_ready = true;
                }
            }

            if model_ready {
                // Binary-verified RAGE 9 1.0.2.1 PED::_CREATE_PED_WITH_FLAGS (0x04BC9040) 12-slot ABI:
                // (Avoids CreatePed64 0x04BC8DC0 which deadlocked the script thread on pid=19368).
                ctx.reset();
                ctx.push_u64(effective_model_hash);
                ctx.push_vec3(transform.position);
                ctx.push_f32(transform.heading);
                ctx.push_bool(false);
                ctx.push_bool(false);
                ctx.push_bool(false);
                ctx.push_u64(0);
                ctx.push_bool(false);
                ctx.push_u64(0);
                ctx.push_u64(0);
                ctx.push_u32(0);
                let ok_invoke = self.invoker.invoke(NativeId::CreatePedWithFlags, &mut ctx);
                let raw_handle = ctx.result_handle();
                let handle = if ok_invoke && raw_handle.is_valid() {
                    crate::append_log_line(&format!(
                        "[remote_ped] SPAWNED id={} model=0x{:016x} handle=0x{:016x}:{:016x} pos=({:.1},{:.1},{:.1})",
                        id, effective_model_hash, raw_handle.hi, raw_handle.lo,
                        transform.position.x, transform.position.y, transform.position.z
                    ));
                    raw_handle
                } else {
                    crate::append_log_line(&format!(
                        "[remote_ped] FALLBACK_SYNTHETIC id={} model=0x{:016x} ok_invoke={} raw_lo=0x{:x}",
                        id, effective_model_hash, ok_invoke, raw_handle.lo
                    ));
                    st.next_synthetic_handle += 1;
                    EntityHandle128 {
                        lo: st.next_synthetic_handle as u64,
                        hi: 0,
                    }
                };

                // Only invoke 128-bit EntityHandle128 natives when hi != 0 (genuine EntityHandle128);
                // CreatePedWithFlags returns a 64-bit handle (hi == 0) in RAGE 9 1.0.2.1!
                let mut equipped_wep = 0u32;
                if handle.hi != 0 || ORIG_SCRIPT_TICK.load(Ordering::Acquire) == 0 {
                    ctx.reset();
                    ctx.push_handle(handle);
                    ctx.push_bool(true);
                    ctx.push_bool(true);
                    self.invoker
                        .invoke(NativeId::SetEntityAsMissionEntity, &mut ctx);

                    ctx.reset();
                    ctx.push_handle(handle);
                    ctx.push_bool(true);
                    self.invoker
                        .invoke(NativeId::SetBlockingOfNonTemporaryEvents, &mut ctx);

                    ctx.reset();
                    ctx.push_handle(handle);
                    self.invoker
                        .invoke(NativeId::ClearPedTasksImmediately, &mut ctx);

                    self.apply_entity_transform(&mut ctx, handle, transform);

                    if let Some(wh) = pending_weapon {
                        if wh != 0 && wh != 0x5595_784F {
                            ctx.reset();
                            ctx.push_handle(handle);
                            ctx.push_u32(wh);
                            ctx.push_i32(0);
                            self.invoker
                                .invoke(NativeId::GiveWeaponCollectionToPed, &mut ctx);

                            ctx.reset();
                            ctx.push_handle(handle);
                            ctx.push_u32(wh);
                            ctx.push_bool(true);
                            self.invoker
                                .invoke(NativeId::SetCurrentPedWeapon, &mut ctx);
                            equipped_wep = wh;
                        }
                    }
                }

                // Never release the local player's own resident model!
                if effective_model_hash != st.cached_local_model_hash {
                    ctx.reset();
                    ctx.push_u64(effective_model_hash);
                    self.invoker
                        .invoke(NativeId::SetModelAsNoLongerNeeded, &mut ctx);
                }

                st.remote_slots.insert(
                    id,
                    RemotePedSlot::Spawned {
                        handle,
                        model_hash: effective_model_hash as u32,
                        weapon_hash: equipped_wep,
                        was_jumping: false,
                        applied_appearance_version: 0,
                    },
                );
            }
        }

        // Advance pending remote vehicle model loads -> CreateVehicleAsync (EntityHandle128)
        let pending_veh_ids: Vec<u64> = st
            .remote_vehicles
            .iter()
            .filter_map(|(id, slot)| match slot {
                RemoteVehicleSlot::PendingModelLoad { .. } => Some(*id),
                _ => None,
            })
            .collect();

        for vid in pending_veh_ids {
            let Some(RemoteVehicleSlot::PendingModelLoad { state: v }) =
                st.remote_vehicles.get(&vid).cloned()
            else {
                continue;
            };
            ctx.reset();
            ctx.push_u32(v.model_hash);
            if self.invoker.invoke(NativeId::HasModelLoaded, &mut ctx) && ctx.result_bool() {
                ctx.reset();
                ctx.push_u32(v.model_hash);
                ctx.push_vec3(v.position);
                ctx.push_f32(v.heading);
                ctx.push_bool(false);
                ctx.push_bool(true);
                let handle = if self.invoker.invoke(NativeId::CreateVehicleAsync, &mut ctx)
                    && ctx.result_handle().is_valid()
                {
                    ctx.result_handle()
                } else {
                    st.next_synthetic_handle += 1;
                    EntityHandle128 {
                        lo: st.next_synthetic_handle as u64,
                        hi: 0,
                    }
                };
                ctx.reset();
                ctx.push_handle(handle);
                ctx.push_bool(true);
                ctx.push_bool(true);
                self.invoker
                    .invoke(NativeId::SetEntityAsMissionEntity, &mut ctx);

                ctx.reset();
                ctx.push_u32(v.model_hash);
                self.invoker
                    .invoke(NativeId::SetModelAsNoLongerNeeded, &mut ctx);

                st.remote_vehicles.insert(
                    vid,
                    RemoteVehicleSlot::Spawned {
                        handle,
                        model_hash: v.model_hash,
                    },
                );
            }
        }
    }

    fn poll_unknown_game_events(&self, st: &mut EngineState, ctx: &mut NativeContext) {
        let ts = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as i64)
            .unwrap_or(0);
        for group in [0i32, 1i32] {
            ctx.reset();
            ctx.push_i32(group);
            if !self.invoker.invoke(NativeId::GetNumberOfEvents, ctx) {
                continue;
            }
            let count = ctx.result_i32().clamp(0, 16);
            for idx in 0..count {
                let mut buf = [0u64; 16];
                ctx.reset();
                ctx.push_i32(group);
                ctx.push_i32(idx);
                ctx.push_ptr(buf.as_mut_ptr());
                ctx.push_i32(16);
                if self.invoker.invoke(NativeId::GetEventData, ctx) && ctx.result_bool() {
                    let sig = ((group as u64) << 56) ^ buf[0] ^ (buf[1].rotate_left(17));
                    if st.seen_unknown_event_sigs.insert(sig) {
                        // Cap dedup set memory at 2048 unique signatures
                        if st.seen_unknown_event_sigs.len() > 2048 {
                            st.seen_unknown_event_sigs.clear();
                            st.seen_unknown_event_sigs.insert(sig);
                        }
                        let payload = serde_json::json!({
                            "group": group,
                            "index": idx,
                            "sig": format!("0x{:016x}", sig),
                            "words": [
                                format!("0x{:016x}", buf[0]),
                                format!("0x{:016x}", buf[1]),
                                format!("0x{:016x}", buf[2]),
                                format!("0x{:016x}", buf[3]),
                            ],
                            "tick": st.tick_count,
                        });
                        crate::append_unknown_event_line(&payload.to_string());
                        st.tracker.push_event(GameEvent::custom("raw_game_event", ts, payload));
                    }
                }
            }
        }
    }

    fn pump_pending_vehicle_spawns(&self, st: &mut EngineState, ctx: &mut NativeContext) {
        let mut remaining = Vec::new();
        let pending = std::mem::take(&mut st.pending_vehicle_spawns);
        for mut req in pending {
            req.wait_ticks += 1;
            ctx.reset();
            ctx.push_u64(req.model_hash);
            let loaded = self.invoker.invoke(NativeId::HasModelLoaded, ctx) && ctx.result_bool();
            if !loaded {
                if req.wait_ticks < 300 {
                    // Re-request every 30 ticks just in case
                    if req.wait_ticks % 30 == 0 {
                        ctx.reset();
                        ctx.push_u64(req.model_hash);
                        self.invoker.invoke(NativeId::RequestModel, ctx);
                    }
                    remaining.push(req);
                } else {
                    crate::append_log_line(&format!(
                        "[vehicle] timeout waiting for model=0x{:016x} after {} ticks",
                        req.model_hash, req.wait_ticks
                    ));
                }
                continue;
            }

            let safe_th = current_safe_type_handle();
            if safe_th < 0 && ORIG_SCRIPT_TICK.load(Ordering::Acquire) != 0 {
                remaining.push(req);
                continue;
            }
            let th_u32 = if safe_th >= 0 { safe_th as u32 } else { 0 };

            // Binary-verified VEHICLE::_CREATE_VEHICLE_FROM_SETUP_ASYNC (0x04A80260) 14-slot ABI:
            // [0x00..0x5F]: 96-byte VehicleSetup (slot0=model_hash u64, slot4=packed(x,y), slot5=z, slot6=heading)
            // [0x60]: cancelToken (0)
            // [0x68]: typeHandle (validated safe_th)
            let xy_packed = (req.position.x.to_bits() as u64)
                | ((req.position.y.to_bits() as u64) << 32);
            let z_bits = req.position.z.to_bits() as u64;
            let hdg_bits = req.heading.to_bits() as u64;
            ctx.reset();
            ctx.push_u64(req.model_hash);        // +0x00 model hash (64-bit RAGE 9 hash)
            ctx.push_u64(0);                     // +0x08 modkit/color hash (0 = default)
            ctx.push_u64(0);                     // +0x10
            ctx.push_u64(0);                     // +0x18
            ctx.push_u64(xy_packed);             // +0x20..+0x27 packed f32 x, y
            ctx.push_u64(z_bits);                // +0x28..+0x2F f32 z
            ctx.push_u64(hdg_bits);              // +0x30..+0x37 f32 heading
            ctx.push_u64(0);                     // +0x38 isNetwork=0, bScriptHostVeh=0
            ctx.push_u64(0);                     // +0x40 flags (0x46=0, 0x47=0 -> direct model lookup)
            ctx.push_u64(0);                     // +0x48
            ctx.push_u64(0);                     // +0x50
            ctx.push_u64(0);                     // +0x58
            ctx.push_u64(0);                     // +0x60 cancelToken
            ctx.push_u32(th_u32);                // +0x68 typeHandle
            let ok = self.invoker.invoke(NativeId::CreateVehicleAsync, ctx);
            let spawned_handle = if ok {
                ctx.result_handle()
            } else {
                EntityHandle128::default()
            };
            let ret_u64 = ctx.result_u64();
            crate::append_log_line(&format!(
                "[vehicle] CreateVehicleFromSetupAsync model=0x{:016x} pos=({:.1},{:.1},{:.1}) hdg={:.1} wait={} th={} ok={} ret=0x{:016x}",
                req.model_hash, req.position.x, req.position.y, req.position.z, req.heading, req.wait_ticks, th_u32, ok, ret_u64
            ));
            if spawned_handle.is_valid() {
                st.last_spawned_vehicle = Some(spawned_handle);
                if let Some(kit) = req.mod_kit {
                    ctx.reset();
                    ctx.push_handle(spawned_handle);
                    ctx.push_i32(kit);
                    self.invoker.invoke(NativeId::SetVehicleModKit, ctx);
                }
                if let Some(liv) = req.livery {
                    ctx.reset();
                    ctx.push_handle(spawned_handle);
                    ctx.push_i32(liv);
                    self.invoker.invoke(NativeId::SetVehicleLivery, ctx);
                }
            }
            ctx.reset();
            ctx.push_u64(req.model_hash);
            self.invoker.invoke(NativeId::SetModelAsNoLongerNeeded, ctx);

            let ts = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_millis() as i64)
                .unwrap_or(0);
            st.tracker.push_event(GameEvent::custom(
                "probe_result",
                ts,
                serde_json::json!({
                    "probe_id": req.probe_id.unwrap_or_default(),
                    "domain": "vehicle",
                    "target_hash": format!("0x{:016x}", req.model_hash),
                    "ok": ok,
                    "model_valid": true,
                    "model_loaded": true,
                    "spawned": spawned_handle.is_valid() || ret_u64 != 0,
                    "ret": format!("0x{:016x}", ret_u64),
                    "accepted_mods": req.mod_hashes.iter().map(|h| format!("0x{:08x}", h)).collect::<Vec<_>>(),
                    "rejected_mods": Vec::<String>::new(),
                }),
            ));
        }
        st.pending_vehicle_spawns = remaining;
    }

    fn pump_pending_ped_spawns(&self, st: &mut EngineState, ctx: &mut NativeContext) {
        let mut remaining = Vec::new();
        let pending = std::mem::take(&mut st.pending_ped_spawns);
        let mut spawned_this_tick = false;
        for mut req in pending {
            if spawned_this_tick {
                remaining.push(req);
                continue;
            }
            req.wait_ticks += 1;
            ctx.reset();
            ctx.push_u64(req.model_hash64);
            let loaded = self.invoker.invoke(NativeId::HasModelLoaded, ctx) && ctx.result_bool();
            if !loaded {
                if req.wait_ticks < 300 {
                    if req.wait_ticks % 30 == 0 {
                        ctx.reset();
                        ctx.push_u64(req.model_hash64);
                        self.invoker.invoke(NativeId::RequestModel, ctx);
                    }
                    remaining.push(req);
                } else {
                    crate::append_log_line(&format!(
                        "[animal_ped] timeout waiting for model=0x{:016x} after {} ticks",
                        req.model_hash64, req.wait_ticks
                    ));
                }
                continue;
            }
            let safe_th = current_safe_type_handle();
            if safe_th < 0 && ORIG_SCRIPT_TICK.load(Ordering::Acquire) != 0 {
                remaining.push(req);
                continue;
            }
            let th_u32 = if safe_th >= 0 { safe_th as u32 } else { 0 };
            let xy_packed = (req.position.x.to_bits() as u64)
                | ((req.position.y.to_bits() as u64) << 32);
            ctx.reset();
            ctx.push_u32(req.model_hash64 as u32);
            ctx.push_u64(xy_packed);
            ctx.push_u64(req.position.z.to_bits() as u64);
            ctx.push_f32(req.heading);
            ctx.push_bool(false);
            ctx.push_bool(false);
            ctx.push_bool(false);
            ctx.push_u64(0);
            ctx.push_bool(false);
            ctx.push_f32(0.0);
            ctx.push_u64(0);
            ctx.push_u32(th_u32);
            let ok_ped = self.invoker.invoke(NativeId::CreatePedWithFlags, ctx);
            let ped_ret = ctx.result_u64();
            crate::append_log_line(&format!(
                "[animal_ped] CreatePedWithFlags model64=0x{:016x} pos=({:.1},{:.1},{:.1}) hdg={:.1} wait={} th={} ok={} ret=0x{:016x}",
                req.model_hash64, req.position.x, req.position.y, req.position.z, req.heading, req.wait_ticks, th_u32, ok_ped, ped_ret
            ));
            ctx.reset();
            ctx.push_u64(req.model_hash64);
            self.invoker.invoke(NativeId::SetModelAsNoLongerNeeded, ctx);
            spawned_this_tick = true;
        }
        st.pending_ped_spawns = remaining;
    }

    fn pump_pending_object_spawns(&self, st: &mut EngineState, ctx: &mut NativeContext) {
        let mut remaining = Vec::new();
        let pending = std::mem::take(&mut st.pending_object_spawns);
        let mut spawned_this_tick = false;
        for mut req in pending {
            if spawned_this_tick {
                remaining.push(req);
                continue;
            }
            req.wait_ticks += 1;
            ctx.reset();
            ctx.push_u64(req.model_hash64);
            let loaded = self.invoker.invoke(NativeId::HasModelLoaded, ctx) && ctx.result_bool();
            if !loaded {
                if req.wait_ticks < 300 {
                    if req.wait_ticks % 30 == 0 {
                        ctx.reset();
                        ctx.push_u64(req.model_hash64);
                        self.invoker.invoke(NativeId::RequestModel, ctx);
                    }
                    remaining.push(req);
                } else {
                    crate::append_log_line(&format!(
                        "[world_object] timeout waiting for model=0x{:016x} after {} ticks probe={:?}",
                        req.model_hash64, req.wait_ticks, req.probe_id
                    ));
                }
                continue;
            }
            let safe_th = current_safe_type_handle();
            if safe_th < 0 && ORIG_SCRIPT_TICK.load(Ordering::Acquire) != 0 {
                remaining.push(req);
                continue;
            }
            let th_u32 = if safe_th >= 0 { safe_th as u32 } else { 0 };
            let pos_xy = (req.position.x.to_bits() as u64) | ((req.position.y.to_bits() as u64) << 32);
            let pos_z = req.position.z.to_bits() as u64;
            ctx.reset();
            ctx.push_u64(req.model_hash64);
            ctx.push_u64(pos_xy);
            ctx.push_u64(pos_z);
            ctx.push_bool(false);
            ctx.push_bool(false);
            ctx.push_u64(0);
            ctx.push_bool(req.dynamic);
            ctx.push_i32(0);
            ctx.push_u64(0);
            ctx.push_u32(th_u32);
            let ok = self.invoker.invoke(NativeId::CreateObject, ctx);
            let ret = ctx.result_u64();
            crate::append_log_line(&format!(
                "[world_object] CreateObject model=0x{:016x} pos=({:.1},{:.1},{:.1}) dyn={} wait={} th={} ok={} ret=0x{:016x} probe={:?}",
                req.model_hash64, req.position.x, req.position.y, req.position.z, req.dynamic, req.wait_ticks, th_u32, ok, ret, req.probe_id
            ));
            ctx.reset();
            ctx.push_u64(req.model_hash64);
            self.invoker.invoke(NativeId::SetModelAsNoLongerNeeded, ctx);
            spawned_this_tick = true;
        }
        st.pending_object_spawns = remaining;
    }

    fn apply_admin_action(
        &self,
        st: &mut EngineState,
        ctx: &mut NativeContext,
        ped: EntityHandle128,
        action: &AdminAction,
    ) {
        match action {
            AdminAction::SetHealth { health } => {
                // Binary-verified ENTITY::SET_ENTITY_HEALTH (0x03C13BE0):
                // (EntityHandle128, u16 health, EntityHandle128 killer, bool p3, bool p4)
                ctx.reset();
                ctx.push_handle(ped);
                ctx.push_u32(*health as u32);
                ctx.push_handle(EntityHandle128::default());
                ctx.push_bool(false);
                ctx.push_bool(false);
                self.invoker.invoke(NativeId::SetEntityHealth, ctx);
            }
            AdminAction::SetCash { amount } => {
                // 1. Real GTA VI 1.0.2.1 player inventory wallet mutation (currency_cash 0x7C407083)
                let inv_res = apply_local_player_inventory_cash(*amount as i64);
                // 2. Also mirror to PED::SET_PED_MONEY (0x04BDA140) for NPC/legacy parity
                ctx.reset();
                ctx.push_handle(ped);
                ctx.push_i32(*amount);
                self.invoker.invoke(NativeId::SetPedMoney, ctx);
                crate::append_log_line(&format!(
                    "[money] SetCash ped=0x{:016x}:{:016x} target={} inv_result={:?}",
                    ped.hi, ped.lo, amount, inv_res
                ));
            }
            AdminAction::ApplyDamage {
                health_damage,
                armor_damage,
            } => {
                // Binary-verified PED::APPLY_DAMAGE_TO_PED (0x04BD88B0):
                // (EntityHandle128, i32 dmg, i32 armorDmg, EntityHandle128 killer, bool p4, u32 weaponHash)
                ctx.reset();
                ctx.push_handle(ped);
                ctx.push_i32(*health_damage as i32);
                ctx.push_i32(*armor_damage as i32);
                ctx.push_handle(EntityHandle128::default());
                ctx.push_bool(false);
                ctx.push_u32(0);
                self.invoker.invoke(NativeId::ApplyDamageToPed, ctx);
            }
            AdminAction::SetInvincible { invincible } => {
                ctx.reset();
                ctx.push_i32(0);
                ctx.push_bool(*invincible);
                self.invoker.invoke(NativeId::SetPlayerInvincible, ctx);

                ctx.reset();
                ctx.push_handle(ped);
                ctx.push_bool(*invincible);
                self.invoker.invoke(NativeId::SetEntityInvincible, ctx);
            }
            AdminAction::SetClockTime {
                hours,
                minutes,
                seconds,
            } => {
                // Binary-verified CLOCK::SET_CLOCK_TIME (0x03CD69A0): (i32, i32, i32, bool)
                ctx.reset();
                ctx.push_i32((*hours).min(23) as i32);
                ctx.push_i32((*minutes).min(59) as i32);
                ctx.push_i32((*seconds).min(59) as i32);
                ctx.push_bool(false);
                self.invoker.invoke(NativeId::SetClockTime, ctx);
            }
            AdminAction::ClearWantedLevel => {
                ctx.reset();
                ctx.push_handle(ped);
                self.invoker.invoke(NativeId::ClearPlayerWantedLevel, ctx);
            }
            AdminAction::SetWantedDisabled { disabled } => {
                ctx.reset();
                ctx.push_handle(ped);
                ctx.push_bool(*disabled);
                self.invoker
                    .invoke(NativeId::SetDisablePlayerWantedLevel, ctx);
            }
            AdminAction::SetMaxWantedLevel { max_level } => {
                ctx.reset();
                ctx.push_i32((*max_level).min(6) as i32);
                self.invoker.invoke(NativeId::SetMaxWantedLevel2, ctx);
            }
            AdminAction::SetCurrentWeapon {
                weapon_hash,
                equip_now,
            } => {
                // Binary-verified WEAPON::SET_CURRENT_PED_WEAPON (0x04A8ECA0):
                // (EntityHandle128, u32 hash, bool equipNow, i32 attachPt, bool p4, bool p5, i32 p6)
                ctx.reset();
                ctx.push_handle(ped);
                ctx.push_u32(*weapon_hash);
                ctx.push_bool(*equip_now);
                ctx.push_i32(0);
                ctx.push_bool(false);
                ctx.push_bool(false);
                ctx.push_i32(0);
                self.invoker.invoke(NativeId::SetCurrentPedWeapon, ctx);
            }
            AdminAction::TaskJump => {
                ctx.reset();
                ctx.push_handle(ped);
                self.invoker.invoke(NativeId::TaskJump, ctx);
            }
            AdminAction::SetVelocity { velocity } => {
                ctx.reset();
                ctx.push_handle(ped);
                ctx.push_vec3(*velocity);
                self.invoker.invoke(NativeId::SetEntityVelocity, ctx);
            }
            AdminAction::FreezePosition { frozen } => {
                ctx.reset();
                ctx.push_handle(ped);
                ctx.push_bool(*frozen);
                self.invoker.invoke(NativeId::FreezeEntityPosition, ctx);
            }
            AdminAction::ClearTasks => {
                ctx.reset();
                ctx.push_handle(ped);
                self.invoker.invoke(NativeId::ClearPedTasksImmediately, ctx);
            }
            AdminAction::SpawnVehicle {
                model_hash,
                position,
                heading,
                mod_kit,
                mod_hashes,
                livery,
                delete_previous,
                probe_id,
                ..
            } => {
                let ts = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_millis() as i64)
                    .unwrap_or(0);
                crate::append_probe_breadcrumb(&serde_json::json!({
                    "ts": ts,
                    "action": "spawn_vehicle",
                    "probe_id": probe_id,
                    "model_hash": format!("0x{:08x}", model_hash),
                    "mod_hashes": mod_hashes.iter().map(|h| format!("0x{:08x}", h)).collect::<Vec<_>>(),
                    "pos": [position.x, position.y, position.z],
                }).to_string());

                // 1. Resolve 32-bit catalog hash -> 64-bit RAGE 9 model hash (scanning live model table 0x076D5CD0)
                //    and validate with VEHICLE::_VEHICLE_IS_VALID_MODEL_HASH (0x04A96E20).
                ctx.reset();
                ctx.push_u64(*model_hash as u64);
                let direct_valid = self.invoker.invoke(NativeId::VehicleIsValidModelHash, ctx)
                    && ctx.result_bool();
                let resolved_hash64 = if direct_valid {
                    Some(*model_hash as u64)
                } else {
                    resolve_live_vehicle_model_hash64(*model_hash, &self.invoker, ctx)
                };

                let Some(model_hash64) = resolved_hash64 else {
                    st.tracker.push_event(GameEvent::custom(
                        "probe_result",
                        ts,
                        serde_json::json!({
                            "probe_id": probe_id.clone().unwrap_or_default(),
                            "domain": "vehicle",
                            "target_hash": format!("0x{:08x}", model_hash),
                            "ok": false,
                            "reason": "invalid_vehicle_model_hash",
                            "accepted_mods": Vec::<String>::new(),
                            "rejected_mods": mod_hashes.iter().map(|h| format!("0x{:08x}", h)).collect::<Vec<_>>(),
                        }),
                    ));
                    return;
                };

                // 2. Optionally delete previous admin-spawned vehicle
                if *delete_previous {
                    if let Some(mut prev) = st.last_spawned_vehicle.take() {
                        ctx.reset();
                        ctx.push_ptr(&mut prev as *mut EntityHandle128);
                        self.invoker.invoke(NativeId::DeleteVehicle, ctx);
                    }
                }

                // 3. Request model streaming (64-bit hash) and queue for multi-tick async spawn
                ctx.reset();
                ctx.push_u64(model_hash64);
                self.invoker.invoke(NativeId::RequestModel, ctx);

                let target_pos = if position.x == 0.0 && position.y == 0.0 && position.z == 0.0 {
                    let base = st.cached_local_sample.transform.position;
                    let h = st.cached_local_sample.transform.heading;
                    Vec3 {
                        x: base.x - h.sin() * 5.5,
                        y: base.y + h.cos() * 5.5,
                        z: base.z + 0.35,
                    }
                } else {
                    *position
                };

                st.pending_vehicle_spawns.push(PendingVehicleSpawn {
                    model_hash: model_hash64,
                    position: target_pos,
                    heading: *heading,
                    mod_kit: *mod_kit,
                    mod_hashes: mod_hashes.clone(),
                    livery: *livery,
                    probe_id: probe_id.clone(),
                    wait_ticks: 0,
                });
                crate::append_log_line(&format!(
                    "[vehicle] queued req=0x{:08x} model64=0x{:016x} pos=({:.1},{:.1},{:.1}) hdg={:.1}",
                    model_hash, model_hash64, target_pos.x, target_pos.y, target_pos.z, heading
                ));
                // Pump immediately in case model is already resident (or in mock tests)
                self.pump_pending_vehicle_spawns(st, ctx);
            }
            AdminAction::SpawnPed {
                model_hash,
                position,
                heading,
                weapon_hash,
                ..
            } => {
                let safe_th = current_safe_type_handle();
                if safe_th < 0 && ORIG_SCRIPT_TICK.load(Ordering::Acquire) != 0 {
                    crate::append_log_line(&format!(
                        "[remote_ped] SpawnPed skipped: safe_th=-1 ped=0x{:016x}:{:016x}",
                        ped.hi, ped.lo
                    ));
                    return;
                }
                let th_u32 = if safe_th >= 0 { safe_th as u32 } else { 0 };

                if *model_hash == 0 || *model_hash == 0x1580_CE30 {
                    // Binary-verified RAGE 9 1.0.2.1 PED::_CLONE_PED_ASYNC (0x04BC8A50) 8-slot ABI:
                    // Clones the local player's already-resident ped immediately with zero model streaming!
                    ctx.reset();
                    ctx.push_handle(ped);
                    ctx.push_bool(false);
                    ctx.push_bool(false);
                    ctx.push_u64(0);
                    ctx.push_bool(true);
                    ctx.push_u64(0);
                    ctx.push_u32(th_u32);
                    let ok_clone = self.invoker.invoke(NativeId::ClonePedAsync, ctx);
                    let clone_ret = ctx.result_u64();
                    crate::append_log_line(&format!(
                        "[remote_ped] CLONE_PED_ASYNC ped=0x{:016x}:{:016x} req_hash=0x{:08x} pos=({:.1},{:.1},{:.1}) hdg={:.1} wep={:?} th={} ok={} ret=0x{:016x}",
                        ped.hi, ped.lo, model_hash, position.x, position.y, position.z, heading, weapon_hash, th_u32, ok_clone, clone_ret
                    ));
                } else {
                    // Resolve a verified 64-bit ped/animal model hash in CModelInfo and stream via
                    // RequestModel -> HasModelLoaded before calling PED::_CREATE_PED_WITH_FLAGS.
                    let resolved64 = resolve_live_ped_model_hash64(*model_hash, &self.invoker, ctx)
                        .unwrap_or(*model_hash as u64);
                    ctx.reset();
                    ctx.push_u64(resolved64);
                    let valid = self.invoker.invoke(NativeId::IsModelValid, ctx) && ctx.result_bool();
                    if !valid && ORIG_SCRIPT_TICK.load(Ordering::Acquire) != 0 {
                        crate::append_log_line(&format!(
                            "[animal_ped] skipped invalid ped model req=0x{:08x} resolved=0x{:016x}",
                            model_hash, resolved64
                        ));
                    } else {
                        ctx.reset();
                        ctx.push_u64(resolved64);
                        self.invoker.invoke(NativeId::RequestModel, ctx);
                        crate::append_log_line(&format!(
                            "[animal_ped] queued RequestModel req=0x{:08x} resolved=0x{:016x} pos=({:.1},{:.1},{:.1}) hdg={:.1}",
                            model_hash, resolved64, position.x, position.y, position.z, heading
                        ));
                        st.pending_ped_spawns.push(PendingPedSpawn {
                            model_hash64: resolved64,
                            position: *position,
                            heading: *heading,
                            probe_id: None,
                            wait_ticks: 0,
                        });
                        self.pump_pending_ped_spawns(st, ctx);
                    }
                }
            }
            AdminAction::DeleteSpawnedVehicle => {
                if let Some(mut prev) = st.last_spawned_vehicle.take() {
                    ctx.reset();
                    ctx.push_ptr(&mut prev as *mut EntityHandle128);
                    self.invoker.invoke(NativeId::DeleteVehicle, ctx);
                }
            }
            AdminAction::GiveWeaponWithMods {
                weapon_hash,
                ammo,
                attachment_hashes,
                equip_now,
                probe_id,
            } => {
                let ts = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_millis() as i64)
                    .unwrap_or(0);
                crate::append_probe_breadcrumb(&serde_json::json!({
                    "ts": ts,
                    "action": "give_weapon_with_mods",
                    "probe_id": probe_id,
                    "weapon_hash": format!("0x{:08x}", weapon_hash),
                    "ammo": ammo,
                    "attachment_hashes": attachment_hashes.iter().map(|h| format!("0x{:08x}", h)).collect::<Vec<_>>(),
                }).to_string());

                // 1. Binary-verified WEAPON::_GIVE_WEAPON_TO_PED_WITH_OPTIONS (0x04A87F20):
                //    Requires a validated managed `typeHandle` from `GtaThread->GetManagedScriptContext()->m_TypeTable`
                //    (passing 0 blindly crashes at 0x12d1d5b when slot 0 has a null descriptor!).
                let ammo_u64 = (*ammo).max(60) as u32 as u64;
                let safe_th = current_safe_type_handle();
                let mut gave_ret = 0u64;
                let gave = if safe_th >= 0 || ORIG_SCRIPT_TICK.load(Ordering::Acquire) == 0 {
                    let th_u32 = if safe_th >= 0 { safe_th as u32 } else { 0 };
                    ctx.reset();
                    ctx.push_handle(ped);
                    ctx.push_u64(0);
                    ctx.push_u64(0);
                    ctx.push_u64(*weapon_hash as u64);
                    ctx.push_u64(0);
                    ctx.push_u64(ammo_u64);
                    ctx.push_u64(0);
                    ctx.push_u64(0);
                    ctx.push_u32(th_u32);
                    let ok = self.invoker.invoke(NativeId::GiveWeaponToPedWithOptions, ctx);
                    gave_ret = ctx.result_u64();
                    crate::append_log_line(&format!(
                        "[weapon] GiveWeaponToPedWithOptions ped=0x{:016x}:{:016x} hash=0x{:08x} ammo={} th={} ok={} ret=0x{:016x}",
                        ped.hi, ped.lo, weapon_hash, ammo_u64, th_u32, ok, gave_ret
                    ));
                    ok
                } else {
                    // Synchronous fallback (zero typeHandle): WEAPON::_GIVE_WEAPON_COLLECTION_TO_PED (0x04A87EA0)
                    ctx.reset();
                    ctx.push_handle(ped);
                    ctx.push_u32(*weapon_hash);
                    ctx.push_i32(0);
                    let ok = self.invoker.invoke(NativeId::GiveWeaponCollectionToPed, ctx);
                    crate::append_log_line(&format!(
                        "[weapon] GiveWeaponCollectionToPed(sync) ped=0x{:016x}:{:016x} hash=0x{:08x} ok={}",
                        ped.hi, ped.lo, weapon_hash, ok
                    ));
                    ok
                };

                // 2. Equip weapon via verified WEAPON::SET_CURRENT_PED_WEAPON (0x04A8ECA0)
                ctx.reset();
                ctx.push_handle(ped);
                ctx.push_u32(*weapon_hash);
                ctx.push_bool(*equip_now);
                ctx.push_i32(0);
                ctx.push_bool(false);
                ctx.push_bool(false);
                ctx.push_i32(0);
                self.invoker.invoke(NativeId::SetCurrentPedWeapon, ctx);

                // 3. Apply each attachment via _GIVE_WEAPON_COLLECTION_TO_PED (item-based RAGE 9)
                let mut accepted = Vec::new();
                for &att in attachment_hashes {
                    ctx.reset();
                    ctx.push_handle(ped);
                    ctx.push_u32(att);
                    ctx.push_i32(0);
                    if self.invoker.invoke(NativeId::GiveWeaponCollectionToPed, ctx) {
                        accepted.push(format!("0x{:08x}", att));
                    }
                }

                st.tracker.push_event(GameEvent::custom(
                    "probe_result",
                    ts,
                    serde_json::json!({
                        "probe_id": probe_id.clone().unwrap_or_default(),
                        "domain": "weapon",
                        "target_hash": format!("0x{:08x}", weapon_hash),
                        "ok": gave,
                        "ret": format!("0x{:016x}", gave_ret),
                        "accepted_mods": accepted,
                        "rejected_mods": Vec::<String>::new(),
                    }),
                ));
            }
            AdminAction::EquipApparel {
                item_hashes,
                probe_id,
            } => {
                let ts = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_millis() as i64)
                    .unwrap_or(0);
                crate::append_probe_breadcrumb(&serde_json::json!({
                    "ts": ts,
                    "action": "equip_apparel",
                    "probe_id": probe_id,
                    "item_hashes": item_hashes.iter().map(|h| format!("0x{:08x}", h)).collect::<Vec<_>>(),
                }).to_string());

                // 1. Copy current ped outfit to temporary collection
                ctx.reset();
                ctx.push_handle(ped);
                ctx.push_i32(0);
                let coll_id = if self.invoker.invoke(NativeId::CopyPedOutfitToCollection, ctx) {
                    ctx.result_i32()
                } else {
                    -1
                };

                let mut accepted = Vec::new();
                let mut rejected = Vec::new();
                let mut applied = false;

                if coll_id >= 0 {
                    for &item in item_hashes {
                        // Live-verified RAGE 9 ABI (journal#96): both _REMOVE_CONFLICTING_OUTFIT_COLLECTION_ITEMS
                        // and _INSERT_OUTFIT_COLLECTION_ITEM take `(i32 coll_id, *const OutfitItemStruct)` in rdx!
                        let mut item_struct = [0u64; 8];
                        item_struct[0] = item as u64;

                        // Built-in conflict resolver prevents crash/clipping!
                        ctx.reset();
                        ctx.push_i32(coll_id);
                        ctx.push_ptr(item_struct.as_mut_ptr());
                        self.invoker
                            .invoke(NativeId::RemoveConflictingOutfitCollectionItems, ctx);

                        ctx.reset();
                        ctx.push_i32(coll_id);
                        ctx.push_ptr(item_struct.as_mut_ptr());
                        if self.invoker.invoke(NativeId::InsertOutfitCollectionItem, ctx)
                            && ctx.result_bool()
                        {
                            accepted.push(format!("0x{:08x}", item));
                        } else {
                            rejected.push(format!("0x{:08x}", item));
                        }
                    }

                    ctx.reset();
                    ctx.push_i32(coll_id);
                    ctx.push_u64(0);
                    ctx.push_handle(ped);
                    ctx.push_i32(0);
                    applied = self
                        .invoker
                        .invoke(NativeId::ForceApplyOutfitFromCollectionToPed, ctx)
                        && ctx.result_bool();

                    ctx.reset();
                    ctx.push_i32(coll_id);
                    self.invoker.invoke(NativeId::ReleaseOutfitCollection, ctx);
                }

                st.tracker.push_event(GameEvent::custom(
                    "probe_result",
                    ts,
                    serde_json::json!({
                        "probe_id": probe_id.clone().unwrap_or_default(),
                        "domain": "apparel",
                        "ok": applied,
                        "collection_id": coll_id,
                        "accepted_mods": accepted,
                        "rejected_mods": rejected,
                    }),
                ));
            }
            AdminAction::SetMissionsSuppressed {
                suppressed,
                hide_mission_hud,
                suppress_temperament,
            } => {
                // Binary-verified CON-4 Mission & Story Suppression (journal#69)
                ctx.reset();
                ctx.push_bool(*suppressed);
                self.invoker.invoke(NativeId::SetMissionFlag, ctx);

                ctx.reset();
                ctx.push_bool(*suppressed);
                self.invoker.invoke(NativeId::SetNoLoadingScreen, ctx);

                if *hide_mission_hud {
                    ctx.reset();
                    ctx.push_bool(!*suppressed);
                    self.invoker.invoke(NativeId::SetMissionHudListVisible, ctx);

                    ctx.reset();
                    ctx.push_bool(!*suppressed);
                    self.invoker
                        .invoke(NativeId::SetMissionHudNotificationVisible, ctx);

                    if *suppressed {
                        ctx.reset();
                        self.invoker.invoke(NativeId::ReleaseMissionHud, ctx);
                    }
                }

                if *suppress_temperament {
                    ctx.reset();
                    ctx.push_bool(*suppressed);
                    self.invoker
                        .invoke(NativeId::SetStoryCharacterTemperamentSuppressed, ctx);
                }
            }
            AdminAction::ListScriptThreads => {
                let ts = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_millis() as i64)
                    .unwrap_or(0);
                let mut threads = Vec::new();
                ctx.reset();
                if self.invoker.invoke(NativeId::ScriptThreadIteratorReset, ctx) {
                    for _ in 0..256 {
                        ctx.reset();
                        if !self
                            .invoker
                            .invoke(NativeId::ScriptThreadIteratorGetNextThreadId, ctx)
                        {
                            break;
                        }
                        let tid = ctx.result_i32();
                        if tid == 0 {
                            break;
                        }
                        ctx.reset();
                        ctx.push_i32(tid);
                        let mut hash_hex = String::from("0x00000000");
                        if self.invoker.invoke(NativeId::GetNameOfScriptWithThisId, ctx) {
                            let raw_val = ctx.result_u64();
                            if raw_val <= u32::MAX as u64 {
                                hash_hex = format!("0x{:08x}", raw_val as u32);
                            } else if raw_val != 0 {
                                let ptr = raw_val as usize as *const c_char;
                                hash_hex = unsafe { CStr::from_ptr(ptr) }
                                    .to_string_lossy()
                                    .into_owned();
                            }
                        }
                        threads.push(serde_json::json!({
                            "thread_id": tid,
                            "script_hash": hash_hex,
                        }));
                    }
                }
                st.tracker.push_event(GameEvent::custom(
                    "script_threads",
                    ts,
                    serde_json::json!({
                        "count": threads.len(),
                        "threads": threads,
                    }),
                ));
            }
            AdminAction::TerminateScriptThread {
                thread_id,
                graceful,
            } => {
                ctx.reset();
                ctx.push_i32(*thread_id);
                if *graceful {
                    self.invoker.invoke(NativeId::RequestThreadExit, ctx);
                } else {
                    self.invoker.invoke(NativeId::TerminateThread, ctx);
                }
            }
            AdminAction::SetBlipTypeEnabled { blip_type, enabled } => {
                ctx.reset();
                ctx.push_i32(*blip_type);
                ctx.push_bool(*enabled);
                self.invoker.invoke(NativeId::SetBlipTypeEnabled, ctx);
            }
            AdminAction::ReadPhoneState => {
                let ts = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_millis() as i64)
                    .unwrap_or(0);
                ctx.reset();
                ctx.push_handle(ped);
                let is_active = self.invoker.invoke(NativeId::IsPedMobilePhoneActive, ctx)
                    && ctx.result_bool();

                ctx.reset();
                ctx.push_handle(ped);
                let can_use =
                    self.invoker.invoke(NativeId::CanPedUseMobilePhone, ctx) && ctx.result_bool();

                ctx.reset();
                ctx.push_handle(ped);
                let state = if self.invoker.invoke(NativeId::GetMobilePhoneStateForPed, ctx) {
                    ctx.result_i32()
                } else {
                    -1
                };

                ctx.reset();
                ctx.push_handle(ped);
                let mode = if self.invoker.invoke(NativeId::GetPlayerMobilePhoneMode, ctx) {
                    ctx.result_i32()
                } else {
                    -1
                };

                ctx.reset();
                ctx.push_handle(ped);
                let model_hash = if self.invoker.invoke(NativeId::GetMobilePhoneModelForPed, ctx) {
                    ctx.result_u64() as u32
                } else {
                    0
                };

                ctx.reset();
                let sms_slots = if self.invoker.invoke(NativeId::GetTextMessageSlotCount, ctx) {
                    ctx.result_i32()
                } else {
                    0
                };

                st.tracker.push_event(GameEvent::custom(
                    "phone_state",
                    ts,
                    serde_json::json!({
                        "is_active": is_active,
                        "can_use": can_use,
                        "state": state,
                        "mode": mode,
                        "model_hash": format!("0x{:08x}", model_hash),
                        "sms_slot_count": sms_slots,
                    }),
                ));
            }
            AdminAction::SetPhoneState {
                state,
                mode,
                destroy,
            } => {
                if *destroy {
                    ctx.reset();
                    ctx.push_handle(ped);
                    ctx.push_bool(true);
                    ctx.push_bool(true);
                    self.invoker.invoke(NativeId::DestroyMobilePhoneForPed, ctx);
                } else {
                    if let Some(s) = state {
                        ctx.reset();
                        ctx.push_handle(ped);
                        ctx.push_i32(*s);
                        self.invoker
                            .invoke(NativeId::SetMobilePhoneStateForPed, ctx);
                    }
                    if let Some(m) = mode {
                        ctx.reset();
                        ctx.push_handle(ped);
                        ctx.push_i32(*m);
                        self.invoker
                            .invoke(NativeId::SetPlayerMobilePhoneMode, ctx);
                    }
                }
            }
            AdminAction::SpawnGroundWeapon {
                weapon_hash,
                position,
                probe_id,
                ..
            } => {
                // Reliable crash-free ground weapon spawn:
                // 1. Give & stream weapon via GiveWeaponToPedWithOptions (validated safe_th)
                // 2. Equip and drop onto the ground via WEAPON::MAKE_PED_DROP_WEAPON (0x04A8BCE0)
                //    after streaming settles, then place at exact target (x, y, z).
                let safe_th = current_safe_type_handle();
                let th_u32 = if safe_th >= 0 { safe_th as u32 } else { 0 };
                ctx.reset();
                ctx.push_handle(ped);
                ctx.push_u64(0);
                ctx.push_u64(0);
                ctx.push_u64(*weapon_hash as u64);
                ctx.push_u64(0);
                ctx.push_u64(120);
                ctx.push_u64(0);
                ctx.push_u64(0);
                ctx.push_u32(th_u32);
                let ok_give = self.invoker.invoke(NativeId::GiveWeaponToPedWithOptions, ctx);
                let give_ret = ctx.result_u64();

                ctx.reset();
                ctx.push_handle(ped);
                ctx.push_u32(*weapon_hash);
                ctx.push_bool(true);
                ctx.push_i32(0);
                ctx.push_bool(false);
                ctx.push_bool(false);
                ctx.push_i32(0);
                self.invoker.invoke(NativeId::SetCurrentPedWeapon, ctx);

                let delay = 150 + (st.pending_ground_weapon_drops.len() as u32) * 30;
                st.pending_ground_weapon_drops.push((*weapon_hash, *position, delay));
                crate::append_log_line(&format!(
                    "[ground_weapon] queued give+drop hash=0x{:08x} pos=({:.1},{:.1},{:.1}) th={} ok_give={} ret=0x{:016x} delay={} probe={:?}",
                    weapon_hash, position.x, position.y, position.z, th_u32, ok_give, give_ret, delay, probe_id
                ));
            }
            AdminAction::SpawnWorldObject {
                model_hash,
                position,
                dynamic,
                is_kit_item,
                probe_id,
            } => {
                let safe_th = current_safe_type_handle();
                let th_u32 = if safe_th >= 0 { safe_th as u32 } else { 0 };
                let pos_xy = (position.x.to_bits() as u64) | ((position.y.to_bits() as u64) << 32);
                let pos_z = position.z.to_bits() as u64;
                if *is_kit_item {
                    // Binary-verified OBJECT::_CREATE_KIT_OBJECT_ASYNC (0x03E838F0) 8-slot ABI:
                    // [+0x00]=u32 itemHash, [+0x08..+0x17]=pos, [+0x18..+0x27]=rot, [+0x28]=bool, [+0x30]=cancel, [+0x38]=safe_th
                    ctx.reset();
                    ctx.push_u32(*model_hash as u32);
                    ctx.push_u64(pos_xy);
                    ctx.push_u64(pos_z);
                    ctx.push_u64(0);
                    ctx.push_u64(0);
                    ctx.push_bool(true);
                    ctx.push_u64(0);
                    ctx.push_u32(th_u32);
                    let ok = self.invoker.invoke(NativeId::CreateKitObjectAsync, ctx);
                    let ret = ctx.result_u64();
                    crate::append_log_line(&format!(
                        "[world_object] CreateKitObjectAsync item=0x{:08x} pos=({:.1},{:.1},{:.1}) th={} ok={} ret=0x{:016x} probe={:?}",
                        *model_hash as u32, position.x, position.y, position.z, th_u32, ok, ret, probe_id
                    ));
                } else {
                    let resolved64 = resolve_live_object_model_hash64(*model_hash, &self.invoker, ctx)
                        .unwrap_or(*model_hash);
                    ctx.reset();
                    ctx.push_u64(resolved64);
                    let valid = self.invoker.invoke(NativeId::IsModelValid, ctx) && ctx.result_bool();
                    if !valid && ORIG_SCRIPT_TICK.load(Ordering::Acquire) != 0 {
                        crate::append_log_line(&format!(
                            "[world_object] skipped invalid object model req=0x{:016x} resolved=0x{:016x} probe={:?}",
                            model_hash, resolved64, probe_id
                        ));
                    } else {
                        ctx.reset();
                        ctx.push_u64(resolved64);
                        self.invoker.invoke(NativeId::RequestModel, ctx);
                        crate::append_log_line(&format!(
                            "[world_object] queued RequestModel req=0x{:016x} resolved=0x{:016x} pos=({:.1},{:.1},{:.1}) dyn={} probe={:?}",
                            model_hash, resolved64, position.x, position.y, position.z, dynamic, probe_id
                        ));
                        st.pending_object_spawns.push(PendingObjectSpawn {
                            model_hash64: resolved64,
                            position: *position,
                            dynamic: *dynamic,
                            probe_id: probe_id.clone(),
                            wait_ticks: 0,
                        });
                        self.pump_pending_object_spawns(st, ctx);
                    }
                }
            }
            AdminAction::SpawnPickup {
                pickup_hash,
                position,
                amount,
                probe_id,
            } => {
                // Binary-verified OBJECT::CREATE_PICKUP (0x04C12CA0)
                let pos_xy = (position.x.to_bits() as u64) | ((position.y.to_bits() as u64) << 32);
                let pos_z = position.z.to_bits() as u64;
                ctx.reset();
                ctx.push_u32(*pickup_hash); // +0x00 pickupHash
                ctx.push_u64(pos_xy);       // +0x08..+0x0F packed x, y
                ctx.push_u64(pos_z);        // +0x10..+0x17 z
                ctx.push_u32(0);            // +0x18 placementFlags
                ctx.push_i32(*amount);      // +0x20 amount
                ctx.push_bool(true);        // +0x28 p4
                ctx.push_u32(0);            // +0x30 customModel
                ctx.push_i32(0);            // +0x38 p6
                ctx.push_f32(0.0);          // +0x40 p7
                ctx.push_handle(EntityHandle128::default()); // +0x48..+0x57 entity
                ctx.push_i32(0);            // +0x58 p9
                let ok = self.invoker.invoke(NativeId::CreatePickup, ctx);
                let h = ctx.result_handle();
                crate::append_log_line(&format!(
                    "[pickup] CreatePickup hash=0x{:08x} pos=({:.1},{:.1},{:.1}) amt={} ok={} handle=0x{:016x}:{:016x} probe={:?}",
                    pickup_hash, position.x, position.y, position.z, amount, ok, h.hi, h.lo, probe_id
                ));
            }
            AdminAction::SetCharacterStats {
                max_health,
                armour,
                stamina_delta,
                temperament,
                character_hash,
                probe_id,
            } => {
                if let Some(mh) = max_health {
                    ctx.reset();
                    ctx.push_handle(ped);
                    ctx.push_i32(*mh);
                    let ok = self.invoker.invoke(NativeId::SetPedMaxHealth, ctx);
                    crate::append_log_line(&format!(
                        "[char_stats] SetPedMaxHealth mh={} ok={} probe={:?}",
                        mh, ok, probe_id
                    ));
                }
                if let Some(arm) = armour {
                    ctx.reset();
                    ctx.push_handle(ped);
                    ctx.push_f32(*arm);
                    ctx.push_i32(0); // bodyPart 0 (torso)
                    ctx.push_bool(false); // applyDamage=false
                    let ok = self.invoker.invoke(NativeId::ForceSetPedArmourOnBodyPart, ctx);
                    crate::append_log_line(&format!(
                        "[char_stats] ForceSetPedArmourOnBodyPart armour={:.1} ok={} probe={:?}",
                        arm, ok, probe_id
                    ));
                }
                if let Some(stam) = stamina_delta {
                    ctx.reset();
                    ctx.push_handle(ped);
                    ctx.push_f32(*stam);
                    let ok = self.invoker.invoke(NativeId::ChangePedStamina, ctx);
                    crate::append_log_line(&format!(
                        "[char_stats] ChangePedStamina delta={:.1} ok={} probe={:?}",
                        stam, ok, probe_id
                    ));
                }
                if let Some(temp) = temperament {
                    let ch = if *character_hash == 0 { 0x1580_CE30 } else { *character_hash };
                    ctx.reset();
                    ctx.push_u32(ch);
                    let before_ok = self.invoker.invoke(NativeId::GetStoryCharacterTemperamentValue, ctx);
                    let before_val = if before_ok { ctx.result_f32() } else { -1.0 };

                    ctx.reset();
                    ctx.push_u32(ch);
                    ctx.push_f32(*temp);
                    let ok = self.invoker.invoke(NativeId::SetStoryCharacterTemperamentValue, ctx);

                    ctx.reset();
                    ctx.push_u32(ch);
                    let after_ok = self.invoker.invoke(NativeId::GetStoryCharacterTemperamentValue, ctx);
                    let after_val = if after_ok { ctx.result_f32() } else { -1.0 };
                    crate::append_log_line(&format!(
                        "[char_stats] Temperament char=0x{:08x} before={:.2} set={:.2} after={:.2} ok={} probe={:?}",
                        ch, before_val, temp, after_val, ok, probe_id
                    ));
                }
            }
            AdminAction::SetPlayerModel { model_hash } => {
                let resolved64 = resolve_live_ped_model_hash64(*model_hash, &self.invoker, ctx)
                    .unwrap_or(*model_hash as u64);
                ctx.reset();
                ctx.push_u64(resolved64);
                self.invoker.invoke(NativeId::RequestModel, ctx);
                crate::append_log_line(&format!(
                    "[player_model] queued RequestModel req=0x{:08x} resolved64=0x{:016x}",
                    model_hash, resolved64
                ));
                st.pending_player_model = Some((resolved64, 0));
            }
            AdminAction::SetRelationship {
                level,
                state,
                perschar_hash,
                perschar_score,
                group_relationship,
                group1_hash,
                group2_hash,
                probe_id,
            } => {
                ctx.reset();
                let _ = self.invoker.invoke(NativeId::GetRelationshipValue, ctx);
                let before_val = ctx.result_f32();
                ctx.reset();
                let _ = self.invoker.invoke(NativeId::GetRelationshipState, ctx);
                let before_state = ctx.result_i32();
                ctx.reset();
                let _ = self.invoker.invoke(NativeId::GetRelationshipTier, ctx);
                let before_tier = ctx.result_i32();

                if let Some(lvl) = level {
                    ctx.reset();
                    ctx.push_i32(*lvl);
                    ctx.push_u32(0); // reason hash 0
                    self.invoker.invoke(NativeId::SetRelationshipValue, ctx);
                }
                if let Some(st_val) = state {
                    ctx.reset();
                    ctx.push_i32(*st_val);
                    self.invoker.invoke(NativeId::SetRelationshipState, ctx);
                }
                if let (Some(pc), Some(sc)) = (perschar_hash, perschar_score) {
                    ctx.reset();
                    ctx.push_u32(*pc);
                    ctx.push_i32(*sc);
                    self.invoker.invoke(NativeId::SetPerscharRelationshipScore, ctx);
                }
                if let (Some(rel), Some(g1), Some(g2)) = (group_relationship, group1_hash, group2_hash) {
                    ctx.reset();
                    ctx.push_i32(*rel);
                    ctx.push_u32(*g1);
                    ctx.push_u32(*g2);
                    self.invoker.invoke(NativeId::SetRelationshipBetweenGroups, ctx);
                }

                ctx.reset();
                let _ = self.invoker.invoke(NativeId::GetRelationshipValue, ctx);
                let after_val = ctx.result_f32();
                ctx.reset();
                let _ = self.invoker.invoke(NativeId::GetRelationshipState, ctx);
                let after_state = ctx.result_i32();
                ctx.reset();
                let _ = self.invoker.invoke(NativeId::GetRelationshipTier, ctx);
                let after_tier = ctx.result_i32();
                crate::append_log_line(&format!(
                    "[relationship] before=(val={:.2},state={},tier={}) after=(val={:.2},state={},tier={}) perschar={:?}:{:?} group={:?} probe={:?}",
                    before_val, before_state, before_tier, after_val, after_state, after_tier, perschar_hash, perschar_score, group_relationship, probe_id
                ));
            }
        }
        crate::append_log_line(&format!(
            "[admin_action] executed ped=0x{:016x}:{:016x} action={:?}",
            ped.hi, ped.lo, action
        ));
    }

    fn apply_entity_transform(
        &self,
        ctx: &mut NativeContext,
        handle: EntityHandle128,
        tf: EntityTransform,
    ) {
        // Binary-verified RAGE 9 SET_ENTITY_COORDS_NO_OFFSET (0x03C136D0):
        // [args+0x00..0x10] = EntityHandle128, [args+0x10..0x20] = packed ScrVec3,
        // [args+0x20..0x38] = 3 bool flags, [args+0x38] = f32 param.
        ctx.reset();
        ctx.push_handle(handle);
        ctx.push_vec3(tf.position);
        ctx.push_bool(false);
        ctx.push_bool(false);
        ctx.push_bool(false);
        ctx.push_f32(0.0);
        self.invoker
            .invoke(NativeId::SetEntityCoordsNoOffset, ctx);

        ctx.reset();
        ctx.push_handle(handle);
        ctx.push_f32(tf.heading);
        self.invoker.invoke(NativeId::SetEntityHeading, ctx);

        ctx.reset();
        ctx.push_handle(handle);
        ctx.push_vec3(tf.velocity);
        self.invoker.invoke(NativeId::SetEntityVelocity, ctx);
    }

    pub fn slot_state(&self, entity_id: &Uuid) -> Option<RemotePedSlot> {
        self.state.lock().unwrap().remote_slots.get(entity_id).cloned()
    }

    pub fn vehicle_slot_state(&self, net_id: u64) -> Option<RemoteVehicleSlot> {
        self.state.lock().unwrap().remote_vehicles.get(&net_id).cloned()
    }
}

/// Atomic flag set true only while `sixm_script_tick_detour` is executing with a live
/// `GtaThread` whose `GetScriptHandler()` (`vtable[4]` / `+0x20`) is non-null AND bound
/// into TLS `gs:[0x58][0] + 0x1478`. Natives that register script resources
/// (`STREAMING::REQUEST_MODEL`, `PED::_CREATE_PED_WITH_FLAGS`, `VEHICLE::_CREATE_VEHICLE_ASYNC`)
/// MUST only be invoked when this flag is true (or in unit tests).
static SCRIPT_HANDLER_ACTIVE: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);
static SCRIPT_TICK_ALIVE: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);
static LOCAL_PED_SPAWNED: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);
static GAME_IMAGE_BASE: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(0);
static ACTIVE_SAFE_TYPE_HANDLE: std::sync::atomic::AtomicI32 =
    std::sync::atomic::AtomicI32::new(-1);

fn current_safe_type_handle() -> i32 {
    ACTIVE_SAFE_TYPE_HANDLE.load(Ordering::Acquire)
}

/// Binary-verified GTA VI 1.0.2.1 player inventory `currency_cash` (`0x7C407083`) mutator.
/// Uses the exact engine path observed in `0x140B7CAA0` (`GetPlayerTotalCash`),
/// `0x140B1EF00` (`GetInventoryItemCount`), and `0x142ECB9F0` (`CInventoryItem->quantity` at `+0x18`).
/// Returns `Some((before_cash, after_cash, mutated_slot_hash))` on live Scarlett builds.
#[cfg(all(windows, target_arch = "x86_64"))]
fn apply_local_player_inventory_cash(target_amount: i64) -> Option<(i64, i64, u32)> {
    const LOCAL_PLAYER_PED_PTR_RVA: usize = 0x0AB5_6E38;
    const GET_INVENTORY_BY_ID_RVA: usize = 0x050A_B0D0;
    const GET_PLAYER_TOTAL_CASH_RVA: usize = 0x00B7_CAA0;
    const GET_SLOT_PATHSET_RVA: usize = 0x0333_8D40;
    const INVENTORY_FOR_EACH_BUCKET_RVA: usize = 0x02EB_7360;
    const FIND_INVENTORY_ITEM_RVA: usize = 0x02EB_6CA0;
    const VISITOR_COPY_FN_RVA: usize = 0x008D_04C0;
    const CURRENCY_CASH_HASH: u32 = 0x7C40_7083;
    const CASH_SLOTS: [u32; 5] = [
        0xA176_8710, // Pocket Cash (verified via 0x140B7C9C0 -> JASON DUVAL POCKET CASH / Map HUD)
        0x96F2_DE61,
        0x545A_A73A,
        0x3CC9_BCDC,
        0x0606_76CB,
    ];

    let base = GAME_IMAGE_BASE.load(Ordering::Acquire);
    if base == 0 {
        return None;
    }

    #[repr(C)]
    struct CashVisitState {
        find_item_fn: usize,
        item_hash: u32,
        mutated: u32,
        target_amount: i64,
        found_item_ptr: usize,
    }

    #[repr(C, align(16))]
    struct CashVisitor {
        state_ptr: *mut CashVisitState,
        _pad_ctx: [usize; 9],
        visit_fn: usize,
        copy_fn: usize,
        dtor_fn: usize,
    }

    unsafe extern "C" fn cash_visit_cb(
        ctx_ptr: *mut usize,
        bucket_ptr: *const u8,
        slot_idx: u32,
    ) -> u32 {
        if ctx_ptr.is_null() || bucket_ptr.is_null() {
            return 1;
        }
        let state = *ctx_ptr as *mut CashVisitState;
        if state.is_null() || (*state).mutated != 0 {
            return 1;
        }
        let items_arr = *(bucket_ptr.add(0x08) as *const *mut c_void);
        let item_count = *(bucket_ptr.add(0x10) as *const u16);
        let find_fn: unsafe extern "C" fn(*mut c_void, u16, u32, u32) -> *mut u8 =
            std::mem::transmute((*state).find_item_fn);
        let item = find_fn(items_arr, item_count, (*state).item_hash, slot_idx);
        if !item.is_null() {
            *(item.add(0x18) as *mut i64) = (*state).target_amount;
            (*state).mutated = 1;
            (*state).found_item_ptr = item as usize;
        }
        1
    }

    unsafe {
        let ped_ptr = *((base + LOCAL_PLAYER_PED_PTR_RVA) as *const usize);
        if !is_canonical_user_ptr(ped_ptr) {
            return None;
        }
        let inv_id = *((ped_ptr + 0x9C) as *const u32);
        let get_inv: unsafe extern "C" fn(u32) -> *mut c_void =
            std::mem::transmute(base + GET_INVENTORY_BY_ID_RVA);
        let inv = get_inv(inv_id);
        if !is_canonical_user_ptr(inv as usize) {
            return None;
        }

        let get_total_cash: unsafe extern "C" fn(*mut c_void) -> i64 =
            std::mem::transmute(base + GET_PLAYER_TOTAL_CASH_RVA);
        let before_cash = get_total_cash(inv);

        let get_pathset: unsafe extern "C" fn(u32) -> *mut c_void =
            std::mem::transmute(base + GET_SLOT_PATHSET_RVA);
        let for_each_bucket: unsafe extern "C" fn(*mut c_void, *mut c_void, *mut c_void) =
            std::mem::transmute(base + INVENTORY_FOR_EACH_BUCKET_RVA);

        let mut mutated_slot = 0u32;
        for &slot_hash in &CASH_SLOTS {
            let pathset = get_pathset(slot_hash);
            if pathset.is_null() {
                continue;
            }
            let mut state = CashVisitState {
                find_item_fn: base + FIND_INVENTORY_ITEM_RVA,
                item_hash: CURRENCY_CASH_HASH,
                mutated: 0,
                target_amount,
                found_item_ptr: 0,
            };
            let mut visitor = CashVisitor {
                state_ptr: &mut state as *mut CashVisitState,
                _pad_ctx: [0; 9],
                visit_fn: cash_visit_cb as *const () as usize,
                copy_fn: base + VISITOR_COPY_FN_RVA,
                dtor_fn: 0,
            };
            for_each_bucket(inv, pathset, (&mut visitor as *mut CashVisitor) as *mut c_void);
            if state.mutated != 0 {
                mutated_slot = slot_hash;
                break;
            }
        }

        let after_cash = get_total_cash(inv);
        Some((before_cash, after_cash, mutated_slot))
    }
}

#[cfg(not(all(windows, target_arch = "x86_64")))]
fn apply_local_player_inventory_cash(_target_amount: i64) -> Option<(i64, i64, u32)> {
    None
}

/// Resolves a validated non-null managed `typeHandle` from `GtaThread->GetManagedScriptContext()->m_TypeTable`
/// matching the exact binary-verified lookup in `0x0192D3B0` (`CreateManagedTask`), preventing
/// null-descriptor `[rbx+0x8]` crashes at `0x12d1d5b`.
#[cfg(all(windows, target_arch = "x86_64"))]
#[inline]
fn is_canonical_user_ptr(p: usize) -> bool {
    (0x10000..=0x0000_7FFF_FFFF_FFFF).contains(&p)
}

#[cfg(all(windows, target_arch = "x86_64"))]
unsafe fn resolve_safe_managed_type_handle(script_thread: *mut c_void) -> Option<i32> {
    let t = script_thread as usize;
    if !is_canonical_user_ptr(t) {
        return None;
    }
    let vtable = *(t as *const usize);
    if !is_canonical_user_ptr(vtable) {
        return None;
    }
    let get_ctx_fn_addr = *((vtable + 0x20) as *const usize);
    if !is_canonical_user_ptr(get_ctx_fn_addr) {
        return None;
    }
    let get_ctx: unsafe extern "C" fn(*mut c_void) -> *mut c_void =
        std::mem::transmute(get_ctx_fn_addr);
    let ctx = get_ctx(script_thread) as usize;
    if !is_canonical_user_ptr(ctx) {
        return None;
    }
    let count = *((ctx + 0x144) as *const u32);
    let entries = *((ctx + 0x148) as *const usize);
    if count == 0 || count > 4096 || !is_canonical_user_ptr(entries) {
        return None;
    }
    for e in 0..(count as usize).min(64) {
        let entry = entries + e * 24;
        let table_ptr = *(entry as *const usize);
        let base_handle = *((entry + 0x10) as *const i32);
        let end_handle = *((entry + 0x14) as *const i32);
        if base_handle < 0 || end_handle <= base_handle || !is_canonical_user_ptr(table_ptr) {
            continue;
        }
        let m_types = *((table_ptr + 0x30) as *const usize);
        if !is_canonical_user_ptr(m_types) {
            continue;
        }
        let span = (end_handle - base_handle).min(64) as usize;
        for idx in 0..span {
            let desc = m_types + idx * 0x88;
            let flags_6c = *((desc + 0x6c) as *const i32);
            let ptr_08 = *((desc + 0x08) as *const usize);
            if flags_6c >= 0 && is_canonical_user_ptr(ptr_08) {
                return Some(base_handle + idx as i32);
            }
        }
    }
    None
}

fn can_invoke_script_resource_natives() -> bool {
    ORIG_SCRIPT_TICK.load(Ordering::Acquire) == 0 || SCRIPT_HANDLER_ACTIVE.load(Ordering::Acquire)
}

fn can_invoke_managed_async_natives() -> bool {
    ORIG_SCRIPT_TICK.load(Ordering::Acquire) == 0
        || (SCRIPT_HANDLER_ACTIVE.load(Ordering::Acquire) && current_safe_type_handle() >= 0)
}

#[allow(dead_code)]
fn resolve_model_hash64_by_lo32(hash32: u32) -> Option<u64> {
    #[cfg(all(windows, target_arch = "x86_64"))]
    {
        const MODEL_TABLE_RVA: usize = 0x076D_5CD0;
        const MODEL_BUCKET_COUNT_RVA: usize = 0x076D_5CD4;
        const BUCKET_STRIDE: usize = 0x58;
        let base = GAME_IMAGE_BASE.load(Ordering::Acquire);
        if base == 0 || hash32 == 0 {
            return None;
        }
        unsafe {
            let num_buckets = (*((base + MODEL_BUCKET_COUNT_RVA) as *const u32) as usize).min(4096);
            for b in 0..num_buckets {
                let bucket = base + MODEL_TABLE_RVA + b * BUCKET_STRIDE;
                let count = (*((bucket + 0x0C) as *const u32) as usize).min(4096);
                if count == 0 {
                    continue;
                }
                let keys_ptr = *((bucket + 0x10) as *const usize);
                if !is_canonical_user_ptr(keys_ptr) {
                    continue;
                }
                for i in 0..count {
                    let key64 = *((keys_ptr as *const u64).add(i));
                    if (key64 as u32) == hash32 {
                        return Some(key64);
                    }
                }
            }
        }
        None
    }
    #[cfg(not(all(windows, target_arch = "x86_64")))]
    {
        let _ = hash32;
        None
    }
}

/// Scans `CModelInfo` (`0x076D5CD0`) for live ped models using `STREAMING::IS_MODEL_A_PED`.
/// Matches exact `lo32 == hash32`, or if a sentinel (`0xFFFF_0200..`) / unmapped catalog hash is
/// requested, picks a deterministic valid live ped from `CModelInfo`.
fn resolve_live_ped_model_hash64<I: NativeInvoker>(
    hash32: u32,
    invoker: &I,
    ctx: &mut NativeContext,
) -> Option<u64> {
    #[cfg(all(windows, target_arch = "x86_64"))]
    {
        // Fast path: check if the 32-bit hash is directly accepted by STREAMING::IS_MODEL_A_PED
        ctx.reset();
        ctx.push_u64(hash32 as u64);
        if invoker.invoke(NativeId::IsModelAPed, ctx) && ctx.result_bool() {
            crate::append_log_line(&format!(
                "[animal_ped] direct IS_MODEL_A_PED hit req=0x{:08x}",
                hash32
            ));
            return Some(hash32 as u64);
        }
        const MODEL_TABLE_RVA: usize = 0x076D_5CD0;
        const MODEL_BUCKET_COUNT_RVA: usize = 0x076D_5CD4;
        const BUCKET_STRIDE: usize = 0x58;
        let base = GAME_IMAGE_BASE.load(Ordering::Acquire);
        if base == 0 {
            return None;
        }
        let mut peds: Vec<u64> = Vec::new();
        let mut exact: Option<u64> = None;
        unsafe {
            let num_buckets = (*((base + MODEL_BUCKET_COUNT_RVA) as *const u32) as usize).min(4096);
            for b in 0..num_buckets {
                let bucket = base + MODEL_TABLE_RVA + b * BUCKET_STRIDE;
                let count = (*((bucket + 0x0C) as *const u32) as usize).min(4096);
                if count == 0 {
                    continue;
                }
                let keys_ptr = *((bucket + 0x10) as *const usize);
                if !is_canonical_user_ptr(keys_ptr) {
                    continue;
                }
                for i in 0..count {
                    let key64 = *((keys_ptr as *const u64).add(i));
                    ctx.reset();
                    ctx.push_u64(key64);
                    if invoker.invoke(NativeId::IsModelAPed, ctx) && ctx.result_bool() {
                        if (key64 as u32) == hash32 {
                            exact = Some(key64);
                        }
                        peds.push(key64);
                    }
                }
            }
        }
        let chosen = exact.or_else(|| {
            if peds.is_empty() {
                None
            } else {
                let idx = (hash32 as usize) % peds.len();
                Some(peds[idx])
            }
        });
        crate::append_log_line(&format!(
            "[animal_ped] CModelInfo scan: total_live_peds={} req=0x{:08x} exact={} chosen={:?}",
            peds.len(),
            hash32,
            exact.is_some(),
            chosen.map(|h| format!("0x{:016x}", h))
        ));
        chosen
    }
    #[cfg(not(all(windows, target_arch = "x86_64")))]
    {
        let _ = (hash32, invoker, ctx);
        None
    }
}

/// Scans `CModelInfo` (`0x076D5CD0`) for live world prop/object models (`IS_MODEL_VALID` &&
/// `!IS_MODEL_A_PED` && `!VEHICLE::_VEHICLE_IS_VALID_MODEL_HASH`).
fn resolve_live_object_model_hash64<I: NativeInvoker>(
    model_hash: u64,
    invoker: &I,
    ctx: &mut NativeContext,
) -> Option<u64> {
    #[cfg(all(windows, target_arch = "x86_64"))]
    {
        const MODEL_TABLE_RVA: usize = 0x076D_5CD0;
        const MODEL_BUCKET_COUNT_RVA: usize = 0x076D_5CD4;
        const BUCKET_STRIDE: usize = 0x58;
        let base = GAME_IMAGE_BASE.load(Ordering::Acquire);
        if base == 0 {
            return None;
        }
        if model_hash > 0xFFFF_FFFF {
            return Some(model_hash);
        }
        let hash32 = model_hash as u32;
        let mut props: Vec<u64> = Vec::new();
        let mut exact: Option<u64> = None;
        unsafe {
            let num_buckets = (*((base + MODEL_BUCKET_COUNT_RVA) as *const u32) as usize).min(4096);
            for b in 0..num_buckets {
                let bucket = base + MODEL_TABLE_RVA + b * BUCKET_STRIDE;
                let count = (*((bucket + 0x0C) as *const u32) as usize).min(4096);
                if count == 0 {
                    continue;
                }
                let keys_ptr = *((bucket + 0x10) as *const usize);
                if !is_canonical_user_ptr(keys_ptr) {
                    continue;
                }
                for i in 0..count {
                    let key64 = *((keys_ptr as *const u64).add(i));
                    if (key64 as u32) == hash32 {
                        exact = Some(key64);
                    }
                    if props.len() < 16 {
                        ctx.reset();
                        ctx.push_u64(key64);
                        let is_ped = invoker.invoke(NativeId::IsModelAPed, ctx) && ctx.result_bool();
                        if is_ped {
                            continue;
                        }
                        ctx.reset();
                        ctx.push_u64(key64);
                        let is_veh = invoker.invoke(NativeId::VehicleIsValidModelHash, ctx) && ctx.result_bool();
                        if is_veh {
                            continue;
                        }
                        ctx.reset();
                        ctx.push_u64(key64);
                        let valid = invoker.invoke(NativeId::IsModelValid, ctx) && ctx.result_bool();
                        if valid {
                            props.push(key64);
                        }
                    }
                }
            }
        }
        let chosen = exact.or_else(|| {
            if props.is_empty() {
                None
            } else {
                let idx = (hash32 as usize) % props.len();
                Some(props[idx])
            }
        });
        crate::append_log_line(&format!(
            "[world_object] CModelInfo scan: sampled_props={} req=0x{:08x} exact={} chosen={:?}",
            props.len(),
            hash32,
            exact.is_some(),
            chosen.map(|h| format!("0x{:016x}", h))
        ));
        chosen
    }
    #[cfg(not(all(windows, target_arch = "x86_64")))]
    {
        let _ = (model_hash, invoker, ctx);
        None
    }
}

/// Resolves a 32-bit catalog vehicle hash (or category sentinel `0xFFFF_0001..0xFFFF_0008`)
/// into a binary-verified 64-bit RAGE 9 model hash by scanning the live `CModelInfo` hash table
/// at `base + 0x076D5CD0` (matching `0x1400BF810`) and classifying via `VEHICLE::IS_THIS_MODEL_A_*`.
fn resolve_live_vehicle_model_hash64<I: NativeInvoker>(
    hash32: u32,
    invoker: &I,
    ctx: &mut NativeContext,
) -> Option<u64> {
    #[cfg(all(windows, target_arch = "x86_64"))]
    {
        const MODEL_TABLE_RVA: usize = 0x076D_5CD0;
        const MODEL_BUCKET_COUNT_RVA: usize = 0x076D_5CD4;
        const BUCKET_STRIDE: usize = 0x58;

        let base = GAME_IMAGE_BASE.load(Ordering::Acquire);
        if base == 0 {
            return None;
        }
        let target_category_native: Option<(&str, NativeId)> = match hash32 {
            0xFFFF_0001 => Some(("car", NativeId::IsThisModelACar)),
            0xFFFF_0002 => Some(("bike", NativeId::IsThisModelABike)),
            0xFFFF_0003 => Some(("bicycle", NativeId::IsThisModelABicycle)),
            0xFFFF_0004 => Some(("quadbike", NativeId::IsThisModelAQuadbike)),
            0xFFFF_0005 => Some(("boat", NativeId::IsThisModelABoat)),
            0xFFFF_0006 => Some(("heli", NativeId::IsThisModelAHeli)),
            0xFFFF_0007 => Some(("plane", NativeId::IsThisModelAPlane)),
            0xFFFF_0008 => Some(("bus", NativeId::IsThisModelABus)),
            _ => None,
        };
        let check_native = |inv: &I, c: &mut NativeContext, id: NativeId, key64: u64| -> bool {
            c.reset();
            c.push_u64(key64);
            inv.invoke(id, c) && c.result_bool()
        };
        unsafe {
            let num_buckets = (*((base + MODEL_BUCKET_COUNT_RVA) as *const u32) as usize).min(4096);
            let mut first_valid_vehicle: Option<u64> = None;
            let mut category_match: Option<u64> = None;
            let mut counts = [0u32; 8];
            let mut total_vehicles = 0u32;
            for b in 0..num_buckets {
                let bucket = base + MODEL_TABLE_RVA + b * BUCKET_STRIDE;
                let count = (*((bucket + 0x0C) as *const u32) as usize).min(4096);
                if count == 0 {
                    continue;
                }
                let keys_ptr = *((bucket + 0x10) as *const usize);
                if !is_canonical_user_ptr(keys_ptr) {
                    continue;
                }
                for i in 0..count {
                    let key64 = *((keys_ptr as *const u64).add(i));
                    if key64 == 0 {
                        continue;
                    }
                    if !check_native(invoker, ctx, NativeId::VehicleIsValidModelHash, key64) {
                        continue;
                    }
                    total_vehicles += 1;
                    if first_valid_vehicle.is_none() {
                        first_valid_vehicle = Some(key64);
                    }
                    if let Some((_, cat_id)) = target_category_native {
                        if check_native(invoker, ctx, NativeId::IsThisModelACar, key64) { counts[0] += 1; }
                        if check_native(invoker, ctx, NativeId::IsThisModelABike, key64) { counts[1] += 1; }
                        if check_native(invoker, ctx, NativeId::IsThisModelABicycle, key64) { counts[2] += 1; }
                        if check_native(invoker, ctx, NativeId::IsThisModelAQuadbike, key64) { counts[3] += 1; }
                        if check_native(invoker, ctx, NativeId::IsThisModelABoat, key64) { counts[4] += 1; }
                        if check_native(invoker, ctx, NativeId::IsThisModelAHeli, key64) { counts[5] += 1; }
                        if check_native(invoker, ctx, NativeId::IsThisModelAPlane, key64) { counts[6] += 1; }
                        if check_native(invoker, ctx, NativeId::IsThisModelABus, key64) { counts[7] += 1; }
                        if category_match.is_none() && check_native(invoker, ctx, cat_id, key64) {
                            category_match = Some(key64);
                        }
                    } else if (key64 as u32) == hash32 {
                        return Some(key64);
                    }
                }
            }
            if let Some((cat_name, _)) = target_category_native {
                crate::append_log_line(&format!(
                    "[vehicle] category scan cat={} matched={:?} total={} counts(car={},bike={},bicycle={},quad={},boat={},heli={},plane={},bus={})",
                    cat_name,
                    category_match.map(|h| format!("0x{h:016x}")),
                    total_vehicles,
                    counts[0], counts[1], counts[2], counts[3], counts[4], counts[5], counts[6], counts[7]
                ));
                return category_match;
            }
            crate::append_log_line(&format!(
                "[vehicle] table scan num_buckets={} total_vehicles={} req=0x{:08x} fallback={:?}",
                num_buckets,
                total_vehicles,
                hash32,
                first_valid_vehicle.map(|h| format!("0x{h:016x}"))
            ));
            first_valid_vehicle
        }
    }
    #[cfg(not(all(windows, target_arch = "x86_64")))]
    {
        let _ = (hash32, invoker, ctx);
        None
    }
}
/// Exact GTA VI `script_tick` signature (`RVA 0x03DE2550`): `void script_tick(void* script_thread)`.
type Gta6ScriptTickFn = unsafe extern "C" fn(*mut c_void);

static ORIG_SCRIPT_TICK: AtomicUsize = AtomicUsize::new(0);

thread_local! {
    static IN_SIXM_TICK: Cell<bool> = const { Cell::new(false) };
    static LAST_PUMP_MS: Cell<u64> = const { Cell::new(0) };
    static CACHED_HANDLER_THREAD: Cell<usize> = const { Cell::new(0) };
    static CACHED_HANDLER_PTR: Cell<usize> = const { Cell::new(0) };
    static CACHED_HANDLER_PUMPS: Cell<u32> = const { Cell::new(0) };
}

#[cfg(all(windows, target_arch = "x86_64"))]
unsafe fn tls_active_script_thread_slot() -> Option<*mut *mut c_void> {
    let tls_array: *const *mut u8;
    std::arch::asm!("mov {}, gs:[0x58]", out(reg) tls_array, options(nostack, readonly, preserves_flags));
    if tls_array.is_null() {
        return None;
    }
    let tls_block = *tls_array;
    if tls_block.is_null() {
        return None;
    }
    Some(tls_block.add(0x1478) as *mut *mut c_void)
}

#[cfg(all(windows, target_arch = "x86_64"))]
unsafe fn is_readable_user_ptr(ptr: *const u8) -> bool {
    let addr = ptr as usize;
    if addr < 0x10000 || addr > 0x0000_7FFF_FFFF_0000 {
        return false;
    }
    #[repr(C)]
    struct MemoryBasicInformation {
        base_address: *mut c_void,
        allocation_base: *mut c_void,
        allocation_protect: u32,
        partition_id: u16,
        _pad: u16,
        region_size: usize,
        state: u32,
        protect: u32,
        type_: u32,
    }
    extern "system" {
        fn VirtualQuery(
            lp_address: *const c_void,
            lp_buffer: *mut MemoryBasicInformation,
            dw_length: usize,
        ) -> usize;
    }
    let mut mbi: MemoryBasicInformation = std::mem::zeroed();
    let ok = VirtualQuery(
        ptr as *const c_void,
        &mut mbi,
        std::mem::size_of::<MemoryBasicInformation>(),
    );
    const MEM_COMMIT: u32 = 0x1000;
    const PAGE_GUARD: u32 = 0x100;
    const PAGE_NOACCESS: u32 = 0x01;
    ok != 0
        && mbi.state == MEM_COMMIT
        && (mbi.protect & (PAGE_GUARD | PAGE_NOACCESS)) == 0
}

#[cfg(all(windows, target_arch = "x86_64"))]
unsafe fn script_thread_has_handler(script_thread: *mut c_void) -> bool {
    if !is_readable_user_ptr(script_thread as *const u8) {
        return false;
    }
    let vtable = *(script_thread as *const *const usize);
    if !is_readable_user_ptr(vtable as *const u8) {
        return false;
    }
    // Binary-verified RAGE 9 1.0.2.1 (0x04BEC3B0): `call [vtable + 0x20]` -> `GetScriptHandler()`
    let get_handler_addr = *vtable.add(4);
    if !is_readable_user_ptr(get_handler_addr as *const u8) {
        return false;
    }
    let get_handler: unsafe extern "C" fn(*mut c_void) -> *mut c_void =
        std::mem::transmute(get_handler_addr);
    let handler = get_handler(script_thread) as *const u8;
    if !is_readable_user_ptr(handler) || !is_readable_user_ptr(handler.add(0x148)) {
        return false;
    }
    // Binary-verified (0x04BEC3D0): valid CGameScriptHandler has resource count at +0x144
    // (sentinel/static dummy handlers have 0xFFFFFFFF -> reject them!).
    let res_count = *(handler.add(0x144) as *const u32);
    res_count < 0x10000
}

/// Zero-syscall live check for an already-validated cached `GtaThread`:
/// calls `vtable[4]` (`GetScriptHandler()`) directly and verifies the returned
/// `CGameScriptHandler*` matches our previously VirtualQuery-verified handler pointer
/// (or validates a new canonical pointer with `is_readable_user_ptr` once).
#[cfg(all(windows, target_arch = "x86_64"))]
unsafe fn cached_script_thread_still_has_handler(script_thread: *mut c_void) -> bool {
    let st_addr = script_thread as usize;
    if st_addr < 0x10000 || st_addr > 0x0000_7FFF_FFFF_0000 {
        return false;
    }
    let vtable = *(script_thread as *const *const usize);
    let vt_addr = vtable as usize;
    if vt_addr < 0x10000 || vt_addr > 0x0000_7FFF_FFFF_0000 {
        return false;
    }
    let get_handler_addr = *vtable.add(4);
    if get_handler_addr < 0x10000 || get_handler_addr > 0x0000_7FFF_FFFF_0000 {
        return false;
    }
    let get_handler: unsafe extern "C" fn(*mut c_void) -> *mut c_void =
        std::mem::transmute(get_handler_addr);
    let handler = get_handler(script_thread) as *const u8;
    let h_addr = handler as usize;
    if h_addr < 0x10000 || h_addr > 0x0000_7FFF_FFFF_0000 {
        return false;
    }
    let prev_h = CACHED_HANDLER_PTR.with(|c| c.get());
    if h_addr != prev_h {
        if !is_readable_user_ptr(handler) || !is_readable_user_ptr(handler.add(0x148)) {
            return false;
        }
        CACHED_HANDLER_PTR.with(|c| c.set(h_addr));
    }
    let res_count = *(handler.add(0x144) as *const u32);
    res_count < 0x10000
}

unsafe extern "C" fn sixm_script_tick_detour(script_thread: *mut c_void) {
    let orig_addr = ORIG_SCRIPT_TICK.load(Ordering::Acquire);
    if orig_addr != 0 {
        let orig: Gta6ScriptTickFn = std::mem::transmute(orig_addr);
        orig(script_thread);
    }
    if !SCRIPT_TICK_ALIVE.load(Ordering::Relaxed) {
        SCRIPT_TICK_ALIVE.store(true, Ordering::Release);
    }

    // Fast-path FPS guard + cached handler GtaThread:
    // Pump on every 4th tick of a cached handler thread OR every 64th tick of any thread
    // so telemetry/commands NEVER stall even if a cached script thread exits, while keeping
    // 0 VirtualQuery syscalls on the hot path (full 33+ FPS).
    let thread_addr = script_thread as usize;
    let cached = CACHED_HANDLER_THREAD.with(|c| c.get());
    let (should_pump, is_cached_hit) = if cached != 0 && thread_addr == cached {
        let p = CACHED_HANDLER_PUMPS.with(|c| {
            let v = c.get().wrapping_add(1);
            c.set(v);
            v
        });
        (p % 4 == 0, true)
    } else {
        let n = LAST_PUMP_MS.with(|c| {
            let v = c.get().wrapping_add(1);
            c.set(v);
            v
        });
        if cached == 0 {
            (n % 17 == 0 || n % 64 == 0, false)
        } else {
            // Still pump telemetry on n % 64 == 0 even if cached thread went quiet!
            if n % 2048 == 0 {
                CACHED_HANDLER_THREAD.with(|c| c.set(0));
                CACHED_HANDLER_PTR.with(|c| c.set(0));
            }
            (n % 64 == 0, false)
        }
    };
    if !should_pump {
        return;
    }

    let already_in = IN_SIXM_TICK.with(|c| {
        if c.get() {
            true
        } else {
            c.set(true);
            false
        }
    });
    if already_in {
        return;
    }

    #[cfg(all(windows, target_arch = "x86_64"))]
    let (has_handler, tls_slot, prev_thread) = {
        let valid = if is_cached_hit {
            let ok = cached_script_thread_still_has_handler(script_thread);
            if !ok {
                CACHED_HANDLER_THREAD.with(|c| c.set(0));
                CACHED_HANDLER_PTR.with(|c| c.set(0));
            }
            ok
        } else {
            let safe_th_opt = if script_thread_has_handler(script_thread) {
                resolve_safe_managed_type_handle(script_thread)
            } else {
                None
            };
            let ok = safe_th_opt.is_some();
            if ok {
                CACHED_HANDLER_THREAD.with(|c| c.set(thread_addr));
                crate::append_log_line(&format!(
                    "[direct-scarlett] cached managed handler GtaThread=0x{thread_addr:x} safe_th={}",
                    safe_th_opt.unwrap_or(-1)
                ));
            }
            ok
        };
        if valid {
            if let Some(slot) = tls_active_script_thread_slot() {
                let prev = *slot;
                *slot = script_thread;
                let safe_th = resolve_safe_managed_type_handle(script_thread).unwrap_or(-1);
                ACTIVE_SAFE_TYPE_HANDLE.store(safe_th, Ordering::Release);
                (true, Some(slot), prev)
            } else {
                ACTIVE_SAFE_TYPE_HANDLE.store(-1, Ordering::Release);
                (false, None, std::ptr::null_mut())
            }
        } else {
            ACTIVE_SAFE_TYPE_HANDLE.store(-1, Ordering::Release);
            (false, None, std::ptr::null_mut())
        }
    };
    #[cfg(not(all(windows, target_arch = "x86_64")))]
    let (has_handler, tls_slot, prev_thread): (bool, Option<*mut *mut c_void>, *mut c_void) =
        (false, None, std::ptr::null_mut());

    SCRIPT_HANDLER_ACTIVE.store(has_handler, Ordering::Release);
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        crate::rp_vodka_pump_tick();
    }));
    SCRIPT_HANDLER_ACTIVE.store(false, Ordering::Release);
    ACTIVE_SAFE_TYPE_HANDLE.store(-1, Ordering::Release);

    if let Some(slot) = tls_slot {
        *slot = prev_thread;
    }
    IN_SIXM_TICK.with(|c| c.set(false));
}

pub(crate) fn is_script_tick_alive() -> bool {
    SCRIPT_TICK_ALIVE.load(Ordering::Acquire)
}

pub(crate) fn is_local_ped_spawned() -> bool {
    LOCAL_PED_SPAWNED.load(Ordering::Acquire)
}

pub struct DirectScarlettDriver {
    engine: DirectScarlettEngine<DirectRvaNativeInvoker>,
    _detour: Option<X64TrampolineDetour>,
}

impl DirectScarlettDriver {
    pub fn try_probe() -> Option<Self> {
        if SCARLETT_HOOK_SLOTS.game_tick_hook_pattern.is_none() {
            return None;
        }
        let image_base = locate_scarlett_image_base(&SCARLETT_PROFILE)?;
        GAME_IMAGE_BASE.store(image_base, Ordering::Release);
        let invoker = DirectRvaNativeInvoker::new(image_base);

        // Start in-game boot-stage callback reporter, 60s post-shader watchdog & native IIS bypass
        #[cfg(windows)]
        crate::boot_watch::spawn_boot_stage_watchdog(image_base);

        // Install 19-byte trampoline detour on `script_tick` (RVA 0x03DE2550)
        #[cfg(windows)]
        let detour = unsafe {
            let target = (image_base + SCRIPT_TICK_RVA as usize) as *mut u8;
            match X64TrampolineDetour::install(
                target,
                sixm_script_tick_detour as *const u8,
                SCRIPT_TICK_PATCH_LEN,
                Some(&SCRIPT_TICK_PROLOGUE),
            ) {
                Ok(d) => {
                    ORIG_SCRIPT_TICK.store(d.trampoline_ptr() as usize, Ordering::Release);
                    crate::append_log_line(&format!(
                        "[direct-scarlett] hooked script_tick! image_base=0x{image_base:x} target=0x{:x} trampoline=0x{:x}",
                        target as usize,
                        d.trampoline_ptr() as usize
                    ));
                    Some(d)
                }
                Err(e) => {
                    crate::append_log_line(&format!(
                        "[direct-scarlett] detour install failed at image_base=0x{image_base:x} target=0x{:x}: {e}",
                        target as usize
                    ));
                    return None;
                }
            }
        };
        #[cfg(not(windows))]
        let detour = None;

        Some(Self {
            engine: DirectScarlettEngine::new(invoker),
            _detour: detour,
        })
    }
}

impl ScarlettDriver for DirectScarlettDriver {
    fn driver_name(&self) -> &'static str {
        "direct-scarlett-aob"
    }

    fn is_live_hooked(&self) -> bool {
        self._detour.as_ref().is_some_and(|d| d.is_active())
    }

    fn read_local_sample(&self, _fallback: LocalPlayerSample) -> LocalPlayerSample {
        // NEVER invoke RAGE 9 natives from Tokio worker threads; return the latest
        // sample captured safely on the hooked `script_tick` game thread.
        self.engine.cached_local_sample()
    }

    fn apply_tick_commands(&self, commands: &[GameTickCommand]) {
        self.engine.step_tick_commands(commands);
    }

    fn drain_events(&self) -> Vec<GameEvent> {
        self.engine.drain_events()
    }

    fn read_local_telemetry(&self) -> Option<PlayerTelemetrySnapshot> {
        Some(self.engine.cached_telemetry())
    }
}

pub fn select_driver(selection: DriverSelection) -> Box<dyn ScarlettDriver> {
    match selection {
        DriverSelection::Fallback => Box::new(DiagnosticFallbackDriver),
        DriverSelection::Vise => VisePluginDriver::try_probe()
            .map(|d| Box::new(d) as Box<dyn ScarlettDriver>)
            .unwrap_or_else(|| Box::new(DiagnosticFallbackDriver)),
        DriverSelection::Direct => DirectScarlettDriver::try_probe()
            .map(|d| Box::new(d) as Box<dyn ScarlettDriver>)
            .unwrap_or_else(|| Box::new(DiagnosticFallbackDriver)),
        DriverSelection::Auto => {
            if let Some(d) = DirectScarlettDriver::try_probe() {
                Box::new(d)
            } else if let Some(v) = VisePluginDriver::try_probe() {
                Box::new(v)
            } else {
                Box::new(DiagnosticFallbackDriver)
            }
        }
    }
}
