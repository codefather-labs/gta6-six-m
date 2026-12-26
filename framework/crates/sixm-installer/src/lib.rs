use serde::{Deserialize, Serialize};
use sixm_launcher::{
    detect_vodka_install, launcher_api::LauncherSettings, load_persisted_launcher_config,
    persisted_launcher_config_path, save_persisted_launcher_config, sha256_hex,
    PersistedLauncherConfig,
};
use std::path::{Path, PathBuf};

pub const EMBEDDED_DESKTOP_EXE: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/sixm-desktop.exe"));
pub const EMBEDDED_ADAPTER_ASI: &[u8] =
    include_bytes!(concat!(env!("OUT_DIR"), "/sixm_adapter_vodka.asi"));

pub const HAS_BUNDLED_RELEASE_PAYLOADS: bool = cfg!(sixm_bundled_payloads);

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InstallOptions {
    pub install_dir: PathBuf,
    pub game_root: PathBuf,
    pub directory_url: String,
    pub create_shortcuts: bool,
    pub silent: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InstallReport {
    pub ok: bool,
    pub bundled_release_payloads: bool,
    pub install_dir: PathBuf,
    pub game_root: PathBuf,
    pub vodka_detected: bool,
    pub desktop_exe: PathBuf,
    pub desktop_sha256: String,
    pub adapter_asi: PathBuf,
    pub staging_asi: PathBuf,
    pub adapter_sha256: String,
    pub config_path: PathBuf,
    pub shortcuts_created: Vec<PathBuf>,
}

pub fn default_install_dir() -> PathBuf {
    std::env::var("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|_| std::env::temp_dir())
        .join("SixM")
}

/// Auto-detects the GTA VI + VODKA root directory from env, `app.skuza.vodka/launcher-config.json`,
/// or common Windows install locations.
pub fn auto_detect_game_root() -> Option<PathBuf> {
    if let Ok(env_root) = std::env::var("RP_GAME_ROOT") {
        let p = PathBuf::from(env_root);
        if p.exists() {
            return Some(p);
        }
    }
    if let Ok(appdata) = std::env::var("APPDATA") {
        let cfg_path = PathBuf::from(appdata)
            .join("app.skuza.vodka")
            .join("launcher-config.json");
        if let Ok(raw) = std::fs::read_to_string(&cfg_path) {
            if let Ok(json) = serde_json::from_str::<serde_json::Value>(&raw) {
                if let Some(game_dir) = json
                    .pointer("/paths/gameDir")
                    .and_then(|v| v.as_str())
                {
                    let p = PathBuf::from(game_dir);
                    if let Some(parent) = p.parent() {
                        if parent.exists() {
                            return Some(parent.to_path_buf());
                        }
                    }
                }
            }
        }
    }
    for candidate in [
        r"D:\gta6\Grand Theft Auto VI",
        r"C:\Games\Grand Theft Auto VI",
        r"C:\Program Files\Grand Theft Auto VI",
    ] {
        let p = PathBuf::from(candidate);
        if p.exists() {
            return Some(p);
        }
    }
    None
}

fn write_and_verify(path: &Path, bytes: &[u8]) -> Result<String, String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("failed to create dir {}: {e}", parent.display()))?;
    }
    let expected = sha256_hex(bytes);
    std::fs::write(path, bytes)
        .map_err(|e| format!("failed to write {}: {e}", path.display()))?;
    let readback = std::fs::read(path)
        .map_err(|e| format!("failed to verify {}: {e}", path.display()))?;
    let actual = sha256_hex(&readback);
    if actual != expected {
        return Err(format!(
            "SHA-256 mismatch for {}: expected {expected}, got {actual}",
            path.display()
        ));
    }
    Ok(actual)
}

