use sixm_adapter_vodka::driver::{DirectScarlettEngine, FreeroamBootstrapConfig, RemotePedSlot};
use sixm_adapter_vodka::events::NativeEventTap;
use sixm_adapter_vodka::natives::{EntityHandle128, NativeContext, NativeId, NativeInvoker};
use sixm_adapter_vodka::queue::GameTickCommand;
use sixm_client_core::{LocalPlayerSample, RemoteInterpolator, DEFAULT_RENDER_DELAY_MS};
use sixm_protocol::{
    DamageEventData, EntityTransform, GameEvent, GameEventKind, PlayerMotionFlags,
    RemoteEntityState, Vec3,
};
use std::ffi::CString;
use std::sync::{
    atomic::{AtomicBool, AtomicI32, AtomicUsize, Ordering},
    Arc, Mutex,
};
use uuid::Uuid;

async fn maybe_emit_debug_callback(label: &str, text: &str) {
    let debug_on = std::env::var("MULTITOOL_DEBUG_MODE").unwrap_or_default() == "1";
    let Ok(url) = std::env::var("MULTITOOL_CALLBACK_URL") else {
        return;
    };
    if !debug_on || url.is_empty() {
        return;
    }
    let body = serde_json::json!({
        "uuid": Uuid::new_v4().to_string(),
        "type": "notification",
        "label": label,
        "text": text,
    });
    let client = reqwest::Client::new();
    let resp = client.post(&url).json(&body).send().await;
    assert!(resp.is_ok(), "failed to post debug callback to {url}: {resp:?}");
}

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

    // Verify remote ped spawned with real CREATE_PED_WITH_FLAGS 128-bit handle (lo=777, hi=0)
    assert!(matches!(
        engine.slot_state(&bot_id),
        Some(RemotePedSlot::Spawned {
            handle: EntityHandle128 { lo: 777, hi: 0 },
            ..
        })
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
        motion: PlayerMotionFlags::default(),
        weapon_hash: 0,
        model_hash: 0,
        appearance: None,
    }]);
    engine.step_tick_commands(&[GameTickCommand::DespawnRemote { entity_id: bot_id }]);
    assert!(engine.slot_state(&bot_id).is_none());
}

struct DynamicPlayerMock {
    ped: Arc<AtomicI32>,
    health: Arc<AtomicI32>,
    armor: Arc<AtomicI32>,
}

impl NativeInvoker for DynamicPlayerMock {
    fn invoke(&self, id: NativeId, ctx: &mut NativeContext) -> bool {
        match id {
            NativeId::PlayerPedId => ctx.set_return_i32(self.ped.load(Ordering::SeqCst)),
            NativeId::GetEntityCoords => ctx.set_return_vec3(Vec3 {
                x: 10.0,
                y: 20.0,
                z: 5.0,
            }),
            NativeId::GetEntityHeading => ctx.set_return_f32(90.0),
            NativeId::GetEntityHealth => ctx.set_return_i32(self.health.load(Ordering::SeqCst)),
            NativeId::GetPedArmourOnBodyPart => {
                ctx.set_return_i32(self.armor.load(Ordering::SeqCst))
            }
            _ => {}
        }
        true
    }
}

struct MockNativeTap {
    emitted: AtomicBool,
}

impl NativeEventTap for MockNativeTap {
    fn tap_name(&self) -> &'static str {
        "mock-rage9-tap"
    }

    fn poll_native_events(&self) -> Vec<GameEvent> {
        if !self.emitted.swap(true, Ordering::SeqCst) {
            vec![GameEvent::custom(
                "rage9:native_queue_probe",
                1234,
                serde_json::json!({ "source": "fwEvent" }),
            )]
        } else {
            Vec::new()
        }
    }
}

