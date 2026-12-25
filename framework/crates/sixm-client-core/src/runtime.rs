use crate::backend::GameBackend;
use crate::interpolation::interpolate_transform;
use crate::ipc::{spawn_nui_ipc, NuiIpcHub, RunningNuiIpc};
use futures_util::{SinkExt, StreamExt};
use sixm_protocol::{
    CharacterDto, ClientMessage, EntityTransform, GameEvent, GameEventKind, InventoryDto,
    NuiEnvelope, RemoteEntityState, ServerMessage, PROTOCOL_VERSION,
};
use std::collections::{HashMap, HashSet};
use std::net::SocketAddr;
use std::sync::{Arc, RwLock};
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

    let (ws_stream, _) = connect_async(&config.server_ws_url).await?;
    let (mut ws_tx, mut ws_rx) = ws_stream.split();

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
    let sync_backend = backend.clone();
    let sync_state = state.clone();
    let sync_tx = cmd_tx.clone();
    let sync_nui_tx = nui_outbound_tx.clone();
    let interval_ms = (1000 / config.transform_sync_hz.max(1) as u64).max(20);
    let sync_task = tokio::spawn(async move {
        let mut ticker = tokio::time::interval(std::time::Duration::from_millis(interval_ms));
        let mut sync_tick: u64 = 0;
        loop {
            ticker.tick().await;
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
            let has_char = sync_state.read().unwrap().active_character.is_some();
            if has_char {
                let sample = sync_backend.read_local_player();
                let _ = sync_tx.send(ClientMessage::UpdateTransform {
                    transform: sample.transform,
                    health: sample.health,
                    armor: sample.armor,
                });
            }
        }
    });

    let net_backend = backend.clone();
    let net_state = state.clone();
    let net_nui_tx = nui_outbound_tx.clone();
    let net_cmd_tx = cmd_tx.clone();

    let net_task = tokio::spawn(async move {
        let mut prev_transforms: HashMap<Uuid, EntityTransform> = HashMap::new();
        loop {
            tokio::select! {
                Some(out_msg) = cmd_rx.recv() => {
                    if let Ok(txt) = serde_json::to_string(&out_msg) {
                        if ws_tx.send(Message::Text(txt.into())).await.is_err() {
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
                        _ => {}
                    }
                }
                incoming = ws_rx.next() => {
                    match incoming {
                        Some(Ok(Message::Text(txt))) => {
                            if let Ok(smsg) = serde_json::from_str::<ServerMessage>(&txt) {
                                apply_server_message(
                                    smsg,
                                    &net_backend,
                                    &net_state,
                                    &net_nui_tx,
                                    &mut prev_transforms,
                                );
                            }
                        }
                        Some(Ok(Message::Close(_))) | None => break,
                        _ => {}
                    }
                }
            }
        }
        net_state.write().unwrap().connected = false;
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
        ping_ms: 0,
    });
}

fn apply_server_message<B: GameBackend>(
    msg: ServerMessage,
    backend: &Arc<B>,
    state: &Arc<RwLock<ClientSnapshotState>>,
    nui_tx: &broadcast::Sender<NuiEnvelope>,
    prev_transforms: &mut HashMap<Uuid, EntityTransform>,
) {
    match msg {
        ServerMessage::Welcome { server_name, .. } => {
            backend.show_native_notification(&format!("Connected to {server_name}"));
            push_hud_state(backend, state, nui_tx);
        }
        ServerMessage::AuthResult {
            ok,
            account_id,
            characters,
            ..
        } => {
            if ok {
                {
                    let mut st = state.write().unwrap();
                    st.account_id = account_id;
                    st.characters = characters.clone();
                }
                if let Some(acc_id) = account_id {
                    let _ = nui_tx.send(NuiEnvelope::CharacterList {
                        account_id: acc_id,
                        characters,
                    });
                }
            }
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
            let incoming_ids: HashSet<Uuid> = snap.entities.iter().map(|e| e.entity_id).collect();
            let to_despawn: Vec<Uuid> = {
                let st = state.read().unwrap();
                st.remote_entities
                    .keys()
                    .copied()
                    .filter(|id| !incoming_ids.contains(id))
                    .collect()
            };
            for id in to_despawn {
                backend.despawn_remote_entity(id);
                prev_transforms.remove(&id);
                state.write().unwrap().remote_entities.remove(&id);
            }

            for entity in snap.entities {
                let is_new = !state
                    .read()
                    .unwrap()
                    .remote_entities
                    .contains_key(&entity.entity_id);
                let smoothed = match prev_transforms.get(&entity.entity_id) {
                    Some(prev) => interpolate_transform(prev, &entity.transform, 0.5),
                    None => entity.transform,
                };
                prev_transforms.insert(entity.entity_id, entity.transform);
                if is_new {
                    backend.spawn_remote_entity(
                        entity.entity_id,
                        &entity.display_name,
                        smoothed,
                    );
                } else {
                    backend.update_remote_entity(
                        entity.entity_id,
                        smoothed,
                        entity.health,
                        entity.armor,
                    );
                }
                state
                    .write()
                    .unwrap()
                    .remote_entities
                    .insert(entity.entity_id, entity);
            }
            push_hud_state(backend, state, nui_tx);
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
            position,
            heading,
            wait_for_idle,
            ..
        } => {
            backend.teleport_local(position, heading, wait_for_idle);
        }
        ServerMessage::AdminCommand { action, .. } => {
            backend.execute_admin_action(action);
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
