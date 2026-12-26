use chrono::Utc;
use serde::{Deserialize, Serialize};
use sixm_protocol::{EntityTransform, GameEvent, GameEventKind, PlayerTelemetrySnapshot, Vec3};
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{Arc, RwLock};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use uuid::Uuid;

/// Unarmed / default holster weapon hashes always allowed without explicit server grant.
const UNARMED_HASH_ZERO: u32 = 0;
const UNARMED_HASH_RAGE: u32 = 0xA271_9263;
const UNARMED_HASH_GTA6_DEFAULT: u32 = 0x5595_784F;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AntiCheatConfig {
    pub enabled: bool,
    pub ban_threshold: u32,
    pub max_foot_speed_mps: f64,
    pub max_vehicle_speed_mps: f64,
    pub teleport_threshold_m: f32,
    pub fly_climb_threshold_m: f32,
    pub strict_weapon_loadout: bool,
    pub max_events_per_sec: usize,
    /// When true (`SIXM_ANTICHEAT_MODE=audit` / `log_only`), log violations and fire
    /// `callback_url` alerts without physically banning or disconnecting sessions.
    #[serde(default)]
    pub log_only: bool,
    /// Optional webhook/harness callback URL (`SIXM_ANTICHEAT_CALLBACK_URL`) notified on
    /// anti-cheat threshold crossings (non-blocking background POST).
    #[serde(default)]
    pub callback_url: Option<String>,
}

