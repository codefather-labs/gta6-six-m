use crate::error::DomainError;
use crate::models::{
    Account, Character, CharacterContourState, CurrencyKind, CustomSpawnPoint, Inventory,
    InventoryItem, LedgerEntry,
};
use sixm_protocol::{EntityTransform, Vec3};
use rusqlite::{params, Connection, OptionalExtension};
use std::path::Path;
use std::sync::Mutex;
use uuid::Uuid;

/// Persisted ban row stored in SQLite `bans` table across server restarts (P0).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PersistedBanRow {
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

/// Persisted auth credential row stored in SQLite `auth_credentials` table (P0).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthCredentialRow {
    pub username: String,
    pub account_id: Uuid,
    pub salt_hex: String,
    pub password_hash_hex: String,
    pub created_at_ms: i64,
}

/// Persisted owned business/property/garage row in SQLite `owned_assets` (P1.4).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PersistedOwnedAssetRow {
    pub player_key: String,
    pub asset_id: String,
    pub name: String,
    pub kind: String,
    pub assigned_at_ms: i64,
}

/// Persisted owned vehicle row in SQLite `owned_vehicles` (P1.4).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PersistedOwnedVehicleRow {
    pub player_key: String,
    pub model: String,
    pub model_hash: String,
    pub mod_hashes_json: String,
    pub primary_colour: Option<i32>,
    pub secondary_colour: Option<i32>,
    pub livery: Option<i32>,
    pub assigned_at_ms: i64,
}

/// Persisted phone contact row in SQLite `phone_contacts` (P1.4).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PersistedPhoneContactRow {
    pub id: String,
    pub player_key: String,
    pub name: String,
    pub number: String,
    pub avatar: String,
}

/// Persisted phone SMS row in SQLite `phone_sms` (P1.4).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PersistedPhoneSmsRow {
    pub id: String,
    pub player_key: String,
    pub sender: String,
    pub recipient: String,
    pub body: String,
    pub timestamp_ms: i64,
}

/// Driven persistence port (Hexagonal Architecture).
pub trait StoragePort: Send + Sync {
    fn get_or_create_account(&self, username: &str, now_ms: i64) -> Result<Account, DomainError>;
    fn get_or_create_account_with_id(
        &self,
        id: Uuid,
        username: &str,
        now_ms: i64,
    ) -> Result<Account, DomainError> {
        let _ = id;
        self.get_or_create_account(username, now_ms)
    }
    fn list_characters(&self, account_id: Uuid) -> Result<Vec<Character>, DomainError>;
    fn get_character(&self, character_id: Uuid) -> Result<Character, DomainError>;
    fn create_character(&self, character: &Character) -> Result<(), DomainError>;
    fn update_character_job(
        &self,
        character_id: Uuid,
        job_id: &str,
        job_grade: u16,
    ) -> Result<Character, DomainError>;
    fn update_character_transform(
        &self,
        character_id: Uuid,
        transform: EntityTransform,
        health: u16,
        armor: u16,
    ) -> Result<(), DomainError>;
    fn transfer_currency(
        &self,
        from_id: Option<Uuid>,
        to_id: Option<Uuid>,
        amount: i64,
        currency: CurrencyKind,
        reason: &str,
        now_ms: i64,
    ) -> Result<LedgerEntry, DomainError>;
    fn get_inventory(&self, character_id: Uuid) -> Result<Inventory, DomainError>;
    fn upsert_inventory_item(
        &self,
        character_id: Uuid,
        item: &InventoryItem,
    ) -> Result<Inventory, DomainError>;
    fn remove_inventory_item(
        &self,
        character_id: Uuid,
        item_id: &str,
        quantity: u32,
    ) -> Result<Inventory, DomainError>;

    fn save_ban(&self, _ban: &PersistedBanRow) -> Result<(), DomainError> {
        Ok(())
    }

    fn delete_bans(&self, _account_id: Option<Uuid>, _username: Option<&str>) -> Result<usize, DomainError> {
        Ok(0)
    }

    fn load_bans(&self) -> Result<Vec<PersistedBanRow>, DomainError> {
        Ok(Vec::new())
    }

    fn create_auth_credential(&self, _cred: &AuthCredentialRow) -> Result<(), DomainError> {
        Ok(())
    }

    fn get_auth_credential(&self, _username: &str) -> Result<Option<AuthCredentialRow>, DomainError> {
        Ok(None)
    }

    fn save_character_appearance(
        &self,
        _character_id: Uuid,
        _appearance: &sixm_protocol::PlayerAppearanceState,
    ) -> Result<(), DomainError> {
        Ok(())
    }

    fn load_character_appearance(
        &self,
        _character_id: Uuid,
    ) -> Result<Option<sixm_protocol::PlayerAppearanceState>, DomainError> {
        Ok(None)
    }

    fn save_owned_asset(&self, _row: &PersistedOwnedAssetRow) -> Result<(), DomainError> {
        Ok(())
    }
    fn load_all_owned_assets(&self) -> Result<Vec<PersistedOwnedAssetRow>, DomainError> {
        Ok(Vec::new())
    }
    fn save_owned_vehicle(&self, _row: &PersistedOwnedVehicleRow) -> Result<(), DomainError> {
        Ok(())
    }
    fn load_all_owned_vehicles(&self) -> Result<Vec<PersistedOwnedVehicleRow>, DomainError> {
        Ok(Vec::new())
    }
    fn save_phone_contact(&self, _row: &PersistedPhoneContactRow) -> Result<(), DomainError> {
        Ok(())
    }
    fn load_all_phone_contacts(&self) -> Result<Vec<PersistedPhoneContactRow>, DomainError> {
        Ok(Vec::new())
    }
    fn save_phone_sms(&self, _row: &PersistedPhoneSmsRow) -> Result<(), DomainError> {
        Ok(())
    }
    fn load_all_phone_sms(&self) -> Result<Vec<PersistedPhoneSmsRow>, DomainError> {
        Ok(Vec::new())
    }

    fn set_account_admin(&self, _username: &str, _is_admin: bool) -> Result<Option<Account>, DomainError> {
        Ok(None)
    }

    fn list_accounts(&self) -> Result<Vec<Account>, DomainError> {
        Ok(Vec::new())
    }

