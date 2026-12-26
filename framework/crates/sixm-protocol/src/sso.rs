//! SixM Global Single Sign-On (SSO) asymmetric Ed25519 token & PBKDF2-HMAC-SHA256 helpers.
//!
//! `sixm-directory` holds the Ed25519 private signing key and publishes only its public key
//! at `GET /api/sso/public-key`. Any `sixm-server` verifies `sixm_sso.v1.*` tokens locally
//! using only the public key (zero shared secrets across community servers).

use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use base64::Engine;
use ring::pbkdf2;
use ring::rand::{SecureRandom, SystemRandom};
use ring::signature::{Ed25519KeyPair, KeyPair, UnparsedPublicKey, ED25519};
use serde::{Deserialize, Serialize};
use std::num::NonZeroU32;
use thiserror::Error;
use uuid::Uuid;

pub const SSO_TOKEN_PREFIX: &str = "sixm_sso.v1.";
pub const SSO_ISSUER: &str = "sixm-sso";
pub const SSO_DEFAULT_TTL_MS: i64 = 7 * 24 * 60 * 60 * 1000; // 7 days
const PBKDF2_ITERATIONS: u32 = 100_000;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SsoClaims {
    pub v: u8,
    pub iss: String,
    /// Immutable global SixM player UUID across all servers.
    pub sub: Uuid,
    pub nickname: String,
    pub iat_ms: i64,
    pub exp_ms: i64,
    pub jti: Uuid,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SsoPublicKeyDto {
    pub kid: String,
    pub alg: String,
    pub public_key_b64: String,
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum SsoVerifyError {
    #[error("invalid SSO token format")]
    InvalidFormat,
    #[error("invalid Ed25519 key material")]
    InvalidKey,
    #[error("invalid Ed25519 signature")]
    InvalidSignature,
    #[error("invalid SSO claims payload")]
    InvalidPayload,
    #[error("SSO token expired")]
    Expired,
    #[error("SSO token issuer mismatch")]
    InvalidIssuer,
    #[error("SSO token nickname mismatch")]
    NicknameMismatch,
}

pub fn generate_ed25519_keypair_pkcs8() -> String {
    let rng = SystemRandom::new();
    let doc = Ed25519KeyPair::generate_pkcs8(&rng).expect("Ed25519 keygen must succeed");
    STANDARD.encode(doc.as_ref())
}

pub fn public_key_b64_from_pkcs8(pkcs8_b64: &str) -> Result<String, SsoVerifyError> {
    let pkcs8 = STANDARD
        .decode(pkcs8_b64.trim())
        .map_err(|_| SsoVerifyError::InvalidKey)?;
    let kp = Ed25519KeyPair::from_pkcs8(&pkcs8).map_err(|_| SsoVerifyError::InvalidKey)?;
    Ok(STANDARD.encode(kp.public_key().as_ref()))
}

pub fn sign_sso_token(pkcs8_b64: &str, claims: &SsoClaims) -> Result<String, SsoVerifyError> {
    let pkcs8 = STANDARD
        .decode(pkcs8_b64.trim())
        .map_err(|_| SsoVerifyError::InvalidKey)?;
    let kp = Ed25519KeyPair::from_pkcs8(&pkcs8).map_err(|_| SsoVerifyError::InvalidKey)?;
    let json = serde_json::to_vec(claims).map_err(|_| SsoVerifyError::InvalidPayload)?;
    let payload_b64 = URL_SAFE_NO_PAD.encode(&json);
    let signing_input = format!("sixm_sso.v1.{payload_b64}");
    let sig = kp.sign(signing_input.as_bytes());
    let sig_b64 = URL_SAFE_NO_PAD.encode(sig.as_ref());
    Ok(format!("{signing_input}.{sig_b64}"))
}

pub fn verify_sso_token(
    public_key_b64: &str,
    token: &str,
    expected_nickname: Option<&str>,
    now_ms: i64,
) -> Result<SsoClaims, SsoVerifyError> {
    let rest = token
        .strip_prefix(SSO_TOKEN_PREFIX)
        .ok_or(SsoVerifyError::InvalidFormat)?;
    let (payload_b64, sig_b64) = rest
        .rsplit_once('.')
        .ok_or(SsoVerifyError::InvalidFormat)?;
    if payload_b64.is_empty() || sig_b64.is_empty() {
        return Err(SsoVerifyError::InvalidFormat);
    }

    let pub_bytes = STANDARD
        .decode(public_key_b64.trim())
        .map_err(|_| SsoVerifyError::InvalidKey)?;
    let sig_bytes = URL_SAFE_NO_PAD
        .decode(sig_b64)
        .map_err(|_| SsoVerifyError::InvalidSignature)?;

    let signing_input = format!("{SSO_TOKEN_PREFIX}{payload_b64}");
    let verifier = UnparsedPublicKey::new(&ED25519, &pub_bytes);
    verifier
        .verify(signing_input.as_bytes(), &sig_bytes)
        .map_err(|_| SsoVerifyError::InvalidSignature)?;

    let json_bytes = URL_SAFE_NO_PAD
        .decode(payload_b64)
        .map_err(|_| SsoVerifyError::InvalidPayload)?;
    let claims: SsoClaims =
        serde_json::from_slice(&json_bytes).map_err(|_| SsoVerifyError::InvalidPayload)?;

    if claims.v != 1 || claims.iss != SSO_ISSUER {
        return Err(SsoVerifyError::InvalidIssuer);
    }
    if now_ms > claims.exp_ms {
        return Err(SsoVerifyError::Expired);
    }
    if let Some(exp_nick) = expected_nickname {
        if !claims.nickname.eq_ignore_ascii_case(exp_nick.trim()) {
            return Err(SsoVerifyError::NicknameMismatch);
        }
    }
    Ok(claims)
}

fn to_hex(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        use std::fmt::Write;
        let _ = write!(&mut s, "{b:02x}");
    }
    s
}

fn from_hex(hex: &str) -> Option<Vec<u8>> {
    if hex.len() % 2 != 0 {
        return None;
    }
    let mut out = Vec::with_capacity(hex.len() / 2);
    for i in (0..hex.len()).step_by(2) {
        let byte = u8::from_str_radix(&hex[i..i + 2], 16).ok()?;
        out.push(byte);
    }
    Some(out)
}

/// Generates a 16-byte random salt and derives a 32-byte PBKDF2-HMAC-SHA256 hash (100k iterations).
/// Returns `(salt_hex, hash_hex)`.
pub fn hash_password_pbkdf2(password: &str) -> (String, String) {
    let rng = SystemRandom::new();
    let mut salt = [0u8; 16];
    rng.fill(&mut salt).expect("CSPRNG salt fill");
    let mut derived = [0u8; 32];
    pbkdf2::derive(
        pbkdf2::PBKDF2_HMAC_SHA256,
        NonZeroU32::new(PBKDF2_ITERATIONS).unwrap(),
        &salt,
        password.as_bytes(),
        &mut derived,
    );
    (to_hex(&salt), to_hex(&derived))
}

pub fn verify_password_pbkdf2(password: &str, salt_hex: &str, expected_hash_hex: &str) -> bool {
    let (Some(salt), Some(expected)) = (from_hex(salt_hex), from_hex(expected_hash_hex)) else {
        return false;
    };
    pbkdf2::verify(
        pbkdf2::PBKDF2_HMAC_SHA256,
        NonZeroU32::new(PBKDF2_ITERATIONS).unwrap(),
        &salt,
        password.as_bytes(),
        &expected,
    )
    .is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ed25519_sso_token_roundtrip_and_rejection_cases() {
        let pkcs8 = generate_ed25519_keypair_pkcs8();
        let pub_b64 = public_key_b64_from_pkcs8(&pkcs8).unwrap();
        let other_pub = public_key_b64_from_pkcs8(&generate_ed25519_keypair_pkcs8()).unwrap();

        let claims = SsoClaims {
            v: 1,
            iss: SSO_ISSUER.into(),
            sub: Uuid::new_v4(),
            nickname: "ViceJason".into(),
            iat_ms: 1_000,
            exp_ms: 10_000,
            jti: Uuid::new_v4(),
        };
        let token = sign_sso_token(&pkcs8, &claims).unwrap();
        assert!(token.starts_with(SSO_TOKEN_PREFIX));

        // Valid verification
        let verified = verify_sso_token(&pub_b64, &token, Some("vicejason"), 5_000).unwrap();
        assert_eq!(verified.sub, claims.sub);

        // Wrong nickname
        assert_eq!(
            verify_sso_token(&pub_b64, &token, Some("OtherUser"), 5_000),
            Err(SsoVerifyError::NicknameMismatch)
        );

        // Expired
        assert_eq!(
            verify_sso_token(&pub_b64, &token, Some("ViceJason"), 10_001),
            Err(SsoVerifyError::Expired)
        );

        // Wrong public key (cannot forge from another server)
        assert_eq!(
            verify_sso_token(&other_pub, &token, Some("ViceJason"), 5_000),
            Err(SsoVerifyError::InvalidSignature)
        );

        // Tampered payload
        let tampered = format!("{token}A");
        assert!(verify_sso_token(&pub_b64, &tampered, Some("ViceJason"), 5_000).is_err());
    }

    #[test]
    fn pbkdf2_password_hashing_verifies_correctly() {
        let (salt, hash) = hash_password_pbkdf2("ViceCity2026!");
        assert!(verify_password_pbkdf2("ViceCity2026!", &salt, &hash));
        assert!(!verify_password_pbkdf2("WrongPassword", &salt, &hash));
    }
}
