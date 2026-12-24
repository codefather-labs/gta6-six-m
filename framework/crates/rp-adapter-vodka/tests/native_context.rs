use rp_adapter_vodka::natives::{NativeContext, NativeHandler, ScrVec3, SCARLETT_1_0_2_1_NATIVES};
use rp_adapter_vodka::signatures::scarlett_1_0_2_1::SCARLETT_SECTIONS;
use rp_protocol::Vec3;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;
use uuid::Uuid;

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

unsafe extern "C" fn mock_get_coords_handler(ctx: *mut NativeContext) {
    let c = &mut *ctx;
    let entity = c.arg_u64(0) as i32;
    let scale = c.arg_f32(1);
    c.set_return_vec3(Vec3 {
        x: entity as f32 * scale,
        y: -42.5,
        z: 18.25,
    });
}

#[tokio::test]
async fn verifies_native_context_abi_and_all_scarlett_native_rvas_inside_text() {
    // 1. Verify 16-byte alignment and RAGE padded ScrVec3 layout (24 bytes)
    assert_eq!(std::mem::align_of::<NativeContext>(), 16);
    assert_eq!(std::mem::size_of::<ScrVec3>(), 24);

    // 2. Verify mock extern "C" fn(*mut NativeContext) round-trip
    let mut ctx = NativeContext::new();
    ctx.reset();
    ctx.push_i32(7);
    ctx.push_f32(2.5);
    let handler: NativeHandler = mock_get_coords_handler;
    unsafe {
        handler(&mut ctx as *mut NativeContext);
    }
    let out = ctx.result_vec3();
    assert!((out.x - 17.5).abs() < 1e-4);
    assert!((out.y + 42.5).abs() < 1e-4);
    assert!((out.z - 18.25).abs() < 1e-4);

    // 3. Verify every 1.0.2.1 native RVA falls inside .text of shipped game_scarlett_master.exe
    let text_start = SCARLETT_SECTIONS.text_rva;
    let text_end = text_start + SCARLETT_SECTIONS.text_vsize;
    let game_exe = Path::new(r"D:\gta6\Grand Theft Auto VI\Game\game_scarlett_master.exe");
    let mut file = std::fs::File::open(game_exe).expect("open game_scarlett_master.exe");
    let mut probe = [0u8; 4];

    for entry in SCARLETT_1_0_2_1_NATIVES {
        assert!(
            entry.rva >= text_start && entry.rva < text_end,
            "native {} RVA 0x{:x} outside .text",
            entry.name,
            entry.rva
        );
        // .text vAddr=0x1000, rawPtr=0x400 -> file_offset = rva - 0xC00
        let file_off = (entry.rva - 0xC00) as u64;
        file.seek(SeekFrom::Start(file_off)).unwrap();
        file.read_exact(&mut probe).unwrap();
        assert_ne!(
            probe, [0, 0, 0, 0],
            "native {} at RVA 0x{:x} points to zero padding",
            entry.name, entry.rva
        );
    }

    maybe_emit_debug_callback(
        "vs2-native-context",
        &format!(
            "RAGE 9 NativeContext (align=16, ScrVec3=24B) + {} binary-verified 1.0.2.1 native RVAs validated inside game_scarlett_master.exe .text",
            SCARLETT_1_0_2_1_NATIVES.len()
        ),
    )
    .await;
}
