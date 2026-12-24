use thiserror::Error;
use uuid::Uuid;

#[derive(Debug, Error)]
pub enum DomainError {
    #[error("validation error: {0}")]
    Validation(String),
    #[error("account not found: {0}")]
    AccountNotFound(String),
    #[error("character not found: {0}")]
    CharacterNotFound(Uuid),
    #[error("insufficient funds: required {required}, available {available}")]
    InsufficientFunds { required: i64, available: i64 },
    #[error("inventory capacity exceeded: max {max_grams}g, attempted {attempted_grams}g")]
    InventoryFull { max_grams: u32, attempted_grams: u32 },
    #[error("item not found or insufficient quantity: {0}")]
    InsufficientItem(String),
    #[error("invalid command: {0}")]
    InvalidCommand(String),
    #[error("storage error: {0}")]
    Storage(String),
}
