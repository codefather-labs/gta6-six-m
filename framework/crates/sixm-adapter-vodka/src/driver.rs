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
use sixm_protocol::{EntityTransform, GameEvent, Vec3};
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
pub enum RemotePedSlot {
    PendingModelLoad {
        model_hash: u32,
        display_name: String,
        transform: EntityTransform,
    },
    Spawned {
        handle: i32,
        model_hash: u32,
    },
}

/// Verified Jason character model hash (`0x072B3FF4`) for clean default freeroam / bot testing.
pub const DEFAULT_JASON_MODEL_HASH: u32 = 0x072B_3FF4;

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
            invincible: true,
            suppress_campaign_scripts: true,
        }
    }
}

struct EngineState {
    freeroam_unlocked: bool,
    terminated_scripts: Vec<String>,
    observed_scripts: Vec<String>,
    remote_slots: HashMap<Uuid, RemotePedSlot>,
    next_synthetic_handle: i32,
    tracker: PlayerLifecycleTracker,
    native_tap: Box<dyn NativeEventTap>,
    cached_local_sample: LocalPlayerSample,
    tick_count: u64,
    pending_teleport: Option<(Vec3, Option<f32>, bool)>,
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
                next_synthetic_handle: 1000,
                tracker,
                native_tap,
                cached_local_sample: LocalPlayerSample::default(),
                tick_count: 0,
                pending_teleport: None,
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
                        let name_ptr = ctx.result_ptr::<c_char>();
                        if !name_ptr.is_null() {
                            let name = unsafe { CStr::from_ptr(name_ptr) }
                                .to_string_lossy()
                                .into_owned();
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

        {
            let mut st = self.state.lock().unwrap();
            st.cached_local_sample = sample;
            st.tick_count = st.tick_count.saturating_add(1);
            st.tracker.observe_local_player(ped.low_i32(), sample);
            st.tracker.observe_character_state(ped.low_i32(), sample, flags);
            if st.tick_count == 1 || st.tick_count % 300 == 0 {
                crate::append_log_line(&format!(
                    "[telemetry] tick={} ped=0x{:016x}:{:016x} pos=({:.3}, {:.3}, {:.3}) heading={:.2} hp={} armor={} idle={} ragdoll={} swim={} air={} still={} stopped={} cutscene={}",
                    st.tick_count,
                    ped.hi,
                    ped.lo,
                    sample.transform.position.x,
                    sample.transform.position.y,
                    sample.transform.position.z,
                    sample.transform.heading,
                    sample.health,
                    sample.armor,
                    st.tracker.is_idle(),
                    flags.is_ragdoll,
                    flags.is_swimming,
                    flags.is_in_air,
                    flags.is_still,
                    flags.is_stopped,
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
                        ctx.reset();
                        ctx.push_u32(DEFAULT_JASON_MODEL_HASH);
                        self.invoker.invoke(NativeId::RequestModel, &mut ctx);
                        st.remote_slots.insert(
                            *entity_id,
                            RemotePedSlot::PendingModelLoad {
                                model_hash: DEFAULT_JASON_MODEL_HASH,
                                display_name: display_name.clone(),
                                transform: *transform,
                            },
                        );
                    }
                }
                GameTickCommand::UpdateRemote {
                    entity_id,
                    transform,
                    ..
                } => match st.remote_slots.get_mut(entity_id) {
                    Some(RemotePedSlot::PendingModelLoad { transform: tf, .. }) => {
                        *tf = *transform;
                    }
                    Some(RemotePedSlot::Spawned { handle, .. }) => {
                        let h = *handle;
                        self.apply_entity_transform(&mut ctx, h, *transform);
                    }
                    None => {}
                },
                GameTickCommand::DespawnRemote { entity_id } => {
                    if let Some(RemotePedSlot::Spawned { mut handle, .. }) =
                        st.remote_slots.remove(entity_id)
                    {
                        ctx.reset();
                        ctx.push_ptr(&mut handle as *mut i32);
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
            let Some(RemotePedSlot::PendingModelLoad {
                model_hash,
                transform,
                ..
            }) = st.remote_slots.get(&id).cloned()
            else {
                continue;
            };
            ctx.reset();
            ctx.push_u32(model_hash);
            if self.invoker.invoke(NativeId::HasModelLoaded, &mut ctx) && ctx.result_bool() {
                // Spawn remote ped via PED::_CREATE_PED_WITH_FLAGS (fallback to synthetic handle in mock)
                ctx.reset();
                ctx.push_i32(4); // PED_TYPE_CIVMALE
                ctx.push_u32(model_hash);
                ctx.push_f32(transform.position.x);
                ctx.push_f32(transform.position.y);
                ctx.push_f32(transform.position.z);
                ctx.push_f32(transform.heading);
                ctx.push_bool(false);
                ctx.push_bool(true);
                let handle = if self.invoker.invoke(NativeId::CreatePedWithFlags, &mut ctx)
                    && ctx.result_i32() != 0
                {
                    ctx.result_i32()
                } else {
                    st.next_synthetic_handle += 1;
                    st.next_synthetic_handle
                };

                ctx.reset();
                ctx.push_i32(handle);
                ctx.push_bool(true);
                ctx.push_bool(true);
                self.invoker
                    .invoke(NativeId::SetEntityAsMissionEntity, &mut ctx);

                ctx.reset();
                ctx.push_i32(handle);
                ctx.push_bool(true);
                self.invoker
                    .invoke(NativeId::SetBlockingOfNonTemporaryEvents, &mut ctx);

                ctx.reset();
                ctx.push_i32(handle);
                self.invoker
                    .invoke(NativeId::ClearPedTasksImmediately, &mut ctx);

                self.apply_entity_transform(&mut ctx, handle, transform);

                ctx.reset();
                ctx.push_u32(model_hash);
                self.invoker
                    .invoke(NativeId::SetModelAsNoLongerNeeded, &mut ctx);

                st.remote_slots.insert(
                    id,
                    RemotePedSlot::Spawned {
                        handle,
                        model_hash,
                    },
                );
            }
        }
    }

    fn apply_entity_transform(&self, ctx: &mut NativeContext, handle: i32, tf: EntityTransform) {
        ctx.reset();
        ctx.push_i32(handle);
        ctx.push_f32(tf.position.x);
        ctx.push_f32(tf.position.y);
        ctx.push_f32(tf.position.z);
        ctx.push_bool(false);
        ctx.push_bool(false);
        ctx.push_bool(false);
        self.invoker
            .invoke(NativeId::SetEntityCoordsNoOffset, ctx);

        ctx.reset();
        ctx.push_i32(handle);
        ctx.push_f32(tf.heading);
        self.invoker.invoke(NativeId::SetEntityHeading, ctx);

        ctx.reset();
        ctx.push_i32(handle);
        ctx.push_f32(tf.velocity.x);
        ctx.push_f32(tf.velocity.y);
        ctx.push_f32(tf.velocity.z);
        self.invoker.invoke(NativeId::SetEntityVelocity, ctx);
    }

    pub fn slot_state(&self, entity_id: &Uuid) -> Option<RemotePedSlot> {
        self.state.lock().unwrap().remote_slots.get(entity_id).cloned()
    }
}

/// Exact GTA VI `script_tick` signature (`RVA 0x03DE2550`): `void script_tick(void* script_thread)`.
type Gta6ScriptTickFn = unsafe extern "C" fn(*mut c_void);

static ORIG_SCRIPT_TICK: AtomicUsize = AtomicUsize::new(0);

thread_local! {
    static IN_SIXM_TICK: Cell<bool> = const { Cell::new(false) };
}

unsafe extern "C" fn sixm_script_tick_detour(script_thread: *mut c_void) {
    let orig_addr = ORIG_SCRIPT_TICK.load(Ordering::Acquire);
    if orig_addr != 0 {
        let orig: Gta6ScriptTickFn = std::mem::transmute(orig_addr);
        orig(script_thread);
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
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        crate::rp_vodka_pump_tick();
    }));
    IN_SIXM_TICK.with(|c| c.set(false));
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
