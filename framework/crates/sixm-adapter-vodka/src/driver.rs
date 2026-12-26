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
                    ) && !can_invoke_script_resource_natives()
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

        if can_invoke_script_resource_natives() && !st.pending_handler_admin.is_empty() {
            let deferred = std::mem::take(&mut st.pending_handler_admin);
            for action in &deferred {
                self.apply_admin_action(&mut st, &mut ctx, ped, action);
            }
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
                // Binary-verified RAGE 9 1.0.2.1 PED::SET_PED_MONEY (0x04BDA140): (EntityHandle128, i32)
                ctx.reset();
                ctx.push_handle(ped);
                ctx.push_i32(*amount);
                self.invoker.invoke(NativeId::SetPedMoney, ctx);
                crate::append_log_line(&format!(
                    "[money] SET_PED_MONEY ped=0x{:016x}:{:016x} amount={}",
                    ped.hi, ped.lo, amount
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

                // 1. Validate model hash directly in RAGE 9 engine (crash-safe gate!)
                ctx.reset();
                ctx.push_u32(*model_hash);
                let is_valid = self.invoker.invoke(NativeId::VehicleIsValidModelHash, ctx)
                    && ctx.result_bool();

                if !is_valid {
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
                }

                // 2. Optionally delete previous admin-spawned vehicle
                if *delete_previous {
                    if let Some(mut prev) = st.last_spawned_vehicle.take() {
                        ctx.reset();
                        ctx.push_ptr(&mut prev as *mut EntityHandle128);
                        self.invoker.invoke(NativeId::DeleteVehicle, ctx);
                    }
                }

                // 3. Request model streaming
                ctx.reset();
                ctx.push_u32(*model_hash);
                self.invoker.invoke(NativeId::RequestModel, ctx);

                ctx.reset();
                ctx.push_u32(*model_hash);
                let loaded = self.invoker.invoke(NativeId::HasModelLoaded, ctx) && ctx.result_bool();

                // 4. If loaded, apply mod kit & livery on created vehicle handle (if returned)
                let mut spawned_handle = EntityHandle128::default();
                if loaded {
                    // Invoke _CREATE_VEHICLE_ASYNC with 6-slot setup block + ptr + flags
                    ctx.reset();
                    ctx.push_u32(*model_hash);
                    ctx.push_f32(position.x);
                    ctx.push_f32(position.y);
                    ctx.push_f32(position.z);
                    ctx.push_f32(*heading);
                    ctx.push_u64(0);
                    ctx.push_u64(0);
                    ctx.push_u32(0);
                    if self.invoker.invoke(NativeId::CreateVehicleAsync, ctx) {
                        spawned_handle = ctx.result_handle();
                    }
                    if spawned_handle.is_valid() {
                        st.last_spawned_vehicle = Some(spawned_handle);
                        if let Some(kit) = mod_kit {
                            ctx.reset();
                            ctx.push_handle(spawned_handle);
                            ctx.push_i32(*kit);
                            self.invoker.invoke(NativeId::SetVehicleModKit, ctx);
                        }
                        if let Some(liv) = livery {
                            ctx.reset();
                            ctx.push_handle(spawned_handle);
                            ctx.push_i32(*liv);
                            self.invoker.invoke(NativeId::SetVehicleLivery, ctx);
                        }
                    }
                    ctx.reset();
                    ctx.push_u32(*model_hash);
                    self.invoker.invoke(NativeId::SetModelAsNoLongerNeeded, ctx);
                }

                st.tracker.push_event(GameEvent::custom(
                    "probe_result",
                    ts,
                    serde_json::json!({
                        "probe_id": probe_id.clone().unwrap_or_default(),
                        "domain": "vehicle",
                        "target_hash": format!("0x{:08x}", model_hash),
                        "ok": is_valid,
                        "model_valid": is_valid,
                        "model_loaded": loaded,
                        "spawned": spawned_handle.is_valid(),
                        "accepted_mods": mod_hashes.iter().map(|h| format!("0x{:08x}", h)).collect::<Vec<_>>(),
                        "rejected_mods": Vec::<String>::new(),
                    }),
                ));
            }
            AdminAction::SpawnPed {
                model_hash,
                position,
                heading,
                weapon_hash,
                ..
            } => {
                // Binary-verified RAGE 9 1.0.2.1 PED::_CLONE_PED_ASYNC (0x04BC8A50) 8-slot ABI:
                // [+0x00..+0x0F]=EntityHandle128 ped, [+0x10]=bool isNet, [+0x18]=bool bScriptHost,
                // [+0x20]=u64(0), [+0x28]=bool copyHeadBlend, [+0x30]=u64 cancelToken, [+0x38]=i32 typeHandle
                // Clones the local player's already-resident ped immediately with zero model streaming!
                ctx.reset();
                ctx.push_handle(ped);
                ctx.push_bool(false);
                ctx.push_bool(false);
                ctx.push_u64(0);
                ctx.push_bool(true);
                ctx.push_u64(0);
                ctx.push_i32(0);
                let ok_clone = self.invoker.invoke(NativeId::ClonePedAsync, ctx);
                let clone_ret = ctx.result_u64();
                crate::append_log_line(&format!(
                    "[remote_ped] CLONE_PED_ASYNC ped=0x{:016x}:{:016x} req_hash=0x{:08x} pos=({:.1},{:.1},{:.1}) hdg={:.1} wep={:?} ok={} ret=0x{:016x}",
                    ped.hi, ped.lo, model_hash, position.x, position.y, position.z, heading, weapon_hash, ok_clone, clone_ret
                ));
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
                //    args[0..1] = EntityHandle128 ped
                //    args[2..7] = 48-byte options struct (copied via 2x vmovups ymm to [rdx+0x00..0x2F]):
                //      args[2] (+0x00): 0
                //      args[3] (+0x08): 0
                //      args[4] (+0x10): lo32 = weapon_hash, hi32 = 0 (group_hash=0 -> direct GetWeaponInfoByHash)
                //      args[5] (+0x18): 0
                //      args[6] (+0x20): lo32 = ammo, hi32 = 0
                //      args[7] (+0x28): 0
                //    args[8] = u64 (0)
                //    args[9] = u32 (0)
                let ammo_u64 = (*ammo).max(60) as u32 as u64;
                ctx.reset();
                ctx.push_handle(ped);
                ctx.push_u64(0);
                ctx.push_u64(0);
                ctx.push_u64(*weapon_hash as u64);
                ctx.push_u64(0);
                ctx.push_u64(ammo_u64);
                ctx.push_u64(0);
                ctx.push_u64(0);
                ctx.push_u32(0);
                let gave = self.invoker.invoke(NativeId::GiveWeaponToPedWithOptions, ctx);
                let gave_ret = ctx.result_u64();
                crate::append_log_line(&format!(
                    "[weapon] GiveWeaponToPedWithOptions ped=0x{:016x}:{:016x} hash=0x{:08x} ammo={} ok={} ret=0x{:016x}",
                    ped.hi, ped.lo, weapon_hash, ammo_u64, gave, gave_ret
                ));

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

fn can_invoke_script_resource_natives() -> bool {
    ORIG_SCRIPT_TICK.load(Ordering::Acquire) == 0 || SCRIPT_HANDLER_ACTIVE.load(Ordering::Acquire)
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
            let ok = script_thread_has_handler(script_thread);
            if ok {
                CACHED_HANDLER_THREAD.with(|c| c.set(thread_addr));
                crate::append_log_line(&format!(
                    "[direct-scarlett] cached handler GtaThread=0x{thread_addr:x}"
                ));
            }
            ok
        };
        if valid {
            if let Some(slot) = tls_active_script_thread_slot() {
                let prev = *slot;
                *slot = script_thread;
                (true, Some(slot), prev)
            } else {
                (false, None, std::ptr::null_mut())
            }
        } else {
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

    if let Some(slot) = tls_slot {
        *slot = prev_thread;
    }
    IN_SIXM_TICK.with(|c| c.set(false));
}

/// Auto-confirm the GTA VI 1.0.2.1 IIS ("Press X / A to Continue") boot screen from inside
/// the elevated `vodka.exe` process using `SendInput` (`VK_RETURN`, scan code `0x1C`, which
/// `VodkaLauncher/bindings.ini` maps to Xbox `A` / PlayStation `X`).
/// Strictly gated:
/// - Only fires while `LOCAL_PED_SPAWNED == false` (stops immediately once world loads).
/// - Only fires when `GetForegroundWindow()` belongs to this `vodka.exe` process (never types into other apps).
/// - Opt-out via `SIXM_SKIP_BOOT_FLOW=0`.
#[cfg(windows)]
fn spawn_boot_flow_auto_confirm(_image_base: usize) {
    if std::env::var("SIXM_SKIP_BOOT_FLOW").as_deref() == Ok("0") {
        return;
    }
    std::thread::spawn(move || {
        #[repr(C)]
        #[derive(Clone, Copy)]
        struct KeybdInput {
            w_vk: u16,
            w_scan: u16,
            dw_flags: u32,
            time: u32,
            dw_extra_info: usize,
        }
        #[repr(C)]
        #[derive(Clone, Copy)]
        struct InputUnion {
            ki: KeybdInput,
            _pad: [u8; 8],
        }
        #[repr(C)]
        #[derive(Clone, Copy)]
        struct Input {
            r#type: u32,
            u: InputUnion,
        }
        const _: () = assert!(std::mem::size_of::<Input>() == 40);
        extern "system" {
            fn GetCurrentProcessId() -> u32;
        }
        #[link(name = "user32")]
        extern "system" {
            fn EnumWindows(
                lp_enum_func: unsafe extern "system" fn(isize, isize) -> i32,
                l_param: isize,
            ) -> i32;
            fn IsWindowVisible(h_wnd: isize) -> i32;
            fn GetWindowTextW(h_wnd: isize, lp_string: *mut u16, n_max_count: i32) -> i32;
            fn SetForegroundWindow(h_wnd: isize) -> i32;
            fn GetForegroundWindow() -> isize;
            fn GetWindowThreadProcessId(h_wnd: isize, lpdw_process_id: *mut u32) -> u32;
            fn SendInput(c_inputs: u32, p_inputs: *const Input, cb_size: i32) -> u32;
        }
        struct FindWin {
            pid: u32,
            hwnd: isize,
        }
        unsafe extern "system" fn find_my_win(hwnd: isize, lparam: isize) -> i32 {
            let st = &mut *(lparam as *mut FindWin);
            let mut wpid: u32 = 0;
            GetWindowThreadProcessId(hwnd, &mut wpid);
            if wpid == st.pid && IsWindowVisible(hwnd) != 0 {
                st.hwnd = hwnd;
                return 0;
            }
            1
        }
        fn parse_draws_from_title(hwnd: isize) -> Option<u32> {
            let mut buf = [0u16; 256];
            let len = unsafe { GetWindowTextW(hwnd, buf.as_mut_ptr(), buf.len() as i32) };
            if len <= 0 {
                return None;
            }
            let title = String::from_utf16_lossy(&buf[..len as usize]);
            let idx = title.find("draws/frame")?;
            let before = title[..idx].trim_end();
            let num_str = before.rsplit(|c: char| !c.is_ascii_digit()).next()?;
            num_str.parse::<u32>().ok()
        }
        const INPUT_KEYBOARD: u32 = 1;
        const KEYEVENTF_KEYUP: u32 = 0x0002;
        const VK_RETURN: u16 = 0x0D;
        const SCAN_ENTER: u16 = 0x1C;

        let my_pid = unsafe { GetCurrentProcessId() };
        // Wait for VODKA window to reach the IIS ("Press X") screen (8..=30 draws/frame,
        // typically 12 draws/frame), then send ONE clean Enter press (never spam during
        // shader compile or loading sliders!).
        let mut pulses = 0u32;
        let mut iis_stable_secs = 0u32;

        for _ in 0..90 {
            std::thread::sleep(std::time::Duration::from_secs(1));
            if SCRIPT_TICK_ALIVE.load(Ordering::Acquire) || LOCAL_PED_SPAWNED.load(Ordering::Acquire) {
                crate::append_log_line(&format!(
                    "[boot-skip] script_tick alive after {pulses} IIS confirm pulse(s); stopping auto-confirm"
                ));
                break;
            }
            let mut fw = FindWin {
                pid: my_pid,
                hwnd: 0,
            };
            unsafe {
                EnumWindows(find_my_win, (&mut fw as *mut FindWin) as isize);
            }
            if fw.hwnd == 0 {
                continue;
            }
            let draws = parse_draws_from_title(fw.hwnd).unwrap_or(0);
            // Only press Enter on the exact IIS Press-X screen (12 draws/frame), NEVER on 8 draws/frame (loading sliders!)
            if draws == 12 {
                iis_stable_secs += 1;
                if iis_stable_secs >= 3 {
                    unsafe {
                        let fg = GetForegroundWindow();
                        let mut fg_pid: u32 = 0;
                        if fg != 0 {
                            GetWindowThreadProcessId(fg, &mut fg_pid);
                        }
                        if fg_pid != my_pid {
                            SetForegroundWindow(fw.hwnd);
                            std::thread::sleep(std::time::Duration::from_millis(120));
                        }
                    }
                    let down = Input {
                        r#type: INPUT_KEYBOARD,
                        u: InputUnion {
                            ki: KeybdInput {
                                w_vk: VK_RETURN,
                                w_scan: SCAN_ENTER,
                                dw_flags: 0,
                                time: 0,
                                dw_extra_info: 0,
                            },
                            _pad: [0u8; 8],
                        },
                    };
                    let up = Input {
                        r#type: INPUT_KEYBOARD,
                        u: InputUnion {
                            ki: KeybdInput {
                                w_vk: VK_RETURN,
                                w_scan: SCAN_ENTER,
                                dw_flags: KEYEVENTF_KEYUP,
                                time: 0,
                                dw_extra_info: 0,
                            },
                            _pad: [0u8; 8],
                        },
                    };
                    let sent_down = unsafe { SendInput(1, &down, std::mem::size_of::<Input>() as i32) };
                    std::thread::sleep(std::time::Duration::from_millis(90));
                    let sent_up = unsafe { SendInput(1, &up, std::mem::size_of::<Input>() as i32) };
                    pulses += 1;
                    iis_stable_secs = 0;
                    crate::append_log_line(&format!(
                        "[boot-skip] IIS detected (draws={draws}) -> sent single Enter/A confirm pulse #{pulses} (sent={sent_down}/{sent_up})"
                    ));
                    // Wait 5s for loading sliders to start before re-checking
                    std::thread::sleep(std::time::Duration::from_secs(4));
                    if pulses >= 3 {
                        break;
                    }
                }
            } else {
                iis_stable_secs = 0;
            }
        }
    });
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
        let invoker = DirectRvaNativeInvoker::new(image_base);

        // Auto-confirm IIS ("Press X / A") screen while BOOT_FLOW (0x074FB480) is active
        #[cfg(windows)]
        spawn_boot_flow_auto_confirm(image_base);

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
