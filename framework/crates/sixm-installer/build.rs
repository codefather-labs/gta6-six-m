use std::path::PathBuf;

fn main() {
    let manifest_dir = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap());
    let release_dir = manifest_dir.join("../../target/release");
    let desktop_src = release_dir.join("sixm-desktop.exe");
    let asi_src = release_dir.join("sixm_adapter_vodka.dll");
    let out_dir = PathBuf::from(std::env::var("OUT_DIR").unwrap());

    println!("cargo:rerun-if-changed={}", desktop_src.display());
    println!("cargo:rerun-if-changed={}", asi_src.display());
    println!("cargo:rustc-check-cfg=cfg(sixm_bundled_payloads)");

    let desktop_dst = out_dir.join("sixm-desktop.exe");
    let asi_dst = out_dir.join("sixm_adapter_vodka.asi");

    if desktop_src.exists() && asi_src.exists() {
        std::fs::copy(&desktop_src, &desktop_dst).expect("copy sixm-desktop.exe into OUT_DIR");
        std::fs::copy(&asi_src, &asi_dst).expect("copy sixm_adapter_vodka.dll into OUT_DIR");
        println!("cargo:rustc-cfg=sixm_bundled_payloads");
    } else {
        // Fallback placeholder so `cargo check` / `cargo test` work even before release build
        let _ = std::fs::write(&desktop_dst, b"SIXM-DESKTOP-STUB");
        let _ = std::fs::write(&asi_dst, b"SIXM-ASI-STUB");
    }
}
