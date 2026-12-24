use crate::guard::locate_scarlett_image_base;
use crate::natives::{DirectRvaNativeInvoker, NativeContext, NativeId, NativeInvoker};
use crate::queue::GameTickCommand;
use crate::signatures::scarlett_1_0_2_1::{SCARLETT_HOOK_SLOTS, SCARLETT_PROFILE};
use rp_client_core::LocalPlayerSample;
use rp_protocol::EntityTransform;
use std::collections::HashMap;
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

/// Internal driver boundary inside `rp-adapter-vodka` allowing Stage 1 (VODKA)
/// and Stage 2 (launcher-independent direct Scarlett hook) to share the exact same adapter core.
pub trait ScarlettDriver: Send + Sync {
    fn driver_name(&self) -> &'static str;
    fn is_live_hooked(&self) -> bool;
    fn read_local_sample(&self, fallback: LocalPlayerSample) -> LocalPlayerSample;
    fn apply_tick_commands(&self, commands: &[GameTickCommand]);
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
            use std::ffi::c_void;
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

/// Default freeroam ped model hash placeholder (overridden by server/character appearance).
pub const DEFAULT_REMOTE_PED_MODEL_HASH: u32 = 0x705E61F2;

#[derive(Default)]
struct EngineState {
    freeroam_unlocked: bool,
    remote_slots: HashMap<Uuid, RemotePedSlot>,
    next_synthetic_handle: i32,
}

/// Game-tick state machine for `DirectScarlettDriver`, generic over `NativeInvoker`
/// so the entire local-read, remote-ped streaming, and CON-4 campaign-suppression pipeline
/// is 100% testable headlessly via `MockNativeInvoker` and runs live on `script_tick`.
pub struct DirectScarlettEngine<I: NativeInvoker> {
    invoker: I,
    state: Mutex<EngineState>,
}

impl<I: NativeInvoker> DirectScarlettEngine<I> {
    pub fn new(invoker: I) -> Self {
        Self {
            invoker,
            state: Mutex::new(EngineState {
                freeroam_unlocked: false,
                remote_slots: HashMap::new(),
                next_synthetic_handle: 1000,
            }),
        }
    }

    /// CON-4: Unlocks player freeroam control while leaving ALL ambient NPCs, traffic,
    /// aircraft, wildlife, and police/wanted mechanics completely untouched (1.0).
    pub fn ensure_freeroam_unlocked(&self) {
        let mut st = self.state.lock().unwrap();
        if st.freeroam_unlocked {
            return;
        }
        let mut ctx = NativeContext::new();
        ctx.reset();
        if self.invoker.invoke(NativeId::PlayerId, &mut ctx) {
            let player_id = ctx.result_i32();
            ctx.reset();
            ctx.push_i32(player_id);
            ctx.push_bool(true);
            ctx.push_i32(0);
            self.invoker.invoke(NativeId::SetPlayerControl, &mut ctx);
            st.freeroam_unlocked = true;
        }
    }

    /// Reads the live local player ped's coords, heading, and health on `script_tick`.
    pub fn read_local_player_live(&self, fallback: LocalPlayerSample) -> LocalPlayerSample {
        let mut ctx = NativeContext::new();
        ctx.reset();
        if !self.invoker.invoke(NativeId::PlayerPedId, &mut ctx) {
            return fallback;
        }
        let ped = ctx.result_i32();
        if ped == 0 {
            return fallback;
        }

        let mut sample = fallback;

        ctx.reset();
        ctx.push_i32(ped);
        ctx.push_bool(true);
        if self.invoker.invoke(NativeId::GetEntityCoords, &mut ctx) {
            sample.transform.position = ctx.result_vec3();
        }

        ctx.reset();
        ctx.push_i32(ped);
        if self.invoker.invoke(NativeId::GetEntityHeading, &mut ctx) {
            sample.transform.heading = ctx.result_f32();
        }

        ctx.reset();
        ctx.push_i32(ped);
        if self.invoker.invoke(NativeId::GetEntityHealth, &mut ctx) {
            let hp = ctx.result_i32().clamp(0, u16::MAX as i32) as u16;
            sample.health = hp;
        }

        sample
    }

    /// Processes a drained `GameTickCommand` batch and advances the model-streaming state machine.
    pub fn step_tick_commands(&self, commands: &[GameTickCommand]) {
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
                        ctx.push_u32(DEFAULT_REMOTE_PED_MODEL_HASH);
                        self.invoker.invoke(NativeId::RequestModel, &mut ctx);
                        st.remote_slots.insert(
                            *entity_id,
                            RemotePedSlot::PendingModelLoad {
                                model_hash: DEFAULT_REMOTE_PED_MODEL_HASH,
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
            }
        }

        // Advance any PendingModelLoad slots whose model has finished streaming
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
                st.next_synthetic_handle += 1;
                let handle = st.next_synthetic_handle;

                // Isolate remote ped from story AI and place at network transform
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

pub struct DirectScarlettDriver {
    engine: DirectScarlettEngine<DirectRvaNativeInvoker>,
}

impl DirectScarlettDriver {
    pub fn try_probe() -> Option<Self> {
        let has_tick_pattern = SCARLETT_HOOK_SLOTS.game_tick_hook_pattern.is_some();
        if !has_tick_pattern {
            return None;
        }
        let image_base = locate_scarlett_image_base(&SCARLETT_PROFILE)?;
        let invoker = DirectRvaNativeInvoker::new(image_base);
        Some(Self {
            engine: DirectScarlettEngine::new(invoker),
        })
    }
}

impl ScarlettDriver for DirectScarlettDriver {
    fn driver_name(&self) -> &'static str {
        "direct-scarlett-aob"
    }

    fn is_live_hooked(&self) -> bool {
        true
    }

    fn read_local_sample(&self, fallback: LocalPlayerSample) -> LocalPlayerSample {
        self.engine.read_local_player_live(fallback)
    }

    fn apply_tick_commands(&self, commands: &[GameTickCommand]) {
        self.engine.step_tick_commands(commands);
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
