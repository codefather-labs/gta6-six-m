use sixm_adapter_vodka::detour::{encode_abs_jmp_patch, X64TrampolineDetour};
use std::ffi::c_void;
use std::sync::atomic::{AtomicUsize, Ordering};
use uuid::Uuid;

#[cfg(windows)]
extern "system" {
    fn VirtualAlloc(
        lp_address: *mut c_void,
        dw_size: usize,
        fl_allocation_type: u32,
        fl_protect: u32,
    ) -> *mut c_void;
    fn VirtualFree(lp_address: *mut c_void, dw_size: usize, dw_free_type: u32) -> i32;
}

static ORIG_TRAMPOLINE: AtomicUsize = AtomicUsize::new(0);

extern "C" fn test_detour_hook(x: u64) -> u64 {
    let orig: extern "C" fn(u64) -> u64 =
        unsafe { std::mem::transmute(ORIG_TRAMPOLINE.load(Ordering::SeqCst)) };
    orig(x) * 2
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
async fn x64_trampoline_detour_intercepts_calls_original_and_unhooks_cleanly() {
    // 1. Verify 19-byte patch encoding (14B abs jmp + 5 NOPs)
    let patch = encode_abs_jmp_patch(0x1122_3344_5566_7788, 19).unwrap();
    assert_eq!(patch.len(), 19);
    assert_eq!(&patch[0..6], &[0xFF, 0x25, 0x00, 0x00, 0x00, 0x00]);
    assert_eq!(&patch[14..19], &[0x90, 0x90, 0x90, 0x90, 0x90]);

    // 2. Build a position-independent 20-byte x64 dummy function in RWX memory:
    //    48 89 C8        mov rax, rcx
    //    48 83 C0 0A     add rax, 10
    //    90 * 12         12 NOPs (so first 19 bytes are cleanly relocatable)
    //    C3              ret
    let mut code = vec![0x48, 0x89, 0xC8, 0x48, 0x83, 0xC0, 0x0A];
    code.extend_from_slice(&[0x90; 12]);
    code.push(0xC3);
    assert_eq!(code.len(), 20);

    let mem = unsafe { VirtualAlloc(std::ptr::null_mut(), 4096, 0x3000, 0x40) } as *mut u8;
    assert!(!mem.is_null());
    unsafe {
        std::ptr::copy_nonoverlapping(code.as_ptr(), mem, code.len());
    }
    let dummy_fn: extern "C" fn(u64) -> u64 = unsafe { std::mem::transmute(mem) };

    // Before detour: 5 + 10 = 15
    assert_eq!(dummy_fn(5), 15);

    // Install detour (19-byte patch matching exact prologue)
    let mut detour = unsafe {
        X64TrampolineDetour::install(
            mem,
            test_detour_hook as *const u8,
            19,
            Some(&code[..19]),
        )
        .expect("install detour")
    };
    ORIG_TRAMPOLINE.store(detour.trampoline_ptr() as usize, Ordering::SeqCst);

    // While hooked: (5 + 10) * 2 = 30
    assert_eq!(dummy_fn(5), 30);

    // Uninstall and confirm original bytes & behavior restored
    unsafe {
        detour.uninstall();
    }
    assert_eq!(dummy_fn(5), 15);
    unsafe {
        VirtualFree(mem as *mut c_void, 0, 0x8000);
    }

    maybe_emit_debug_callback(
        "vs2-trampoline-detour",
        "x64 19-byte trampoline detour verified in-process: unhooked(5)=15 -> hooked(5)=30 -> restored(5)=15",
    )
    .await;
}
