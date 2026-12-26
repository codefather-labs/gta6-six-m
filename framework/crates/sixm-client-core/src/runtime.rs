use crate::backend::GameBackend;
use crate::interpolation::RemoteInterpolator;
use crate::ipc::{spawn_nui_ipc, NuiIpcHub, RunningNuiIpc};
use futures_util::{SinkExt, StreamExt};
use sixm_protocol::{
    canonical_admin_action_payload, canonical_respawn_payload, canonical_teleport_payload,
    decode_frame, encode_frame, hex_decode_32, AdminAction, CharacterDto, ClientMessage,
    CommandAuthProof, CommandVerifyError, FrameCodec, GameEvent, GameEventKind, InventoryDto,
    KillFeedEntry, NuiEnvelope, RemoteEntityState, RemoteVehicleState, ServerMessage,
    SessionKeyRing, Vec3, WorldEnvironmentState, CMD_KIND_ADMIN_ACTION, CMD_KIND_RESPAWN,
    CMD_KIND_TELEPORT, PROTOCOL_VERSION,
};
use std::collections::{HashMap, HashSet};
use std::net::SocketAddr;
use std::sync::{Arc, Mutex, RwLock};
use std::time::{SystemTime, UNIX_EPOCH};
use thiserror::Error;
use tokio::sync::{broadcast, mpsc};
use tokio::task::JoinHandle;
use tokio_tungstenite::{connect_async, tungstenite::Message};
use uuid::Uuid;

#[derive(Debug, Error)]
pub enum ClientError {
    #[error("websocket error: {0}")]
    WebSocket(#[from] tokio_tungstenite::tungstenite::Error),
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("client runtime is closed")]
    Closed,
}

#[derive(Debug, Clone)]
pub struct ClientConfig {
    pub server_ws_url: String,
    pub nui_ipc_bind: String,
    pub username: String,
    pub token: String,
    pub transform_sync_hz: u16,
}

#[derive(Debug, Default, Clone)]
pub struct ClientSnapshotState {
    pub connected: bool,
    pub account_id: Option<Uuid>,
    pub characters: Vec<CharacterDto>,
    pub active_character: Option<CharacterDto>,
    pub inventory: Option<InventoryDto>,
    pub remote_entities: HashMap<Uuid, RemoteEntityState>,
    pub remote_vehicles: HashMap<u64, RemoteVehicleState>,
    pub world_environment: Option<WorldEnvironmentState>,
    pub ping_ms: u32,
    pub pong_count: u64,
    pub reconnect_count: u32,
    pub killfeed: Vec<KillFeedEntry>,
}

/// CON-8 Client-side Cryptographic Command Gate.
/// Enforces server-signed HMAC-SHA256 `CommandAuthProof`, monotonic `seq` anti-replay,
/// short TTL, and dynamic `KeyRotate` epoch transitions before dispatching privileged commands.
#[derive(Debug, Default)]
pub struct SessionCommandVerifier {
    key_ring: Option<SessionKeyRing>,
    pub rejected_count: u64,
}

impl SessionCommandVerifier {
    pub fn install_welcome(
        &mut self,
        session_id: Option<Uuid>,
        session_key_hex: Option<&str>,
        key_epoch: u32,
    ) {
        if let (Some(sid), Some(hex)) = (session_id, session_key_hex) {
            if let Some(ring) = SessionKeyRing::from_hex(sid, hex, key_epoch.max(1)) {
                self.key_ring = Some(ring);
            }
        }
    }

    pub fn rotate(&mut self, key_epoch: u32, new_key_hex: &str, now_ms: i64) -> bool {
        if let (Some(ring), Some(key)) = (self.key_ring.as_mut(), hex_decode_32(new_key_hex)) {
            ring.install_rotated_key(key_epoch, key, now_ms);
            true
        } else {
            false
        }
    }

    pub fn current_epoch(&self) -> Option<u32> {
        self.key_ring.as_ref().map(|r| r.current_epoch)
    }

