use crate::anticheat::{
    anticheat_rule_catalog, is_reserved_client_game_event, is_reserved_client_resource_event,
    spawn_anticheat_worker, AntiCheatConfig, AntiCheatSignal, AuthorizedGrant, BanRecord,
    BanRegistry, BanVerdict, ViolationAuditLog,
};
use crate::catalog::{parse_hex_u32, CatalogRegistry, OwnedVehicleRecord, PhoneContact, PhoneSms, ProbeRecordRequest};
use crate::config::ServerConfig;
use crate::debug_router::{debug_routes, DebugGate};
use crate::events::{EventBus, EventContext, EventsSnapshotResponse};
use crate::scripting::{ResourceManager, ScriptAction};
use crate::voice::{compute_spatial_voice, VoiceRateLimiter};
use axum::{
    extract::{
        ws::{Message, WebSocket, WebSocketUpgrade},
        Path as AxumPath, Query, Request, State,
    },
    http::{header::AUTHORIZATION, StatusCode},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};
use chrono::Utc;
use futures_util::{SinkExt, StreamExt};
use rp_domain::{
    parse_chat_input, AuthCredentialRow, CurrencyKind, ParsedChatInput, PersistedBanRow,
    PersistedOwnedAssetRow, PersistedOwnedVehicleRow, PersistedPhoneContactRow,
    PersistedPhoneSmsRow, RpDomainService, SqliteStorage, StoragePort,
};
use sixm_protocol::{
    canonical_admin_action_payload, canonical_respawn_payload, canonical_teleport_payload,
    decode_frame, encode_frame, hex_encode, hmac_sha256, negotiate_version, sha256, ChatChannel,
    ChatMessage, ClientMessage, DisconnectEventData, EntityTransform, FrameCodec, GameEvent,
    GameEventKind, KillFeedEntry, RemoteEntityState, ServerMessage, SessionKeyRing, Vec3,
    WorldSnapshot, CMD_KIND_ADMIN_ACTION, CMD_KIND_RESPAWN, CMD_KIND_TELEPORT,
    DEFAULT_COMMAND_TTL_MS, MAX_FRAME_BYTES, PROTOCOL_VERSION,
};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::{
    atomic::{AtomicBool, AtomicU64, Ordering},
    Arc, Mutex, RwLock,
};
use tokio::net::TcpListener;
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinHandle;
use tracing::{info, warn};
use uuid::Uuid;

/// Bounded per-session outbound channel (capacity 256) preventing slow-consumer OOM DoS (P0).
pub const SESSION_OUTBOUND_CAPACITY: usize = 256;

/// Per-session WebSocket ingress rate limit (messages per second).
pub const MAX_WS_MSGS_PER_SEC: u32 = 120;

/// P1.1: Default Vice Beach Medical Center hospital respawn point.
pub const DEFAULT_HOSPITAL_SPAWN: Vec3 = Vec3 {
    x: -2315.0,
    y: -5510.0,
    z: 3.1,
};

/// P1.1: Maximum authoritative PvP weapon hit distance (meters) & single-hit damage clamp.
pub const MAX_PVP_HIT_RANGE_M: f32 = 250.0;
pub const MAX_SINGLE_HIT_DAMAGE: u16 = 150;

#[derive(Debug, Clone)]
pub struct BoundedSessionTx(pub mpsc::Sender<ServerMessage>);

impl BoundedSessionTx {
    pub fn send(&self, msg: ServerMessage) -> Result<(), mpsc::error::TrySendError<ServerMessage>> {
        self.0.try_send(msg)
    }
}

#[derive(Debug, Clone)]
pub struct ConnectedSession {
    pub session_id: Uuid,
    pub account_id: Option<Uuid>,
    pub username: Option<String>,
    pub is_admin: bool,
    pub character_id: Option<Uuid>,
    pub display_name: Option<String>,
    pub transform: EntityTransform,
    pub health: u16,
    pub armor: u16,
    pub motion: sixm_protocol::PlayerMotionFlags,
    pub weapon_hash: u32,
    pub model_hash: u32,
    pub aim_target: Option<sixm_protocol::Vec3>,
    pub appearance: Option<sixm_protocol::PlayerAppearanceState>,
    pub radio_channel: Option<u32>,
    pub auto_spawn_teleported: bool,
    pub idle_callback_sent: bool,
    pub telemetry: Option<sixm_protocol::PlayerTelemetrySnapshot>,
    pub key_ring: SessionKeyRing,
    pub kick_tx: Arc<Mutex<Option<oneshot::Sender<String>>>>,
    pub tx: BoundedSessionTx,
}

pub struct RpServerState<S: StoragePort = SqliteStorage> {
    pub config: ServerConfig,
    pub domain: Arc<RpDomainService<S>>,
    pub events: Arc<EventBus>,
    pub catalog: Arc<CatalogRegistry>,
    pub resources: Arc<ResourceManager>,
    pub resource_event_tx: tokio::sync::broadcast::Sender<GameEvent>,
    pub bans: Arc<BanRegistry>,
    pub anticheat_audit: Arc<ViolationAuditLog>,
    pub anticheat_config: AntiCheatConfig,
    pub anticheat_tx: mpsc::UnboundedSender<AntiCheatSignal>,
    anticheat_rx: Mutex<Option<mpsc::UnboundedReceiver<AntiCheatSignal>>>,
    pub sessions: RwLock<HashMap<Uuid, ConnectedSession>>,
    pub vehicles: RwLock<HashMap<u64, sixm_protocol::RemoteVehicleState>>,
    pub voice_limiter: VoiceRateLimiter,
    pub world_env: RwLock<sixm_protocol::WorldEnvironmentState>,
    world_clock_frac_secs: Mutex<f64>,
    pub sso_public_key: RwLock<Option<String>>,
    pub tick_counter: AtomicU64,
    pub debug_gate: Arc<DebugGate>,
    tick_cb_sent: AtomicBool,
    sync_cb_sent: AtomicBool,
}

#[derive(Debug, Serialize)]
pub struct ServerStatusResponse {
    pub server_name: String,
    pub protocol_version: u16,
    pub tick_rate_hz: u16,
    pub ambient_sync_mode: sixm_protocol::AmbientSyncMode,
    pub tick_count: u64,
    pub connected_sessions: usize,
    pub active_characters: usize,
}

