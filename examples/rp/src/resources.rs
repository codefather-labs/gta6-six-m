use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::Arc;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ResourceEvent {
    pub resource: String,
    pub event: String,
    pub payload: serde_json::Value,
}

pub type EventHandler = Arc<dyn Fn(&ResourceEvent) + Send + Sync>;

/// FiveM-style modular Resource / Plugin Event Bus.
/// Allows independent RP resources (police, banking, inventory, etc.) to subscribe
/// to domain events without tight coupling.
#[derive(Default, Clone)]
pub struct ResourceBus {
    listeners: HashMap<String, Vec<EventHandler>>,
}

impl ResourceBus {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn on<F>(&mut self, event_name: impl Into<String>, handler: F)
    where
        F: Fn(&ResourceEvent) + Send + Sync + 'static,
    {
        self.listeners
            .entry(event_name.into())
            .or_default()
            .push(Arc::new(handler));
    }

    pub fn emit(&self, event: &ResourceEvent) -> usize {
        let mut count = 0;
        if let Some(handlers) = self.listeners.get(&event.event) {
            for h in handlers {
                h(event);
                count += 1;
            }
        }
        if let Some(wildcards) = self.listeners.get("*") {
            for h in wildcards {
                h(event);
                count += 1;
            }
        }
        count
    }
}
