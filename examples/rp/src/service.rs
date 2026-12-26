use crate::error::DomainError;
use crate::models::{Account, Character, CurrencyKind, Inventory, InventoryItem, LedgerEntry};
use crate::resources::{ResourceBus, ResourceEvent};
use crate::spatial::SpatialGrid;
use crate::storage::StoragePort;
use chrono::Utc;
use sixm_protocol::{EntityTransform, Vec3};
use std::sync::{Arc, RwLock};
use uuid::Uuid;

pub struct RpDomainService<S: StoragePort> {
    storage: Arc<S>,
    spatial: RwLock<SpatialGrid>,
    bus: RwLock<ResourceBus>,
}

impl<S: StoragePort> RpDomainService<S> {
    pub fn new(storage: Arc<S>, cell_size: f32) -> Self {
        Self {
            storage,
            spatial: RwLock::new(SpatialGrid::new(cell_size)),
            bus: RwLock::new(ResourceBus::new()),
        }
    }

    pub fn storage(&self) -> &Arc<S> {
        &self.storage
    }

    pub fn register_resource_handler<F>(&self, event_name: impl Into<String>, handler: F)
    where
        F: Fn(&ResourceEvent) + Send + Sync + 'static,
    {
        if let Ok(mut bus) = self.bus.write() {
            bus.on(event_name, handler);
        }
    }

    fn emit_event(&self, resource: &str, event: &str, payload: serde_json::Value) {
        if let Ok(bus) = self.bus.read() {
            bus.emit(&ResourceEvent {
                resource: resource.to_string(),
                event: event.to_string(),
                payload,
            });
        }
    }

    pub fn authenticate_or_register(&self, username: &str) -> Result<Account, DomainError> {
        let trimmed = username.trim();
        if trimmed.len() < 2 || trimmed.len() > 32 {
            return Err(DomainError::Validation(
                "username must be between 2 and 32 characters".into(),
            ));
        }
        let acc = self
            .storage
            .get_or_create_account(trimmed, Utc::now().timestamp_millis())?;
        self.emit_event(
            "core",
            "account:authenticated",
            serde_json::json!({ "account_id": acc.id, "username": acc.username }),
        );
        Ok(acc)
    }

    pub fn authenticate_or_register_with_id(
        &self,
        id: Uuid,
        username: &str,
    ) -> Result<Account, DomainError> {
        let trimmed = username.trim();
        if trimmed.len() < 2 || trimmed.len() > 32 {
            return Err(DomainError::Validation(
                "username must be between 2 and 32 characters".into(),
            ));
        }
        let acc = self
            .storage
            .get_or_create_account_with_id(id, trimmed, Utc::now().timestamp_millis())?;
        self.emit_event(
            "core",
            "account:authenticated",
            serde_json::json!({ "account_id": acc.id, "username": acc.username, "sso": true }),
        );
        Ok(acc)
    }

    pub fn list_characters(&self, account_id: Uuid) -> Result<Vec<Character>, DomainError> {
        self.storage.list_characters(account_id)
    }

    pub fn get_character(&self, character_id: Uuid) -> Result<Character, DomainError> {
        self.storage.get_character(character_id)
    }

    pub fn create_character(
        &self,
        account_id: Uuid,
        first_name: &str,
        last_name: &str,
    ) -> Result<Character, DomainError> {
        let first = first_name.trim();
        let last = last_name.trim();
        if first.is_empty() || last.is_empty() {
            return Err(DomainError::Validation(
                "first_name and last_name must be non-empty".into(),
            ));
        }
        let character = Character {
            id: Uuid::new_v4(),
            account_id,
            first_name: first.to_string(),
            last_name: last.to_string(),
            cash: 500,
            bank: 2500,
            job_id: "unemployed".to_string(),
            job_grade: 0,
            health: 100,
            armor: 0,
            transform: EntityTransform {
                position: Vec3 {
                    x: 0.0,
                    y: 0.0,
                    z: 10.0,
                },
                velocity: Vec3::default(),
                heading: 0.0,
                on_foot: true,
                vehicle_id: None,
                seat_index: None,
            },
        };
        self.storage.create_character(&character)?;
        self.emit_event(
            "core",
            "character:created",
            serde_json::json!({
                "character_id": character.id,
                "name": character.full_name(),
            }),
        );
        Ok(character)
    }