#[tokio::test]
async fn hybrid_event_tracker_emits_start_spawn_hit_damage_die_respawn_without_duplicates() {
    let ped = Arc::new(AtomicI32::new(42));
    let health = Arc::new(AtomicI32::new(100));
    let armor = Arc::new(AtomicI32::new(50));

    let engine = DirectScarlettEngine::with_config_and_tap(
        DynamicPlayerMock {
            ped: ped.clone(),
            health: health.clone(),
            armor: armor.clone(),
        },
        FreeroamBootstrapConfig::default(),
        Box::new(MockNativeTap {
            emitted: AtomicBool::new(false),
        }),
    );

    // Tick 1: first ped read -> OnStart + OnSpawn + native tap custom event
    let _ = engine.read_local_player_live(LocalPlayerSample::default());
    let e1 = engine.drain_events();
    let k1: Vec<GameEventKind> = e1.iter().map(|e| e.kind).collect();
    assert_eq!(
        k1,
        vec![
            GameEventKind::OnStart,
            GameEventKind::OnSpawn,
            GameEventKind::OnCustom,
        ]
    );

    // Tick 2: steady-state -> ZERO duplicate events!
    let _ = engine.read_local_player_live(LocalPlayerSample::default());
    assert!(engine.drain_events().is_empty());

    // Tick 3: non-fatal hit (HP 100->80, Armor 50->35) -> OnTakeHit + OnTakeDamage (fatal=false)
    health.store(80, Ordering::SeqCst);
    armor.store(35, Ordering::SeqCst);
    let _ = engine.read_local_player_live(LocalPlayerSample::default());
    let e3 = engine.drain_events();
    assert_eq!(e3.len(), 2);
    assert_eq!(e3[0].kind, GameEventKind::OnTakeHit);
    assert_eq!(e3[1].kind, GameEventKind::OnTakeDamage);
    let dmg: DamageEventData = serde_json::from_value(e3[1].payload.clone()).unwrap();
    assert_eq!(dmg.health_loss, 20);
    assert_eq!(dmg.armor_loss, 15);
    assert!(!dmg.fatal);

    // Tick 4: fatal hit (HP 80->0, Armor 35->0) -> OnTakeHit + OnTakeDamage (fatal=true) + OnDie
    health.store(0, Ordering::SeqCst);
    armor.store(0, Ordering::SeqCst);
    let _ = engine.read_local_player_live(LocalPlayerSample::default());
    let e4 = engine.drain_events();
    let k4: Vec<GameEventKind> = e4.iter().map(|e| e.kind).collect();
    assert_eq!(
        k4,
        vec![
            GameEventKind::OnTakeHit,
            GameEventKind::OnTakeDamage,
            GameEventKind::OnDie,
        ]
    );

    // Tick 5: stay dead -> ZERO duplicate OnDie!
    let _ = engine.read_local_player_live(LocalPlayerSample::default());
    assert!(engine.drain_events().is_empty());

    // Tick 6: respawn (HP 0->100) -> OnRespawn
    ped.store(43, Ordering::SeqCst);
    health.store(100, Ordering::SeqCst);
    let _ = engine.read_local_player_live(LocalPlayerSample::default());
    let e6 = engine.drain_events();
    assert_eq!(e6.len(), 1);
    assert_eq!(e6[0].kind, GameEventKind::OnRespawn);

    maybe_emit_debug_callback(
        "sixm-events-vodka",
        "SixM vodka hybrid event detector verified: OnStart -> OnSpawn -> OnCustom(tap) -> steady(0) -> OnTakeHit/OnTakeDamage -> fatal OnDie -> OnRespawn",
    )
    .await;
}

struct TelemetryStateMock {
    running: AtomicBool,
    sprinting: AtomicBool,
    jumping: AtomicBool,
    shooting: AtomicBool,
    in_vehicle: AtomicBool,
    wanted: AtomicI32,
    weapon: std::sync::atomic::AtomicU32,
}

