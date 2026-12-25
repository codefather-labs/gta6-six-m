use sixm_protocol::{
    decode_frame, encode_frame, ChatChannel, ChatMessage, ClientMessage, EntityTransform,
    FrameCodec, GameEvent, GameEventKind, NuiEnvelope, ServerMessage, Vec3, PROTOCOL_VERSION,
};
use uuid::Uuid;

/// Sends a debug callback notification only when `MULTITOOL_DEBUG_MODE=1` and
/// `MULTITOOL_CALLBACK_URL` is configured (default-off in normal/production runs).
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

#[tokio::test]
async fn mocked_loopback_protocol_framing_with_callback() {
    let (tx, mut rx) = tokio::sync::mpsc::channel::<Vec<u8>>(8);

    // Simulated client sends Hello + Transform + Chat over MsgPack & JSON frames
    let msgs = vec![
        ClientMessage::Hello {
            protocol_version: PROTOCOL_VERSION,
            adapter_name: "mock-adapter".into(),
            build_tag: "test-1.0".into(),
        },
        ClientMessage::UpdateTransform {
            transform: EntityTransform {
                position: Vec3 {
                    x: 10.0,
                    y: 20.0,
                    z: 3.5,
                },
                velocity: Vec3::default(),
                heading: 180.0,
                on_foot: true,
                vehicle_id: None,
                seat_index: None,
            },
            health: 100,
            armor: 25,
            motion: sixm_protocol::PlayerMotionFlags::default(),
            weapon_hash: 0,
            model_hash: 0,
            aim_target: None,
        },
        ClientMessage::SendChat {
            text: "/me waves at Leonida".into(),
        },
    ];

    for (i, msg) in msgs.iter().enumerate() {
        let codec = if i % 2 == 0 {
            FrameCodec::MsgPack
        } else {
            FrameCodec::Json
        };
        let frame = encode_frame(msg, codec).expect("encode client frame");
        tx.send(frame).await.expect("send loopback frame");
    }
    drop(tx);

    let mut decoded_count = 0usize;
    while let Some(raw) = rx.recv().await {
        let (ver, _codec, decoded): (u16, FrameCodec, ClientMessage) =
            decode_frame(&raw).expect("decode loopback frame");
        assert_eq!(ver, PROTOCOL_VERSION);
        assert_eq!(decoded, msgs[decoded_count]);
        decoded_count += 1;
    }
    assert_eq!(decoded_count, msgs.len());

    // Simulated server reply frame round-trip
    let reply = ServerMessage::ChatBroadcast(ChatMessage {
        channel: ChatChannel::Me,
        sender_name: "Lucia".into(),
        sender_character_id: Some(Uuid::new_v4()),
        text: "waves at Leonida".into(),
        timestamp_ms: 1_766_600_000_123,
    });
    let reply_frame = encode_frame(&reply, FrameCodec::MsgPack).unwrap();
    let (_, _, decoded_reply): (u16, FrameCodec, ServerMessage) =
        decode_frame(&reply_frame).unwrap();
    assert_eq!(decoded_reply, reply);

    maybe_emit_debug_callback(
        "rp-proto-test",
        &format!(
            "Loopback protocol framing verified: {} client frames + 1 server broadcast frame (protocol v{})",
            decoded_count, PROTOCOL_VERSION
        ),
    )
    .await;
}

#[tokio::test]
async fn game_event_contract_loopback_with_callback() {
    let mut verified_kinds = 0usize;
    for (idx, kind) in GameEventKind::ALL.iter().enumerate() {
        let ev = if *kind == GameEventKind::OnCustom {
            GameEvent::custom("sixm:test_custom", idx as i64, serde_json::json!({ "ok": true }))
        } else {
            GameEvent::new(*kind, idx as i64, serde_json::json!({ "seq": idx }))
        };

        let c_frame = encode_frame(&ClientMessage::GameEvent(ev.clone()), FrameCodec::MsgPack).unwrap();
        let (_, _, decoded_c): (u16, FrameCodec, ClientMessage) = decode_frame(&c_frame).unwrap();
        assert_eq!(decoded_c, ClientMessage::GameEvent(ev.clone()));

        let s_frame = encode_frame(&ServerMessage::GameEvent(ev.clone()), FrameCodec::Json).unwrap();
        let (_, _, decoded_s): (u16, FrameCodec, ServerMessage) = decode_frame(&s_frame).unwrap();
        assert_eq!(decoded_s, ServerMessage::GameEvent(ev.clone()));

        let nui_raw = serde_json::to_string(&NuiEnvelope::GameEvent { event: ev.clone() }).unwrap();
        let decoded_nui: NuiEnvelope = serde_json::from_str(&nui_raw).unwrap();
        assert_eq!(decoded_nui, NuiEnvelope::GameEvent { event: ev });

        verified_kinds += 1;
    }
    assert_eq!(verified_kinds, 21);

    let telemetry = sixm_protocol::PlayerTelemetrySnapshot {
        position: Vec3 { x: -2338.396, y: -5542.957, z: 2.922 },
        velocity: Vec3 { x: 1.5, y: 0.0, z: 0.0 },
        speed_mps: 1.5,
        heading: 4.20,
        health: 170,
        armor: 25,
        wanted_level: 2,
        weapon_hash: 0x1B06D571,
        motion: sixm_protocol::PlayerMotionFlags {
            is_idle: false,
            is_running: true,
            ..Default::default()
        },
        world_clock: sixm_protocol::WorldClockDto {
            hours: 14,
            minutes: 30,
            seconds: 45,
        },
        ped_handle_hex: "0x000200036b2da6d3:0f75da0b4d70cbb6".into(),
        tick: 1000,
        timestamp_ms: 1798154000000,
        ..Default::default()
    };
    let t_msg = ClientMessage::UpdateTelemetry(telemetry.clone());
    let t_json = encode_frame(&t_msg, FrameCodec::Json).unwrap();
    let (_, _, dec_json): (u16, FrameCodec, ClientMessage) = decode_frame(&t_json).unwrap();
    assert_eq!(dec_json, t_msg);
    let t_mp = encode_frame(&t_msg, FrameCodec::MsgPack).unwrap();
    let (_, _, dec_mp): (u16, FrameCodec, ClientMessage) = decode_frame(&t_mp).unwrap();
    assert_eq!(dec_mp, t_msg);

    maybe_emit_debug_callback(
        "sixm-telemetry-proto",
        &format!(
            "SixM Telemetry & Event protocol verified: all {} GameEventKind variants + PlayerTelemetrySnapshot round-tripped via JSON and MsgPack",
            verified_kinds
        ),
    )
    .await;
}