    pub fn set_job(
        &self,
        character_id: Uuid,
        job_id: &str,
        job_grade: u16,
    ) -> Result<Character, DomainError> {
        let updated = self
            .storage
            .update_character_job(character_id, job_id, job_grade)?;
        self.emit_event(
            "core",
            "character:job_changed",
            serde_json::json!({
                "character_id": character_id,
                "job_id": job_id,
                "job_grade": job_grade,
            }),
        );
        Ok(updated)
    }

    pub fn grant_currency(
        &self,
        to_id: Uuid,
        amount: i64,
        currency: CurrencyKind,
        reason: &str,
    ) -> Result<LedgerEntry, DomainError> {
        let entry = self.storage.transfer_currency(
            None,
            Some(to_id),
            amount,
            currency,
            reason,
            Utc::now().timestamp_millis(),
        )?;
        self.emit_event(
            "economy",
            "economy:grant",
            serde_json::json!({ "to": to_id, "amount": amount, "reason": reason }),
        );
        Ok(entry)
    }

    pub fn transfer_currency(
        &self,
        from_id: Uuid,
        to_id: Uuid,
        amount: i64,
        currency: CurrencyKind,
        reason: &str,
    ) -> Result<LedgerEntry, DomainError> {
        if from_id == to_id {
            return Err(DomainError::Validation("cannot transfer to self".into()));
        }
        let entry = self.storage.transfer_currency(
            Some(from_id),
            Some(to_id),
            amount,
            currency,
            reason,
            Utc::now().timestamp_millis(),
        )?;
        self.emit_event(
            "economy",
            "economy:transfer",
            serde_json::json!({ "from": from_id, "to": to_id, "amount": amount, "reason": reason }),
        );
        Ok(entry)
    }

    pub fn debit_currency(
        &self,
        from_id: Uuid,
        amount: i64,
        currency: CurrencyKind,
        reason: &str,
    ) -> Result<LedgerEntry, DomainError> {
        self.storage.transfer_currency(
            Some(from_id),
            None,
            amount,
            currency,
            reason,
            Utc::now().timestamp_millis(),
        )
    }

    pub fn get_inventory(&self, character_id: Uuid) -> Result<Inventory, DomainError> {
        self.storage.get_inventory(character_id)
    }

    pub fn give_item(
        &self,
        character_id: Uuid,
        item: InventoryItem,
    ) -> Result<Inventory, DomainError> {
        let inv = self.storage.upsert_inventory_item(character_id, &item)?;
        self.emit_event(
            "inventory",
            "inventory:item_added",
            serde_json::json!({
                "character_id": character_id,
                "item_id": item.item_id,
                "quantity": item.quantity,
            }),
        );
        Ok(inv)
    }

    pub fn transfer_item(
        &self,
        from_id: Uuid,
        to_id: Uuid,
        item: InventoryItem,
    ) -> Result<(Inventory, Inventory), DomainError> {
        if from_id == to_id {
            return Err(DomainError::Validation("cannot transfer item to self".into()));
        }
        // Validate recipient capacity first before removing from sender
        let target_inv = self.storage.get_inventory(to_id)?;
        let added = item.weight_grams.saturating_mul(item.quantity);
        let attempted = target_inv.total_weight_grams().saturating_add(added);
        if attempted > target_inv.max_weight_grams {
            return Err(DomainError::InventoryFull {
                max_grams: target_inv.max_weight_grams,
                attempted_grams: attempted,
            });
        }
        let from_inv = self
            .storage
            .remove_inventory_item(from_id, &item.item_id, item.quantity)?;
        let to_inv = self.storage.upsert_inventory_item(to_id, &item)?;
        self.emit_event(
            "inventory",
            "inventory:item_transferred",
            serde_json::json!({
                "from": from_id,
                "to": to_id,
                "item_id": item.item_id,
                "quantity": item.quantity,
            }),
        );
        Ok((from_inv, to_inv))
    }

    pub fn update_spatial_position(
        &self,
        character_id: Uuid,
        transform: EntityTransform,
        health: u16,
        armor: u16,
        persist: bool,
    ) -> Result<(), DomainError> {
        if let Ok(mut grid) = self.spatial.write() {
            grid.upsert(character_id, transform.position);
        }
        if persist {
            self.storage
                .update_character_transform(character_id, transform, health, armor)?;
        }
        Ok(())
    }

    pub fn remove_from_spatial(&self, character_id: Uuid) {
        if let Ok(mut grid) = self.spatial.write() {
            grid.remove(character_id);
        }
    }

    pub fn query_nearby_entities(&self, pos: Vec3, cell_radius: i32) -> Vec<Uuid> {
        self.spatial
            .read()
            .map(|g| g.query_nearby(pos, cell_radius))
            .unwrap_or_default()
    }
}
