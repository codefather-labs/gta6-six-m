use sixm_adapter_vodka::natives::{
    Gta6NativeCallCtx, NativeContext, NativeHandler, ScrVec3, SCARLETT_1_0_2_1_NATIVES,
};
use sixm_adapter_vodka::signatures::scarlett_1_0_2_1::SCARLETT_SECTIONS;
use sixm_protocol::Vec3;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

unsafe extern "C" fn mock_get_coords_handler(raw: *mut Gta6NativeCallCtx) {
    let ctx = &*raw;
    let entity = *ctx.args.add(0) as i32;
    let scale = f32::from_bits(*ctx.args.add(1) as u32);
    let sv = ScrVec3::from(Vec3 {
        x: entity as f32 * scale,
        y: -42.5,
        z: 18.25,
    });
    std::ptr::write(ctx.result as *mut ScrVec3, sv);
}

#[tokio::test]
async fn verifies_native_context_abi_and_all_scarlett_native_rvas_inside_text() {
    // 1. Verify exact GTA VI 24-byte Gta6NativeCallCtx, 16-byte NativeContext align, and 16-byte packed SIMD ScrVec3
    assert_eq!(std::mem::size_of::<Gta6NativeCallCtx>(), 24);
    assert_eq!(std::mem::align_of::<NativeContext>(), 16);
    assert_eq!(std::mem::size_of::<ScrVec3>(), 16);

    // 2. Verify mock extern "C" fn(*mut Gta6NativeCallCtx) round-trip
    let mut ctx = NativeContext::new();
    ctx.reset();
    ctx.push_i32(7);
    ctx.push_f32(2.5);
    let handler: NativeHandler = mock_get_coords_handler;
    unsafe {
        handler(&mut ctx.raw as *mut Gta6NativeCallCtx);
    }
    let out = ctx.result_vec3();
    assert!((out.x - 17.5).abs() < 1e-4);
    assert!((out.y + 42.5).abs() < 1e-4);
    assert!((out.z - 18.25).abs() < 1e-4);

    // 3. Verify all 32 1.0.2.1 native RVAs fall strictly inside .text of shipped game_scarlett_master.exe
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
        let file_off = (entry.rva - 0xC00) as u64;
        file.seek(SeekFrom::Start(file_off)).unwrap();
        file.read_exact(&mut probe).unwrap();
        assert_ne!(
            probe, [0, 0, 0, 0],
            "native {} at RVA 0x{:x} points to zero padding",
            entry.name, entry.rva
        );
    }
}
