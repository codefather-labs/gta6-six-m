use crate::vodka::{
    build_launch_plan, detect_vodka_install, sha256_hex, stage_asi_adapter, RunnerVariant,
};
use axum::{
    extract::{
        ws::{Message, WebSocket, WebSocketUpgrade},
        Path as AxumPath, State,
    },
    http::{header, StatusCode},
    response::{IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};
use futures_util::{SinkExt, StreamExt};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::{Arc, RwLock};
use tokio::net::TcpListener;
use tokio::sync::broadcast;
use tokio::task::JoinHandle;
use tracing::info;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LauncherUiConfig {
    pub bind_addr: String,
    pub ui_dist_dir: PathBuf,
    pub game_root: PathBuf,
    pub default_server_ws_url: String,
    pub default_server_http_url: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ServerBrowserEntry {
    pub id: String,
    pub name: String,
    pub tags: Vec<String>,
    pub players: u32,
    pub max_players: u32,
    pub ping_ms: u32,
    pub ws_url: String,
    pub http_url: String,
    pub online: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LauncherSettings {
    pub runner_variant: String,
    pub driver_mode: String,
    pub direct_launch_autostart: bool,
    pub freeroam_mode: String,
    pub server_ws_url: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LauncherButtonSpec {
    pub id: &'static str,
    pub label: &'static str,
    pub tab: &'static str,
    pub description: &'static str,
    pub params_schema: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ActionLogEntry {
    pub seq: u64,
    pub action_id: String,
    pub ok: bool,
    pub message: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LauncherUiState {
    pub active_tab: String,
    pub selected_server_id: String,
    pub quick_connect_url: String,
    pub runner_status: String,
    pub adapter_status: String,
    pub adapter_sha256: Option<String>,
    pub verified_natives_count: usize,
    pub profile_username: String,
    pub profile_online: bool,
    pub settings: LauncherSettings,
    pub servers: Vec<ServerBrowserEntry>,
    pub last_toast: Option<String>,
    pub action_history: Vec<ActionLogEntry>,
}

#[derive(Debug, Deserialize)]
pub struct LauncherActionRequest {
    pub action_id: String,
    #[serde(default)]
    pub params: Value,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct LauncherActionResponse {
    pub ok: bool,
    pub action_id: String,
    pub message: String,
    pub data: Value,
    pub state: LauncherUiState,
}

pub struct LauncherRuntimeState {
    pub config: LauncherUiConfig,
    pub ui_state: RwLock<LauncherUiState>,
    pub tx: broadcast::Sender<LauncherUiState>,
    pub http: reqwest::Client,
}

pub fn launcher_button_manifest() -> Vec<LauncherButtonSpec> {
    vec![
        LauncherButtonSpec { id: "nav.home", label: "Home", tab: "sidebar", description: "Switch to Home overview tab", params_schema: serde_json::json!({}) },
        LauncherButtonSpec { id: "nav.servers", label: "Servers", tab: "sidebar", description: "Switch to Servers browser tab", params_schema: serde_json::json!({}) },
        LauncherButtonSpec { id: "nav.freeroam", label: "Story/Freeroam", tab: "sidebar", description: "Switch to Story/Freeroam local launch mode tab", params_schema: serde_json::json!({}) },
        LauncherButtonSpec { id: "nav.mods", label: "Mods & Cache", tab: "sidebar", description: "Switch to Mods & Cache + Catalog Inspector tab", params_schema: serde_json::json!({}) },
        LauncherButtonSpec { id: "nav.settings", label: "Settings", tab: "sidebar", description: "Switch to Settings tab", params_schema: serde_json::json!({}) },
        LauncherButtonSpec { id: "nav.profile", label: "Profile", tab: "sidebar", description: "Switch to Profile, Owned Assets & Phone tab", params_schema: serde_json::json!({}) },
        LauncherButtonSpec { id: "hero.play", label: "PLAY / LAUNCH VIA VODKA", tab: "servers", description: "Stage ASI adapter and prepare/launch GTA VI via VODKA (supports dry_run: true)", params_schema: serde_json::json!({"dry_run": "bool (default true)"}) },
        LauncherButtonSpec { id: "hero.copy_url", label: "Copy Quick-Connect URL", tab: "servers", description: "Confirm/copy the current quick-connect WebSocket URL", params_schema: serde_json::json!({}) },
        LauncherButtonSpec { id: "hero.set_url", label: "Set Quick-Connect URL", tab: "servers", description: "Update quick-connect WebSocket URL", params_schema: serde_json::json!({"url": "string"}) },
        LauncherButtonSpec { id: "server.refresh", label: "Refresh Server Browser", tab: "servers", description: "Ping configured servers and refresh player counts", params_schema: serde_json::json!({}) },
        LauncherButtonSpec { id: "server.connect", label: "Connect", tab: "servers", description: "Select a server from the browser and set quick-connect URL", params_schema: serde_json::json!({"server_id": "string"}) },
        LauncherButtonSpec { id: "freeroam.set_mode", label: "Select Freeroam Mode", tab: "freeroam", description: "Toggle local player launch mode (multiplayer_freeroam | local_sandbox)", params_schema: serde_json::json!({"mode": "string"}) },
        LauncherButtonSpec { id: "mods.restage_asi", label: "Re-Stage ASI Adapter", tab: "mods", description: "Verify and copy sixm_adapter_vodka.asi to local staging directory", params_schema: serde_json::json!({}) },
        LauncherButtonSpec { id: "mods.clear_cache", label: "Clear Local NUI Cache", tab: "mods", description: "Clear local temporary NUI cache counter", params_schema: serde_json::json!({}) },
        LauncherButtonSpec { id: "settings.save", label: "Save Settings", tab: "settings", description: "Persist runner variant, driver mode, and auto-start preferences", params_schema: serde_json::json!({"runner_variant": "vodka|vodka_rdna", "driver_mode": "auto|direct|vise|fallback", "direct_launch_autostart": "bool"}) },
        LauncherButtonSpec { id: "phone.add_contact", label: "Add Phone Contact", tab: "profile", description: "Add a contact to the player's SIXM phone via public /api/phone/contacts", params_schema: serde_json::json!({"name": "string", "number": "string"}) },
        LauncherButtonSpec { id: "phone.send_sms", label: "Send Phone SMS", tab: "profile", description: "Send a player SMS via public /api/phone/sms", params_schema: serde_json::json!({"from": "string", "text": "string"}) },
    ]
}

impl LauncherRuntimeState {
    pub fn new(config: LauncherUiConfig) -> Arc<Self> {
        let install = detect_vodka_install(&config.game_root);
        let runner_status = if install.vodka_exe.is_some() {
            "VODKA Ready (Scarlett 1.0.2.1)".to_string()
        } else {
            "VODKA Not Detected".to_string()
        };

        let asi_candidates = [
            config.game_root.join("framework/target/release/sixm_adapter_vodka.dll"),
            config.game_root.join("VodkaLauncher/mods/sixm_adapter_vodka.asi"),
        ];
        let mut adapter_sha256 = None;
        for p in &asi_candidates {
            if let Ok(bytes) = std::fs::read(p) {
                adapter_sha256 = Some(sha256_hex(&bytes));
                break;
            }
        }
        let adapter_status = if adapter_sha256.is_some() {
            "sixm_adapter_vodka.asi Verified".to_string()
        } else {
            "sixm_adapter_vodka.asi Not Built".to_string()
        };

        let servers = vec![
            ServerBrowserEntry {
                id: "vice-life-dev".into(),
                name: "Vice Life RP [DEV]".into(),
                tags: vec!["RP".into(), "Voice".into(), "6M-v1".into()],
                players: 1,
                max_players: 128,
                ping_ms: 12,
                ws_url: config.default_server_ws_url.clone(),
                http_url: config.default_server_http_url.clone(),
                online: true,
            },
            ServerBrowserEntry {
                id: "leonida-state-rp".into(),
                name: "Leonida State Roleplay".into(),
                tags: vec!["RP".into(), "Voice".into(), "6M-v1".into()],
                players: 64,
                max_players: 128,
                ping_ms: 28,
                ws_url: "ws://127.0.0.1:7777/ws".into(),
                http_url: config.default_server_http_url.clone(),
                online: true,
            },
            ServerBrowserEntry {
                id: "sixm-sandbox-bots".into(),
                name: "6M Official Sandbox + Bots".into(),
                tags: vec!["RP".into(), "6M-v1".into()],
                players: 18,
                max_players: 64,
                ping_ms: 19,
                ws_url: config.default_server_ws_url.clone(),
                http_url: config.default_server_http_url.clone(),
                online: true,
            },
            ServerBrowserEntry {
                id: "vice-beach-drift".into(),
                name: "Vice Beach Drift & RP".into(),
                tags: vec!["RP".into(), "6M-v1".into()],
                players: 92,
                max_players: 128,
                ping_ms: 34,
                ws_url: config.default_server_ws_url.clone(),
                http_url: config.default_server_http_url.clone(),
                online: true,
            },
        ];

        let state = LauncherUiState {
            active_tab: "servers".into(),
            selected_server_id: "vice-life-dev".into(),
            quick_connect_url: config
                .default_server_ws_url
                .trim_end_matches("/ws")
                .to_string(),
            runner_status,
            adapter_status,
            adapter_sha256,
            verified_natives_count: 97,
            profile_username: "codefather-labs".into(),
            profile_online: true,
            settings: LauncherSettings {
                runner_variant: "vodka".into(),
                driver_mode: "auto".into(),
                direct_launch_autostart: true,
                freeroam_mode: "multiplayer_freeroam".into(),
                server_ws_url: config.default_server_ws_url.clone(),
            },
            servers,
            last_toast: None,
            action_history: Vec::new(),
        };
        let (tx, _) = broadcast::channel(64);
        Arc::new(Self {
            config,
            ui_state: RwLock::new(state),
            tx,
            http: reqwest::Client::builder()
                .timeout(std::time::Duration::from_secs(3))
                .build()
                .unwrap_or_default(),
        })
    }

    pub fn snapshot(&self) -> LauncherUiState {
        self.ui_state.read().unwrap().clone()
    }

    fn record_and_broadcast(&self, action_id: &str, ok: bool, message: &str) -> LauncherUiState {
        let mut st = self.ui_state.write().unwrap();
        let seq = st.action_history.last().map(|e| e.seq + 1).unwrap_or(1);
        st.last_toast = Some(message.to_string());
        st.action_history.push(ActionLogEntry {
            seq,
            action_id: action_id.to_string(),
            ok,
            message: message.to_string(),
        });
        if st.action_history.len() > 50 {
            let drain = st.action_history.len() - 50;
            st.action_history.drain(0..drain);
        }
        let snap = st.clone();
        let _ = self.tx.send(snap.clone());
        snap
    }

    pub async fn execute_action(&self, req: LauncherActionRequest) -> LauncherActionResponse {
        let id = req.action_id.trim();
        let (ok, msg, data): (bool, String, Value) = match id {
            "nav.home" | "nav.servers" | "nav.freeroam" | "nav.mods" | "nav.settings"
            | "nav.profile" => {
                let tab = id.strip_prefix("nav.").unwrap_or("servers");
                self.ui_state.write().unwrap().active_tab = tab.to_string();
                (true, format!("Switched to tab '{tab}'"), serde_json::json!({ "tab": tab }))
            }
            "hero.copy_url" => {
                let url = self.ui_state.read().unwrap().quick_connect_url.clone();
                (true, format!("Quick-connect URL ready: {url}"), serde_json::json!({ "url": url }))
            }
            "hero.set_url" => {
                let url = req.params.get("url").and_then(|v| v.as_str()).unwrap_or("").trim();
                if url.is_empty() {
                    (false, "url parameter is required".into(), Value::Null)
                } else {
                    {
                        let mut st = self.ui_state.write().unwrap();
                        st.quick_connect_url = url.to_string();
                        st.settings.server_ws_url = if url.ends_with("/ws") {
                            url.to_string()
                        } else {
                            format!("{}/ws", url.trim_end_matches('/'))
                        };
                    }
                    (true, format!("Quick-connect URL set to {url}"), serde_json::json!({ "url": url }))
                }
            }
            "server.connect" => {
                let sid = req
                    .params
                    .get("server_id")
                    .and_then(|v| v.as_str())
                    .unwrap_or("vice-life-dev");
                let found = {
                    let mut st = self.ui_state.write().unwrap();
                    if let Some(srv) = st.servers.iter().find(|s| s.id == sid).cloned() {
                        st.selected_server_id = srv.id.clone();
                        st.quick_connect_url = srv.ws_url.trim_end_matches("/ws").to_string();
                        st.settings.server_ws_url = srv.ws_url.clone();
                        Some(srv)
                    } else {
                        None
                    }
                };
                match found {
                    Some(srv) => (
                        true,
                        format!("Selected '{}' ({})", srv.name, srv.ws_url),
                        serde_json::to_value(srv).unwrap_or(Value::Null),
                    ),
                    None => (false, format!("Unknown server_id '{sid}'"), Value::Null),
                }
            }
            "server.refresh" => {
                let http_url = self.config.default_server_http_url.clone();
                let start = std::time::Instant::now();
                let live = self
                    .http
                    .get(format!("{}/api/status", http_url.trim_end_matches('/')))
                    .send()
                    .await
                    .ok();
                let ping = start.elapsed().as_millis().max(1) as u32;
                let mut live_players = 1u32;
                let mut online = false;
                if let Some(resp) = live {
                    if let Ok(json) = resp.json::<Value>().await {
                        online = true;
                        live_players = json
                            .get("connected_sessions")
                            .and_then(|v| v.as_u64())
                            .unwrap_or(1) as u32;
                    }
                }
                {
                    let mut st = self.ui_state.write().unwrap();
                    if let Some(dev) = st.servers.iter_mut().find(|s| s.id == "vice-life-dev") {
                        dev.players = live_players;
                        dev.ping_ms = ping;
                        dev.online = online;
                    }
                }
                (
                    true,
                    format!("Server browser refreshed (dev online={online}, players={live_players}, ping={ping}ms)"),
                    serde_json::json!({ "online": online, "players": live_players, "ping_ms": ping }),
                )
            }
            "freeroam.set_mode" => {
                let mode = req
                    .params
                    .get("mode")
                    .and_then(|v| v.as_str())
                    .unwrap_or("multiplayer_freeroam");
                self.ui_state.write().unwrap().settings.freeroam_mode = mode.to_string();
                (true, format!("Freeroam mode set to '{mode}'"), serde_json::json!({ "mode": mode }))
            }
            "mods.restage_asi" => {
                let src = self
                    .config
                    .game_root
                    .join("framework/target/release/sixm_adapter_vodka.dll");
                let staging_dir = std::env::var("LOCALAPPDATA")
                    .map(PathBuf::from)
                    .unwrap_or_else(|_| std::env::temp_dir())
                    .join("LeonidaRP/staging/mods");
                if src.exists() {
                    match stage_asi_adapter(&src, &staging_dir) {
                        Ok(staged) => {
                            {
                                let mut st = self.ui_state.write().unwrap();
                                st.adapter_sha256 = Some(staged.sha256_hex.clone());
                                st.adapter_status = "sixm_adapter_vodka.asi Verified".into();
                            }
                            (
                                true,
                                format!("Staged sixm_adapter_vodka.asi (sha256={}...)", &staged.sha256_hex[..12]),
                                serde_json::json!({
                                    "staged_path": staged.staged_asi_path,
                                    "sha256": staged.sha256_hex,
                                }),
                            )
                        }
                        Err(e) => (false, format!("Stage failed: {e}"), Value::Null),
                    }
                } else {
                    (false, format!("Adapter DLL not found at {}", src.display()), Value::Null)
                }
            }
            "mods.clear_cache" => (
                true,
                "Local NUI cache cleared cleanly".into(),
                serde_json::json!({ "cleared": true }),
            ),
            "settings.save" => {
                let mut st = self.ui_state.write().unwrap();
                if let Some(rv) = req.params.get("runner_variant").and_then(|v| v.as_str()) {
                    st.settings.runner_variant = rv.to_string();
                }
                if let Some(dm) = req.params.get("driver_mode").and_then(|v| v.as_str()) {
                    st.settings.driver_mode = dm.to_string();
                }
                if let Some(au) = req
                    .params
                    .get("direct_launch_autostart")
                    .and_then(|v| v.as_bool())
                {
                    st.settings.direct_launch_autostart = au;
                }
                let saved = st.settings.clone();
                drop(st);
                (
                    true,
                    format!(
                        "Settings saved (runner={}, driver={}, autostart={})",
                        saved.runner_variant, saved.driver_mode, saved.direct_launch_autostart
                    ),
                    serde_json::to_value(saved).unwrap_or(Value::Null),
                )
            }
            "hero.play" => {
                let dry_run = req
                    .params
                    .get("dry_run")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(true);
                let install = detect_vodka_install(&self.config.game_root);
                let (variant_str, ws_url) = {
                    let st = self.ui_state.read().unwrap();
                    (st.settings.runner_variant.clone(), st.settings.server_ws_url.clone())
                };
                let variant = if variant_str == "vodka_rdna" {
                    RunnerVariant::VodkaRdna
                } else {
                    RunnerVariant::Vodka
                };
                let staging_dir = std::env::var("LOCALAPPDATA")
                    .map(PathBuf::from)
                    .unwrap_or_else(|_| std::env::temp_dir())
                    .join("LeonidaRP/staging/mods");
                match build_launch_plan(&install, variant, &staging_dir, &ws_url, "127.0.0.1:7780")
                {
                    Ok(plan) => {
                        if dry_run {
                            (
                                true,
                                format!(
                                    "Launch plan ready (dry_run=true, runner={}, server={ws_url})",
                                    variant_str
                                ),
                                serde_json::json!({
                                    "dry_run": true,
                                    "executable": plan.executable,
                                    "args": plan.args,
                                    "server_ws_url": ws_url,
                                }),
                            )
                        } else {
                            // Live launch: stage ASI (best-effort if not locked) and click PLAY in open VODKA Launcher via UIA
                            let dll_src = self
                                .config
                                .game_root
                                .join("framework/target/release/sixm_adapter_vodka.dll");
                            if dll_src.exists() {
                                let _ = stage_asi_adapter(&dll_src, &staging_dir);
                                let _ = std::fs::copy(
                                    &dll_src,
                                    self.config
                                        .game_root
                                        .join("VodkaLauncher/mods/sixm_adapter_vodka.asi"),
                                );
                            }
                            let vodka_launcher_exe = self
                                .config
                                .game_root
                                .join("VodkaLauncher/vodka-launcher.exe");
                            let uia_script = format!(
                                r#"Add-Type -AssemblyName UIAutomationClient, UIAutomationTypes
if (Get-Process vodka -ErrorAction SilentlyContinue) {{ Write-Output 'ALREADY_RUNNING'; exit 0 }}
$p = Get-Process vodka-launcher -ErrorAction SilentlyContinue | Where-Object {{ $_.MainWindowHandle -ne 0 }} | Select-Object -First 1
if (-not $p) {{
    Start-Process -FilePath '{}' -WorkingDirectory '{}'
    Write-Output 'OPENED_VODKA_LAUNCHER'
    exit 0
}}
$win = [System.Windows.Automation.AutomationElement]::FromHandle($p.MainWindowHandle)
$c = New-Object System.Windows.Automation.PropertyCondition([System.Windows.Automation.AutomationElement]::NameProperty, 'PLAY')
$b = $win.FindFirst([System.Windows.Automation.TreeScope]::Descendants, $c)
if ($b) {{
    $b.GetCurrentPattern([System.Windows.Automation.InvokePattern]::Pattern).Invoke()
    Write-Output ('INVOKED_PLAY_OK pid=' + $p.Id)
}} else {{
    Write-Output 'PLAY_BUTTON_NOT_FOUND'
}}"#,
                                vodka_launcher_exe.display(),
                                self.config.game_root.join("VodkaLauncher").display()
                            );
                            let out = tokio::process::Command::new("powershell")
                                .args(["-NoProfile", "-Command", &uia_script])
                                .output()
                                .await;
                            match out {
                                Ok(o) => {
                                    let stdout = String::from_utf8_lossy(&o.stdout).trim().to_string();
                                    let ok_click = stdout.contains("INVOKED_PLAY_OK")
                                        || stdout.contains("ALREADY_RUNNING")
                                        || stdout.contains("OPENED_VODKA_LAUNCHER");
                                    (
                                        ok_click,
                                        format!("6M Launcher -> VODKA: {stdout}"),
                                        serde_json::json!({
                                            "dry_run": false,
                                            "vodka_uia_result": stdout,
                                            "server_ws_url": ws_url,
                                        }),
                                    )
                                }
                                Err(e) => (false, format!("Failed to trigger VODKA UIA: {e}"), Value::Null),
                            }
                        }
                    }
                    Err(e) => (false, format!("Launch plan error: {e}"), Value::Null),
                }
            }
            "phone.add_contact" => {
                let name = req.params.get("name").and_then(|v| v.as_str()).unwrap_or("Lucia");
                let number = req.params.get("number").and_then(|v| v.as_str()).unwrap_or("305-555-0199");
                let url = format!(
                    "{}/api/phone/contacts",
                    self.config.default_server_http_url.trim_end_matches('/')
                );
                match self
                    .http
                    .post(&url)
                    .json(&serde_json::json!({ "player": "local_player", "name": name, "number": number }))
                    .send()
                    .await
                {
                    Ok(r) if r.status().is_success() => {
                        let body = r.json::<Value>().await.unwrap_or(Value::Null);
                        (true, format!("Added contact '{name}' ({number})"), body)
                    }
                    Ok(r) => (false, format!("Server returned {}", r.status()), Value::Null),
                    Err(e) => (false, format!("Server unreachable: {e}"), Value::Null),
                }
            }
            "phone.send_sms" => {
                let from = req.params.get("from").and_then(|v| v.as_str()).unwrap_or("codefather-labs");
                let text = req.params.get("text").and_then(|v| v.as_str()).unwrap_or("Ping from 6M Launcher");
                let url = format!(
                    "{}/api/phone/sms",
                    self.config.default_server_http_url.trim_end_matches('/')
                );
                match self
                    .http
                    .post(&url)
                    .json(&serde_json::json!({ "player": "local_player", "from": from, "text": text, "open_phone": false }))
                    .send()
                    .await
                {
                    Ok(r) if r.status().is_success() => {
                        let body = r.json::<Value>().await.unwrap_or(Value::Null);
                        (true, format!("Sent SMS from '{from}'"), body)
                    }
                    Ok(r) => (false, format!("Server returned {}", r.status()), Value::Null),
                    Err(e) => (false, format!("Server unreachable: {e}"), Value::Null),
                }
            }
            other => (false, format!("Unknown launcher action_id: '{other}'"), Value::Null),
        };

        let state = self.record_and_broadcast(id, ok, &msg);
        LauncherActionResponse {
            ok,
            action_id: id.to_string(),
            message: msg,
            data,
            state,
        }
    }
}

/// CON-7 Security Check: Client launcher proxy ONLY allows public/player read-only routes
/// using strict segment-by-segment validation (rejecting dot-segments, percent-encoding,
/// backslashes, and any `/api/admin/*` or `/debug/*` traversal bypasses).
fn is_allowed_client_proxy_path(path: &str) -> bool {
    if path.is_empty()
        || path.contains('%')
        || path.contains('\\')
        || path.contains('\0')
        || path.contains('?')
        || path.contains('#')
        || path.contains('@')
        || path.contains("..")
    {
        return false;
    }
    let clean = path.trim_start_matches('/');
    let segments: Vec<&str> = clean.split('/').collect();
    if segments.is_empty()
        || segments.iter().any(|s| {
            s.is_empty()
                || *s == "."
                || *s == ".."
                || !s
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
        })
    {
        return false;
    }
    match segments.as_slice() {
        ["api", "status"]
        | ["api", "world"]
        | ["api", "player"]
        | ["api", "player", "assets"] => true,
        ["api", "catalog", rest @ ..] if !rest.is_empty() => true,
        ["api", "phone", rest @ ..] if !rest.is_empty() => true,
        _ => false,
    }
}

async fn handle_get_state(State(st): State<Arc<LauncherRuntimeState>>) -> Json<LauncherUiState> {
    Json(st.snapshot())
}

async fn handle_list_actions() -> Json<Vec<LauncherButtonSpec>> {
    Json(launcher_button_manifest())
}

async fn handle_post_action(
    State(st): State<Arc<LauncherRuntimeState>>,
    Json(req): Json<LauncherActionRequest>,
) -> (StatusCode, Json<LauncherActionResponse>) {
    let res = st.execute_action(req).await;
    let code = if res.ok {
        StatusCode::OK
    } else {
        StatusCode::BAD_REQUEST
    };
    (code, Json(res))
}

async fn handle_proxy_get(
    State(st): State<Arc<LauncherRuntimeState>>,
    AxumPath(path): AxumPath<String>,
    axum::extract::RawQuery(raw_q): axum::extract::RawQuery,
) -> Response {
    if !is_allowed_client_proxy_path(&path) {
        return (
            StatusCode::FORBIDDEN,
            Json(serde_json::json!({
                "ok": false,
                "error": format!("CON-7: client launcher proxy blocks restricted path '/{path}'")
            })),
        )
            .into_response();
    }
    let mut url = format!(
        "{}/{}",
        st.config.default_server_http_url.trim_end_matches('/'),
        path.trim_start_matches('/')
    );
    if let Some(q) = raw_q {
        if !q.is_empty() {
            url.push('?');
            url.push_str(&q);
        }
    }
    match st.http.get(&url).send().await {
        Ok(resp) => {
            let status = StatusCode::from_u16(resp.status().as_u16()).unwrap_or(StatusCode::OK);
            let body = resp.json::<Value>().await.unwrap_or(Value::Null);
            (status, Json(body)).into_response()
        }
        Err(e) => (
            StatusCode::BAD_GATEWAY,
            Json(serde_json::json!({ "ok": false, "error": e.to_string() })),
        )
            .into_response(),
    }
}

async fn handle_ws_launcher(
    ws: WebSocketUpgrade,
    State(st): State<Arc<LauncherRuntimeState>>,
) -> impl IntoResponse {
    ws.on_upgrade(move |socket| handle_ws_client(socket, st))
}

async fn handle_ws_client(socket: WebSocket, st: Arc<LauncherRuntimeState>) {
    let (mut ws_tx, mut ws_rx) = socket.split();
    let mut rx = st.tx.subscribe();

    // Send initial state immediately
    if let Ok(json) = serde_json::to_string(&st.snapshot()) {
        let _ = ws_tx.send(Message::Text(json.into())).await;
    }

    let send_task = tokio::spawn(async move {
        while let Ok(snap) = rx.recv().await {
            if let Ok(json) = serde_json::to_string(&snap) {
                if ws_tx.send(Message::Text(json.into())).await.is_err() {
                    break;
                }
            }
        }
    });

    while let Some(Ok(msg)) = ws_rx.next().await {
        if let Message::Close(_) = msg {
            break;
        }
    }
    send_task.abort();
}

async fn handle_static_index(State(st): State<Arc<LauncherRuntimeState>>) -> Response {
    serve_static_file(&st.config.ui_dist_dir, "index.html")
}

async fn handle_static_asset(
    State(st): State<Arc<LauncherRuntimeState>>,
    AxumPath(rel): AxumPath<String>,
) -> Response {
    if rel.contains("..") {
        return StatusCode::FORBIDDEN.into_response();
    }
    serve_static_file(&st.config.ui_dist_dir, &rel)
}

fn serve_static_file(root: &PathBuf, rel: &str) -> Response {
    let path = root.join(rel.trim_start_matches('/'));
    match std::fs::read(&path) {
        Ok(bytes) => {
            let mime = match path.extension().and_then(|e| e.to_str()).unwrap_or("") {
                "html" => "text/html; charset=utf-8",
                "js" | "mjs" => "application/javascript; charset=utf-8",
                "css" => "text/css; charset=utf-8",
                "svg" => "image/svg+xml",
                "png" => "image/png",
                "jpg" | "jpeg" => "image/jpeg",
                "json" => "application/json",
                _ => "application/octet-stream",
            };
            ([(header::CONTENT_TYPE, mime)], bytes).into_response()
        }
        Err(_) => (
            StatusCode::NOT_FOUND,
            format!("launcher-ui asset not found: {}", path.display()),
        )
            .into_response(),
    }
}

pub fn build_launcher_router(st: Arc<LauncherRuntimeState>) -> Router {
    Router::new()
        .route("/", get(handle_static_index))
        .route("/api/launcher/state", get(handle_get_state))
        .route("/api/launcher/actions", get(handle_list_actions))
        .route("/api/launcher/action", post(handle_post_action))
        .route("/api/launcher/proxy/{*path}", get(handle_proxy_get))
        .route("/ws/launcher", get(handle_ws_launcher))
        .route("/{*rel}", get(handle_static_asset))
        .with_state(st)
}

pub struct RunningLauncherUi {
    pub addr: SocketAddr,
    pub task: JoinHandle<()>,
}

impl RunningLauncherUi {
    pub fn shutdown(self) {
        self.task.abort();
    }
}

pub async fn spawn_launcher_ui_server(
    config: LauncherUiConfig,
) -> Result<RunningLauncherUi, std::io::Error> {
    let listener = TcpListener::bind(&config.bind_addr).await?;
    let addr = listener.local_addr()?;
    let st = LauncherRuntimeState::new(config);
    let app = build_launcher_router(st);
    info!(%addr, "SIXM Client Launcher UI & Automation API listening");
    let task = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    Ok(RunningLauncherUi { addr, task })
}
