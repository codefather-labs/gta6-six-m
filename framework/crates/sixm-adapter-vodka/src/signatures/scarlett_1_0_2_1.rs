use super::BuildSignatureProfile;

/// REA-verified static build fingerprint for `Game/game_scarlett_master.exe`
/// (Evidence: ev_5b6bb33020cc32d9f7194ae9264ef333dc5ef91f88b86d9ad27d3977e57ed0ae,
///  ev_2327db0dff4f00242d69d1c08ae1fdcb5dd57034cd03c35182b39e52e6e5cd1b).
pub const SCARLETT_PROFILE: BuildSignatureProfile = BuildSignatureProfile {
    build_tag: "scarlett-vodka-1.0.2.1",
    exe_name: "game_scarlett_master.exe",
    expected_sha256: "e95020b2fa4a721db3df59fdecf75621730ac559d8835252f6c3b658d5a08993",
    expected_imphash: "eb03ed12c66f4960e523f3c2c37b3970",
    image_base: 0x1_4000_0000,
    expected_size_bytes: 120_181_760,
};

/// Observed PE32+ section bounds for `game_scarlett_master.exe` (1.0.2.1).
/// Used by `DirectScarlettDriver` to restrict AOB scans safely to `.text`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScarlettSectionBounds {
    pub text_rva: u32,
    pub text_vsize: u32,
    pub rdata_rva: u32,
    pub rdata_vsize: u32,
    pub data_rva: u32,
    pub data_vsize: u32,
    pub pdata_rva: u32,
    pub pdata_vsize: u32,
    pub tls_rva: u32,
    pub tls_vsize: u32,
    pub xmem_hooks_export_rva: u32,
}

pub const SCARLETT_SECTIONS: ScarlettSectionBounds = ScarlettSectionBounds {
    text_rva: 0x0000_1000,
    text_vsize: 0x05f3_f966,
    rdata_rva: 0x05f4_1000,
    rdata_vsize: 0x008a_0c0c,
    data_rva: 0x067e_2000,
    data_vsize: 0x043e_c398,
    pdata_rva: 0x0abc_f000,
    pdata_vsize: 0x0036_cbac,
    tls_rva: 0x0af3_d000,
    tls_vsize: 0x0000_1481,
    xmem_hooks_export_rva: 0x0684_4380,
};

/// Observed VODKA (`vodka.exe`) mod-loader environment variables (`.rdata` @ 0x12e1aaa).
pub const VODKA_ENV_MODS_DIR: &str = "LARP_MODS_DIR";
pub const VODKA_ENV_MODS_DIR_ONLY: &str = "LARP_MODS_DIR_ONLY";
pub const VODKA_ENV_NO_MODS: &str = "LARP_NO_MODS";

/// Planned AOB signature slots for incremental runtime hook activation (see `docs/RE_SCARLETT_NOTES.md`).
/// Kept separate from `sixm-client-core` so future `rp-adapter-pc` replaces only this adapter crate.
#[derive(Debug, Clone, Copy)]
pub struct ScarlettHookSlots {
    pub native_registration_table_pattern: Option<&'static str>,
    pub local_ped_factory_pattern: Option<&'static str>,
    pub world_entity_pool_pattern: Option<&'static str>,
    pub game_tick_hook_pattern: Option<&'static str>,
}

/// Verified bit-exact `script_tick` entrypoint in `Game/game_scarlett_master.exe` (1.0.2.1).
pub const SCRIPT_TICK_RVA: u32 = 0x03DE_2550;
pub const SCRIPT_TICK_PATCH_LEN: usize = 19;
pub const SCRIPT_TICK_PROLOGUE: [u8; 19] = [
    0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54, 0x56, 0x57, 0x55, 0x53, 0x48, 0x81, 0xEC,
    0xD8, 0x04, 0x00, 0x00,
];
pub const SCARLETT_PE_IMAGE_SIZE: u32 = 184_995_840;

pub const SCARLETT_HOOK_SLOTS: ScarlettHookSlots = ScarlettHookSlots {
    native_registration_table_pattern: None,
    local_ped_factory_pattern: None,
    world_entity_pool_pattern: None,
    game_tick_hook_pattern: Some("41 57 41 56 41 55 41 54 56 57 55 53 48 81 EC D8 04 00 00"),
};