impl<S: StoragePort + 'static> RpServerState<S> {
    pub fn new(config: ServerConfig, domain: Arc<RpDomainService<S>>) -> Arc<Self> {
        let debug_gate = Arc::new(DebugGate::new(
            config.debug_mode,
            config.step_debug,
            config.debug_token.clone(),
            config.callback_url.clone(),
        ));
        let (ac_tx, ac_rx) = mpsc::unbounded_channel();
        let bans = Arc::new(BanRegistry::new());
        if let Ok(rows) = domain.storage().load_bans() {
            let loaded: Vec<BanRecord> = rows
                .into_iter()
                .map(|r| BanRecord {
                    ban_id: r.ban_id,
                    session_id: r.session_id,
                    account_id: r.account_id,
                    username: r.username,
                    rule_id: r.rule_id,
                    reason: r.reason,
                    score: r.score,
                    evidence: r.evidence,
                    banned_at_ms: r.banned_at_ms,
                    expires_at_ms: r.expires_at_ms,
                })
                .collect();
            bans.load_initial(loaded);
        }
        let catalog = Arc::new(CatalogRegistry::load_default());
        // P1.4: Hydrate persisted ownership & phone state from WAL SQLite on startup
        if let Ok(assets) = domain.storage().load_all_owned_assets() {
            for a in assets {
                catalog.hydrate_owned_asset(
                    &a.player_key,
                    crate::catalog::OwnedAssetRecord {
                        id: a.asset_id,
                        name: a.name,
                        kind: a.kind,
                        assigned_at_ms: a.assigned_at_ms,
                    },
                );
            }
        }
        if let Ok(vehs) = domain.storage().load_all_owned_vehicles() {
            for v in vehs {
                let mod_hashes: Vec<String> =
                    serde_json::from_str(&v.mod_hashes_json).unwrap_or_default();
                catalog.assign_vehicle(
                    &v.player_key,
                    OwnedVehicleRecord {
                        model: v.model,
                        model_hash: v.model_hash,
                        mod_hashes,
                        primary_colour: v.primary_colour,
                        secondary_colour: v.secondary_colour,
                        livery: v.livery,
                        assigned_at_ms: v.assigned_at_ms,
                    },
                );
            }
        }
        if let Ok(contacts) = domain.storage().load_all_phone_contacts() {
            for c in contacts {
                catalog.add_phone_contact(
                    &c.player_key,
                    PhoneContact {
                        id: c.id,
                        name: c.name,
                        number: c.number,
                        avatar: c.avatar,
                    },
                );
            }
        }
        if let Ok(msgs) = domain.storage().load_all_phone_sms() {
            for m in msgs {
                catalog.push_phone_sms(
                    &m.player_key,
                    PhoneSms {
                        id: m.id,
                        from: m.sender,
                        to: m.recipient,
                        text: m.body,
                        timestamp_ms: m.timestamp_ms,
                    },
                );
            }
        }
        let mut initial_env = sixm_protocol::WorldEnvironmentState::default();
        initial_env.weather = config.default_weather.clone();
        initial_env.time_scale = config.time_scale;
        let (resource_event_tx, _) = tokio::sync::broadcast::channel(256);
        let initial_sso_pk = config.sso_public_key_b64.clone();
        Arc::new(Self {
            config,
            domain,
            events: Arc::new(EventBus::new()),
            catalog,
            resources: Arc::new(ResourceManager::load_default()),
            resource_event_tx,
            bans,
            anticheat_audit: Arc::new(ViolationAuditLog::new()),
            anticheat_config: AntiCheatConfig::default(),
            anticheat_tx: ac_tx,
            anticheat_rx: Mutex::new(Some(ac_rx)),
            sessions: RwLock::new(HashMap::new()),
            vehicles: RwLock::new(HashMap::new()),
            voice_limiter: VoiceRateLimiter::new(),
            world_env: RwLock::new(initial_env),
            world_clock_frac_secs: Mutex::new(0.0),
            sso_public_key: RwLock::new(initial_sso_pk),
            tick_counter: AtomicU64::new(0),
            debug_gate,
            tick_cb_sent: AtomicBool::new(false),
            sync_cb_sent: AtomicBool::new(false),
        })
    }

    /// Non-blocking enqueue into the background `AntiCheatWorker` (never blocks 20Hz tick/WS hot path).
    pub fn emit_anticheat(&self, sig: AntiCheatSignal) {
        let _ = self.anticheat_tx.send(sig);
    }

    /// Persists all active connected characters' latest transform/health/armor to SQLite (graceful shutdown).
    pub fn flush_all_character_states(&self) {
        let snapshot: Vec<(Uuid, EntityTransform, u16, u16)> = {
            let sessions = self.sessions.read().unwrap();
            sessions
                .values()
                .filter_map(|s| s.character_id.map(|cid| (cid, s.transform, s.health, s.armor)))
                .collect()
        };
        for (cid, tf, hp, arm) in snapshot {
            let _ = self.domain.update_spatial_position(cid, tf, hp, arm, true);
        }
    }

    /// Cleanly kicks and closes all active WebSocket sessions (e.g., on server shutdown/restart).
    pub fn disconnect_all_sessions(&self, reason: &str) {
        let kicks: Vec<(BoundedSessionTx, Arc<Mutex<Option<oneshot::Sender<String>>>>)> = {
            let sessions = self.sessions.read().unwrap();
            sessions
                .values()
                .map(|s| (s.tx.clone(), s.kick_tx.clone()))
                .collect()
        };
        for (tx, kick) in kicks {
            let _ = tx.send(ServerMessage::Error {
                code: "SERVER_SHUTDOWN".into(),
                message: reason.to_string(),
            });
            if let Ok(mut k) = kick.lock() {
                if let Some(ktx) = k.take() {
                    let _ = ktx.send(reason.to_string());
                }
            }
        }
    }

    pub fn persist_ban_record(&self, rec: &BanRecord) {
        let _ = self.domain.storage().save_ban(&PersistedBanRow {
            ban_id: rec.ban_id,
            session_id: rec.session_id,
            account_id: rec.account_id,
            username: rec.username.clone(),
            rule_id: rec.rule_id.clone(),
            reason: rec.reason.clone(),
            score: rec.score,
            evidence: rec.evidence.clone(),
            banned_at_ms: rec.banned_at_ms,
            expires_at_ms: rec.expires_at_ms,
        });
    }

    /// Deadlock-free async ban enforcement invoked by `AntiCheatWorker` when a session crosses `ban_threshold`.
    pub fn enforce_ban(&self, verdict: BanVerdict) {
        self.persist_ban_record(&verdict.ban);
        let sid = verdict.session_id;
        let removed = self.sessions.write().unwrap().remove(&sid);
        if let Some(sess) = removed {
            let msg = format!("BANNED: {} ({})", verdict.ban.reason, verdict.ban.rule_id);
            let _ = sess.tx.send(ServerMessage::Error {
                code: "BANNED".into(),
                message: msg.clone(),
            });
            if let Ok(mut k) = sess.kick_tx.lock() {
                if let Some(ktx) = k.take() {
                    let _ = ktx.send(msg);
                }
            }
            if let Some(cid) = sess.character_id {
                self.domain.remove_from_spatial(cid);
                self.cleanup_session_vehicles(cid);
            }
        }
        let ctx = EventContext {
            session_id: sid,
            account_id: verdict.ban.account_id,
            character_id: None,
        };
        let ev = GameEvent::custom(
            "anticheat_ban",
            verdict.ban.banned_at_ms,
            serde_json::to_value(&verdict.ban).unwrap_or_default(),
        );
        let stamped = self.events.dispatch(&ctx, ev);
        self.broadcast_game_event(stamped);
        warn!(%sid, rule = %verdict.ban.rule_id, score = verdict.ban.score, "CON-8 anti-cheat auto-ban enforced");
    }

    /// Force-rotate ephemeral HMAC-SHA256 signing keys on all connected sessions (CON-8).
    pub fn rotate_all_session_keys(&self) -> usize {
        let now_ms = Utc::now().timestamp_millis();
        let mut sessions = self.sessions.write().unwrap();
        let mut count = 0usize;
        for sess in sessions.values_mut() {
            let (new_epoch, new_key_hex) = sess.key_ring.rotate_random(now_ms);
            let _ = sess.tx.send(ServerMessage::KeyRotate {
                key_epoch: new_epoch,
                new_key_hex,
                issued_at_ms: now_ms,
            });
            count += 1;
        }
        count
    }

    pub fn status_snapshot(&self) -> ServerStatusResponse {
        let sessions = self.sessions.read().unwrap();
        let active_characters = sessions.values().filter(|s| s.character_id.is_some()).count();
        ServerStatusResponse {
            server_name: self.config.server_name.clone(),
            protocol_version: PROTOCOL_VERSION,
            tick_rate_hz: self.config.tick_rate_hz,
            ambient_sync_mode: self.config.ambient_sync_mode,
            tick_count: self.tick_counter.load(Ordering::Relaxed),
            connected_sessions: sessions.len(),
            active_characters,
        }
    }

    pub fn world_environment(&self) -> sixm_protocol::WorldEnvironmentState {
        self.world_env.read().unwrap().clone()
    }

    pub fn broadcast_world_environment(&self) {
        let env = self.world_environment();
        let sessions = self.sessions.read().unwrap();
        for s in sessions.values() {
            let _ = s.tx.send(ServerMessage::WorldEnvironment(env.clone()));
        }
    }

    pub fn set_world_clock(&self, hours: u8, minutes: u8, seconds: u8) -> sixm_protocol::WorldEnvironmentState {
        {
            let mut env = self.world_env.write().unwrap();
            env.hours = hours.min(23);
            env.minutes = minutes.min(59);
            env.seconds = seconds.min(59);
        }
        *self.world_clock_frac_secs.lock().unwrap() = 0.0;
        self.broadcast_world_environment();
        self.world_environment()
    }

    pub fn set_world_weather(&self, weather: impl Into<String>) -> sixm_protocol::WorldEnvironmentState {
        {
            let mut env = self.world_env.write().unwrap();
            env.weather = weather.into().trim().to_ascii_uppercase();
        }
        self.broadcast_world_environment();
        self.world_environment()
    }

    pub fn cleanup_session_vehicles(&self, character_id: Uuid) {
        let mut vehicles = self.vehicles.write().unwrap();
        vehicles.retain(|_, v| {
            if v.driver_entity_id == Some(character_id) {
                v.driver_entity_id = None;
            }
            v.occupants.retain(|(_, occ)| *occ != character_id);
            v.driver_entity_id.is_some() || !v.occupants.is_empty()
        });
    }

    fn advance_world_clock_tick(&self) {
        let mut env = self.world_env.write().unwrap();
        if env.paused || env.time_scale <= 0.0 {
            return;
        }
        let dt_secs = (env.time_scale as f64) / (self.config.tick_rate_hz.max(1) as f64);
        let mut frac = self.world_clock_frac_secs.lock().unwrap();
        *frac += dt_secs;
        let whole = frac.floor() as u64;
        if whole > 0 {
            *frac -= whole as f64;
            let total_secs = (env.hours as u64) * 3600
                + (env.minutes as u64) * 60
                + (env.seconds as u64)
                + whole;
            let day_secs = total_secs % 86_400;
            env.hours = (day_secs / 3600) as u8;
            env.minutes = ((day_secs % 3600) / 60) as u8;
            env.seconds = (day_secs % 60) as u8;
        }
    }

    /// Executes one authoritative server tick: builds spatially filtered WorldSnapshots
    /// for every active character and pushes them to each session channel.
    pub fn run_tick(&self) -> (u64, usize) {
        let tick = self.tick_counter.fetch_add(1, Ordering::SeqCst) + 1;
        let now_ms = Utc::now().timestamp_millis();
        self.advance_world_clock_tick();

        let all_vehicles: Vec<sixm_protocol::RemoteVehicleState> =
            self.vehicles.read().unwrap().values().cloned().collect();

        let sessions = self.sessions.read().unwrap();
        let mut by_char: HashMap<Uuid, &ConnectedSession> = HashMap::new();
        for s in sessions.values() {
            if let Some(cid) = s.character_id {
                by_char.insert(cid, s);
            }
        }

        let mut synced_recipients = 0usize;
        for (cid, sess) in &by_char {
            let nearby_ids = self
                .domain
                .query_nearby_entities(sess.transform.position, 1);
            let mut entities = Vec::new();
            for nid in nearby_ids {
                if nid == *cid {
                    continue;
                }
                if let Some(other) = by_char.get(&nid) {
                    entities.push(RemoteEntityState {
                        entity_id: nid,
                        display_name: other
                            .display_name
                            .clone()
                            .unwrap_or_else(|| "Unknown".into()),
                        transform: other.transform,
                        health: other.health,
                        armor: other.armor,
                        motion: other.motion,
                        weapon_hash: other.weapon_hash,
                        model_hash: other.model_hash,
                        aim_target: other.aim_target,
                        appearance: other.appearance.clone(),
                    });
                }
            }
            let pos = sess.transform.position;
            let vehicles: Vec<sixm_protocol::RemoteVehicleState> = all_vehicles
                .iter()
                .filter(|v| {
                    let dx = v.position.x - pos.x;
                    let dy = v.position.y - pos.y;
                    (dx * dx + dy * dy) <= 500.0 * 500.0
                })
                .cloned()
                .collect();
            if !entities.is_empty() || !vehicles.is_empty() {
                synced_recipients += 1;
            }
            let _ = sess.tx.send(ServerMessage::WorldSnapshot(WorldSnapshot {
                tick,
                server_time_ms: now_ms,
                entities,
                vehicles,
            }));
        }
        (tick, synced_recipients)
    }

    pub fn broadcast_chat(&self, msg: ChatMessage, nearby_only: Option<sixm_protocol::Vec3>) {
        let sessions = self.sessions.read().unwrap();
        let allowed: Option<std::collections::HashSet<Uuid>> = nearby_only.map(|pos| {
            self.domain
                .query_nearby_entities(pos, 1)
                .into_iter()
                .collect()
        });
        for s in sessions.values() {
            if let Some(ref set) = allowed {
                if let Some(cid) = s.character_id {
                    if !set.contains(&cid) {
                        continue;
                    }
                } else {
                    continue;
                }
            }
            let _ = s.tx.send(ServerMessage::ChatBroadcast(msg.clone()));
        }
    }

    fn find_online_character_by_name(&self, name_query: &str) -> Option<(Uuid, Uuid)> {
        let q = name_query.to_ascii_lowercase();
        let sessions = self.sessions.read().unwrap();
        for s in sessions.values() {
            if let (Some(cid), Some(name)) = (s.character_id, s.display_name.as_ref()) {
                let lower = name.to_ascii_lowercase();
                if lower == q || lower.starts_with(&q) {
                    return Some((s.session_id, cid));
                }
            }
        }
        None
    }

    pub fn handle_client_message(&self, session_id: Uuid, msg: ClientMessage) {
        let tx = {
            let sessions = self.sessions.read().unwrap();
            match sessions.get(&session_id) {
                Some(s) => s.tx.clone(),
                None => return,
            }
        };

        match msg {
            ClientMessage::Hello {
                protocol_version,
                adapter_name,
                build_tag,
            } => match negotiate_version(protocol_version, PROTOCOL_VERSION) {
                Ok(v) => {
                    info!(%session_id, %adapter_name, %build_tag, "client hello accepted");
                    let (key_hex, key_epoch) = {
                        let sessions = self.sessions.read().unwrap();
                        sessions
                            .get(&session_id)
                            .map(|s| (s.key_ring.current_key_hex(), s.key_ring.current_epoch))
                            .unwrap_or_else(|| (String::new(), 1))
                    };
                    let now_ms = Utc::now().timestamp_millis();
                    self.emit_anticheat(AntiCheatSignal::SessionConnected {
                        session_id,
                        connected_at_ms: now_ms,
                    });
                    let _ = tx.send(ServerMessage::Welcome {
                        protocol_version: v,
                        server_name: self.config.server_name.clone(),
                        tick_rate_hz: self.config.tick_rate_hz,
                        ambient_sync_mode: self.config.ambient_sync_mode,
                        session_id: Some(session_id),
                        session_key_hex: (!key_hex.is_empty()).then_some(key_hex),
                        key_epoch,
                        world_environment: Some(self.world_environment()),
                    });
                    let ctx = self.event_context_for(session_id);
                    let connect_ev = GameEvent::new(
                        GameEventKind::OnConnect,
                        Utc::now().timestamp_millis(),
                        serde_json::json!({
                            "adapter_name": adapter_name,
                            "build_tag": build_tag,
                        }),
                    );
                    let stamped = self.events.dispatch(&ctx, connect_ev);
                    self.broadcast_game_event(stamped);

                    // Auto-deliver Welcome SMS on player connect
                    let welcome_sms = self.catalog.push_phone_sms(
                        "local_player",
                        PhoneSms {
                            id: Uuid::new_v4().to_string(),
                            from: "Leonida Dispatch".into(),
                            to: "local_player".into(),
                            text: format!("Welcome to {}! Your phone is online.", self.config.server_name),
                            timestamp_ms: Utc::now().timestamp_millis(),
                        },
                    );
                    let sms_ev = GameEvent::custom(
                        "phone_sms",
                        welcome_sms.timestamp_ms,
                        serde_json::to_value(&welcome_sms).unwrap_or_default(),
                    );
                    let stamped_sms = self.events.dispatch(&ctx, sms_ev);
                    let _ = tx.send(ServerMessage::GameEvent(stamped_sms));
                }
                Err(e) => {
                    let _ = tx.send(ServerMessage::Error {
                        code: "PROTOCOL_MISMATCH".into(),
                        message: e.to_string(),
                    });
                }
            },
            ClientMessage::Authenticate { username, token } => {
                if token.trim().is_empty() {
                    let _ = tx.send(ServerMessage::AuthResult {
                        ok: false,
                        account_id: None,
                        characters: vec![],
                        error: Some("authentication token required".into()),
                        is_admin: false,
                    });
                    return;
                }
                let now_ms = Utc::now().timestamp_millis();
                // 1. Check if token is a SixM Global SSO Ed25519 token (`sixm_sso.v1.*`)
                let sso_claims = if token.starts_with(sixm_protocol::SSO_TOKEN_PREFIX) {
                    let pub_key = self.sso_public_key.read().unwrap().clone();
                    let Some(pk_b64) = pub_key else {
                        let _ = tx.send(ServerMessage::AuthResult {
                            ok: false,
                            account_id: None,
                            characters: vec![],
                            error: Some("SixM SSO public key not configured on this server".into()),
                            is_admin: false,
                        });
                        return;
                    };
                    match sixm_protocol::verify_sso_token(&pk_b64, &token, Some(&username), now_ms) {
                        Ok(claims) => Some(claims),
                        Err(err) => {
                            let _ = tx.send(ServerMessage::AuthResult {
                                ok: false,
                                account_id: None,
                                characters: vec![],
                                error: Some(format!("invalid or expired SixM SSO token: {err}")),
                                is_admin: false,
                            });
                            return;
                        }
                    }
                } else {
                    if self.config.require_player_auth
                        && !verify_session_token(&self.config.auth_signing_secret, &token, &username)
                    {
                        let _ = tx.send(ServerMessage::AuthResult {
                            ok: false,
                            account_id: None,
                            characters: vec![],
                            error: Some("invalid or expired session token (login via SixM SSO or /api/auth/login)".into()),
                            is_admin: false,
                        });
                        return;
                    }
                    None
                };

                let effective_username = sso_claims
                    .as_ref()
                    .map(|c| c.nickname.clone())
                    .unwrap_or_else(|| username.clone());
                let sso_uid = sso_claims.as_ref().map(|c| c.sub);

                // 2. Enforce STRICTLY SERVER-SCOPED bans (local SQLite/BanRegistry only!)
                if let Some(ban) = self.bans.find_active_ban(sso_uid, Some(&effective_username), now_ms) {
                    let _ = tx.send(ServerMessage::AuthResult {
                        ok: false,
                        account_id: None,
                        characters: vec![],
                        error: Some(format!("BANNED: {} ({})", ban.reason, ban.rule_id)),
                        is_admin: false,
                    });
                    if let Some(s) = self.sessions.read().unwrap().get(&session_id) {
                        if let Ok(mut k) = s.kick_tx.lock() {
                            if let Some(ktx) = k.take() {
                                let _ = ktx.send(ban.reason);
                            }
                        }
                    }
                    return;
                }
                let account_res = if let Some(uid) = sso_uid {
                    self.domain
                        .authenticate_or_register_with_id(uid, &effective_username)
                } else {
                    self.domain.authenticate_or_register(&effective_username)
                };
                match account_res {
                    Ok(mut acc) => {
                        if let Some(ban) =
                            self.bans.find_active_ban(Some(acc.id), Some(&username), now_ms)
                        {
                            let _ = tx.send(ServerMessage::AuthResult {
                                ok: false,
                                account_id: None,
                                characters: vec![],
                                error: Some(format!("BANNED: {} ({})", ban.reason, ban.rule_id)),
                                is_admin: false,
                            });
                            return;
                        }
                        if !acc.is_admin
                            && self
                                .config
                                .admin_usernames
                                .iter()
                                .any(|u| u.eq_ignore_ascii_case(&username))
                        {
                            acc.is_admin = true;
                            let _ = self.domain.storage().set_account_admin(&username, true);
                        }
                        let is_admin = acc.is_admin;
                        // P0: Single-session exclusivity per account_id â€” kick any older duplicate session
                        let dup_kicks: Vec<(BoundedSessionTx, Arc<Mutex<Option<oneshot::Sender<String>>>>)> = {
                            let sessions = self.sessions.read().unwrap();
                            sessions
                                .values()
                                .filter(|s| s.session_id != session_id && s.account_id == Some(acc.id))
                                .map(|s| (s.tx.clone(), s.kick_tx.clone()))
                                .collect()
                        };
                        for (old_tx, old_kick) in dup_kicks {
                            let _ = old_tx.send(ServerMessage::Error {
                                code: "SESSION_REPLACED".into(),
                                message: "Account logged in from another session".into(),
                            });
                            if let Ok(mut k) = old_kick.lock() {
                                if let Some(ktx) = k.take() {
                                    let _ = ktx.send("SESSION_REPLACED".into());
                                }
                            }
                        }
                        let chars = self
                            .domain
                            .list_characters(acc.id)
                            .unwrap_or_default()
                            .into_iter()
                            .map(|c| c.to_dto())
                            .collect();
                        if let Some(s) = self.sessions.write().unwrap().get_mut(&session_id) {
                            s.account_id = Some(acc.id);
                            s.username = Some(username.clone());
                            s.is_admin = is_admin;
                        }
                        self.emit_anticheat(AntiCheatSignal::SessionAuthenticated {
                            session_id,
                            account_id: acc.id,
                            username,
                        });
                        let _ = tx.send(ServerMessage::AuthResult {
                            ok: true,
                            account_id: Some(acc.id),
                            characters: chars,
                            error: None,
                            is_admin,
                        });
                        if is_admin {
                            self.push_admin_state_to(session_id, None);
                        }
                    }
                    Err(e) => {
                        let _ = tx.send(ServerMessage::AuthResult {
                            ok: false,
                            account_id: None,
                            characters: vec![],
                            error: Some(e.to_string()),
                            is_admin: false,
                        });
                    }
                }
            }
            ClientMessage::CreateCharacter {
                first_name,
                last_name,
            } => {
                let account_id = self
                    .sessions
                    .read()
                    .unwrap()
                    .get(&session_id)
                    .and_then(|s| s.account_id);
                let Some(acc_id) = account_id else {
                    let _ = tx.send(ServerMessage::Error {
                        code: "UNAUTHENTICATED".into(),
                        message: "authenticate first".into(),
                    });
                    return;
                };
                match self.domain.create_character(acc_id, &first_name, &last_name) {
                    Ok(_c) => {
                        let chars = self
                            .domain
                            .list_characters(acc_id)
                            .unwrap_or_default()
                            .into_iter()
                            .map(|c| c.to_dto())
                            .collect();
                        let is_admin = self
                            .sessions
                            .read()
                            .unwrap()
                            .get(&session_id)
                            .map(|s| s.is_admin)
                            .unwrap_or(false);
                        let _ = tx.send(ServerMessage::AuthResult {
                            ok: true,
                            account_id: Some(acc_id),
                            characters: chars,
                            error: None,
                            is_admin,
                        });
                    }
                    Err(e) => {
                        let _ = tx.send(ServerMessage::Error {
                            code: "CREATE_CHARACTER_FAILED".into(),
                            message: e.to_string(),
                        });
                    }
                }
            }
            ClientMessage::SelectCharacter { character_id } => {
                let account_id = self
                    .sessions
                    .read()
                    .unwrap()
                    .get(&session_id)
                    .and_then(|s| s.account_id);
                let Some(acc_id) = account_id else {
                    let _ = tx.send(ServerMessage::Error {
                        code: "UNAUTHENTICATED".into(),
                        message: "authenticate first".into(),
                    });
                    return;
                };
                match self.domain.get_character(character_id) {
                    Ok(c) if c.account_id == acc_id => {
                        let inv = self.domain.get_inventory(c.id).unwrap_or(rp_domain::Inventory {
                            max_weight_grams: 25_000,
                            items: vec![],
                        });
                        let _ = self.domain.update_spatial_position(
                            c.id,
                            c.transform,
                            c.health,
                            c.armor,
                            false,
                        );
                        let saved_appearance = self
                            .domain
                            .storage()
                            .load_character_appearance(c.id)
                            .ok()
                            .flatten();
                        if let Some(s) = self.sessions.write().unwrap().get_mut(&session_id) {
                            s.character_id = Some(c.id);
                            s.display_name = Some(c.full_name());
                            s.transform = c.transform;
                            s.model_hash = saved_appearance
                                .as_ref()
                                .map(|a| a.model_hash)
                                .unwrap_or(0);
                            s.appearance = saved_appearance;
                            s.health = c.health;
                            s.armor = c.armor;
                        }
                        self.emit_anticheat(AntiCheatSignal::SessionCharacterSelected {
                            session_id,
                            character_id: c.id,
                            position: c.transform.position,
                            health: c.health,
                            armor: c.armor,
                            cash: c.cash,
                            bank: c.bank,
                            received_at_ms: Utc::now().timestamp_millis(),
                        });
                        let _ = tx.send(ServerMessage::CharacterSelected {
                            character: c.to_dto(),
                            inventory: inv.to_dto(),
                        });
                    }
                    Ok(_) => {
                        let _ = tx.send(ServerMessage::Error {
                            code: "FORBIDDEN".into(),
                            message: "character belongs to another account".into(),
                        });
                    }
                    Err(e) => {
                        let _ = tx.send(ServerMessage::Error {
                            code: "CHARACTER_NOT_FOUND".into(),
                            message: e.to_string(),
                        });
                    }
                }
            }
            ClientMessage::UpdateTransform {
                transform,
                health,
                armor,
                motion,
                weapon_hash,
                model_hash,
                aim_target,
            } => {
                // CON-8 AUD-H1: Reject non-finite (NaN/Inf) coordinates or velocity before mutating state
                let aim_finite = aim_target.map_or(true, |a| {
                    a.x.is_finite() && a.y.is_finite() && a.z.is_finite()
                });
                let finite = transform.position.x.is_finite()
                    && transform.position.y.is_finite()
                    && transform.position.z.is_finite()
                    && transform.velocity.x.is_finite()
                    && transform.velocity.y.is_finite()
                    && transform.velocity.z.is_finite()
                    && transform.heading.is_finite()
                    && aim_finite;
                if !finite {
                    self.emit_anticheat(AntiCheatSignal::MalformedInput {
                        session_id,
                        rule_id: "AC-MALFORMED-01",
                        evidence: "Non-finite transform coordinates/velocity".into(),
                        received_at_ms: Utc::now().timestamp_millis(),
                    });
                    let _ = tx.send(ServerMessage::Error {
                        code: "MALFORMED_TRANSFORM".into(),
                        message: "CON-8: non-finite transform values rejected".into(),
                    });
                    return;
                }
                self.emit_anticheat(AntiCheatSignal::TransformSample {
                    session_id,
                    transform,
                    health,
                    armor,
                    received_at_ms: Utc::now().timestamp_millis(),
                });
                let cid = {
                    let mut sessions = self.sessions.write().unwrap();
                    if let Some(s) = sessions.get_mut(&session_id) {
                        s.transform = transform;
                        s.health = health;
                        s.armor = armor;
                        s.motion = motion;
                        if weapon_hash != 0 {
                            s.weapon_hash = weapon_hash;
                        }
                        if model_hash != 0 {
                            s.model_hash = model_hash;
                        }
                        s.aim_target = aim_target;
                        s.character_id
                    } else {
                        None
                    }
                };
                if let Some(cid) = cid {
                    let _ = self
                        .domain
                        .update_spatial_position(cid, transform, health, armor, false);
                }
            }
            ClientMessage::UpdateAppearance(mut app) => {
                if let Err(reason) = self.catalog.validate_apparel_hashes(&app.apparel_hashes) {
                    let _ = tx.send(ServerMessage::Error {
                        code: "INVALID_APPAREL".into(),
                        message: reason,
                    });
                    return;
                }
                let cid = {
                    let mut sessions = self.sessions.write().unwrap();
                    let Some(s) = sessions.get_mut(&session_id) else {
                        return;
                    };
                    let Some(cid) = s.character_id else {
                        return;
                    };
                    let next_ver = s
                        .appearance
                        .as_ref()
                        .map(|a| a.version.saturating_add(1))
                        .unwrap_or(1)
                        .max(app.version.max(1));
                    app.version = next_ver;
                    if app.model_hash != 0 {
                        s.model_hash = app.model_hash;
                    }
                    s.appearance = Some(app.clone());
                    cid
                };
                let _ = self.domain.storage().save_character_appearance(cid, &app);
            }
            ClientMessage::UpdateVehicle(mut veh) => {
                let finite = veh.position.x.is_finite()
                    && veh.position.y.is_finite()
                    && veh.position.z.is_finite()
                    && veh.velocity.x.is_finite()
                    && veh.velocity.y.is_finite()
                    && veh.velocity.z.is_finite()
                    && veh.heading.is_finite();
                if !finite || veh.net_id == 0 || veh.model_hash == 0 {
                    let _ = tx.send(ServerMessage::Error {
                        code: "MALFORMED_VEHICLE".into(),
                        message: "invalid vehicle state rejected".into(),
                    });
                    return;
                }
                let sender_cid = self
                    .sessions
                    .read()
                    .unwrap()
                    .get(&session_id)
                    .and_then(|s| s.character_id);
                if let Some(cid) = sender_cid {
                    veh.driver_entity_id = Some(cid);
                    if !veh.occupants.iter().any(|(_, id)| *id == cid) {
                        veh.occupants.push((-1, cid));
                    }
                    self.vehicles.write().unwrap().insert(veh.net_id, veh);
                }
            }
            ClientMessage::ReportCombatHit {
                target_entity_id,
                weapon_hash,
                damage,
                headshot,
                hit_pos,
            } => {
                let finite = hit_pos.x.is_finite()
                    && hit_pos.y.is_finite()
                    && hit_pos.z.is_finite();
                if !finite || damage == 0 {
                    let _ = tx.send(ServerMessage::Error {
                        code: "INVALID_COMBAT_HIT".into(),
                        message: "malformed or zero-damage combat hit rejected".into(),
                    });
                    return;
                }

                let now_ms = Utc::now().timestamp_millis();
                let clamped_dmg = damage.min(MAX_SINGLE_HIT_DAMAGE);
                let mut sessions = self.sessions.write().unwrap();

                let Some(attacker) = sessions.get(&session_id) else {
                    return;
                };
                let (Some(attacker_cid), attacker_name, attacker_pos, attacker_hp) = (
                    attacker.character_id,
                    attacker
                        .display_name
                        .clone()
                        .unwrap_or_else(|| "Unknown".into()),
                    attacker.transform.position,
                    attacker.health,
                ) else {
                    return;
                };

                // Reject dead attackers or self-hits
                if attacker_hp == 0 || target_entity_id == attacker_cid {
                    let _ = tx.send(ServerMessage::Error {
                        code: "COMBAT_HIT_REJECTED".into(),
                        message: "attacker is dead or targeted self".into(),
                    });
                    return;
                }

                let Some(victim_sid) = sessions
                    .iter()
                    .find(|(_, s)| s.character_id == Some(target_entity_id))
                    .map(|(sid, _)| *sid)
                else {
                    let _ = tx.send(ServerMessage::Error {
                        code: "TARGET_NOT_FOUND".into(),
                        message: "target entity is not online".into(),
                    });
                    return;
                };

                let (victim_pos, victim_hp, victim_armor, victim_name, victim_tx) = {
                    let v = sessions.get(&victim_sid).unwrap();
                    (
                        v.transform.position,
                        v.health,
                        v.armor,
                        v.display_name.clone().unwrap_or_else(|| "Unknown".into()),
                        v.tx.clone(),
                    )
                };

                if victim_hp == 0 {
                    return;
                }

                // Authoritative 3D range check
                let dx = attacker_pos.x - victim_pos.x;
                let dy = attacker_pos.y - victim_pos.y;
                let dz = attacker_pos.z - victim_pos.z;
                let dist = (dx * dx + dy * dy + dz * dz).sqrt();
                if dist > MAX_PVP_HIT_RANGE_M {
                    let _ = tx.send(ServerMessage::Error {
                        code: "COMBAT_OUT_OF_RANGE".into(),
                        message: format!("hit distance {dist:.1}m exceeds max {MAX_PVP_HIT_RANGE_M}m"),
                    });
                    return;
                }

                // Armor absorbs damage first, then health
                let armor_absorbed = victim_armor.min(clamped_dmg);
                let new_armor = victim_armor.saturating_sub(armor_absorbed);
                let hp_dmg = clamped_dmg.saturating_sub(armor_absorbed);
                let new_health = victim_hp.saturating_sub(hp_dmg);
                let fatal = new_health == 0;

                // Update victim state & sign respawn command if fatal
                let mut respawn_msg: Option<ServerMessage> = None;
                let mut kill_entry: Option<KillFeedEntry> = None;
                let all_txs: Vec<BoundedSessionTx> =
                    sessions.values().map(|s| s.tx.clone()).collect();

                if let Some(v) = sessions.get_mut(&victim_sid) {
                    if fatal {
                        // Authoritative hospital respawn with CON-8 signature
                        let respawn_pos = DEFAULT_HOSPITAL_SPAWN;
                        let respawn_heading = 90.0_f32;
                        let respawn_hp = 100u16;
                        let payload =
                            canonical_respawn_payload(respawn_pos, respawn_heading, respawn_hp);
                        let proof = v.key_ring.sign_payload(
                            CMD_KIND_RESPAWN,
                            Some(target_entity_id),
                            &payload,
                            now_ms,
                            DEFAULT_COMMAND_TTL_MS,
                        );
                        v.health = respawn_hp;
                        v.armor = 0;
                        v.transform.position = respawn_pos;
                        v.transform.heading = respawn_heading;
                        respawn_msg = Some(ServerMessage::RespawnCommand {
                            position: respawn_pos,
                            heading: respawn_heading,
                            health: respawn_hp,
                            auth: Some(proof),
                        });
                        kill_entry = Some(KillFeedEntry {
                            killer_entity_id: attacker_cid,
                            killer_name: attacker_name,
                            victim_entity_id: target_entity_id,
                            victim_name,
                            weapon_hash,
                            headshot,
                            timestamp_ms: now_ms,
                        });
                    } else {
                        v.health = new_health;
                        v.armor = new_armor;
                    }
                }
                drop(sessions);

                // Inform AntiCheatWorker of authoritative damage & hospital respawn grants
                self.emit_anticheat(AntiCheatSignal::AuthorizedGrant {
                    session_id: victim_sid,
                    grant: AuthorizedGrant::ApplyDamage {
                        health_damage: hp_dmg,
                        armor_damage: armor_absorbed,
                        deadline_ms: now_ms + 5_000,
                    },
                    issued_at_ms: now_ms,
                });

                let hit_msg = ServerMessage::CombatHitApplied {
                    attacker_id: attacker_cid,
                    victim_id: target_entity_id,
                    weapon_hash,
                    damage: clamped_dmg,
                    new_health,
                    new_armor,
                    fatal,
                };
                let _ = tx.send(hit_msg.clone());
                let _ = victim_tx.send(hit_msg);

                if let Some(kf) = kill_entry {
                    for stx in &all_txs {
                        let _ = stx.send(ServerMessage::KillFeed(kf.clone()));
                    }
                    let ctx = self.event_context_for(session_id);
                    let ev = GameEvent::custom(
                        "pvp_kill",
                        now_ms,
                        serde_json::to_value(&kf).unwrap_or_default(),
                    );
                    let stamped = self.events.dispatch(&ctx, ev);
                    self.broadcast_game_event(stamped);
                }

                if let Some(rm) = respawn_msg {
                    self.emit_anticheat(AntiCheatSignal::AuthorizedGrant {
                        session_id: victim_sid,
                        grant: AuthorizedGrant::Teleport {
                            target: DEFAULT_HOSPITAL_SPAWN,
                            tolerance_m: 15.0,
                            grace_ms: 10_000,
                        },
                        issued_at_ms: now_ms,
                    });
                    self.emit_anticheat(AntiCheatSignal::AuthorizedGrant {
                        session_id: victim_sid,
                        grant: AuthorizedGrant::SetHealth {
                            health: 100,
                            armor: Some(0),
                            grace_ms: 10_000,
                        },
                        issued_at_ms: now_ms,
                    });
                    let _ = victim_tx.send(rm);
                }
            }
            ClientMessage::UpdateTelemetry(snap) => {
                let finite = snap.position.x.is_finite()
                    && snap.position.y.is_finite()
                    && snap.position.z.is_finite()
                    && snap.velocity.x.is_finite()
                    && snap.velocity.y.is_finite()
                    && snap.velocity.z.is_finite()
                    && snap.heading.is_finite()
                    && snap.speed_mps.is_finite();
                if !finite {
                    self.emit_anticheat(AntiCheatSignal::MalformedInput {
                        session_id,
                        rule_id: "AC-MALFORMED-01",
                        evidence: "Non-finite telemetry values".into(),
                        received_at_ms: Utc::now().timestamp_millis(),
                    });
                    let _ = tx.send(ServerMessage::Error {
                        code: "MALFORMED_TELEMETRY".into(),
                        message: "CON-8: non-finite telemetry values rejected".into(),
                    });
                    return;
                }
                self.emit_anticheat(AntiCheatSignal::TelemetrySample {
                    session_id,
                    snapshot: snap.clone(),
                    received_at_ms: Utc::now().timestamp_millis(),
                });
                // Auto-select or create a character if a live game adapter streams telemetry before NUI selection
                let auto_acc = {
                    let sessions = self.sessions.read().unwrap();
                    sessions.get(&session_id).and_then(|s| {
                        if s.character_id.is_none() {
                            s.account_id
                        } else {
                            None
                        }
                    })
                };
                if let Some(acc_id) = auto_acc {
                    let chosen = self
                        .domain
                        .list_characters(acc_id)
                        .ok()
                        .and_then(|v| v.into_iter().next())
                        .or_else(|| self.domain.create_character(acc_id, "Jason", "Duval").ok());
                    if let Some(c) = chosen {
                        if let Some(s) = self.sessions.write().unwrap().get_mut(&session_id) {
                            s.character_id = Some(c.id);
                            s.display_name = Some(c.full_name());
                        }
                        let inv = self.domain.get_inventory(c.id).unwrap_or(rp_domain::Inventory {
                            max_weight_grams: 25_000,
                            items: vec![],
                        });
                        let _ = tx.send(ServerMessage::CharacterSelected {
                            character: c.to_dto(),
                            inventory: inv.to_dto(),
                        });
                    }
                }
                let updated = {
                    let mut sessions = self.sessions.write().unwrap();
                    if let Some(s) = sessions.get_mut(&session_id) {
                        s.transform.position = snap.position;
                        s.transform.velocity = snap.velocity;
                        s.transform.heading = snap.heading;
                        s.health = snap.health;
                        s.armor = snap.armor;
                        s.motion = snap.motion;
                        s.weapon_hash = snap.weapon_hash;
                        s.telemetry = Some(snap);
                        s.character_id.map(|cid| (cid, s.transform, s.health, s.armor))
                    } else {
                        None
                    }
                };
                if let Some((cid, tf, hp, arm)) = updated {
                    let _ = self
                        .domain
                        .update_spatial_position(cid, tf, hp, arm, false);
                }
            }
            ClientMessage::SendChat { text } => {
                let (cid, sender_name, pos) = {
                    let sessions = self.sessions.read().unwrap();
                    match sessions.get(&session_id) {
                        Some(s) if s.character_id.is_some() => (
                            s.character_id.unwrap(),
                            s.display_name.clone().unwrap_or_else(|| "Player".into()),
                            s.transform.position,
                        ),
                        _ => {
                            let _ = tx.send(ServerMessage::Error {
                                code: "NO_CHARACTER".into(),
                                message: "select a character first".into(),
                            });
                            return;
                        }
                    }
                };
                let now_ms = Utc::now().timestamp_millis();
                match parse_chat_input(&text) {
                    Ok(ParsedChatInput::LocalSpeech(msg)) => {
                        self.broadcast_chat(
                            ChatMessage {
                                channel: ChatChannel::Local,
                                sender_name,
                                sender_character_id: Some(cid),
                                text: msg,
                                timestamp_ms: now_ms,
                            },
                            Some(pos),
                        );
                    }
                    Ok(ParsedChatInput::Me(action)) => {
                        self.broadcast_chat(
                            ChatMessage {
                                channel: ChatChannel::Me,
                                sender_name,
                                sender_character_id: Some(cid),
                                text: action,
                                timestamp_ms: now_ms,
                            },
                            Some(pos),
                        );
                    }
                    Ok(ParsedChatInput::Do(desc)) => {
                        self.broadcast_chat(
                            ChatMessage {
                                channel: ChatChannel::Do,
                                sender_name,
                                sender_character_id: Some(cid),
                                text: desc,
                                timestamp_ms: now_ms,
                            },
                            Some(pos),
                        );
                    }
                    Ok(ParsedChatInput::Ooc(msg)) => {
                        self.broadcast_chat(
                            ChatMessage {
                                channel: ChatChannel::Ooc,
                                sender_name,
                                sender_character_id: Some(cid),
                                text: msg,
                                timestamp_ms: now_ms,
                            },
                            None,
                        );
                    }
                    Ok(ParsedChatInput::Pm { target_name, text }) => {
                        if let Some((target_sid, _)) = self.find_online_character_by_name(&target_name) {
                            let pm = ChatMessage {
                                channel: ChatChannel::Private,
                                sender_name,
                                sender_character_id: Some(cid),
                                text,
                                timestamp_ms: now_ms,
                            };
                            let _ = tx.send(ServerMessage::ChatBroadcast(pm.clone()));
                            if let Some(target_sess) = self.sessions.read().unwrap().get(&target_sid) {
                                let _ = target_sess.tx.send(ServerMessage::ChatBroadcast(pm));
                            }
                        } else {
                            let _ = tx.send(ServerMessage::Error {
                                code: "TARGET_NOT_FOUND".into(),
                                message: format!("player '{target_name}' is not online"),
                            });
                        }
                    }
                    Ok(ParsedChatInput::Pay { target_name, amount }) => {
                        if let Some((target_sid, target_cid)) =
                            self.find_online_character_by_name(&target_name)
                        {
                            match self.domain.transfer_currency(
                                cid,
                                target_cid,
                                amount,
                                CurrencyKind::Cash,
                                "command:/pay",
                            ) {
                                Ok(_) => {
                                    if let Ok(c) = self.domain.get_character(cid) {
                                        let inv = self.domain.get_inventory(cid).unwrap();
                                        let _ = tx.send(ServerMessage::CharacterUpdated {
                                            character: c.to_dto(),
                                            inventory: inv.to_dto(),
                                        });
                                    }
                                    if let Ok(tc) = self.domain.get_character(target_cid) {
                                        let tinv = self.domain.get_inventory(target_cid).unwrap();
                                        if let Some(ts) = self.sessions.read().unwrap().get(&target_sid) {
                                            let _ = ts.tx.send(ServerMessage::CharacterUpdated {
                                                character: tc.to_dto(),
                                                inventory: tinv.to_dto(),
                                            });
                                        }
                                    }
                                    self.broadcast_chat(
                                        ChatMessage {
                                            channel: ChatChannel::System,
                                            sender_name: "System".into(),
                                            sender_character_id: None,
                                            text: format!("{sender_name} paid ${amount} to {target_name}"),
                                            timestamp_ms: now_ms,
                                        },
                                        Some(pos),
                                    );
                                }
                                Err(e) => {
                                    let _ = tx.send(ServerMessage::Error {
                                        code: "PAY_FAILED".into(),
                                        message: e.to_string(),
                                    });
                                }
                            }
                        } else {
                            let _ = tx.send(ServerMessage::Error {
                                code: "TARGET_NOT_FOUND".into(),
                                message: format!("player '{target_name}' is not online"),
                            });
                        }
                    }
                    Ok(ParsedChatInput::SetJob { .. }) => {
                        // CON-7 / AUD-C2: Never allow unprivileged player chat to mutate jobs.
                        let _ = tx.send(ServerMessage::Error {
                            code: "FORBIDDEN".into(),
                            message: "CON-7: /setjob requires server-side admin authorization".into(),
                        });
                    }
                    Err(e) => {
                        let _ = tx.send(ServerMessage::Error {
                            code: "INVALID_COMMAND".into(),
                            message: e.to_string(),
                        });
                    }
                }
            }
            ClientMessage::ResourceEvent {
                resource,
                event,
                payload,
            } => {
                let now_ms = Utc::now().timestamp_millis();
                if is_reserved_client_resource_event(&resource, &event) {
                    self.emit_anticheat(AntiCheatSignal::ResourceEventSample {
                        session_id,
                        resource,
                        event,
                        received_at_ms: now_ms,
                    });
                    let _ = tx.send(ServerMessage::Error {
                        code: "FORBIDDEN".into(),
                        message: "CON-8: restricted ResourceEvent namespace rejected".into(),
                    });
                    return;
                }
                // Echo/dispatch to online sessions (FiveM TriggerServerEvent -> client broadcast)
                let sessions = self.sessions.read().unwrap();
                for s in sessions.values() {
                    let _ = s.tx.send(ServerMessage::ResourceEvent {
                        resource: resource.clone(),
                        event: event.clone(),
                        payload: payload.clone(),
                    });
                }
            }
            ClientMessage::GameEvent(ev) => {
                let now_ms = Utc::now().timestamp_millis();
                if is_reserved_client_game_event(&ev) {
                    self.emit_anticheat(AntiCheatSignal::MalformedInput {
                        session_id,
                        rule_id: "AC-SPOOF-01",
                        evidence: format!("Client spoofed reserved GameEvent '{}'", ev.event_name()),
                        received_at_ms: now_ms,
                    });
                    let _ = tx.send(ServerMessage::Error {
                        code: "FORBIDDEN".into(),
                        message: "CON-8: reserved server GameEvent rejected".into(),
                    });
                    return;
                }
                self.emit_anticheat(AntiCheatSignal::GameEventSample {
                    session_id,
                    event: ev.clone(),
                    received_at_ms: now_ms,
                });
                let ctx = self.event_context_for(session_id);
                let stamped = self.events.dispatch(&ctx, ev);
                let is_idle = stamped.kind == GameEventKind::OnIdle;
                let is_spawn = stamped.kind == GameEventKind::OnSpawn;
                if is_idle || is_spawn {
                    let (user_opt, should_notify) = {
                        let mut sessions = self.sessions.write().unwrap();
                        if let Some(s) = sessions.get_mut(&session_id) {
                            let name = s.display_name.clone().or_else(|| s.username.clone());
                            // Fire spawn once, and idle once on first world idle (avoid walk/stop spam)
                            let fire = if is_spawn {
                                true
                            } else if !s.idle_callback_sent {
                                s.idle_callback_sent = true;
                                true
                            } else {
                                false
                            };
                            (name, fire)
                        } else {
                            (None, false)
                        }
                    };
                    let is_bot = user_opt
                        .as_deref()
                        .map(|n| n.to_ascii_lowercase().contains("bot"))
                        .unwrap_or(false);
                    if is_idle && should_notify && !is_bot {
                        // Automatically apply this character's persisted isolated contour (cash, health, armor, stats, relationships)
                        let cid_opt = self
                            .sessions
                            .read()
                            .unwrap()
                            .get(&session_id)
                            .and_then(|s| s.character_id);
                        if let Some(cid) = cid_opt {
                            if let Ok(ch) = self.domain.get_character(cid) {
                                let _ = dispatch_admin_to_session(
                                    self,
                                    Some(session_id),
                                    sixm_protocol::AdminAction::SetCash {
                                        amount: ch.cash.clamp(0, i32::MAX as i64) as i32,
                                    },
                                    "contour_cash",
                                );
                                let _ = dispatch_admin_to_session(
                                    self,
                                    Some(session_id),
                                    sixm_protocol::AdminAction::SetHealth { health: ch.health },
                                    "contour_health",
                                );
                                if let Ok(Some(ct)) = self.domain.storage().load_character_contour(cid) {
                                    let _ = dispatch_admin_to_session(
                                        self,
                                        Some(session_id),
                                        sixm_protocol::AdminAction::SetCharacterStats {
                                            max_health: Some(ct.max_health),
                                            armour: Some(ch.armor as f32),
                                            stamina_delta: Some(ct.stamina),
                                            temperament: Some(ct.temperament),
                                            character_hash: ct.model_hash,
                                            probe_id: Some(format!("contour-{}", ct.skin_name)),
                                        },
                                        "contour_stats",
                                    );
                                    let _ = dispatch_admin_to_session(
                                        self,
                                        Some(session_id),
                                        sixm_protocol::AdminAction::SetRelationship {
                                            level: Some(ct.relationship_level),
                                            state: Some(ct.relationship_state),
                                            perschar_hash: Some(0x0B02_9D4D),
                                            perschar_score: Some(ct.relationship_level),
                                            group_relationship: None,
                                            group1_hash: None,
                                            group2_hash: None,
                                            probe_id: Some(format!("contour-rel-{}", ct.skin_name)),
                                        },
                                        "contour_relationship",
                                    );
                                }
                            }
                        }
                    }
                    if should_notify && !is_bot {
                        let cb_url = std::env::var("SIXM_HARNESS_CALLBACK_URL")
                            .ok()
                            .or_else(|| std::env::var("SIXM_ANTICHEAT_CALLBACK_URL").ok())
                            .filter(|s| !s.trim().is_empty());
                        if let Some(cb_url) = cb_url {
                            let label = if is_idle { "sixm-player-idle" } else { "sixm-player-spawn" };
                            let user = user_opt.unwrap_or_else(|| session_id.to_string());
                            let payload_txt = stamped.payload.to_string();
                            tokio::spawn(async move {
                                let _ = reqwest::Client::new()
                                    .post(&cb_url)
                                    .json(&serde_json::json!({
                                        "uuid": Uuid::new_v4().to_string(),
                                        "type": "notification",
                                        "label": label,
                                        "text": format!("{user} ({session_id}) {label}: {payload_txt}"),
                                    }))
                                    .send()
                                    .await;
                            });
                        }
                    }
                }
                self.broadcast_game_event(stamped);

                // Autonomous spawn-on-idle protocol: on a real player's first post-cutscene OnIdle
                // (health >= 150 or after initial loading ped settles), automatically teleport them
                // to the configured default spawn point from spawn_points.json.
                if is_idle && self.config.auto_teleport_on_idle {
                    let mut sessions = self.sessions.write().unwrap();
                    if let Some(sess) = sessions.get_mut(&session_id) {
                        let is_bot = sess
                            .display_name
                            .as_deref()
                            .map(|n| n.to_ascii_lowercase().contains("bot"))
                            .unwrap_or(false);
                        let post_intro_ready = sess.health >= 150
                            || sess
                                .telemetry
                                .as_ref()
                                .map(|t| t.tick > 500 && !t.motion.is_cutscene)
                                .unwrap_or(false);
                        if !is_bot && !sess.auto_spawn_teleported && post_intro_ready {
                            sess.auto_spawn_teleported = true;
                            let pos = self.config.default_spawn;
                            let hdg = self.config.default_spawn_heading;
                            sess.transform.position = pos;
                            sess.transform.heading = hdg;
                            if let Some(cid) = sess.character_id {
                                let _ = self.domain.update_spatial_position(
                                    cid,
                                    sess.transform,
                                    sess.health,
                                    sess.armor,
                                    true,
                                );
                            }
                            let tp_payload = canonical_teleport_payload(pos, Some(hdg), true);
                            let proof = sess.key_ring.sign_payload(
                                CMD_KIND_TELEPORT,
                                sess.character_id,
                                &tp_payload,
                                now_ms,
                                DEFAULT_COMMAND_TTL_MS,
                            );
                            self.emit_anticheat(AntiCheatSignal::AuthorizedGrant {
                                session_id,
                                grant: AuthorizedGrant::Teleport {
                                    target: pos,
                                    tolerance_m: 20.0,
                                    grace_ms: 5_000,
                                },
                                issued_at_ms: now_ms,
                            });
                            let _ = sess.tx.send(ServerMessage::Teleport {
                                target_entity_id: sess.character_id,
                                position: pos,
                                heading: Some(hdg),
                                wait_for_idle: true,
                                auth: Some(proof),
                            });
                            info!(
                                %session_id,
                                x = pos.x,
                                y = pos.y,
                                z = pos.z,
                                heading = hdg,
                                "auto-teleported session to default spawn point on first OnIdle"
                            );
                        }
                    }
                }
            }
            ClientMessage::SetVoiceChannel { radio_channel } => {
                if let Some(s) = self.sessions.write().unwrap().get_mut(&session_id) {
                    s.radio_channel = radio_channel;
                }
            }
            ClientMessage::VoiceFrame {
                seq,
                mode,
                codec,
                payload,
            } => {
                if !self.voice_limiter.allow_frame(session_id, payload.len()) {
                    let _ = tx.send(ServerMessage::Error {
                        code: "VOICE_FRAME_REJECTED".into(),
                        message: "voice frame empty, oversized (>2048B), or rate-limited (>60fps)"
                            .into(),
                    });
                    return;
                }
                let sessions = self.sessions.read().unwrap();
                let Some(speaker) = sessions.get(&session_id) else {
                    return;
                };
                let (Some(speaker_cid), speaker_name, speaker_pos) = (
                    speaker.character_id,
                    speaker
                        .display_name
                        .clone()
                        .unwrap_or_else(|| "Unknown".into()),
                    speaker.transform.position,
                ) else {
                    return;
                };

                for (other_sid, listener) in sessions.iter() {
                    if *other_sid == session_id || listener.character_id.is_none() {
                        continue;
                    }
                    if let sixm_protocol::VoiceMode::Radio { channel } = mode {
                        if listener.radio_channel != Some(channel) {
                            continue;
                        }
                    }
                    if let Some((gain, pan)) = compute_spatial_voice(
                        listener.transform.position,
                        listener.transform.heading,
                        speaker_pos,
                        mode,
                    ) {
                        let _ = listener.tx.send(ServerMessage::VoiceFrame {
                            speaker_id: speaker_cid,
                            speaker_name: speaker_name.clone(),
                            mode,
                            gain,
                            pan,
                            seq,
                            codec: codec.clone(),
                            payload: payload.clone(),
                        });
                    }
                }
            }
            ClientMessage::AdminInvoke {
                target_session_id,
                command,
            } => {
                self.handle_client_admin_invoke(session_id, target_session_id, command);
            }
            ClientMessage::Ping { nonce } => {
                let _ = tx.send(ServerMessage::Pong {
                    nonce,
                    server_time_ms: Utc::now().timestamp_millis(),
                });
            }
        }
    }

    pub fn event_context_for(&self, session_id: Uuid) -> EventContext {
        let sessions = self.sessions.read().unwrap();
        if let Some(s) = sessions.get(&session_id) {
            EventContext {
                session_id,
                account_id: s.account_id,
                character_id: s.character_id,
            }
        } else {
            EventContext {
                session_id,
                account_id: None,
                character_id: None,
            }
        }
    }

    pub fn admin_players_snapshot(&self) -> Vec<sixm_protocol::AdminPlayerSummaryDto> {
        let sessions = self.sessions.read().unwrap();
        let mut out: Vec<_> = sessions
            .values()
            .map(|s| sixm_protocol::AdminPlayerSummaryDto {
                session_id: s.session_id,
                username: s.username.clone().unwrap_or_else(|| "guest".into()),
                display_name: s
                    .display_name
                    .clone()
                    .or_else(|| s.username.clone())
                    .unwrap_or_else(|| s.session_id.to_string()),
                is_admin: s.is_admin,
                health: s.health,
                armor: s.armor,
                position: s.transform.position,
                heading: s.transform.heading,
            })
            .collect();
        out.sort_by(|a, b| a.display_name.cmp(&b.display_name));
        out
    }

    pub fn spawn_points_dto_list(&self) -> Vec<sixm_protocol::CustomSpawnPointDto> {
        self.domain
            .storage()
            .list_spawn_points()
            .unwrap_or_default()
            .into_iter()
            .map(|sp| sixm_protocol::CustomSpawnPointDto {
                id: sp.id,
                name: sp.name,
                category: sp.category,
                position: Vec3 {
                    x: sp.x,
                    y: sp.y,
                    z: sp.z,
                },
                heading: sp.heading,
                created_by: sp.created_by,
                created_at_ms: sp.created_at_ms,
            })
            .collect()
    }

    pub fn push_admin_state_to(&self, session_id: Uuid, last_notice: Option<String>) {
        let (is_admin, tx) = {
            let sessions = self.sessions.read().unwrap();
            let Some(s) = sessions.get(&session_id) else {
                return;
            };
            (s.is_admin, s.tx.clone())
        };
        if is_admin {
            let _ = tx.send(ServerMessage::AdminStateSync {
                is_admin: true,
                players: self.admin_players_snapshot(),
                spawn_points: self.spawn_points_dto_list(),
                last_notice,
            });
        } else {
            let _ = tx.send(ServerMessage::AdminStateSync {
                is_admin: false,
                players: Vec::new(),
                spawn_points: Vec::new(),
                last_notice: None,
            });
        }
    }

    pub fn broadcast_admin_state(&self, last_notice: Option<String>) {
        let players = self.admin_players_snapshot();
        let spawn_points = self.spawn_points_dto_list();
        let admin_txs: Vec<BoundedSessionTx> = {
            let sessions = self.sessions.read().unwrap();
            sessions
                .values()
                .filter(|s| s.is_admin)
                .map(|s| s.tx.clone())
                .collect()
        };
        for tx in admin_txs {
            let _ = tx.send(ServerMessage::AdminStateSync {
                is_admin: true,
                players: players.clone(),
                spawn_points: spawn_points.clone(),
                last_notice: last_notice.clone(),
            });
        }
    }

    /// Two-Layer Zero-Trust Admin Enforcement for in-game `ClientMessage::AdminInvoke`:
    /// - If `session.is_admin != true`: IMMEDIATELY ban (`AC-ADMIN-01`), disconnect WS, and block reconnect.
    /// - If `session.is_admin == true`: dispatch the admin action to `target_session_id` (or self) and sync state.
    pub fn handle_client_admin_invoke(
        &self,
        session_id: Uuid,
        target_session_id: Option<Uuid>,
        command: sixm_protocol::AdminInvokeCommand,
    ) {
        let (is_admin, account_id, username, self_pos, self_heading) = {
            let sessions = self.sessions.read().unwrap();
            match sessions.get(&session_id) {
                Some(s) => (
                    s.is_admin,
                    s.account_id,
                    s.username.clone(),
                    s.transform.position,
                    s.transform.heading,
                ),
                None => return,
            }
        };

        let now_ms = Utc::now().timestamp_millis();
        if !is_admin {
            let action_desc = format!("{command:?}");
            let ban = BanRecord {
                ban_id: Uuid::new_v4(),
                session_id: Some(session_id),
                account_id,
                username: username.clone(),
                rule_id: "AC-ADMIN-01".into(),
                reason: "Unauthorized non-admin attempted to invoke admin command".into(),
                score: 100,
                evidence: format!("ClientMessage::AdminInvoke({action_desc})"),
                banned_at_ms: now_ms,
                expires_at_ms: None,
            };
            self.bans.add_ban(ban.clone());
            self.emit_anticheat(AntiCheatSignal::UnauthorizedAdminAttempt {
                session_id,
                account_id,
                username,
                action: action_desc,
                received_at_ms: now_ms,
            });
            self.enforce_ban(BanVerdict { session_id, ban });
            return;
        }

        let target_sid = target_session_id.unwrap_or(session_id);
        let notice = match command {
            sixm_protocol::AdminInvokeCommand::RefreshAdminState => {
                "Admin state refreshed".to_string()
            }
            sixm_protocol::AdminInvokeCommand::SetWeather { weather } => {
                let w = weather.trim().to_ascii_uppercase();
                {
                    let mut env = self.world_env.write().unwrap();
                    env.weather = w.clone();
                }
                format!("Weather -> {w}")
            }
            sixm_protocol::AdminInvokeCommand::SetClock {
                hours,
                minutes,
                seconds,
            } => {
                let (h, m, s) = (hours % 24, minutes % 60, seconds % 60);
                {
                    let mut env = self.world_env.write().unwrap();
                    env.hours = h;
                    env.minutes = m;
                    env.seconds = s;
                }
                let _ = dispatch_admin_to_session(
                    self,
                    Some(target_sid),
                    sixm_protocol::AdminAction::SetClockTime {
                        hours: h,
                        minutes: m,
                        seconds: s,
                    },
                    "set_clock",
                );
                format!("Clock -> {h:02}:{m:02}:{s:02}")
            }
            sixm_protocol::AdminInvokeCommand::SetInvincible { invincible } => {
                let _ = dispatch_admin_to_session(
                    self,
                    Some(target_sid),
                    sixm_protocol::AdminAction::SetInvincible { invincible },
                    "set_invincible",
                );
                format!("God Mode -> {}", if invincible { "ON" } else { "OFF" })
            }
            sixm_protocol::AdminInvokeCommand::SetHealth { health, armor } => {
                let _ = dispatch_admin_to_session(
                    self,
                    Some(target_sid),
                    sixm_protocol::AdminAction::SetHealth { health },
                    "set_health",
                );
                if let Some(arm) = armor {
                    let _ = dispatch_admin_to_session(
                        self,
                        Some(target_sid),
                        sixm_protocol::AdminAction::SetCharacterStats {
                            max_health: None,
                            armour: Some(arm as f32),
                            stamina_delta: None,
                            temperament: None,
                            character_hash: 0x1580_CE30,
                            probe_id: None,
                        },
                        "set_armor",
                    );
                }
                format!("Health -> {health}")
            }
            sixm_protocol::AdminInvokeCommand::SetWanted { level } => {
                if level == 0 {
                    let _ = dispatch_admin_to_session(
                        self,
                        Some(target_sid),
                        sixm_protocol::AdminAction::ClearWantedLevel,
                        "clear_wanted",
                    );
                } else {
                    let _ = dispatch_admin_to_session(
                        self,
                        Some(target_sid),
                        sixm_protocol::AdminAction::SetMaxWantedLevel {
                            max_level: level.min(5),
                        },
                        "set_wanted",
                    );
                }
                format!("Wanted -> {}", level.min(5))
            }
            sixm_protocol::AdminInvokeCommand::SetMoney { amount } => {
                let _ = dispatch_admin_to_session(
                    self,
                    Some(target_sid),
                    sixm_protocol::AdminAction::SetCash {
                        amount: amount.clamp(0, i32::MAX as i64) as i32,
                    },
                    "set_money",
                );
                format!("Cash -> ${amount}")
            }
            sixm_protocol::AdminInvokeCommand::Teleport { position, heading } => {
                self.dispatch_teleport_to_session(Some(target_sid), position, heading, false);
                format!(
                    "Teleported to ({:.1}, {:.1}, {:.1})",
                    position.x, position.y, position.z
                )
            }
            sixm_protocol::AdminInvokeCommand::SpawnVehicle { model } => {
                let model_hash = match model.trim().to_ascii_lowercase().as_str() {
                    "category:car" | "car" => 0xFFFF_0001_u32,
                    "category:bike" | "bike" => 0xFFFF_0002_u32,
                    "category:bicycle" | "bicycle" => 0xFFFF_0003_u32,
                    "category:quadbike" | "quadbike" => 0xFFFF_0004_u32,
                    "category:boat" | "boat" => 0xFFFF_0005_u32,
                    "category:heli" | "heli" => 0xFFFF_0006_u32,
                    "category:plane" | "plane" => 0xFFFF_0007_u32,
                    "category:bus" | "bus" => 0xFFFF_0008_u32,
                    other => parse_hex_u32(other).unwrap_or(0xFFFF_0001_u32),
                };
                let (pos, hdg) = self.session_front_offset(target_sid, 4.5, 0.4);
                let _ = dispatch_admin_to_session(
                    self,
                    Some(target_sid),
                    sixm_protocol::AdminAction::SpawnVehicle {
                        model_hash,
                        position: pos,
                        heading: hdg,
                        mod_kit: None,
                        mod_hashes: vec![],
                        primary_colour: None,
                        secondary_colour: None,
                        livery: None,
                        delete_previous: false,
                        probe_id: None,
                    },
                    "spawn_vehicle",
                );
                format!("Spawned vehicle: {model}")
            }
            sixm_protocol::AdminInvokeCommand::DeleteVehicle => {
                let _ = dispatch_admin_to_session(
                    self,
                    Some(target_sid),
                    sixm_protocol::AdminAction::DeleteSpawnedVehicle,
                    "delete_vehicle",
                );
                "Deleted last spawned vehicle".to_string()
            }
            sixm_protocol::AdminInvokeCommand::GiveWeapon { weapon, ammo } => {
                let wh = self
                    .catalog
                    .validate_weapon_give(&weapon, &[], false)
                    .map(|(_, h)| h)
                    .ok()
                    .or_else(|| parse_hex_u32(&weapon))
                    .unwrap_or(0xE294_9202);
                let _ = dispatch_admin_to_session(
                    self,
                    Some(target_sid),
                    sixm_protocol::AdminAction::GiveWeaponWithMods {
                        weapon_hash: wh,
                        ammo,
                        attachment_hashes: vec![],
                        equip_now: true,
                        probe_id: None,
                    },
                    "give_weapon",
                );
                format!("Gave weapon: {weapon}")
            }
            sixm_protocol::AdminInvokeCommand::SpawnGroundWeapon { weapon } => {
                let wh = self
                    .catalog
                    .validate_weapon_give(&weapon, &[], false)
                    .map(|(_, h)| h)
                    .ok()
                    .or_else(|| parse_hex_u32(&weapon))
                    .unwrap_or(0xE294_9202);
                let (pos, _) = self.session_front_offset(target_sid, 2.2, 0.2);
                let _ = dispatch_admin_to_session(
                    self,
                    Some(target_sid),
                    sixm_protocol::AdminAction::SpawnGroundWeapon {
                        weapon_hash: wh,
                        position: pos,
                        rotation: Vec3::default(),
                        probe_id: None,
                    },
                    "spawn_ground_weapon",
                );
                format!("Dropped ground weapon: {weapon}")
            }
            sixm_protocol::AdminInvokeCommand::SpawnObject { model, dynamic } => {
                let (mh, is_kit) = match model.trim().to_ascii_lowercase().as_str() {
                    "crowbar" | "prybar" => (0x7f0a_f9fe_u64, true),
                    "parachute" => (0x0287_4ce7_u64, true),
                    "beer" => (0x367d_e062_u64, true),
                    "coffee" => (0xeb2f_2d22_u64, true),
                    "scanner" | "police_scanner" => (0xcbbc_1170_u64, true),
                    "ball" | "basketball" => (0xFFFF_0101_u64, false),
                    "crate" => (0xFFFF_0102_u64, false),
                    "barrel" => (0xFFFF_0103_u64, false),
                    other => (parse_hex_u64(other).unwrap_or(0xFFFF_0100_u64), false),
                };
                let (pos, _) = self.session_front_offset(target_sid, 2.5, 0.3);
                let _ = dispatch_admin_to_session(
                    self,
                    Some(target_sid),
                    sixm_protocol::AdminAction::SpawnWorldObject {
                        model_hash: mh,
                        position: pos,
                        dynamic,
                        is_kit_item: is_kit,
                        probe_id: None,
                    },
                    "spawn_object",
                );
                format!("Spawned object: {model}")
            }
            sixm_protocol::AdminInvokeCommand::SpawnPickup { pickup, amount } => {
                let ph = match pickup.trim().to_ascii_lowercase().as_str() {
                    "health" | "medkit" => 0x8f70_7c18_u32,
                    "ammo_rifle" => 0xe4bd_2fc6_u32,
                    "money" | "cash" => 0xfe18_f3af_u32,
                    "grenade" => 0x5e06_83a1_u32,
                    other => parse_hex_u32(other).unwrap_or(0x8f70_7c18_u32),
                };
                let (pos, _) = self.session_front_offset(target_sid, 2.5, 0.3);
                let _ = dispatch_admin_to_session(
                    self,
                    Some(target_sid),
                    sixm_protocol::AdminAction::SpawnPickup {
                        pickup_hash: ph,
                        position: pos,
                        amount,
                        probe_id: None,
                    },
                    "spawn_pickup",
                );
                format!("Spawned pickup: {pickup}")
            }
            sixm_protocol::AdminInvokeCommand::SpawnPed { species } => {
                let mh = match species.trim().to_ascii_lowercase().as_str() {
                    "clone" | "jason" => 0x1580_CE30_u32,
                    "alligator" | "gator" => 0x9dc8_7641_u32,
                    "dog" => 0xb2b0_77ee_u32,
                    "flamingo" => 0xf5cc_e119_u32,
                    "bear" => 0x1b4c_2a01_u32,
                    "panther" | "cougar" => 0x5a7f_3c02_u32,
                    other => parse_hex_u32(other).unwrap_or(0x1580_CE30_u32),
                };
                let (pos, hdg) = self.session_front_offset(target_sid, 3.0, 0.2);
                let _ = dispatch_admin_to_session(
                    self,
                    Some(target_sid),
                    sixm_protocol::AdminAction::SpawnPed {
                        model_hash: mh,
                        position: pos,
                        heading: hdg,
                        weapon_hash: None,
                        probe_id: None,
                    },
                    "spawn_ped",
                );
                format!("Spawned ped/animal: {species}")
            }
            sixm_protocol::AdminInvokeCommand::SetCharacterStats {
                max_health,
                armour,
                stamina_delta,
                temperament,
            } => {
                let _ = dispatch_admin_to_session(
                    self,
                    Some(target_sid),
                    sixm_protocol::AdminAction::SetCharacterStats {
                        max_health,
                        armour,
                        stamina_delta,
                        temperament,
                        character_hash: 0x1580_CE30,
                        probe_id: None,
                    },
                    "character_stats",
                );
                "Updated character stats".to_string()
            }
            sixm_protocol::AdminInvokeCommand::SetRelationship { level, state } => {
                let _ = dispatch_admin_to_session(
                    self,
                    Some(target_sid),
                    sixm_protocol::AdminAction::SetRelationship {
                        level,
                        state,
                        perschar_hash: Some(0x0B02_9D4D),
                        perschar_score: level,
                        group_relationship: None,
                        group1_hash: None,
                        group2_hash: None,
                        probe_id: None,
                    },
                    "relationship",
                );
                format!("Jason<->Lucia relationship updated (level={level:?})")
            }
            sixm_protocol::AdminInvokeCommand::SaveSpawnPoint {
                name,
                category,
                position,
                heading,
            } => {
                let (pos, hdg) = {
                    let sessions = self.sessions.read().unwrap();
                    let target = sessions.get(&target_sid);
                    (
                        position
                            .or_else(|| target.map(|s| s.transform.position))
                            .unwrap_or(self_pos),
                        heading
                            .or_else(|| target.map(|s| s.transform.heading))
                            .unwrap_or(self_heading),
                    )
                };
                let clean_name = if name.trim().is_empty() {
                    format!("Spawn ({:.0}, {:.0})", pos.x, pos.y)
                } else {
                    name.trim().to_string()
                };
                let clean_cat = if category.trim().is_empty() {
                    "custom".to_string()
                } else {
                    category.trim().to_string()
                };
                let sp = rp_domain::CustomSpawnPoint {
                    id: Uuid::new_v4(),
                    name: clean_name.clone(),
                    category: clean_cat,
                    x: pos.x,
                    y: pos.y,
                    z: pos.z,
                    heading: hdg,
                    created_by: username.unwrap_or_else(|| "admin".into()),
                    created_at_ms: now_ms,
                };
                let _ = self.domain.storage().save_spawn_point(&sp);
                self.broadcast_admin_state(Some(format!(
                    "Saved spawn point '{}' ({:.1}, {:.1}, {:.1})",
                    clean_name, pos.x, pos.y, pos.z
                )));
                return;
            }
            sixm_protocol::AdminInvokeCommand::DeleteSpawnPoint { id } => {
                let _ = self.domain.storage().delete_spawn_point(id);
                self.broadcast_admin_state(Some(format!("Deleted spawn point {id}")));
                return;
            }
            sixm_protocol::AdminInvokeCommand::TeleportToSpawnPoint { id } => {
                if let Some(sp) = self
                    .domain
                    .storage()
                    .list_spawn_points()
                    .unwrap_or_default()
                    .into_iter()
                    .find(|s| s.id == id)
                {
                    self.dispatch_teleport_to_session(
                        Some(target_sid),
                        Vec3 {
                            x: sp.x,
                            y: sp.y,
                            z: sp.z,
                        },
                        Some(sp.heading),
                        false,
                    );
                    format!("Teleported to spawn point '{}'", sp.name)
                } else {
                    format!("Spawn point {id} not found")
                }
            }
        };

        self.push_admin_state_to(session_id, Some(notice));
    }

    fn session_front_offset(&self, sid: Uuid, dist: f32, z_off: f32) -> (Vec3, f32) {
        let sessions = self.sessions.read().unwrap();
        let (pos, hdg) = sessions
            .get(&sid)
            .map(|s| (s.transform.position, s.transform.heading))
            .unwrap_or((self.config.default_spawn, self.config.default_spawn_heading));
        (
            Vec3 {
                x: pos.x - hdg.sin() * dist,
                y: pos.y + hdg.cos() * dist,
                z: pos.z + z_off,
            },
            hdg,
        )
    }

    fn dispatch_teleport_to_session(
        &self,
        session_id: Option<Uuid>,
        position: Vec3,
        heading: Option<f32>,
        wait_for_idle: bool,
    ) {
        let mut sessions = self.sessions.write().unwrap();
        let target = if let Some(sid) = session_id {
            sessions.get_mut(&sid)
        } else {
            sessions.values_mut().next()
        };
        if let Some(s) = target {
            let sid = s.session_id;
            let now_ms = Utc::now().timestamp_millis();
            let payload_bytes = canonical_teleport_payload(position, heading, wait_for_idle);
            let auth = s.key_ring.sign_payload(
                CMD_KIND_TELEPORT,
                s.character_id,
                &payload_bytes,
                now_ms,
                DEFAULT_COMMAND_TTL_MS,
            );
            let _ = s.tx.send(ServerMessage::Teleport {
                target_entity_id: None,
                position,
                heading,
                wait_for_idle,
                auth: Some(auth),
            });
            self.emit_anticheat(AntiCheatSignal::AuthorizedGrant {
                session_id: sid,
                grant: AuthorizedGrant::Teleport {
                    target: position,
                    tolerance_m: 12.0,
                    grace_ms: 8_000,
                },
                issued_at_ms: now_ms,
            });
        }
    }

    pub fn execute_script_actions(&self, actions: Vec<ScriptAction>) {
        for act in actions {
            match act {
                ScriptAction::SendSystemChat { text } => {
                    let msg = ChatMessage {
                        channel: ChatChannel::System,
                        sender_character_id: None,
                        sender_name: "SIXM".into(),
                        text,
                        timestamp_ms: Utc::now().timestamp_millis(),
                    };
                    let sessions = self.sessions.read().unwrap();
                    for s in sessions.values() {
                        let _ = s.tx.send(ServerMessage::ChatBroadcast(msg.clone()));
                    }
                }
                ScriptAction::SetWeather { weather } => {
                    self.set_world_weather(weather);
                }
                ScriptAction::SetClock {
                    hours,
                    minutes,
                    seconds,
                } => {
                    self.set_world_clock(hours, minutes, seconds);
                }
                ScriptAction::EmitCustomEvent {
                    resource,
                    event,
                    payload,
                } => {
                    let sessions = self.sessions.read().unwrap();
                    for s in sessions.values() {
                        let _ = s.tx.send(ServerMessage::ResourceEvent {
                            resource: resource.clone(),
                            event: event.clone(),
                            payload: payload.clone(),
                        });
                    }
                }
            }
        }
    }

    pub fn broadcast_game_event(&self, event: GameEvent) {
        let _ = self.resource_event_tx.send(event.clone());
        let lua_actions = self
            .resources
            .dispatch_event(event.event_name(), &event.payload);
        if !lua_actions.is_empty() {
            self.execute_script_actions(lua_actions);
        }
        let sessions = self.sessions.read().unwrap();
        for s in sessions.values() {
            let _ = s.tx.send(ServerMessage::GameEvent(event.clone()));
        }
    }
}

