pub mod commands;
pub mod error;
pub mod models;
pub mod resources;
pub mod service;
pub mod spatial;
pub mod storage;

pub use commands::{parse_chat_input, ParsedChatInput};
pub use error::DomainError;
pub use models::{
    Account, Character, CharacterContourState, CurrencyKind, CustomSpawnPoint, Inventory,
    InventoryItem, LedgerEntry,
};
pub use resources::{ResourceBus, ResourceEvent};
pub use service::RpDomainService;
pub use spatial::SpatialGrid;
pub use storage::{
    AuthCredentialRow, PersistedBanRow, PersistedOwnedAssetRow, PersistedOwnedVehicleRow,
    PersistedPhoneContactRow, PersistedPhoneSmsRow, SqliteStorage, StoragePort,
};

#[cfg(test)]
mod tests {
    use super::*;
    use sixm_protocol::Vec3;
    use std::sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    };
    use uuid::Uuid;

    #[test]
    fn spatial_grid_tracks_movement_and_proximity() {
        let mut grid = SpatialGrid::new(100.0);
        let a = Uuid::new_v4();
        let b = Uuid::new_v4();
        let far = Uuid::new_v4();

        grid.upsert(a, Vec3 { x: 10.0, y: 10.0, z: 0.0 });
        grid.upsert(b, Vec3 { x: 95.0, y: 15.0, z: 0.0 });
        grid.upsert(far, Vec3 { x: 500.0, y: 500.0, z: 0.0 });

        let near = grid.query_nearby(Vec3 { x: 10.0, y: 10.0, z: 0.0 }, 1);
        assert!(near.contains(&a));
        assert!(near.contains(&b));
        assert!(!near.contains(&far));

        // Move `b` far away and confirm old cell is cleaned up
        grid.upsert(b, Vec3 { x: 510.0, y: 510.0, z: 0.0 });
        let near_after = grid.query_nearby(Vec3 { x: 10.0, y: 10.0, z: 0.0 }, 1);
        assert!(near_after.contains(&a));
        assert!(!near_after.contains(&b));
    }

    #[test]
    fn command_parser_handles_all_rp_commands() {
        assert_eq!(
            parse_chat_input("Hello Vice City").unwrap(),
            ParsedChatInput::LocalSpeech("Hello Vice City".into())
        );
        assert_eq!(
            parse_chat_input("/me opens the trunk").unwrap(),
            ParsedChatInput::Me("opens the trunk".into())
        );
        assert_eq!(
            parse_chat_input("/do The engine is still warm").unwrap(),
            ParsedChatInput::Do("The engine is still warm".into())
        );
        assert_eq!(
            parse_chat_input("/ooc brb 2 mins").unwrap(),
            ParsedChatInput::Ooc("brb 2 mins".into())
        );
        assert_eq!(
            parse_chat_input("/pay Jason 250").unwrap(),
            ParsedChatInput::Pay {
                target_name: "Jason".into(),
                amount: 250
            }
        );
        assert_eq!(
            parse_chat_input("/setjob Lucia police 3").unwrap(),
            ParsedChatInput::SetJob {
                target_name: "Lucia".into(),
                job_id: "police".into(),
                grade: 3
            }
        );
        assert!(matches!(
            parse_chat_input("/pay Jason -50"),
            Err(DomainError::InvalidCommand(_))
        ));
        assert!(matches!(
            parse_chat_input("/unknown foo"),
            Err(DomainError::InvalidCommand(_))
        ));
    }

    #[test]
    fn economy_prevents_negative_balance_and_rolls_back() {
        let storage = Arc::new(SqliteStorage::open_in_memory().unwrap());
        let svc = RpDomainService::new(storage, 100.0);

        let a1 = svc.authenticate_or_register("jason_dev").unwrap();
        let a2 = svc.authenticate_or_register("lucia_dev").unwrap();
        let c1 = svc.create_character(a1.id, "Jason", "Duval").unwrap();
        let c2 = svc.create_character(a2.id, "Lucia", "Caminos").unwrap();

        // Starting cash is 500; attempting to transfer 600 must fail atomically
        let err = svc
            .transfer_currency(c1.id, c2.id, 600, CurrencyKind::Cash, "overdraft")
            .unwrap_err();
        assert!(matches!(err, DomainError::InsufficientFunds { .. }));
        assert_eq!(svc.get_character(c1.id).unwrap().cash, 500);
        assert_eq!(svc.get_character(c2.id).unwrap().cash, 500);
    }

    #[test]
    fn inventory_enforces_weight_capacity_and_resource_bus_fires() {
        let storage = Arc::new(SqliteStorage::open_in_memory().unwrap());
        let svc = RpDomainService::new(storage, 100.0);
        let fired = Arc::new(AtomicUsize::new(0));
        let fired_clone = fired.clone();
        svc.register_resource_handler("inventory:item_added", move |_| {
            fired_clone.fetch_add(1, Ordering::SeqCst);
        });

        let acc = svc.authenticate_or_register("runner").unwrap();
        let ch = svc.create_character(acc.id, "Cal", "Hampton").unwrap();

        svc.give_item(
            ch.id,
            InventoryItem {
                item_id: "water".into(),
                label: "Water Bottle".into(),
                quantity: 2,
                weight_grams: 500,
            },
        )
        .unwrap();
        assert_eq!(fired.load(Ordering::SeqCst), 1);

        // Max weight is 25,000g -> adding 30,000g must fail
        let err = svc
            .give_item(
                ch.id,
                InventoryItem {
                    item_id: "anvil".into(),
                    label: "Heavy Anvil".into(),
                    quantity: 1,
                    weight_grams: 30_000,
                },
            )
            .unwrap_err();
        assert!(matches!(err, DomainError::InventoryFull { .. }));
    }
}