    fn save_spawn_point(&self, _sp: &CustomSpawnPoint) -> Result<(), DomainError> {
        Ok(())
    }

    fn list_spawn_points(&self) -> Result<Vec<CustomSpawnPoint>, DomainError> {
        Ok(Vec::new())
    }

    fn delete_spawn_point(&self, _id: Uuid) -> Result<bool, DomainError> {
        Ok(false)
    }

    fn set_character_balances(
        &self,
        _character_id: Uuid,
        _cash: i64,
        _bank: i64,
    ) -> Result<(), DomainError> {
        Ok(())
    }

    fn save_character_contour(&self, _contour: &CharacterContourState) -> Result<(), DomainError> {
        Ok(())
    }

    fn load_character_contour(
        &self,
        _character_id: Uuid,
    ) -> Result<Option<CharacterContourState>, DomainError> {
        Ok(None)
    }

    fn list_character_contours(&self) -> Result<Vec<CharacterContourState>, DomainError> {
        Ok(Vec::new())
    }
}

pub struct SqliteStorage {
    conn: Mutex<Connection>,
}

impl SqliteStorage {
    pub fn open_in_memory() -> Result<Self, DomainError> {
        let conn = Connection::open_in_memory().map_err(|e| DomainError::Storage(e.to_string()))?;
        let storage = Self {
            conn: Mutex::new(conn),
        };
        storage.migrate()?;
        Ok(storage)
    }

    pub fn open_file(path: impl AsRef<Path>) -> Result<Self, DomainError> {
        let p = path.as_ref();
        if let Some(parent) = p.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)
                    .map_err(|e| DomainError::Storage(e.to_string()))?;
            }
        }
        let conn = Connection::open(p).map_err(|e| DomainError::Storage(e.to_string()))?;
        conn.execute_batch(
            "PRAGMA journal_mode = WAL; PRAGMA synchronous = NORMAL; PRAGMA busy_timeout = 5000;",
        )
        .map_err(|e| DomainError::Storage(e.to_string()))?;
        let storage = Self {
            conn: Mutex::new(conn),
        };
        storage.migrate()?;
        Ok(storage)
    }

    fn migrate(&self) -> Result<(), DomainError> {
        let conn = self.conn.lock().map_err(|e| DomainError::Storage(e.to_string()))?;
        conn.execute_batch(
            "
            PRAGMA foreign_keys = ON;
            CREATE TABLE IF NOT EXISTS accounts (
                id TEXT PRIMARY KEY,
                username TEXT NOT NULL UNIQUE,
                created_at_ms INTEGER NOT NULL,
                is_admin INTEGER NOT NULL DEFAULT 0
            );
            CREATE TABLE IF NOT EXISTS characters (
                id TEXT PRIMARY KEY,
                account_id TEXT NOT NULL REFERENCES accounts(id),
                first_name TEXT NOT NULL,
                last_name TEXT NOT NULL,
                cash INTEGER NOT NULL CHECK (cash >= 0),
                bank INTEGER NOT NULL CHECK (bank >= 0),
                job_id TEXT NOT NULL,
                job_grade INTEGER NOT NULL,
                health INTEGER NOT NULL,
                armor INTEGER NOT NULL,
                pos_x REAL NOT NULL,
                pos_y REAL NOT NULL,
                pos_z REAL NOT NULL,
                heading REAL NOT NULL,
                max_weight_grams INTEGER NOT NULL DEFAULT 25000
            );
            CREATE TABLE IF NOT EXISTS inventory_items (
                character_id TEXT NOT NULL REFERENCES characters(id) ON DELETE CASCADE,
                item_id TEXT NOT NULL,
                label TEXT NOT NULL,
                quantity INTEGER NOT NULL CHECK (quantity > 0),
                weight_grams INTEGER NOT NULL CHECK (weight_grams >= 0),
                PRIMARY KEY (character_id, item_id)
            );
            CREATE TABLE IF NOT EXISTS ledger (
                id TEXT PRIMARY KEY,
                from_character_id TEXT,
                to_character_id TEXT,
                amount INTEGER NOT NULL CHECK (amount > 0),
                currency TEXT NOT NULL,
                reason TEXT NOT NULL,
                timestamp_ms INTEGER NOT NULL
            );
            CREATE TABLE IF NOT EXISTS bans (
                ban_id TEXT PRIMARY KEY,
                session_id TEXT,
                account_id TEXT,
                username TEXT,
                rule_id TEXT NOT NULL,
                reason TEXT NOT NULL,
                score INTEGER NOT NULL,
                evidence TEXT NOT NULL,
                banned_at_ms INTEGER NOT NULL,
                expires_at_ms INTEGER
            );
            CREATE TABLE IF NOT EXISTS auth_credentials (
                username TEXT PRIMARY KEY,
                account_id TEXT NOT NULL,
                salt_hex TEXT NOT NULL,
                password_hash_hex TEXT NOT NULL,
                created_at_ms INTEGER NOT NULL
            );
            CREATE TABLE IF NOT EXISTS character_appearances (
                character_id TEXT PRIMARY KEY,
                model_hash INTEGER NOT NULL,
                apparel_hashes_json TEXT NOT NULL,
                version INTEGER NOT NULL
            );
            CREATE TABLE IF NOT EXISTS owned_assets (
                player_key TEXT NOT NULL,
                asset_id TEXT NOT NULL,
                name TEXT NOT NULL,
                kind TEXT NOT NULL,
                assigned_at_ms INTEGER NOT NULL,
                PRIMARY KEY (player_key, kind, asset_id)
            );
            CREATE TABLE IF NOT EXISTS owned_vehicles (
                player_key TEXT NOT NULL,
                model TEXT NOT NULL,
                model_hash TEXT NOT NULL,
                mod_hashes_json TEXT NOT NULL,
                primary_colour INTEGER,
                secondary_colour INTEGER,
                livery INTEGER,
                assigned_at_ms INTEGER NOT NULL,
                PRIMARY KEY (player_key, model_hash, assigned_at_ms)
            );
            CREATE TABLE IF NOT EXISTS phone_contacts (
                id TEXT PRIMARY KEY,
                player_key TEXT NOT NULL,
                name TEXT NOT NULL,
                number TEXT NOT NULL,
                avatar TEXT NOT NULL
            );
            CREATE TABLE IF NOT EXISTS phone_sms (
                id TEXT PRIMARY KEY,
                player_key TEXT NOT NULL,
                sender TEXT NOT NULL,
                recipient TEXT NOT NULL,
                body TEXT NOT NULL,
                timestamp_ms INTEGER NOT NULL
            );
            CREATE TABLE IF NOT EXISTS custom_spawn_points (
                id TEXT PRIMARY KEY,
                name TEXT NOT NULL,
                category TEXT NOT NULL,
                x REAL NOT NULL,
                y REAL NOT NULL,
                z REAL NOT NULL,
                heading REAL NOT NULL,
                created_by TEXT NOT NULL,
                created_at_ms INTEGER NOT NULL
            );
            CREATE TABLE IF NOT EXISTS character_contours (
                character_id TEXT PRIMARY KEY,
                skin_name TEXT NOT NULL,
                model_hash INTEGER NOT NULL,
                spawn_label TEXT NOT NULL,
                max_health INTEGER NOT NULL,
                stamina REAL NOT NULL,
                temperament REAL NOT NULL,
                relationship_level INTEGER NOT NULL,
                relationship_state INTEGER NOT NULL,
                relationship_partner TEXT NOT NULL,
                status_note TEXT NOT NULL
            );
            ",
        )
        .map_err(|e| DomainError::Storage(e.to_string()))?;
        // Migration-safe for existing databases created prior to `accounts.is_admin`.
        let _ = conn.execute(
            "ALTER TABLE accounts ADD COLUMN is_admin INTEGER NOT NULL DEFAULT 0",
            [],
        );
        Ok(())
    }

    fn row_to_character(row: &rusqlite::Row<'_>) -> rusqlite::Result<Character> {
        let id_str: String = row.get(0)?;
        let acc_str: String = row.get(1)?;
        Ok(Character {
            id: Uuid::parse_str(&id_str).unwrap_or_default(),
            account_id: Uuid::parse_str(&acc_str).unwrap_or_default(),
            first_name: row.get(2)?,
            last_name: row.get(3)?,
            cash: row.get(4)?,
            bank: row.get(5)?,
            job_id: row.get(6)?,
            job_grade: row.get(7)?,
            health: row.get(8)?,
            armor: row.get(9)?,
            transform: EntityTransform {
                position: Vec3 {
                    x: row.get(10)?,
                    y: row.get(11)?,
                    z: row.get(12)?,
                },
                velocity: Vec3::default(),
                heading: row.get(13)?,
                on_foot: true,
                vehicle_id: None,
                seat_index: None,
            },
        })
    }

    fn load_inventory_locked(
        conn: &Connection,
        character_id: Uuid,
    ) -> Result<Inventory, DomainError> {
        let max_weight_grams: u32 = conn
            .query_row(
                "SELECT max_weight_grams FROM characters WHERE id = ?1",
                params![character_id.to_string()],
                |r| r.get(0),
            )
            .optional()
            .map_err(|e| DomainError::Storage(e.to_string()))?
            .ok_or(DomainError::CharacterNotFound(character_id))?;

        let mut stmt = conn
            .prepare(
                "SELECT item_id, label, quantity, weight_grams FROM inventory_items WHERE character_id = ?1 ORDER BY item_id",
            )
            .map_err(|e| DomainError::Storage(e.to_string()))?;
        let items = stmt
            .query_map(params![character_id.to_string()], |r| {
                Ok(InventoryItem {
                    item_id: r.get(0)?,
                    label: r.get(1)?,
                    quantity: r.get(2)?,
                    weight_grams: r.get(3)?,
                })
            })
            .map_err(|e| DomainError::Storage(e.to_string()))?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| DomainError::Storage(e.to_string()))?;

        Ok(Inventory {
            max_weight_grams,
            items,
        })
    }
}