async fn handle_health() -> &'static str {
    "ok"
}

/// P1.5: Prometheus text exposition endpoint (`/metrics`) for commercial server ops.
async fn handle_prometheus_metrics<S: StoragePort + 'static>(
    State(state): State<Arc<RpServerState<S>>>,
) -> Response {
    let sessions_guard = state.sessions.read().unwrap();
    let connected_sessions = sessions_guard.len();
    let active_characters = sessions_guard
        .values()
        .filter(|s| s.character_id.is_some())
        .count();
    drop(sessions_guard);

    let ticks = state.tick_counter.load(Ordering::Relaxed);
    let vehicles = state.vehicles.read().unwrap().len();
    let violations = state.anticheat_audit.recent(1000).len();
    let bans = state.bans.list().len();
    let resources_running = state.resources.running_count();

    let body = format!(
        "# HELP sixm_connected_sessions Current connected WebSocket sessions\n\
         # TYPE sixm_connected_sessions gauge\n\
         sixm_connected_sessions {connected_sessions}\n\
         # HELP sixm_active_characters Current active spawned characters\n\
         # TYPE sixm_active_characters gauge\n\
         sixm_active_characters {active_characters}\n\
         # HELP sixm_server_ticks_total Total authoritative server simulation ticks\n\
         # TYPE sixm_server_ticks_total counter\n\
         sixm_server_ticks_total {ticks}\n\
         # HELP sixm_vehicles_active Active networked vehicles in VehicleRegistry\n\
         # TYPE sixm_vehicles_active gauge\n\
         sixm_vehicles_active {vehicles}\n\
         # HELP sixm_anticheat_violations_total Recorded anti-cheat violations\n\
         # TYPE sixm_anticheat_violations_total counter\n\
         sixm_anticheat_violations_total {violations}\n\
         # HELP sixm_bans_total Active bans in BanRegistry\n\
         # TYPE sixm_bans_total gauge\n\
         sixm_bans_total {bans}\n\
         # HELP sixm_resources_running Running Lua/WASM server resources\n\
         # TYPE sixm_resources_running gauge\n\
         sixm_resources_running {resources_running}\n"
    );

    (
        [(
            axum::http::header::CONTENT_TYPE,
            "text/plain; version=0.0.4; charset=utf-8",
        )],
        body,
    )
        .into_response()
}