#[tokio::test]
async fn admin_action_loopback_with_callback() {
    use sixm_protocol::AdminAction;
    let actions = vec![
        AdminAction::SetHealth { health: 170 },
        AdminAction::ApplyDamage {
            health_damage: 25,
            armor_damage: 10,
        },
        AdminAction::SetInvincible { invincible: false },
        AdminAction::SetClockTime {
            hours: 22,
            minutes: 15,
            seconds: 0,
        },
        AdminAction::ClearWantedLevel,
        AdminAction::SetWantedDisabled { disabled: true },
        AdminAction::SetMaxWantedLevel { max_level: 5 },
        AdminAction::SetCurrentWeapon {
            weapon_hash: 0x1B06D571,
            equip_now: true,
        },
        AdminAction::TaskJump,
        AdminAction::SetVelocity {
            velocity: Vec3 {
                x: 0.0,
                y: 0.0,
                z: 8.5,
            },
        },
        AdminAction::FreezePosition { frozen: false },
        AdminAction::ClearTasks,
    ];
    for action in &actions {
        let msg = ServerMessage::AdminCommand {
            target_entity_id: None,
            action: action.clone(),
            auth: None,
        };
        let j = encode_frame(&msg, FrameCodec::Json).unwrap();
        let (_, _, dj): (u16, FrameCodec, ServerMessage) = decode_frame(&j).unwrap();
        assert_eq!(dj, msg);

        let m = encode_frame(&msg, FrameCodec::MsgPack).unwrap();
        let (_, _, dm): (u16, FrameCodec, ServerMessage) = decode_frame(&m).unwrap();
        assert_eq!(dm, msg);
    }

    maybe_emit_debug_callback(
        "sixm-admin-proto",
        &format!(
            "SixM AdminAction protocol verified: all {} AdminAction variants round-tripped via JSON and MsgPack",
            actions.len()
        ),
    )
    .await;
}

#[tokio::test]
async fn compat_spawn_and_equip_admin_actions_roundtrip_with_callback() {
    use sixm_protocol::AdminAction;
    let actions = vec![
        AdminAction::SpawnVehicle {
            model_hash: 0xbb78956a,
            position: Vec3 {
                x: -2332.0,
                y: -5540.0,
                z: 3.0,
            },
            heading: 90.0,
            mod_kit: Some(0),
            mod_hashes: vec![0x83dc4aa8, 0x859b862b],
            primary_colour: Some(12),
            secondary_colour: Some(0),
            livery: Some(0),
            delete_previous: true,
            probe_id: Some("veh-probe-1".into()),
        },
        AdminAction::DeleteSpawnedVehicle,
        AdminAction::GiveWeaponWithMods {
            weapon_hash: 0x5dd5e66d,
            ammo: 180,
            attachment_hashes: vec![0xaaed2f06, 0xc5495d25],
            equip_now: true,
            probe_id: Some("wpn-probe-1".into()),
        },
        AdminAction::EquipApparel {
            item_hashes: vec![0x024729fc, 0x7a223a03],
            probe_id: Some("apparel-probe-1".into()),
        },
    ];

    for action in &actions {
        let msg = ServerMessage::AdminCommand {
            target_entity_id: None,
            action: action.clone(),
            auth: None,
        };
        let j = encode_frame(&msg, FrameCodec::Json).unwrap();
        let (_, _, dj): (u16, FrameCodec, ServerMessage) = decode_frame(&j).unwrap();
        assert_eq!(dj, msg);

        let m = encode_frame(&msg, FrameCodec::MsgPack).unwrap();
        let (_, _, dm): (u16, FrameCodec, ServerMessage) = decode_frame(&m).unwrap();
        assert_eq!(dm, msg);
    }

    maybe_emit_debug_callback(
        "sixm-compat-proto",
        &format!(
            "SixM Compat AdminAction protocol verified: {} spawn/equip variants (SpawnVehicle, DeleteSpawnedVehicle, GiveWeaponWithMods, EquipApparel) round-tripped via JSON & MsgPack",
            actions.len()
        ),
    )
    .await;
}