impl StoragePort for SqliteStorage {
    fn get_or_create_account(&self, username: &str, now_ms: i64) -> Result<Account, DomainError> {
        let conn = self.conn.lock().map_err(|e| DomainError::Storage(e.to_string()))?;
        if let Some(acc) = conn
            .query_row(
                "SELECT id, username, created_at_ms, is_admin FROM accounts WHERE username = ?1",
                params![username],
                |r| {
                    let id_str: String = r.get(0)?;
                    let is_admin_int: i64 = r.get(3).unwrap_or(0);
                    Ok(Account {
                        id: Uuid::parse_str(&id_str).unwrap_or_default(),
                        username: r.get(1)?,
                        created_at_ms: r.get(2)?,
                        is_admin: is_admin_int != 0,
                    })
                },
            )
            .optional()
            .map_err(|e| DomainError::Storage(e.to_string()))?
        {
            return Ok(acc);
        }

        let acc = Account {
            id: Uuid::new_v4(),
            username: username.to_string(),
            created_at_ms: now_ms,
            is_admin: false,
        };
        conn.execute(
            "INSERT INTO accounts (id, username, created_at_ms, is_admin) VALUES (?1, ?2, ?3, 0)",
            params![acc.id.to_string(), &acc.username, acc.created_at_ms],
        )
        .map_err(|e| DomainError::Storage(e.to_string()))?;
        Ok(acc)
    }

    fn get_or_create_account_with_id(
        &self,
        id: Uuid,
        username: &str,
        now_ms: i64,
    ) -> Result<Account, DomainError> {
        let conn = self.conn.lock().map_err(|e| DomainError::Storage(e.to_string()))?;
        if let Some(acc) = conn
            .query_row(
                "SELECT id, username, created_at_ms, is_admin FROM accounts WHERE id = ?1 OR LOWER(username) = LOWER(?2)",
                params![id.to_string(), username],
                |r| {
                    let id_str: String = r.get(0)?;
                    let is_admin_int: i64 = r.get(3).unwrap_or(0);
                    Ok(Account {
                        id: Uuid::parse_str(&id_str).unwrap_or(id),
                        username: r.get(1)?,
                        created_at_ms: r.get(2)?,
                        is_admin: is_admin_int != 0,
                    })
                },
            )
            .optional()
            .map_err(|e| DomainError::Storage(e.to_string()))?
        {
            return Ok(acc);
        }

        let acc = Account {
            id,
            username: username.to_string(),
            created_at_ms: now_ms,
            is_admin: false,
        };
        conn.execute(
            "INSERT INTO accounts (id, username, created_at_ms, is_admin) VALUES (?1, ?2, ?3, 0)",
            params![acc.id.to_string(), &acc.username, acc.created_at_ms],
        )
        .map_err(|e| DomainError::Storage(e.to_string()))?;
        Ok(acc)
    }