/// P1.5: Path-safe static NUI resource asset host (`/nui-resources/{resource}/{*path}`).
async fn handle_nui_resource_asset<S: StoragePort + 'static>(
    State(state): State<Arc<RpServerState<S>>>,
    AxumPath((resource, rel_path)): AxumPath<(String, String)>,
) -> Response {
    if resource.contains("..")
        || rel_path.contains("..")
        || rel_path.contains('\\')
        || resource.contains('\\')
    {
        return (StatusCode::FORBIDDEN, "path traversal rejected").into_response();
    }
    let Some(file_path) = state.resources.resolve_nui_asset(&resource, &rel_path) else {
        return (StatusCode::NOT_FOUND, "resource NUI asset not found").into_response();
    };
    match std::fs::read(&file_path) {
        Ok(bytes) => {
            let mime = match file_path.extension().and_then(|e| e.to_str()).unwrap_or("") {
                "html" => "text/html; charset=utf-8",
                "js" | "mjs" => "application/javascript; charset=utf-8",
                "css" => "text/css; charset=utf-8",
                "json" => "application/json",
                "svg" => "image/svg+xml",
                "png" => "image/png",
                _ => "application/octet-stream",
            };
            ([(axum::http::header::CONTENT_TYPE, mime)], bytes).into_response()
        }
        Err(_) => (StatusCode::NOT_FOUND, "failed to read asset").into_response(),
    }
}

async fn handle_status<S: StoragePort + 'static>(
    State(state): State<Arc<RpServerState<S>>>,
) -> Json<ServerStatusResponse> {
    Json(state.status_snapshot())
}

#[derive(Debug, Serialize)]
pub struct SessionSummary {
    pub session_id: Uuid,
    pub character_id: Option<Uuid>,
    pub display_name: Option<String>,
    pub position: sixm_protocol::Vec3,
    pub heading: f32,
    pub health: u16,
    pub armor: u16,
}

#[derive(Debug, Deserialize)]
pub struct AdminTeleportRequest {
    #[serde(default)]
    pub session_id: Option<Uuid>,
    #[serde(default)]
    pub entity_id: Option<Uuid>,
    #[serde(default)]
    pub display_name: Option<String>,
    pub x: f32,
    pub y: f32,
    pub z: f32,
    #[serde(default)]
    pub heading: Option<f32>,
    #[serde(default)]
    pub wait_for_idle: bool,
}

#[derive(Debug, Serialize)]
pub struct AdminTeleportResponse {
    pub ok: bool,
    pub target_session_id: Option<Uuid>,
    pub target_entity_id: Option<Uuid>,
    pub position: sixm_protocol::Vec3,
    pub heading: Option<f32>,
    pub wait_for_idle: bool,
    pub message: String,
}

async fn handle_sessions<S: StoragePort + 'static>(
    State(state): State<Arc<RpServerState<S>>>,
) -> Json<Vec<SessionSummary>> {
    let sessions = state.sessions.read().unwrap();
    let list = sessions
        .values()
        .map(|s| SessionSummary {
            session_id: s.session_id,
            character_id: s.character_id,
            display_name: s.display_name.clone(),
            position: s.transform.position,
            heading: s.transform.heading,
            health: s.health,
            armor: s.armor,
        })
        .collect();
    Json(list)
}

async fn handle_admin_teleport<S: StoragePort + 'static>(
    State(state): State<Arc<RpServerState<S>>>,
    Json(req): Json<AdminTeleportRequest>,
) -> (StatusCode, Json<AdminTeleportResponse>) {
    let pos = sixm_protocol::Vec3 {
        x: req.x,
        y: req.y,
        z: req.z,
    };

    let mut sessions = state.sessions.write().unwrap();

    // Locate target session by explicit session_id, entity_id (character_id), display_name,
    // or fallback to the first non-bot session (or any connected session).
    let target_sid = if let Some(sid) = req.session_id {
        sessions.contains_key(&sid).then_some(sid)
    } else if let Some(eid) = req.entity_id {
        sessions
            .values()
            .find(|s| s.character_id == Some(eid))
            .map(|s| s.session_id)
    } else if let Some(ref name) = req.display_name {
        let q = name.to_ascii_lowercase();
        sessions
            .values()
            .find(|s| {
                s.display_name
                    .as_deref()
                    .map(|n| n.to_ascii_lowercase().contains(&q))
                    .unwrap_or(false)
            })
            .map(|s| s.session_id)
    } else {
        // Prefer real player session (no "sixmbot" display name), else first connected
        sessions
            .values()
            .find(|s| {
                !s.display_name
                    .as_deref()
                    .map(|n| n.to_ascii_lowercase().contains("bot"))
                    .unwrap_or(false)
            })
            .or_else(|| sessions.values().next())
            .map(|s| s.session_id)
    };

    let Some(sid) = target_sid else {
        return (
            StatusCode::NOT_FOUND,
            Json(AdminTeleportResponse {
                ok: false,
                target_session_id: None,
                target_entity_id: req.entity_id,
                position: pos,
                heading: req.heading,
                wait_for_idle: req.wait_for_idle,
                message: "no matching connected session or entity found".into(),
            }),
        );
    };

    if let Some(sess) = sessions.get_mut(&sid) {
        sess.transform.position = pos;
        if let Some(h) = req.heading {
            sess.transform.heading = h;
        }
        if let Some(cid) = sess.character_id {
            let _ = state.domain.update_spatial_position(
                cid,
                sess.transform,
                sess.health,
                sess.armor,
                true,
            );
        }
        let target_eid = sess.character_id;
        let now_ms = Utc::now().timestamp_millis();
        let tp_payload = canonical_teleport_payload(pos, req.heading, req.wait_for_idle);
        let proof = sess.key_ring.sign_payload(
            CMD_KIND_TELEPORT,
            target_eid,
            &tp_payload,
            now_ms,
            DEFAULT_COMMAND_TTL_MS,
        );
        state.emit_anticheat(AntiCheatSignal::AuthorizedGrant {
            session_id: sid,
            grant: AuthorizedGrant::Teleport {
                target: pos,
                tolerance_m: if req.wait_for_idle { 20.0 } else { 12.0 },
                grace_ms: 5_000,
            },
            issued_at_ms: now_ms,
        });
        let _ = sess.tx.send(ServerMessage::Teleport {
            target_entity_id: target_eid,
            position: pos,
            heading: req.heading,
            wait_for_idle: req.wait_for_idle,
            auth: Some(proof),
        });
        info!(
            %sid,
            x = pos.x,
            y = pos.y,
            z = pos.z,
            wait_for_idle = req.wait_for_idle,
            "admin teleport dispatched"
        );
        return (
            StatusCode::OK,
            Json(AdminTeleportResponse {
                ok: true,
                target_session_id: Some(sid),
                target_entity_id: target_eid,
                position: pos,
                heading: req.heading,
                wait_for_idle: req.wait_for_idle,
                message: "teleport command dispatched".into(),
            }),
        );
    }

    (
        StatusCode::NOT_FOUND,
        Json(AdminTeleportResponse {
            ok: false,
            target_session_id: None,
            target_entity_id: req.entity_id,
            position: pos,
            heading: req.heading,
            wait_for_idle: req.wait_for_idle,
            message: "session disappeared".into(),
        }),
    )
}

#[derive(Debug, Serialize)]
pub struct WorldDataResponse {
    pub server_name: String,
    pub tick_count: u64,
    pub tick_rate_hz: u16,
    pub ambient_sync_mode: sixm_protocol::AmbientSyncMode,
    pub connected_sessions: usize,
    pub world_clock: Option<sixm_protocol::WorldClockDto>,
    pub default_spawn: sixm_protocol::Vec3,
    pub default_spawn_heading: f32,
}

#[derive(Debug, Deserialize)]
pub struct PlayerQuery {
    #[serde(default)]
    pub session_id: Option<Uuid>,
}

#[derive(Debug, Serialize)]
pub struct PlayerDataResponse {
    pub session_id: Uuid,
    pub character_id: Option<Uuid>,
    pub display_name: Option<String>,
    pub transform: EntityTransform,
    pub health: u16,
    pub armor: u16,
    pub telemetry: Option<sixm_protocol::PlayerTelemetrySnapshot>,
}

#[derive(Debug, Deserialize)]
pub struct EventsQuery {
    #[serde(default)]
    pub kind: Option<String>,
    #[serde(default)]
    pub limit: Option<usize>,
}

#[derive(Debug, Serialize)]
pub struct EventCatalogResponse {
    pub total_kinds: usize,
    pub kinds: Vec<&'static str>,
}

#[derive(Debug, Deserialize)]
pub struct AdminHealthRequest {
    #[serde(default)]
    pub session_id: Option<Uuid>,
    pub health: u16,
}

#[derive(Debug, Deserialize)]
pub struct AdminDamageRequest {
    #[serde(default)]
    pub session_id: Option<Uuid>,
    #[serde(default)]
    pub health_damage: u16,
    #[serde(default)]
    pub armor_damage: u16,
}

#[derive(Debug, Deserialize)]
pub struct AdminInvincibleRequest {
    #[serde(default)]
    pub session_id: Option<Uuid>,
    pub invincible: bool,
}

#[derive(Debug, Deserialize)]
pub struct AdminClockRequest {
    #[serde(default)]
    pub session_id: Option<Uuid>,
    pub hours: u8,
    pub minutes: u8,
    #[serde(default)]
    pub seconds: u8,
}

#[derive(Debug, Deserialize)]
pub struct AdminWantedRequest {
    #[serde(default)]
    pub session_id: Option<Uuid>,
    #[serde(default)]
    pub clear: bool,
    #[serde(default)]
    pub disabled: Option<bool>,
    #[serde(default)]
    pub max_level: Option<u8>,
}

#[derive(Debug, Deserialize)]
pub struct AdminWeaponRequest {
    #[serde(default)]
    pub session_id: Option<Uuid>,
    pub weapon_hash: u32,
    #[serde(default = "default_true_bool")]
    pub equip_now: bool,
}

fn default_true_bool() -> bool {
    true
}

#[derive(Debug, Deserialize)]
pub struct AdminActionRequest {
    #[serde(default)]
    pub session_id: Option<Uuid>,
    pub action: String,
    #[serde(default)]
    pub velocity: Option<sixm_protocol::Vec3>,
}

#[derive(Debug, Deserialize)]
pub struct AdminMoneyRequest {
    #[serde(default)]
    pub character_id: Option<Uuid>,
    #[serde(default)]
    pub display_name: Option<String>,
    #[serde(default)]
    pub cash_delta: i64,
    #[serde(default)]
    pub bank_delta: i64,
}

#[derive(Debug, Serialize)]
pub struct AdminCommandResponse {
    pub ok: bool,
    pub target_session_id: Option<Uuid>,
    pub action: String,
    pub message: String,
}

#[derive(Debug, Serialize)]
pub struct AdminEndpointDoc {
    pub method: &'static str,
    pub path: &'static str,
    pub description: &'static str,
    pub triggers_callbacks: &'static [&'static str],
}

fn dispatch_admin_to_session<S: StoragePort + 'static>(
    state: &RpServerState<S>,
    requested_sid: Option<Uuid>,
    action: sixm_protocol::AdminAction,
    label: &str,
) -> (StatusCode, Json<AdminCommandResponse>) {
    let mut sessions = state.sessions.write().unwrap();
    let target_sid = if let Some(sid) = requested_sid {
        sessions.contains_key(&sid).then_some(sid)
    } else {
        sessions
            .values()
            .find(|s| {
                !s.display_name
                    .as_deref()
                    .map(|n| n.to_ascii_lowercase().contains("bot"))
                    .unwrap_or(false)
            })
            .or_else(|| sessions.values().next())
            .map(|s| s.session_id)
    };
    let Some(sid) = target_sid else {
        return (
            StatusCode::NOT_FOUND,
            Json(AdminCommandResponse {
                ok: false,
                target_session_id: None,
                action: label.into(),
                message: "no matching connected session found".into(),
            }),
        );
    };
    let Some(sess) = sessions.get_mut(&sid) else {
        return (
            StatusCode::NOT_FOUND,
            Json(AdminCommandResponse {
                ok: false,
                target_session_id: None,
                action: label.into(),
                message: "no matching connected session found".into(),
            }),
        );
    };
    let now_ms = Utc::now().timestamp_millis();
    let target_eid = sess.character_id;
    let payload_bytes = canonical_admin_action_payload(&action);
    let proof = sess.key_ring.sign_payload(
        CMD_KIND_ADMIN_ACTION,
        target_eid,
        &payload_bytes,
        now_ms,
        DEFAULT_COMMAND_TTL_MS,
    );

    // Record server-authorized grant in background AntiCheatWorker's AuthorizedLedger (CON-8)
    let maybe_grant = match &action {
        sixm_protocol::AdminAction::SetHealth { health } => Some(AuthorizedGrant::SetHealth {
            health: *health,
            armor: None,
            grace_ms: 3_000,
        }),
        sixm_protocol::AdminAction::ApplyDamage {
            health_damage,
            armor_damage,
        } => Some(AuthorizedGrant::ApplyDamage {
            health_damage: *health_damage,
            armor_damage: *armor_damage,
            deadline_ms: now_ms + 2_000,
        }),
        sixm_protocol::AdminAction::SetInvincible { invincible } => {
            Some(AuthorizedGrant::SetInvincible {
                invincible: *invincible,
                revoke_grace_ms: 1_500,
            })
        }
        sixm_protocol::AdminAction::SetCurrentWeapon { weapon_hash, .. }
        | sixm_protocol::AdminAction::GiveWeaponWithMods { weapon_hash, .. } => {
            Some(AuthorizedGrant::GrantWeapon {
                weapon_hash: *weapon_hash,
            })
        }
        sixm_protocol::AdminAction::SetVelocity { .. } | sixm_protocol::AdminAction::TaskJump => {
            Some(AuthorizedGrant::VelocityImpulse { grace_ms: 3_000 })
        }
        sixm_protocol::AdminAction::SpawnVehicle { model_hash, .. } => {
            Some(AuthorizedGrant::SpawnVehicle {
                model_hash: *model_hash,
            })
        }
        _ => None,
    };
    if let Some(grant) = maybe_grant {
        state.emit_anticheat(AntiCheatSignal::AuthorizedGrant {
            session_id: sid,
            grant,
            issued_at_ms: now_ms,
        });
    }

    let _ = sess.tx.send(ServerMessage::AdminCommand {
        target_entity_id: target_eid,
        action,
        auth: Some(proof),
    });
    info!(%sid, action = label, "signed admin command dispatched");
    (
        StatusCode::OK,
        Json(AdminCommandResponse {
            ok: true,
            target_session_id: Some(sid),
            action: label.into(),
            message: "admin command dispatched".into(),
        }),
    )
}

