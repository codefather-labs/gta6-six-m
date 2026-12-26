pub mod launcher_api;
pub mod nui_host;
pub mod vodka;

pub use launcher_api::{
    build_launcher_router, launcher_button_manifest, load_persisted_launcher_config,
    persisted_launcher_config_path, save_persisted_launcher_config, spawn_launcher_ui_server,
    write_vodka_sidecar_ini, LauncherActionRequest, LauncherActionResponse, LauncherButtonSpec,
    LauncherRuntimeState, LauncherUiConfig, LauncherUiState, PersistedLauncherConfig,
    RunningLauncherUi,
};
pub use nui_host::{spawn_nui_host, LauncherConfigResponse, NuiHostConfig, RunningNuiHost};
pub use vodka::{
    build_launch_plan, detect_vodka_install, sha256_hex, stage_asi_adapter, DetectedInstall,
    LaunchPlan, RunnerVariant, StagedAdapter,
};

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn sha256_matches_nist_abc_vector() {
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn detects_real_workspace_vodka_install_stages_asi_and_builds_launch_plan() {
        let root = PathBuf::from(r"D:\gta6\Grand Theft Auto VI");
        let install = detect_vodka_install(&root);
        assert!(install.game_exe.is_some(), "expected Game/game_scarlett_master.exe");
        assert!(install.vodka_exe.is_some(), "expected VodkaLauncher/vodka.exe");

        let tmp_dir = std::env::temp_dir().join(format!("6m-stage-test-{}", std::process::id()));
        let src_dummy = tmp_dir.join("dummy.dll");
        std::fs::create_dir_all(&tmp_dir).unwrap();
        std::fs::write(&src_dummy, b"MZ-SixM-TEST-PAYLOAD").unwrap();
        let staged = stage_asi_adapter(&src_dummy, tmp_dir.join("mods")).expect("stage adapter");
        assert!(staged.staged_asi_path.exists());
        assert_eq!(staged.sha256_hex, sha256_hex(b"MZ-SixM-TEST-PAYLOAD"));

        let plan = build_launch_plan(
            &install,
            RunnerVariant::Vodka,
            &staged.staging_dir,
            "ws://127.0.0.1:7777/ws",
            "127.0.0.1:7780",
        )
        .expect("build launch plan");

        assert_eq!(plan.env.get("LARP_NO_MODS").map(String::as_str), Some("0"));
        assert_eq!(plan.env.get("LARP_MODS_DIR_ONLY").map(String::as_str), Some("1"));
        assert_eq!(plan.env.get("RP_VODKA_AUTOSTART").map(String::as_str), Some("1"));
        assert_eq!(
            plan.env.get("SIXM_BOOT_BYPASS_MODE").map(String::as_str),
            Some("native_param")
        );
        assert!(plan.env.contains_key("LARP_MODS_DIR"));
        assert!(plan.env.contains_key("LARP_GAME_DIR"));
        assert_eq!(plan.args[0], "run");
        assert!(plan.args.iter().any(|a| a == "--execute"));
        assert!(plan.args.iter().any(|a| a == "--console"));
        assert!(plan.args.iter().any(|a| a == "-skipToIIS"));

        let _ = std::fs::remove_dir_all(&tmp_dir);
    }
}
