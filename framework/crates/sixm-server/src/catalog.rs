use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::RwLock;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PlayerOwnedAssets {
    pub player_key: String,
    pub businesses: Vec<OwnedAssetRecord>,
    pub properties: Vec<OwnedAssetRecord>,
    pub garages: Vec<OwnedAssetRecord>,
    pub vehicles: Vec<OwnedVehicleRecord>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OwnedAssetRecord {
    pub id: String,
    pub name: String,
    pub kind: String,
    pub assigned_at_ms: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OwnedVehicleRecord {
    pub model: String,
    pub model_hash: String,
    pub mod_hashes: Vec<String>,
    pub primary_colour: Option<i32>,
    pub secondary_colour: Option<i32>,
    pub livery: Option<i32>,
    pub assigned_at_ms: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProbeRecordRequest {
    pub domain: String,
    pub target_key: String,
    pub ok: bool,
    #[serde(default)]
    pub verified_mods: Vec<String>,
    #[serde(default)]
    pub rejected_mods: Vec<String>,
    #[serde(default)]
    pub crash_risk_mods: Vec<String>,
    #[serde(default)]
    pub note: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PhoneContact {
    pub id: String,
    pub name: String,
    pub number: String,
    #[serde(default)]
    pub avatar: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PhoneSms {
    pub id: String,
    pub from: String,
    pub to: String,
    pub text: String,
    pub timestamp_ms: i64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PlayerPhoneBox {
    pub player_key: String,
    pub contacts: Vec<PhoneContact>,
    pub messages: Vec<PhoneSms>,
}

pub struct CatalogRegistry {
    catalog_dir: PathBuf,
    vehicle_compat: RwLock<Value>,
    weapon_compat: RwLock<Value>,
    apparel_compat: RwLock<Value>,
    properties_businesses: RwLock<Value>,
    missions_scripts: RwLock<Value>,
    ownership: RwLock<HashMap<String, PlayerOwnedAssets>>,
    phones: RwLock<HashMap<String, PlayerPhoneBox>>,
}

impl CatalogRegistry {
    pub fn load_default() -> Self {
        let dir = resolve_catalog_dir();
        let vehicle_compat = read_json_or_empty(&dir.join("vehicle_compatibility.json"));
        let weapon_compat = read_json_or_empty(&dir.join("weapon_compatibility.json"));
        let apparel_compat = read_json_or_empty(&dir.join("apparel_compatibility.json"));
        let properties_businesses = read_json_or_empty(&dir.join("properties_and_businesses.json"));
        let missions_scripts = read_json_or_empty(&dir.join("missions_and_scripts.json"));
        Self {
            catalog_dir: dir,
            vehicle_compat: RwLock::new(vehicle_compat),
            weapon_compat: RwLock::new(weapon_compat),
            apparel_compat: RwLock::new(apparel_compat),
            properties_businesses: RwLock::new(properties_businesses),
            missions_scripts: RwLock::new(missions_scripts),
            ownership: RwLock::new(HashMap::new()),
            phones: RwLock::new(HashMap::new()),
        }
    }

    pub fn catalog_dir(&self) -> &Path {
        &self.catalog_dir
    }

    pub fn list_vehicles(&self, class_filter: Option<&str>, make_filter: Option<&str>, q: Option<&str>, limit: usize) -> Value {
        let guard = self.vehicle_compat.read().unwrap();
        let mut items = Vec::new();
        if let Some(map) = guard.get("vehicles").and_then(|v| v.as_object()) {
            for (_k, v) in map {
                if let Some(cf) = class_filter {
                    let cls = v.get("class").and_then(|x| x.as_str()).unwrap_or("");
                    if !cls.eq_ignore_ascii_case(cf) {
                        continue;
                    }
                }
                if let Some(mf) = make_filter {
                    let mk = v.get("make").and_then(|x| x.as_str()).unwrap_or("");
                    if !mk.eq_ignore_ascii_case(mf) {
                        continue;
                    }
                }
                if let Some(qf) = q {
                    let qlow = qf.to_ascii_lowercase();
                    let m = v.get("model").and_then(|x| x.as_str()).unwrap_or("").to_ascii_lowercase();
                    let dn = v.get("display_name").and_then(|x| x.as_str()).unwrap_or("").to_ascii_lowercase();
                    let h = v.get("hash").and_then(|x| x.as_str()).unwrap_or("").to_ascii_lowercase();
                    if !m.contains(&qlow) && !dn.contains(&qlow) && !h.contains(&qlow) {
                        continue;
                    }
                }
                items.push(v.clone());
                if items.len() >= limit {
                    break;
                }
            }
        }
        serde_json::json!({
            "summary": guard.get("summary").cloned().unwrap_or(Value::Null),
            "count": items.len(),
            "vehicles": items,
        })
    }

    pub fn get_vehicle_tuning(&self, model_or_hash: &str) -> Option<Value> {
        let guard = self.vehicle_compat.read().unwrap();
        let key = model_or_hash.trim().to_ascii_lowercase();
        let vehicles = guard.get("vehicles")?.as_object()?;
        let entry = vehicles.get(&key).or_else(|| {
            vehicles.values().find(|v| {
                v.get("hash")
                    .and_then(|h| h.as_str())
                    .is_some_and(|h| h.eq_ignore_ascii_case(&key))
            })
        })?;
        Some(serde_json::json!({
            "vehicle": entry,
            "universal_mods": guard.get("universal_mods").cloned().unwrap_or(Value::Array(vec![])),
            "colours_count": guard.get("colours").and_then(|c| c.as_array()).map(|a| a.len()).unwrap_or(0),
            "plates": guard.get("plates").cloned().unwrap_or(Value::Array(vec![])),
        }))
    }

    /// Validates a requested vehicle spawn + mod hashes against `vehicle_compatibility.json`.
    /// Returns `(model_key, model_hash_u32)` on success or an error message listing invalid mods.
    pub fn validate_vehicle_spawn(
        &self,
        model_or_hash: &str,
        mod_hashes: &[u32],
        force_probe: bool,
    ) -> Result<(String, u32), String> {
        let guard = self.vehicle_compat.read().unwrap();
        let key = model_or_hash.trim().to_ascii_lowercase();
        let vehicles = guard
            .get("vehicles")
            .and_then(|v| v.as_object())
            .ok_or_else(|| "vehicle_compatibility.json not loaded".to_string())?;

        let (matched_key, entry) = vehicles
            .get(&key)
            .map(|e| (key.clone(), e))
            .or_else(|| {
                vehicles.iter().find(|(_, v)| {
                    v.get("hash")
                        .and_then(|h| h.as_str())
                        .is_some_and(|h| h.eq_ignore_ascii_case(&key))
                }).map(|(k, v)| (k.clone(), v))
            })
            .ok_or_else(|| format!("unknown vehicle model or hash: {model_or_hash}"))?;

        let hash_str = entry
            .get("hash")
            .and_then(|h| h.as_str())
            .ok_or_else(|| format!("missing hash for vehicle {matched_key}"))?;
        let model_hash = parse_hex_u32(hash_str)
            .ok_or_else(|| format!("invalid hex hash {hash_str} for vehicle {matched_key}"))?;

        if !force_probe && !mod_hashes.is_empty() {
            let allowed: HashSet<u32> = entry
                .get("allowed_mod_hashes")
                .and_then(|a| a.as_array())
                .map(|arr| {
                    arr.iter()
                        .filter_map(|x| x.as_str().and_then(parse_hex_u32))
                        .collect()
                })
                .unwrap_or_default();
            let crash_risk: HashSet<u32> = entry
                .get("crash_risk_mods")
                .and_then(|a| a.as_array())
                .map(|arr| {
                    arr.iter()
                        .filter_map(|x| x.as_str().and_then(parse_hex_u32))
                        .collect()
                })
                .unwrap_or_default();

            let mut invalid = Vec::new();
            for &mh in mod_hashes {
                if crash_risk.contains(&mh) || !allowed.contains(&mh) {
                    invalid.push(format!("0x{:08x}", mh));
                }
            }
            if !invalid.is_empty() {
                return Err(format!(
                    "incompatible or crash-risk mods for vehicle '{}' ({}): [{}]. Pass force_probe=true to override.",
                    matched_key,
                    hash_str,
                    invalid.join(", ")
                ));
            }
        }
        Ok((matched_key, model_hash))
    }

    pub fn list_weapons(&self, category_filter: Option<&str>, q: Option<&str>, limit: usize) -> Value {
        let guard = self.weapon_compat.read().unwrap();
        let mut items = Vec::new();
        if let Some(map) = guard.get("weapons").and_then(|v| v.as_object()) {
            for (_k, v) in map {
                if let Some(cf) = category_filter {
                    let cat = v.get("category").and_then(|x| x.as_str()).unwrap_or("");
                    if !cat.eq_ignore_ascii_case(cf) {
                        continue;
                    }
                }
                if let Some(qf) = q {
                    let qlow = qf.to_ascii_lowercase();
                    let n = v.get("name").and_then(|x| x.as_str()).unwrap_or("").to_ascii_lowercase();
                    let l = v.get("label").and_then(|x| x.as_str()).unwrap_or("").to_ascii_lowercase();
                    let h = v.get("hash").and_then(|x| x.as_str()).unwrap_or("").to_ascii_lowercase();
                    if !n.contains(&qlow) && !l.contains(&qlow) && !h.contains(&qlow) {
                        continue;
                    }
                }
                items.push(v.clone());
                if items.len() >= limit {
                    break;
                }
            }
        }
        serde_json::json!({
            "summary": guard.get("summary").cloned().unwrap_or(Value::Null),
            "count": items.len(),
            "weapons": items,
        })
    }

    pub fn get_weapon_mods(&self, weapon_or_hash: &str) -> Option<Value> {
        let guard = self.weapon_compat.read().unwrap();
        let key = weapon_or_hash.trim().to_ascii_lowercase();
        let weapons = guard.get("weapons")?.as_object()?;
        let entry = weapons.get(&key).or_else(|| {
            weapons.values().find(|v| {
                v.get("hash")
                    .and_then(|h| h.as_str())
                    .is_some_and(|h| h.eq_ignore_ascii_case(&key))
                    || v.get("family")
                        .and_then(|f| f.as_str())
                        .is_some_and(|f| f.eq_ignore_ascii_case(&key))
            })
        })?;
        Some(serde_json::json!({
            "weapon": entry,
            "ammo_types": guard.get("ammo_types").cloned().unwrap_or(Value::Array(vec![])),
        }))
    }

    pub fn validate_weapon_give(
        &self,
        weapon_or_hash: &str,
        attachment_hashes: &[u32],
        force_probe: bool,
    ) -> Result<(String, u32), String> {
        let guard = self.weapon_compat.read().unwrap();
        let key = weapon_or_hash.trim().to_ascii_lowercase();
        let weapons = guard
            .get("weapons")
            .and_then(|v| v.as_object())
            .ok_or_else(|| "weapon_compatibility.json not loaded".to_string())?;

        let (matched_key, entry) = weapons
            .get(&key)
            .map(|e| (key.clone(), e))
            .or_else(|| {
                weapons.iter().find(|(_, v)| {
                    v.get("hash")
                        .and_then(|h| h.as_str())
                        .is_some_and(|h| h.eq_ignore_ascii_case(&key))
                }).map(|(k, v)| (k.clone(), v))
            })
            .ok_or_else(|| format!("unknown weapon spec or hash: {weapon_or_hash}"))?;

        let hash_str = entry
            .get("hash")
            .and_then(|h| h.as_str())
            .ok_or_else(|| format!("missing hash for weapon {matched_key}"))?;
        let weapon_hash = parse_hex_u32(hash_str)
            .ok_or_else(|| format!("invalid hex hash {hash_str} for weapon {matched_key}"))?;

        if !force_probe && !attachment_hashes.is_empty() {
            let allowed: HashSet<u32> = entry
                .get("allowed_mod_hashes")
                .and_then(|a| a.as_array())
                .map(|arr| {
                    arr.iter()
                        .filter_map(|x| x.as_str().and_then(parse_hex_u32))
                        .collect()
                })
                .unwrap_or_default();
            let crash_risk: HashSet<u32> = entry
                .get("crash_risk_attachments")
                .and_then(|a| a.as_array())
                .map(|arr| {
                    arr.iter()
                        .filter_map(|x| x.as_str().and_then(parse_hex_u32))
                        .collect()
                })
                .unwrap_or_default();

            let mut invalid = Vec::new();
            for &ah in attachment_hashes {
                if crash_risk.contains(&ah) || !allowed.contains(&ah) {
                    invalid.push(format!("0x{:08x}", ah));
                }
            }
            if !invalid.is_empty() {
                return Err(format!(
                    "incompatible or crash-risk attachments for weapon '{}' ({}): [{}]. Pass force_probe=true to override.",
                    matched_key,
                    hash_str,
                    invalid.join(", ")
                ));
            }
        }
        Ok((matched_key, weapon_hash))
    }

    pub fn list_apparel(&self, slot: Option<&str>, body_type: Option<&str>, q: Option<&str>, limit: usize) -> Value {
        let guard = self.apparel_compat.read().unwrap();
        let mut items = Vec::new();
        if let Some(arr) = guard.get("garments").and_then(|v| v.as_array()) {
            for v in arr {
                if let Some(sf) = slot {
                    if v.get("slot").and_then(|x| x.as_str()).unwrap_or("") != sf {
                        continue;
                    }
                }
                if let Some(bf) = body_type {
                    if v.get("body_type").and_then(|x| x.as_str()).unwrap_or("") != bf {
                        continue;
                    }
                }
                if let Some(qf) = q {
                    let qlow = qf.to_ascii_lowercase();
                    let n = v.get("name").and_then(|x| x.as_str()).unwrap_or("").to_ascii_lowercase();
                    let l = v.get("label").and_then(|x| x.as_str()).unwrap_or("").to_ascii_lowercase();
                    if !n.contains(&qlow) && !l.contains(&qlow) {
                        continue;
                    }
                }
                items.push(v.clone());
                if items.len() >= limit {
                    break;
                }
            }
        }
        serde_json::json!({
            "summary": guard.get("summary").cloned().unwrap_or(Value::Null),
            "count": items.len(),
            "garments": items,
        })
    }

    /// P1.2: Validates synced apparel hashes against `apparel_compatibility.json`.
    /// Rejects 0 hashes, >32 items, or unknown/crash-risk hashes when the catalog is loaded.
    pub fn validate_apparel_hashes(&self, hashes: &[u32]) -> Result<(), String> {
        if hashes.len() > 32 {
            return Err(format!("too many apparel items ({} > 32)", hashes.len()));
        }
        if hashes.contains(&0) {
            return Err("apparel hash 0x00000000 is invalid".into());
        }
        let guard = self.apparel_compat.read().unwrap();
        let Some(arr) = guard.get("garments").and_then(|v| v.as_array()) else {
            return Ok(());
        };
        if arr.is_empty() {
            return Ok(());
        }
        let known: HashSet<u32> = arr
            .iter()
            .filter_map(|v| {
                let is_crash = v
                    .get("crash_risk")
                    .and_then(|b| b.as_bool())
                    .unwrap_or(false);
                if is_crash {
                    return None;
                }
                v.get("hash").and_then(|h| h.as_str()).and_then(parse_hex_u32)
            })
            .collect();
        if known.is_empty() {
            return Ok(());
        }
        let mut invalid = Vec::new();
        for &h in hashes {
            if !known.contains(&h) {
                invalid.push(format!("0x{h:08x}"));
            }
        }
        if !invalid.is_empty() {
            return Err(format!(
                "unknown or crash-risk apparel hashes rejected: [{}]",
                invalid.join(", ")
            ));
        }
        Ok(())
    }

    pub fn validate_apparel_items(&self, item_hashes: &[u32], body_type: Option<&str>, force_probe: bool) -> Result<(), String> {
        if force_probe || item_hashes.is_empty() {
            return Ok(());
        }
        let guard = self.apparel_compat.read().unwrap();
        let arr = guard
            .get("garments")
            .and_then(|v| v.as_array())
            .ok_or_else(|| "apparel_compatibility.json not loaded".to_string())?;
        let mut by_hash: HashMap<u32, &str> = HashMap::with_capacity(arr.len());
        for g in arr {
            if let Some(h) = g.get("hash").and_then(|x| x.as_str()).and_then(parse_hex_u32) {
                let bt = g.get("body_type").and_then(|x| x.as_str()).unwrap_or("universal");
                by_hash.insert(h, bt);
            }
        }
        let mut invalid = Vec::new();
        for &h in item_hashes {
            match by_hash.get(&h) {
                None => invalid.push(format!("0x{:08x}(unknown)", h)),
                Some(&bt) => {
                    if let Some(req_bt) = body_type {
                        if bt != "universal" && bt != req_bt {
                            invalid.push(format!("0x{:08x}(body_type={bt}!=expected:{req_bt})", h));
                        }
                    }
                }
            }
        }
        if !invalid.is_empty() {
            return Err(format!("invalid or mismatched apparel items: [{}]", invalid.join(", ")));
        }
        Ok(())
    }

    pub fn list_businesses(&self, kind_filter: Option<&str>, q: Option<&str>, limit: usize) -> Value {
        let guard = self.properties_businesses.read().unwrap();
        let mut items = Vec::new();
        if let Some(arr) = guard.get("businesses").and_then(|v| v.as_array()) {
            for v in arr {
                if let Some(kf) = kind_filter {
                    if !v.get("type").and_then(|x| x.as_str()).unwrap_or("").eq_ignore_ascii_case(kf) {
                        continue;
                    }
                }
                if let Some(qf) = q {
                    let qlow = qf.to_ascii_lowercase();
                    let l = v.get("label").and_then(|x| x.as_str()).unwrap_or("").to_ascii_lowercase();
                    let n = v.get("name").and_then(|x| x.as_str()).unwrap_or("").to_ascii_lowercase();
                    if !l.contains(&qlow) && !n.contains(&qlow) {
                        continue;
                    }
                }
                items.push(v.clone());
                if items.len() >= limit {
                    break;
                }
            }
        }
        serde_json::json!({
            "summary": guard.get("summary").cloned().unwrap_or(Value::Null),
            "count": items.len(),
            "businesses": items,
        })
    }

    pub fn list_properties(&self) -> Value {
        let guard = self.properties_businesses.read().unwrap();
        serde_json::json!({
            "summary": guard.get("summary").cloned().unwrap_or(Value::Null),
            "properties": guard.get("properties").cloned().unwrap_or(Value::Array(vec![])),
            "garages": guard.get("garages").cloned().unwrap_or(Value::Array(vec![])),
            "gang_operations_and_banks": guard.get("gang_operations_and_banks").cloned().unwrap_or(Value::Array(vec![])),
        })
    }

    pub fn list_missions(&self) -> Value {
        self.missions_scripts.read().unwrap().clone()
    }

    pub fn add_phone_contact(&self, player_key: &str, contact: PhoneContact) -> PhoneContact {
        let mut phones = self.phones.write().unwrap();
        let box_ref = phones
            .entry(player_key.to_string())
            .or_insert_with(|| PlayerPhoneBox {
                player_key: player_key.to_string(),
                ..Default::default()
            });
        if let Some(existing) = box_ref.contacts.iter_mut().find(|c| c.number == contact.number) {
            *existing = contact.clone();
        } else {
            box_ref.contacts.push(contact.clone());
        }
        contact
    }

    pub fn list_phone_contacts(&self, player_key: &str) -> Vec<PhoneContact> {
        let phones = self.phones.read().unwrap();
        phones
            .get(player_key)
            .map(|b| b.contacts.clone())
            .unwrap_or_default()
    }

    pub fn push_phone_sms(&self, player_key: &str, sms: PhoneSms) -> PhoneSms {
        let mut phones = self.phones.write().unwrap();
        let box_ref = phones
            .entry(player_key.to_string())
            .or_insert_with(|| PlayerPhoneBox {
                player_key: player_key.to_string(),
                ..Default::default()
            });
        box_ref.messages.push(sms.clone());
        if box_ref.messages.len() > 200 {
            let drain = box_ref.messages.len() - 200;
            box_ref.messages.drain(0..drain);
        }
        sms
    }

    pub fn list_phone_sms(&self, player_key: &str) -> Vec<PhoneSms> {
        let phones = self.phones.read().unwrap();
        phones
            .get(player_key)
            .map(|b| b.messages.clone())
            .unwrap_or_default()
    }

    pub fn assign_business(&self, player_key: &str, business_id: &str, now_ms: i64) -> Result<OwnedAssetRecord, String> {
        let guard = self.properties_businesses.read().unwrap();
        let needle = business_id.trim().to_ascii_lowercase();
        let found = guard
            .get("businesses")
            .and_then(|v| v.as_array())
            .and_then(|arr| {
                arr.iter().find(|b| {
                    b.get("id").and_then(|x| x.as_str()).is_some_and(|s| s.eq_ignore_ascii_case(&needle))
                        || b.get("name").and_then(|x| x.as_str()).is_some_and(|s| s.eq_ignore_ascii_case(&needle))
                })
            })
            .ok_or_else(|| format!("unknown business id or name: {business_id}"))?;

        let rec = OwnedAssetRecord {
            id: found.get("id").and_then(|x| x.as_str()).unwrap_or(business_id).to_string(),
            name: found.get("label").and_then(|x| x.as_str()).unwrap_or(business_id).to_string(),
            kind: found.get("type").and_then(|x| x.as_str()).unwrap_or("business").to_string(),
            assigned_at_ms: now_ms,
        };
        drop(guard);

        let mut own = self.ownership.write().unwrap();
        let entry = own.entry(player_key.to_string()).or_insert_with(|| PlayerOwnedAssets {
            player_key: player_key.to_string(),
            ..Default::default()
        });
        if !entry.businesses.iter().any(|b| b.id == rec.id) {
            entry.businesses.push(rec.clone());
        }
        Ok(rec)
    }

    pub fn hydrate_owned_asset(&self, player_key: &str, rec: OwnedAssetRecord) {
        let mut own = self.ownership.write().unwrap();
        let entry = own
            .entry(player_key.to_string())
            .or_insert_with(|| PlayerOwnedAssets {
                player_key: player_key.to_string(),
                ..Default::default()
            });
        let target_vec = match rec.kind.as_str() {
            "garage" => &mut entry.garages,
            "property" => &mut entry.properties,
            _ => &mut entry.businesses,
        };
        if !target_vec.iter().any(|b| b.id == rec.id) {
            target_vec.push(rec);
        }
    }

    pub fn assign_property(&self, player_key: &str, property_id: &str, now_ms: i64) -> Result<OwnedAssetRecord, String> {
        let guard = self.properties_businesses.read().unwrap();
        let needle = property_id.trim().to_ascii_lowercase();
        let mut kind = "property";
        let found = guard
            .get("properties")
            .and_then(|v| v.as_array())
            .and_then(|arr| {
                arr.iter().find(|p| {
                    p.get("hash").and_then(|x| x.as_str()).is_some_and(|s| s.eq_ignore_ascii_case(&needle))
                        || p.get("name").and_then(|x| x.as_str()).is_some_and(|s| s.eq_ignore_ascii_case(&needle))
                })
            })
            .or_else(|| {
                kind = "garage";
                guard
                    .get("garages")
                    .and_then(|v| v.as_array())
                    .and_then(|arr| {
                        arr.iter().find(|p| {
                            p.get("hash").and_then(|x| x.as_str()).is_some_and(|s| s.eq_ignore_ascii_case(&needle))
                                || p.get("name").and_then(|x| x.as_str()).is_some_and(|s| s.eq_ignore_ascii_case(&needle))
                        })
                    })
            })
            .ok_or_else(|| format!("unknown property or garage: {property_id}"))?;

        let rec = OwnedAssetRecord {
            id: found.get("hash").and_then(|x| x.as_str()).unwrap_or(property_id).to_string(),
            name: found.get("name").and_then(|x| x.as_str()).unwrap_or(property_id).to_string(),
            kind: kind.to_string(),
            assigned_at_ms: now_ms,
        };
        drop(guard);

        let mut own = self.ownership.write().unwrap();
        let entry = own.entry(player_key.to_string()).or_insert_with(|| PlayerOwnedAssets {
            player_key: player_key.to_string(),
            ..Default::default()
        });
        let target_vec = if kind == "garage" {
            &mut entry.garages
        } else {
            &mut entry.properties
        };
        if !target_vec.iter().any(|p| p.id == rec.id) {
            target_vec.push(rec.clone());
        }
        Ok(rec)
    }

    pub fn assign_vehicle(&self, player_key: &str, rec: OwnedVehicleRecord) -> OwnedVehicleRecord {
        let mut own = self.ownership.write().unwrap();
        let entry = own.entry(player_key.to_string()).or_insert_with(|| PlayerOwnedAssets {
            player_key: player_key.to_string(),
            ..Default::default()
        });
        entry.vehicles.push(rec.clone());
        rec
    }

    pub fn player_assets(&self, player_key: &str) -> PlayerOwnedAssets {
        let own = self.ownership.read().unwrap();
        own.get(player_key).cloned().unwrap_or_else(|| PlayerOwnedAssets {
            player_key: player_key.to_string(),
            ..Default::default()
        })
    }

    /// Records a live probe outcome into the in-memory compatibility matrix and persists to disk.
    pub fn record_probe(&self, req: &ProbeRecordRequest, now_iso: &str) -> Result<bool, String> {
        match req.domain.as_str() {
            "vehicle" => {
                let mut guard = self.vehicle_compat.write().unwrap();
                let key = req.target_key.trim().to_ascii_lowercase();
                let vehicles = guard
                    .get_mut("vehicles")
                    .and_then(|v| v.as_object_mut())
                    .ok_or_else(|| "vehicles map missing".to_string())?;
                let entry = vehicles
                    .get_mut(&key)
                    .ok_or_else(|| format!("vehicle '{}' not found in compatibility matrix", key))?;
                let status = if !req.crash_risk_mods.is_empty() {
                    "crash_risk"
                } else if req.ok {
                    "safe"
                } else {
                    "unsupported"
                };
                entry["probe_status"] = Value::String(status.into());
                entry["verified_mods"] = serde_json::json!(req.verified_mods);
                entry["rejected_mods"] = serde_json::json!(req.rejected_mods);
                entry["crash_risk_mods"] = serde_json::json!(req.crash_risk_mods);
                entry["last_probed_at"] = Value::String(now_iso.into());
                let path = self.catalog_dir.join("vehicle_compatibility.json");
                if path.exists() {
                    let _ = std::fs::write(&path, serde_json::to_string_pretty(&*guard).unwrap_or_default());
                }
                Ok(true)
            }
            "weapon" => {
                let mut guard = self.weapon_compat.write().unwrap();
                let key = req.target_key.trim().to_ascii_lowercase();
                let weapons = guard
                    .get_mut("weapons")
                    .and_then(|v| v.as_object_mut())
                    .ok_or_else(|| "weapons map missing".to_string())?;
                let entry = weapons
                    .get_mut(&key)
                    .ok_or_else(|| format!("weapon '{}' not found in compatibility matrix", key))?;
                let status = if !req.crash_risk_mods.is_empty() {
                    "crash_risk"
                } else if req.ok {
                    "safe"
                } else {
                    "unsupported"
                };
                entry["probe_status"] = Value::String(status.into());
                entry["verified_attachments"] = serde_json::json!(req.verified_mods);
                entry["rejected_attachments"] = serde_json::json!(req.rejected_mods);
                entry["crash_risk_attachments"] = serde_json::json!(req.crash_risk_mods);
                entry["last_probed_at"] = Value::String(now_iso.into());
                let path = self.catalog_dir.join("weapon_compatibility.json");
                if path.exists() {
                    let _ = std::fs::write(&path, serde_json::to_string_pretty(&*guard).unwrap_or_default());
                }
                Ok(true)
            }
            other => Err(format!("unsupported probe domain: {other}")),
        }
    }
}

pub fn parse_hex_u32(s: &str) -> Option<u32> {
    let trimmed = s.trim();
    let hex = trimmed
        .strip_prefix("0x")
        .or_else(|| trimmed.strip_prefix("0X"))
        .unwrap_or(trimmed);
    u32::from_str_radix(hex, 16).ok()
}

fn resolve_catalog_dir() -> PathBuf {
    if let Ok(env_dir) = std::env::var("SIXM_CATALOG_DIR") {
        let p = PathBuf::from(env_dir);
        if p.exists() {
            return p;
        }
    }
    let candidates = [
        PathBuf::from("data/catalog"),
        PathBuf::from("framework/data/catalog"),
        PathBuf::from("../../data/catalog"),
        PathBuf::from(r"D:\gta6\Grand Theft Auto VI\framework\data\catalog"),
    ];
    for c in candidates {
        if c.join("catalog_index.json").exists() {
            return c;
        }
    }
    PathBuf::from("framework/data/catalog")
}

fn read_json_or_empty(path: &Path) -> Value {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_else(|| serde_json::json!({}))
}
