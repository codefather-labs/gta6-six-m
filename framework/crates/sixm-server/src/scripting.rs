use mlua::{Lua, LuaSerdeExt, Value as LuaValue};
use serde::{Deserialize, Serialize};
use serde_json::Value as JsonValue;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, RwLock};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ResourceManifest {
    pub name: String,
    pub version: String,
    pub author: String,
    pub server_scripts: Vec<String>,
    pub nui_page: Option<String>,
    pub permissions: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ResourceStatusDto {
    pub name: String,
    pub version: String,
    pub author: String,
    pub running: bool,
    pub nui_page: Option<String>,
    pub server_scripts: Vec<String>,
    pub last_error: Option<String>,
}

/// Authoritative server-side side-effects emitted by sandboxed Lua resource scripts.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum ScriptAction {
    SendSystemChat {
        text: String,
    },
    SetWeather {
        weather: String,
    },
    SetClock {
        hours: u8,
        minutes: u8,
        seconds: u8,
    },
    EmitCustomEvent {
        resource: String,
        event: String,
        payload: JsonValue,
    },
}

struct ManagedResource {
    dir: PathBuf,
    manifest: ResourceManifest,
    running: bool,
    combined_source: String,
    last_error: Option<String>,
}

pub struct ResourceManager {
    root_dir: PathBuf,
    resources: RwLock<HashMap<String, ManagedResource>>,
}

impl ResourceManager {
    pub fn new(root_dir: impl Into<PathBuf>) -> Self {
        Self {
            root_dir: root_dir.into(),
            resources: RwLock::new(HashMap::new()),
        }
    }

