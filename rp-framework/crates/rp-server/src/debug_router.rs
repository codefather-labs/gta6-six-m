use axum::{
    extract::State,
    http::{header::AUTHORIZATION, HeaderMap, StatusCode},
    routing::{get, post},
    Json, Router,
};
use serde::{Deserialize, Serialize};
use std::sync::{Arc, Mutex};
use tokio::sync::Notify;
use uuid::Uuid;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DebugStatus {
    pub waiting: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub instance: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub node: Option<u64>,
}

#[derive(Debug)]
struct GateInner {
    waiting: bool,
    instance: Option<String>,
    node: Option<u64>,
}

/// Anti-flood step-debug gate adhering strictly to `debug_contract` (OpenAPI 3.0.3).
/// Only mounted when `MULTITOOL_DEBUG_MODE=1` (default-off).
pub struct DebugGate {
    enabled: bool,
    step_debug: bool,
    bearer_token: String,
    callback_url: Option<String>,
    inner: Mutex<GateInner>,
    approved_notify: Notify,
}

impl DebugGate {
    pub fn new(
        enabled: bool,
        step_debug: bool,
        bearer_token: String,
        callback_url: Option<String>,
    ) -> Self {
        Self {
            enabled,
            step_debug,
            bearer_token,
            callback_url,
            inner: Mutex::new(GateInner {
                waiting: false,
                instance: None,
                node: None,
            }),
            approved_notify: Notify::new(),
        }
    }

    pub fn is_enabled(&self) -> bool {
        self.enabled
    }

    pub fn is_step_debug(&self) -> bool {
        self.enabled && self.step_debug
    }

    pub fn status(&self) -> DebugStatus {
        let g = self.inner.lock().unwrap();
        DebugStatus {
            waiting: g.waiting,
            instance: g.instance.clone(),
            node: g.node,
        }
    }

    /// Blocks until `/debug/approve` is called (no timeout, no default action) when `step_debug` is active.
    pub async fn pause_breakpoint(&self, instance: impl Into<String>, node: u64) {
        if !self.is_step_debug() {
            return;
        }
        {
            let mut g = self.inner.lock().unwrap();
            g.waiting = true;
            g.instance = Some(instance.into());
            g.node = Some(node);
        }
        loop {
            self.approved_notify.notified().await;
            let g = self.inner.lock().unwrap();
            if !g.waiting {
                break;
            }
        }
    }

    /// Releases a waiting breakpoint; returns `Err(StatusCode::CONFLICT)` if nothing is waiting.
    pub fn approve(&self) -> Result<DebugStatus, StatusCode> {
        let mut g = self.inner.lock().unwrap();
        if !g.waiting {
            return Err(StatusCode::CONFLICT);
        }
        g.waiting = false;
        let status = DebugStatus {
            waiting: g.waiting,
            instance: g.instance.clone(),
            node: g.node,
        };
        drop(g);
        self.approved_notify.notify_waiters();
        Ok(status)
    }

    pub fn check_bearer(&self, headers: &HeaderMap) -> Result<(), StatusCode> {
        let Some(auth) = headers.get(AUTHORIZATION).and_then(|v| v.to_str().ok()) else {
            return Err(StatusCode::UNAUTHORIZED);
        };
        let expected = format!("Bearer {}", self.bearer_token);
        if auth == expected {
            Ok(())
        } else {
            Err(StatusCode::UNAUTHORIZED)
        }
    }

    pub async fn emit_callback(&self, label: &str, text: &str) {
        if !self.enabled {
            return;
        }
        let Some(url) = self.callback_url.as_ref() else {
            return;
        };
        let body = serde_json::json!({
            "uuid": Uuid::new_v4().to_string(),
            "type": "notification",
            "label": label,
            "text": text,
        });
        let client = reqwest::Client::new();
        let _ = client.post(url).json(&body).send().await;
    }
}

async fn handle_status(
    State(gate): State<Arc<DebugGate>>,
    headers: HeaderMap,
) -> Result<Json<DebugStatus>, StatusCode> {
    gate.check_bearer(&headers)?;
    Ok(Json(gate.status()))
}

async fn handle_approve(
    State(gate): State<Arc<DebugGate>>,
    headers: HeaderMap,
) -> Result<Json<DebugStatus>, StatusCode> {
    gate.check_bearer(&headers)?;
    let status = gate.approve()?;
    Ok(Json(status))
}

pub fn debug_routes(gate: Arc<DebugGate>) -> Router {
    Router::new()
        .route("/debug/status", get(handle_status))
        .route("/debug/approve", post(handle_approve))
        .with_state(gate)
}
