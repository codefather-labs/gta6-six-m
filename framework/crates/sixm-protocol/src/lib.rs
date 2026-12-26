pub mod security;
pub mod sso;

pub use security::{
    canonical_admin_action_payload, canonical_respawn_payload, canonical_teleport_payload,
    constant_time_eq, generate_ephemeral_session_key, hex_decode_32, hex_encode, hmac_sha256,
    sha256, CommandAuthProof, CommandVerifyError, SessionKeyRing, CLOCK_SKEW_TOLERANCE_MS,
    CMD_KIND_ADMIN_ACTION, CMD_KIND_RESPAWN, CMD_KIND_TELEPORT, DEFAULT_COMMAND_TTL_MS,
    KEY_ROTATION_GRACE_MS,
};
pub use sso::{
    generate_ed25519_keypair_pkcs8, hash_password_pbkdf2, public_key_b64_from_pkcs8,
    sign_sso_token, verify_password_pbkdf2, verify_sso_token, SsoClaims, SsoPublicKeyDto,
    SsoVerifyError, SSO_DEFAULT_TTL_MS, SSO_ISSUER, SSO_TOKEN_PREFIX,
};

use serde::{Deserialize, Serialize};
use thiserror::Error;
use uuid::Uuid;

/// Wire magic bytes ("RP6V") for length-prefixed binary frames.
pub const FRAME_MAGIC: [u8; 4] = *b"RP6V";

/// Current wire protocol version.
pub const PROTOCOL_VERSION: u16 = 1;

/// Maximum accepted frame payload size (1 MiB) to guard against malformed/DoS frames.
pub const MAX_FRAME_BYTES: usize = 1024 * 1024;

/// Maximum accepted single Proximity VoIP audio frame size (2 KiB, P1.6).
pub const MAX_VOICE_FRAME_BYTES: usize = 2048;

/// Proximity VoIP transmission mode (P1.6).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum VoiceMode {
    Whisper,
    #[default]
    Normal,
    Shout,
    Radio {
        channel: u32,
    },
}

impl VoiceMode {
    pub fn max_range_meters(self) -> Option<f32> {
        match self {
            VoiceMode::Whisper => Some(4.0),
            VoiceMode::Normal => Some(15.0),
            VoiceMode::Shout => Some(35.0),
            VoiceMode::Radio { .. } => None,
        }
    }

    pub fn label(self) -> String {
        match self {
            VoiceMode::Whisper => "Whisper".into(),
            VoiceMode::Normal => "Normal".into(),
            VoiceMode::Shout => "Shout".into(),
            VoiceMode::Radio { channel } => format!("Radio #{channel}"),
        }
    }
}

#[derive(Debug, Error)]
pub enum ProtocolError {
    #[error("frame too short: expected at least {expected} bytes, got {actual}")]
    FrameTooShort { expected: usize, actual: usize },
    #[error("invalid frame magic: {0:?}")]
    InvalidMagic([u8; 4]),
    #[error("incompatible protocol version: server={server}, client={client}")]
    IncompatibleVersion { server: u16, client: u16 },
    #[error("payload exceeds maximum size ({size} > {MAX_FRAME_BYTES})")]
    PayloadTooLarge { size: usize },
    #[error("truncated payload: expected {expected} bytes, got {actual}")]
    TruncatedPayload { expected: usize, actual: usize },
    #[error("unknown codec id: {0}")]
    UnknownCodec(u8),
    #[error("json serialization error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("msgpack encode error: {0}")]
    MsgPackEncode(#[from] rmp_serde::encode::Error),
    #[error("msgpack decode error: {0}")]
    MsgPackDecode(#[from] rmp_serde::decode::Error),
}

#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum FrameCodec {
    Json = 1,
    MsgPack = 2,
}

impl TryFrom<u8> for FrameCodec {
    type Error = ProtocolError;

