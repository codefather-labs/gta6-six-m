use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// Pure-Rust FIPS 180-4 SHA-256 (zero external crypto dependencies).
pub fn sha256(data: &[u8]) -> [u8; 32] {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];

    let bit_len = (data.len() as u64) * 8;
    let mut padded = Vec::with_capacity(data.len() + 72);
    padded.extend_from_slice(data);
    padded.push(0x80);
    while (padded.len() % 64) != 56 {
        padded.push(0);
    }
    padded.extend_from_slice(&bit_len.to_be_bytes());

    for chunk in padded.chunks_exact(64) {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([
                chunk[i * 4],
                chunk[i * 4 + 1],
                chunk[i * 4 + 2],
                chunk[i * 4 + 3],
            ]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let t1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(maj);

            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(t1);
            d = c;
            c = b;
            b = a;
            a = t1.wrapping_add(t2);
        }
        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
        h[5] = h[5].wrapping_add(f);
        h[6] = h[6].wrapping_add(g);
        h[7] = h[7].wrapping_add(hh);
    }

    let mut out = [0u8; 32];
    for (i, word) in h.iter().enumerate() {
        out[i * 4..i * 4 + 4].copy_from_slice(&word.to_be_bytes());
    }
    out
}

/// Pure-Rust RFC 2104 HMAC-SHA256.
pub fn hmac_sha256(key: &[u8], msg: &[u8]) -> [u8; 32] {
    let mut k_block = [0u8; 64];
    if key.len() > 64 {
        let hashed = sha256(key);
        k_block[..32].copy_from_slice(&hashed);
    } else {
        k_block[..key.len()].copy_from_slice(key);
    }

    let mut inner = Vec::with_capacity(64 + msg.len());
    for b in k_block {
        inner.push(b ^ 0x36);
    }
    inner.extend_from_slice(msg);
    let inner_hash = sha256(&inner);

    let mut outer = [0u8; 64 + 32];
    for (i, b) in k_block.iter().enumerate() {
        outer[i] = b ^ 0x5c;
    }
    outer[64..].copy_from_slice(&inner_hash);
    sha256(&outer)
}

pub fn hex_encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        use std::fmt::Write;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

pub fn hex_decode_32(hex: &str) -> Option<[u8; 32]> {
    if hex.len() != 64 {
        return None;
    }
    let mut out = [0u8; 32];
    for i in 0..32 {
        out[i] = u8::from_str_radix(&hex[i * 2..i * 2 + 2], 16).ok()?;
    }
    Some(out)
}

/// Constant-time equality comparison for cryptographic MAC tags & tokens.
pub fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

/// Generate a fresh 256-bit ephemeral session key using OS-backed UUIDv4 CSPRNG entropy mixed via SHA-256.
pub fn generate_ephemeral_session_key() -> [u8; 32] {
    let u1 = Uuid::new_v4();
    let u2 = Uuid::new_v4();
    let u3 = Uuid::new_v4();
    let mut buf = [0u8; 48];
    buf[0..16].copy_from_slice(u1.as_bytes());
    buf[16..32].copy_from_slice(u2.as_bytes());
    buf[32..48].copy_from_slice(u3.as_bytes());
    sha256(&buf)
}

/// Cryptographic proof attached to privileged `ServerMessage::AdminCommand` & `Teleport` frames (CON-8).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommandAuthProof {
    pub key_epoch: u32,
    pub seq: u64,
    pub issued_at_ms: i64,
    pub expires_at_ms: i64,
    pub signature_hex: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CommandVerifyError {
    MissingProof,
    NoActiveKey,
    UnknownEpoch { got: u32, expected: u32 },
    ReplayDetected { got: u64, last: u64 },
    InvalidTtl,
    Expired { now_ms: i64, expires_at_ms: i64 },
    InvalidSignature,
}

impl std::fmt::Display for CommandVerifyError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::MissingProof => write!(f, "missing CommandAuthProof"),
            Self::NoActiveKey => write!(f, "no active session key established"),
            Self::UnknownEpoch { got, expected } => {
                write!(f, "unknown key_epoch {got} (current={expected})")
            }
            Self::ReplayDetected { got, last } => {
                write!(f, "replayed command seq {got} <= last {last}")
            }
            Self::InvalidTtl => write!(f, "invalid command TTL"),
            Self::Expired {
                now_ms,
                expires_at_ms,
            } => write!(f, "command proof expired (now={now_ms} > exp={expires_at_ms})"),
            Self::InvalidSignature => write!(f, "HMAC-SHA256 signature mismatch"),
        }
    }
}