    pub fn load_default() -> Self {
        let root = std::env::var("SIXM_RESOURCES_DIR")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| {
                for cand in [
                    PathBuf::from("resources"),
                    PathBuf::from("framework/resources"),
                    PathBuf::from(r"D:\gta6\Grand Theft Auto VI\framework\resources"),
                ] {
                    if cand.exists() {
                        return cand;
                    }
                }
                PathBuf::from("resources")
            });
        let mgr = Self::new(root);
        let _ = mgr.discover_all();
        mgr
    }

    pub fn root_dir(&self) -> &Path {
        &self.root_dir
    }

    /// Discovers all `resources/<name>/resource.toml` directories and starts valid resources.
    pub fn discover_all(&self) -> usize {
        let Ok(entries) = std::fs::read_dir(&self.root_dir) else {
            return 0;
        };
        let mut loaded = 0usize;
        for entry in entries.flatten() {
            let dir = entry.path();
            if !dir.is_dir() {
                continue;
            }
            let manifest_path = dir.join("resource.toml");
            if !manifest_path.exists() {
                continue;
            }
            if let Ok(raw) = std::fs::read_to_string(&manifest_path) {
                let fallback_name = dir
                    .file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or("unnamed")
                    .to_string();
                let manifest = parse_resource_toml(&raw, &fallback_name);
                let name = manifest.name.clone();
                if self.load_resource_dir(&name, dir, manifest).is_ok() {
                    loaded += 1;
                }
            }
        }
        loaded
    }

    fn load_resource_dir(
        &self,
        name: &str,
        dir: PathBuf,
        manifest: ResourceManifest,
    ) -> Result<(), String> {
        let mut combined = String::new();
        for rel in &manifest.server_scripts {
            if rel.contains("..") {
                return Err(format!("invalid script path '{rel}'"));
            }
            let p = dir.join(rel);
            let src = std::fs::read_to_string(&p)
                .map_err(|e| format!("failed to read {}: {e}", p.display()))?;
            combined.push_str(&src);
            combined.push('\n');
        }
        // Validate syntax & sandbox safety immediately on load
        let probe_err = Self::validate_lua_source(&combined).err();
        let running = probe_err.is_none();
        self.resources.write().unwrap().insert(
            name.to_string(),
            ManagedResource {
                dir,
                manifest,
                running,
                combined_source: combined,
                last_error: probe_err.clone(),
            },
        );
        if let Some(e) = probe_err {
            return Err(e);
        }
        Ok(())
    }

    pub fn list(&self) -> Vec<ResourceStatusDto> {
        let g = self.resources.read().unwrap();
        let mut out: Vec<ResourceStatusDto> = g
            .values()
            .map(|r| ResourceStatusDto {
                name: r.manifest.name.clone(),
                version: r.manifest.version.clone(),
                author: r.manifest.author.clone(),
                running: r.running,
                nui_page: r.manifest.nui_page.clone(),
                server_scripts: r.manifest.server_scripts.clone(),
                last_error: r.last_error.clone(),
            })
            .collect();
        out.sort_by(|a, b| a.name.cmp(&b.name));
        out
    }

    pub fn running_count(&self) -> usize {
        self.resources
            .read()
            .unwrap()
            .values()
            .filter(|r| r.running)
            .count()
    }

    pub fn start(&self, name: &str) -> Result<ResourceStatusDto, String> {
        let mut g = self.resources.write().unwrap();
        let res = g
            .get_mut(name)
            .ok_or_else(|| format!("unknown resource '{name}'"))?;
        if let Err(e) = Self::validate_lua_source(&res.combined_source) {
            res.running = false;
            res.last_error = Some(e.clone());
            return Err(e);
        }
        res.running = true;
        res.last_error = None;
        Ok(ResourceStatusDto {
            name: res.manifest.name.clone(),
            version: res.manifest.version.clone(),
            author: res.manifest.author.clone(),
            running: res.running,
            nui_page: res.manifest.nui_page.clone(),
            server_scripts: res.manifest.server_scripts.clone(),
            last_error: None,
        })
    }

    pub fn stop(&self, name: &str) -> Result<ResourceStatusDto, String> {
        let mut g = self.resources.write().unwrap();
        let res = g
            .get_mut(name)
            .ok_or_else(|| format!("unknown resource '{name}'"))?;
        res.running = false;
        Ok(ResourceStatusDto {
            name: res.manifest.name.clone(),
            version: res.manifest.version.clone(),
            author: res.manifest.author.clone(),
            running: false,
            nui_page: res.manifest.nui_page.clone(),
            server_scripts: res.manifest.server_scripts.clone(),
            last_error: res.last_error.clone(),
        })
    }

    /// Hot-reloads `resource.toml` and all `server_scripts` from disk without restarting the server.
    pub fn restart(&self, name: &str) -> Result<ResourceStatusDto, String> {
        let dir = {
            let g = self.resources.read().unwrap();
            g.get(name)
                .map(|r| r.dir.clone())
                .unwrap_or_else(|| self.root_dir.join(name))
        };
        let manifest_path = dir.join("resource.toml");
        let raw = std::fs::read_to_string(&manifest_path)
            .map_err(|e| format!("failed to read {}: {e}", manifest_path.display()))?;
        let manifest = parse_resource_toml(&raw, name);
        self.load_resource_dir(name, dir, manifest)?;
        self.start(name)
    }

    /// Resolves a safe static asset path for `/nui-resources/{resource}/{rel_path}` (P1.5).
    pub fn resolve_nui_asset(&self, resource_name: &str, rel_path: &str) -> Option<PathBuf> {
        if resource_name.contains("..")
            || resource_name.contains('/')
            || resource_name.contains('\\')
            || rel_path.contains("..")
            || rel_path.contains('\\')
        {
            return None;
        }
        let dir = {
            let g = self.resources.read().unwrap();
            g.get(resource_name).map(|r| r.dir.clone())
        }
        .unwrap_or_else(|| self.root_dir.join(resource_name));
        let clean = rel_path.trim_start_matches('/');
        let candidate = dir.join(clean);
        if candidate.is_file() {
            Some(candidate)
        } else {
            None
        }
    }

    /// Creates a hardened Lua 5.4 VM with dangerous OS/IO/FFI globals removed.
    fn create_sandboxed_lua() -> Result<Lua, String> {
        let lua = Lua::new();
        let globals = lua.globals();
        for forbidden in ["os", "io", "debug", "package", "dofile", "loadfile", "require"] {
            let _ = globals.set(forbidden, LuaValue::Nil);
        }
        Ok(lua)
    }

    /// Validates that Lua source parses and executes cleanly in the sandbox without touching OS/IO.
    pub fn validate_lua_source(source: &str) -> Result<(), String> {
        let lua = Self::create_sandboxed_lua()?;
        let sixm = lua.create_table().map_err(|e| e.to_string())?;
        let noop_on = lua
            .create_function(|_, (_ev, _cb): (String, mlua::Function)| Ok(()))
            .map_err(|e| e.to_string())?;
        let noop_str = lua
            .create_function(|_, _s: String| Ok(()))
            .map_err(|e| e.to_string())?;
        let noop_emit = lua
            .create_function(|_, (_ev, _val): (String, LuaValue)| Ok(()))
            .map_err(|e| e.to_string())?;
        let noop_clock = lua
            .create_function(|_, (_h, _m, _s): (u8, u8, u8)| Ok(()))
            .map_err(|e| e.to_string())?;
        sixm.set("on", noop_on).map_err(|e| e.to_string())?;
        sixm.set("send_chat", noop_str.clone())
            .map_err(|e| e.to_string())?;
        sixm.set("set_weather", noop_str).map_err(|e| e.to_string())?;
        sixm.set("set_clock", noop_clock).map_err(|e| e.to_string())?;
        sixm.set("emit", noop_emit).map_err(|e| e.to_string())?;
        lua.globals().set("sixm", sixm).map_err(|e| e.to_string())?;
        lua.load(source).exec().map_err(|e| e.to_string())?;
        Ok(())
    }

    /// Dispatches a server event to all running Lua resources and collects emitted `ScriptAction`s.
    pub fn dispatch_event(&self, event_name: &str, payload: &JsonValue) -> Vec<ScriptAction> {
        let active: Vec<(String, String)> = {
            let g = self.resources.read().unwrap();
            g.values()
                .filter(|r| r.running && !r.combined_source.is_empty())
                .map(|r| (r.manifest.name.clone(), r.combined_source.clone()))
                .collect()
        };

        let mut all_actions = Vec::new();
        for (res_name, src) in active {
            if let Ok(actions) = Self::run_event_in_sandbox(&res_name, &src, event_name, payload) {
                all_actions.extend(actions);
            }
        }
        all_actions
    }

    fn run_event_in_sandbox(
        resource_name: &str,
        source: &str,
        event_name: &str,
        payload: &JsonValue,
    ) -> Result<Vec<ScriptAction>, String> {
        let lua = Self::create_sandboxed_lua()?;
        let actions: Arc<Mutex<Vec<ScriptAction>>> = Arc::new(Mutex::new(Vec::new()));
        let handlers_tbl = lua.create_table().map_err(|e| e.to_string())?;
        lua.globals()
            .set("__sixm_handlers", handlers_tbl)
            .map_err(|e| e.to_string())?;

        let sixm = lua.create_table().map_err(|e| e.to_string())?;
        let on_fn = lua
            .create_function(|lua, (ev, cb): (String, mlua::Function)| {
                let h: mlua::Table = lua.globals().get("__sixm_handlers")?;
                let list: mlua::Table = match h.get::<mlua::Table>(ev.as_str()) {
                    Ok(t) => t,
                    Err(_) => {
                        let t = lua.create_table()?;
                        h.set(ev.as_str(), t.clone())?;
                        t
                    }
                };
                list.push(cb)?;
                Ok(())
            })
            .map_err(|e| e.to_string())?;

        let act_chat = actions.clone();
        let send_chat_fn = lua
            .create_function(move |_, text: String| {
                act_chat
                    .lock()
                    .unwrap()
                    .push(ScriptAction::SendSystemChat { text });
                Ok(())
            })
            .map_err(|e| e.to_string())?;

        let act_weather = actions.clone();
        let set_weather_fn = lua
            .create_function(move |_, weather: String| {
                act_weather
                    .lock()
                    .unwrap()
                    .push(ScriptAction::SetWeather { weather });
                Ok(())
            })
            .map_err(|e| e.to_string())?;

        let act_clock = actions.clone();
        let set_clock_fn = lua
            .create_function(move |_, (hours, minutes, seconds): (u8, u8, u8)| {
                act_clock.lock().unwrap().push(ScriptAction::SetClock {
                    hours,
                    minutes,
                    seconds,
                });
                Ok(())
            })
            .map_err(|e| e.to_string())?;

        let act_emit = actions.clone();
        let res_owned = resource_name.to_string();
        let emit_fn = lua
            .create_function(move |lua, (event, val): (String, LuaValue)| {
                let json: JsonValue = lua.from_value(val).unwrap_or(JsonValue::Null);
                act_emit.lock().unwrap().push(ScriptAction::EmitCustomEvent {
                    resource: res_owned.clone(),
                    event,
                    payload: json,
                });
                Ok(())
            })
            .map_err(|e| e.to_string())?;

        sixm.set("on", on_fn).map_err(|e| e.to_string())?;
        sixm.set("send_chat", send_chat_fn)
            .map_err(|e| e.to_string())?;
        sixm.set("set_weather", set_weather_fn)
            .map_err(|e| e.to_string())?;
        sixm.set("set_clock", set_clock_fn)
            .map_err(|e| e.to_string())?;
        sixm.set("emit", emit_fn).map_err(|e| e.to_string())?;
        lua.globals().set("sixm", sixm).map_err(|e| e.to_string())?;

        lua.load(source).exec().map_err(|e| e.to_string())?;

        let h: mlua::Table = lua
            .globals()
            .get("__sixm_handlers")
            .map_err(|e| e.to_string())?;
        if let Ok(list) = h.get::<mlua::Table>(event_name) {
            let lua_payload = lua.to_value(payload).map_err(|e| e.to_string())?;
            for pair in list.sequence_values::<mlua::Function>() {
                if let Ok(func) = pair {
                    func.call::<()>(lua_payload.clone())
                        .map_err(|e| e.to_string())?;
                }
            }
        }

        let out = actions.lock().unwrap().clone();
        Ok(out)
    }
}