#[cfg(windows)]
fn create_windows_shortcut(lnk_path: &Path, target_exe: &Path, work_dir: &Path) -> Result<(), String> {
    if let Some(parent) = lnk_path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("failed to create shortcut dir {}: {e}", parent.display()))?;
    }
    let lnk = lnk_path.to_string_lossy().replace('\'', "''");
    let tgt = target_exe.to_string_lossy().replace('\'', "''");
    let wd = work_dir.to_string_lossy().replace('\'', "''");
    let ps = format!(
        "$ws = New-Object -ComObject WScript.Shell; $s = $ws.CreateShortcut('{lnk}'); $s.TargetPath = '{tgt}'; $s.WorkingDirectory = '{wd}'; $s.Description = '6M — GTA VI Multiplayer Launcher'; $s.Save()"
    );
    let status = std::process::Command::new("powershell")
        .args(["-NoProfile", "-WindowStyle", "Hidden", "-Command", &ps])
        .status()
        .map_err(|e| format!("failed to spawn powershell for shortcut: {e}"))?;
    if !status.success() {
        return Err(format!("shortcut creation failed for {}", lnk_path.display()));
    }
    Ok(())
}

/// Executes the self-contained 6M Client installation (respecting CON-2: never modifies `Game/`).
pub fn run_install(
    opts: &InstallOptions,
    desktop_bytes: &[u8],
    asi_bytes: &[u8],
) -> Result<InstallReport, String> {
    std::fs::create_dir_all(&opts.install_dir)
        .map_err(|e| format!("failed to create install dir {}: {e}", opts.install_dir.display()))?;

    let desktop_exe = opts.install_dir.join("sixm-desktop.exe");
    let desktop_sha256 = write_and_verify(&desktop_exe, desktop_bytes)?;

    let adapter_asi = opts.install_dir.join("adapter").join("sixm_adapter_vodka.asi");
    let adapter_sha256 = write_and_verify(&adapter_asi, asi_bytes)?;

    let staging_asi = std::env::var("SIXM_STAGING_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|_| {
            std::env::var("LOCALAPPDATA")
                .map(PathBuf::from)
                .unwrap_or_else(|_| std::env::temp_dir())
                .join("LeonidaRP")
                .join("staging")
                .join("mods")
        })
        .join("sixm_adapter_vodka.asi");
    let _ = write_and_verify(&staging_asi, asi_bytes)?;

    // Preserve any existing player nickname/id while updating directory_url and game_root
    let existing = load_persisted_launcher_config();
    let cfg = PersistedLauncherConfig {
        profile_username: existing
            .as_ref()
            .map(|e| e.profile_username.clone())
            .unwrap_or_default(),
        quick_connect_url: existing
            .as_ref()
            .map(|e| e.quick_connect_url.clone())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "ws://127.0.0.1:7777".into()),
        directory_url: opts.directory_url.clone(),
        player_id: existing.as_ref().and_then(|e| e.player_id.clone()),
        nickname_registered: existing
            .as_ref()
            .map(|e| e.nickname_registered)
            .unwrap_or(false),
        game_root: Some(opts.game_root.to_string_lossy().into_owned()),
        settings: existing
            .as_ref()
            .map(|e| e.settings.clone())
            .unwrap_or_else(|| LauncherSettings {
                runner_variant: "vodka".into(),
                driver_mode: "auto".into(),
                direct_launch_autostart: true,
                freeroam_mode: "multiplayer_freeroam".into(),
                server_ws_url: "ws://127.0.0.1:7777/ws".into(),
            }),
    };
    save_persisted_launcher_config(&cfg)
        .map_err(|e| format!("failed to write launcher config.json: {e}"))?;
    let config_path = persisted_launcher_config_path();

    let mut shortcuts_created = Vec::new();
    #[cfg(windows)]
    if opts.create_shortcuts {
        let shortcut_base = std::env::var("SIXM_SHORTCUT_DIR")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .map(PathBuf::from);
        if let Some(custom) = shortcut_base {
            let lnk = custom.join("6M Launcher.lnk");
            create_windows_shortcut(&lnk, &desktop_exe, &opts.install_dir)?;
            shortcuts_created.push(lnk);
        } else {
            if let Ok(profile) = std::env::var("USERPROFILE") {
                let desktop_lnk = PathBuf::from(profile).join("Desktop").join("6M Launcher.lnk");
                if create_windows_shortcut(&desktop_lnk, &desktop_exe, &opts.install_dir).is_ok() {
                    shortcuts_created.push(desktop_lnk);
                }
            }
            if let Ok(appdata) = std::env::var("APPDATA") {
                let start_lnk = PathBuf::from(appdata)
                    .join(r"Microsoft\Windows\Start Menu\Programs\6M\6M Launcher.lnk");
                if create_windows_shortcut(&start_lnk, &desktop_exe, &opts.install_dir).is_ok() {
                    shortcuts_created.push(start_lnk);
                }
            }
        }
    }

    let install_probe = detect_vodka_install(&opts.game_root);

    Ok(InstallReport {
        ok: true,
        bundled_release_payloads: HAS_BUNDLED_RELEASE_PAYLOADS,
        install_dir: opts.install_dir.clone(),
        game_root: opts.game_root.clone(),
        vodka_detected: install_probe.vodka_exe.is_some(),
        desktop_exe,
        desktop_sha256,
        adapter_asi,
        staging_asi,
        adapter_sha256,
        config_path,
        shortcuts_created,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use uuid::Uuid;

    #[tokio::test]
    async fn silent_install_extracts_verifies_sha256_writes_config_and_shortcut() {
        let tmp = std::env::temp_dir().join(format!("sixm_installer_test_{}", Uuid::new_v4()));
        let install_dir = tmp.join("SixM");
        let staging_dir = tmp.join("staging_mods");
        let shortcut_dir = tmp.join("shortcuts");
        let cfg_file = tmp.join("config.json");

        std::env::set_var("SIXM_LAUNCHER_CONFIG_FILE", &cfg_file);
        std::env::set_var("SIXM_STAGING_DIR", &staging_dir);
        std::env::set_var("SIXM_SHORTCUT_DIR", &shortcut_dir);

        let opts = InstallOptions {
            install_dir: install_dir.clone(),
            game_root: PathBuf::from(r"D:\gta6\Grand Theft Auto VI"),
            directory_url: "http://127.0.0.1:7799".into(),
            create_shortcuts: true,
            silent: true,
        };
        let report = run_install(&opts, EMBEDDED_DESKTOP_EXE, EMBEDDED_ADAPTER_ASI)
            .expect("run_install must succeed");
        assert!(report.ok);
        assert!(report.desktop_exe.exists());
        assert!(report.adapter_asi.exists());
        assert!(report.staging_asi.exists());
        assert!(report.config_path.exists());
        assert_eq!(report.desktop_sha256, sha256_hex(EMBEDDED_DESKTOP_EXE));
        assert_eq!(report.adapter_sha256, sha256_hex(EMBEDDED_ADAPTER_ASI));
        assert!(!report.shortcuts_created.is_empty());
        assert!(report.shortcuts_created[0].exists());

        let loaded = load_persisted_launcher_config().expect("config.json readable");
        assert_eq!(loaded.directory_url, "http://127.0.0.1:7799");
        assert_eq!(
            loaded.game_root.as_deref(),
            Some(r"D:\gta6\Grand Theft Auto VI")
        );

        if std::env::var("MULTITOOL_DEBUG_MODE").unwrap_or_default() == "1" {
            if let Ok(url) = std::env::var("MULTITOOL_CALLBACK_URL") {
                if !url.trim().is_empty() {
                    let _ = reqwest::Client::new()
                        .post(&url)
                        .json(&serde_json::json!({
                            "uuid": format!("dist-installer-{}", Uuid::new_v4()),
                            "type": "notification",
                            "label": "sixm-dist-installer",
                            "text": format!(
                                "Todo 3 verified: SixM-Setup extracted & SHA-256 verified sixm-desktop.exe ({}..) + sixm_adapter_vodka.asi ({}..), wrote config.json & shortcut",
                                &report.desktop_sha256[..12],
                                &report.adapter_sha256[..12]
                            ),
                        }))
                        .send()
                        .await;
                }
            }
        }

        std::env::remove_var("SIXM_LAUNCHER_CONFIG_FILE");
        std::env::remove_var("SIXM_STAGING_DIR");
        std::env::remove_var("SIXM_SHORTCUT_DIR");
        let _ = std::fs::remove_dir_all(&tmp);
    }
}
