use serde::{Deserialize, Serialize};
use thiserror::Error;
use uuid::Uuid;

/// Wire magic bytes ("RP6V") for length-prefixed binary frames.
pub const FRAME_MAGIC: [u8; 4] = *b"RP6V";

/// Current wire protocol version.
pub const PROTOCOL_VERSION: u16 = 1;

/// Maximum accepted frame payload size (1 MiB) to guard against malformed/DoS frames.
pub const MAX_FRAME_BYTES: usize = 1024 * 1024;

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

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RemoteEntityState {
    pub entity_id: Uuid,
    pub display_name: String,
    pub transform: EntityTransform,
    pub health: u16,
    pub armor: u16,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WorldSnapshot {
    pub tick: u64,
    pub server_time_ms: i64,
    pub entities: Vec<RemoteEntityState>,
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
    },
    SendChat {
        text: String,
    },
    ResourceEvent {
        resource: String,
        event: String,
        payload: serde_json::Value,
    },
    Ping {
        nonce: u64,
    },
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
    },
    AuthResult {
        ok: bool,
        account_id: Option<Uuid>,
        characters: Vec<CharacterDto>,
        error: Option<String>,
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
    ChatBroadcast(ChatMessage),
    ResourceEvent {
        resource: String,
        event: String,
        payload: serde_json::Value,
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
            },
            health: 100,
            armor: 50,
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
}