    pub fn verify_teleport(
        &mut self,
        target_entity_id: Option<Uuid>,
        position: Vec3,
        heading: Option<f32>,
        wait_for_idle: bool,
        auth: Option<&CommandAuthProof>,
        now_ms: i64,
    ) -> Result<(), CommandVerifyError> {
        let Some(ring) = self.key_ring.as_mut() else {
            return Ok(());
        };
        let Some(proof) = auth else {
            self.rejected_count += 1;
            return Err(CommandVerifyError::MissingProof);
        };
        let payload = canonical_teleport_payload(position, heading, wait_for_idle);
        let res = ring.verify_payload(proof, CMD_KIND_TELEPORT, target_entity_id, &payload, now_ms);
        if res.is_err() {
            self.rejected_count += 1;
        }
        res
    }

    pub fn verify_admin_action(
        &mut self,
        target_entity_id: Option<Uuid>,
        action: &AdminAction,
        auth: Option<&CommandAuthProof>,
        now_ms: i64,
    ) -> Result<(), CommandVerifyError> {
        let Some(ring) = self.key_ring.as_mut() else {
            return Ok(());
        };
        let Some(proof) = auth else {
            self.rejected_count += 1;
            return Err(CommandVerifyError::MissingProof);
        };
        let payload = canonical_admin_action_payload(action);
        let res = ring.verify_payload(
            proof,
            CMD_KIND_ADMIN_ACTION,
            target_entity_id,
            &payload,
            now_ms,
        );
        if res.is_err() {
            self.rejected_count += 1;
        }
        res
    }

    pub fn verify_respawn(
        &mut self,
        target_entity_id: Option<Uuid>,
        position: Vec3,
        heading: f32,
        health: u16,
        auth: Option<&CommandAuthProof>,
        now_ms: i64,
    ) -> Result<(), CommandVerifyError> {
        let Some(ring) = self.key_ring.as_mut() else {
            return Ok(());
        };
        let Some(proof) = auth else {
            self.rejected_count += 1;
            return Err(CommandVerifyError::MissingProof);
        };
        let payload = canonical_respawn_payload(position, heading, health);
        let res = ring.verify_payload(proof, CMD_KIND_RESPAWN, target_entity_id, &payload, now_ms);
        if res.is_err() {
            self.rejected_count += 1;
        }
        res
    }
}

pub struct ClientRuntimeHandle<B: GameBackend> {
    pub backend: Arc<B>,
    pub state: Arc<RwLock<ClientSnapshotState>>,
    pub nui_ipc_addr: SocketAddr,
    cmd_tx: mpsc::UnboundedSender<ClientMessage>,
    nui_outbound_tx: broadcast::Sender<NuiEnvelope>,
    net_task: JoinHandle<()>,
    sync_task: JoinHandle<()>,
    nui_ipc: RunningNuiIpc,
}

impl<B: GameBackend> ClientRuntimeHandle<B> {
    pub fn send_server(&self, msg: ClientMessage) -> Result<(), ClientError> {
        self.cmd_tx.send(msg).map_err(|_| ClientError::Closed)
    }

    pub fn clone_server_sender(&self) -> mpsc::UnboundedSender<ClientMessage> {
        self.cmd_tx.clone()
    }

    pub fn emit_game_event(&self, event: GameEvent) -> Result<(), ClientError> {
        let _ = self.nui_outbound_tx.send(NuiEnvelope::GameEvent {
            event: event.clone(),
        });
        self.send_server(ClientMessage::GameEvent(event))
    }

    pub fn send_nui(&self, env: NuiEnvelope) {
        let _ = self.nui_outbound_tx.send(env);
    }

    pub fn subscribe_nui(&self) -> broadcast::Receiver<NuiEnvelope> {
        self.nui_outbound_tx.subscribe()
    }

    pub fn snapshot(&self) -> ClientSnapshotState {
        self.state.read().unwrap().clone()
    }

    pub fn shutdown(self) {
        self.sync_task.abort();
        self.net_task.abort();
        self.nui_ipc.shutdown();
    }
}