async fn handle_admin_health<S: StoragePort + 'static>(
    State(state): State<Arc<RpServerState<S>>>,
    Json(req): Json<AdminHealthRequest>,
) -> (StatusCode, Json<AdminCommandResponse>) {
    dispatch_admin_to_session(
        &state,
        req.session_id,
        sixm_protocol::AdminAction::SetHealth { health: req.health },
        "set_health",
    )
}

async fn handle_admin_damage<S: StoragePort + 'static>(
    State(state): State<Arc<RpServerState<S>>>,
    Json(req): Json<AdminDamageRequest>,
) -> (StatusCode, Json<AdminCommandResponse>) {
    dispatch_admin_to_session(
        &state,
        req.session_id,
        sixm_protocol::AdminAction::ApplyDamage {
            health_damage: req.health_damage,
            armor_damage: req.armor_damage,
        },
        "apply_damage",
    )
}

async fn handle_admin_invincible<S: StoragePort + 'static>(
    State(state): State<Arc<RpServerState<S>>>,
    Json(req): Json<AdminInvincibleRequest>,
) -> (StatusCode, Json<AdminCommandResponse>) {
    dispatch_admin_to_session(
        &state,
        req.session_id,
        sixm_protocol::AdminAction::SetInvincible {
            invincible: req.invincible,
        },
        "set_invincible",
    )
}

async fn handle_admin_clock<S: StoragePort + 'static>(
    State(state): State<Arc<RpServerState<S>>>,
    Json(req): Json<AdminClockRequest>,
) -> (StatusCode, Json<AdminCommandResponse>) {
    let h = req.hours.min(23);
    let m = req.minutes.min(59);
    let s = req.seconds.min(59);
    state.set_world_clock(h, m, s);
    dispatch_admin_to_session(
        &state,
        req.session_id,
        sixm_protocol::AdminAction::SetClockTime {
            hours: h,
            minutes: m,
            seconds: s,
        },
        "set_clock_time",
    )
}

#[derive(Debug, Deserialize)]
struct AdminWeatherRequest {
    weather: String,
}

async fn handle_admin_weather<S: StoragePort + 'static>(
    State(state): State<Arc<RpServerState<S>>>,
    Json(req): Json<AdminWeatherRequest>,
) -> (StatusCode, Json<serde_json::Value>) {
    let env = state.set_world_weather(req.weather);
    (
        StatusCode::OK,
        Json(serde_json::json!({
            "ok": true,
            "world_environment": env,
        })),
    )
}

async fn handle_admin_wanted<S: StoragePort + 'static>(
    State(state): State<Arc<RpServerState<S>>>,
    Json(req): Json<AdminWantedRequest>,
) -> (StatusCode, Json<AdminCommandResponse>) {
    if let Some(disabled) = req.disabled {
        return dispatch_admin_to_session(
            &state,
            req.session_id,
            sixm_protocol::AdminAction::SetWantedDisabled { disabled },
            "set_wanted_disabled",
        );
    }
    if let Some(max_level) = req.max_level {
        return dispatch_admin_to_session(
            &state,
            req.session_id,
            sixm_protocol::AdminAction::SetMaxWantedLevel { max_level },
            "set_max_wanted_level",
        );
    }
    let _ = req.clear;
    dispatch_admin_to_session(
        &state,
        req.session_id,
        sixm_protocol::AdminAction::ClearWantedLevel,
        "clear_wanted_level",
    )
}

async fn handle_admin_weapon<S: StoragePort + 'static>(
    State(state): State<Arc<RpServerState<S>>>,
    Json(req): Json<AdminWeaponRequest>,
) -> (StatusCode, Json<AdminCommandResponse>) {
    dispatch_admin_to_session(
        &state,
        req.session_id,
        sixm_protocol::AdminAction::SetCurrentWeapon {
            weapon_hash: req.weapon_hash,
            equip_now: req.equip_now,
        },
        "set_current_weapon",
    )
}

async fn handle_admin_action<S: StoragePort + 'static>(
    State(state): State<Arc<RpServerState<S>>>,
    Json(req): Json<AdminActionRequest>,
) -> (StatusCode, Json<AdminCommandResponse>) {
    let act = match req.action.trim().to_ascii_lowercase().as_str() {
        "jump" => sixm_protocol::AdminAction::TaskJump,
        "clear_tasks" => sixm_protocol::AdminAction::ClearTasks,
        "freeze" => sixm_protocol::AdminAction::FreezePosition { frozen: true },
        "unfreeze" => sixm_protocol::AdminAction::FreezePosition { frozen: false },
        "velocity" => sixm_protocol::AdminAction::SetVelocity {
            velocity: req.velocity.unwrap_or_default(),
        },
        other => {
            return (
                StatusCode::BAD_REQUEST,
                Json(AdminCommandResponse {
                    ok: false,
                    target_session_id: req.session_id,
                    action: other.into(),
                    message: "unsupported action (expected jump|clear_tasks|freeze|unfreeze|velocity)".into(),
                }),
            );
        }
    };
    dispatch_admin_to_session(&state, req.session_id, act, &req.action)
}

async fn handle_admin_money<S: StoragePort + 'static>(
    State(state): State<Arc<RpServerState<S>>>,
    Json(req): Json<AdminMoneyRequest>,
) -> (StatusCode, Json<AdminCommandResponse>) {
    let target = {
        let sessions = state.sessions.read().unwrap();
        if let Some(cid) = req.character_id {
            sessions
                .values()
                .find(|s| s.character_id == Some(cid))
                .map(|s| (s.session_id, cid, s.tx.clone()))
        } else if let Some(ref name) = req.display_name {
            let q = name.to_ascii_lowercase();
            sessions
                .values()
                .find(|s| {
                    s.character_id.is_some()
                        && s.display_name
                            .as_deref()
                            .map(|n| n.to_ascii_lowercase().contains(&q))
                            .unwrap_or(false)
                })
                .map(|s| (s.session_id, s.character_id.unwrap(), s.tx.clone()))
        } else {
            sessions
                .values()
                .find(|s| s.character_id.is_some())
                .map(|s| (s.session_id, s.character_id.unwrap(), s.tx.clone()))
        }
    };
    let Some((sid, cid, tx)) = target else {
        return (
            StatusCode::NOT_FOUND,
            Json(AdminCommandResponse {
                ok: false,
                target_session_id: None,
                action: "adjust_money".into(),
                message: "no active character found".into(),
            }),
        );
    };
    if req.cash_delta != 0 {
        let res = if req.cash_delta > 0 {
            state
                .domain
                .grant_currency(cid, req.cash_delta, CurrencyKind::Cash, "admin_money")
        } else {
            state
                .domain
                .debit_currency(cid, -req.cash_delta, CurrencyKind::Cash, "admin_money")
        };
        if let Err(e) = res {
            return (
                StatusCode::BAD_REQUEST,
                Json(AdminCommandResponse {
                    ok: false,
                    target_session_id: Some(sid),
                    action: "adjust_money".into(),
                    message: e.to_string(),
                }),
            );
        }
    }
    if req.bank_delta != 0 {
        let res = if req.bank_delta > 0 {
            state
                .domain
                .grant_currency(cid, req.bank_delta, CurrencyKind::Bank, "admin_money")
        } else {
            state
                .domain
                .debit_currency(cid, -req.bank_delta, CurrencyKind::Bank, "admin_money")
        };
        if let Err(e) = res {
            return (
                StatusCode::BAD_REQUEST,
                Json(AdminCommandResponse {
                    ok: false,
                    target_session_id: Some(sid),
                    action: "adjust_money".into(),
                    message: e.to_string(),
                }),
            );
        }
    }
    if let Ok(updated) = state.domain.get_character(cid) {
        // P1.4 / CON-8: Notify AntiCheatWorker of authorized cash/bank balance change
        state.emit_anticheat(AntiCheatSignal::AuthorizedGrant {
            session_id: sid,
            grant: AuthorizedGrant::CashBalanceSet {
                new_cash: updated.cash,
                new_bank: updated.bank,
                sync_grace_ms: 10_000,
            },
            issued_at_ms: Utc::now().timestamp_millis(),
        });
        let inv = state
            .domain
            .get_inventory(cid)
            .unwrap_or(rp_domain::Inventory {
                max_weight_grams: 25_000,
                items: vec![],
            });
        let _ = tx.send(ServerMessage::CharacterUpdated {
            character: updated.to_dto(),
            inventory: inv.to_dto(),
        });
        // Also push signed PED::SET_PED_MONEY to the live game adapter so in-game HUD cash updates!
        let _ = dispatch_admin_to_session(
            &state,
            Some(sid),
            sixm_protocol::AdminAction::SetCash {
                amount: updated.cash.clamp(0, i32::MAX as i64) as i32,
            },
            "set_cash",
        );
    }
    (
        StatusCode::OK,
        Json(AdminCommandResponse {
            ok: true,
            target_session_id: Some(sid),
            action: "adjust_money".into(),
            message: format!(
                "adjusted cash_delta={} bank_delta={}",
                req.cash_delta, req.bank_delta
            ),
        }),
    )
}

async fn handle_admin_catalog() -> Json<Vec<AdminEndpointDoc>> {
    Json(vec![
        AdminEndpointDoc {
            method: "POST",
            path: "/api/admin/teleport",
            description: "Teleport player/NPC to (x, y, z, heading) with optional wait_for_idle gating",
            triggers_callbacks: &["on_fly", "on_idle"],
        },
        AdminEndpointDoc {
            method: "POST",
            path: "/api/admin/health",
            description: "Set entity health via ENTITY::SET_ENTITY_HEALTH",
            triggers_callbacks: &["on_take_hit", "on_take_damage", "on_die", "on_respawn"],
        },
        AdminEndpointDoc {
            method: "POST",
            path: "/api/admin/damage",
            description: "Apply health/armor damage via PED::APPLY_DAMAGE_TO_PED",
            triggers_callbacks: &["on_take_hit", "on_take_damage", "on_die"],
        },
        AdminEndpointDoc {
            method: "POST",
            path: "/api/admin/invincible",
            description: "Toggle player & ped invincibility",
            triggers_callbacks: &[],
        },
        AdminEndpointDoc {
            method: "POST",
            path: "/api/admin/clock",
            description: "Set in-game world clock (hours, minutes, seconds) via CLOCK::SET_CLOCK_TIME",
            triggers_callbacks: &[],
        },
        AdminEndpointDoc {
            method: "POST",
            path: "/api/admin/wanted",
            description: "Clear, disable, or cap player wanted level",
            triggers_callbacks: &["on_wanted_level_change"],
        },
        AdminEndpointDoc {
            method: "POST",
            path: "/api/admin/weapon",
            description: "Equip weapon hash via WEAPON::SET_CURRENT_PED_WEAPON",
            triggers_callbacks: &["on_weapon_change"],
        },
        AdminEndpointDoc {
            method: "POST",
            path: "/api/admin/action",
            description: "Execute ped action: jump | clear_tasks | freeze | unfreeze | velocity",
            triggers_callbacks: &["on_jump", "on_fly", "on_idle"],
        },
        AdminEndpointDoc {
            method: "POST",
            path: "/api/admin/money",
            description: "Adjust authoritative RP character cash/bank balance",
            triggers_callbacks: &[],
        },
    ])
}

async fn handle_world<S: StoragePort + 'static>(
    State(state): State<Arc<RpServerState<S>>>,
) -> Json<WorldDataResponse> {
    let sessions = state.sessions.read().unwrap();
    let world_clock = sessions
        .values()
        .find_map(|s| s.telemetry.as_ref().map(|t| t.world_clock));
    Json(WorldDataResponse {
        server_name: state.config.server_name.clone(),
        tick_count: state.tick_counter.load(Ordering::Relaxed),
        tick_rate_hz: state.config.tick_rate_hz,
        ambient_sync_mode: state.config.ambient_sync_mode,
        connected_sessions: sessions.len(),
        world_clock,
        default_spawn: state.config.default_spawn,
        default_spawn_heading: state.config.default_spawn_heading,
    })
}

async fn handle_player<S: StoragePort + 'static>(
    State(state): State<Arc<RpServerState<S>>>,
    Query(q): Query<PlayerQuery>,
) -> Result<Json<PlayerDataResponse>, StatusCode> {
    let sessions = state.sessions.read().unwrap();
    let target = if let Some(sid) = q.session_id {
        sessions.get(&sid)
    } else {
        sessions
            .values()
            .find(|s| {
                !s.display_name
                    .as_deref()
                    .map(|n| n.to_ascii_lowercase().contains("bot"))
                    .unwrap_or(false)
            })
            .or_else(|| sessions.values().next())
    };
    let Some(s) = target else {
        return Err(StatusCode::NOT_FOUND);
    };
    Ok(Json(PlayerDataResponse {
        session_id: s.session_id,
        character_id: s.character_id,
        display_name: s.display_name.clone(),
        transform: s.transform,
        health: s.health,
        armor: s.armor,
        telemetry: s.telemetry.clone(),
    }))
}

async fn handle_entities<S: StoragePort + 'static>(
    State(state): State<Arc<RpServerState<S>>>,
) -> Json<Vec<PlayerDataResponse>> {
    let sessions = state.sessions.read().unwrap();
    let list = sessions
        .values()
        .map(|s| PlayerDataResponse {
            session_id: s.session_id,
            character_id: s.character_id,
            display_name: s.display_name.clone(),
            transform: s.transform,
            health: s.health,
            armor: s.armor,
            telemetry: s.telemetry.clone(),
        })
        .collect();
    Json(list)
}

async fn handle_events_catalog() -> Json<EventCatalogResponse> {
    let kinds: Vec<&'static str> = GameEventKind::ALL.iter().map(|k| k.as_str()).collect();
    Json(EventCatalogResponse {
        total_kinds: kinds.len(),
        kinds,
    })
}

async fn handle_events<S: StoragePort + 'static>(
    State(state): State<Arc<RpServerState<S>>>,
    Query(q): Query<EventsQuery>,
) -> Json<EventsSnapshotResponse> {
    let mut snap = state.events.snapshot();
    if let Some(ref kind_filter) = q.kind {
        let needle = kind_filter.trim().to_ascii_lowercase();
        snap.recent
            .retain(|ev| ev.event_name().to_ascii_lowercase() == needle);
    }
    if let Some(limit) = q.limit {
        if snap.recent.len() > limit {
            let start = snap.recent.len() - limit;
            snap.recent = snap.recent.split_off(start);
        }
    }
    Json(snap)
}

#[derive(Debug, Deserialize)]
struct CatalogQuery {
    class: Option<String>,
    make: Option<String>,
    category: Option<String>,
    slot: Option<String>,
    body_type: Option<String>,
    #[serde(rename = "type")]
    kind: Option<String>,
    q: Option<String>,
    limit: Option<usize>,
}

#[derive(Debug, Deserialize)]
struct PlayerAssetsQuery {
    player: Option<String>,
}

#[derive(Debug, Deserialize)]
struct AdminSpawnVehicleRequest {
    #[serde(default)]
    session_id: Option<Uuid>,
    model: String,
    #[serde(default)]
    x: Option<f32>,
    #[serde(default)]
    y: Option<f32>,
    #[serde(default)]
    z: Option<f32>,
    #[serde(default)]
    heading: Option<f32>,
    #[serde(default)]
    mod_kit: Option<i32>,
    #[serde(default)]
    mod_hashes: Vec<String>,
    #[serde(default)]
    primary_colour: Option<i32>,
    #[serde(default)]
    secondary_colour: Option<i32>,
    #[serde(default)]
    livery: Option<i32>,
    #[serde(default = "default_true_flag")]
    delete_previous: bool,
    #[serde(default)]
    force_probe: bool,
    #[serde(default)]
    probe_id: Option<String>,
}

#[derive(Debug, Deserialize)]
struct AdminDeleteVehicleRequest {
    #[serde(default)]
    session_id: Option<Uuid>,
}

#[derive(Debug, Deserialize)]
struct AdminGiveWeaponRequest {
    #[serde(default)]
    session_id: Option<Uuid>,
    weapon: String,
    #[serde(default = "default_ammo_val")]
    ammo: i32,
    #[serde(default)]
    attachment_hashes: Vec<String>,
    #[serde(default = "default_true_flag")]
    equip_now: bool,
    #[serde(default)]
    force_probe: bool,
    #[serde(default)]
    probe_id: Option<String>,
}

#[derive(Debug, Deserialize)]
struct AdminEquipApparelRequest {
    #[serde(default)]
    session_id: Option<Uuid>,
    item_hashes: Vec<String>,
    #[serde(default)]
    body_type: Option<String>,
    #[serde(default)]
    force_probe: bool,
    #[serde(default)]
    probe_id: Option<String>,
}

#[derive(Debug, Deserialize)]
struct AdminAssignAssetRequest {
    #[serde(default = "default_player_key")]
    player: String,
    id: String,
}

#[derive(Debug, Deserialize)]
struct AdminAssignVehicleRequest {
    #[serde(default = "default_player_key")]
    player: String,
    model: String,
    #[serde(default)]
    mod_hashes: Vec<String>,
    #[serde(default)]
    primary_colour: Option<i32>,
    #[serde(default)]
    secondary_colour: Option<i32>,
    #[serde(default)]
    livery: Option<i32>,
}

fn default_true_flag() -> bool {
    true
}

fn default_ammo_val() -> i32 {
    120
}

fn default_player_key() -> String {
    "local_player".into()
}

fn parse_hash_list(raw: &[String]) -> Result<Vec<u32>, String> {
    let mut out = Vec::with_capacity(raw.len());
    for s in raw {
        let h = parse_hex_u32(s).ok_or_else(|| format!("invalid hex hash: {s}"))?;
        out.push(h);
    }
    Ok(out)
}

async fn handle_catalog_vehicles<S: StoragePort + 'static>(
    State(state): State<Arc<RpServerState<S>>>,
    Query(q): Query<CatalogQuery>,
) -> Json<serde_json::Value> {
    Json(state.catalog.list_vehicles(
        q.class.as_deref(),
        q.make.as_deref(),
        q.q.as_deref(),
        q.limit.unwrap_or(50).min(500),
    ))
}

async fn handle_catalog_vehicle_tuning<S: StoragePort + 'static>(
    State(state): State<Arc<RpServerState<S>>>,
    AxumPath(model): AxumPath<String>,
) -> impl IntoResponse {
    match state.catalog.get_vehicle_tuning(&model) {
        Some(v) => (StatusCode::OK, Json(v)),
        None => (
            StatusCode::NOT_FOUND,
            Json(serde_json::json!({ "ok": false, "error": format!("vehicle not found: {model}") })),
        ),
    }
}

async fn handle_catalog_weapons<S: StoragePort + 'static>(
    State(state): State<Arc<RpServerState<S>>>,
    Query(q): Query<CatalogQuery>,
) -> Json<serde_json::Value> {
    Json(state.catalog.list_weapons(
        q.category.as_deref(),
        q.q.as_deref(),
        q.limit.unwrap_or(100).min(500),
    ))
}

async fn handle_catalog_weapon_mods<S: StoragePort + 'static>(
    State(state): State<Arc<RpServerState<S>>>,
    AxumPath(weapon): AxumPath<String>,
) -> impl IntoResponse {
    match state.catalog.get_weapon_mods(&weapon) {
        Some(v) => (StatusCode::OK, Json(v)),
        None => (
            StatusCode::NOT_FOUND,
            Json(serde_json::json!({ "ok": false, "error": format!("weapon not found: {weapon}") })),
        ),
    }
}

async fn handle_catalog_apparel<S: StoragePort + 'static>(
    State(state): State<Arc<RpServerState<S>>>,
    Query(q): Query<CatalogQuery>,
) -> Json<serde_json::Value> {
    Json(state.catalog.list_apparel(
        q.slot.as_deref(),
        q.body_type.as_deref(),
        q.q.as_deref(),
        q.limit.unwrap_or(50).min(500),
    ))
}

async fn handle_catalog_businesses<S: StoragePort + 'static>(
    State(state): State<Arc<RpServerState<S>>>,
    Query(q): Query<CatalogQuery>,
) -> Json<serde_json::Value> {
    Json(state.catalog.list_businesses(
        q.kind.as_deref(),
        q.q.as_deref(),
        q.limit.unwrap_or(100).min(500),
    ))
}

async fn handle_catalog_properties<S: StoragePort + 'static>(
    State(state): State<Arc<RpServerState<S>>>,
) -> Json<serde_json::Value> {
    Json(state.catalog.list_properties())
}

async fn handle_catalog_missions<S: StoragePort + 'static>(
    State(state): State<Arc<RpServerState<S>>>,
) -> Json<serde_json::Value> {
    Json(state.catalog.list_missions())
}

async fn handle_player_assets<S: StoragePort + 'static>(
    State(state): State<Arc<RpServerState<S>>>,
    Query(q): Query<PlayerAssetsQuery>,
) -> Json<crate::catalog::PlayerOwnedAssets> {
    let key = q.player.unwrap_or_else(default_player_key);
    Json(state.catalog.player_assets(&key))
}

async fn handle_admin_spawn_vehicle<S: StoragePort + 'static>(
    State(state): State<Arc<RpServerState<S>>>,
    Json(req): Json<AdminSpawnVehicleRequest>,
) -> (StatusCode, Json<AdminCommandResponse>) {
    let mods = match parse_hash_list(&req.mod_hashes) {
        Ok(m) => m,
        Err(e) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(AdminCommandResponse {
                    ok: false,
                    target_session_id: None,
                    action: "spawn_vehicle".into(),
                    message: e,
                }),
            );
        }
    };
    let category_sentinel: Option<(&str, u32)> = match req.model.trim().to_ascii_lowercase().as_str()
    {
        "category:car" | "car" => Some(("category:car", 0xFFFF_0001)),
        "category:bike" | "bike" | "motorcycle" => Some(("category:bike", 0xFFFF_0002)),
        "category:bicycle" | "bicycle" => Some(("category:bicycle", 0xFFFF_0003)),
        "category:quadbike" | "quadbike" | "atv" => Some(("category:quadbike", 0xFFFF_0004)),
        "category:boat" | "boat" => Some(("category:boat", 0xFFFF_0005)),
        "category:heli" | "heli" | "helicopter" => Some(("category:heli", 0xFFFF_0006)),
        "category:plane" | "plane" | "airplane" => Some(("category:plane", 0xFFFF_0007)),
        "category:bus" | "bus" => Some(("category:bus", 0xFFFF_0008)),
        _ => None,
    };
    let (matched_key, model_hash) = if let Some((k, h)) = category_sentinel {
        (k.to_string(), h)
    } else {
        match state
            .catalog
            .validate_vehicle_spawn(&req.model, &mods, req.force_probe)
        {
            Ok(v) => v,
            Err(e) => {
                return (
                    StatusCode::BAD_REQUEST,
                    Json(AdminCommandResponse {
                        ok: false,
                        target_session_id: None,
                        action: "spawn_vehicle".into(),
                        message: e,
                    }),
                );
            }
        }
    };

    // Default spawn position: 4.5m in front of target player if x/y/z omitted
    let (pos, heading) = if let (Some(x), Some(y), Some(z)) = (req.x, req.y, req.z) {
        (sixm_protocol::Vec3 { x, y, z }, req.heading.unwrap_or(0.0))
    } else {
        let sessions = state.sessions.read().unwrap();
        let tf = sessions
            .values()
            .next()
            .map(|s| s.transform)
            .unwrap_or_default();
        let rad = tf.heading.to_radians();
        (
            sixm_protocol::Vec3 {
                x: tf.position.x - rad.sin() * 4.5,
                y: tf.position.y + rad.cos() * 4.5,
                z: tf.position.z + 0.5,
            },
            req.heading.unwrap_or(tf.heading),
        )
    };

    dispatch_admin_to_session(
        &state,
        req.session_id,
        sixm_protocol::AdminAction::SpawnVehicle {
            model_hash,
            position: pos,
            heading,
            mod_kit: req.mod_kit,
            mod_hashes: mods,
            primary_colour: req.primary_colour,
            secondary_colour: req.secondary_colour,
            livery: req.livery,
            delete_previous: req.delete_previous,
            probe_id: req.probe_id,
        },
        &format!("spawn_vehicle:{matched_key}"),
    )
}

