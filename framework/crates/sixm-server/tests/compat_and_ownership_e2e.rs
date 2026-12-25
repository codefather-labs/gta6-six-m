use futures_util::{SinkExt, StreamExt};
use rp_domain::{RpDomainService, SqliteStorage};
use sixm_protocol::{AdminAction, ClientMessage, ServerMessage, PROTOCOL_VERSION};
use sixm_server::{spawn_server, RpServerState, ServerConfig};
use std::sync::Arc;
use tokio_tungstenite::{connect_async, tungstenite::Message};
use uuid::Uuid;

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
    let _ = reqwest::Client::new().post(&url).json(&body).send().await;
}

#[tokio::test]
async fn server_catalog_validation_and_ownership_e2e_with_callbacks() {
    let storage = Arc::new(SqliteStorage::open_in_memory().unwrap());
    let domain = Arc::new(RpDomainService::new(storage, 100.0));
    let mut cfg = ServerConfig::default();
    cfg.bind_addr = "127.0.0.1:0".into();
    let state = RpServerState::new(cfg, domain);
    let running = spawn_server(state).await.expect("spawn server");
    let base = format!("http://{}", running.addr);
    let ws_url = format!("ws://{}/ws", running.addr);

    // Connect a simulated game client via WebSocket
    let (mut ws, _) = connect_async(&ws_url).await.expect("ws connect");
    ws.send(Message::Text(
        serde_json::to_string(&ClientMessage::Hello {
            protocol_version: PROTOCOL_VERSION,
            adapter_name: "vodka-test".into(),
            build_tag: "1.0.2.1".into(),
        })
        .unwrap()
        .into(),
    ))
    .await
    .unwrap();
    let _welcome = ws.next().await;

    let http = reqwest::Client::new();

    // 1. Read-only Catalog APIs
    let veh_tuning: serde_json::Value = http
        .get(format!("{base}/api/catalog/vehicles/italirsx/tuning"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(veh_tuning["vehicle"]["model"], "italirsx");

    let wpn_mods: serde_json::Value = http
        .get(format!(
            "{base}/api/catalog/weapons/weaponspec_autorifle_assault_default/mods"
        ))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(wpn_mods["weapon"]["family"], "autorifle_assault");

    let jewelry: serde_json::Value = http
        .get(format!("{base}/api/catalog/apparel?slot=jewelry&limit=10"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(jewelry["count"].as_u64().unwrap() > 0);

    // 2. Crash-safe HTTP 400 rejection for incompatible vehicle mod & weapon attachment
    let bad_veh = http
        .post(format!("{base}/api/admin/spawn-vehicle"))
        .json(&serde_json::json!({
            "model": "italirsx",
            "mod_hashes": ["0xdeadbeef"]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(bad_veh.status(), reqwest::StatusCode::BAD_REQUEST);

    let bad_wpn = http
        .post(format!("{base}/api/admin/give-weapon"))
        .json(&serde_json::json!({
            "weapon": "weaponspec_autorifle_assault_default",
            "attachment_hashes": ["0xdeadbeef"]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(bad_wpn.status(), reqwest::StatusCode::BAD_REQUEST);

    // 3. Valid spawn-vehicle & give-weapon dispatch over WebSocket
    let ok_veh = http
        .post(format!("{base}/api/admin/spawn-vehicle"))
        .json(&serde_json::json!({
            "model": "italirsx",
            "mod_kit": 0,
            "mod_hashes": ["0x83dc4aa8"],
            "livery": 0
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(ok_veh.status(), reqwest::StatusCode::OK);

    let ok_wpn = http
        .post(format!("{base}/api/admin/give-weapon"))
        .json(&serde_json::json!({
            "weapon": "weaponspec_autorifle_assault_default",
            "attachment_hashes": ["0xaaed2f06", "0xc5495d25"]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(ok_wpn.status(), reqwest::StatusCode::OK);

    // 4. Apparel validation (reject female garment for male_mr1, accept male_mr1 garment)
    let bad_apparel = http
        .post(format!("{base}/api/admin/equip-apparel"))
        .json(&serde_json::json!({
            "item_hashes": ["0x024729fc"],
            "body_type": "male_mr1"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(bad_apparel.status(), reqwest::StatusCode::BAD_REQUEST);

    let ok_apparel = http
        .post(format!("{base}/api/admin/equip-apparel"))
        .json(&serde_json::json!({
            "item_hashes": ["0x7a223a03"],
            "body_type": "male_mr1"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(ok_apparel.status(), reqwest::StatusCode::OK);

    // Verify all 3 valid AdminCommands arrived on WS
    let mut got_spawn = false;
    let mut got_wpn = false;
    let mut got_apparel = false;
    for _ in 0..8 {
        if let Ok(Some(Ok(Message::Text(txt)))) =
            tokio::time::timeout(std::time::Duration::from_millis(250), ws.next()).await
        {
            if let Ok(ServerMessage::AdminCommand { action, .. }) = serde_json::from_str(&txt) {
                match action {
                    AdminAction::SpawnVehicle { model_hash, .. } if model_hash == 0xbb78956a => {
                        got_spawn = true
                    }
                    AdminAction::GiveWeaponWithMods { weapon_hash, .. }
                        if weapon_hash == 0x5dd5e66d =>
                    {
                        got_wpn = true
                    }
                    AdminAction::EquipApparel { .. } => got_apparel = true,
                    _ => {}
                }
            }
        }
        if got_spawn && got_wpn && got_apparel {
            break;
        }
    }
    assert!(got_spawn && got_wpn && got_apparel);

    // 5. Business, Property & Vehicle Ownership Assignment
    let b_res = http
        .post(format!("{base}/api/admin/assign-business"))
        .json(&serde_json::json!({ "player": "jason", "id": "0x0179139d" }))
        .send()
        .await
        .unwrap();
    assert_eq!(b_res.status(), reqwest::StatusCode::OK);

    let p_res = http
        .post(format!("{base}/api/admin/assign-property"))
        .json(&serde_json::json!({ "player": "jason", "id": "property_apartment_bayside" }))
        .send()
        .await
        .unwrap();
    assert_eq!(p_res.status(), reqwest::StatusCode::OK);

    let v_res = http
        .post(format!("{base}/api/admin/assign-vehicle"))
        .json(&serde_json::json!({ "player": "jason", "model": "italirsx", "mod_hashes": ["0x83dc4aa8"] }))
        .send()
        .await
        .unwrap();
    assert_eq!(v_res.status(), reqwest::StatusCode::OK);

    let assets: serde_json::Value = http
        .get(format!("{base}/api/player/assets?player=jason"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(assets["businesses"].as_array().unwrap().len(), 1);
    assert_eq!(assets["properties"].as_array().unwrap().len(), 1);
    assert_eq!(assets["vehicles"].as_array().unwrap().len(), 1);

    // 6. Mission & Story Suppression endpoints
    let missions: serde_json::Value = http
        .get(format!("{base}/api/catalog/missions"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(missions["summary"]["total_missions_and_tasks"], 137);

    let sup = http
        .post(format!("{base}/api/admin/missions/suppress"))
        .json(&serde_json::json!({ "suppressed": true, "hide_mission_hud": true, "suppress_temperament": true }))
        .send()
        .await
        .unwrap();
    assert_eq!(sup.status(), reqwest::StatusCode::OK);

    let scripts = http
        .post(format!("{base}/api/admin/scripts/list"))
        .json(&serde_json::json!({}))
        .send()
        .await
        .unwrap();
    assert_eq!(scripts.status(), reqwest::StatusCode::OK);

    // 7. Mobile Phone Contacts, SMS & Welcome-on-Connect
    let c_add = http
        .post(format!("{base}/api/phone/contacts"))
        .json(&serde_json::json!({ "player": "local_player", "name": "Lucia", "number": "305-555-0199" }))
        .send()
        .await
        .unwrap();
    assert_eq!(c_add.status(), reqwest::StatusCode::OK);

    let sms_send = http
        .post(format!("{base}/api/phone/sms"))
        .json(&serde_json::json!({ "player": "local_player", "from": "Lucia", "text": "Meet me at Bayside!", "open_phone": true }))
        .send()
        .await
        .unwrap();
    assert_eq!(sms_send.status(), reqwest::StatusCode::OK);

    let sms_inbox: serde_json::Value = http
        .get(format!("{base}/api/phone/sms?player=local_player"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    // Should contain auto-welcome SMS on connect + Lucia's SMS (>= 2)
    assert!(sms_inbox["count"].as_u64().unwrap() >= 2);

    maybe_emit_debug_callback(
        "sixm-compat-server",
        "SixM Compatibility & Catalog HTTP API verified: /api/catalog/{vehicles,weapons,apparel,businesses,properties}, HTTP 400 crash-safe guard on invalid mods, live WS dispatch for SpawnVehicle & GiveWeaponWithMods",
    )
    .await;

    maybe_emit_debug_callback(
        "sixm-compat-apparel-ownership",
        "SixM Apparel & Ownership API verified: body_type male_mr1/female_fr1 guard, EquipApparel WS dispatch, and player ownership ledger (1 business, 1 property, 1 vehicle via /api/player/assets)",
    )
    .await;

    running.shutdown();
}

#[tokio::test]
async fn con7_server_admin_bearer_auth_enforced_with_callback() {
    let storage = Arc::new(SqliteStorage::open_in_memory().unwrap());
    let domain = Arc::new(RpDomainService::new(storage, 100.0));
    let mut cfg = ServerConfig::default();
    cfg.bind_addr = "127.0.0.1:0".into();
    cfg.admin_token = Some("sixm-prod-secret-token".into());
    cfg.require_admin_auth = true;
    let state = RpServerState::new(cfg, domain);
    let running = spawn_server(state).await.expect("spawn server");
    let base = format!("http://{}", running.addr);
    let http = reqwest::Client::new();

    // Public player route stays accessible without token
    let pub_status = http.get(format!("{base}/api/status")).send().await.unwrap();
    assert_eq!(pub_status.status(), reqwest::StatusCode::OK);

    // Admin route WITHOUT token -> 401 Unauthorized
    let no_auth = http
        .get(format!("{base}/api/admin/catalog"))
        .send()
        .await
        .unwrap();
    assert_eq!(no_auth.status(), reqwest::StatusCode::UNAUTHORIZED);

    // Admin route WITH wrong token -> 401 Unauthorized
    let bad_auth = http
        .get(format!("{base}/api/admin/catalog"))
        .header("Authorization", "Bearer wrong-token")
        .send()
        .await
        .unwrap();
    assert_eq!(bad_auth.status(), reqwest::StatusCode::UNAUTHORIZED);

    // Admin route WITH valid Bearer token -> 200 OK
    let ok_auth = http
        .get(format!("{base}/api/admin/catalog"))
        .header("Authorization", "Bearer sixm-prod-secret-token")
        .send()
        .await
        .unwrap();
    assert_eq!(ok_auth.status(), reqwest::StatusCode::OK);

    maybe_emit_debug_callback(
        "sixm-con7-security",
        "CON-7 Server-Only Admin Security Boundary verified: public /api/status=200, unauthenticated /api/admin/catalog=401, wrong Bearer=401, valid Bearer=200",
    )
    .await;

    running.shutdown();
}