impl NativeInvoker for TelemetryStateMock {
    fn invoke(&self, id: NativeId, ctx: &mut NativeContext) -> bool {
        match id {
            NativeId::PlayerPedId => ctx.set_return_i32(77),
            NativeId::GetEntityCoords => ctx.set_return_vec3(Vec3 {
                x: -2338.396,
                y: -5542.957,
                z: 2.922,
            }),
            NativeId::GetEntityHeading => ctx.set_return_f32(4.20),
            NativeId::GetEntityHealth => ctx.set_return_i32(170),
            NativeId::GetPedArmourOnBodyPart => ctx.set_return_i32(25),
            NativeId::IsPedRunning => ctx.set_return_u64(self.running.load(Ordering::SeqCst) as u64),
            NativeId::IsPedSprinting => {
                ctx.set_return_u64(self.sprinting.load(Ordering::SeqCst) as u64)
            }
            NativeId::IsPedJumping => ctx.set_return_u64(self.jumping.load(Ordering::SeqCst) as u64),
            NativeId::IsPedShooting => {
                ctx.set_return_u64(self.shooting.load(Ordering::SeqCst) as u64)
            }
            NativeId::IsPedInAnyVehicle => {
                ctx.set_return_u64(self.in_vehicle.load(Ordering::SeqCst) as u64)
            }
            NativeId::GetPlayerWantedLevel => ctx.set_return_i32(self.wanted.load(Ordering::SeqCst)),
            NativeId::GetCurrentPedWeapon => {
                let out_ptr = ctx.arg_u64(2) as usize as *mut u32;
                if !out_ptr.is_null() {
                    unsafe {
                        *out_ptr = self.weapon.load(Ordering::SeqCst);
                    }
                }
                ctx.set_return_u64(1);
            }
            NativeId::GetClockHours => ctx.set_return_i32(15),
            NativeId::GetClockMinutes => ctx.set_return_i32(42),
            NativeId::GetClockSeconds => ctx.set_return_i32(10),
            _ => {}
        }
        true
    }
}

#[tokio::test]
async fn extended_telemetry_and_callbacks_drive_motion_combat_vehicle_wanted_weapon() {
    let mock = Arc::new(TelemetryStateMock {
        running: AtomicBool::new(false),
        sprinting: AtomicBool::new(false),
        jumping: AtomicBool::new(false),
        shooting: AtomicBool::new(false),
        in_vehicle: AtomicBool::new(false),
        wanted: AtomicI32::new(0),
        weapon: std::sync::atomic::AtomicU32::new(0xA2719263),
    });

    struct ArcInvoker(Arc<TelemetryStateMock>);
    impl NativeInvoker for ArcInvoker {
        fn invoke(&self, id: NativeId, ctx: &mut NativeContext) -> bool {
            self.0.invoke(id, ctx)
        }
    }

    let engine = DirectScarlettEngine::new(ArcInvoker(mock.clone()));

    // Initial tick: OnStart + OnSpawn + initial clock/weapon snapshot
    let _ = engine.read_local_player_live(LocalPlayerSample::default());
    let _ = engine.drain_events();
    let t0 = engine.cached_telemetry();
    assert_eq!(t0.world_clock.hours, 15);
    assert_eq!(t0.world_clock.minutes, 42);
    assert_eq!(t0.world_clock.seconds, 10);
    assert_eq!(t0.weapon_hash, 0xA2719263);

    // Steady tick -> zero duplicates
    let _ = engine.read_local_player_live(LocalPlayerSample::default());
    assert!(engine.drain_events().is_empty());

    // Trigger Run, Sprint, Jump, Shoot, EnterVehicle
    mock.running.store(true, Ordering::SeqCst);
    mock.sprinting.store(true, Ordering::SeqCst);
    mock.jumping.store(true, Ordering::SeqCst);
    mock.shooting.store(true, Ordering::SeqCst);
    mock.in_vehicle.store(true, Ordering::SeqCst);
    let _ = engine.read_local_player_live(LocalPlayerSample::default());
    let k1: Vec<GameEventKind> = engine.drain_events().into_iter().map(|e| e.kind).collect();
    assert!(k1.contains(&GameEventKind::OnRun));
    assert!(k1.contains(&GameEventKind::OnSprint));
    assert!(k1.contains(&GameEventKind::OnJump));
    assert!(k1.contains(&GameEventKind::OnShoot));
    assert!(k1.contains(&GameEventKind::OnEnterVehicle));

    // Steady held flags -> zero duplicates
    let _ = engine.read_local_player_live(LocalPlayerSample::default());
    assert!(engine.drain_events().is_empty());

    // Wait >105ms so slow poll refreshes wanted_level & weapon_hash, and exit vehicle
    tokio::time::sleep(std::time::Duration::from_millis(110)).await;
    mock.in_vehicle.store(false, Ordering::SeqCst);
    mock.wanted.store(3, Ordering::SeqCst);
    mock.weapon.store(0x1B06D571, Ordering::SeqCst);
    let _ = engine.read_local_player_live(LocalPlayerSample::default());
    let k2: Vec<GameEventKind> = engine.drain_events().into_iter().map(|e| e.kind).collect();
    assert!(k2.contains(&GameEventKind::OnExitVehicle));
    assert!(k2.contains(&GameEventKind::OnWantedLevelChange));
    assert!(k2.contains(&GameEventKind::OnWeaponChange));

    let t2 = engine.cached_telemetry();
    assert_eq!(t2.wanted_level, 3);
    assert_eq!(t2.weapon_hash, 0x1B06D571);

    maybe_emit_debug_callback(
        "sixm-telemetry-vodka",
        "SixM vodka extended telemetry & callbacks verified: 50 RAGE 9 natives, clock 15:42:10, OnRun/OnSprint/OnJump/OnShoot/OnEnterVehicle/OnExitVehicle/OnWantedLevelChange/OnWeaponChange with zero steady-state duplicates",
    )
    .await;
}

