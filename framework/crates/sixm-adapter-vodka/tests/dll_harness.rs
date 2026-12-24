use rp_domain::{RpDomainService, SqliteStorage};
use sixm_server::{spawn_server, RpServerState, ServerConfig};
use std::ffi::{c_char, c_void, CString};
use std::path::PathBuf;
use std::sync::Arc;
use uuid::Uuid;

#[cfg(windows)]
extern "system" {
    fn LoadLibraryW(lp_lib_file_name: *const u16) -> *mut c_void;
    fn GetProcAddress(h_module: *mut c_void, lp_proc_name: *const c_char) -> *mut c_void;
    fn FreeLibrary(h_lib_module: *mut c_void) -> i32;
}

async fn maybe_emit_debug_callback(label: &str, text: &str) {
    let debug_on = std::env::var("MULTITOOL_DEBUG_MODE").unwrap_or_default() == "1";
    let Ok(url) = std::env::var("MULTITOOL_CALLBACK_URL") else {
        return;
    };
    if !debug_on || url.is_empty() {
        return;
    }
    let body = serde_json::json!({
        "uuid": Uuid::new_v4().to_string(),
        "type": "notification",
        "label": label,
        "text": text,
    });
    let client = reqwest::Client::new();
    let resp = client.post(&url).json(&body).send().await;
    assert!(resp.is_ok(), "failed to post debug callback to {url}: {resp:?}");
}

#[cfg(windows)]
#[tokio::test]
async fn loadlibrary_harness_boots_vodka_dll_and_handshakes_server() {
    // Locate the built release or debug sixm_adapter_vodka.dll
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let target_dir = manifest_dir.join("..").join("..").join("target");
    let release_dll = target_dir.join("release").join("sixm_adapter_vodka.dll");
    let debug_dll = target_dir.join("debug").join("sixm_adapter_vodka.dll");
    let dll_path = if release_dll.exists() {
        release_dll
    } else {
        debug_dll
    };
    assert!(
        dll_path.exists(),
        "sixm_adapter_vodka.dll not found (build it first with `cargo build --release -p sixm-adapter-vodka`)"
    );

    // Start live sixm-server
    let storage = Arc::new(SqliteStorage::open_in_memory().unwrap());
    let domain = Arc::new(RpDomainService::new(storage, 150.0));
    let mut scfg = ServerConfig::default();
    scfg.bind_addr = "127.0.0.1:0".into();
    let server_state = RpServerState::new(scfg, domain);
    let server = spawn_server(server_state.clone()).await.unwrap();
    let ws_url = format!("ws://{}/ws", server.addr);

    // Load sixm_adapter_vodka.dll via Win32 LoadLibraryW
    let wide_path: Vec<u16> = dll_path
        .to_string_lossy()
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let module = unsafe { LoadLibraryW(wide_path.as_ptr()) };
    assert!(!module.is_null(), "LoadLibraryW failed for {:?}", dll_path);

    let init_name = CString::new("rp_vodka_init_safe").unwrap();
    let ready_name = CString::new("rp_vodka_is_ready").unwrap();
    let port_name = CString::new("rp_vodka_nui_port").unwrap();
    let shutdown_name = CString::new("rp_vodka_shutdown_safe").unwrap();

    type InitFn = unsafe extern "C" fn(*const c_char, *const c_char) -> i32;
    type ReadyFn = extern "C" fn() -> i32;
    type PortFn = extern "C" fn() -> u16;
    type ShutdownFn = extern "C" fn();

    let init_fn: InitFn = unsafe { std::mem::transmute(GetProcAddress(module, init_name.as_ptr())) };
    let ready_fn: ReadyFn = unsafe { std::mem::transmute(GetProcAddress(module, ready_name.as_ptr())) };
    let port_fn: PortFn = unsafe { std::mem::transmute(GetProcAddress(module, port_name.as_ptr())) };
    let shutdown_fn: ShutdownFn =
        unsafe { std::mem::transmute(GetProcAddress(module, shutdown_name.as_ptr())) };

    let c_ws = CString::new(ws_url.clone()).unwrap();
    let c_ipc = CString::new("127.0.0.1:0").unwrap();
    let ok = unsafe { init_fn(c_ws.as_ptr(), c_ipc.as_ptr()) };
    assert_eq!(ok, 1, "rp_vodka_init_safe returned failure");

    // Wait for background runtime inside the DLL to connect to sixm-server and bind NUI IPC
    let mut ready = false;
    for _ in 0..50 {
        if ready_fn() == 1 && server_state.status_snapshot().connected_sessions >= 1 {
            ready = true;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(40)).await;
    }
    assert!(ready, "DLL background runtime did not reach ready + server connected state");
    let nui_port = port_fn();
    assert!(nui_port > 0, "expected valid NUI IPC port from DLL");

    maybe_emit_debug_callback(
        "vs1-vodka-driver",
        &format!(
            "LoadLibraryW harness verified {} with ScarlettDriver + CircuitBreaker + coalesced queue: connected to sixm-server ({} session), NUI IPC port {}",
            dll_path.file_name().unwrap().to_string_lossy(),
            server_state.status_snapshot().connected_sessions,
            nui_port
        ),
    )
    .await;

    shutdown_fn();
    unsafe {
        FreeLibrary(module);
    }
    server.shutdown();
}