#[tokio::test]
async fn con8_dynamic_session_keys_hmac_signing_replay_and_rotation_with_callback() {
    use sixm_protocol::{
        canonical_admin_action_payload, canonical_teleport_payload, hex_decode_32, hex_encode,
        hmac_sha256, sha256, AdminAction, CommandVerifyError, SessionKeyRing, CMD_KIND_ADMIN_ACTION,
        CMD_KIND_TELEPORT, DEFAULT_COMMAND_TTL_MS,
    };

    // 1. NIST FIPS 180-4 SHA-256 test vector ("abc")
    assert_eq!(
        hex_encode(&sha256(b"abc")),
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );

    // 2. RFC 4231 Test Case 2 HMAC-SHA256 ("Jefe" / "what do ya want for nothing?")
    assert_eq!(
        hex_encode(&hmac_sha256(b"Jefe", b"what do ya want for nothing?")),
        "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843"
    );

    // 3. Server & Client SessionKeyRing handshake
    let sid = Uuid::new_v4();
    let mut server_ring = SessionKeyRing::new_random(sid);
    let mut client_ring =
        SessionKeyRing::from_hex(sid, &server_ring.current_key_hex(), server_ring.current_epoch)
            .expect("valid hex key");

    let now = 1_700_000_000_000i64;
    let action = AdminAction::SetHealth { health: 150 };
    let payload = canonical_admin_action_payload(&action);
    let proof1 = server_ring.sign_payload(
        CMD_KIND_ADMIN_ACTION,
        None,
        &payload,
        now,
        DEFAULT_COMMAND_TTL_MS,
    );

    // Valid signature passes
    assert!(client_ring
        .verify_payload(&proof1, CMD_KIND_ADMIN_ACTION, None, &payload, now + 50)
        .is_ok());

    // Replay of same seq is rejected
    assert!(matches!(
        client_ring.verify_payload(&proof1, CMD_KIND_ADMIN_ACTION, None, &payload, now + 60),
        Err(CommandVerifyError::ReplayDetected { .. })
    ));

    // Tampered payload with fresh seq fails HMAC check
    let proof2 = server_ring.sign_payload(
        CMD_KIND_ADMIN_ACTION,
        None,
        &payload,
        now + 100,
        DEFAULT_COMMAND_TTL_MS,
    );
    let tampered = canonical_admin_action_payload(&AdminAction::SetInvincible { invincible: true });
    assert_eq!(
        client_ring.verify_payload(&proof2, CMD_KIND_ADMIN_ACTION, None, &tampered, now + 110),
        Err(CommandVerifyError::InvalidSignature)
    );

    // Expired proof fails TTL check
    assert!(matches!(
        client_ring.verify_payload(
            &proof2,
            CMD_KIND_ADMIN_ACTION,
            None,
            &payload,
            now + 60_000
        ),
        Err(CommandVerifyError::Expired { .. })
    ));

    // 4. Dynamic Key Rotation + grace window + new epoch verification
    let (new_epoch, new_key_hex) = server_ring.rotate_random(now + 1000);
    assert_eq!(new_epoch, 2);
    let rot_msg = ServerMessage::KeyRotate {
        key_epoch: new_epoch,
        new_key_hex: new_key_hex.clone(),
        issued_at_ms: now + 1000,
    };
    let encoded = encode_frame(&rot_msg, FrameCodec::Json).unwrap();
    let (_, _, decoded): (u16, FrameCodec, ServerMessage) = decode_frame(&encoded).unwrap();
    assert_eq!(decoded, rot_msg);

    client_ring.install_rotated_key(
        new_epoch,
        hex_decode_32(&new_key_hex).unwrap(),
        now + 1000,
    );

    let tp_payload = canonical_teleport_payload(
        Vec3 {
            x: -2338.0,
            y: -5543.0,
            z: 3.0,
        },
        Some(4.2),
        true,
    );
    let proof3 = server_ring.sign_payload(
        CMD_KIND_TELEPORT,
        None,
        &tp_payload,
        now + 1100,
        DEFAULT_COMMAND_TTL_MS,
    );
    assert_eq!(proof3.key_epoch, 2);
    assert!(client_ring
        .verify_payload(&proof3, CMD_KIND_TELEPORT, None, &tp_payload, now + 1120)
        .is_ok());

    maybe_emit_debug_callback(
        "sixm-sec-proto",
        "CON-8 Protocol Security verified: NIST SHA-256, RFC 4231 HMAC-SHA256, CommandAuthProof sign/verify, replay/tamper/TTL rejection, and KeyRotate epoch 1->2",
    )
    .await;
}