#[derive(Debug, Deserialize)]
struct AdminSpawnPedRequest {
    #[serde(default)]
    session_id: Option<Uuid>,
    /// Ped model hash hex (e.g. "0x1580ce30") â€” defaults to verified GTA VI male NPC `0x1580ce30`.
    #[serde(default)]
    model_hash: Option<String>,
    /// Optional GTA VI animal species name (e.g. "alligator", "dog", "boar", "deer", "flamingo", "bear", "panther", "iguana", "raccoon", "shark", "horse").
    #[serde(default)]
    species: Option<String>,
    #[serde(default)]
    position: Option<Vec3>,
    #[serde(default)]
    offset_forward: Option<f32>,
    #[serde(default)]
    heading: Option<f32>,
    #[serde(default)]
    weapon_hash: Option<String>,
    #[serde(default)]
    probe_id: Option<String>,
}

fn resolve_animal_species_hash(species: &str) -> Option<u32> {
    match species.trim().to_ascii_lowercase().as_str() {
        "alligator" | "gator" => Some(0x9dc8_7641),
        "dog" | "boxer" => Some(0xb2b0_77ee),
        "boar" | "pig" => Some(0xe507_f4e3),
        "deer" => Some(0xaf3d_12e5),
        "flamingo" => Some(0xf5cc_e119),
        "bear" => Some(0xadea_ea52),
        "panther" | "cougar" => Some(0x584b_47da),
        "iguana" => Some(0xb02d_e3cc),
        "raccoon" => Some(0x6b2c_9adb),
        "shark" => Some(0x4817_da06),
        "horse" => Some(0xa8d7_dfa2),
        "chicken" => Some(0xebe3_4dd9),
        "frog" => Some(0xc2d5_b90a),
        _ => parse_hex_u32(species),
    }
}

async fn handle_admin_spawn_ped<S: StoragePort + 'static>(
    State(state): State<Arc<RpServerState<S>>>,
    Json(req): Json<AdminSpawnPedRequest>,
) -> (StatusCode, Json<AdminCommandResponse>) {
    let model_hash = req
        .species
        .as_deref()
        .and_then(resolve_animal_species_hash)
        .or_else(|| req.model_hash.as_deref().and_then(parse_hex_u32))
        .unwrap_or(0x1580_CE30);
    let weapon_hash = req.weapon_hash.as_deref().and_then(parse_hex_u32);
    let (pos, hdg) = if let Some(p) = req.position {
        (p, req.heading.unwrap_or(0.0))
    } else {
        let base = {
            let sessions = state.sessions.read().unwrap();
            req.session_id
                .and_then(|sid| sessions.get(&sid))
                .or_else(|| sessions.values().find(|s| s.telemetry.is_some()))
                .or_else(|| sessions.values().next())
                .map(|s| (s.transform.position, s.transform.heading))
                .unwrap_or((state.config.default_spawn, state.config.default_spawn_heading))
        };
        let dist = req.offset_forward.unwrap_or(4.0);
        let rad = base.1.to_radians();
        (
            Vec3 {
                x: base.0.x - rad.sin() * dist,
                y: base.0.y + rad.cos() * dist,
                z: base.0.z,
            },
            req.heading.unwrap_or(base.1),
        )
    };
    dispatch_admin_to_session(
        &state,
        req.session_id,
        sixm_protocol::AdminAction::SpawnPed {
            model_hash,
            position: pos,
            heading: hdg,
            weapon_hash,
            probe_id: req.probe_id,
        },
        "spawn_ped",
    )
}

#[derive(Debug, Deserialize)]
struct AdminSpawnGroundWeaponRequest {
    #[serde(default)]
    session_id: Option<Uuid>,
    /// Weapon spec hash hex or shorthand ("ak47", "carbine", "shotgun", "rpg", "mg", "bat", "crowbar", "knife", "speargun", "grenade_launcher").
    weapon: String,
    #[serde(default)]
    x: Option<f32>,
    #[serde(default)]
    y: Option<f32>,
    #[serde(default)]
    z: Option<f32>,
    #[serde(default)]
    offset_forward: Option<f32>,
    #[serde(default)]
    probe_id: Option<String>,
}

fn resolve_ground_weapon_hash(w: &str) -> Option<u32> {
    match w.trim().to_ascii_lowercase().as_str() {
        "ak47" | "rifle" | "assault" => Some(0x5dd5_e66d),
        "carbine" => Some(0x298d_4e30),
        "battle_rifle" => Some(0xd20c_3144),
        "bullpup" => Some(0x1cdd_313e),
        "shotgun" | "pump" => Some(0xf238_661c),
        "rpg" | "launcher" => Some(0x1fef_3cbd),
        "homing" => Some(0x5ddf_8e20),
        "mg" | "combatmg" => Some(0xd188_2243),
        "gpmg" => Some(0xf2fb_85f4),
        "gl" | "grenade_launcher" => Some(0x9a60_5b86),
        "speargun" => Some(0x9c77_67fe),
        "bat" => Some(0x29e4_8687),
        "metal_bat" => Some(0xa856_495a),
        "baton" => Some(0x3043_58ed),
        "crowbar" => Some(0xd39b_acd9),
        "knife" => Some(0x6b99_2eee),
        _ => parse_hex_u32(w),
    }
}

async fn handle_admin_spawn_ground_weapon<S: StoragePort + 'static>(
    State(state): State<Arc<RpServerState<S>>>,
    Json(req): Json<AdminSpawnGroundWeaponRequest>,
) -> (StatusCode, Json<AdminCommandResponse>) {
    let Some(weapon_hash) = resolve_ground_weapon_hash(&req.weapon) else {
        return (
            StatusCode::BAD_REQUEST,
            Json(AdminCommandResponse {
                ok: false,
                target_session_id: None,
                action: "spawn_ground_weapon".into(),
                message: format!("unknown weapon spec or hex hash: {}", req.weapon),
            }),
        );
    };
    let pos = if let (Some(x), Some(y), Some(z)) = (req.x, req.y, req.z) {
        Vec3 { x, y, z }
    } else {
        let base = {
            let sessions = state.sessions.read().unwrap();
            req.session_id
                .and_then(|sid| sessions.get(&sid))
                .or_else(|| sessions.values().find(|s| s.telemetry.is_some()))
                .or_else(|| sessions.values().next())
                .map(|s| (s.transform.position, s.transform.heading))
                .unwrap_or((state.config.default_spawn, state.config.default_spawn_heading))
        };
        let dist = req.offset_forward.unwrap_or(2.5);
        Vec3 {
            x: base.0.x - base.1.sin() * dist,
            y: base.0.y + base.1.cos() * dist,
            z: base.0.z + 0.15,
        }
    };
    dispatch_admin_to_session(
        &state,
        req.session_id,
        sixm_protocol::AdminAction::SpawnGroundWeapon {
            weapon_hash,
            position: pos,
            rotation: Vec3 { x: 0.0, y: 0.0, z: 0.0 },
            probe_id: req.probe_id,
        },
        &format!("spawn_ground_weapon:{}", req.weapon),
    )
}

#[derive(Debug, Deserialize)]
struct AdminSpawnObjectRequest {
    #[serde(default)]
    session_id: Option<Uuid>,
    /// 64-bit/32-bit hex model/item hash or preset kit item ("crowbar", "parachute", "beer", "soda", "coffee", "scanner").
    model: String,
    #[serde(default)]
    x: Option<f32>,
    #[serde(default)]
    y: Option<f32>,
    #[serde(default)]
    z: Option<f32>,
    #[serde(default = "default_true_flag")]
    dynamic: bool,
    #[serde(default)]
    is_kit_item: bool,
    #[serde(default)]
    probe_id: Option<String>,
}

fn parse_hex_u64(s: &str) -> Option<u64> {
    let t = s.trim();
    let hex = t.strip_prefix("0x").or_else(|| t.strip_prefix("0X")).unwrap_or(t);
    u64::from_str_radix(hex, 16).ok()
}

async fn handle_admin_spawn_object<S: StoragePort + 'static>(
    State(state): State<Arc<RpServerState<S>>>,
    Json(req): Json<AdminSpawnObjectRequest>,
) -> (StatusCode, Json<AdminCommandResponse>) {
    let (model_hash, is_kit) = match req.model.trim().to_ascii_lowercase().as_str() {
        "crowbar" | "prybar" => (0x7f0a_f9fe_u64, true),
        "parachute" => (0x0287_4ce7_u64, true),
        "scanner" | "police_scanner" => (0xcbbc_1170_u64, true),
        "screwdriver" => (0xc7b2_d735_u64, true),
        "key_cloner" => (0x8071_8941_u64, true),
        "slim_jim" => (0xb1a3_c751_u64, true),
        "cutoff_tool" => (0x4585_125a_u64, true),
        "snap_gun" => (0xee91_6660_u64, true),
        "beer" | "patriot_beer" => (0x367d_e062_u64, true),
        "coffee" => (0xeb2f_2d22_u64, true),
        "soda" | "ecola" => (0x74d9_7430_u64, true),
        "energy_drink" | "sprunk" => (0xf114_1769_u64, true),
        "protein_shake" => (0x559c_7b9f_u64, true),
        // Live CModelInfo dynamic prop sentinels (resolved against live IS_MODEL_VALID non-ped/non-vehicle props)
        "prop" | "dynamic_prop" => (0xFFFF_0100_u64, false),
        "ball" | "basketball" => (0xFFFF_0101_u64, false),
        "crate" => (0xFFFF_0102_u64, false),
        "barrel" => (0xFFFF_0103_u64, false),
        _ => match parse_hex_u64(&req.model) {
            Some(h) => (h, req.is_kit_item),
            None => {
                return (
                    StatusCode::BAD_REQUEST,
                    Json(AdminCommandResponse {
                        ok: false,
                        target_session_id: None,
                        action: "spawn_object".into(),
                        message: format!("unknown object/kit preset or hex hash: {}", req.model),
                    }),
                );
            }
        },
    };
    let pos = if let (Some(x), Some(y), Some(z)) = (req.x, req.y, req.z) {
        Vec3 { x, y, z }
    } else {
        let base = {
            let sessions = state.sessions.read().unwrap();
            req.session_id
                .and_then(|sid| sessions.get(&sid))
                .or_else(|| sessions.values().find(|s| s.telemetry.is_some()))
                .or_else(|| sessions.values().next())
                .map(|s| (s.transform.position, s.transform.heading))
                .unwrap_or((state.config.default_spawn, state.config.default_spawn_heading))
        };
        Vec3 {
            x: base.0.x - base.1.sin() * 2.5,
            y: base.0.y + base.1.cos() * 2.5,
            z: base.0.z + 0.3,
        }
    };
    dispatch_admin_to_session(
        &state,
        req.session_id,
        sixm_protocol::AdminAction::SpawnWorldObject {
            model_hash,
            position: pos,
            dynamic: req.dynamic,
            is_kit_item: is_kit,
            probe_id: req.probe_id,
        },
        &format!("spawn_object:{}", req.model),
    )
}

#[derive(Debug, Deserialize)]
struct AdminSpawnPickupRequest {
    #[serde(default)]
    session_id: Option<Uuid>,
    /// Pickup hash hex or shorthand ("health", "ammo_rifle", "ammo_pistol", "ammo_shotgun", "ammo_smg", "ammo_sniper", "ammo_mg", "generic").
    pickup: String,
    #[serde(default)]
    x: Option<f32>,
    #[serde(default)]
    y: Option<f32>,
    #[serde(default)]
    z: Option<f32>,
    #[serde(default = "default_ammo_val")]
    amount: i32,
    #[serde(default)]
    probe_id: Option<String>,
}

async fn handle_admin_spawn_pickup<S: StoragePort + 'static>(
    State(state): State<Arc<RpServerState<S>>>,
    Json(req): Json<AdminSpawnPickupRequest>,
) -> (StatusCode, Json<AdminCommandResponse>) {
    let pickup_hash = match req.pickup.trim().to_ascii_lowercase().as_str() {
        "health" | "medkit" => Some(0x8f70_7c18),
        "ammo_rifle" => Some(0xe4bd_2fc6),
        "ammo_pistol" => Some(0x2079_6a82),
        "ammo_shotgun" => Some(0x77f3_f2dd),
        "ammo_smg" => Some(0x116f_c4e6),
        "ammo_sniper" => Some(0xc02c_f125),
        "ammo_mg" => Some(0xde58_e0b3),
        "money" | "cash" => Some(0xfe18_f3af),
        "grenade" => Some(0x5e06_83a1),
        "molotov" => Some(0x2dd3_0479),
        "generic" => Some(0x4c61_8288),
        _ => parse_hex_u32(&req.pickup),
    };
    let Some(pickup_hash) = pickup_hash else {
        return (
            StatusCode::BAD_REQUEST,
            Json(AdminCommandResponse {
                ok: false,
                target_session_id: None,
                action: "spawn_pickup".into(),
                message: format!("unknown pickup type or hex hash: {}", req.pickup),
            }),
        );
    };
    let pos = if let (Some(x), Some(y), Some(z)) = (req.x, req.y, req.z) {
        Vec3 { x, y, z }
    } else {
        let base = {
            let sessions = state.sessions.read().unwrap();
            req.session_id
                .and_then(|sid| sessions.get(&sid))
                .or_else(|| sessions.values().find(|s| s.telemetry.is_some()))
                .or_else(|| sessions.values().next())
                .map(|s| (s.transform.position, s.transform.heading))
                .unwrap_or((state.config.default_spawn, state.config.default_spawn_heading))
        };
        Vec3 {
            x: base.0.x - base.1.sin() * 2.5,
            y: base.0.y + base.1.cos() * 2.5,
            z: base.0.z + 0.3,
        }
    };
    dispatch_admin_to_session(
        &state,
        req.session_id,
        sixm_protocol::AdminAction::SpawnPickup {
            pickup_hash,
            position: pos,
            amount: req.amount,
            probe_id: req.probe_id,
        },
        &format!("spawn_pickup:{}", req.pickup),
    )
}

#[derive(Debug, Deserialize)]
struct AdminCharacterStatsRequest {
    #[serde(default)]
    session_id: Option<Uuid>,
    #[serde(default)]
    character: Option<String>,
    #[serde(default)]
    max_health: Option<i32>,
    #[serde(default)]
    armour: Option<f32>,
    #[serde(default)]
    stamina_delta: Option<f32>,
    #[serde(default)]
    temperament: Option<f32>,
    #[serde(default)]
    probe_id: Option<String>,
}

async fn handle_admin_character_stats<S: StoragePort + 'static>(
    State(state): State<Arc<RpServerState<S>>>,
    Json(req): Json<AdminCharacterStatsRequest>,
) -> (StatusCode, Json<AdminCommandResponse>) {
    let character_hash = match req
        .character
        .as_deref()
        .unwrap_or("jason")
        .trim()
        .to_ascii_lowercase()
        .as_str()
    {
        "jason" | "jason_duval" => 0x1580_CE30,
        "lucia" | "lucia_caminos" => 0x0B02_9D4D,
        other => parse_hex_u32(other).unwrap_or(0x1580_CE30),
    };
    dispatch_admin_to_session(
        &state,
        req.session_id,
        sixm_protocol::AdminAction::SetCharacterStats {
            max_health: req.max_health,
            armour: req.armour,
            stamina_delta: req.stamina_delta,
            temperament: req.temperament,
            character_hash,
            probe_id: req.probe_id,
        },
        "character_stats",
    )
}

#[derive(Debug, Deserialize)]
struct AdminRelationshipRequest {
    #[serde(default)]
    session_id: Option<Uuid>,
    /// Protagonist Jason<->Lucia relationship level (e.g. 0..100).
    #[serde(default)]
    level: Option<i32>,
    /// Protagonist relationship state enum integer.
    #[serde(default)]
    state: Option<i32>,
    /// Optional persistent character name ("lucia", "jason", "brian", "cal") or hex hash.
    #[serde(default)]
    perschar: Option<String>,
    /// Relationship score for `perschar`.
    #[serde(default)]
    perschar_score: Option<i32>,
    /// Ped relationship group value (0=Companion, 1=Respect, 2=Like, 3=Neutral, 4=Dislike, 5=Hate).
    #[serde(default)]
    group_relationship: Option<i32>,
    #[serde(default)]
    group1: Option<String>,
    #[serde(default)]
    group2: Option<String>,
    #[serde(default)]
    probe_id: Option<String>,
}

async fn handle_admin_relationship<S: StoragePort + 'static>(
    State(state): State<Arc<RpServerState<S>>>,
    Json(req): Json<AdminRelationshipRequest>,
) -> (StatusCode, Json<AdminCommandResponse>) {
    let perschar_hash = req.perschar.as_deref().and_then(|s| {
        match s.trim().to_ascii_lowercase().as_str() {
            "jason" | "jason_duval" => Some(0x1580_CE30),
            "lucia" | "lucia_caminos" => Some(0x0B02_9D4D),
            other => parse_hex_u32(other),
        }
    });
    let group1_hash = req.group1.as_deref().and_then(parse_hex_u32);
    let group2_hash = req.group2.as_deref().and_then(parse_hex_u32);
    dispatch_admin_to_session(
        &state,
        req.session_id,
        sixm_protocol::AdminAction::SetRelationship {
            level: req.level,
            state: req.state,
            perschar_hash,
            perschar_score: req.perschar_score,
            group_relationship: req.group_relationship,
            group1_hash,
            group2_hash,
            probe_id: req.probe_id,
        },
        "relationship",
    )
}

#[derive(Debug, Deserialize)]
struct AdminCreateSpawnPointRequest {
    name: String,
    #[serde(default)]
    category: Option<String>,
    #[serde(default)]
    x: Option<f32>,
    #[serde(default)]
    y: Option<f32>,
    #[serde(default)]
    z: Option<f32>,
    #[serde(default)]
    heading: Option<f32>,
    #[serde(default)]
    session_id: Option<Uuid>,
    #[serde(default)]
    created_by: Option<String>,
}

async fn handle_admin_spawn_points_list<S: StoragePort + 'static>(
    State(state): State<Arc<RpServerState<S>>>,
) -> Json<serde_json::Value> {
    let points = state.spawn_points_dto_list();
    Json(serde_json::json!({ "ok": true, "spawn_points": points }))
}

async fn handle_public_spawn_points_list<S: StoragePort + 'static>(
    State(state): State<Arc<RpServerState<S>>>,
) -> Json<serde_json::Value> {
    let points = state.spawn_points_dto_list();
    Json(serde_json::json!({ "spawn_points": points }))
}

async fn handle_admin_spawn_points_create<S: StoragePort + 'static>(
    State(state): State<Arc<RpServerState<S>>>,
    Json(req): Json<AdminCreateSpawnPointRequest>,
) -> (StatusCode, Json<serde_json::Value>) {
    let (pos, hdg) = if let (Some(x), Some(y), Some(z)) = (req.x, req.y, req.z) {
        (Vec3 { x, y, z }, req.heading.unwrap_or(0.0))
    } else {
        let sessions = state.sessions.read().unwrap();
        let target = req
            .session_id
            .and_then(|sid| sessions.get(&sid))
            .or_else(|| sessions.values().find(|s| s.telemetry.is_some()))
            .or_else(|| sessions.values().next());
        target
            .map(|s| (s.transform.position, req.heading.unwrap_or(s.transform.heading)))
            .unwrap_or((state.config.default_spawn, state.config.default_spawn_heading))
    };
    let name = req.name.trim();
    if name.is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "ok": false, "error": "spawn point name required" })),
        );
    }
    let sp = rp_domain::CustomSpawnPoint {
        id: Uuid::new_v4(),
        name: name.to_string(),
        category: req
            .category
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or("custom")
            .trim()
            .to_string(),
        x: pos.x,
        y: pos.y,
        z: pos.z,
        heading: hdg,
        created_by: req
            .created_by
            .unwrap_or_else(|| "admin-dashboard".into()),
        created_at_ms: Utc::now().timestamp_millis(),
    };
    if let Err(e) = state.domain.storage().save_spawn_point(&sp) {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(serde_json::json!({ "ok": false, "error": e.to_string() })),
        );
    }
    state.broadcast_admin_state(Some(format!("Saved spawn point '{}'", sp.name)));
    (
        StatusCode::OK,
        Json(serde_json::json!({ "ok": true, "spawn_point": sp })),
    )
}

async fn handle_admin_spawn_points_delete<S: StoragePort + 'static>(
    State(state): State<Arc<RpServerState<S>>>,
    axum::extract::Path(id): axum::extract::Path<Uuid>,
) -> (StatusCode, Json<serde_json::Value>) {
    match state.domain.storage().delete_spawn_point(id) {
        Ok(true) => {
            state.broadcast_admin_state(Some(format!("Deleted spawn point {id}")));
            (StatusCode::OK, Json(serde_json::json!({ "ok": true, "deleted_id": id })))
        }
        Ok(false) => (
            StatusCode::NOT_FOUND,
            Json(serde_json::json!({ "ok": false, "error": "spawn point not found" })),
        ),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(serde_json::json!({ "ok": false, "error": e.to_string() })),
        ),
    }
}

async fn handle_admin_accounts_list<S: StoragePort + 'static>(
    State(state): State<Arc<RpServerState<S>>>,
) -> Json<serde_json::Value> {
    let accounts = state.domain.storage().list_accounts().unwrap_or_default();
    let players = state.admin_players_snapshot();
    Json(serde_json::json!({ "ok": true, "accounts": accounts, "online_players": players }))
}

#[derive(Debug, Deserialize)]
struct AdminSetAccountRoleRequest {
    username: String,
    is_admin: bool,
}

async fn handle_admin_accounts_role<S: StoragePort + 'static>(
    State(state): State<Arc<RpServerState<S>>>,
    Json(req): Json<AdminSetAccountRoleRequest>,
) -> (StatusCode, Json<serde_json::Value>) {
    let username = req.username.trim();
    if username.is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "ok": false, "error": "username required" })),
        );
    }
    // Ensure account exists so operator can pre-grant admin before first login
    let _ = state.domain.authenticate_or_register(username);
    match state.domain.storage().set_account_admin(username, req.is_admin) {
        Ok(Some(acc)) => {
            // Live-update any active connected session for this username and push AdminStateSync
            let affected_sids: Vec<Uuid> = {
                let mut sessions = state.sessions.write().unwrap();
                let mut sids = Vec::new();
                for s in sessions.values_mut() {
                    if s.username
                        .as_deref()
                        .map(|u| u.eq_ignore_ascii_case(username))
                        .unwrap_or(false)
                    {
                        s.is_admin = req.is_admin;
                        sids.push(s.session_id);
                    }
                }
                sids
            };
            for sid in affected_sids {
                state.push_admin_state_to(
                    sid,
                    Some(if req.is_admin {
                        "Admin privileges granted".into()
                    } else {
                        "Admin privileges revoked".into()
                    }),
                );
            }
            (
                StatusCode::OK,
                Json(serde_json::json!({ "ok": true, "account": acc })),
            )
        }
        Ok(None) => (
            StatusCode::NOT_FOUND,
            Json(serde_json::json!({ "ok": false, "error": "account not found" })),
        ),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(serde_json::json!({ "ok": false, "error": e.to_string() })),
        ),
    }
}

#[derive(Debug, Deserialize)]
struct ProvisionInventoryItem {
    item_id: String,
    label: String,
    quantity: u32,
    weight_grams: u32,
}

#[derive(Debug, Deserialize)]
struct ProvisionUserContourRequest {
    username: String,
    #[serde(default)]
    global_user_id: Option<Uuid>,
    #[serde(default)]
    is_admin: bool,
    first_name: String,
    last_name: String,
    skin_name: String,
    model_hash: u32,
    #[serde(default)]
    apparel_hashes: Vec<u32>,
    spawn_label: String,
    spawn_x: f32,
    spawn_y: f32,
    spawn_z: f32,
    spawn_heading: f32,
    cash: i64,
    bank: i64,
    #[serde(default = "default_job_id")]
    job_id: String,
    #[serde(default = "default_job_grade")]
    job_grade: u16,
    #[serde(default = "default_hp")]
    health: u16,
    #[serde(default)]
    armor: u16,
    #[serde(default = "default_max_hp")]
    max_health: i32,
    #[serde(default = "default_stamina")]
    stamina: f32,
    #[serde(default)]
    temperament: f32,
    #[serde(default)]
    relationship_level: i32,
    #[serde(default)]
    relationship_state: i32,
    #[serde(default)]
    relationship_partner: String,
    #[serde(default)]
    status_note: String,
    #[serde(default)]
    inventory: Vec<ProvisionInventoryItem>,
    #[serde(default)]
    businesses: Vec<String>,
    #[serde(default)]
    properties: Vec<String>,
    #[serde(default)]
    vehicles: Vec<String>,
}

fn default_job_id() -> String { "civilian".into() }
fn default_job_grade() -> u16 { 1 }
fn default_hp() -> u16 { 100 }
fn default_max_hp() -> i32 { 200 }
fn default_stamina() -> f32 { 100.0 }

