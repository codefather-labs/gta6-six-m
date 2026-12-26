pub mod backend;
pub mod boot_watch;
pub mod detour;
pub mod driver;
pub mod events;
pub mod guard;
pub mod natives;
pub mod queue;
pub mod scanner;
pub mod signatures;

pub use backend::{AdapterMode, VodkaGameBackend};
pub use driver::{DriverSelection, ScarlettDriver};
pub use guard::{validate_pe_header_bytes, CircuitBreaker, FingerprintStatus};
pub use queue::{GameTickCommand, TickCommandQueue};
pub use scanner::{read_f32_le, resolve_rip_relative, BytePattern};
pub use signatures::scarlett_1_0_2_1::{SCARLETT_HOOK_SLOTS, SCARLETT_PROFILE};

use sixm_client_core::{start_client_runtime, ClientConfig};
use std::ffi::{c_char, c_void, CStr};
use std::io::Write;
use std::sync::{
    atomic::{AtomicBool, AtomicU16, AtomicUsize, Ordering},
    Arc, Mutex, OnceLock,
};

struct ActiveAdapterRuntime {
    shutdown_tx: tokio::sync::oneshot::Sender<()>,
    thread: std::thread::JoinHandle<()>,
}

static RUNTIME_SLOT: OnceLock<Mutex<Option<ActiveAdapterRuntime>>> = OnceLock::new();
static BACKEND_SLOT: OnceLock<Mutex<Option<Arc<VodkaGameBackend>>>> = OnceLock::new();
static RUNTIME_READY: AtomicBool = AtomicBool::new(false);
static NUI_IPC_PORT: AtomicU16 = AtomicU16::new(0);
static REMOTE_COUNT: AtomicUsize = AtomicUsize::new(0);

fn runtime_slot() -> &'static Mutex<Option<ActiveAdapterRuntime>> {
    RUNTIME_SLOT.get_or_init(|| Mutex::new(None))
}

fn backend_slot() -> &'static Mutex<Option<Arc<VodkaGameBackend>>> {
    BACKEND_SLOT.get_or_init(|| Mutex::new(None))
}

pub(crate) fn append_log_line(line: &str) {
    let path = std::env::var("RP_VODKA_LOG_FILE").unwrap_or_else(|_| {
        std::env::var("LOCALAPPDATA")
            .map(|d| format!("{d}\\LeonidaRP\\staging\\mods\\sixm_adapter_vodka.log"))
            .unwrap_or_else(|_| "sixm_adapter_vodka.log".into())
    });
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
    {
        let ts = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0);
        let _ = writeln!(f, "[{ts}] {line}");
    }
}

/// Immediately flushes a pre-call JSON breadcrumb before any risky spawn/mod/outfit native
/// so even a hard game crash pinpoints the exact `(action, model_hash, mod_hashes)` pair.
pub(crate) fn append_probe_breadcrumb(json_line: &str) {
    let path = std::env::var("SIXM_PROBE_BREADCRUMB_FILE").unwrap_or_else(|_| {
        std::env::var("LOCALAPPDATA")
            .map(|d| format!("{d}\\LeonidaRP\\staging\\mods\\sixm_probe_breadcrumb.jsonl"))
            .unwrap_or_else(|_| "sixm_probe_breadcrumb.jsonl".into())
    });
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
    {
        let _ = writeln!(f, "{json_line}");
        let _ = f.flush();
    }
}

/// Appends deduplicated raw/unknown RAGE 9 script/network events for `journal#37`.
pub(crate) fn append_unknown_event_line(json_line: &str) {
    let path = std::env::var("SIXM_UNKNOWN_EVENTS_FILE").unwrap_or_else(|_| {
        std::env::var("LOCALAPPDATA")
            .map(|d| format!("{d}\\LeonidaRP\\staging\\mods\\sixm_unknown_events.jsonl"))
            .unwrap_or_else(|_| "sixm_unknown_events.jsonl".into())
    });
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
    {
        let _ = writeln!(f, "{json_line}");
    }
}

