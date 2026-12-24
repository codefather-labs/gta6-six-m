use sixm_adapter_vodka::driver::{DirectScarlettEngine, FreeroamBootstrapConfig, RemotePedSlot};
use sixm_adapter_vodka::natives::{NativeContext, NativeId, NativeInvoker};
use sixm_adapter_vodka::queue::GameTickCommand;
use sixm_client_core::LocalPlayerSample;
use sixm_protocol::{EntityTransform, Vec3};
use std::ffi::CString;
use std::sync::{
    atomic::{AtomicBool, AtomicUsize, Ordering},
    Mutex,
};
use uuid::Uuid;

struct MockNativeInvoker {
    model_ready: AtomicBool,
    iter_idx: AtomicUsize,
    script_names: Vec<CString>,
    calls: Mutex<Vec<NativeId>>,
}

impl MockNativeInvoker {
    fn new(model_ready: bool) -> Self {
        Self {
            model_ready: AtomicBool::new(model_ready),
            iter_idx: AtomicUsize::new(0),
            script_names: vec![
                CString::new("story_flow_controller").unwrap(),
                CString::new("ambient_traffic_manager").unwrap(),
                CString::new("prologue_mission_01").unwrap(),
                CString::new("police_dispatch_ambient").unwrap(),
            ],
            calls: Mutex::new(Vec::new()),
        }
    }

    fn has_called(&self, id: NativeId) -> bool {
        self.calls.lock().unwrap().contains(&id)
    }
}

impl NativeInvoker for MockNativeInvoker {
    fn invoke(&self, id: NativeId, ctx: &mut NativeContext) -> bool {
        self.calls.lock().unwrap().push(id);
        match id {
            NativeId::PlayerId => ctx.set_return_i32(0),
            NativeId::PlayerPedId => ctx.set_return_i32(42),
            NativeId::GetEntityCoords => ctx.set_return_vec3(Vec3 {
                x: 123.5,
                y: -456.25,
                z: 22.0,
            }),
            NativeId::GetEntityHeading => ctx.set_return_f32(180.0),
            NativeId::GetEntityHealth => ctx.set_return_i32(97),
            NativeId::IsScreenFadedOut => ctx.set_return_u64(1),
            NativeId::ScriptThreadIteratorReset => self.iter_idx.store(0, Ordering::SeqCst),
            NativeId::ScriptThreadIteratorGetNextThreadId => {
                let i = self.iter_idx.fetch_add(1, Ordering::SeqCst);
                if i < self.script_names.len() {
                    ctx.set_return_i32((i + 1) as i32);
                } else {
                    ctx.set_return_i32(0);
                }
            }
            NativeId::GetNameOfScriptWithThisId => {
                let tid = ctx.arg_u64(0) as usize;
                if tid >= 1 && tid <= self.script_names.len() {
                    ctx.set_return_ptr(self.script_names[tid - 1].as_ptr());
                }
            }
            NativeId::HasModelLoaded => {
                ctx.set_return_u64(if self.model_ready.load(Ordering::SeqCst) { 1 } else { 0 })
            }
            NativeId::CreatePedWithFlags => ctx.set_return_i32(777),
            _ => {}
        }
        true
    }
}

#[tokio::test]
async fn direct_scarlett_engine_drives_invincible_freeroam_campaign_filter_and_bot_peds() {
    let mock = MockNativeInvoker::new(true);
    let engine = DirectScarlettEngine::with_config(
        mock,
        FreeroamBootstrapConfig {
            spawn_pos: Some(Vec3 { x: 0.0, y: 0.0, z: 50.0 }),
            invincible: true,
            suppress_campaign_scripts: true,
        },
    );

    // 1. Live local player read
    let sample = engine.read_local_player_live(LocalPlayerSample::default());
    assert!((sample.transform.position.x - 123.5).abs() < 1e-4);
    assert!((sample.transform.heading - 180.0).abs() < 1e-4);
    assert_eq!(sample.health, 97);

    // 2. Spawn remote bot ped (also triggers CON-4 freeroam bootstrap + invincibility + campaign filter)
    let bot_id = Uuid::new_v4();
    engine.step_tick_commands(&[GameTickCommand::SpawnRemote {
        entity_id: bot_id,
        display_name: "SixMBot #1".into(),
        transform: EntityTransform {
            position: Vec3 { x: 130.0, y: -450.0, z: 22.0 },
            heading: 90.0,
            on_foot: true,
            ..Default::default()
        },
    }]);

    // Verify CON-4: ONLY story/mission scripts terminated; ambient traffic & police kept alive!
    let terminated = engine.terminated_scripts();
    assert_eq!(
        terminated,
        vec!["story_flow_controller", "prologue_mission_01"]
    );
    assert_eq!(engine.observed_scripts().len(), 4);

    // Verify remote ped spawned with real CREATE_PED_WITH_FLAGS handle (777)
    assert!(matches!(
        engine.slot_state(&bot_id),
        Some(RemotePedSlot::Spawned { handle: 777, .. })
    ));

    // 3. Update transform & Despawn
    engine.step_tick_commands(&[GameTickCommand::UpdateRemote {
        entity_id: bot_id,
        transform: EntityTransform {
            position: Vec3 { x: 132.0, y: -448.0, z: 22.0 },
            heading: 95.0,
            on_foot: true,
            ..Default::default()
        },
        health: 100,
        armor: 25,
    }]);
    engine.step_tick_commands(&[GameTickCommand::DespawnRemote { entity_id: bot_id }]);
    assert!(engine.slot_state(&bot_id).is_none());
}