/// Default TTL (ms) for server-signed privileged commands.
pub const DEFAULT_COMMAND_TTL_MS: i64 = 10_000;
/// Grace window (ms) for accepting the previous epoch key during key rotation.
pub const KEY_ROTATION_GRACE_MS: i64 = 5_000;
/// Clock skew tolerance (ms) between server and client.
pub const CLOCK_SKEW_TOLERANCE_MS: i64 = 3_000;

/// Per-session rotating HMAC-SHA256 key ring (used by `sixm-server` to sign & `sixm-client-core` to verify).
#[derive(Debug, Clone)]
pub struct SessionKeyRing {
    pub session_id: Uuid,
    pub current_epoch: u32,
    pub current_key: [u8; 32],
    pub prev_key: Option<(u32, [u8; 32], i64)>, // (epoch, key, grace_until_ms)
    pub next_sign_seq: u64,
    pub last_verified_seq: u64,
}

impl SessionKeyRing {
    pub fn new(session_id: Uuid, key: [u8; 32], epoch: u32) -> Self {
        Self {
            session_id,
            current_epoch: epoch,
            current_key: key,
            prev_key: None,
            next_sign_seq: 1,
            last_verified_seq: 0,
        }
    }

    pub fn new_random(session_id: Uuid) -> Self {
        Self::new(session_id, generate_ephemeral_session_key(), 1)
    }

    pub fn from_hex(session_id: Uuid, key_hex: &str, epoch: u32) -> Option<Self> {
        let key = hex_decode_32(key_hex)?;
        Some(Self::new(session_id, key, epoch))
    }

    pub fn current_key_hex(&self) -> String {
        hex_encode(&self.current_key)
    }

    /// Rotate to a new ephemeral key (server-side) and return `(new_epoch, new_key_hex)`.
    pub fn rotate_random(&mut self, now_ms: i64) -> (u32, String) {
        let next_epoch = self.current_epoch.saturating_add(1);
        let next_key = generate_ephemeral_session_key();
        self.install_rotated_key(next_epoch, next_key, now_ms);
        (next_epoch, hex_encode(&next_key))
    }

    /// Install a rotated key received via `ServerMessage::KeyRotate` (client-side) or generated on server.
    pub fn install_rotated_key(&mut self, new_epoch: u32, new_key: [u8; 32], now_ms: i64) {
        if new_epoch > self.current_epoch {
            self.prev_key = Some((
                self.current_epoch,
                self.current_key,
                now_ms + KEY_ROTATION_GRACE_MS,
            ));
            self.current_epoch = new_epoch;
            self.current_key = new_key;
        }
    }

    fn canonical_signing_bytes(
        session_id: Uuid,
        key_epoch: u32,
        seq: u64,
        issued_at_ms: i64,
        expires_at_ms: i64,
        command_kind: u8,
        target_entity_id: Option<Uuid>,
        payload_bytes: &[u8],
    ) -> Vec<u8> {
        let mut msg = Vec::with_capacity(64 + payload_bytes.len());
        msg.extend_from_slice(b"SIXM-CMD-AUTH-V1\0");
        msg.extend_from_slice(session_id.as_bytes());
        msg.extend_from_slice(&key_epoch.to_be_bytes());
        msg.extend_from_slice(&seq.to_be_bytes());
        msg.extend_from_slice(&issued_at_ms.to_be_bytes());
        msg.extend_from_slice(&expires_at_ms.to_be_bytes());
        msg.push(command_kind);
        if let Some(tid) = target_entity_id {
            msg.push(1);
            msg.extend_from_slice(tid.as_bytes());
        } else {
            msg.push(0);
        }
        msg.extend_from_slice(payload_bytes);
        msg
    }

    /// Sign a canonical command payload (`command_kind`: `1` = Teleport, `2` = AdminCommand).
    pub fn sign_payload(
        &mut self,
        command_kind: u8,
        target_entity_id: Option<Uuid>,
        payload_bytes: &[u8],
        now_ms: i64,
        ttl_ms: i64,
    ) -> CommandAuthProof {
        let seq = self.next_sign_seq;
        self.next_sign_seq = self.next_sign_seq.saturating_add(1);
        let expires_at_ms = now_ms + ttl_ms.max(1_000);
        let msg = Self::canonical_signing_bytes(
            self.session_id,
            self.current_epoch,
            seq,
            now_ms,
            expires_at_ms,
            command_kind,
            target_entity_id,
            payload_bytes,
        );
        let mac = hmac_sha256(&self.current_key, &msg);
        CommandAuthProof {
            key_epoch: self.current_epoch,
            seq,
            issued_at_ms: now_ms,
            expires_at_ms,
            signature_hex: hex_encode(&mac),
        }
    }