fn start_background_client(
    server_ws_url: String,
    nui_ipc_bind: String,
    username: String,
    token: String,
) -> bool {
    let mut guard = match runtime_slot().lock() {
        Ok(g) => g,
        Err(_) => return false,
    };
    if guard.is_some() {
        return true;
    }

    RUNTIME_READY.store(false, Ordering::SeqCst);
    NUI_IPC_PORT.store(0, Ordering::SeqCst);
    REMOTE_COUNT.store(0, Ordering::SeqCst);
    let (shutdown_tx, shutdown_rx) = tokio::sync::oneshot::channel::<()>();

    let thread = std::thread::Builder::new()
        .name("rp-vodka-client".into())
        .spawn(move || {
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
                let Ok(rt) = tokio::runtime::Builder::new_multi_thread()
                    .worker_threads(2)
                    .enable_all()
                    .build()
                else {
                    return;
                };
                rt.block_on(async move {
                    let selection = DriverSelection::from_env();
                    let backend = Arc::new(VodkaGameBackend::with_selection(selection));
                    append_log_line(&format!(
                        "[sixm-adapter-vodka] init driver={} mode={:?} selection={:?}",
                        backend.driver_name(),
                        backend.mode(),
                        selection
                    ));
                    if let Ok(mut bs) = backend_slot().lock() {
                        *bs = Some(backend.clone());
                    }

                    let cfg = ClientConfig {
                        server_ws_url,
                        nui_ipc_bind,
                        username,
                        token,
                        transform_sync_hz: 20,
                    };
                    if let Ok(handle) = start_client_runtime(cfg, backend.clone()).await {
                        NUI_IPC_PORT.store(handle.nui_ipc_addr.port(), Ordering::SeqCst);
                        RUNTIME_READY.store(true, Ordering::SeqCst);

                        // In DiagnosticFallback mode, pump the bounded command queue on a 20Hz
                        // timer and poll every 500ms for VODKA finishing its PE mapping of
                        // game_scarlett_master.exe so we attach live automatically.
                        let pump_backend = backend.clone();
                        let pump_task = tokio::spawn(async move {
                            let mut ticker =
                                tokio::time::interval(std::time::Duration::from_millis(50));
                            let mut ticks: u64 = 0;
                            loop {
                                ticker.tick().await;
                                ticks = ticks.wrapping_add(1);
                                if pump_backend.mode() == AdapterMode::DiagnosticFallback {
                                    if ticks % 10 == 0 && ticks <= 1200 {
                                        if pump_backend.try_upgrade_live_driver(selection) {
                                            // HooksActive: ONLY the game's script_tick thread may pump natives now!
                                            continue;
                                        }
                                    }
                                    pump_backend.pump_game_tick(64);
                                    REMOTE_COUNT
                                        .store(pump_backend.remote_count(), Ordering::SeqCst);
                                }
                            }
                        });

                        let _ = shutdown_rx.await;
                        pump_task.abort();
                        handle.shutdown();
                        RUNTIME_READY.store(false, Ordering::SeqCst);
                        if let Ok(mut bs) = backend_slot().lock() {
                            *bs = None;
                        }
                    }
                });
            }));
        });

    match thread {
        Ok(handle) => {
            *guard = Some(ActiveAdapterRuntime {
                shutdown_tx,
                thread: handle,
            });
            true
        }
        Err(_) => false,
    }
}

fn stop_background_client() {
    if let Ok(mut guard) = runtime_slot().lock() {
        if let Some(active) = guard.take() {
            let _ = active.shutdown_tx.send(());
            let _ = active.thread.join();
        }
    }
}

#[no_mangle]
pub unsafe extern "C" fn rp_vodka_init_safe(
    server_ws_url: *const c_char,
    nui_ipc_bind: *const c_char,
) -> i32 {
    let url = if server_ws_url.is_null() {
        std::env::var("RP_SERVER_URL").unwrap_or_else(|_| "ws://127.0.0.1:7777/ws".into())
    } else {
        CStr::from_ptr(server_ws_url).to_string_lossy().into_owned()
    };
    let ipc = if nui_ipc_bind.is_null() {
        std::env::var("RP_NUI_IPC_BIND").unwrap_or_else(|_| "127.0.0.1:7780".into())
    } else {
        CStr::from_ptr(nui_ipc_bind).to_string_lossy().into_owned()
    };
    let username = std::env::var("RP_USERNAME").unwrap_or_else(|_| "vodka_player".into());
    let token = std::env::var("RP_AUTH_TOKEN").unwrap_or_else(|_| "vodka-dev-token".into());

    if start_background_client(url, ipc, username, token) {
        1
    } else {
        0
    }
}