async fn handle_admin_users_provision<S: StoragePort + 'static>(
    State(state): State<Arc<RpServerState<S>>>,
    Json(req): Json<ProvisionUserContourRequest>,
) -> (StatusCode, Json<serde_json::Value>) {
    let now_ms = Utc::now().timestamp_millis();
    let acc_res = if let Some(uid) = req.global_user_id {
        state.domain.authenticate_or_register_with_id(uid, &req.username)
    } else {
        state.domain.authenticate_or_register(&req.username)
    };
    let acc = match acc_res {
        Ok(a) => a,
        Err(e) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(serde_json::json!({ "ok": false, "error": e.to_string() })),
            );
        }
    };
    let _ = state.domain.storage().set_account_admin(&acc.username, req.is_admin);

    // Find existing character or create a new one for this account
    let existing = state.domain.list_characters(acc.id).unwrap_or_default();
    let character = if let Some(c) = existing.into_iter().find(|c| {
        c.first_name.eq_ignore_ascii_case(&req.first_name)
            && c.last_name.eq_ignore_ascii_case(&req.last_name)
    }) {
        c
    } else {
        match state.domain.create_character(acc.id, &req.first_name, &req.last_name) {
            Ok(c) => c,
            Err(e) => {
                return (
                    StatusCode::BAD_REQUEST,
                    Json(serde_json::json!({ "ok": false, "error": e.to_string() })),
                );
            }
        }
    };

    // Apply isolated spawn transform, health, armor, balances, job, appearance, contour, inventory, assets & vehicles
    let tf = EntityTransform {
        position: Vec3 {
            x: req.spawn_x,
            y: req.spawn_y,
            z: req.spawn_z,
        },
        heading: req.spawn_heading,
        on_foot: true,
        ..Default::default()
    };
    let _ = state.domain.storage().update_character_transform(character.id, tf, req.health, req.armor);
    let _ = state.domain.storage().set_character_balances(character.id, req.cash, req.bank);
    let _ = state.domain.storage().update_character_job(character.id, &req.job_id, req.job_grade);

    let appearance = sixm_protocol::PlayerAppearanceState {
        model_hash: req.model_hash,
        apparel_hashes: req.apparel_hashes.clone(),
        version: 1,
    };
    let _ = state.domain.storage().save_character_appearance(character.id, &appearance);

    let contour = rp_domain::CharacterContourState {
        character_id: character.id,
        skin_name: req.skin_name.clone(),
        model_hash: req.model_hash,
        spawn_label: req.spawn_label.clone(),
        max_health: req.max_health,
        stamina: req.stamina,
        temperament: req.temperament,
        relationship_level: req.relationship_level,
        relationship_state: req.relationship_state,
        relationship_partner: req.relationship_partner.clone(),
        status_note: req.status_note.clone(),
    };
    let _ = state.domain.storage().save_character_contour(&contour);

    // Save named custom spawn point for this user contour
    let sp = rp_domain::CustomSpawnPoint {
        id: Uuid::new_v4(),
        name: req.spawn_label.clone(),
        category: "user_contour".into(),
        x: req.spawn_x,
        y: req.spawn_y,
        z: req.spawn_z,
        heading: req.spawn_heading,
        created_by: acc.username.clone(),
        created_at_ms: now_ms,
    };
    let _ = state.domain.storage().save_spawn_point(&sp);

    // Seed isolated inventory items
    for it in &req.inventory {
        let _ = state.domain.storage().upsert_inventory_item(
            character.id,
            &rp_domain::InventoryItem {
                item_id: it.item_id.clone(),
                label: it.label.clone(),
                quantity: it.quantity,
                weight_grams: it.weight_grams,
            },
        );
    }

    let player_key = acc.username.clone();
    // Seed owned businesses
    for biz_id in &req.businesses {
        if let Ok(rec) = state.catalog.assign_business(&player_key, biz_id, now_ms) {
            let _ = state.domain.storage().save_owned_asset(&PersistedOwnedAssetRow {
                player_key: player_key.clone(),
                asset_id: rec.id,
                name: rec.name,
                kind: rec.kind,
                assigned_at_ms: rec.assigned_at_ms,
            });
        }
    }
    // Seed owned properties
    for prop_id in &req.properties {
        if let Ok(rec) = state.catalog.assign_property(&player_key, prop_id, now_ms) {
            let _ = state.domain.storage().save_owned_asset(&PersistedOwnedAssetRow {
                player_key: player_key.clone(),
                asset_id: rec.id,
                name: rec.name,
                kind: rec.kind,
                assigned_at_ms: rec.assigned_at_ms,
            });
        }
    }
    // Seed assigned vehicles
    for veh_model in &req.vehicles {
        if let Ok((matched_key, model_hash)) = state.catalog.validate_vehicle_spawn(veh_model, &[], false) {
            let rec = state.catalog.assign_vehicle(
                &player_key,
                crate::catalog::OwnedVehicleRecord {
                    model: matched_key.clone(),
                    model_hash: format!("0x{model_hash:08x}"),
                    mod_hashes: vec![],
                    primary_colour: None,
                    secondary_colour: None,
                    livery: None,
                    assigned_at_ms: now_ms,
                },
            );
            let _ = state.domain.storage().save_owned_vehicle(&PersistedOwnedVehicleRow {
                player_key: player_key.clone(),
                model: rec.model,
                model_hash: rec.model_hash,
                mod_hashes_json: "[]".into(),
                primary_colour: None,
                secondary_colour: None,
                livery: None,
                assigned_at_ms: rec.assigned_at_ms,
            });
        }
    }

    (
        StatusCode::OK,
        Json(serde_json::json!({
            "ok": true,
            "account_id": acc.id,
            "username": acc.username,
            "is_admin": req.is_admin,
            "character_id": character.id,
            "contour": contour,
        })),
    )
}

async fn handle_admin_users_contours<S: StoragePort + 'static>(
    State(state): State<Arc<RpServerState<S>>>,
) -> Json<serde_json::Value> {
    let accounts = state.domain.storage().list_accounts().unwrap_or_default();
    let contours = state.domain.storage().list_character_contours().unwrap_or_default();
    let mut out = Vec::new();
    for acc in accounts {
        let chars = state.domain.list_characters(acc.id).unwrap_or_default();
        for c in chars {
            let contour = contours.iter().find(|k| k.character_id == c.id).cloned();
            if contour.is_none() {
                continue;
            }
            let inv = state.domain.get_inventory(c.id).ok();
            let appearance = state.domain.storage().load_character_appearance(c.id).ok().flatten();
            let assets = state.catalog.player_assets(&acc.username);
            out.push(serde_json::json!({
                "account_id": acc.id,
                "username": acc.username,
                "is_admin": acc.is_admin,
                "character_id": c.id,
                "full_name": c.full_name(),
                "job_id": c.job_id,
                "job_grade": c.job_grade,
                "cash": c.cash,
                "bank": c.bank,
                "health": c.health,
                "armor": c.armor,
                "spawn": {
                    "x": c.transform.position.x,
                    "y": c.transform.position.y,
                    "z": c.transform.position.z,
                    "heading": c.transform.heading,
                },
                "appearance": appearance,
                "contour": contour,
                "inventory": inv,
                "owned_assets": assets,
            }));
        }
    }
    Json(serde_json::json!({ "ok": true, "count": out.len(), "users": out }))
}

async fn handle_admin_delete_vehicle<S: StoragePort + 'static>(
    State(state): State<Arc<RpServerState<S>>>,
    Json(req): Json<AdminDeleteVehicleRequest>,
) -> (StatusCode, Json<AdminCommandResponse>) {
    dispatch_admin_to_session(
        &state,
        req.session_id,
        sixm_protocol::AdminAction::DeleteSpawnedVehicle,
        "delete_vehicle",
    )
}

#[derive(Debug, Deserialize)]
struct AdminSetPlayerModelRequest {
    session_id: Option<Uuid>,
    model_hash: u32,
}

async fn handle_admin_set_player_model<S: StoragePort + 'static>(
    State(state): State<Arc<RpServerState<S>>>,
    Json(req): Json<AdminSetPlayerModelRequest>,
) -> (StatusCode, Json<AdminCommandResponse>) {
    dispatch_admin_to_session(
        &state,
        req.session_id,
        sixm_protocol::AdminAction::SetPlayerModel {
            model_hash: req.model_hash,
        },
        "set_player_model",
    )
}

async fn handle_admin_give_weapon<S: StoragePort + 'static>(
    State(state): State<Arc<RpServerState<S>>>,
    Json(req): Json<AdminGiveWeaponRequest>,
) -> (StatusCode, Json<AdminCommandResponse>) {
    let atts = match parse_hash_list(&req.attachment_hashes) {
        Ok(a) => a,
        Err(e) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(AdminCommandResponse {
                    ok: false,
                    target_session_id: None,
                    action: "give_weapon".into(),
                    message: e,
                }),
            );
        }
    };
    let (matched_key, weapon_hash) =
        match state
            .catalog
            .validate_weapon_give(&req.weapon, &atts, req.force_probe)
        {
            Ok(v) => v,
            Err(e) => {
                return (
                    StatusCode::BAD_REQUEST,
                    Json(AdminCommandResponse {
                        ok: false,
                        target_session_id: None,
                        action: "give_weapon".into(),
                        message: e,
                    }),
                );
            }
        };

    dispatch_admin_to_session(
        &state,
        req.session_id,
        sixm_protocol::AdminAction::GiveWeaponWithMods {
            weapon_hash,
            ammo: req.ammo,
            attachment_hashes: atts,
            equip_now: req.equip_now,
            probe_id: req.probe_id,
        },
        &format!("give_weapon:{matched_key}"),
    )
}

async fn handle_admin_equip_apparel<S: StoragePort + 'static>(
    State(state): State<Arc<RpServerState<S>>>,
    Json(req): Json<AdminEquipApparelRequest>,
) -> (StatusCode, Json<AdminCommandResponse>) {
    let items = match parse_hash_list(&req.item_hashes) {
        Ok(i) => i,
        Err(e) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(AdminCommandResponse {
                    ok: false,
                    target_session_id: None,
                    action: "equip_apparel".into(),
                    message: e,
                }),
            );
        }
    };
    if let Err(e) =
        state
            .catalog
            .validate_apparel_items(&items, req.body_type.as_deref(), req.force_probe)
    {
        return (
            StatusCode::BAD_REQUEST,
            Json(AdminCommandResponse {
                ok: false,
                target_session_id: None,
                action: "equip_apparel".into(),
                message: e,
            }),
        );
    }
    dispatch_admin_to_session(
        &state,
        req.session_id,
        sixm_protocol::AdminAction::EquipApparel {
            item_hashes: items,
            probe_id: req.probe_id,
        },
        "equip_apparel",
    )
}

async fn handle_admin_assign_business<S: StoragePort + 'static>(
    State(state): State<Arc<RpServerState<S>>>,
    Json(req): Json<AdminAssignAssetRequest>,
) -> impl IntoResponse {
    match state
        .catalog
        .assign_business(&req.player, &req.id, Utc::now().timestamp_millis())
    {
        Ok(rec) => {
            let _ = state.domain.storage().save_owned_asset(&PersistedOwnedAssetRow {
                player_key: req.player.clone(),
                asset_id: rec.id.clone(),
                name: rec.name.clone(),
                kind: rec.kind.clone(),
                assigned_at_ms: rec.assigned_at_ms,
            });
            (
                StatusCode::OK,
                Json(serde_json::json!({ "ok": true, "player": req.player, "business": rec })),
            )
        }
        Err(e) => (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "ok": false, "error": e })),
        ),
    }
}

async fn handle_admin_assign_property<S: StoragePort + 'static>(
    State(state): State<Arc<RpServerState<S>>>,
    Json(req): Json<AdminAssignAssetRequest>,
) -> impl IntoResponse {
    match state
        .catalog
        .assign_property(&req.player, &req.id, Utc::now().timestamp_millis())
    {
        Ok(rec) => {
            let _ = state.domain.storage().save_owned_asset(&PersistedOwnedAssetRow {
                player_key: req.player.clone(),
                asset_id: rec.id.clone(),
                name: rec.name.clone(),
                kind: rec.kind.clone(),
                assigned_at_ms: rec.assigned_at_ms,
            });
            (
                StatusCode::OK,
                Json(serde_json::json!({ "ok": true, "player": req.player, "property": rec })),
            )
        }
        Err(e) => (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "ok": false, "error": e })),
        ),
    }
}

async fn handle_admin_assign_vehicle<S: StoragePort + 'static>(
    State(state): State<Arc<RpServerState<S>>>,
    Json(req): Json<AdminAssignVehicleRequest>,
) -> impl IntoResponse {
    let mods = match parse_hash_list(&req.mod_hashes) {
        Ok(m) => m,
        Err(e) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(serde_json::json!({ "ok": false, "error": e })),
            );
        }
    };
    let (matched_key, model_hash) = match state.catalog.validate_vehicle_spawn(&req.model, &mods, false) {
        Ok(v) => v,
        Err(e) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(serde_json::json!({ "ok": false, "error": e })),
            );
        }
    };
    let rec = state.catalog.assign_vehicle(
        &req.player,
        OwnedVehicleRecord {
            model: matched_key,
            model_hash: format!("0x{:08x}", model_hash),
            mod_hashes: req.mod_hashes,
            primary_colour: req.primary_colour,
            secondary_colour: req.secondary_colour,
            livery: req.livery,
            assigned_at_ms: Utc::now().timestamp_millis(),
        },
    );
    let _ = state
        .domain
        .storage()
        .save_owned_vehicle(&PersistedOwnedVehicleRow {
            player_key: req.player.clone(),
            model: rec.model.clone(),
            model_hash: rec.model_hash.clone(),
            mod_hashes_json: serde_json::to_string(&rec.mod_hashes).unwrap_or_else(|_| "[]".into()),
            primary_colour: rec.primary_colour,
            secondary_colour: rec.secondary_colour,
            livery: rec.livery,
            assigned_at_ms: rec.assigned_at_ms,
        });
    (
        StatusCode::OK,
        Json(serde_json::json!({ "ok": true, "player": req.player, "vehicle": rec })),
    )
}

async fn handle_admin_probe_record<S: StoragePort + 'static>(
    State(state): State<Arc<RpServerState<S>>>,
    Json(req): Json<ProbeRecordRequest>,
) -> impl IntoResponse {
    match state.catalog.record_probe(&req, &Utc::now().to_rfc3339()) {
        Ok(_) => (
            StatusCode::OK,
            Json(serde_json::json!({ "ok": true, "domain": req.domain, "target": req.target_key })),
        ),
        Err(e) => (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "ok": false, "error": e })),
        ),
    }
}

#[derive(Debug, Deserialize)]
struct AdminSuppressMissionsRequest {
    #[serde(default)]
    session_id: Option<Uuid>,
    #[serde(default = "default_true_flag")]
    suppressed: bool,
    #[serde(default = "default_true_flag")]
    hide_mission_hud: bool,
    #[serde(default = "default_true_flag")]
    suppress_temperament: bool,
}

#[derive(Debug, Deserialize)]
struct AdminScriptsListRequest {
    #[serde(default)]
    session_id: Option<Uuid>,
}

#[derive(Debug, Deserialize)]
struct AdminTerminateScriptRequest {
    #[serde(default)]
    session_id: Option<Uuid>,
    thread_id: i32,
    #[serde(default = "default_true_flag")]
    graceful: bool,
}

#[derive(Debug, Deserialize)]
struct AdminBlipTypeRequest {
    #[serde(default)]
    session_id: Option<Uuid>,
    blip_type: i32,
    enabled: bool,
}

async fn handle_admin_missions_suppress<S: StoragePort + 'static>(
    State(state): State<Arc<RpServerState<S>>>,
    Json(req): Json<AdminSuppressMissionsRequest>,
) -> (StatusCode, Json<AdminCommandResponse>) {
    dispatch_admin_to_session(
        &state,
        req.session_id,
        sixm_protocol::AdminAction::SetMissionsSuppressed {
            suppressed: req.suppressed,
            hide_mission_hud: req.hide_mission_hud,
            suppress_temperament: req.suppress_temperament,
        },
        "missions_suppress",
    )
}

async fn handle_admin_scripts_list<S: StoragePort + 'static>(
    State(state): State<Arc<RpServerState<S>>>,
    Json(req): Json<AdminScriptsListRequest>,
) -> (StatusCode, Json<AdminCommandResponse>) {
    dispatch_admin_to_session(
        &state,
        req.session_id,
        sixm_protocol::AdminAction::ListScriptThreads,
        "scripts_list",
    )
}

async fn handle_admin_scripts_terminate<S: StoragePort + 'static>(
    State(state): State<Arc<RpServerState<S>>>,
    Json(req): Json<AdminTerminateScriptRequest>,
) -> (StatusCode, Json<AdminCommandResponse>) {
    dispatch_admin_to_session(
        &state,
        req.session_id,
        sixm_protocol::AdminAction::TerminateScriptThread {
            thread_id: req.thread_id,
            graceful: req.graceful,
        },
        "scripts_terminate",
    )
}

async fn handle_admin_blips_type<S: StoragePort + 'static>(
    State(state): State<Arc<RpServerState<S>>>,
    Json(req): Json<AdminBlipTypeRequest>,
) -> (StatusCode, Json<AdminCommandResponse>) {
    dispatch_admin_to_session(
        &state,
        req.session_id,
        sixm_protocol::AdminAction::SetBlipTypeEnabled {
            blip_type: req.blip_type,
            enabled: req.enabled,
        },
        "blips_type",
    )
}

#[derive(Debug, Deserialize)]
struct AdminPhoneStateRequest {
    #[serde(default)]
    session_id: Option<Uuid>,
    #[serde(default)]
    read_only: bool,
    #[serde(default)]
    state: Option<i32>,
    #[serde(default)]
    mode: Option<i32>,
    #[serde(default)]
    destroy: bool,
}

#[derive(Debug, Deserialize)]
struct PhoneContactAddRequest {
    #[serde(default = "default_player_key")]
    player: String,
    name: String,
    number: String,
    #[serde(default)]
    avatar: String,
}

#[derive(Debug, Deserialize)]
struct PhoneSmsSendRequest {
    #[serde(default = "default_player_key")]
    player: String,
    from: String,
    text: String,
    #[serde(default)]
    open_phone: bool,
    #[serde(default)]
    session_id: Option<Uuid>,
}

async fn handle_admin_phone_state<S: StoragePort + 'static>(
    State(state): State<Arc<RpServerState<S>>>,
    Json(req): Json<AdminPhoneStateRequest>,
) -> (StatusCode, Json<AdminCommandResponse>) {
    let action = if req.read_only || (req.state.is_none() && req.mode.is_none() && !req.destroy) {
        sixm_protocol::AdminAction::ReadPhoneState
    } else {
        sixm_protocol::AdminAction::SetPhoneState {
            state: req.state,
            mode: req.mode,
            destroy: req.destroy,
        }
    };
    dispatch_admin_to_session(&state, req.session_id, action, "phone_state")
}

async fn handle_phone_contacts_list<S: StoragePort + 'static>(
    State(state): State<Arc<RpServerState<S>>>,
    Query(q): Query<PlayerAssetsQuery>,
) -> Json<serde_json::Value> {
    let key = q.player.unwrap_or_else(default_player_key);
    let contacts = state.catalog.list_phone_contacts(&key);
    Json(serde_json::json!({ "player": key, "count": contacts.len(), "contacts": contacts }))
}

async fn handle_phone_contacts_add<S: StoragePort + 'static>(
    State(state): State<Arc<RpServerState<S>>>,
    Json(req): Json<PhoneContactAddRequest>,
) -> Json<serde_json::Value> {
    let contact = state.catalog.add_phone_contact(
        &req.player,
        PhoneContact {
            id: Uuid::new_v4().to_string(),
            name: req.name,
            number: req.number,
            avatar: req.avatar,
        },
    );
    let _ = state
        .domain
        .storage()
        .save_phone_contact(&PersistedPhoneContactRow {
            id: contact.id.clone(),
            player_key: req.player.clone(),
            name: contact.name.clone(),
            number: contact.number.clone(),
            avatar: contact.avatar.clone(),
        });
    Json(serde_json::json!({ "ok": true, "player": req.player, "contact": contact }))
}

async fn handle_phone_sms_list<S: StoragePort + 'static>(
    State(state): State<Arc<RpServerState<S>>>,
    Query(q): Query<PlayerAssetsQuery>,
) -> Json<serde_json::Value> {
    let key = q.player.unwrap_or_else(default_player_key);
    let messages = state.catalog.list_phone_sms(&key);
    Json(serde_json::json!({ "player": key, "count": messages.len(), "messages": messages }))
}

async fn handle_phone_sms_send<S: StoragePort + 'static>(
    State(state): State<Arc<RpServerState<S>>>,
    Json(req): Json<PhoneSmsSendRequest>,
) -> Json<serde_json::Value> {
    let ts = Utc::now().timestamp_millis();
    let sms = state.catalog.push_phone_sms(
        &req.player,
        PhoneSms {
            id: Uuid::new_v4().to_string(),
            from: req.from,
            to: req.player.clone(),
            text: req.text,
            timestamp_ms: ts,
        },
    );
    let _ = state.domain.storage().save_phone_sms(&PersistedPhoneSmsRow {
        id: sms.id.clone(),
        player_key: req.player.clone(),
        sender: sms.from.clone(),
        recipient: sms.to.clone(),
        body: sms.text.clone(),
        timestamp_ms: sms.timestamp_ms,
    });
    let ev = GameEvent::custom("phone_sms", ts, serde_json::to_value(&sms).unwrap_or_default());
    let _stamped = state.events.dispatch(
        &EventContext {
            session_id: Uuid::nil(),
            account_id: None,
            character_id: None,
        },
        ev,
    );
    // CON-7 / AUD-C3: Public /api/phone/sms MUST NOT dispatch AdminAction or globally broadcast private SMS.
    let _ = req.open_phone;
    let _ = req.session_id;
    Json(serde_json::json!({ "ok": true, "sms": sms }))
}

fn hash_password_iterated(salt_hex: &str, password: &str) -> String {
    let mut buf = Vec::with_capacity(salt_hex.len() + password.len() + 36);
    buf.extend_from_slice(salt_hex.as_bytes());
    buf.push(b':');
    buf.extend_from_slice(password.as_bytes());
    let mut digest = sha256(&buf);
    for i in 0u32..2048 {
        let mut step = [0u8; 36];
        step[..32].copy_from_slice(&digest);
        step[32..36].copy_from_slice(&i.to_be_bytes());
        digest = sha256(&step);
    }
    hex_encode(&digest)
}

pub fn issue_session_token(secret: &str, account_id: Uuid, username: &str) -> String {
    let payload = format!("{}:{}", account_id, username.to_ascii_lowercase());
    let sig = hmac_sha256(secret.as_bytes(), payload.as_bytes());
    format!("sixm.{}.{}", payload, hex_encode(&sig))
}

pub fn verify_session_token(secret: &str, token: &str, expected_username: &str) -> bool {
    let Some(rest) = token.strip_prefix("sixm.") else {
        return false;
    };
    let Some((payload, sig_hex)) = rest.rsplit_once('.') else {
        return false;
    };
    let Some((_aid, uname)) = payload.split_once(':') else {
        return false;
    };
    if !uname.eq_ignore_ascii_case(expected_username) {
        return false;
    }
    let expected_sig = hex_encode(&hmac_sha256(secret.as_bytes(), payload.as_bytes()));
    constant_time_eq(sig_hex.as_bytes(), expected_sig.as_bytes())
}

#[derive(Debug, Deserialize)]
struct AuthCredentialsRequest {
    username: String,
    password: String,
}

async fn handle_auth_register<S: StoragePort + 'static>(
    State(state): State<Arc<RpServerState<S>>>,
    Json(req): Json<AuthCredentialsRequest>,
) -> (StatusCode, Json<serde_json::Value>) {
    let uname = req.username.trim();
    if uname.len() < 3 || req.password.len() < 6 {
        return (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({
                "ok": false,
                "error": "username must be >= 3 chars and password >= 6 chars"
            })),
        );
    }
    if let Ok(Some(_)) = state.domain.storage().get_auth_credential(uname) {
        return (
            StatusCode::CONFLICT,
            Json(serde_json::json!({ "ok": false, "error": "username already registered" })),
        );
    }
    let acc = match state.domain.authenticate_or_register(uname) {
        Ok(a) => a,
        Err(e) => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(serde_json::json!({ "ok": false, "error": e.to_string() })),
            )
        }
    };
    let salt_hex = hex_encode(&sixm_protocol::generate_ephemeral_session_key());
    let password_hash_hex = hash_password_iterated(&salt_hex, &req.password);
    let cred = AuthCredentialRow {
        username: uname.to_ascii_lowercase(),
        account_id: acc.id,
        salt_hex,
        password_hash_hex,
        created_at_ms: Utc::now().timestamp_millis(),
    };
    if let Err(e) = state.domain.storage().create_auth_credential(&cred) {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(serde_json::json!({ "ok": false, "error": e.to_string() })),
        );
    }
    let token = issue_session_token(&state.config.auth_signing_secret, acc.id, uname);
    (
        StatusCode::CREATED,
        Json(serde_json::json!({
            "ok": true,
            "account_id": acc.id,
            "username": uname,
            "token": token,
        })),
    )
}

