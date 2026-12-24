use serde::Serialize;
use sixm_protocol::{GameEvent, GameEventKind};
use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, RwLock};
use uuid::Uuid;

pub const MAX_RECENT_EVENTS: usize = 256;

#[derive(Debug, Clone)]
pub struct EventContext {
    pub session_id: Uuid,
    pub account_id: Option<Uuid>,
    pub character_id: Option<Uuid>,
}

pub type EventHandler = Arc<dyn Fn(&EventContext, &GameEvent) + Send + Sync>;

#[derive(Debug, Serialize)]
pub struct EventsSnapshotResponse {
    pub total_dispatched: u64,
    pub recent: Vec<GameEvent>,
}

/// Gamemode-agnostic authoritative server callback registry (CON-6).
/// Any gamemode (RP, Freeroam, Racing, DM, etc.) subscribes to lifecycle/combat/custom
/// events via `on`, `on_custom`, and `on_any` without coupling to GTA VI build internals.
pub struct EventBus {
    typed_handlers: RwLock<HashMap<GameEventKind, Vec<EventHandler>>>,
    custom_handlers: RwLock<HashMap<String, Vec<EventHandler>>>,
    any_handlers: RwLock<Vec<EventHandler>>,
    recent: RwLock<VecDeque<GameEvent>>,
    total_dispatched: AtomicU64,
}

impl Default for EventBus {
    fn default() -> Self {
        Self::new()
    }
}

impl EventBus {
    pub fn new() -> Self {
        Self {
            typed_handlers: RwLock::new(HashMap::new()),
            custom_handlers: RwLock::new(HashMap::new()),
            any_handlers: RwLock::new(Vec::new()),
            recent: RwLock::new(VecDeque::with_capacity(MAX_RECENT_EVENTS)),
            total_dispatched: AtomicU64::new(0),
        }
    }

    pub fn on<F>(&self, kind: GameEventKind, handler: F)
    where
        F: Fn(&EventContext, &GameEvent) + Send + Sync + 'static,
    {
        self.typed_handlers
            .write()
            .unwrap()
            .entry(kind)
            .or_default()
            .push(Arc::new(handler));
    }

    pub fn on_custom<F>(&self, name: impl Into<String>, handler: F)
    where
        F: Fn(&EventContext, &GameEvent) + Send + Sync + 'static,
    {
        self.custom_handlers
            .write()
            .unwrap()
            .entry(name.into())
            .or_default()
            .push(Arc::new(handler));
    }

    pub fn on_any<F>(&self, handler: F)
    where
        F: Fn(&EventContext, &GameEvent) + Send + Sync + 'static,
    {
        self.any_handlers.write().unwrap().push(Arc::new(handler));
    }

    /// Authoritatively stamps `source_session_id` and `source_character_id` from `ctx`
    /// (ignoring any client-spoofed IDs), records the event in the recent ring buffer,
    /// and invokes all matching handlers.
    pub fn dispatch(&self, ctx: &EventContext, mut event: GameEvent) -> GameEvent {
        event.source_session_id = Some(ctx.session_id);
        event.source_character_id = ctx.character_id;

        self.total_dispatched.fetch_add(1, Ordering::Relaxed);
        {
            let mut recent = self.recent.write().unwrap();
            if recent.len() >= MAX_RECENT_EVENTS {
                recent.pop_front();
            }
            recent.push_back(event.clone());
        }

        let typed: Vec<EventHandler> = self
            .typed_handlers
            .read()
            .unwrap()
            .get(&event.kind)
            .cloned()
            .unwrap_or_default();
        for h in typed {
            h(ctx, &event);
        }

        if event.kind == GameEventKind::OnCustom {
            if let Some(name) = event.custom_name.as_deref() {
                let custom: Vec<EventHandler> = self
                    .custom_handlers
                    .read()
                    .unwrap()
                    .get(name)
                    .cloned()
                    .unwrap_or_default();
                for h in custom {
                    h(ctx, &event);
                }
            }
        }

        let any: Vec<EventHandler> = self.any_handlers.read().unwrap().clone();
        for h in any {
            h(ctx, &event);
        }

        event
    }

    pub fn recent_events(&self) -> Vec<GameEvent> {
        self.recent.read().unwrap().iter().cloned().collect()
    }

    pub fn total_dispatched(&self) -> u64 {
        self.total_dispatched.load(Ordering::Relaxed)
    }

    pub fn snapshot(&self) -> EventsSnapshotResponse {
        EventsSnapshotResponse {
            total_dispatched: self.total_dispatched(),
            recent: self.recent_events(),
        }
    }
}