    /// Verify a `CommandAuthProof` in constant time with monotonic sequence & TTL enforcement.
    pub fn verify_payload(
        &mut self,
        proof: &CommandAuthProof,
        command_kind: u8,
        target_entity_id: Option<Uuid>,
        payload_bytes: &[u8],
        now_ms: i64,
    ) -> Result<(), CommandVerifyError> {
        if proof.expires_at_ms <= proof.issued_at_ms
            || (proof.expires_at_ms - proof.issued_at_ms) > 60_000
        {
            return Err(CommandVerifyError::InvalidTtl);
        }
        if now_ms > proof.expires_at_ms + CLOCK_SKEW_TOLERANCE_MS {
            return Err(CommandVerifyError::Expired {
                now_ms,
                expires_at_ms: proof.expires_at_ms,
            });
        }
        if proof.seq <= self.last_verified_seq {
            return Err(CommandVerifyError::ReplayDetected {
                got: proof.seq,
                last: self.last_verified_seq,
            });
        }

        let key = if proof.key_epoch == self.current_epoch {
            self.current_key
        } else if let Some((prev_ep, prev_k, grace_until)) = self.prev_key {
            if proof.key_epoch == prev_ep && now_ms <= grace_until {
                prev_k
            } else {
                return Err(CommandVerifyError::UnknownEpoch {
                    got: proof.key_epoch,
                    expected: self.current_epoch,
                });
            }
        } else {
            return Err(CommandVerifyError::UnknownEpoch {
                got: proof.key_epoch,
                expected: self.current_epoch,
            });
        };

        let provided_mac =
            hex_decode_32(&proof.signature_hex).ok_or(CommandVerifyError::InvalidSignature)?;
        let msg = Self::canonical_signing_bytes(
            self.session_id,
            proof.key_epoch,
            proof.seq,
            proof.issued_at_ms,
            proof.expires_at_ms,
            command_kind,
            target_entity_id,
            payload_bytes,
        );
        let expected_mac = hmac_sha256(&key, &msg);
        if !constant_time_eq(&provided_mac, &expected_mac) {
            return Err(CommandVerifyError::InvalidSignature);
        }

        self.last_verified_seq = proof.seq;
        Ok(())
    }
}

/// Canonical payload bytes for `ServerMessage::Teleport` signing/verification.
pub fn canonical_teleport_payload(
    position: crate::Vec3,
    heading: Option<f32>,
    wait_for_idle: bool,
) -> Vec<u8> {
    let mut out = Vec::with_capacity(20);
    out.extend_from_slice(&position.x.to_bits().to_be_bytes());
    out.extend_from_slice(&position.y.to_bits().to_be_bytes());
    out.extend_from_slice(&position.z.to_bits().to_be_bytes());
    match heading {
        Some(h) => {
            out.push(1);
            out.extend_from_slice(&h.to_bits().to_be_bytes());
        }
        None => out.push(0),
    }
    out.push(if wait_for_idle { 1 } else { 0 });
    out
}

/// Canonical payload bytes for `ServerMessage::AdminCommand` signing/verification.
pub fn canonical_admin_action_payload(action: &crate::AdminAction) -> Vec<u8> {
    serde_json::to_vec(action).unwrap_or_default()
}

/// Canonical payload bytes for `ServerMessage::RespawnCommand` signing/verification (P1.1).
pub fn canonical_respawn_payload(position: crate::Vec3, heading: f32, health: u16) -> Vec<u8> {
    let mut out = Vec::with_capacity(18);
    out.extend_from_slice(&position.x.to_bits().to_be_bytes());
    out.extend_from_slice(&position.y.to_bits().to_be_bytes());
    out.extend_from_slice(&position.z.to_bits().to_be_bytes());
    out.extend_from_slice(&heading.to_bits().to_be_bytes());
    out.extend_from_slice(&health.to_be_bytes());
    out
}

pub const CMD_KIND_TELEPORT: u8 = 0x01;
pub const CMD_KIND_ADMIN_ACTION: u8 = 0x02;
pub const CMD_KIND_RESPAWN: u8 = 0x03;

