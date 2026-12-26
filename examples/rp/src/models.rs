use sixm_protocol::{CharacterDto, EntityTransform, InventoryDto, InventoryItemDto};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Account {
    pub id: Uuid,
    pub username: String,
    pub created_at_ms: i64,
    #[serde(default)]
    pub is_admin: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CustomSpawnPoint {
    pub id: Uuid,
    pub name: String,
    pub category: String,
    pub x: f32,
    pub y: f32,
    pub z: f32,
    pub heading: f32,
    pub created_by: String,
    pub created_at_ms: i64,
}

/// Per-character isolated gameplay contour (skin, spawn zone, stats, temperament & relationships).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CharacterContourState {
    pub character_id: Uuid,
    pub skin_name: String,
    pub model_hash: u32,
    pub spawn_label: String,
    pub max_health: i32,
    pub stamina: f32,
    pub temperament: f32,
    pub relationship_level: i32,
    pub relationship_state: i32,
    pub relationship_partner: String,
    pub status_note: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Character {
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

impl Character {
    pub fn full_name(&self) -> String {
        format!("{} {}", self.first_name, self.last_name)
    }

    pub fn to_dto(&self) -> CharacterDto {
        CharacterDto {
            id: self.id,
            account_id: self.account_id,
            first_name: self.first_name.clone(),
            last_name: self.last_name.clone(),
            cash: self.cash,
            bank: self.bank,
            job_id: self.job_id.clone(),
            job_grade: self.job_grade,
            health: self.health,
            armor: self.armor,
            transform: self.transform,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InventoryItem {
    pub item_id: String,
    pub label: String,
    pub quantity: u32,
    pub weight_grams: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Inventory {
    pub max_weight_grams: u32,
    pub items: Vec<InventoryItem>,
}

impl Inventory {
    pub fn total_weight_grams(&self) -> u32 {
        self.items
            .iter()
            .map(|i| i.weight_grams.saturating_mul(i.quantity))
            .sum()
    }

    pub fn to_dto(&self) -> InventoryDto {
        InventoryDto {
            max_weight_grams: self.max_weight_grams,
            items: self
                .items
                .iter()
                .map(|i| InventoryItemDto {
                    item_id: i.item_id.clone(),
                    label: i.label.clone(),
                    quantity: i.quantity,
                    weight_grams: i.weight_grams,
                })
                .collect(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum CurrencyKind {
    Cash,
    Bank,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LedgerEntry {
    pub id: Uuid,
    pub from_character_id: Option<Uuid>,
    pub to_character_id: Option<Uuid>,
    pub amount: i64,
    pub currency: CurrencyKind,
    pub reason: String,
    pub timestamp_ms: i64,
}