    fn list_characters(&self, account_id: Uuid) -> Result<Vec<Character>, DomainError> {
        let conn = self.conn.lock().map_err(|e| DomainError::Storage(e.to_string()))?;
        let mut stmt = conn
            .prepare(
                "SELECT id, account_id, first_name, last_name, cash, bank, job_id, job_grade, health, armor, pos_x, pos_y, pos_z, heading
                 FROM characters WHERE account_id = ?1 ORDER BY first_name, last_name",
            )
            .map_err(|e| DomainError::Storage(e.to_string()))?;
        let rows = stmt
            .query_map(params![account_id.to_string()], Self::row_to_character)
            .map_err(|e| DomainError::Storage(e.to_string()))?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| DomainError::Storage(e.to_string()))?;
        Ok(rows)
    }

    fn get_character(&self, character_id: Uuid) -> Result<Character, DomainError> {
        let conn = self.conn.lock().map_err(|e| DomainError::Storage(e.to_string()))?;
        conn.query_row(
            "SELECT id, account_id, first_name, last_name, cash, bank, job_id, job_grade, health, armor, pos_x, pos_y, pos_z, heading
             FROM characters WHERE id = ?1",
            params![character_id.to_string()],
            Self::row_to_character,
        )
        .optional()
        .map_err(|e| DomainError::Storage(e.to_string()))?
        .ok_or(DomainError::CharacterNotFound(character_id))
    }

    fn create_character(&self, c: &Character) -> Result<(), DomainError> {
        let conn = self.conn.lock().map_err(|e| DomainError::Storage(e.to_string()))?;
        conn.execute(
            "INSERT INTO characters (id, account_id, first_name, last_name, cash, bank, job_id, job_grade, health, armor, pos_x, pos_y, pos_z, heading)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)",
            params![
                c.id.to_string(),
                c.account_id.to_string(),
                &c.first_name,
                &c.last_name,
                c.cash,
                c.bank,
                &c.job_id,
                c.job_grade,
                c.health,
                c.armor,
                c.transform.position.x,
                c.transform.position.y,
                c.transform.position.z,
                c.transform.heading,
            ],
        )
        .map_err(|e| DomainError::Storage(e.to_string()))?;
        Ok(())
    }

    fn update_character_job(
        &self,
        character_id: Uuid,
        job_id: &str,
        job_grade: u16,
    ) -> Result<Character, DomainError> {
        {
            let conn = self.conn.lock().map_err(|e| DomainError::Storage(e.to_string()))?;
            let changed = conn
                .execute(
                    "UPDATE characters SET job_id = ?1, job_grade = ?2 WHERE id = ?3",
                    params![job_id, job_grade, character_id.to_string()],
                )
                .map_err(|e| DomainError::Storage(e.to_string()))?;
            if changed == 0 {
                return Err(DomainError::CharacterNotFound(character_id));
            }
        }
        self.get_character(character_id)
    }

    fn update_character_transform(
        &self,
        character_id: Uuid,
        transform: EntityTransform,
        health: u16,
        armor: u16,
    ) -> Result<(), DomainError> {
        let conn = self.conn.lock().map_err(|e| DomainError::Storage(e.to_string()))?;
        let changed = conn
            .execute(
                "UPDATE characters SET pos_x = ?1, pos_y = ?2, pos_z = ?3, heading = ?4, health = ?5, armor = ?6 WHERE id = ?7",
                params![
                    transform.position.x,
                    transform.position.y,
                    transform.position.z,
                    transform.heading,
                    health,
                    armor,
                    character_id.to_string()
                ],
            )
            .map_err(|e| DomainError::Storage(e.to_string()))?;
        if changed == 0 {
            return Err(DomainError::CharacterNotFound(character_id));
        }
        Ok(())
    }

    fn transfer_currency(
        &self,
        from_id: Option<Uuid>,
        to_id: Option<Uuid>,
        amount: i64,
        currency: CurrencyKind,
        reason: &str,
        now_ms: i64,
    ) -> Result<LedgerEntry, DomainError> {
        if amount <= 0 {
            return Err(DomainError::Validation("transfer amount must be > 0".into()));
        }
        let col = match currency {
            CurrencyKind::Cash => "cash",
            CurrencyKind::Bank => "bank",
        };
        let mut conn = self.conn.lock().map_err(|e| DomainError::Storage(e.to_string()))?;
        let tx = conn
            .transaction()
            .map_err(|e| DomainError::Storage(e.to_string()))?;

        if let Some(src) = from_id {
            let available: i64 = tx
                .query_row(
                    &format!("SELECT {col} FROM characters WHERE id = ?1"),
                    params![src.to_string()],
                    |r| r.get(0),
                )
                .optional()
                .map_err(|e| DomainError::Storage(e.to_string()))?
                .ok_or(DomainError::CharacterNotFound(src))?;

            if available < amount {
                return Err(DomainError::InsufficientFunds {
                    required: amount,
                    available,
                });
            }
            tx.execute(
                &format!("UPDATE characters SET {col} = {col} - ?1 WHERE id = ?2"),
                params![amount, src.to_string()],
            )
            .map_err(|e| DomainError::Storage(e.to_string()))?;
        }

        if let Some(dst) = to_id {
            let changed = tx
                .execute(
                    &format!("UPDATE characters SET {col} = {col} + ?1 WHERE id = ?2"),
                    params![amount, dst.to_string()],
                )
                .map_err(|e| DomainError::Storage(e.to_string()))?;
            if changed == 0 {
                return Err(DomainError::CharacterNotFound(dst));
            }
        }

        let entry = LedgerEntry {
            id: Uuid::new_v4(),
            from_character_id: from_id,
            to_character_id: to_id,
            amount,
            currency,
            reason: reason.to_string(),
            timestamp_ms: now_ms,
        };
        tx.execute(
            "INSERT INTO ledger (id, from_character_id, to_character_id, amount, currency, reason, timestamp_ms)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                entry.id.to_string(),
                entry.from_character_id.map(|u| u.to_string()),
                entry.to_character_id.map(|u| u.to_string()),
                entry.amount,
                col,
                &entry.reason,
                entry.timestamp_ms,
            ],
        )
        .map_err(|e| DomainError::Storage(e.to_string()))?;

        tx.commit().map_err(|e| DomainError::Storage(e.to_string()))?;
        Ok(entry)
    }

    fn get_inventory(&self, character_id: Uuid) -> Result<Inventory, DomainError> {
        let conn = self.conn.lock().map_err(|e| DomainError::Storage(e.to_string()))?;
        Self::load_inventory_locked(&conn, character_id)
    }

    fn upsert_inventory_item(
        &self,
        character_id: Uuid,
        item: &InventoryItem,
    ) -> Result<Inventory, DomainError> {
        if item.quantity == 0 {
            return Err(DomainError::Validation("item quantity must be > 0".into()));
        }
        let mut conn = self.conn.lock().map_err(|e| DomainError::Storage(e.to_string()))?;
        let tx = conn
            .transaction()
            .map_err(|e| DomainError::Storage(e.to_string()))?;

        let inv = Self::load_inventory_locked(&tx, character_id)?;
        let added_weight = item.weight_grams.saturating_mul(item.quantity);
        let attempted = inv.total_weight_grams().saturating_add(added_weight);
        if attempted > inv.max_weight_grams {
            return Err(DomainError::InventoryFull {
                max_grams: inv.max_weight_grams,
                attempted_grams: attempted,
            });
        }

        tx.execute(
            "INSERT INTO inventory_items (character_id, item_id, label, quantity, weight_grams)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(character_id, item_id) DO UPDATE SET quantity = quantity + excluded.quantity",
            params![
                character_id.to_string(),
                &item.item_id,
                &item.label,
                item.quantity,
                item.weight_grams,
            ],
        )
        .map_err(|e| DomainError::Storage(e.to_string()))?;

        let updated = Self::load_inventory_locked(&tx, character_id)?;
        tx.commit().map_err(|e| DomainError::Storage(e.to_string()))?;
        Ok(updated)
    }

    fn remove_inventory_item(
        &self,
        character_id: Uuid,
        item_id: &str,
        quantity: u32,
    ) -> Result<Inventory, DomainError> {
        if quantity == 0 {
            return Err(DomainError::Validation("remove quantity must be > 0".into()));
        }
        let mut conn = self.conn.lock().map_err(|e| DomainError::Storage(e.to_string()))?;
        let tx = conn
            .transaction()
            .map_err(|e| DomainError::Storage(e.to_string()))?;

        let current_qty: Option<u32> = tx
            .query_row(
                "SELECT quantity FROM inventory_items WHERE character_id = ?1 AND item_id = ?2",
                params![character_id.to_string(), item_id],
                |r| r.get(0),
            )
            .optional()
            .map_err(|e| DomainError::Storage(e.to_string()))?;

        let current = current_qty.ok_or_else(|| DomainError::InsufficientItem(item_id.into()))?;
        if current < quantity {
            return Err(DomainError::InsufficientItem(item_id.into()));
        }

        if current == quantity {
            tx.execute(
                "DELETE FROM inventory_items WHERE character_id = ?1 AND item_id = ?2",
                params![character_id.to_string(), item_id],
            )
            .map_err(|e| DomainError::Storage(e.to_string()))?;
        } else {
            tx.execute(
                "UPDATE inventory_items SET quantity = quantity - ?1 WHERE character_id = ?2 AND item_id = ?3",
                params![quantity, character_id.to_string(), item_id],
            )
            .map_err(|e| DomainError::Storage(e.to_string()))?;
        }

        let updated = Self::load_inventory_locked(&tx, character_id)?;
        tx.commit().map_err(|e| DomainError::Storage(e.to_string()))?;
        Ok(updated)
    }

    fn save_ban(&self, ban: &PersistedBanRow) -> Result<(), DomainError> {
        let conn = self.conn.lock().map_err(|e| DomainError::Storage(e.to_string()))?;
        conn.execute(
            "INSERT OR REPLACE INTO bans (ban_id, session_id, account_id, username, rule_id, reason, score, evidence, banned_at_ms, expires_at_ms)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            params![
                ban.ban_id.to_string(),
                ban.session_id.map(|u| u.to_string()),
                ban.account_id.map(|u| u.to_string()),
                ban.username,
                ban.rule_id,
                ban.reason,
                ban.score,
                ban.evidence,
                ban.banned_at_ms,
                ban.expires_at_ms,
            ],
        )
        .map_err(|e| DomainError::Storage(e.to_string()))?;
        Ok(())
    }

    fn delete_bans(&self, account_id: Option<Uuid>, username: Option<&str>) -> Result<usize, DomainError> {
        let conn = self.conn.lock().map_err(|e| DomainError::Storage(e.to_string()))?;
        let mut removed = 0usize;
        if let Some(aid) = account_id {
            removed += conn
                .execute("DELETE FROM bans WHERE account_id = ?1", params![aid.to_string()])
                .map_err(|e| DomainError::Storage(e.to_string()))?;
        }
        if let Some(u) = username {
            removed += conn
                .execute("DELETE FROM bans WHERE LOWER(username) = LOWER(?1)", params![u])
                .map_err(|e| DomainError::Storage(e.to_string()))?;
        }
        Ok(removed)
    }

    fn load_bans(&self) -> Result<Vec<PersistedBanRow>, DomainError> {
        let conn = self.conn.lock().map_err(|e| DomainError::Storage(e.to_string()))?;
        let mut stmt = conn
            .prepare(
                "SELECT ban_id, session_id, account_id, username, rule_id, reason, score, evidence, banned_at_ms, expires_at_ms FROM bans",
            )
            .map_err(|e| DomainError::Storage(e.to_string()))?;
        let rows = stmt
            .query_map([], |r| {
                let ban_id_s: String = r.get(0)?;
                let sid_s: Option<String> = r.get(1)?;
                let aid_s: Option<String> = r.get(2)?;
                Ok(PersistedBanRow {
                    ban_id: Uuid::parse_str(&ban_id_s).unwrap_or_else(|_| Uuid::new_v4()),
                    session_id: sid_s.and_then(|s| Uuid::parse_str(&s).ok()),
                    account_id: aid_s.and_then(|s| Uuid::parse_str(&s).ok()),
                    username: r.get(3)?,
                    rule_id: r.get(4)?,
                    reason: r.get(5)?,
                    score: r.get(6)?,
                    evidence: r.get(7)?,
                    banned_at_ms: r.get(8)?,
                    expires_at_ms: r.get(9)?,
                })
            })
            .map_err(|e| DomainError::Storage(e.to_string()))?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(|e| DomainError::Storage(e.to_string()))?);
        }
        Ok(out)
    }

    fn create_auth_credential(&self, cred: &AuthCredentialRow) -> Result<(), DomainError> {
        let conn = self.conn.lock().map_err(|e| DomainError::Storage(e.to_string()))?;
        conn.execute(
            "INSERT INTO auth_credentials (username, account_id, salt_hex, password_hash_hex, created_at_ms)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                cred.username.to_ascii_lowercase(),
                cred.account_id.to_string(),
                cred.salt_hex,
                cred.password_hash_hex,
                cred.created_at_ms,
            ],
        )
        .map_err(|e| DomainError::Storage(e.to_string()))?;
        Ok(())
    }

    fn get_auth_credential(&self, username: &str) -> Result<Option<AuthCredentialRow>, DomainError> {
        let conn = self.conn.lock().map_err(|e| DomainError::Storage(e.to_string()))?;
        conn.query_row(
            "SELECT username, account_id, salt_hex, password_hash_hex, created_at_ms FROM auth_credentials WHERE username = ?1",
            params![username.to_ascii_lowercase()],
            |r| {
                let aid_s: String = r.get(1)?;
                Ok(AuthCredentialRow {
                    username: r.get(0)?,
                    account_id: Uuid::parse_str(&aid_s).unwrap_or_else(|_| Uuid::nil()),
                    salt_hex: r.get(2)?,
                    password_hash_hex: r.get(3)?,
                    created_at_ms: r.get(4)?,
                })
            },
        )
        .optional()
        .map_err(|e| DomainError::Storage(e.to_string()))
    }

    fn save_character_appearance(
        &self,
        character_id: Uuid,
        appearance: &sixm_protocol::PlayerAppearanceState,
    ) -> Result<(), DomainError> {
        let conn = self.conn.lock().map_err(|e| DomainError::Storage(e.to_string()))?;
        let hashes_json = serde_json::to_string(&appearance.apparel_hashes)
            .map_err(|e| DomainError::Storage(e.to_string()))?;
        conn.execute(
            "INSERT OR REPLACE INTO character_appearances (character_id, model_hash, apparel_hashes_json, version)
             VALUES (?1, ?2, ?3, ?4)",
            params![
                character_id.to_string(),
                appearance.model_hash as i64,
                hashes_json,
                appearance.version as i64,
            ],
        )
        .map_err(|e| DomainError::Storage(e.to_string()))?;
        Ok(())
    }

    fn load_character_appearance(
        &self,
        character_id: Uuid,
    ) -> Result<Option<sixm_protocol::PlayerAppearanceState>, DomainError> {
        let conn = self.conn.lock().map_err(|e| DomainError::Storage(e.to_string()))?;
        conn.query_row(
            "SELECT model_hash, apparel_hashes_json, version FROM character_appearances WHERE character_id = ?1",
            params![character_id.to_string()],
            |r| {
                let mh: i64 = r.get(0)?;
                let hj: String = r.get(1)?;
                let ver: i64 = r.get(2)?;
                let apparel_hashes: Vec<u32> = serde_json::from_str(&hj).unwrap_or_default();
                Ok(sixm_protocol::PlayerAppearanceState {
                    model_hash: mh as u32,
                    apparel_hashes,
                    version: ver as u32,
                })
            },
        )
        .optional()
        .map_err(|e| DomainError::Storage(e.to_string()))
    }

    fn save_owned_asset(&self, row: &PersistedOwnedAssetRow) -> Result<(), DomainError> {
        let conn = self.conn.lock().map_err(|e| DomainError::Storage(e.to_string()))?;
        conn.execute(
            "INSERT OR REPLACE INTO owned_assets (player_key, asset_id, name, kind, assigned_at_ms)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![row.player_key, row.asset_id, row.name, row.kind, row.assigned_at_ms],
        )
        .map_err(|e| DomainError::Storage(e.to_string()))?;
        Ok(())
    }

    fn load_all_owned_assets(&self) -> Result<Vec<PersistedOwnedAssetRow>, DomainError> {
        let conn = self.conn.lock().map_err(|e| DomainError::Storage(e.to_string()))?;
        let mut stmt = conn
            .prepare("SELECT player_key, asset_id, name, kind, assigned_at_ms FROM owned_assets")
            .map_err(|e| DomainError::Storage(e.to_string()))?;
        let rows = stmt
            .query_map([], |r| {
                Ok(PersistedOwnedAssetRow {
                    player_key: r.get(0)?,
                    asset_id: r.get(1)?,
                    name: r.get(2)?,
                    kind: r.get(3)?,
                    assigned_at_ms: r.get(4)?,
                })
            })
            .map_err(|e| DomainError::Storage(e.to_string()))?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(|e| DomainError::Storage(e.to_string()))?);
        }
        Ok(out)
    }

    fn save_owned_vehicle(&self, row: &PersistedOwnedVehicleRow) -> Result<(), DomainError> {
        let conn = self.conn.lock().map_err(|e| DomainError::Storage(e.to_string()))?;
        conn.execute(
            "INSERT OR REPLACE INTO owned_vehicles (player_key, model, model_hash, mod_hashes_json, primary_colour, secondary_colour, livery, assigned_at_ms)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![
                row.player_key,
                row.model,
                row.model_hash,
                row.mod_hashes_json,
                row.primary_colour,
                row.secondary_colour,
                row.livery,
                row.assigned_at_ms
            ],
        )
        .map_err(|e| DomainError::Storage(e.to_string()))?;
        Ok(())
    }

    fn load_all_owned_vehicles(&self) -> Result<Vec<PersistedOwnedVehicleRow>, DomainError> {
        let conn = self.conn.lock().map_err(|e| DomainError::Storage(e.to_string()))?;
        let mut stmt = conn
            .prepare("SELECT player_key, model, model_hash, mod_hashes_json, primary_colour, secondary_colour, livery, assigned_at_ms FROM owned_vehicles")
            .map_err(|e| DomainError::Storage(e.to_string()))?;
        let rows = stmt
            .query_map([], |r| {
                Ok(PersistedOwnedVehicleRow {
                    player_key: r.get(0)?,
                    model: r.get(1)?,
                    model_hash: r.get(2)?,
                    mod_hashes_json: r.get(3)?,
                    primary_colour: r.get(4)?,
                    secondary_colour: r.get(5)?,
                    livery: r.get(6)?,
                    assigned_at_ms: r.get(7)?,
                })
            })
            .map_err(|e| DomainError::Storage(e.to_string()))?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(|e| DomainError::Storage(e.to_string()))?);
        }
        Ok(out)
    }

    fn save_phone_contact(&self, row: &PersistedPhoneContactRow) -> Result<(), DomainError> {
        let conn = self.conn.lock().map_err(|e| DomainError::Storage(e.to_string()))?;
        conn.execute(
            "INSERT OR REPLACE INTO phone_contacts (id, player_key, name, number, avatar)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![row.id, row.player_key, row.name, row.number, row.avatar],
        )
        .map_err(|e| DomainError::Storage(e.to_string()))?;
        Ok(())
    }

    fn load_all_phone_contacts(&self) -> Result<Vec<PersistedPhoneContactRow>, DomainError> {
        let conn = self.conn.lock().map_err(|e| DomainError::Storage(e.to_string()))?;
        let mut stmt = conn
            .prepare("SELECT id, player_key, name, number, avatar FROM phone_contacts")
            .map_err(|e| DomainError::Storage(e.to_string()))?;
        let rows = stmt
            .query_map([], |r| {
                Ok(PersistedPhoneContactRow {
                    id: r.get(0)?,
                    player_key: r.get(1)?,
                    name: r.get(2)?,
                    number: r.get(3)?,
                    avatar: r.get(4)?,
                })
            })
            .map_err(|e| DomainError::Storage(e.to_string()))?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(|e| DomainError::Storage(e.to_string()))?);
        }
        Ok(out)
    }

    fn save_phone_sms(&self, row: &PersistedPhoneSmsRow) -> Result<(), DomainError> {
        let conn = self.conn.lock().map_err(|e| DomainError::Storage(e.to_string()))?;
        conn.execute(
            "INSERT OR REPLACE INTO phone_sms (id, player_key, sender, recipient, body, timestamp_ms)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                row.id,
                row.player_key,
                row.sender,
                row.recipient,
                row.body,
                row.timestamp_ms
            ],
        )
        .map_err(|e| DomainError::Storage(e.to_string()))?;
        Ok(())
    }

    fn load_all_phone_sms(&self) -> Result<Vec<PersistedPhoneSmsRow>, DomainError> {
        let conn = self.conn.lock().map_err(|e| DomainError::Storage(e.to_string()))?;
        let mut stmt = conn
            .prepare("SELECT id, player_key, sender, recipient, body, timestamp_ms FROM phone_sms ORDER BY timestamp_ms ASC")
            .map_err(|e| DomainError::Storage(e.to_string()))?;
        let rows = stmt
            .query_map([], |r| {
                Ok(PersistedPhoneSmsRow {
                    id: r.get(0)?,
                    player_key: r.get(1)?,
                    sender: r.get(2)?,
                    recipient: r.get(3)?,
                    body: r.get(4)?,
                    timestamp_ms: r.get(5)?,
                })
            })
            .map_err(|e| DomainError::Storage(e.to_string()))?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(|e| DomainError::Storage(e.to_string()))?);
        }
        Ok(out)
    }

    fn set_account_admin(&self, username: &str, is_admin: bool) -> Result<Option<Account>, DomainError> {
        let conn = self.conn.lock().map_err(|e| DomainError::Storage(e.to_string()))?;
        let flag = if is_admin { 1i64 } else { 0i64 };
        let updated = conn
            .execute(
                "UPDATE accounts SET is_admin = ?1 WHERE LOWER(username) = LOWER(?2)",
                params![flag, username],
            )
            .map_err(|e| DomainError::Storage(e.to_string()))?;
        if updated == 0 {
            return Ok(None);
        }
        conn.query_row(
            "SELECT id, username, created_at_ms, is_admin FROM accounts WHERE LOWER(username) = LOWER(?1)",
            params![username],
            |r| {
                let id_str: String = r.get(0)?;
                let is_admin_int: i64 = r.get(3).unwrap_or(0);
                Ok(Account {
                    id: Uuid::parse_str(&id_str).unwrap_or_default(),
                    username: r.get(1)?,
                    created_at_ms: r.get(2)?,
                    is_admin: is_admin_int != 0,
                })
            },
        )
        .optional()
        .map_err(|e| DomainError::Storage(e.to_string()))
    }

    fn list_accounts(&self) -> Result<Vec<Account>, DomainError> {
        let conn = self.conn.lock().map_err(|e| DomainError::Storage(e.to_string()))?;
        let mut stmt = conn
            .prepare("SELECT id, username, created_at_ms, is_admin FROM accounts ORDER BY created_at_ms ASC")
            .map_err(|e| DomainError::Storage(e.to_string()))?;
        let rows = stmt
            .query_map([], |r| {
                let id_str: String = r.get(0)?;
                let is_admin_int: i64 = r.get(3).unwrap_or(0);
                Ok(Account {
                    id: Uuid::parse_str(&id_str).unwrap_or_default(),
                    username: r.get(1)?,
                    created_at_ms: r.get(2)?,
                    is_admin: is_admin_int != 0,
                })
            })
            .map_err(|e| DomainError::Storage(e.to_string()))?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(|e| DomainError::Storage(e.to_string()))?);
        }
        Ok(out)
    }

    fn save_spawn_point(&self, sp: &CustomSpawnPoint) -> Result<(), DomainError> {
        let conn = self.conn.lock().map_err(|e| DomainError::Storage(e.to_string()))?;
        conn.execute(
            "INSERT OR REPLACE INTO custom_spawn_points (id, name, category, x, y, z, heading, created_by, created_at_ms)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![
                sp.id.to_string(),
                sp.name,
                sp.category,
                sp.x,
                sp.y,
                sp.z,
                sp.heading,
                sp.created_by,
                sp.created_at_ms
            ],
        )
        .map_err(|e| DomainError::Storage(e.to_string()))?;
        Ok(())
    }

    fn list_spawn_points(&self) -> Result<Vec<CustomSpawnPoint>, DomainError> {
        let conn = self.conn.lock().map_err(|e| DomainError::Storage(e.to_string()))?;
        let mut stmt = conn
            .prepare("SELECT id, name, category, x, y, z, heading, created_by, created_at_ms FROM custom_spawn_points ORDER BY created_at_ms ASC")
            .map_err(|e| DomainError::Storage(e.to_string()))?;
        let rows = stmt
            .query_map([], |r| {
                let id_str: String = r.get(0)?;
                Ok(CustomSpawnPoint {
                    id: Uuid::parse_str(&id_str).unwrap_or_else(|_| Uuid::new_v4()),
                    name: r.get(1)?,
                    category: r.get(2)?,
                    x: r.get(3)?,
                    y: r.get(4)?,
                    z: r.get(5)?,
                    heading: r.get(6)?,
                    created_by: r.get(7)?,
                    created_at_ms: r.get(8)?,
                })
            })
            .map_err(|e| DomainError::Storage(e.to_string()))?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(|e| DomainError::Storage(e.to_string()))?);
        }
        Ok(out)
    }

    fn delete_spawn_point(&self, id: Uuid) -> Result<bool, DomainError> {
        let conn = self.conn.lock().map_err(|e| DomainError::Storage(e.to_string()))?;
        let removed = conn
            .execute(
                "DELETE FROM custom_spawn_points WHERE id = ?1",
                params![id.to_string()],
            )
            .map_err(|e| DomainError::Storage(e.to_string()))?;
        Ok(removed > 0)
    }

    fn set_character_balances(
        &self,
        character_id: Uuid,
        cash: i64,
        bank: i64,
    ) -> Result<(), DomainError> {
        let conn = self.conn.lock().map_err(|e| DomainError::Storage(e.to_string()))?;
        conn.execute(
            "UPDATE characters SET cash = ?1, bank = ?2 WHERE id = ?3",
            params![cash.max(0), bank.max(0), character_id.to_string()],
        )
        .map_err(|e| DomainError::Storage(e.to_string()))?;
        Ok(())
    }

    fn save_character_contour(&self, contour: &CharacterContourState) -> Result<(), DomainError> {
        let conn = self.conn.lock().map_err(|e| DomainError::Storage(e.to_string()))?;
        conn.execute(
            "INSERT OR REPLACE INTO character_contours
             (character_id, skin_name, model_hash, spawn_label, max_health, stamina, temperament, relationship_level, relationship_state, relationship_partner, status_note)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
            params![
                contour.character_id.to_string(),
                contour.skin_name,
                contour.model_hash as i64,
                contour.spawn_label,
                contour.max_health,
                contour.stamina,
                contour.temperament,
                contour.relationship_level,
                contour.relationship_state,
                contour.relationship_partner,
                contour.status_note
            ],
        )
        .map_err(|e| DomainError::Storage(e.to_string()))?;
        Ok(())
    }

    fn load_character_contour(
        &self,
        character_id: Uuid,
    ) -> Result<Option<CharacterContourState>, DomainError> {
        let conn = self.conn.lock().map_err(|e| DomainError::Storage(e.to_string()))?;
        conn.query_row(
            "SELECT character_id, skin_name, model_hash, spawn_label, max_health, stamina, temperament, relationship_level, relationship_state, relationship_partner, status_note
             FROM character_contours WHERE character_id = ?1",
            params![character_id.to_string()],
            |r| {
                let id_str: String = r.get(0)?;
                let mh: i64 = r.get(2)?;
                Ok(CharacterContourState {
                    character_id: Uuid::parse_str(&id_str).unwrap_or(character_id),
                    skin_name: r.get(1)?,
                    model_hash: mh as u32,
                    spawn_label: r.get(3)?,
                    max_health: r.get(4)?,
                    stamina: r.get(5)?,
                    temperament: r.get(6)?,
                    relationship_level: r.get(7)?,
                    relationship_state: r.get(8)?,
                    relationship_partner: r.get(9)?,
                    status_note: r.get(10)?,
                })
            },
        )
        .optional()
        .map_err(|e| DomainError::Storage(e.to_string()))
    }

    fn list_character_contours(&self) -> Result<Vec<CharacterContourState>, DomainError> {
        let conn = self.conn.lock().map_err(|e| DomainError::Storage(e.to_string()))?;
        let mut stmt = conn
            .prepare(
                "SELECT character_id, skin_name, model_hash, spawn_label, max_health, stamina, temperament, relationship_level, relationship_state, relationship_partner, status_note
                 FROM character_contours",
            )
            .map_err(|e| DomainError::Storage(e.to_string()))?;
        let rows = stmt
            .query_map([], |r| {
                let id_str: String = r.get(0)?;
                let mh: i64 = r.get(2)?;
                Ok(CharacterContourState {
                    character_id: Uuid::parse_str(&id_str).unwrap_or_default(),
                    skin_name: r.get(1)?,
                    model_hash: mh as u32,
                    spawn_label: r.get(3)?,
                    max_health: r.get(4)?,
                    stamina: r.get(5)?,
                    temperament: r.get(6)?,
                    relationship_level: r.get(7)?,
                    relationship_state: r.get(8)?,
                    relationship_partner: r.get(9)?,
                    status_note: r.get(10)?,
                })
            })
            .map_err(|e| DomainError::Storage(e.to_string()))?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(|e| DomainError::Storage(e.to_string()))?);
        }
        Ok(out)
    }
}