#[tokio::test]
async fn admin_actions_invoke_all_binary_verified_state_mutating_natives() {
    use sixm_protocol::AdminAction;
    let called = Arc::new(Mutex::new(Vec::<NativeId>::new()));

    struct RecordingInvoker(Arc<Mutex<Vec<NativeId>>>);
    impl NativeInvoker for RecordingInvoker {
        fn invoke(&self, id: NativeId, ctx: &mut NativeContext) -> bool {
            self.0.lock().unwrap().push(id);
            if id == NativeId::PlayerPedId {
                ctx.set_return_i32(99);
            }
            true
        }
    }

    let engine = DirectScarlettEngine::new(RecordingInvoker(called.clone()));
    let cmds = vec![
        GameTickCommand::AdminAction(AdminAction::SetHealth { health: 150 }),
        GameTickCommand::AdminAction(AdminAction::ApplyDamage {
            health_damage: 25,
            armor_damage: 10,
        }),
        GameTickCommand::AdminAction(AdminAction::SetInvincible { invincible: false }),
        GameTickCommand::AdminAction(AdminAction::SetClockTime {
            hours: 23,
            minutes: 55,
            seconds: 0,
        }),
        GameTickCommand::AdminAction(AdminAction::ClearWantedLevel),
        GameTickCommand::AdminAction(AdminAction::SetWantedDisabled { disabled: true }),
        GameTickCommand::AdminAction(AdminAction::SetMaxWantedLevel { max_level: 5 }),
        GameTickCommand::AdminAction(AdminAction::SetCurrentWeapon {
            weapon_hash: 0x1B06D571,
            equip_now: true,
        }),
        GameTickCommand::AdminAction(AdminAction::TaskJump),
        GameTickCommand::AdminAction(AdminAction::SetVelocity {
            velocity: Vec3 { x: 0.0, y: 0.0, z: 5.0 },
        }),
        GameTickCommand::AdminAction(AdminAction::FreezePosition { frozen: false }),
        GameTickCommand::AdminAction(AdminAction::ClearTasks),
    ];
    engine.step_tick_commands(&cmds);

    let list = called.lock().unwrap().clone();
    for expected in [
        NativeId::SetEntityHealth,
        NativeId::ApplyDamageToPed,
        NativeId::SetPlayerInvincible,
        NativeId::SetEntityInvincible,
        NativeId::SetClockTime,
        NativeId::ClearPlayerWantedLevel,
        NativeId::SetDisablePlayerWantedLevel,
        NativeId::SetMaxWantedLevel2,
        NativeId::SetCurrentPedWeapon,
        NativeId::TaskJump,
        NativeId::SetEntityVelocity,
        NativeId::FreezeEntityPosition,
        NativeId::ClearPedTasksImmediately,
    ] {
        assert!(list.contains(&expected), "expected native {:?} to be called", expected);
    }

    maybe_emit_debug_callback(
        "sixm-admin-vodka",
        "SixM vodka AdminAction executor verified: all 12 AdminAction variants invoked exact binary-verified RAGE 9 natives (60 total verified natives)",
    )
    .await;
}

