use sixm_protocol::{AdminAction, EntityTransform, Vec3};
use std::collections::{HashMap, VecDeque};
use std::sync::Mutex;
use uuid::Uuid;

#[derive(Debug, Clone)]
pub enum GameTickCommand {
    SpawnRemote {
        entity_id: Uuid,
        display_name: String,
        transform: EntityTransform,
    },
    UpdateRemote {
        entity_id: Uuid,
        transform: EntityTransform,
        health: u16,
        armor: u16,
    },
    DespawnRemote {
        entity_id: Uuid,
    },
    SetNuiFocus {
        has_focus: bool,
        has_cursor: bool,
    },
    TeleportLocal {
        position: Vec3,
        heading: Option<f32>,
        wait_for_idle: bool,
    },
    AdminAction(AdminAction),
}

#[derive(Debug)]
struct QueueInner {
    capacity: usize,
    ordered: VecDeque<GameTickCommand>,
    coalesced_updates: HashMap<Uuid, (EntityTransform, u16, u16)>,
    dropped_count: u64,
}

/// Bounded non-blocking `Tokio -> GameTick` command queue with per-entity transform coalescing.
/// Prevents unbounded memory growth when the game is paused/loading and ensures at most one
/// transform update per remote entity per script tick.
pub struct TickCommandQueue {
    inner: Mutex<QueueInner>,
}

impl TickCommandQueue {
    pub fn new(capacity: usize) -> Self {
        Self {
            inner: Mutex::new(QueueInner {
                capacity: capacity.max(16),
                ordered: VecDeque::new(),
                coalesced_updates: HashMap::new(),
                dropped_count: 0,
            }),
        }
    }

    pub fn push_spawn(&self, entity_id: Uuid, display_name: String, transform: EntityTransform) {
        let mut g = self.inner.lock().unwrap();
        if g.ordered.len() >= g.capacity {
            g.ordered.pop_front();
            g.dropped_count += 1;
        }
        g.ordered.push_back(GameTickCommand::SpawnRemote {
            entity_id,
            display_name,
            transform,
        });
    }

    /// Coalesces multiple rapid transform updates for the same entity into the latest sample.
    pub fn push_update(&self, entity_id: Uuid, transform: EntityTransform, health: u16, armor: u16) {
        let mut g = self.inner.lock().unwrap();
        g.coalesced_updates
            .insert(entity_id, (transform, health, armor));
    }

    pub fn push_despawn(&self, entity_id: Uuid) {
        let mut g = self.inner.lock().unwrap();
        g.coalesced_updates.remove(&entity_id);
        if g.ordered.len() >= g.capacity {
            g.ordered.pop_front();
            g.dropped_count += 1;
        }
        g.ordered
            .push_back(GameTickCommand::DespawnRemote { entity_id });
    }

    pub fn push_focus(&self, has_focus: bool, has_cursor: bool) {
        let mut g = self.inner.lock().unwrap();
        if g.ordered.len() >= g.capacity {
            g.ordered.pop_front();
            g.dropped_count += 1;
        }
        g.ordered.push_back(GameTickCommand::SetNuiFocus {
            has_focus,
            has_cursor,
        });
    }

    pub fn push_teleport(&self, position: Vec3, heading: Option<f32>, wait_for_idle: bool) {
        let mut g = self.inner.lock().unwrap();
        if g.ordered.len() >= g.capacity {
            g.ordered.pop_front();
            g.dropped_count += 1;
        }
        g.ordered.push_back(GameTickCommand::TeleportLocal {
            position,
            heading,
            wait_for_idle,
        });
    }

    pub fn push_admin_action(&self, action: AdminAction) {
        let mut g = self.inner.lock().unwrap();
        if g.ordered.len() >= g.capacity {
            g.ordered.pop_front();
            g.dropped_count += 1;
        }
        g.ordered.push_back(GameTickCommand::AdminAction(action));
    }

    /// Drains up to `max_commands` items for execution on the game script thread.
    pub fn drain_batch(&self, max_commands: usize) -> Vec<GameTickCommand> {
        let mut g = self.inner.lock().unwrap();
        let mut out = Vec::with_capacity(max_commands.min(64));
        while out.len() < max_commands {
            if let Some(cmd) = g.ordered.pop_front() {
                out.push(cmd);
            } else {
                break;
            }
        }
        if out.len() < max_commands && !g.coalesced_updates.is_empty() {
            let keys: Vec<Uuid> = g
                .coalesced_updates
                .keys()
                .take(max_commands - out.len())
                .copied()
                .collect();
            for entity_id in keys {
                if let Some((transform, health, armor)) = g.coalesced_updates.remove(&entity_id) {
                    out.push(GameTickCommand::UpdateRemote {
                        entity_id,
                        transform,
                        health,
                        armor,
                    });
                }
            }
        }
        out
    }

    pub fn dropped_count(&self) -> u64 {
        self.inner.lock().unwrap().dropped_count
    }
}