pub async fn start_client_runtime<B: GameBackend>(
    config: ClientConfig,
    backend: Arc<B>,
) -> Result<ClientRuntimeHandle<B>, ClientError> {
    let (nui_outbound_tx, _) = broadcast::channel::<NuiEnvelope>(128);
    let (nui_inbound_tx, mut nui_inbound_rx) = mpsc::unbounded_channel::<NuiEnvelope>();
    let hub = Arc::new(NuiIpcHub {
        outbound_tx: nui_outbound_tx.clone(),
        inbound_tx: nui_inbound_tx,
    });
    let nui_ipc = spawn_nui_ipc(&config.nui_ipc_bind, hub).await?;
    let nui_ipc_addr = nui_ipc.addr;

    let (initial_ws_stream, _) = connect_async(&config.server_ws_url).await?;

    let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel::<ClientMessage>();
    let state = Arc::new(RwLock::new(ClientSnapshotState {
        connected: true,
        ..Default::default()
    }));

    // Send initial Hello + Authenticate + OnStart callback (CON-6)
    let _ = cmd_tx.send(ClientMessage::Hello {
        protocol_version: PROTOCOL_VERSION,
        adapter_name: backend.adapter_name().to_string(),
        build_tag: backend.build_tag().to_string(),
    });
    let _ = cmd_tx.send(ClientMessage::Authenticate {
        username: config.username.clone(),
        token: config.token.clone(),
    });
    let start_event = GameEvent::new(
        GameEventKind::OnStart,
        now_unix_ms(),
        serde_json::json!({
            "adapter_name": backend.adapter_name(),
            "build_tag": backend.build_tag(),
            "username": config.username,
        }),
    );
    let _ = nui_outbound_tx.send(NuiEnvelope::GameEvent {
        event: start_event.clone(),
    });
    let _ = cmd_tx.send(ClientMessage::GameEvent(start_event));

    // Periodic local player transform & GameBackend event pump -> sixm-server + NUI IPC
    // Plus 60Hz smooth RemoteInterpolator sampling into GameBackend.
    let interpolator = Arc::new(Mutex::new(RemoteInterpolator::default()));
    let sync_backend = backend.clone();
    let sync_state = state.clone();
    let sync_tx = cmd_tx.clone();
    let sync_nui_tx = nui_outbound_tx.clone();
    let sync_interp = interpolator.clone();
    let interval_ms = (1000 / config.transform_sync_hz.max(1) as u64).max(16);
    let sync_task = tokio::spawn(async move {
        let mut net_ticker = tokio::time::interval(std::time::Duration::from_millis(interval_ms));
        let mut render_ticker = tokio::time::interval(std::time::Duration::from_millis(16));
        let mut sync_tick: u64 = 0;
        loop {
            tokio::select! {
                _ = render_ticker.tick() => {
                    let sampled = {
                        let guard = sync_interp.lock().unwrap();
                        if guard.is_empty() {
                            Vec::new()
                        } else {
                            guard.sample_all(now_unix_ms())
                        }
                    };
                    for ent in sampled {
                        sync_backend.update_remote_entity_state(&ent);
                    }
                }
                _ = net_ticker.tick() => {
                    let (is_connected, has_char) = {
                        let st = sync_state.read().unwrap();
                        (st.connected, st.active_character.is_some())
                    };
                    if !is_connected {
                        continue;
                    }
                    sync_tick = sync_tick.wrapping_add(1);
                    for ev in sync_backend.drain_events() {
                        let _ = sync_nui_tx.send(NuiEnvelope::GameEvent { event: ev.clone() });
                        let _ = sync_tx.send(ClientMessage::GameEvent(ev));
                    }
                    // Stream rich PlayerTelemetrySnapshot at ~5Hz (every 4th 20Hz tick) regardless of character selection
                    if sync_tick == 1 || sync_tick % 4 == 0 {
                        if let Some(telemetry) = sync_backend.read_local_telemetry() {
                            let _ = sync_tx.send(ClientMessage::UpdateTelemetry(telemetry));
                        }
                    }
                    if has_char {
                        let sample = sync_backend.read_local_player();
                        let _ = sync_tx.send(ClientMessage::UpdateTransform {
                            transform: sample.transform,
                            health: sample.health,
                            armor: sample.armor,
                            motion: sample.motion,
                            weapon_hash: sample.weapon_hash,
                            model_hash: sample.model_hash,
                            aim_target: None,
                        });
                    }
                }
            }
        }
    });

    let net_backend = backend.clone();
    let net_state = state.clone();
    let net_nui_tx = nui_outbound_tx.clone();
    let net_cmd_tx = cmd_tx.clone();
    let net_interp = interpolator.clone();
    let reconnect_url = config.server_ws_url.clone();
    let reconnect_user = config.username.clone();
    let reconnect_token = config.token.clone();

    let net_task = tokio::spawn(async move {
        let mut active_stream = Some(initial_ws_stream);
        let mut backoff_ms: u64 = 500;
        let mut ping_nonce: u64 = 0;

        loop {
            let ws_stream = match active_stream.take() {
                Some(s) => s,
                None => {
                    tokio::time::sleep(std::time::Duration::from_millis(backoff_ms)).await;
                    match connect_async(&reconnect_url).await {
                        Ok((stream, _)) => {
                            backoff_ms = 500;
                            let prev_char_id = {
                                let mut st = net_state.write().unwrap();
                                st.connected = true;
                                st.reconnect_count = st.reconnect_count.saturating_add(1);
                                st.active_character.as_ref().map(|c| c.id)
                            };
                            let _ = net_cmd_tx.send(ClientMessage::Hello {
                                protocol_version: PROTOCOL_VERSION,
                                adapter_name: net_backend.adapter_name().to_string(),
                                build_tag: net_backend.build_tag().to_string(),
                            });
                            let _ = net_cmd_tx.send(ClientMessage::Authenticate {
                                username: reconnect_user.clone(),
                                token: reconnect_token.clone(),
                            });
                            if let Some(cid) = prev_char_id {
                                let _ = net_cmd_tx.send(ClientMessage::SelectCharacter {
                                    character_id: cid,
                                });
                            }
                            stream
                        }
                        Err(_) => {
                            backoff_ms = (backoff_ms.saturating_mul(2)).min(15_000);
                            continue;
                        }
                    }
                }
            };

            let (mut ws_tx, mut ws_rx) = ws_stream.split();
            let mut verifier = SessionCommandVerifier::default();
            let mut ping_ticker = tokio::time::interval(std::time::Duration::from_secs(2));
            let mut pending_ping: Option<(u64, i64)> = None;

            loop {
                tokio::select! {
                    _ = ping_ticker.tick() => {
                        ping_nonce = ping_nonce.wrapping_add(1);
                        pending_ping = Some((ping_nonce, now_unix_ms()));
                        let ping_msg = ClientMessage::Ping { nonce: ping_nonce };
                        if let Ok(bytes) = encode_frame(&ping_msg, FrameCodec::MsgPack) {
                            if ws_tx.send(Message::Binary(bytes.into())).await.is_err() {
                                break;
                            }
                        }
                    }
                    Some(out_msg) = cmd_rx.recv() => {
                        if let Ok(bytes) = encode_frame(&out_msg, FrameCodec::MsgPack) {
                            if ws_tx.send(Message::Binary(bytes.into())).await.is_err() {
                                break;
                            }
                        }
                    }
                    Some(nui_msg) = nui_inbound_rx.recv() => {
                        match nui_msg {
                            NuiEnvelope::SubmitChat { text } => {
                                let _ = net_cmd_tx.send(ClientMessage::SendChat { text });
                            }
                            NuiEnvelope::RequestSelectCharacter { character_id } => {
                                let _ = net_cmd_tx.send(ClientMessage::SelectCharacter { character_id });
                            }
                            NuiEnvelope::RequestCreateCharacter { first_name, last_name } => {
                                let _ = net_cmd_tx.send(ClientMessage::CreateCharacter { first_name, last_name });
                            }
                            NuiEnvelope::SetFocus { has_focus, has_cursor } => {
                                net_backend.set_nui_focus(has_focus, has_cursor);
                            }
                            NuiEnvelope::AdminInvoke { target_session_id, command } => {
                                let _ = net_cmd_tx.send(ClientMessage::AdminInvoke {
                                    target_session_id,
                                    command,
                                });
                            }
                            _ => {}
                        }
                    }
                    incoming = ws_rx.next() => {
                        let parsed = match incoming {
                            Some(Ok(Message::Binary(bin))) => {
                                decode_frame::<ServerMessage>(&bin).ok().map(|(_, _, m)| m)
                            }
                            Some(Ok(Message::Text(txt))) => {
                                serde_json::from_str::<ServerMessage>(&txt).ok()
                            }
                            Some(Ok(Message::Close(_))) | Some(Err(_)) | None => break,
                            _ => None,
                        };
                        if let Some(smsg) = parsed {
                            if let ServerMessage::Pong { nonce, .. } = &smsg {
                                let now = now_unix_ms();
                                let rtt = match pending_ping {
                                    Some((pn, sent)) if pn == *nonce => {
                                        now.saturating_sub(sent).clamp(0, u32::MAX as i64) as u32
                                    }
                                    _ => 0,
                                };
                                {
                                    let mut st = net_state.write().unwrap();
                                    st.ping_ms = if st.pong_count == 0 {
                                        rtt
                                    } else {
                                        ((st.ping_ms as f32) * 0.7 + (rtt as f32) * 0.3).round()
                                            as u32
                                    };
                                    st.pong_count = st.pong_count.saturating_add(1);
                                }
                                push_hud_state(&net_backend, &net_state, &net_nui_tx);
                                continue;
                            }
                            apply_server_message(
                                smsg,
                                &net_backend,
                                &net_state,
                                &net_nui_tx,
                                &net_cmd_tx,
                                &net_interp,
                                &mut verifier,
                            );
                        }
                    }
                }
            }

            // Disconnected: clear all stale remote entities & vehicles before auto-reconnect backoff
            let stale_ids: Vec<Uuid> = {
                let mut st = net_state.write().unwrap();
                st.connected = false;
                st.remote_vehicles.clear();
                st.remote_entities.drain().map(|(id, _)| id).collect()
            };
            net_interp.lock().unwrap().clear();
            for id in stale_ids {
                net_backend.despawn_remote_entity(id);
            }
            net_backend.sync_remote_vehicles(&[]);
            push_hud_state(&net_backend, &net_state, &net_nui_tx);
        }
    });

    Ok(ClientRuntimeHandle {
        backend,
        state,
        nui_ipc_addr,
        cmd_tx,
        nui_outbound_tx,
        net_task,
        sync_task,
        nui_ipc,
    })
}

