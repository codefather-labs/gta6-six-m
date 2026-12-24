pub mod scarlett_1_0_2_1;

/// Build-specific fingerprint & signature table descriptor.
/// All GTA VI build-coupled metadata stays isolated under `signatures/`.
#[derive(Debug, Clone, Copy)]
pub struct BuildSignatureProfile {
    pub build_tag: &'static str,
    pub exe_name: &'static str,
    pub expected_sha256: &'static str,
    pub expected_imphash: &'static str,
    pub image_base: u64,
    pub expected_size_bytes: u64,
}