    fn try_from(value: u8) -> Result<Self, Self::Error> {
        match value {
            1 => Ok(Self::Json),
            2 => Ok(Self::MsgPack),
            other => Err(ProtocolError::UnknownCodec(other)),
        }
    }
}

/// Negotiate protocol version compatibility.
pub fn negotiate_version(client_version: u16, server_version: u16) -> Result<u16, ProtocolError> {
    if client_version == server_version {
        Ok(server_version)
    } else {
        Err(ProtocolError::IncompatibleVersion {
            server: server_version,
            client: client_version,
        })
    }
}

/// Encode any serializable message into a versioned binary frame:
/// `[4B magic "RP6V"][2B version BE][1B codec][4B payload_len BE][payload...]`
pub fn encode_frame<T: Serialize>(msg: &T, codec: FrameCodec) -> Result<Vec<u8>, ProtocolError> {
    let payload = match codec {
        FrameCodec::Json => serde_json::to_vec(msg)?,
        FrameCodec::MsgPack => rmp_serde::to_vec_named(msg)?,
    };
    if payload.len() > MAX_FRAME_BYTES {
        return Err(ProtocolError::PayloadTooLarge { size: payload.len() });
    }
    let mut buf = Vec::with_capacity(11 + payload.len());
    buf.extend_from_slice(&FRAME_MAGIC);
    buf.extend_from_slice(&PROTOCOL_VERSION.to_be_bytes());
    buf.push(codec as u8);
    buf.extend_from_slice(&(payload.len() as u32).to_be_bytes());
    buf.extend_from_slice(&payload);
    Ok(buf)
}

/// Decode a versioned binary frame, validating magic, version, codec, and exact length.
pub fn decode_frame<T: for<'de> Deserialize<'de>>(bytes: &[u8]) -> Result<(u16, FrameCodec, T), ProtocolError> {
    const HEADER_LEN: usize = 11;
    if bytes.len() < HEADER_LEN {
        return Err(ProtocolError::FrameTooShort {
            expected: HEADER_LEN,
            actual: bytes.len(),
        });
    }
    let magic: [u8; 4] = bytes[0..4].try_into().unwrap();
    if magic != FRAME_MAGIC {
        return Err(ProtocolError::InvalidMagic(magic));
    }
    let version = u16::from_be_bytes([bytes[4], bytes[5]]);
    negotiate_version(version, PROTOCOL_VERSION)?;
    let codec = FrameCodec::try_from(bytes[6])?;
    let payload_len = u32::from_be_bytes([bytes[7], bytes[8], bytes[9], bytes[10]]) as usize;
    if payload_len > MAX_FRAME_BYTES {
        return Err(ProtocolError::PayloadTooLarge { size: payload_len });
    }
    let payload = &bytes[HEADER_LEN..];
    if payload.len() < payload_len {
        return Err(ProtocolError::TruncatedPayload {
            expected: payload_len,
            actual: payload.len(),
        });
    }
    let payload = &payload[..payload_len];
    let msg = match codec {
        FrameCodec::Json => serde_json::from_slice(payload)?,
        FrameCodec::MsgPack => rmp_serde::from_slice(payload)?,
    };
    Ok((version, codec, msg))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum AmbientSyncMode {
    /// Players, player vehicles, and server state synced; ambient NPCs/traffic stay local (max slots, lowest cost).
    #[default]
    LocalOnly,
    /// Ambient starts local; interacted/stolen vehicles, police, and combat NPCs promote to networked entities.
    HybridOnInteract,
    /// Full client-delegated OneSync ownership & migration for ambient population within spatial scope.
    FullOneSync,
}

impl AmbientSyncMode {
    pub fn from_str_opt(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "local" | "local_only" => Some(Self::LocalOnly),
            "hybrid" | "hybrid_on_interact" => Some(Self::HybridOnInteract),
            "onesync" | "full" | "full_onesync" => Some(Self::FullOneSync),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, Default)]
pub struct Vec3 {
    pub x: f32,
    pub y: f32,
    pub z: f32,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, Default)]
pub struct EntityTransform {
    pub position: Vec3,
    pub velocity: Vec3,
    pub heading: f32,
    pub on_foot: bool,
    pub vehicle_id: Option<u64>,
    #[serde(default)]
    pub seat_index: Option<i8>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CharacterDto {
    pub id: Uuid,
    pub account_id: Uuid,
    pub first_name: String,
    pub last_name: String,
    pub cash: i64,
    pub bank: i64,
    pub job_id: String,
    pub job_grade: u16,
    pub health: u16,
    pub armor: u16,
    pub transform: EntityTransform,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct InventoryItemDto {
    pub item_id: String,
    pub label: String,
    pub quantity: u32,
    pub weight_grams: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct InventoryDto {
    pub max_weight_grams: u32,
    pub items: Vec<InventoryItemDto>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChatChannel {
    Local,
    Me,
    Do,
    Ooc,
    System,
    Private,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChatMessage {
    pub channel: ChatChannel,
    pub sender_name: String,
    pub sender_character_id: Option<Uuid>,
    pub text: String,
    pub timestamp_ms: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct PlayerAppearanceState {
    pub model_hash: u32,
    #[serde(default)]
    pub apparel_hashes: Vec<u32>,
    #[serde(default)]
    pub version: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RemoteEntityState {
    pub entity_id: Uuid,
    pub display_name: String,
    pub transform: EntityTransform,
    pub health: u16,
    pub armor: u16,
    #[serde(default)]
    pub motion: PlayerMotionFlags,
    #[serde(default)]
    pub weapon_hash: u32,
    #[serde(default)]
    pub model_hash: u32,
    #[serde(default)]
    pub aim_target: Option<Vec3>,
    #[serde(default)]
    pub appearance: Option<PlayerAppearanceState>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RemoteVehicleState {
    pub net_id: u64,
    pub model_hash: u32,
    pub position: Vec3,
    pub velocity: Vec3,
    pub heading: f32,
    #[serde(default)]
    pub driver_entity_id: Option<Uuid>,
    #[serde(default)]
    pub occupants: Vec<(i8, Uuid)>,
    #[serde(default)]
    pub primary_color: Option<i32>,
    #[serde(default)]
    pub secondary_color: Option<i32>,
}

fn default_time_scale() -> f32 {
    1.0
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WorldEnvironmentState {
    pub hours: u8,
    pub minutes: u8,
    pub seconds: u8,
    pub weather: String,
    #[serde(default = "default_time_scale")]
    pub time_scale: f32,
    #[serde(default)]
    pub paused: bool,
}

impl Default for WorldEnvironmentState {
    fn default() -> Self {
        Self {
            hours: 12,
            minutes: 0,
            seconds: 0,
            weather: "EXTRASUNNY".into(),
            time_scale: 1.0,
            paused: false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WorldSnapshot {
    pub tick: u64,
    pub server_time_ms: i64,
    pub entities: Vec<RemoteEntityState>,
    #[serde(default)]
    pub vehicles: Vec<RemoteVehicleState>,
}

/// Core gamemode-agnostic lifecycle & gameplay callback kinds (CON-6).
/// Extensible via `GameEventKind::OnCustom` (`custom_name` + JSON `payload`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GameEventKind {
    OnStart,
    OnConnect,
    OnDisconnect,
    OnSpawn,
    OnDie,
    OnRespawn,
    OnTakeHit,
    OnTakeDamage,
    OnIdle,
    OnRagdoll,
    OnSwim,
    OnFly,
    OnJump,
    OnRun,
    OnSprint,
    OnShoot,
    OnEnterVehicle,
    OnExitVehicle,
    OnWantedLevelChange,
    OnWeaponChange,
    OnCustom,
}

impl GameEventKind {
    pub const ALL: &'static [GameEventKind] = &[
        GameEventKind::OnStart,
        GameEventKind::OnConnect,
        GameEventKind::OnDisconnect,
        GameEventKind::OnSpawn,
        GameEventKind::OnDie,
        GameEventKind::OnRespawn,
        GameEventKind::OnTakeHit,
        GameEventKind::OnTakeDamage,
        GameEventKind::OnIdle,
        GameEventKind::OnRagdoll,
        GameEventKind::OnSwim,
        GameEventKind::OnFly,
        GameEventKind::OnJump,
        GameEventKind::OnRun,
        GameEventKind::OnSprint,
        GameEventKind::OnShoot,
        GameEventKind::OnEnterVehicle,
        GameEventKind::OnExitVehicle,
        GameEventKind::OnWantedLevelChange,
        GameEventKind::OnWeaponChange,
        GameEventKind::OnCustom,
    ];

    pub fn as_str(&self) -> &'static str {
        match self {
            GameEventKind::OnStart => "on_start",
            GameEventKind::OnConnect => "on_connect",
            GameEventKind::OnDisconnect => "on_disconnect",
            GameEventKind::OnSpawn => "on_spawn",
            GameEventKind::OnDie => "on_die",
            GameEventKind::OnRespawn => "on_respawn",
            GameEventKind::OnTakeHit => "on_take_hit",
            GameEventKind::OnTakeDamage => "on_take_damage",
            GameEventKind::OnIdle => "on_idle",
            GameEventKind::OnRagdoll => "on_ragdoll",
            GameEventKind::OnSwim => "on_swim",
            GameEventKind::OnFly => "on_fly",
            GameEventKind::OnJump => "on_jump",
            GameEventKind::OnRun => "on_run",
            GameEventKind::OnSprint => "on_sprint",
            GameEventKind::OnShoot => "on_shoot",
            GameEventKind::OnEnterVehicle => "on_enter_vehicle",
            GameEventKind::OnExitVehicle => "on_exit_vehicle",
            GameEventKind::OnWantedLevelChange => "on_wanted_level_change",
            GameEventKind::OnWeaponChange => "on_weapon_change",
            GameEventKind::OnCustom => "on_custom",
        }
    }
}

/// In-game world clock (`CLOCK::GET_CLOCK_HOURS/MINUTES/SECONDS`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct WorldClockDto {
    pub hours: u8,
    pub minutes: u8,
    pub seconds: u8,
}

/// Live character animation, locomotion, combat, and vehicle state flags.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct PlayerMotionFlags {
    pub is_idle: bool,
    pub is_still: bool,
    pub is_stopped: bool,
    pub is_running: bool,
    pub is_sprinting: bool,
    pub is_jumping: bool,
    pub is_in_air: bool,
    pub is_swimming: bool,
    pub is_ragdoll: bool,
    pub is_shooting: bool,
    pub is_in_vehicle: bool,
    pub is_cutscene: bool,
}

/// Comprehensive live player & world telemetry snapshot streamed from Game Adapter -> Client Core -> Server.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct PlayerTelemetrySnapshot {
    pub position: Vec3,
    pub velocity: Vec3,
    pub speed_mps: f32,
    pub heading: f32,
    pub health: u16,
    pub armor: u16,
    pub wanted_level: u8,
    pub weapon_hash: u32,
    pub motion: PlayerMotionFlags,
    pub world_clock: WorldClockDto,
    #[serde(default)]
    pub ped_handle_hex: String,
    #[serde(default)]
    pub tick: u64,
    #[serde(default)]
    pub timestamp_ms: i64,
    /// CON-8 anti-cheat telemetry fields (backwards-compatible via serde(default)).
    #[serde(default)]
    pub is_invincible: bool,
    #[serde(default)]
    pub reported_cash: Option<i64>,
    #[serde(default)]
    pub vehicle_model_hash: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WantedLevelEventData {
    pub old_level: u8,
    pub new_level: u8,
    pub position: Vec3,
    #[serde(default)]
    pub ped_handle: i32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WeaponChangeEventData {
    pub old_weapon_hash: u32,
    pub new_weapon_hash: u32,
    pub position: Vec3,
    #[serde(default)]
    pub ped_handle: i32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct VehicleEventData {
    pub in_vehicle: bool,
    pub position: Vec3,
    pub heading: f32,
    #[serde(default)]
    pub ped_handle: i32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CharacterStateEventData {
    pub position: Vec3,
    pub heading: f32,
    pub state: String,
    #[serde(default)]
    pub ped_handle: i32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SpawnEventData {
    pub position: Vec3,
    pub heading: f32,
    pub health: u16,
    pub armor: u16,
    #[serde(default)]
    pub ped_handle: i32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HitEventData {
    pub total_damage: u16,
    pub new_health: u16,
    pub new_armor: u16,
    pub position: Vec3,
    #[serde(default)]
    pub body_part: i32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DamageEventData {
    pub health_loss: u16,
    pub armor_loss: u16,
    pub new_health: u16,
    pub new_armor: u16,
    pub fatal: bool,
    pub position: Vec3,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DeathEventData {
    pub position: Vec3,
    pub last_health: u16,
    pub last_armor: u16,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DisconnectEventData {
    pub reason: String,
}

/// Game-independent callback/event envelope routed across Game Adapter -> Client Core -> Server -> NUI (CON-6).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GameEvent {
    pub event_id: Uuid,
    pub kind: GameEventKind,
    #[serde(default)]
    pub custom_name: Option<String>,
    #[serde(default)]
    pub source_session_id: Option<Uuid>,
    #[serde(default)]
    pub source_character_id: Option<Uuid>,
    pub timestamp_ms: i64,
    #[serde(default)]
    pub payload: serde_json::Value,
}

impl GameEvent {
    pub fn new(kind: GameEventKind, timestamp_ms: i64, payload: serde_json::Value) -> Self {
        Self {
            event_id: Uuid::new_v4(),
            kind,
            custom_name: None,
            source_session_id: None,
            source_character_id: None,
            timestamp_ms,
            payload,
        }
    }

    pub fn with_typed_payload<T: Serialize>(
        kind: GameEventKind,
        timestamp_ms: i64,
        data: &T,
    ) -> Result<Self, serde_json::Error> {
        Ok(Self::new(kind, timestamp_ms, serde_json::to_value(data)?))
    }

    pub fn custom(
        name: impl Into<String>,
        timestamp_ms: i64,
        payload: serde_json::Value,
    ) -> Self {
        Self {
            event_id: Uuid::new_v4(),
            kind: GameEventKind::OnCustom,
            custom_name: Some(name.into()),
            source_session_id: None,
            source_character_id: None,
            timestamp_ms,
            payload,
        }
    }

    pub fn event_name(&self) -> &str {
        if self.kind == GameEventKind::OnCustom {
            self.custom_name.as_deref().unwrap_or("on_custom")
        } else {
            self.kind.as_str()
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ClientMessage {
    Hello {
        protocol_version: u16,
        adapter_name: String,
        build_tag: String,
    },
    Authenticate {
        username: String,
        token: String,
    },
    CreateCharacter {
        first_name: String,
        last_name: String,
    },
    SelectCharacter {
        character_id: Uuid,
    },
    UpdateTransform {
        transform: EntityTransform,
        health: u16,
        armor: u16,
        #[serde(default)]
        motion: PlayerMotionFlags,
        #[serde(default)]
        weapon_hash: u32,
        #[serde(default)]
        model_hash: u32,
        #[serde(default)]
        aim_target: Option<Vec3>,
    },
    UpdateTelemetry(PlayerTelemetrySnapshot),
    UpdateVehicle(RemoteVehicleState),
    /// P1.2: Client requests synced character model + apparel hashes (validated against server catalog).
    UpdateAppearance(PlayerAppearanceState),
    /// P1.1: Client reports a PvP combat hit; server validates range, alive state & damage authoritatively.
    ReportCombatHit {
        target_entity_id: Uuid,
        weapon_hash: u32,
        damage: u16,
        #[serde(default)]
        headshot: bool,
        #[serde(default)]
        hit_pos: Vec3,
    },
    SendChat {
        text: String,
    },
    ResourceEvent {
        resource: String,
        event: String,
        payload: serde_json::Value,
    },
    GameEvent(GameEvent),
    /// P1.6: Tune client's active VoIP radio channel (None = leave radio).
    SetVoiceChannel {
        radio_channel: Option<u32>,
    },
    /// P1.6: Proximity / Radio VoIP frame from speaker (<= 2 KiB).
    VoiceFrame {
        seq: u32,
        mode: VoiceMode,
        codec: String,
        payload: Vec<u8>,
    },
    /// In-game GTA V-style Admin Trainer invocation. Strictly verified server-side against
    /// `session.is_admin == true`; any unauthorized non-admin invocation triggers instant `AC-ADMIN-01` ban.
    AdminInvoke {
        #[serde(default)]
        target_session_id: Option<Uuid>,
        command: AdminInvokeCommand,
    },
    Ping {
        nonce: u64,
    },
}

/// Gamemode-agnostic admin/debug state-mutation commands dispatched from `sixm-server`
/// to any connected client adapter (`ServerMessage::AdminCommand`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum AdminAction {
    SetHealth {
        health: u16,
    },
    /// Authoritative in-game ped cash sync (`PED::SET_PED_MONEY`).
    SetCash {
        amount: i32,
    },
    ApplyDamage {
        health_damage: u16,
        armor_damage: u16,
    },
    SetInvincible {
        invincible: bool,
    },
    SetClockTime {
        hours: u8,
        minutes: u8,
        seconds: u8,
    },
    ClearWantedLevel,
    SetWantedDisabled {
        disabled: bool,
    },
    SetMaxWantedLevel {
        max_level: u8,
    },
    SetCurrentWeapon {
        weapon_hash: u32,
        #[serde(default = "default_true")]
        equip_now: bool,
    },
    TaskJump,
    SetVelocity {
        velocity: Vec3,
    },
    FreezePosition {
        frozen: bool,
    },
    ClearTasks,
    /// Spawn a vehicle near target coordinates with optional tuning mods, colours, and livery.
    SpawnVehicle {
        model_hash: u32,
        position: Vec3,
        #[serde(default)]
        heading: f32,
        #[serde(default)]
        mod_kit: Option<i32>,
        #[serde(default)]
        mod_hashes: Vec<u32>,
        #[serde(default)]
        primary_colour: Option<i32>,
        #[serde(default)]
        secondary_colour: Option<i32>,
        #[serde(default)]
        livery: Option<i32>,
        #[serde(default = "default_true")]
        delete_previous: bool,
        #[serde(default)]
        probe_id: Option<String>,
    },
    /// Delete the last admin-spawned vehicle.
    /// P1 live NPC spawner: spawn any ped/NPC at given coords (with optional weapon) using verified 12-slot CreatePedWithFlags ABI.
    SpawnPed {
        model_hash: u32,
        position: Vec3,
        #[serde(default)]
        heading: f32,
        #[serde(default)]
        weapon_hash: Option<u32>,
        #[serde(default)]
        probe_id: Option<String>,
    },
    DeleteSpawnedVehicle,
    /// Give/equip a weapon with optional `weaponmod_*` attachment hashes.
    GiveWeaponWithMods {
        weapon_hash: u32,
        #[serde(default = "default_ammo")]
        ammo: i32,
        #[serde(default)]
        attachment_hashes: Vec<u32>,
        #[serde(default = "default_true")]
        equip_now: bool,
        #[serde(default)]
        probe_id: Option<String>,
    },
    /// Equip one or more `garment_*` / jewelry / accessory item hashes via outfit collection.
    EquipApparel {
        item_hashes: Vec<u32>,
        #[serde(default)]
        probe_id: Option<String>,
    },
    /// Suppress single-player story missions, mission HUD, loading screens, and temperament triggers.
    SetMissionsSuppressed {
        #[serde(default = "default_true")]
        suppressed: bool,
        #[serde(default = "default_true")]
        hide_mission_hud: bool,
        #[serde(default = "default_true")]
        suppress_temperament: bool,
    },
    /// Enumerate all active script threads `(thread_id, script_hash)` and emit `script_threads` event.
    ListScriptThreads,
    /// Terminate a running script thread (`graceful=true` calls `_REQUEST_THREAD_EXIT`, else `TERMINATE_THREAD`).
    TerminateScriptThread {
        thread_id: i32,
        #[serde(default = "default_true")]
        graceful: bool,
    },
    /// Enable or disable an entire map blip category via `MAP::_SET_BLIP_TYPE_ENABLED`.
    SetBlipTypeEnabled {
        blip_type: i32,
        enabled: bool,
    },
    /// Read live mobile phone state, model hash, mode, and native SMS slot count (`phone_state` event).
    ReadPhoneState,
    /// Set physical mobile phone state/mode or destroy phone entity for local ped.
    SetPhoneState {
        #[serde(default)]
        state: Option<i32>,
        #[serde(default)]
        mode: Option<i32>,
        #[serde(default)]
        destroy: bool,
    },
    /// Spawn a weapon object directly on the ground at `position` (`WEAPON::_CREATE_WEAPON_OBJECT_ASYNC`).
    SpawnGroundWeapon {
        weapon_hash: u32,
        position: Vec3,
        #[serde(default)]
        rotation: Vec3,
        #[serde(default)]
        probe_id: Option<String>,
    },
    /// Spawn an interactive world prop/ball/kit item at `position` (`OBJECT::CREATE_OBJECT` or `_CREATE_KIT_OBJECT_ASYNC`).
    SpawnWorldObject {
        model_hash: u64,
        position: Vec3,
        #[serde(default = "default_true")]
        dynamic: bool,
        #[serde(default)]
        is_kit_item: bool,
        #[serde(default)]
        probe_id: Option<String>,
    },
    /// Spawn a lootable pickup at `position` (`OBJECT::CREATE_PICKUP`).
    SpawnPickup {
        pickup_hash: u32,
        position: Vec3,
        #[serde(default = "default_ammo")]
        amount: i32,
        #[serde(default)]
        probe_id: Option<String>,
    },
    /// Mutate character stats / attributes / temperament (`PED::SET_PED_MAX_HEALTH`, `_FORCE_SET_PED_ARMOUR_ON_BODY_PART`, `CHANGE_PED_STAMINA`, `PLAYER::_SET_STORY_CHARACTER_TEMPERAMENT_VALUE`).
    SetCharacterStats {
        #[serde(default)]
        max_health: Option<i32>,
        #[serde(default)]
        armour: Option<f32>,
        #[serde(default)]
        stamina_delta: Option<f32>,
        #[serde(default)]
        temperament: Option<f32>,
        #[serde(default)]
        character_hash: u32,
        #[serde(default)]
        probe_id: Option<String>,
    },
    /// Change local player's ped model / skin (`STREAMING::REQUEST_MODEL` + `PLAYER::SET_PLAYER_MODEL`).
    SetPlayerModel {
        model_hash: u32,
    },
    /// Mutate Jason<->Lucia protagonist relationship and/or inter-character relationship groups (`PLAYER::_SET_RELATIONSHIP_VALUE`, `_SET_RELATIONSHIP_STATE`, `PERSCHAR::_SET_PERSCHAR_RELATIONSHIP_SCORE`, `PED::SET_RELATIONSHIP_BETWEEN_GROUPS`).
    SetRelationship {
        #[serde(default)]
        level: Option<i32>,
        #[serde(default)]
        state: Option<i32>,
        #[serde(default)]
        perschar_hash: Option<u32>,
        #[serde(default)]
        perschar_score: Option<i32>,
        #[serde(default)]
        group_relationship: Option<i32>,
        #[serde(default)]
        group1_hash: Option<u32>,
        #[serde(default)]
        group2_hash: Option<u32>,
        #[serde(default)]
        probe_id: Option<String>,
    },
}

fn default_ammo() -> i32 {
    120
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct KillFeedEntry {
    pub killer_entity_id: Uuid,
    pub killer_name: String,
    pub victim_entity_id: Uuid,
    pub victim_name: String,
    pub weapon_hash: u32,
    pub headshot: bool,
    pub timestamp_ms: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ServerMessage {
    Welcome {
        protocol_version: u16,
        server_name: String,
        tick_rate_hz: u16,
        #[serde(default)]
        ambient_sync_mode: AmbientSyncMode,
        /// CON-8: Assigned session id + ephemeral HMAC-SHA256 signing key & epoch.
        #[serde(default)]
        session_id: Option<Uuid>,
        #[serde(default)]
        session_key_hex: Option<String>,
        #[serde(default)]
        key_epoch: u32,
        /// Authoritative world clock & weather on connect (P0).
        #[serde(default)]
        world_environment: Option<WorldEnvironmentState>,
    },
    /// Authoritative world clock & weather broadcast to all sessions (P0).
    WorldEnvironment(WorldEnvironmentState),
    /// CON-8: Dynamic per-session key rotation notification.
    KeyRotate {
        key_epoch: u32,
        new_key_hex: String,
        issued_at_ms: i64,
    },
    AuthResult {
        ok: bool,
        account_id: Option<Uuid>,
        characters: Vec<CharacterDto>,
        error: Option<String>,
        #[serde(default)]
        is_admin: bool,
    },
    /// Server-authoritative admin privilege, connected player roster & custom spawn points
    /// pushed exclusively to `is_admin == true` sessions (or `is_admin: false` with empty lists on revoke).
    AdminStateSync {
        is_admin: bool,
        #[serde(default)]
        players: Vec<AdminPlayerSummaryDto>,
        #[serde(default)]
        spawn_points: Vec<CustomSpawnPointDto>,
        #[serde(default)]
        last_notice: Option<String>,
    },
    CharacterSelected {
        character: CharacterDto,
        inventory: InventoryDto,
    },
    CharacterUpdated {
        character: CharacterDto,
        inventory: InventoryDto,
    },
    WorldSnapshot(WorldSnapshot),
    /// P1.1: Authoritative PvP hit result sent to attacker & victim.
    CombatHitApplied {
        attacker_id: Uuid,
        victim_id: Uuid,
        weapon_hash: u32,
        damage: u16,
        new_health: u16,
        new_armor: u16,
        fatal: bool,
    },
    /// P1.1: Broadcast killfeed entry on fatal PvP elimination.
    KillFeed(KillFeedEntry),
    /// P1.1: CON-8 signed authoritative hospital respawn command.
    RespawnCommand {
        position: Vec3,
        heading: f32,
        health: u16,
        #[serde(default)]
        auth: Option<CommandAuthProof>,
    },
    ChatBroadcast(ChatMessage),
    ResourceEvent {
        resource: String,
        event: String,
        payload: serde_json::Value,
    },
    GameEvent(GameEvent),
    Teleport {
        #[serde(default)]
        target_entity_id: Option<Uuid>,
        position: Vec3,
        #[serde(default)]
        heading: Option<f32>,
        #[serde(default)]
        wait_for_idle: bool,
        #[serde(default)]
        auth: Option<CommandAuthProof>,
    },
    AdminCommand {
        #[serde(default)]
        target_entity_id: Option<Uuid>,
        action: AdminAction,
        #[serde(default)]
        auth: Option<CommandAuthProof>,
    },
    /// P1.6: Spatially attenuated Proximity / Radio VoIP frame delivered to audible listeners.
    VoiceFrame {
        speaker_id: Uuid,
        speaker_name: String,
        mode: VoiceMode,
        gain: f32,
        pan: f32,
        seq: u32,
        codec: String,
        payload: Vec<u8>,
    },
    Error {
        code: String,
        message: String,
    },
    Pong {
        nonce: u64,
        server_time_ms: i64,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ScoreboardPlayerDto {
    pub entity_id: Uuid,
    pub display_name: String,
    pub job_id: String,
    pub ping_ms: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CustomSpawnPointDto {
    pub id: Uuid,
    pub name: String,
    pub category: String,
    pub position: Vec3,
    pub heading: f32,
    pub created_by: String,
    pub created_at_ms: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AdminPlayerSummaryDto {
    pub session_id: Uuid,
    pub username: String,
    pub display_name: String,
    pub is_admin: bool,
    pub health: u16,
    pub armor: u16,
    pub position: Vec3,
    pub heading: f32,
}

/// Admin actions invocable from the in-game GTA V-style Admin Trainer overlay by `is_admin == true` sessions.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum AdminInvokeCommand {
    SetWeather { weather: String },
    SetClock { hours: u8, minutes: u8, seconds: u8 },
    SetInvincible { invincible: bool },
    SetHealth { health: u16, armor: Option<u16> },
    SetWanted { level: u8 },
    SetMoney { amount: i64 },
    Teleport { position: Vec3, heading: Option<f32> },
    SpawnVehicle { model: String },
    DeleteVehicle,
    GiveWeapon { weapon: String, ammo: i32 },
    SpawnGroundWeapon { weapon: String },
    SpawnObject { model: String, dynamic: bool },
    SpawnPickup { pickup: String, amount: i32 },
    SpawnPed { species: String },
    SetCharacterStats {
        max_health: Option<i32>,
        armour: Option<f32>,
        stamina_delta: Option<f32>,
        temperament: Option<f32>,
    },
    SetRelationship { level: Option<i32>, state: Option<i32> },
    SaveSpawnPoint {
        name: String,
        category: String,
        position: Option<Vec3>,
        heading: Option<f32>,
    },
    DeleteSpawnPoint { id: Uuid },
    TeleportToSpawnPoint { id: Uuid },
    RefreshAdminState,
}

/// 3D-projected floating overhead nameplate for remote players, NPCs, and bots (strictly excludes local player).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProjectedNameplateDto {
    pub entity_id: Uuid,
    pub display_name: String,
    /// Normalized viewport X in `[0.0, 1.0]` (0 = left, 1 = right).
    pub screen_x: f32,
    /// Normalized viewport Y in `[0.0, 1.0]` (0 = top, 1 = bottom).
    pub screen_y: f32,
    pub distance_m: f32,
    pub health: u16,
    pub is_bot: bool,
}

/// Local IPC envelope between Rust `sixm-client-core` and the FiveM-style HTML/CSS/TS NUI overlay.
/// Strictly presentation/UI events — all client gameplay logic stays in Rust.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum NuiEnvelope {
    /// Rust -> NUI: update HUD & player status
    HudState {
        connected: bool,
        adapter_name: String,
        character: Option<CharacterDto>,
        inventory: Option<InventoryDto>,
        nearby_count: usize,
        ping_ms: u32,
    },
    /// Rust -> NUI: deliver chat message to overlay
    ChatLine(ChatMessage),
    /// Rust -> NUI: deliver character list for selection UI
    CharacterList {
        account_id: Uuid,
        characters: Vec<CharacterDto>,
    },
    /// Rust -> NUI: custom resource UI message (FiveM `SendNUIMessage` equivalent)
    ResourceUi {
        resource: String,
        action: String,
        data: serde_json::Value,
    },
    /// Rust -> NUI: game lifecycle / combat / custom callback event (CON-6)
    GameEvent {
        event: GameEvent,
    },
    /// Rust -> NUI: PvP killfeed entry (P1.1)
    KillFeed(KillFeedEntry),
    /// Rust -> NUI: live player scoreboard snapshot (P1.5)
    Scoreboard {
        players: Vec<ScoreboardPlayerDto>,
    },
    /// Rust -> NUI: mount sandboxed third-party resource UI iframe (P1.5)
    MountResourceFrame {
        resource: String,
        url: String,
    },
    /// Rust -> NUI: proximity VoIP talking/mode indicator (P1.6)
    VoiceState {
        talking: bool,
        mode: String,
        active_speakers: Vec<String>,
    },
    /// Rust -> NUI: 3D-projected floating overhead nameplates for remote players/NPCs/bots (excludes local player)
    Nameplates {
        entries: Vec<ProjectedNameplateDto>,
    },
    /// Rust -> NUI: server-authoritative admin privilege & trainer data (when `is_admin == false`, trainer MUST NOT render)
    AdminState {
        is_admin: bool,
        #[serde(default)]
        players: Vec<AdminPlayerSummaryDto>,
        #[serde(default)]
        spawn_points: Vec<CustomSpawnPointDto>,
        #[serde(default)]
        last_notice: Option<String>,
    },
    /// NUI -> Rust: admin trainer command (relayed to server `ClientMessage::AdminInvoke`)
    AdminInvoke {
        #[serde(default)]
        target_session_id: Option<Uuid>,
        command: AdminInvokeCommand,
    },
    /// NUI -> Rust: player submitted chat/command from overlay
    SubmitChat {
        text: String,
    },
    /// NUI -> Rust: player selected or created a character from overlay
    RequestSelectCharacter {
        character_id: Uuid,
    },
    RequestCreateCharacter {
        first_name: String,
        last_name: String,
    },
    /// NUI -> Rust: toggle NUI input focus
    SetFocus {
        has_focus: bool,
        has_cursor: bool,
    },
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_client_msg() -> ClientMessage {
        ClientMessage::UpdateTransform {
            transform: EntityTransform {
                position: Vec3 {
                    x: 120.5,
                    y: -340.25,
                    z: 28.0,
                },
                velocity: Vec3 {
                    x: 1.0,
                    y: 0.0,
                    z: 0.0,
                },
                heading: 90.0,
                on_foot: true,
                vehicle_id: None,
                seat_index: None,
            },
            health: 100,
            armor: 50,
            motion: PlayerMotionFlags::default(),
            weapon_hash: 0,
            model_hash: 0,
            aim_target: None,
        }
    }

    #[test]
    fn roundtrip_json_and_msgpack_frames() {
        let msg = sample_client_msg();

        let json_frame = encode_frame(&msg, FrameCodec::Json).expect("json encode");
        let (v1, c1, decoded1): (u16, FrameCodec, ClientMessage) =
            decode_frame(&json_frame).expect("json decode");
        assert_eq!(v1, PROTOCOL_VERSION);
        assert_eq!(c1, FrameCodec::Json);
        assert_eq!(decoded1, msg);

        let mp_frame = encode_frame(&msg, FrameCodec::MsgPack).expect("msgpack encode");
        let (v2, c2, decoded2): (u16, FrameCodec, ClientMessage) =
            decode_frame(&mp_frame).expect("msgpack decode");
        assert_eq!(v2, PROTOCOL_VERSION);
        assert_eq!(c2, FrameCodec::MsgPack);
        assert_eq!(decoded2, msg);
    }

    #[test]
    fn version_negotiation_rejects_mismatch() {
        assert_eq!(negotiate_version(PROTOCOL_VERSION, PROTOCOL_VERSION).unwrap(), PROTOCOL_VERSION);
        let err = negotiate_version(PROTOCOL_VERSION + 1, PROTOCOL_VERSION).unwrap_err();
        assert!(matches!(err, ProtocolError::IncompatibleVersion { .. }));
    }

    #[test]
    fn rejects_malformed_frames() {
        // Too short
        assert!(matches!(
            decode_frame::<ClientMessage>(&[0, 1, 2]),
            Err(ProtocolError::FrameTooShort { .. })
        ));

        // Bad magic
        let mut frame = encode_frame(&sample_client_msg(), FrameCodec::Json).unwrap();
        frame[0] = b'X';
        assert!(matches!(
            decode_frame::<ClientMessage>(&frame),
            Err(ProtocolError::InvalidMagic(_))
        ));

        // Bad version
        let mut frame = encode_frame(&sample_client_msg(), FrameCodec::Json).unwrap();
        frame[4..6].copy_from_slice(&(PROTOCOL_VERSION + 5).to_be_bytes());
        assert!(matches!(
            decode_frame::<ClientMessage>(&frame),
            Err(ProtocolError::IncompatibleVersion { .. })
        ));

        // Unknown codec
        let mut frame = encode_frame(&sample_client_msg(), FrameCodec::Json).unwrap();
        frame[6] = 99;
        assert!(matches!(
            decode_frame::<ClientMessage>(&frame),
            Err(ProtocolError::UnknownCodec(99))
        ));

        // Truncated payload
        let mut frame = encode_frame(&sample_client_msg(), FrameCodec::Json).unwrap();
        frame.pop();
        assert!(matches!(
            decode_frame::<ClientMessage>(&frame),
            Err(ProtocolError::TruncatedPayload { .. })
        ));
    }

    #[test]
    fn nui_envelope_json_roundtrip() {
        let env = NuiEnvelope::ChatLine(ChatMessage {
            channel: ChatChannel::Me,
            sender_name: "Jason Duval".into(),
            sender_character_id: Some(Uuid::new_v4()),
            text: "checks his watch".into(),
            timestamp_ms: 1_766_600_000_000,
        });
        let raw = serde_json::to_string(&env).unwrap();
        let parsed: NuiEnvelope = serde_json::from_str(&raw).unwrap();
        assert_eq!(env, parsed);
    }

    #[test]
    fn game_event_all_kinds_roundtrip_json_and_msgpack() {
        let pos = Vec3 {
            x: 100.0,
            y: -200.0,
            z: 25.5,
        };
        let samples = vec![
            GameEvent::new(GameEventKind::OnStart, 1, serde_json::json!({ "adapter": "sixm-adapter-vodka" })),
            GameEvent::new(GameEventKind::OnConnect, 2, serde_json::json!({ "username": "jason" })),
            GameEvent::with_typed_payload(
                GameEventKind::OnDisconnect,
                3,
                &DisconnectEventData { reason: "quit".into() },
            )
            .unwrap(),
            GameEvent::with_typed_payload(
                GameEventKind::OnSpawn,
                4,
                &SpawnEventData { position: pos, heading: 90.0, health: 100, armor: 50, ped_handle: 42 },
            )
            .unwrap(),
            GameEvent::with_typed_payload(
                GameEventKind::OnTakeHit,
                5,
                &HitEventData { total_damage: 15, new_health: 100, new_armor: 35, position: pos, body_part: 0 },
            )
            .unwrap(),
            GameEvent::with_typed_payload(
                GameEventKind::OnTakeDamage,
                6,
                &DamageEventData { health_loss: 20, armor_loss: 5, new_health: 80, new_armor: 30, fatal: false, position: pos },
            )
            .unwrap(),
            GameEvent::with_typed_payload(
                GameEventKind::OnDie,
                7,
                &DeathEventData { position: pos, last_health: 80, last_armor: 30 },
            )
            .unwrap(),
            GameEvent::with_typed_payload(
                GameEventKind::OnRespawn,
                8,
                &SpawnEventData { position: pos, heading: 0.0, health: 100, armor: 0, ped_handle: 43 },
            )
            .unwrap(),
            GameEvent::with_typed_payload(
                GameEventKind::OnIdle,
                9,
                &CharacterStateEventData { position: pos, heading: 0.0, state: "idle".into(), ped_handle: 43 },
            )
            .unwrap(),
            GameEvent::with_typed_payload(
                GameEventKind::OnRagdoll,
                10,
                &CharacterStateEventData { position: pos, heading: 0.0, state: "ragdoll".into(), ped_handle: 43 },
            )
            .unwrap(),
            GameEvent::with_typed_payload(
                GameEventKind::OnSwim,
                11,
                &CharacterStateEventData { position: pos, heading: 0.0, state: "swim".into(), ped_handle: 43 },
            )
            .unwrap(),
            GameEvent::with_typed_payload(
                GameEventKind::OnFly,
                12,
                &CharacterStateEventData { position: pos, heading: 0.0, state: "fly".into(), ped_handle: 43 },
            )
            .unwrap(),
            GameEvent::with_typed_payload(
                GameEventKind::OnJump,
                13,
                &CharacterStateEventData { position: pos, heading: 0.0, state: "jump".into(), ped_handle: 43 },
            )
            .unwrap(),
            GameEvent::with_typed_payload(
                GameEventKind::OnRun,
                14,
                &CharacterStateEventData { position: pos, heading: 0.0, state: "run".into(), ped_handle: 43 },
            )
            .unwrap(),
            GameEvent::with_typed_payload(
                GameEventKind::OnSprint,
                15,
                &CharacterStateEventData { position: pos, heading: 0.0, state: "sprint".into(), ped_handle: 43 },
            )
            .unwrap(),
            GameEvent::with_typed_payload(
                GameEventKind::OnShoot,
                16,
                &CharacterStateEventData { position: pos, heading: 0.0, state: "shoot".into(), ped_handle: 43 },
            )
            .unwrap(),
            GameEvent::with_typed_payload(
                GameEventKind::OnEnterVehicle,
                17,
                &VehicleEventData { in_vehicle: true, position: pos, heading: 0.0, ped_handle: 43 },
            )
            .unwrap(),
            GameEvent::with_typed_payload(
                GameEventKind::OnExitVehicle,
                18,
                &VehicleEventData { in_vehicle: false, position: pos, heading: 0.0, ped_handle: 43 },
            )
            .unwrap(),
            GameEvent::with_typed_payload(
                GameEventKind::OnWantedLevelChange,
                19,
                &WantedLevelEventData { old_level: 0, new_level: 2, position: pos, ped_handle: 43 },
            )
            .unwrap(),
            GameEvent::with_typed_payload(
                GameEventKind::OnWeaponChange,
                20,
                &WeaponChangeEventData { old_weapon_hash: 0, new_weapon_hash: 0x1B06D571, position: pos, ped_handle: 43 },
            )
            .unwrap(),
            GameEvent::custom("player:bank_heist_started", 21, serde_json::json!({ "vault": "vice_central" })),
        ];
        assert_eq!(samples.len(), GameEventKind::ALL.len());

        for ev in samples {
            // ClientMessage round-trip (JSON + MsgPack)
            let c_msg = ClientMessage::GameEvent(ev.clone());
            let c_json = encode_frame(&c_msg, FrameCodec::Json).unwrap();
            let (_, _, c_dec_json): (u16, FrameCodec, ClientMessage) = decode_frame(&c_json).unwrap();
            assert_eq!(c_dec_json, c_msg);

            let c_mp = encode_frame(&c_msg, FrameCodec::MsgPack).unwrap();
            let (_, _, c_dec_mp): (u16, FrameCodec, ClientMessage) = decode_frame(&c_mp).unwrap();
            assert_eq!(c_dec_mp, c_msg);

            // ServerMessage round-trip (MsgPack)
            let s_msg = ServerMessage::GameEvent(ev.clone());
            let s_mp = encode_frame(&s_msg, FrameCodec::MsgPack).unwrap();
            let (_, _, s_dec): (u16, FrameCodec, ServerMessage) = decode_frame(&s_mp).unwrap();
            assert_eq!(s_dec, s_msg);

            // NuiEnvelope round-trip (JSON)
            let nui = NuiEnvelope::GameEvent { event: ev.clone() };
            let nui_raw = serde_json::to_string(&nui).unwrap();
            let nui_dec: NuiEnvelope = serde_json::from_str(&nui_raw).unwrap();
            assert_eq!(nui_dec, nui);
        }
    }
}