fn push_hud_state<B: GameBackend>(
    backend: &Arc<B>,
    state: &Arc<RwLock<ClientSnapshotState>>,
    nui_tx: &broadcast::Sender<NuiEnvelope>,
) {
    let st = state.read().unwrap();
    let _ = nui_tx.send(NuiEnvelope::HudState {
        connected: st.connected,
        adapter_name: backend.adapter_name().to_string(),
        character: st.active_character.clone(),
        inventory: st.inventory.clone(),
        nearby_count: st.remote_entities.len(),
        ping_ms: st.ping_ms,
    });
}

fn apply_server_message<B: GameBackend>(
    msg: ServerMessage,
    backend: &Arc<B>,
    state: &Arc<RwLock<ClientSnapshotState>>,
    nui_tx: &broadcast::Sender<NuiEnvelope>,
    cmd_tx: &mpsc::UnboundedSender<ClientMessage>,
    interpolator: &Arc<Mutex<RemoteInterpolator>>,
    verifier: &mut SessionCommandVerifier,
) {
    match msg {
        ServerMessage::Welcome {
            server_name,
            session_id,
            session_key_hex,
            key_epoch,
            world_environment,
            ..
        } => {
            verifier.install_welcome(session_id, session_key_hex.as_deref(), key_epoch);
            if let Some(env) = world_environment {
                backend.apply_world_environment(&env);
                state.write().unwrap().world_environment = Some(env);
            }
            backend.show_native_notification(&format!("Connected to {server_name}"));
            push_hud_state(backend, state, nui_tx);
        }
        ServerMessage::WorldEnvironment(env) => {
            backend.apply_world_environment(&env);
            state.write().unwrap().world_environment = Some(env);
        }
        ServerMessage::KeyRotate {
            key_epoch,
            new_key_hex,
            ..
        } => {
            let _ = verifier.rotate(key_epoch, &new_key_hex, now_unix_ms());
        }
        ServerMessage::AuthResult {
            ok,
            account_id,
            characters,
            is_admin,
            ..
        } => {
            if ok {
                let _ = nui_tx.send(NuiEnvelope::AdminState {
                    is_admin,
                    players: Vec::new(),
                    spawn_points: Vec::new(),
                    last_notice: None,
                });
                let needs_auto_select = {
                    let mut st = state.write().unwrap();
                    st.account_id = account_id;
                    st.characters = characters.clone();
                    st.active_character.is_none()
                        && (backend.adapter_name() == "vodka-scarlett"
                            || std::env::var("SIXM_AUTO_SELECT_CHARACTER").as_deref() == Ok("1"))
                };
                if needs_auto_select {
                    if let Some(first_char) = characters.first() {
                        let _ = cmd_tx.send(ClientMessage::SelectCharacter {
                            character_id: first_char.id,
                        });
                    } else {
                        let _ = cmd_tx.send(ClientMessage::CreateCharacter {
                            first_name: "Jason".into(),
                            last_name: "Duval".into(),
                        });
                    }
                }
                if let Some(acc_id) = account_id {
                    let _ = nui_tx.send(NuiEnvelope::CharacterList {
                        account_id: acc_id,
                        characters,
                    });
                }
            }
        }
        ServerMessage::AdminStateSync {
            is_admin,
            players,
            spawn_points,
            last_notice,
        } => {
            let _ = nui_tx.send(NuiEnvelope::AdminState {
                is_admin,
                players,
                spawn_points,
                last_notice,
            });
        }
        ServerMessage::CharacterSelected {
            character,
            inventory,
        }
        | ServerMessage::CharacterUpdated {
            character,
            inventory,
        } => {
            {
                let mut st = state.write().unwrap();
                st.active_character = Some(character);
                st.inventory = Some(inventory);
            }
            push_hud_state(backend, state, nui_tx);
        }
        ServerMessage::WorldSnapshot(snap) => {
            let local_now = now_unix_ms();
            let incoming_ids: HashSet<Uuid> = snap.entities.iter().map(|e| e.entity_id).collect();
            let to_despawn: Vec<Uuid> = {
                let st = state.read().unwrap();
                st.remote_entities
                    .keys()
                    .copied()
                    .filter(|id| !incoming_ids.contains(id))
                    .collect()
            };
            {
                let mut interp = interpolator.lock().unwrap();
                for id in &to_despawn {
                    interp.remove(id);
                }
            }
            for id in to_despawn {
                backend.despawn_remote_entity(id);
                state.write().unwrap().remote_entities.remove(&id);
            }

            for entity in snap.entities {
                let is_new = !state
                    .read()
                    .unwrap()
                    .remote_entities
                    .contains_key(&entity.entity_id);
                {
                    let mut interp = interpolator.lock().unwrap();
                    interp.push_snapshot(snap.server_time_ms, local_now, &entity);
                }
                if is_new {
                    backend.spawn_remote_entity(
                        entity.entity_id,
                        &entity.display_name,
                        entity.transform,
                    );
                } else {
                    backend.update_remote_entity_state(&entity);
                }
                state
                    .write()
                    .unwrap()
                    .remote_entities
                    .insert(entity.entity_id, entity);
            }
            // Sync networked vehicles in snapshot (P0)
            backend.sync_remote_vehicles(&snap.vehicles);
            {
                let mut st = state.write().unwrap();
                st.remote_vehicles.clear();
                for v in snap.vehicles {
                    st.remote_vehicles.insert(v.net_id, v);
                }
            }
            push_hud_state(backend, state, nui_tx);
            // Project 3D overhead nameplates for remote players, NPCs, and bots (strictly excluding local player Jason)
            let (local_id, local_tf, remotes): (
                Option<Uuid>,
                sixm_protocol::EntityTransform,
                Vec<RemoteEntityState>,
            ) = {
                let st = state.read().unwrap();
                let lid = st.active_character.as_ref().map(|c| c.id);
                let ltf = backend.read_local_player().transform;
                let rems = st.remote_entities.values().cloned().collect();
                (lid, ltf, rems)
            };
            let entries =
                crate::nameplates::build_remote_nameplates(local_id, &local_tf, None, &remotes, 60.0);
            let _ = nui_tx.send(NuiEnvelope::Nameplates { entries });
        }
        ServerMessage::CombatHitApplied {
            victim_id,
            new_health,
            new_armor,
            ..
        } => {
            let is_local = {
                let mut st = state.write().unwrap();
                if let Some(c) = st.active_character.as_mut() {
                    if c.id == victim_id {
                        c.health = new_health;
                        c.armor = new_armor;
                        true
                    } else {
                        false
                    }
                } else {
                    false
                }
            };
            if is_local {
                backend.execute_admin_action(AdminAction::SetHealth { health: new_health });
                push_hud_state(backend, state, nui_tx);
            }
        }
        ServerMessage::KillFeed(entry) => {
            {
                let mut st = state.write().unwrap();
                st.killfeed.push(entry.clone());
                if st.killfeed.len() > 20 {
                    st.killfeed.remove(0);
                }
            }
            let _ = nui_tx.send(NuiEnvelope::KillFeed(entry));
        }
        ServerMessage::RespawnCommand {
            position,
            heading,
            health,
            auth,
        } => {
            let now = now_unix_ms();
            let local_cid = state
                .read()
                .unwrap()
                .active_character
                .as_ref()
                .map(|c| c.id);
            match verifier.verify_respawn(local_cid, position, heading, health, auth.as_ref(), now)
            {
                Ok(()) => {
                    backend.teleport_local(position, Some(heading), false);
                    backend.execute_admin_action(AdminAction::SetHealth { health });
                    {
                        let mut st = state.write().unwrap();
                        if let Some(c) = st.active_character.as_mut() {
                            c.health = health;
                            c.armor = 0;
                            c.transform.position = position;
                            c.transform.heading = heading;
                        }
                    }
                    push_hud_state(backend, state, nui_tx);
                }
                Err(err) => {
                    let _ = cmd_tx.send(ClientMessage::GameEvent(GameEvent::custom(
                        "client_security_alert",
                        now,
                        serde_json::json!({
                            "command": "respawn",
                            "reason": err.to_string(),
                            "rejected_count": verifier.rejected_count,
                        }),
                    )));
                }
            }
        }
        ServerMessage::ChatBroadcast(chat) => {
            let _ = nui_tx.send(NuiEnvelope::ChatLine(chat));
        }
        ServerMessage::ResourceEvent {
            resource,
            event,
            payload,
        } => {
            let _ = nui_tx.send(NuiEnvelope::ResourceUi {
                resource,
                action: event,
                data: payload,
            });
        }
        ServerMessage::GameEvent(event) => {
            let _ = nui_tx.send(NuiEnvelope::GameEvent { event });
        }
        ServerMessage::Teleport {
            target_entity_id,
            position,
            heading,
            wait_for_idle,
            auth,
        } => {
            let now = now_unix_ms();
            match verifier.verify_teleport(
                target_entity_id,
                position,
                heading,
                wait_for_idle,
                auth.as_ref(),
                now,
            ) {
                Ok(()) => backend.teleport_local(position, heading, wait_for_idle),
                Err(err) => {
                    let _ = cmd_tx.send(ClientMessage::GameEvent(GameEvent::custom(
                        "client_security_alert",
                        now,
                        serde_json::json!({
                            "command": "teleport",
                            "reason": err.to_string(),
                            "rejected_count": verifier.rejected_count,
                        }),
                    )));
                }
            }
        }
        ServerMessage::AdminCommand {
            target_entity_id,
            action,
            auth,
        } => {
            let now = now_unix_ms();
            match verifier.verify_admin_action(target_entity_id, &action, auth.as_ref(), now) {
                Ok(()) => backend.execute_admin_action(action),
                Err(err) => {
                    let _ = cmd_tx.send(ClientMessage::GameEvent(GameEvent::custom(
                        "client_security_alert",
                        now,
                        serde_json::json!({
                            "command": "admin_action",
                            "reason": err.to_string(),
                            "rejected_count": verifier.rejected_count,
                        }),
                    )));
                }
            }
        }
        ServerMessage::VoiceFrame {
            speaker_name, mode, ..
        } => {
            let _ = nui_tx.send(NuiEnvelope::VoiceState {
                talking: false,
                mode: mode.label(),
                active_speakers: vec![speaker_name],
            });
        }
        ServerMessage::Error { message, .. } => {
            backend.show_native_notification(&format!("Server Error: {message}"));
        }
        ServerMessage::Pong { .. } => {}
    }
}

fn now_unix_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}