impl Default for AntiCheatConfig {
    fn default() -> Self {
        let log_only = std::env::var("SIXM_ANTICHEAT_MODE")
            .map(|v| {
                let s = v.trim().to_ascii_lowercase();
                s == "audit" || s == "log_only" || s == "shadow"
            })
            .unwrap_or(false);
        let callback_url = std::env::var("SIXM_ANTICHEAT_CALLBACK_URL")
            .ok()
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty());
        Self {
            enabled: true,
            ban_threshold: 100,
            max_foot_speed_mps: 18.0,
            max_vehicle_speed_mps: 115.0,
            teleport_threshold_m: 45.0,
            fly_climb_threshold_m: 12.0,
            strict_weapon_loadout: true,
            max_events_per_sec: 60,
            log_only,
            callback_url,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AntiCheatRuleSpec {
    pub id: &'static str,
    pub category: &'static str,
    pub score: u32,
    pub description: &'static str,
}

pub fn anticheat_rule_catalog() -> Vec<AntiCheatRuleSpec> {
    vec![
        AntiCheatRuleSpec { id: "AC-MALFORMED-01", category: "input", score: 100, description: "Non-finite (NaN/Inf) coordinates, velocity, or heading" },
        AntiCheatRuleSpec { id: "AC-TP-01", category: "movement", score: 100, description: "Single-tick teleport jump > 45m outside server-authorized teleport grace" },
        AntiCheatRuleSpec { id: "AC-SPEED-01", category: "movement", score: 50, description: "Sustained horizontal speed > 18 m/s on foot or > 115 m/s in vehicle" },
        AntiCheatRuleSpec { id: "AC-FLY-01", category: "movement", score: 50, description: "Sustained airborne vertical climb > 12m on foot without vehicle/velocity grant" },
        AntiCheatRuleSpec { id: "AC-GOD-01", category: "combat", score: 100, description: "Godmode / Health-lock: damage taken or server ApplyDamage without HP/armor drop" },
        AntiCheatRuleSpec { id: "AC-HEAL-01", category: "combat", score: 50, description: "Unauthorized health/armor increase >= 15 without server SetHealth or valid OnRespawn" },
        AntiCheatRuleSpec { id: "AC-INV-01", category: "combat", score: 100, description: "Client reports is_invincible=true without server SetInvincible grant" },
        AntiCheatRuleSpec { id: "AC-WEP-01", category: "loadout", score: 50, description: "Client equips or fires weapon hash not present in server AuthorizedLedger" },
        AntiCheatRuleSpec { id: "AC-MONEY-01", category: "economy", score: 100, description: "Client reports cash > server ledger or sends reserved economy:* event" },
        AntiCheatRuleSpec { id: "AC-ASSET-01", category: "assets", score: 100, description: "Client attempts unconfirmed property/business/garage/vehicle ownership mutation" },
        AntiCheatRuleSpec { id: "AC-RATE-01", category: "network", score: 35, description: "GameEvent/ResourceEvent flood > 60 packets/sec" },
        AntiCheatRuleSpec { id: "AC-SPOOF-01", category: "integrity", score: 100, description: "Client spoofs reserved server-only GameEvent or ResourceEvent namespace" },
        AntiCheatRuleSpec { id: "AC-ADMIN-01", category: "integrity", score: 100, description: "Unauthorized non-admin player attempted to invoke server admin WS command or API" },
    ]
}

#[derive(Debug, Clone)]
pub enum AssetKind {
    Property,
    Business,
    Vehicle,
}

#[derive(Debug, Clone)]
pub enum AuthorizedGrant {
    Teleport {
        target: Vec3,
        tolerance_m: f32,
        grace_ms: i64,
    },
    VelocityImpulse {
        grace_ms: i64,
    },
    SetHealth {
        health: u16,
        armor: Option<u16>,
        grace_ms: i64,
    },
    ApplyDamage {
        health_damage: u16,
        armor_damage: u16,
        deadline_ms: i64,
    },
    SetInvincible {
        invincible: bool,
        revoke_grace_ms: i64,
    },
    GrantWeapon {
        weapon_hash: u32,
    },
    SpawnVehicle {
        model_hash: u32,
    },
    AssignAsset {
        kind: AssetKind,
        id: String,
    },
    CashBalanceSet {
        new_cash: i64,
        new_bank: i64,
        sync_grace_ms: i64,
    },
}

/// Non-blocking signal pushed from WS ingress / admin APIs into the background `AntiCheatWorker`.
#[derive(Debug, Clone)]
pub enum AntiCheatSignal {
    SessionConnected {
        session_id: Uuid,
        connected_at_ms: i64,
    },
    SessionAuthenticated {
        session_id: Uuid,
        account_id: Uuid,
        username: String,
    },
    SessionCharacterSelected {
        session_id: Uuid,
        character_id: Uuid,
        position: Vec3,
        health: u16,
        armor: u16,
        cash: i64,
        bank: i64,
        received_at_ms: i64,
    },
    TransformSample {
        session_id: Uuid,
        transform: EntityTransform,
        health: u16,
        armor: u16,
        received_at_ms: i64,
    },
    TelemetrySample {
        session_id: Uuid,
        snapshot: PlayerTelemetrySnapshot,
        received_at_ms: i64,
    },
    GameEventSample {
        session_id: Uuid,
        event: GameEvent,
        received_at_ms: i64,
    },
    ResourceEventSample {
        session_id: Uuid,
        resource: String,
        event: String,
        received_at_ms: i64,
    },
    MalformedInput {
        session_id: Uuid,
        rule_id: &'static str,
        evidence: String,
        received_at_ms: i64,
    },
    UnauthorizedAdminAttempt {
        session_id: Uuid,
        account_id: Option<Uuid>,
        username: Option<String>,
        action: String,
        received_at_ms: i64,
    },
    AuthorizedGrant {
        session_id: Uuid,
        grant: AuthorizedGrant,
        issued_at_ms: i64,
    },
    SessionDisconnected {
        session_id: Uuid,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ViolationRecord {
    pub violation_id: Uuid,
    pub session_id: Uuid,
    pub account_id: Option<Uuid>,
    pub username: Option<String>,
    pub rule_id: String,
    pub score_added: u32,
    pub total_score: u32,
    pub evidence: String,
    pub timestamp_ms: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BanRecord {
    pub ban_id: Uuid,
    pub session_id: Option<Uuid>,
    pub account_id: Option<Uuid>,
    pub username: Option<String>,
    pub rule_id: String,
    pub reason: String,
    pub score: u32,
    pub evidence: String,
    pub banned_at_ms: i64,
    pub expires_at_ms: Option<i64>,
}

/// Thread-safe BanRegistry queried at `Authenticate` and managed via `/api/admin/bans`.
#[derive(Debug, Default)]
pub struct BanRegistry {
    records: RwLock<Vec<BanRecord>>,
}

impl BanRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn load_initial(&self, records: Vec<BanRecord>) {
        let mut guard = self.records.write().unwrap();
        for rec in records {
            if !guard.iter().any(|b| b.ban_id == rec.ban_id) {
                guard.push(rec);
            }
        }
    }

    pub fn add_ban(&self, rec: BanRecord) -> BanRecord {
        let mut guard = self.records.write().unwrap();
        // Avoid duplicate active ban for same account/username
        let already = guard.iter().any(|b| {
            (rec.account_id.is_some() && b.account_id == rec.account_id)
                || (rec.username.is_some() && b.username == rec.username)
                || (rec.session_id.is_some() && b.session_id == rec.session_id)
        });
        if !already {
            guard.push(rec.clone());
        }
        rec
    }

    pub fn find_active_ban(
        &self,
        account_id: Option<Uuid>,
        username: Option<&str>,
        now_ms: i64,
    ) -> Option<BanRecord> {
        let guard = self.records.read().unwrap();
        guard
            .iter()
            .find(|b| {
                let not_expired = b.expires_at_ms.map(|exp| now_ms < exp).unwrap_or(true);
                if !not_expired {
                    return false;
                }
                let acc_match = account_id.is_some() && b.account_id == account_id;
                let user_match = match (username, b.username.as_deref()) {
                    (Some(u), Some(bu)) => u.eq_ignore_ascii_case(bu),
                    _ => false,
                };
                acc_match || user_match
            })
            .cloned()
    }

    pub fn unban(&self, account_id: Option<Uuid>, username: Option<&str>) -> usize {
        let mut guard = self.records.write().unwrap();
        let before = guard.len();
        guard.retain(|b| {
            let acc_match = account_id.is_some() && b.account_id == account_id;
            let user_match = match (username, b.username.as_deref()) {
                (Some(u), Some(bu)) => u.eq_ignore_ascii_case(bu),
                _ => false,
            };
            !(acc_match || user_match)
        });
        before - guard.len()
    }

    pub fn list(&self) -> Vec<BanRecord> {
        self.records.read().unwrap().clone()
    }
}

/// Thread-safe ring buffer of recent violations & per-session scores for `/api/admin/anticheat/violations`.
#[derive(Debug, Default)]
pub struct ViolationAuditLog {
    recent: RwLock<VecDeque<ViolationRecord>>,
    scores: RwLock<HashMap<Uuid, u32>>,
}

impl ViolationAuditLog {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn record(&self, rec: ViolationRecord) {
        {
            let mut scores = self.scores.write().unwrap();
            scores.insert(rec.session_id, rec.total_score);
        }
        let mut recent = self.recent.write().unwrap();
        recent.push_back(rec);
        while recent.len() > 512 {
            recent.pop_front();
        }
    }

    pub fn recent(&self, limit: usize) -> Vec<ViolationRecord> {
        let recent = self.recent.read().unwrap();
        recent.iter().rev().take(limit).cloned().collect()
    }

    pub fn session_score(&self, session_id: Uuid) -> u32 {
        *self.scores.read().unwrap().get(&session_id).unwrap_or(&0)
    }
}

#[derive(Debug, Clone)]
struct PendingTeleport {
    target: Vec3,
    tolerance_m: f32,
    expires_at_ms: i64,
}

#[derive(Debug, Clone)]
struct PendingDamage {
    pre_health: u16,
    pre_armor: u16,
    expected_hp_drop: u16,
    expected_armor_drop: u16,
    deadline_ms: i64,
}

#[derive(Debug, Default)]
struct AuthorizedLedger {
    pending_teleport: Option<PendingTeleport>,
    velocity_grace_until_ms: i64,
    initial_spawn_grace_until_ms: i64,
    cutscene_grace_until_ms: i64,
    respawn_grace_until_ms: i64,
    last_death_at_ms: Option<i64>,
    health_grant_until_ms: i64,
    pending_damages: Vec<PendingDamage>,
    invincible_allowed: bool,
    invincible_revoke_grace_until_ms: i64,
    allowed_weapons: HashSet<u32>,
    authorized_spawned_vehicles: HashSet<u32>,
    authorized_properties: HashSet<String>,
    authorized_businesses: HashSet<String>,
    authorized_cash: i64,
    authorized_bank: i64,
    cash_sync_grace_until_ms: i64,
}

#[derive(Debug, Default)]
struct SessionAntiCheatState {
    account_id: Option<Uuid>,
    username: Option<String>,
    character_id: Option<Uuid>,
    last_pos: Option<Vec3>,
    last_pos_ms: i64,
    last_health: Option<u16>,
    last_armor: Option<u16>,
    speed_streak: u32,
    last_speed_strike_ms: i64,
    airborne_start_z: Option<f32>,
    fly_streak: u32,
    last_fly_strike_ms: i64,
    event_timestamps: VecDeque<i64>,
    last_rate_strike_ms: i64,
    score: u32,
    banned: bool,
    last_audit_alert_ms: i64,
    ledger: AuthorizedLedger,
}

/// Verdict emitted by the background worker when a session crosses `ban_threshold`.
#[derive(Debug, Clone)]
pub struct BanVerdict {
    pub session_id: Uuid,
    pub ban: BanRecord,
}

fn dist_3d(a: Vec3, b: Vec3) -> f32 {
    let dx = a.x - b.x;
    let dy = a.y - b.y;
    let dz = a.z - b.z;
    (dx * dx + dy * dy + dz * dz).sqrt()
}

fn dist_2d(a: Vec3, b: Vec3) -> f64 {
    let dx = (a.x - b.x) as f64;
    let dy = (a.y - b.y) as f64;
    (dx * dx + dy * dy).hypot(0.0)
}

/// Returns true if a client-submitted `GameEvent` is reserved strictly for server generation.
pub fn is_reserved_client_game_event(ev: &GameEvent) -> bool {
    if matches!(
        ev.kind,
        GameEventKind::OnConnect | GameEventKind::OnDisconnect
    ) {
        return true;
    }
    if ev.kind == GameEventKind::OnCustom {
        let name = ev.custom_name.as_deref().unwrap_or("").to_ascii_lowercase();
        return name == "anticheat_ban"
            || name == "phone_sms"
            || name.starts_with("server_")
            || name.starts_with("admin_")
            || name.starts_with("economy:")
            || name.starts_with("money:")
            || name.starts_with("bank:")
            || name.starts_with("property:")
            || name.starts_with("business:")
            || name.starts_with("asset:");
    }
    false
}

/// Returns true if a client-submitted `ResourceEvent` targets a restricted server namespace.
pub fn is_reserved_client_resource_event(resource: &str, event: &str) -> bool {
    let r = resource.to_ascii_lowercase();
    let e = event.to_ascii_lowercase();
    let restricted_prefixes = [
        "admin", "anticheat", "economy", "money", "bank", "property", "business", "garage",
        "asset", "weapon_grant",
    ];
    restricted_prefixes
        .iter()
        .any(|p| r == *p || r.starts_with(&format!("{p}:")) || e.starts_with(&format!("{p}:")))
}

/// Spawn the dedicated asynchronous background Anti-Cheat Worker (`tokio::spawn`).
/// Runs completely off the 20Hz main tick loop and WS ingress hot path.
pub fn spawn_anticheat_worker<F>(
    config: AntiCheatConfig,
    audit_log: Arc<ViolationAuditLog>,
    bans: Arc<BanRegistry>,
    mut rx: mpsc::UnboundedReceiver<AntiCheatSignal>,
    on_ban: F,
) -> JoinHandle<()>
where
    F: Fn(BanVerdict) + Send + Sync + 'static,
{
    tokio::spawn(async move {
        let mut sessions: HashMap<Uuid, SessionAntiCheatState> = HashMap::new();
        let mut sweep = tokio::time::interval(std::time::Duration::from_millis(500));

        loop {
            tokio::select! {
                maybe_sig = rx.recv() => {
                    let Some(sig) = maybe_sig else {
                        break;
                    };
                    if !config.enabled {
                        continue;
                    }
                    if let Some(verdict) = process_signal(&config, &audit_log, &bans, &mut sessions, sig) {
                        on_ban(verdict);
                    }
                }
                _ = sweep.tick() => {
                    if !config.enabled {
                        continue;
                    }
                    let now_ms = Utc::now().timestamp_millis();
                    let verdicts = sweep_pending_damages(&config, &audit_log, &bans, &mut sessions, now_ms);
                    for v in verdicts {
                        on_ban(v);
                    }
                }
            }
        }
    })
}

fn add_violation(
    config: &AntiCheatConfig,
    audit_log: &Arc<ViolationAuditLog>,
    bans: &Arc<BanRegistry>,
    session_id: Uuid,
    st: &mut SessionAntiCheatState,
    rule_id: &str,
    points: u32,
    evidence: String,
    now_ms: i64,
) -> Option<BanVerdict> {
    if st.banned {
        return None;
    }
    st.score = st.score.saturating_add(points);
    audit_log.record(ViolationRecord {
        violation_id: Uuid::new_v4(),
        session_id,
        account_id: st.account_id,
        username: st.username.clone(),
        rule_id: rule_id.to_string(),
        score_added: points,
        total_score: st.score,
        evidence: evidence.clone(),
        timestamp_ms: now_ms,
    });

    if st.score >= config.ban_threshold {
        let user_label = st
            .username
            .clone()
            .unwrap_or_else(|| session_id.to_string());
        let mode_tag = if config.log_only { "AUDIT-LOG-ONLY" } else { "ENFORCE-BAN" };
        let alert_text = format!(
            "[anticheat:{mode_tag}] rule={rule_id} user={user_label} session={session_id} score={} evidence={evidence}",
            st.score
        );

        if config.log_only {
            tracing::warn!("{alert_text}");
            // Throttle harness audit callbacks to at most once every 10s per session
            if now_ms.saturating_sub(st.last_audit_alert_ms) >= 10_000 {
                st.last_audit_alert_ms = now_ms;
                if let Some(url) = config.callback_url.clone() {
                    let text = alert_text.clone();
                    tokio::spawn(async move {
                        let client = reqwest::Client::new();
                        let _ = client
                            .post(&url)
                            .json(&serde_json::json!({
                                "uuid": Uuid::new_v4().to_string(),
                                "type": "notification",
                                "label": "sixm-anticheat-audit",
                                "text": text,
                            }))
                            .send()
                            .await;
                    });
                }
            }
            // Reset score so audit mode keeps logging future triggers cleanly without banning
            st.score = 0;
            return None;
        }

        if let Some(url) = config.callback_url.clone() {
            let text = alert_text.clone();
            tokio::spawn(async move {
                let client = reqwest::Client::new();
                let _ = client
                    .post(&url)
                    .json(&serde_json::json!({
                        "uuid": Uuid::new_v4().to_string(),
                        "type": "notification",
                        "label": "sixm-anticheat-ban",
                        "text": text,
                    }))
                    .send()
                    .await;
            });
        }

        st.banned = true;
        let ban = bans.add_ban(BanRecord {
            ban_id: Uuid::new_v4(),
            session_id: Some(session_id),
            account_id: st.account_id,
            username: st.username.clone(),
            rule_id: rule_id.to_string(),
            reason: format!("Anti-cheat violation threshold reached ({rule_id})"),
            score: st.score,
            evidence,
            banned_at_ms: now_ms,
            expires_at_ms: None,
        });
        return Some(BanVerdict { session_id, ban });
    }
    None
}

fn process_signal(
    config: &AntiCheatConfig,
    audit_log: &Arc<ViolationAuditLog>,
    bans: &Arc<BanRegistry>,
    sessions: &mut HashMap<Uuid, SessionAntiCheatState>,
    sig: AntiCheatSignal,
) -> Option<BanVerdict> {
    match sig {
        AntiCheatSignal::SessionConnected {
            session_id,
            connected_at_ms,
        } => {
            let st = sessions.entry(session_id).or_default();
            st.ledger.initial_spawn_grace_until_ms = connected_at_ms + 4_000;
            None
        }
        AntiCheatSignal::SessionAuthenticated {
            session_id,
            account_id,
            username,
        } => {
            let st = sessions.entry(session_id).or_default();
            st.account_id = Some(account_id);
            st.username = Some(username);
            None
        }
        AntiCheatSignal::SessionCharacterSelected {
            session_id,
            character_id,
            position,
            health,
            armor,
            cash,
            bank,
            received_at_ms,
        } => {
            let st = sessions.entry(session_id).or_default();
            st.character_id = Some(character_id);
            st.last_pos = Some(position);
            st.last_pos_ms = received_at_ms;
            st.last_health = Some(health);
            st.last_armor = Some(armor);
            st.ledger.authorized_cash = cash;
            st.ledger.authorized_bank = bank;
            st.ledger.initial_spawn_grace_until_ms = received_at_ms + 4_000;
            None
        }
        AntiCheatSignal::SessionDisconnected { session_id } => {
            sessions.remove(&session_id);
            None
        }
        AntiCheatSignal::MalformedInput {
            session_id,
            rule_id,
            evidence,
            received_at_ms,
        } => {
            let st = sessions.entry(session_id).or_default();
            add_violation(
                config,
                audit_log,
                bans,
                session_id,
                st,
                rule_id,
                100,
                evidence,
                received_at_ms,
            )
        }
        AntiCheatSignal::UnauthorizedAdminAttempt {
            session_id,
            account_id,
            username,
            action,
            received_at_ms,
        } => {
            let st = sessions.entry(session_id).or_default();
            if st.account_id.is_none() {
                st.account_id = account_id;
            }
            if st.username.is_none() {
                st.username = username;
            }
            add_violation(
                config,
                audit_log,
                bans,
                session_id,
                st,
                "AC-ADMIN-01",
                100,
                format!("non-admin attempted unauthorized admin invoke: {action}"),
                received_at_ms,
            )
        }
        AntiCheatSignal::AuthorizedGrant {
            session_id,
            grant,
            issued_at_ms,
        } => {
            let st = sessions.entry(session_id).or_default();
            match grant {
                AuthorizedGrant::Teleport {
                    target,
                    tolerance_m,
                    grace_ms,
                } => {
                    st.ledger.pending_teleport = Some(PendingTeleport {
                        target,
                        tolerance_m,
                        expires_at_ms: issued_at_ms + grace_ms,
                    });
                }
                AuthorizedGrant::VelocityImpulse { grace_ms } => {
                    st.ledger.velocity_grace_until_ms =
                        st.ledger.velocity_grace_until_ms.max(issued_at_ms + grace_ms);
                }
                AuthorizedGrant::SetHealth {
                    health,
                    armor,
                    grace_ms,
                } => {
                    st.ledger.health_grant_until_ms = issued_at_ms + grace_ms;
                    st.last_health = Some(health);
                    if let Some(a) = armor {
                        st.last_armor = Some(a);
                    }
                    // Cancel pending damage checks superseded by explicit admin heal
                    st.ledger.pending_damages.clear();
                }
                AuthorizedGrant::ApplyDamage {
                    health_damage,
                    armor_damage,
                    deadline_ms,
                } => {
                    if !st.ledger.invincible_allowed && (health_damage > 0 || armor_damage > 0) {
                        st.ledger.pending_damages.push(PendingDamage {
                            pre_health: st.last_health.unwrap_or(100),
                            pre_armor: st.last_armor.unwrap_or(0),
                            expected_hp_drop: health_damage,
                            expected_armor_drop: armor_damage,
                            deadline_ms,
                        });
                    }
                }
                AuthorizedGrant::SetInvincible {
                    invincible,
                    revoke_grace_ms,
                } => {
                    if st.ledger.invincible_allowed && !invincible {
                        st.ledger.invincible_revoke_grace_until_ms = issued_at_ms + revoke_grace_ms;
                    }
                    st.ledger.invincible_allowed = invincible;
                    if invincible {
                        st.ledger.pending_damages.clear();
                    }
                }
                AuthorizedGrant::GrantWeapon { weapon_hash } => {
                    st.ledger.allowed_weapons.insert(weapon_hash);
                }
                AuthorizedGrant::SpawnVehicle { model_hash } => {
                    st.ledger.authorized_spawned_vehicles.insert(model_hash);
                }
                AuthorizedGrant::AssignAsset { kind, id } => match kind {
                    AssetKind::Property => {
                        st.ledger.authorized_properties.insert(id);
                    }
                    AssetKind::Business => {
                        st.ledger.authorized_businesses.insert(id);
                    }
                    AssetKind::Vehicle => {
                        if let Ok(h) = u32::from_str_radix(id.trim_start_matches("0x"), 16) {
                            st.ledger.authorized_spawned_vehicles.insert(h);
                        }
                    }
                },
                AuthorizedGrant::CashBalanceSet {
                    new_cash,
                    new_bank,
                    sync_grace_ms,
                } => {
                    st.ledger.authorized_cash = new_cash;
                    st.ledger.authorized_bank = new_bank;
                    st.ledger.cash_sync_grace_until_ms = issued_at_ms + sync_grace_ms;
                }
            }
            None
        }
        AntiCheatSignal::TransformSample {
            session_id,
            transform,
            health,
            armor,
            received_at_ms,
        } => {
            let st = sessions.entry(session_id).or_default();
            if st.banned {
                return None;
            }
            if let Some(v) = check_movement_and_vitals(
                config,
                audit_log,
                bans,
                session_id,
                st,
                transform.position,
                !transform.on_foot || transform.vehicle_id.is_some(),
                false,
                false,
                false,
                false,
                health,
                armor,
                received_at_ms,
            ) {
                return Some(v);
            }
            None
        }
        AntiCheatSignal::TelemetrySample {
            session_id,
            snapshot,
            received_at_ms,
        } => {
            let st = sessions.entry(session_id).or_default();
            if st.banned {
                return None;
            }

            if snapshot.motion.is_cutscene {
                st.ledger.cutscene_grace_until_ms = received_at_ms + 2_500;
            }

            // 1. Unauthorized invincibility check (AC-INV-01)
            if snapshot.is_invincible
                && !st.ledger.invincible_allowed
                && received_at_ms > st.ledger.invincible_revoke_grace_until_ms
                && !snapshot.motion.is_cutscene
            {
                return add_violation(
                    config,
                    audit_log,
                    bans,
                    session_id,
                    st,
                    "AC-INV-01",
                    100,
                    "Client telemetry reported is_invincible=true without server grant".into(),
                    received_at_ms,
                );
            }

            // 2. Unauthorized cash / money tampering (AC-MONEY-01)
            if let Some(reported_cash) = snapshot.reported_cash {
                if reported_cash > st.ledger.authorized_cash
                    && received_at_ms > st.ledger.cash_sync_grace_until_ms
                {
                    return add_violation(
                        config,
                        audit_log,
                        bans,
                        session_id,
                        st,
                        "AC-MONEY-01",
                        100,
                        format!(
                            "Client reported cash={reported_cash} exceeds server ledger cash={}",
                            st.ledger.authorized_cash
                        ),
                        received_at_ms,
                    );
                }
            }

            // 3. Unauthorized weapon loadout check (AC-WEP-01)
            if config.strict_weapon_loadout
                && snapshot.weapon_hash != UNARMED_HASH_ZERO
                && snapshot.weapon_hash != UNARMED_HASH_RAGE
                && snapshot.weapon_hash != UNARMED_HASH_GTA6_DEFAULT
                && !st.ledger.allowed_weapons.contains(&snapshot.weapon_hash)
            {
                let pts = if snapshot.motion.is_shooting { 100 } else { 50 };
                if let Some(v) = add_violation(
                    config,
                    audit_log,
                    bans,
                    session_id,
                    st,
                    "AC-WEP-01",
                    pts,
                    format!(
                        "Unauthorized weapon_hash=0x{:08x} (shooting={})",
                        snapshot.weapon_hash, snapshot.motion.is_shooting
                    ),
                    received_at_ms,
                ) {
                    return Some(v);
                }
            }

            // 4. Movement & vitals validation
            check_movement_and_vitals(
                config,
                audit_log,
                bans,
                session_id,
                st,
                snapshot.position,
                snapshot.motion.is_in_vehicle,
                snapshot.motion.is_swimming,
                snapshot.motion.is_ragdoll,
                snapshot.motion.is_in_air,
                snapshot.motion.is_cutscene,
                snapshot.health,
                snapshot.armor,
                received_at_ms,
            )
        }
        AntiCheatSignal::GameEventSample {
            session_id,
            event,
            received_at_ms,
        } => {
            let st = sessions.entry(session_id).or_default();
            if st.banned {
                return None;
            }

            // Rate limit check (AC-RATE-01)
            st.event_timestamps.push_back(received_at_ms);
            while let Some(&front) = st.event_timestamps.front() {
                if received_at_ms - front > 1_000 {
                    st.event_timestamps.pop_front();
                } else {
                    break;
                }
            }
            if st.event_timestamps.len() > config.max_events_per_sec
                && received_at_ms - st.last_rate_strike_ms >= 1_000
            {
                st.last_rate_strike_ms = received_at_ms;
                if let Some(v) = add_violation(
                    config,
                    audit_log,
                    bans,
                    session_id,
                    st,
                    "AC-RATE-01",
                    35,
                    format!(
                        "Event flood: {} events in 1000ms (limit={})",
                        st.event_timestamps.len(),
                        config.max_events_per_sec
                    ),
                    received_at_ms,
                ) {
                    return Some(v);
                }
            }

            // Track initial spawn, death, and respawn cleanly
            match event.kind {
                GameEventKind::OnSpawn => {
                    // Real GTA VI world spawn occurs 30-60s after OnConnect (post-title/loading),
                    // transitioning ped HP from 0 -> 100..200 and position to world spawn coords.
                    st.ledger.initial_spawn_grace_until_ms = received_at_ms + 6_000;
                    st.last_health = None;
                    st.last_pos = None;
                }
                GameEventKind::OnDie => {
                    st.ledger.last_death_at_ms = Some(received_at_ms);
                    st.ledger.pending_damages.clear();
                    st.last_health = Some(0);
                }
                GameEventKind::OnRespawn => {
                    let valid_death = st
                        .ledger
                        .last_death_at_ms
                        .map(|t| received_at_ms - t <= 30_000)
                        .unwrap_or(false)
                        || st.last_health == Some(0);
                    if valid_death {
                        st.ledger.respawn_grace_until_ms = received_at_ms + 3_000;
                        st.ledger.last_death_at_ms = None;
                    }
                }
                GameEventKind::OnTakeHit | GameEventKind::OnTakeDamage => {
                    // AC-GOD-01 Path B: hit/damage reported but HP & armor did not decrease!
                    let dmg = event
                        .payload
                        .get("total_damage")
                        .or_else(|| event.payload.get("health_loss"))
                        .and_then(|v| v.as_u64())
                        .unwrap_or(0) as u16;
                    let new_hp = event
                        .payload
                        .get("new_health")
                        .and_then(|v| v.as_u64())
                        .map(|v| v as u16);
                    let new_ar = event
                        .payload
                        .get("new_armor")
                        .and_then(|v| v.as_u64())
                        .map(|v| v as u16);
                    if dmg >= 5 && !st.ledger.invincible_allowed {
                        if let (Some(nhp), Some(prev_hp)) = (new_hp, st.last_health) {
                            let prev_ar = st.last_armor.unwrap_or(0);
                            let ar_dropped = new_ar.map(|na| na < prev_ar).unwrap_or(false);
                            if nhp >= prev_hp && !ar_dropped && prev_hp > 0 {
                                return add_violation(
                                    config,
                                    audit_log,
                                    bans,
                                    session_id,
                                    st,
                                    "AC-GOD-01",
                                    100,
                                    format!(
                                        "Godmode detected: dmg={dmg} reported but health stayed {prev_hp}->{nhp} (invincible_allowed=false)"
                                    ),
                                    received_at_ms,
                                );
                            }
                        }
                    }
                }
                _ => {}
            }
            None
        }
        AntiCheatSignal::ResourceEventSample {
            session_id,
            resource,
            event,
            received_at_ms,
        } => {
            let st = sessions.entry(session_id).or_default();
            if is_reserved_client_resource_event(&resource, &event) {
                let rule = if resource.to_ascii_lowercase().contains("money")
                    || resource.to_ascii_lowercase().contains("economy")
                    || resource.to_ascii_lowercase().contains("bank")
                    || event.to_ascii_lowercase().starts_with("money:")
                    || event.to_ascii_lowercase().starts_with("economy:")
                {
                    "AC-MONEY-01"
                } else {
                    "AC-ASSET-01"
                };
                return add_violation(
                    config,
                    audit_log,
                    bans,
                    session_id,
                    st,
                    rule,
                    100,
                    format!("Client attempted restricted ResourceEvent {resource}::{event}"),
                    received_at_ms,
                );
            }
            None
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn check_movement_and_vitals(
    config: &AntiCheatConfig,
    audit_log: &Arc<ViolationAuditLog>,
    bans: &Arc<BanRegistry>,
    session_id: Uuid,
    st: &mut SessionAntiCheatState,
    pos: Vec3,
    in_vehicle: bool,
    is_swimming: bool,
    is_ragdoll: bool,
    is_in_air: bool,
    is_cutscene: bool,
    health: u16,
    armor: u16,
    now_ms: i64,
) -> Option<BanVerdict> {
    // Satisfy any pending server ApplyDamage expectations if HP/armor dropped as expected
    st.ledger.pending_damages.retain(|pd| {
        let hp_ok = health <= pd.pre_health.saturating_sub(pd.expected_hp_drop).saturating_add(2)
            || health == 0;
        let ar_ok = pd.expected_armor_drop == 0
            || armor <= pd.pre_armor.saturating_sub(pd.expected_armor_drop).saturating_add(2);
        !(hp_ok && ar_ok)
    });

    // 1. Unauthorized Heal Check (AC-HEAL-01)
    let heal_exempt = now_ms <= st.ledger.health_grant_until_ms
        || now_ms <= st.ledger.initial_spawn_grace_until_ms
        || now_ms <= st.ledger.respawn_grace_until_ms
        || st.last_health == Some(0);
    if !heal_exempt {
        if let Some(prev_hp) = st.last_health {
            let hp_gain = health.saturating_sub(prev_hp);
            let ar_gain = armor.saturating_sub(st.last_armor.unwrap_or(0));
            if hp_gain >= 15 || ar_gain >= 15 {
                let pts = if hp_gain >= 50 || ar_gain >= 50 { 100 } else { 50 };
                st.last_health = Some(health);
                st.last_armor = Some(armor);
                if let Some(v) = add_violation(
                    config,
                    audit_log,
                    bans,
                    session_id,
                    st,
                    "AC-HEAL-01",
                    pts,
                    format!("Unauthorized vitals jump: hp +{hp_gain}, armor +{ar_gain}"),
                    now_ms,
                ) {
                    return Some(v);
                }
            }
        }
    }
    st.last_health = Some(health);
    st.last_armor = Some(armor);

    // 2. Movement checks (Teleport, Speedhack, Fly)
    if let Some(prev_pos) = st.last_pos {
        let in_grace = is_cutscene
            || now_ms <= st.ledger.initial_spawn_grace_until_ms
            || now_ms <= st.ledger.cutscene_grace_until_ms
            || now_ms <= st.ledger.respawn_grace_until_ms;

        // Check pending server-authorized teleport
        let mut consumed_tp = false;
        if let Some(tp) = st.ledger.pending_teleport.clone() {
            if now_ms > tp.expires_at_ms {
                st.ledger.pending_teleport = None;
            } else if dist_3d(pos, tp.target) <= tp.tolerance_m {
                st.ledger.pending_teleport = None;
                consumed_tp = true;
            } else if dist_3d(pos, prev_pos) <= 5.0 {
                // In-flight packet before client executed teleport
                consumed_tp = true;
            }
        }

        if !in_grace && !consumed_tp {
            let dt_s = ((now_ms - st.last_pos_ms).max(1) as f64 / 1000.0).clamp(0.02, 2.0);
            let d3 = dist_3d(pos, prev_pos);
            let max_spd = if in_vehicle {
                config.max_vehicle_speed_mps
            } else {
                config.max_foot_speed_mps
            };

            // AC-TP-01: Sudden teleport jump
            let tp_limit = (config.teleport_threshold_m as f64)
                .max(max_spd * dt_s * 1.5)
                .min(250.0) as f32;
            if d3 > tp_limit {
                st.last_pos = Some(pos);
                st.last_pos_ms = now_ms;
                return add_violation(
                    config,
                    audit_log,
                    bans,
                    session_id,
                    st,
                    "AC-TP-01",
                    100,
                    format!(
                        "Teleport hack: jumped {d3:.1}m in {dt_s:.2}s (limit={tp_limit:.1}m) without server teleport"
                    ),
                    now_ms,
                );
            }

            // AC-SPEED-01: Sustained speedhack
            let vel_grace = now_ms <= st.ledger.velocity_grace_until_ms;
            if !vel_grace && !is_ragdoll && !is_in_air {
                let h_speed = dist_2d(pos, prev_pos) / dt_s;
                if h_speed > max_spd {
                    st.speed_streak += 1;
                    if st.speed_streak >= 3 && now_ms - st.last_speed_strike_ms >= 1_500 {
                        st.last_speed_strike_ms = now_ms;
                        st.speed_streak = 0;
                        if let Some(v) = add_violation(
                            config,
                            audit_log,
                            bans,
                            session_id,
                            st,
                            "AC-SPEED-01",
                            50,
                            format!(
                                "Speedhack: {h_speed:.1} m/s (cap={max_spd:.1} m/s, vehicle={in_vehicle})"
                            ),
                            now_ms,
                        ) {
                            st.last_pos = Some(pos);
                            st.last_pos_ms = now_ms;
                            return Some(v);
                        }
                    }
                } else {
                    st.speed_streak = 0;
                }
            }

            // AC-FLY-01: Sustained airborne climb on foot
            if !in_vehicle && !is_swimming && !is_ragdoll && !vel_grace {
                let dz = pos.z - prev_pos.z;
                if dz > 0.05 || is_in_air {
                    let start_z = *st.airborne_start_z.get_or_insert(prev_pos.z);
                    let climb = pos.z - start_z;
                    let vz = (dz as f64) / dt_s;
                    if vz > 8.5 {
                        st.fly_streak += 1;
                    }
                    if (climb > config.fly_climb_threshold_m || st.fly_streak >= 3)
                        && now_ms - st.last_fly_strike_ms >= 1_500
                    {
                        st.last_fly_strike_ms = now_ms;
                        st.fly_streak = 0;
                        st.airborne_start_z = Some(pos.z);
                        if let Some(v) = add_violation(
                            config,
                            audit_log,
                            bans,
                            session_id,
                            st,
                            "AC-FLY-01",
                            50,
                            format!("Fly/NoClip detected: climb={climb:.1}m, vz={vz:.1} m/s"),
                            now_ms,
                        ) {
                            st.last_pos = Some(pos);
                            st.last_pos_ms = now_ms;
                            return Some(v);
                        }
                    }
                } else {
                    st.airborne_start_z = None;
                    st.fly_streak = 0;
                }
            } else {
                st.airborne_start_z = None;
                st.fly_streak = 0;
            }
        }
    }

    st.last_pos = Some(pos);
    st.last_pos_ms = now_ms;
    None
}

fn sweep_pending_damages(
    config: &AntiCheatConfig,
    audit_log: &Arc<ViolationAuditLog>,
    bans: &Arc<BanRegistry>,
    sessions: &mut HashMap<Uuid, SessionAntiCheatState>,
    now_ms: i64,
) -> Vec<BanVerdict> {
    let mut verdicts = Vec::new();
    for (&sid, st) in sessions.iter_mut() {
        if st.banned || st.ledger.invincible_allowed {
            st.ledger.pending_damages.clear();
            continue;
        }
        let mut expired_dmg = None;
        st.ledger.pending_damages.retain(|pd| {
            if now_ms > pd.deadline_ms {
                expired_dmg = Some(pd.clone());
                false
            } else {
                true
            }
        });
        if let Some(pd) = expired_dmg {
            if let Some(v) = add_violation(
                config,
                audit_log,
                bans,
                sid,
                st,
                "AC-GOD-01",
                100,
                format!(
                    "Godmode detected (server sweep): expected hp drop -{} from {}, current hp={:?}",
                    pd.expected_hp_drop, pd.pre_health, st.last_health
                ),
                now_ms,
            ) {
                verdicts.push(v);
            }
        }
    }
    verdicts
}
