use rp_domain::{CurrencyKind, InventoryItem, RpDomainService, SqliteStorage};
use sixm_protocol::{EntityTransform, Vec3};
use std::sync::{
    atomic::{AtomicUsize, Ordering},
    Arc,
};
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
    let client = reqwest::Client::new();
    let resp = client.post(&url).json(&body).send().await;
    assert!(resp.is_ok(), "failed to post debug callback to {url}: {resp:?}");
}

#[tokio::test]
async fn full_rp_domain_lifecycle_in_memory_sqlite() {
    let storage = Arc::new(SqliteStorage::open_in_memory().expect("in-memory sqlite"));
    let svc = RpDomainService::new(storage, 150.0);

    let wildcard_events = Arc::new(AtomicUsize::new(0));
    let wc = wildcard_events.clone();
    svc.register_resource_handler("*", move |_| {
        wc.fetch_add(1, Ordering::SeqCst);
    });

    // 1. Register accounts & create characters
    let acc1 = svc.authenticate_or_register("player_one").unwrap();
    let acc2 = svc.authenticate_or_register("player_two").unwrap();
    let c1 = svc.create_character(acc1.id, "Jason", "Duval").unwrap();
    let c2 = svc.create_character(acc2.id, "Lucia", "Caminos").unwrap();

    // 2. Assign job & grant salary
    let c1 = svc.set_job(c1.id, "vcpd", 2).unwrap();
    assert_eq!(c1.job_id, "vcpd");
    assert_eq!(c1.job_grade, 2);

    svc.grant_currency(c1.id, 1000, CurrencyKind::Bank, "salary")
        .unwrap();
    svc.transfer_currency(c1.id, c2.id, 250, CurrencyKind::Cash, "rp_trade")
        .unwrap();

    let c1_after = svc.get_character(c1.id).unwrap();
    let c2_after = svc.get_character(c2.id).unwrap();
    assert_eq!(c1_after.bank, 3500);
    assert_eq!(c1_after.cash, 250);
    assert_eq!(c2_after.cash, 750);

    // 3. Give & transfer inventory item
    svc.give_item(
        c1.id,
        InventoryItem {
            item_id: "medkit".into(),
            label: "First Aid Kit".into(),
            quantity: 2,
            weight_grams: 800,
        },
    )
    .unwrap();
    let (inv1, inv2) = svc
        .transfer_item(
            c1.id,
            c2.id,
            InventoryItem {
                item_id: "medkit".into(),
                label: "First Aid Kit".into(),
                quantity: 1,
                weight_grams: 800,
            },
        )
        .unwrap();
    assert_eq!(inv1.items[0].quantity, 1);
    assert_eq!(inv2.items[0].quantity, 1);

    // 4. Spatial interest update & persistence
    svc.update_spatial_position(
        c1.id,
        EntityTransform {
            position: Vec3 {
                x: 42.0,
                y: -18.0,
                z: 12.0,
            },
            velocity: Vec3::default(),
            heading: 45.0,
            on_foot: true,
            vehicle_id: None,
        },
        95,
        50,
        true,
    )
    .unwrap();
    svc.update_spatial_position(
        c2.id,
        EntityTransform {
            position: Vec3 {
                x: 60.0,
                y: -10.0,
                z: 12.0,
            },
            velocity: Vec3::default(),
            heading: 225.0,
            on_foot: true,
            vehicle_id: None,
        },
        100,
        0,
        true,
    )
    .unwrap();

    let nearby = svc.query_nearby_entities(
        Vec3 {
            x: 42.0,
            y: -18.0,
            z: 12.0,
        },
        1,
    );
    assert!(nearby.contains(&c1.id));
    assert!(nearby.contains(&c2.id));
    assert!(wildcard_events.load(Ordering::SeqCst) >= 8);

    maybe_emit_debug_callback(
        "rp-domain-lifecycle",
        &format!(
            "RP domain lifecycle verified: 2 accounts/characters, atomic economy (cash {}/{}), inventory transfer, spatial grid ({} nearby), {} resource events fired",
            c1_after.cash,
            c2_after.cash,
            nearby.len(),
            wildcard_events.load(Ordering::SeqCst)
        ),
    )
    .await;
}