#[no_mangle]
pub extern "C" fn rp_vodka_nui_port() -> u16 {
    NUI_IPC_PORT.load(Ordering::SeqCst)
}

#[no_mangle]
pub extern "C" fn rp_vodka_is_ready() -> i32 {
    if RUNTIME_READY.load(Ordering::SeqCst) {
        1
    } else {
        0
    }
}

#[no_mangle]
pub extern "C" fn rp_vodka_remote_count() -> usize {
    REMOTE_COUNT.load(Ordering::SeqCst)
}

#[no_mangle]
pub extern "C" fn rp_vodka_pump_tick() -> usize {
    if let Ok(guard) = backend_slot().lock() {
        if let Some(ref b) = *guard {
            let processed = b.pump_game_tick(64);
            REMOTE_COUNT.store(b.remote_count(), Ordering::SeqCst);
            return processed;
        }
    }
    0
}

#[no_mangle]
pub extern "C" fn rp_vodka_shutdown_safe() {
    stop_background_client();
}

#[cfg(windows)]
fn load_sidecar_ini(module: *mut c_void) -> std::collections::HashMap<String, String> {
    let mut map = std::collections::HashMap::new();
    extern "system" {
        fn GetModuleFileNameW(h_module: *mut c_void, lp_filename: *mut u16, n_size: u32) -> u32;
    }
    let mut buf = [0u16; 1024];
    let len = unsafe { GetModuleFileNameW(module, buf.as_mut_ptr(), buf.len() as u32) } as usize;
    if len == 0 || len >= buf.len() {
        return map;
    }
    let mod_path = std::path::PathBuf::from(String::from_utf16_lossy(&buf[..len]));
    let Some(dir) = mod_path.parent() else {
        return map;
    };
    let ini_path = dir.join("sixm-vodka.ini");
    let Ok(text) = std::fs::read_to_string(&ini_path) else {
        return map;
    };
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') || trimmed.starts_with(';') || trimmed.starts_with('[') {
            continue;
        }
        if let Some((k, v)) = trimmed.split_once('=') {
            map.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
        }
    }
    map
}

#[cfg(windows)]
#[no_mangle]
pub extern "system" fn DllMain(
    module: *mut c_void,
    call_reason: u32,
    _reserved: *mut c_void,
) -> i32 {
    const DLL_PROCESS_ATTACH: u32 = 1;
    if call_reason == DLL_PROCESS_ATTACH {
        let ini = load_sidecar_ini(module);
        if std::env::var("RP_VODKA_DRIVER").is_err() {
            if let Some(drv) = ini.get("driver") {
                std::env::set_var("RP_VODKA_DRIVER", drv);
            }
        }
        if std::env::var("RP_VODKA_LOG_FILE").is_err() {
            if let Some(log) = ini.get("log_file") {
                std::env::set_var("RP_VODKA_LOG_FILE", log);
            }
        }
        if std::env::var("SIXM_HARNESS_CALLBACK_URL").is_err() {
            if let Some(cb) = ini.get("harness_callback_url") {
                std::env::set_var("SIXM_HARNESS_CALLBACK_URL", cb);
            }
        }
        if std::env::var("SIXM_BOOT_STAGE_TIMEOUT_SECS").is_err() {
            if let Some(t) = ini.get("boot_stage_timeout_secs") {
                std::env::set_var("SIXM_BOOT_STAGE_TIMEOUT_SECS", t);
            }
        }
        if std::env::var("SIXM_BOOT_BYPASS_MODE").is_err() {
            if let Some(m) = ini.get("boot_bypass_mode") {
                std::env::set_var("SIXM_BOOT_BYPASS_MODE", m);
            }
        }
        let autostart = std::env::var("RP_VODKA_AUTOSTART").unwrap_or_default() == "1"
            || ini.get("autostart").map(|v| v == "1" || v.eq_ignore_ascii_case("true")).unwrap_or(false);
        if autostart {
            let url = std::env::var("RP_SERVER_URL")
                .ok()
                .or_else(|| ini.get("server_url").cloned())
                .unwrap_or_else(|| "ws://127.0.0.1:7777/ws".into());
            let ipc = std::env::var("RP_NUI_IPC_BIND")
                .ok()
                .or_else(|| ini.get("nui_ipc_bind").cloned())
                .unwrap_or_else(|| "127.0.0.1:7780".into());
            let username = std::env::var("RP_USERNAME")
                .ok()
                .or_else(|| ini.get("username").cloned())
                .unwrap_or_else(|| "vodka_player".into());
            let token = std::env::var("RP_AUTH_TOKEN")
                .ok()
                .or_else(|| ini.get("token").cloned())
                .unwrap_or_else(|| "vodka-dev-token".into());
            let _ = start_background_client(url, ipc, username, token);
        }
    }
    1
}