pub fn parse_resource_toml(raw: &str, fallback_name: &str) -> ResourceManifest {
    let mut name = fallback_name.to_string();
    let mut version = "0.1.0".to_string();
    let mut author = "SIXM".to_string();
    let mut server_scripts = Vec::new();
    let mut nui_page = None;
    let mut permissions = Vec::new();

    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') || trimmed.starts_with('[') {
            continue;
        }
        let Some((k, v_raw)) = trimmed.split_once('=') else {
            continue;
        };
        let key = k.trim();
        let val = v_raw.trim();
        match key {
            "name" => name = unquote(val),
            "version" => version = unquote(val),
            "author" => author = unquote(val),
            "nui_page" => {
                let u = unquote(val);
                if !u.is_empty() {
                    nui_page = Some(u);
                }
            }
            "server_scripts" => server_scripts = parse_toml_string_array(val),
            "permissions" => permissions = parse_toml_string_array(val),
            _ => {}
        }
    }

    ResourceManifest {
        name,
        version,
        author,
        server_scripts,
        nui_page,
        permissions,
    }
}

fn unquote(s: &str) -> String {
    let t = s.trim();
    if let Some(rest) = t.strip_prefix('"') {
        rest.split('"').next().unwrap_or("").to_string()
    } else {
        t.split('#').next().unwrap_or("").trim().to_string()
    }
}

fn parse_toml_string_array(s: &str) -> Vec<String> {
    let inner = s.trim().trim_start_matches('[').trim_end_matches(']');
    inner
        .split(',')
        .map(unquote)
        .filter(|x| !x.is_empty())
        .collect()
}
