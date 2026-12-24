use sixm_adapter_vodka::guard::{validate_pe_header_bytes, FingerprintStatus};
use sixm_adapter_vodka::signatures::scarlett_1_0_2_1::{SCARLETT_PROFILE, SCARLETT_SECTIONS};
use sixm_adapter_vodka::BytePattern;
use std::io::Read;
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

#[tokio::test]
async fn verifies_scarlett_profile_against_shipped_pe_header_and_patterns() {
    let game_exe = Path::new(r"D:\gta6\Grand Theft Auto VI\Game\game_scarlett_master.exe");
    assert!(game_exe.exists(), "expected shipped game_scarlett_master.exe");

    let meta = std::fs::metadata(game_exe).unwrap();
    assert_eq!(meta.len(), SCARLETT_PROFILE.expected_size_bytes);

    let mut file = std::fs::File::open(game_exe).unwrap();
    let mut header = vec![0u8; 0x400];
    file.read_exact(&mut header).unwrap();

    let status = validate_pe_header_bytes(&header, &SCARLETT_PROFILE);
    assert!(
        matches!(status, FingerprintStatus::Matched { machine: 0x8664, .. }),
        "unexpected PE header status: {status:?}"
    );

    // Verify PE section bounds invariants
    assert_eq!(SCARLETT_SECTIONS.text_rva, 0x1000);
    assert!(SCARLETT_SECTIONS.text_vsize > 90_000_000);
    assert!(SCARLETT_SECTIONS.tls_rva > SCARLETT_SECTIONS.pdata_rva);

    // Verify synthetic RAGE prologue pattern parsing & matching
    let pat = BytePattern::parse("rage_script_tick_fixture", "48 89 5C 24 ? 57 48 83 EC ? 48 8B 05 ? ? ? ?").unwrap();
    let fixture: Vec<u8> = vec![
        0xCC, 0xCC,
        0x48, 0x89, 0x5C, 0x24, 0x08,
        0x57,
        0x48, 0x83, 0xEC, 0x20,
        0x48, 0x8B, 0x05, 0x11, 0x22, 0x33, 0x00,
    ];
    assert_eq!(pat.find_first(&fixture), Some(2));

    maybe_emit_debug_callback(
        "vs1-re-signatures",
        &format!(
            "Static RE verified against shipped game_scarlett_master.exe ({} bytes, PE32+ amd64, .text=0x{:x}..+0x{:x}, .tls=0x{:x})",
            meta.len(),
            SCARLETT_SECTIONS.text_rva,
            SCARLETT_SECTIONS.text_vsize,
            SCARLETT_SECTIONS.tls_rva
        ),
    )
    .await;
}