async fn handle_auth_login<S: StoragePort + 'static>(
    State(state): State<Arc<RpServerState<S>>>,
    Json(req): Json<AuthCredentialsRequest>,
) -> (StatusCode, Json<serde_json::Value>) {
    let uname = req.username.trim();
    let Ok(Some(cred)) = state.domain.storage().get_auth_credential(uname) else {
        return (
            StatusCode::UNAUTHORIZED,
            Json(serde_json::json!({ "ok": false, "error": "invalid username or password" })),
        );
    };
    let candidate = hash_password_iterated(&cred.salt_hex, &req.password);
    if !constant_time_eq(candidate.as_bytes(), cred.password_hash_hex.as_bytes()) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(serde_json::json!({ "ok": false, "error": "invalid username or password" })),
        );
    }
    let now_ms = Utc::now().timestamp_millis();
    if let Some(ban) = state.bans.find_active_ban(Some(cred.account_id), Some(uname), now_ms) {
        return (
            StatusCode::FORBIDDEN,
            Json(serde_json::json!({
                "ok": false,
                "error": format!("BANNED: {} ({})", ban.reason, ban.rule_id),
            })),
        );
    }
    let token = issue_session_token(&state.config.auth_signing_secret, cred.account_id, uname);
    (
        StatusCode::OK,
        Json(serde_json::json!({
            "ok": true,
            "account_id": cred.account_id,
            "username": uname,
            "token": token,
        })),
    )
}

async fn handle_ws_upgrade<S: StoragePort + 'static>(
    ws: WebSocketUpgrade,
    State(state): State<Arc<RpServerState<S>>>,
) -> Response {
    let active = state.sessions.read().unwrap().len();
    if active >= state.config.max_players {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(serde_json::json!({
                "ok": false,
                "error": format!("server is full ({active}/{})", state.config.max_players),
            })),
        )
            .into_response();
    }
    ws.max_message_size(MAX_FRAME_BYTES)
        .max_frame_size(MAX_FRAME_BYTES)
        .on_upgrade(move |socket| handle_ws_connection(socket, state))
}

async fn handle_ws_connection<S: StoragePort + 'static>(
    socket: WebSocket,
    state: Arc<RpServerState<S>>,
) {
    let session_id = Uuid::new_v4();
    let (raw_tx, mut rx) = mpsc::channel::<ServerMessage>(SESSION_OUTBOUND_CAPACITY);
    let tx = BoundedSessionTx(raw_tx);
    let (kick_tx, mut kick_rx) = oneshot::channel::<String>();
    let use_binary_msgpack = Arc::new(AtomicBool::new(false));
    let send_binary = use_binary_msgpack.clone();

    {
        let mut sessions = state.sessions.write().unwrap();
        sessions.insert(
            session_id,
            ConnectedSession {
                session_id,
                account_id: None,
                username: None,
                is_admin: false,
                character_id: None,
                display_name: None,
                transform: EntityTransform::default(),
                health: 100,
                armor: 0,
                motion: sixm_protocol::PlayerMotionFlags::default(),
                weapon_hash: 0,
                model_hash: 0,
                aim_target: None,
                appearance: None,
                radio_channel: None,
                auto_spawn_teleported: false,
                idle_callback_sent: false,
                telemetry: None,
                key_ring: SessionKeyRing::new_random(session_id),
                kick_tx: Arc::new(Mutex::new(Some(kick_tx))),
                tx,
            },
        );
    }

    let (mut ws_tx, mut ws_rx) = socket.split();
    let send_task = tokio::spawn(async move {
        while let Some(msg) = rx.recv().await {
            if send_binary.load(Ordering::Relaxed) {
                if let Ok(bytes) = encode_frame(&msg, FrameCodec::MsgPack) {
                    if ws_tx.send(Message::Binary(bytes.into())).await.is_err() {
                        break;
                    }
                }
            } else if let Ok(json) = serde_json::to_string(&msg) {
                if ws_tx.send(Message::Text(json.into())).await.is_err() {
                    break;
                }
            }
        }
    });

    let mut rate_window_start = std::time::Instant::now();
    let mut rate_count: u32 = 0;

    loop {
        tokio::select! {
            _ = &mut kick_rx => {
                // Allow brief flush of ServerMessage::Error("BANNED"/"SESSION_REPLACED") before closing socket
                tokio::time::sleep(std::time::Duration::from_millis(25)).await;
                break;
            }
            maybe_frame = ws_rx.next() => {
                let Some(Ok(frame)) = maybe_frame else {
                    break;
                };
                if rate_window_start.elapsed() >= std::time::Duration::from_secs(1) {
                    rate_window_start = std::time::Instant::now();
                    rate_count = 0;
                }
                rate_count = rate_count.saturating_add(1);
                if rate_count > MAX_WS_MSGS_PER_SEC {
                    warn!(%session_id, rate_count, "WS ingress rate limit exceeded; dropping frame");
                    continue;
                }
                match frame {
                    Message::Text(txt) => match serde_json::from_str::<ClientMessage>(&txt) {
                        Ok(msg) => state.handle_client_message(session_id, msg),
                        Err(e) => warn!(%session_id, "invalid json client message: {e}"),
                    },
                    Message::Binary(bin) => {
                        use_binary_msgpack.store(true, Ordering::Relaxed);
                        match decode_frame::<ClientMessage>(&bin) {
                            Ok((_, _, msg)) => state.handle_client_message(session_id, msg),
                            Err(e) => warn!(%session_id, "invalid binary client frame: {e}"),
                        }
                    }
                    Message::Close(_) => break,
                    _ => {}
                }
            }
        }
    }

    send_task.abort();
    state.voice_limiter.remove_session(session_id);
    state.emit_anticheat(AntiCheatSignal::SessionDisconnected { session_id });
    let removed = state.sessions.write().unwrap().remove(&session_id);
    if let Some(s) = removed {
        if let Some(cid) = s.character_id {
            // P0: Persist final character transform/health/armor to SQLite on disconnect
            let _ = state
                .domain
                .update_spatial_position(cid, s.transform, s.health, s.armor, true);
            state.domain.remove_from_spatial(cid);
            state.cleanup_session_vehicles(cid);
        }
        let ctx = EventContext {
            session_id,
            account_id: s.account_id,
            character_id: s.character_id,
        };
        if let Ok(disc_ev) = GameEvent::with_typed_payload(
            GameEventKind::OnDisconnect,
            Utc::now().timestamp_millis(),
            &DisconnectEventData {
                reason: "connection_closed".into(),
            },
        ) {
            let stamped = state.events.dispatch(&ctx, disc_ev);
            state.broadcast_game_event(stamped);
        }
    }
}

/// Constant-time byte comparison to prevent timing side-channels on Bearer tokens (AUD-H2).
fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

/// CON-7 Middleware: protects all `/api/admin/*` routes strictly on the server side.
async fn require_admin_bearer<S: StoragePort + 'static>(
    State(state): State<Arc<RpServerState<S>>>,
    req: Request,
    next: Next,
) -> Response {
    match (&state.config.admin_token, state.config.require_admin_auth) {
        (Some(expected), _) => {
            let provided = req
                .headers()
                .get(AUTHORIZATION)
                .and_then(|v| v.to_str().ok())
                .and_then(|s| s.strip_prefix("Bearer "))
                .unwrap_or("");
            if constant_time_eq(provided.as_bytes(), expected.as_bytes()) {
                next.run(req).await
            } else {
                (
                    StatusCode::UNAUTHORIZED,
                    Json(serde_json::json!({
                        "ok": false,
                        "error": "CON-7: unauthorized admin request (missing or invalid Bearer token)"
                    })),
                )
                    .into_response()
            }
        }
        (None, true) => (
            StatusCode::FORBIDDEN,
            Json(serde_json::json!({
                "ok": false,
                "error": "CON-7: server admin API disabled because SIXM_ADMIN_TOKEN is not configured"
            })),
        )
            .into_response(),
        (None, false) => next.run(req).await,
    }
}

async fn handle_admin_dashboard_html() -> impl IntoResponse {
    (
        StatusCode::OK,
        [(
            axum::http::header::CONTENT_TYPE,
            "text/html; charset=utf-8",
        )],
        include_str!("admin_ui.html"),
    )
}

pub fn build_router<S: StoragePort + 'static>(state: Arc<RpServerState<S>>) -> Router {
    let admin_router = Router::new()
        .route("/api/admin/catalog", get(handle_admin_catalog))
        .route("/api/admin/teleport", post(handle_admin_teleport::<S>))
        .route("/api/admin/health", post(handle_admin_health::<S>))
        .route("/api/admin/damage", post(handle_admin_damage::<S>))
        .route("/api/admin/invincible", post(handle_admin_invincible::<S>))
        .route("/api/admin/clock", post(handle_admin_clock::<S>))
        .route("/api/admin/weather", post(handle_admin_weather::<S>))
        .route("/api/admin/wanted", post(handle_admin_wanted::<S>))
        .route("/api/admin/weapon", post(handle_admin_weapon::<S>))
        .route("/api/admin/action", post(handle_admin_action::<S>))
        .route("/api/admin/money", post(handle_admin_money::<S>))
        .route("/api/admin/spawn-vehicle", post(handle_admin_spawn_vehicle::<S>))
        .route("/api/admin/spawn-ped", post(handle_admin_spawn_ped::<S>))
        .route("/api/admin/spawn-ground-weapon", post(handle_admin_spawn_ground_weapon::<S>))
        .route("/api/admin/spawn-object", post(handle_admin_spawn_object::<S>))
        .route("/api/admin/spawn-pickup", post(handle_admin_spawn_pickup::<S>))
        .route("/api/admin/delete-vehicle", post(handle_admin_delete_vehicle::<S>))
        .route("/api/admin/give-weapon", post(handle_admin_give_weapon::<S>))
        .route("/api/admin/set-player-model", post(handle_admin_set_player_model::<S>))
        .route("/api/admin/equip-apparel", post(handle_admin_equip_apparel::<S>))
        .route("/api/admin/assign-business", post(handle_admin_assign_business::<S>))
        .route("/api/admin/assign-property", post(handle_admin_assign_property::<S>))
        .route("/api/admin/assign-vehicle", post(handle_admin_assign_vehicle::<S>))
        .route("/api/admin/character-stats", post(handle_admin_character_stats::<S>))
        .route("/api/admin/relationship", post(handle_admin_relationship::<S>))
        .route(
            "/api/admin/spawn-points",
            get(handle_admin_spawn_points_list::<S>).post(handle_admin_spawn_points_create::<S>),
        )
        .route(
            "/api/admin/spawn-points/{id}",
            axum::routing::delete(handle_admin_spawn_points_delete::<S>),
        )
        .route("/api/admin/accounts", get(handle_admin_accounts_list::<S>))
        .route("/api/admin/accounts/role", post(handle_admin_accounts_role::<S>))
        .route("/api/admin/users/contours", get(handle_admin_users_contours::<S>))
        .route("/api/admin/users/provision", post(handle_admin_users_provision::<S>))
        .route("/api/admin/probe/record", post(handle_admin_probe_record::<S>))
        .route("/api/admin/missions/suppress", post(handle_admin_missions_suppress::<S>))
        .route("/api/admin/scripts/list", post(handle_admin_scripts_list::<S>))
        .route("/api/admin/scripts/terminate", post(handle_admin_scripts_terminate::<S>))
        .route("/api/admin/blips/type", post(handle_admin_blips_type::<S>))
        .route("/api/admin/phone/state", post(handle_admin_phone_state::<S>))
        .route("/api/admin/anticheat/rules", get(handle_admin_anticheat_rules))
        .route("/api/admin/anticheat/violations", get(handle_admin_anticheat_violations::<S>))
        .route("/api/admin/bans", get(handle_admin_bans_list::<S>).post(handle_admin_bans_add::<S>))
        .route("/api/admin/bans/unban", post(handle_admin_bans_unban::<S>))
        .route("/api/admin/security/rotate-keys", post(handle_admin_rotate_keys::<S>))
        .route("/api/admin/resources", get(handle_admin_resources_list::<S>))
        .route("/api/admin/resources/{name}/start", post(handle_admin_resource_start::<S>))
        .route("/api/admin/resources/{name}/stop", post(handle_admin_resource_stop::<S>))
        .route("/api/admin/resources/{name}/restart", post(handle_admin_resource_restart::<S>))
        .route("/ws/resource", get(handle_ws_resource_upgrade::<S>))
        .route_layer(middleware::from_fn_with_state(
            state.clone(),
            require_admin_bearer::<S>,
        ))
        .with_state(state.clone());

    let mut app = Router::new()
        .route("/health", get(handle_health))
        .route("/admin", get(handle_admin_dashboard_html))
        .route("/admin/", get(handle_admin_dashboard_html))
        .route("/metrics", get(handle_prometheus_metrics::<S>))
        .route("/nui-resources/{resource}/{*path}", get(handle_nui_resource_asset::<S>))
        .route("/api/status", get(handle_status::<S>))
        .route("/api/auth/register", post(handle_auth_register::<S>))
        .route("/api/auth/login", post(handle_auth_login::<S>))
        .route("/api/world", get(handle_world::<S>))
        .route("/api/player", get(handle_player::<S>))
        .route("/api/player/assets", get(handle_player_assets::<S>))
        .route("/api/entities", get(handle_entities::<S>))
        .route("/api/events", get(handle_events::<S>))
        .route("/api/events/catalog", get(handle_events_catalog))
        .route("/api/catalog/vehicles", get(handle_catalog_vehicles::<S>))
        .route("/api/catalog/vehicles/{model}/tuning", get(handle_catalog_vehicle_tuning::<S>))
        .route("/api/catalog/weapons", get(handle_catalog_weapons::<S>))
        .route("/api/catalog/weapons/{weapon}/mods", get(handle_catalog_weapon_mods::<S>))
        .route("/api/catalog/apparel", get(handle_catalog_apparel::<S>))
        .route("/api/catalog/businesses", get(handle_catalog_businesses::<S>))
        .route("/api/catalog/properties", get(handle_catalog_properties::<S>))
        .route("/api/catalog/missions", get(handle_catalog_missions::<S>))
        .route("/api/sessions", get(handle_sessions::<S>))
        .route("/api/spawn-points", get(handle_public_spawn_points_list::<S>))
        .route("/api/phone/contacts", get(handle_phone_contacts_list::<S>).post(handle_phone_contacts_add::<S>))
        .route("/api/phone/sms", get(handle_phone_sms_list::<S>).post(handle_phone_sms_send::<S>))
        .route("/ws", get(handle_ws_upgrade::<S>))
        .with_state(state.clone())
        .merge(admin_router);

    // Strictly gate `/debug/*` routes to `MULTITOOL_DEBUG_MODE=1` (never mounted in production).
    if state.debug_gate.is_enabled() {
        app = app.merge(debug_routes(state.debug_gate.clone()));
    }
    app
}

#[derive(Debug, Deserialize)]
struct AdminBanAddRequest {
    #[serde(default)]
    session_id: Option<Uuid>,
    #[serde(default)]
    account_id: Option<Uuid>,
    #[serde(default)]
    username: Option<String>,
    reason: String,
}

#[derive(Debug, Deserialize)]
struct AdminUnbanRequest {
    #[serde(default)]
    account_id: Option<Uuid>,
    #[serde(default)]
    username: Option<String>,
}

async fn handle_admin_anticheat_rules() -> Json<serde_json::Value> {
    let rules = anticheat_rule_catalog();
    Json(serde_json::json!({ "count": rules.len(), "rules": rules }))
}

async fn handle_admin_anticheat_violations<S: StoragePort + 'static>(
    State(state): State<Arc<RpServerState<S>>>,
) -> Json<serde_json::Value> {
    let recent = state.anticheat_audit.recent(100);
    Json(serde_json::json!({ "count": recent.len(), "violations": recent }))
}

async fn handle_admin_bans_list<S: StoragePort + 'static>(
    State(state): State<Arc<RpServerState<S>>>,
) -> Json<serde_json::Value> {
    let bans = state.bans.list();
    Json(serde_json::json!({ "count": bans.len(), "bans": bans }))
}

async fn handle_admin_bans_add<S: StoragePort + 'static>(
    State(state): State<Arc<RpServerState<S>>>,
    Json(req): Json<AdminBanAddRequest>,
) -> Json<serde_json::Value> {
    let rec = state.bans.add_ban(BanRecord {
        ban_id: Uuid::new_v4(),
        session_id: req.session_id,
        account_id: req.account_id,
        username: req.username,
        rule_id: "ADMIN-MANUAL".into(),
        reason: req.reason,
        score: 100,
        evidence: "Manual server admin ban".into(),
        banned_at_ms: Utc::now().timestamp_millis(),
        expires_at_ms: None,
    });
    state.persist_ban_record(&rec);
    if let Some(sid) = req.session_id {
        state.enforce_ban(BanVerdict {
            session_id: sid,
            ban: rec.clone(),
        });
    }
    Json(serde_json::json!({ "ok": true, "ban": rec }))
}

async fn handle_admin_bans_unban<S: StoragePort + 'static>(
    State(state): State<Arc<RpServerState<S>>>,
    Json(req): Json<AdminUnbanRequest>,
) -> Json<serde_json::Value> {
    let removed = state
        .bans
        .unban(req.account_id, req.username.as_deref());
    let _ = state
        .domain
        .storage()
        .delete_bans(req.account_id, req.username.as_deref());
    Json(serde_json::json!({ "ok": true, "removed": removed }))
}

async fn handle_admin_rotate_keys<S: StoragePort + 'static>(
    State(state): State<Arc<RpServerState<S>>>,
) -> Json<serde_json::Value> {
    let rotated = state.rotate_all_session_keys();
    Json(serde_json::json!({ "ok": true, "rotated_sessions": rotated }))
}

async fn handle_admin_resources_list<S: StoragePort + 'static>(
    State(state): State<Arc<RpServerState<S>>>,
) -> Json<serde_json::Value> {
    let list = state.resources.list();
    Json(serde_json::json!({ "count": list.len(), "resources": list }))
}

async fn handle_admin_resource_start<S: StoragePort + 'static>(
    State(state): State<Arc<RpServerState<S>>>,
    AxumPath(name): AxumPath<String>,
) -> (StatusCode, Json<serde_json::Value>) {
    match state.resources.start(&name) {
        Ok(r) => (StatusCode::OK, Json(serde_json::json!({ "ok": true, "resource": r }))),
        Err(e) => (StatusCode::BAD_REQUEST, Json(serde_json::json!({ "ok": false, "error": e }))),
    }
}

async fn handle_admin_resource_stop<S: StoragePort + 'static>(
    State(state): State<Arc<RpServerState<S>>>,
    AxumPath(name): AxumPath<String>,
) -> (StatusCode, Json<serde_json::Value>) {
    match state.resources.stop(&name) {
        Ok(r) => (StatusCode::OK, Json(serde_json::json!({ "ok": true, "resource": r }))),
        Err(e) => (StatusCode::BAD_REQUEST, Json(serde_json::json!({ "ok": false, "error": e }))),
    }
}

async fn handle_admin_resource_restart<S: StoragePort + 'static>(
    State(state): State<Arc<RpServerState<S>>>,
    AxumPath(name): AxumPath<String>,
) -> (StatusCode, Json<serde_json::Value>) {
    match state.resources.restart(&name) {
        Ok(r) => (StatusCode::OK, Json(serde_json::json!({ "ok": true, "resource": r }))),
        Err(e) => (StatusCode::BAD_REQUEST, Json(serde_json::json!({ "ok": false, "error": e }))),
    }
}

async fn handle_ws_resource_upgrade<S: StoragePort + 'static>(
    ws: WebSocketUpgrade,
    State(state): State<Arc<RpServerState<S>>>,
) -> Response {
    ws.on_upgrade(move |socket| handle_ws_resource_connection(socket, state))
}

async fn handle_ws_resource_connection<S: StoragePort + 'static>(
    socket: WebSocket,
    state: Arc<RpServerState<S>>,
) {
    let (mut ws_tx, mut ws_rx) = socket.split();
    let mut ev_rx = state.resource_event_tx.subscribe();
    let send_task = tokio::spawn(async move {
        while let Ok(ev) = ev_rx.recv().await {
            if let Ok(json) = serde_json::to_string(&ev) {
                if ws_tx.send(Message::Text(json.into())).await.is_err() {
                    break;
                }
            }
        }
    });
    while let Some(Ok(frame)) = ws_rx.next().await {
        if let Message::Text(txt) = frame {
            if let Ok(act) = serde_json::from_str::<ScriptAction>(&txt) {
                state.execute_script_actions(vec![act]);
            }
        }
    }
    send_task.abort();
}

pub struct RunningServer {
    pub addr: SocketAddr,
    pub server_task: JoinHandle<()>,
    pub tick_task: JoinHandle<()>,
    pub anticheat_task: Option<JoinHandle<()>>,
    pub directory_heartbeat_task: Option<JoinHandle<()>>,
}

impl RunningServer {
    pub fn shutdown(self) {
        if let Some(hb) = self.directory_heartbeat_task {
            hb.abort();
        }
        if let Some(ac) = self.anticheat_task {
            ac.abort();
        }
        self.tick_task.abort();
        self.server_task.abort();
    }
}

pub async fn spawn_server<S: StoragePort + 'static>(
    state: Arc<RpServerState<S>>,
) -> Result<RunningServer, std::io::Error> {
    let listener = TcpListener::bind(&state.config.bind_addr).await?;
    let addr = listener.local_addr()?;
    let app = build_router(state.clone());

    // Spawn dedicated asynchronous background Anti-Cheat Worker (CON-8: zero main-thread tick blocking)
    let anticheat_task = state.anticheat_rx.lock().unwrap().take().map(|rx| {
        let ban_state = state.clone();
        spawn_anticheat_worker(
            state.anticheat_config.clone(),
            state.anticheat_audit.clone(),
            state.bans.clone(),
            rx,
            move |verdict| {
                ban_state.enforce_ban(verdict);
            },
        )
    });

    let tick_state = state.clone();
    let interval_ms = (1000 / state.config.tick_rate_hz.max(1) as u64).max(10);
    let tick_task = tokio::spawn(async move {
        let mut ticker = tokio::time::interval(std::time::Duration::from_millis(interval_ms));
        loop {
            ticker.tick().await;
            let (tick, synced) = tick_state.run_tick();

            if tick_state.debug_gate.is_enabled() {
                if tick == 1 && !tick_state.tick_cb_sent.swap(true, Ordering::SeqCst) {
                    tick_state
                        .debug_gate
                        .emit_callback(
                            "sixm-server-tick",
                            &format!(
                                "Authoritative tick loop active (tick={}, rate={}Hz)",
                                tick, tick_state.config.tick_rate_hz
                            ),
                        )
                        .await;
                }
                if synced >= 2 && !tick_state.sync_cb_sent.swap(true, Ordering::SeqCst) {
                    tick_state
                        .debug_gate
                        .pause_breakpoint("sixm-server-sync-gate", 16)
                        .await;
                    tick_state
                        .debug_gate
                        .emit_callback(
                            "sixm-server-sync",
                            &format!(
                                "Spatial WorldSnapshot synced across {} nearby players at tick {}",
                                synced, tick
                            ),
                        )
                        .await;
                }
            }
        }
    });

    let server_task = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    // Optional background Master Server Directory heartbeat (non-blocking, zero tick impact).
    let directory_heartbeat_task = state.config.directory_url.clone().map(|dir_base| {
        let hb_state = state.clone();
        let ws_url = state
            .config
            .public_ws_url
            .clone()
            .unwrap_or_else(|| format!("ws://{addr}/ws"));
        let http_url = state
            .config
            .public_http_url
            .clone()
            .unwrap_or_else(|| format!("http://{addr}"));
        let endpoint = format!("{}/api/servers/heartbeat", dir_base.trim_end_matches('/'));
        let pk_endpoint = format!("{}/api/sso/public-key", dir_base.trim_end_matches('/'));
        tokio::spawn(async move {
            let client = reqwest::Client::builder()
                .timeout(std::time::Duration::from_secs(3))
                .build()
                .unwrap_or_default();
            let mut ticker = tokio::time::interval(std::time::Duration::from_secs(10));
            loop {
                ticker.tick().await;
                if hb_state.sso_public_key.read().unwrap().is_none() {
                    if let Ok(resp) = client.get(&pk_endpoint).send().await {
                        if let Ok(dto) = resp.json::<sixm_protocol::SsoPublicKeyDto>().await {
                            *hb_state.sso_public_key.write().unwrap() = Some(dto.public_key_b64);
                        }
                    }
                }
                let players = hb_state.sessions.read().unwrap().len() as u32;
                let payload = serde_json::json!({
                    "id": hb_state.config.server_id,
                    "name": hb_state.config.server_name,
                    "ws_url": ws_url,
                    "http_url": http_url,
                    "tags": ["RP", "6M-v1", "ViceCity"],
                    "players": players,
                    "max_players": hb_state.config.max_players as u32,
                    "gamemode": "freeroam-rp",
                });
                let _ = client.post(&endpoint).json(&payload).send().await;
            }
        })
    });

    Ok(RunningServer {
        addr,
        server_task,
        tick_task,
        anticheat_task,
        directory_heartbeat_task,
    })
}

/// Helper to encode a binary `sixm-protocol` frame for WebSocket tests/clients.
pub fn encode_ws_binary(msg: &ClientMessage) -> Vec<u8> {
    encode_frame(msg, FrameCodec::MsgPack).expect("encode client frame")
}