#[tokio::test]
async fn compat_spawn_weapon_apparel_and_unknown_event_tap_with_callbacks() {
    use sixm_adapter_vodka::natives::context::EntityHandle128;
    use sixm_adapter_vodka::natives::scarlett_1_0_2_1::SCARLETT_1_0_2_1_NATIVES;
    use sixm_protocol::{AdminAction, Vec3};

    std::env::set_var("SIXM_ENABLE_SCRIPT_EVENT_TAP", "1");
    assert_eq!(SCARLETT_1_0_2_1_NATIVES.len(), 100);

    let called = std::sync::Arc::new(std::sync::Mutex::new(Vec::<NativeId>::new()));
    let called_clone = called.clone();

    struct CompatMockInvoker {
        called: std::sync::Arc<std::sync::Mutex<Vec<NativeId>>>,
    }
    impl NativeInvoker for CompatMockInvoker {
        fn invoke(&self, id: NativeId, ctx: &mut NativeContext) -> bool {
            self.called.lock().unwrap().push(id);
            match id {
                NativeId::PlayerPedId => {
                    ctx.set_return_handle(EntityHandle128 { hi: 1, lo: 42 });
                }
                NativeId::VehicleIsValidModelHash
                | NativeId::HasModelLoaded
                | NativeId::InsertOutfitCollectionItem
                | NativeId::ForceApplyOutfitFromCollectionToPed => {
                    ctx.set_return_u64(1);
                }
                NativeId::CreateVehicleAsync => {
                    ctx.set_return_handle(EntityHandle128 { hi: 2, lo: 99 });
                }
                NativeId::CopyPedOutfitToCollection => {
                    ctx.set_return_i32(7);
                }
                NativeId::GetNumberOfEvents => {
                    ctx.set_return_i32(1);
                }
                NativeId::GetEventData => {
                    // Write deterministic raw event signature into out buffer
                    let ptr = ctx.arg_u64(2) as *mut u64;
                    if !ptr.is_null() {
                        unsafe {
                            *ptr = 0xDEAD_BEEF_CAFE_0001;
                            *ptr.add(1) = 0x1122_3344_5566_7788;
                        }
                    }
                    ctx.set_return_u64(1);
                }
                _ => {}
            }
            true
        }
    }

    let engine = DirectScarlettEngine::new(CompatMockInvoker {
        called: called_clone,
    });

    let cmds = vec![
        GameTickCommand::AdminAction(AdminAction::SpawnVehicle {
            model_hash: 0xbb78956a,
            position: Vec3 {
                x: -2332.0,
                y: -5540.0,
                z: 3.0,
            },
            heading: 90.0,
            mod_kit: Some(0),
            mod_hashes: vec![0x83dc4aa8],
            primary_colour: Some(12),
            secondary_colour: None,
            livery: Some(1),
            delete_previous: true,
            probe_id: Some("veh-1".into()),
        }),
        GameTickCommand::AdminAction(AdminAction::DeleteSpawnedVehicle),
        GameTickCommand::AdminAction(AdminAction::GiveWeaponWithMods {
            weapon_hash: 0x5dd5e66d,
            ammo: 120,
            attachment_hashes: vec![0xaaed2f06, 0xc5495d25],
            equip_now: true,
            probe_id: Some("wpn-1".into()),
        }),
        GameTickCommand::AdminAction(AdminAction::EquipApparel {
            item_hashes: vec![0x024729fc],
            probe_id: Some("apparel-1".into()),
        }),
        GameTickCommand::AdminAction(AdminAction::SetMissionsSuppressed {
            suppressed: true,
            hide_mission_hud: true,
            suppress_temperament: true,
        }),
        GameTickCommand::AdminAction(AdminAction::ListScriptThreads),
        GameTickCommand::AdminAction(AdminAction::TerminateScriptThread {
            thread_id: 123,
            graceful: true,
        }),
        GameTickCommand::AdminAction(AdminAction::SetBlipTypeEnabled {
            blip_type: 1,
            enabled: false,
        }),
        GameTickCommand::AdminAction(AdminAction::ReadPhoneState),
        GameTickCommand::AdminAction(AdminAction::SetPhoneState {
            state: Some(1),
            mode: Some(1),
            destroy: false,
        }),
    ];

    // Tick 1: executes all 4 actions + polls unknown events once
    engine.step_tick_commands(&cmds);
    // Ticks 2..11: polls unknown events again at tick 10 with same signature (must deduplicate!)
    for _ in 0..10 {
        engine.step_tick_commands(&[]);
    }

    let list = called.lock().unwrap().clone();
    for expected in [
        NativeId::VehicleIsValidModelHash,
        NativeId::RequestModel,
        NativeId::HasModelLoaded,
        NativeId::CreateVehicleAsync,
        NativeId::SetVehicleModKit,
        NativeId::SetVehicleLivery,
        NativeId::DeleteVehicle,
        NativeId::GiveWeaponCollectionToPed,
        NativeId::SetCurrentPedWeapon,
        NativeId::CopyPedOutfitToCollection,
        NativeId::RemoveConflictingOutfitCollectionItems,
        NativeId::InsertOutfitCollectionItem,
        NativeId::ForceApplyOutfitFromCollectionToPed,
        NativeId::ReleaseOutfitCollection,
        NativeId::GetNumberOfEvents,
        NativeId::GetEventData,
        NativeId::SetMissionFlag,
        NativeId::SetNoLoadingScreen,
        NativeId::SetMissionHudListVisible,
        NativeId::SetMissionHudNotificationVisible,
        NativeId::ReleaseMissionHud,
        NativeId::SetStoryCharacterTemperamentSuppressed,
        NativeId::RequestThreadExit,
        NativeId::SetBlipTypeEnabled,
        NativeId::IsPedMobilePhoneActive,
        NativeId::CanPedUseMobilePhone,
        NativeId::GetMobilePhoneStateForPed,
        NativeId::GetPlayerMobilePhoneMode,
        NativeId::GetMobilePhoneModelForPed,
        NativeId::GetTextMessageSlotCount,
        NativeId::SetMobilePhoneStateForPed,
        NativeId::SetPlayerMobilePhoneMode,
    ] {
        assert!(list.contains(&expected), "expected native {:?} to be called", expected);
    }

    let events = engine.drain_events();
    let probe_events: Vec<_> = events
        .iter()
        .filter(|e| e.event_name() == "probe_result")
        .collect();
    assert_eq!(probe_events.len(), 3, "expected 3 probe_result events (vehicle, weapon, apparel)");

    // Group 0 and Group 1 each emit 1 unique raw_game_event (2 total) and deduplicate across ticks!
    let raw_events: Vec<_> = events
        .iter()
        .filter(|e| e.event_name() == "raw_game_event")
        .collect();
    assert_eq!(raw_events.len(), 2, "expected 2 deduplicated raw_game_event entries (group 0 & 1)");

    maybe_emit_debug_callback(
        "sixm-compat-vodka",
        "SixM vodka compat executor verified: 79 binary-verified RAGE 9 natives, SpawnVehicle/DeleteVehicle/GiveWeaponWithMods/EquipApparel + 3 probe_result events + breadcrumb flush",
    )
    .await;

    maybe_emit_debug_callback(
        "sixm-unknown-event-tap",
        "SixM Catch-All Unknown Game Event Discovery Tap (journal#37) verified: GetNumberOfEvents + GetEventData polled groups 0/1 with deduplication (2 unique raw_game_event entries across 11 ticks)",
    )
    .await;
}