#[cfg(test)]
mod tests {
    use super::*;
    use sixm_protocol::{EntityTransform, Vec3};
    use uuid::Uuid;

    #[test]
    fn aob_scanner_matches_wildcards_and_rip_relative_target() {
        let buf: Vec<u8> = vec![
            0x90, 0x90, 0x90, 0x90,
            0x48, 0x8B, 0x05, 0x10, 0x00, 0x00, 0x00,
            0x48, 0x85, 0xC0,
            0x74, 0x05,
        ];
        let pat = BytePattern::parse("test_mov_rax_rip", "48 8B 05 ? ? ? ? 48 85 C0 74 ?").unwrap();
        let off = pat.find_first(&buf).expect("pattern match");
        assert_eq!(off, 4);

        let target_rva = resolve_rip_relative(0x1000 + off, &buf, off + 3, 7).unwrap();
        assert_eq!(target_rva, 0x1004 + 7 + 0x10);
    }

    #[test]
    fn safe_f32_reader_handles_bounds() {
        let mut buf = Vec::new();
        buf.extend_from_slice(&42.5f32.to_le_bytes());
        assert_eq!(read_f32_le(&buf, 0), Some(42.5));
        assert_eq!(read_f32_le(&buf, 2), None);
    }

    #[test]
    fn command_queue_coalesces_rapid_updates_per_entity() {
        let q = TickCommandQueue::new(32);
        let id = Uuid::new_v4();
        for i in 0..10 {
            q.push_update(
                id,
                EntityTransform {
                    position: Vec3 {
                        x: i as f32,
                        y: 0.0,
                        z: 0.0,
                    },
                    ..Default::default()
                },
                100,
                0,
            );
        }
        let batch = q.drain_batch(64);
        assert_eq!(batch.len(), 1, "10 rapid updates must coalesce into 1 tick command");
        if let GameTickCommand::UpdateRemote { transform, .. } = &batch[0] {
            assert!((transform.position.x - 9.0).abs() < 1e-4);
        } else {
            panic!("expected UpdateRemote");
        }
    }

    #[test]
    fn circuit_breaker_catches_panic_and_trips_fallback() {
        let breaker = CircuitBreaker::new();
        assert!(!breaker.is_tripped());
        let res: Option<i32> = breaker.run_guarded(|| panic!("simulated hook fault"));
        assert!(res.is_none());
        assert!(breaker.is_tripped());
        assert_eq!(breaker.fault_count(), 1);
        // Subsequent guarded calls are skipped safely
        let res2 = breaker.run_guarded(|| 42);
        assert!(res2.is_none());
    }

    #[test]
    fn build_fingerprint_guard_validates_pe32_plus_header() {
        let mut hdr = vec![0u8; 0x200];
        hdr[0] = b'M';
        hdr[1] = b'Z';
        let pe_off: u32 = 0x80;
        hdr[0x3C..0x40].copy_from_slice(&pe_off.to_le_bytes());
        hdr[0x80..0x84].copy_from_slice(b"PE\0\0");
        hdr[0x84..0x86].copy_from_slice(&0x8664u16.to_le_bytes());
        hdr[0xD0..0xD4].copy_from_slice(&0x0729_0000u32.to_le_bytes());

        let status = validate_pe_header_bytes(&hdr, &SCARLETT_PROFILE);
        assert_eq!(
            status,
            FingerprintStatus::Matched {
                machine: 0x8664,
                size_of_image: 0x0729_0000
            }
        );

        // Corrupt magic -> rejected
        hdr[0] = b'X';
        assert!(matches!(
            validate_pe_header_bytes(&hdr, &SCARLETT_PROFILE),
            FingerprintStatus::InvalidHeader(_)
        ));
    }
}