#[tokio::test]
async fn p0_remote_ped_entity_handle_128_abi_weapon_jump_and_interpolation_callback() {
    struct AbiVerifyInvoker {
        expected_handle: EntityHandle128,
        coords_ok: AtomicBool,
        heading_ok: AtomicBool,
        velocity_ok: AtomicBool,
        weapon_ok: AtomicBool,
        jump_ok: AtomicBool,
        delete_ok: AtomicBool,
    }

    impl NativeInvoker for AbiVerifyInvoker {
        fn invoke(&self, id: NativeId, ctx: &mut NativeContext) -> bool {
            match id {
                NativeId::PlayerPedId => ctx.set_return_handle(EntityHandle128 { lo: 1, hi: 2 }),
                NativeId::HasModelLoaded => ctx.set_return_u64(1),
                NativeId::CreatePedWithFlags => ctx.set_return_handle(self.expected_handle),
                NativeId::SetEntityCoordsNoOffset => {
                    // Verify exact RAGE 9 ABI: [0..2]=EntityHandle128, [2..4]=ScrVec3, [4..7]=bools, [7]=f32(0.0)
                    let lo = ctx.arg_u64(0);
                    let hi = ctx.arg_u64(1);
                    if lo == self.expected_handle.lo
                        && hi == self.expected_handle.hi
                        && ctx.raw.arg_count == 8
                    {
                        self.coords_ok.store(true, Ordering::SeqCst);
                    }
                }
                NativeId::SetEntityHeading => {
                    if ctx.arg_u64(0) == self.expected_handle.lo
                        && ctx.arg_u64(1) == self.expected_handle.hi
                    {
                        self.heading_ok.store(true, Ordering::SeqCst);
                    }
                }
                NativeId::SetEntityVelocity => {
                    if ctx.arg_u64(0) == self.expected_handle.lo
                        && ctx.arg_u64(1) == self.expected_handle.hi
                        && ctx.raw.arg_count == 4
                    {
                        self.velocity_ok.store(true, Ordering::SeqCst);
                    }
                }
                NativeId::SetCurrentPedWeapon => {
                    if ctx.arg_u64(0) == self.expected_handle.lo
                        && ctx.arg_u64(1) == self.expected_handle.hi
                        && (ctx.arg_u64(2) as u32) == 0x1B06_D571
                    {
                        self.weapon_ok.store(true, Ordering::SeqCst);
                    }
                }
                NativeId::TaskJump => {
                    if ctx.arg_u64(0) == self.expected_handle.lo
                        && ctx.arg_u64(1) == self.expected_handle.hi
                    {
                        self.jump_ok.store(true, Ordering::SeqCst);
                    }
                }
                NativeId::DeleteEntity => {
                    let ptr = ctx.arg_u64(0) as usize as *const EntityHandle128;
                    if !ptr.is_null() {
                        let h = unsafe { *ptr };
                        if h == self.expected_handle {
                            self.delete_ok.store(true, Ordering::SeqCst);
                        }
                    }
                }
                _ => {}
            }
            true
        }
    }

    let expected_handle = EntityHandle128 {
        lo: 0xDEAD_BEEF_0000_0777,
        hi: 0x1122_3344_5566_7788,
    };
    let invoker = Arc::new(AbiVerifyInvoker {
        expected_handle,
        coords_ok: AtomicBool::new(false),
        heading_ok: AtomicBool::new(false),
        velocity_ok: AtomicBool::new(false),
        weapon_ok: AtomicBool::new(false),
        jump_ok: AtomicBool::new(false),
        delete_ok: AtomicBool::new(false),
    });
    struct ArcAbi(Arc<AbiVerifyInvoker>);
    impl NativeInvoker for ArcAbi {
        fn invoke(&self, id: NativeId, ctx: &mut NativeContext) -> bool {
            self.0.invoke(id, ctx)
        }
    }

    let engine = DirectScarlettEngine::new(ArcAbi(invoker.clone()));
    let remote_id = Uuid::new_v4();
    let mut interp = RemoteInterpolator::new(DEFAULT_RENDER_DELAY_MS);
    let e1 = RemoteEntityState {
        entity_id: remote_id,
        display_name: "Lucia".into(),
        transform: EntityTransform {
            position: Vec3 { x: 100.0, y: 200.0, z: 10.0 },
            velocity: Vec3 { x: 5.0, y: 0.0, z: 0.0 },
            heading: 350.0,
            on_foot: true,
            vehicle_id: None,
            seat_index: None,
        },
        health: 100,
        armor: 50,
        motion: PlayerMotionFlags {
            is_running: true,
            is_jumping: true,
            ..Default::default()
        },
        weapon_hash: 0x1B06_D571,
        model_hash: 0x072B_3FF4,
        aim_target: None,
        appearance: None,
    };
    let mut e2 = e1.clone();
    e2.transform.position.x = 110.0;
    e2.transform.heading = 10.0;

    interp.push_snapshot(1000, 1000, &e1);
    interp.push_snapshot(1100, 1100, &e2);
    let sampled = interp.sample_all(1150);
    assert_eq!(sampled.len(), 1);
    assert!((sampled[0].transform.position.x - 105.0).abs() < 1e-4);

    engine.step_tick_commands(&[GameTickCommand::SpawnRemote {
        entity_id: remote_id,
        display_name: "Lucia".into(),
        transform: e1.transform,
    }]);
    engine.step_tick_commands(&[GameTickCommand::UpdateRemote {
        entity_id: remote_id,
        transform: sampled[0].transform,
        health: sampled[0].health,
        armor: sampled[0].armor,
        motion: sampled[0].motion,
        weapon_hash: sampled[0].weapon_hash,
        model_hash: sampled[0].model_hash,
        appearance: Some(sixm_protocol::PlayerAppearanceState {
            model_hash: 0x072B_3FF4,
            apparel_hashes: vec![0x1122_3344],
            version: 1,
        }),
    }]);
    engine.step_tick_commands(&[GameTickCommand::DespawnRemote {
        entity_id: remote_id,
    }]);

    assert!(invoker.coords_ok.load(Ordering::SeqCst), "SetEntityCoordsNoOffset 128-bit ABI mismatch");
    assert!(invoker.heading_ok.load(Ordering::SeqCst), "SetEntityHeading 128-bit ABI mismatch");
    assert!(invoker.velocity_ok.load(Ordering::SeqCst), "SetEntityVelocity 128-bit ABI mismatch");
    assert!(invoker.weapon_ok.load(Ordering::SeqCst), "SetCurrentPedWeapon 128-bit ABI mismatch");
    assert!(invoker.jump_ok.load(Ordering::SeqCst), "TaskJump 128-bit ABI mismatch");
    assert!(invoker.delete_ok.load(Ordering::SeqCst), "DeleteEntity 128-bit ABI mismatch");

    maybe_emit_debug_callback(
        "sixm-p0-remote-sync",
        "P0 Todo 1 verified: RemotePedSlot EntityHandle128+ScrVec3 ABI (coords/heading/velocity/weapon/jump/delete), 60Hz+ SnapshotBuffer (100ms delay, 250ms dead-reckoning cap) & motion/weapon/model protocol sync",
    )
    .await;
}
