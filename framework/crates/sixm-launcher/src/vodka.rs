use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RunnerVariant {
    Vodka,
    VodkaRdna,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DetectedInstall {
    pub game_root: PathBuf,
    pub game_exe: Option<PathBuf>,
    pub vodka_exe: Option<PathBuf>,
    pub vodka_rdna_exe: Option<PathBuf>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LaunchPlan {
    pub executable: PathBuf,
    pub args: Vec<String>,
    pub env: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StagedAdapter {
    pub staging_dir: PathBuf,
    pub staged_asi_path: PathBuf,
    pub sha256_hex: String,
    pub size_bytes: u64,
}

/// Pure-Rust FIPS 180-4 SHA-256 for verifying staged `.asi` adapters without external deps.
pub fn sha256_hex(data: &[u8]) -> String {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];
    let bit_len = (data.len() as u64) * 8;
    let mut msg = data.to_vec();
    msg.push(0x80);
    while (msg.len() % 64) != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_be_bytes());

    for chunk in msg.chunks_exact(64) {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([
                chunk[4 * i],
                chunk[4 * i + 1],
                chunk[4 * i + 2],
                chunk[4 * i + 3],
            ]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);

            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }
        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
        h[5] = h[5].wrapping_add(f);
        h[6] = h[6].wrapping_add(g);
        h[7] = h[7].wrapping_add(hh);
    }
    h.iter().map(|v| format!("{v:08x}")).collect()
}

/// Inspects a GTA VI directory (e.g. `D:\gta6\Grand Theft Auto VI`) for
/// `Game/game_scarlett_master.exe`, `VodkaLauncher/vodka.exe`, and `VodkaLauncherRdna/vodka.exe`.
pub fn detect_vodka_install(game_root: impl AsRef<Path>) -> DetectedInstall {
    let root = game_root.as_ref().to_path_buf();
    let game_exe = root.join("Game").join("game_scarlett_master.exe");
    let vodka_exe = root.join("VodkaLauncher").join("vodka.exe");
    let vodka_rdna_exe = root.join("VodkaLauncherRdna").join("vodka.exe");
    DetectedInstall {
        game_root: root,
        game_exe: game_exe.exists().then_some(game_exe),
        vodka_exe: vodka_exe.exists().then_some(vodka_exe),
        vodka_rdna_exe: vodka_rdna_exe.exists().then_some(vodka_rdna_exe),
    }
}

/// Copies `sixm_adapter_vodka.asi` (or `.dll`) into an isolated staging directory
/// (never modifying `Game/` or `VodkaLauncher*/`) and verifies its SHA-256 digest.
pub fn stage_asi_adapter(
    source_binary: impl AsRef<Path>,
    staging_dir: impl AsRef<Path>,
) -> Result<StagedAdapter, String> {
    let src = source_binary.as_ref();
    let bytes = std::fs::read(src)
        .map_err(|e| format!("failed to read adapter binary {:?}: {e}", src))?;
    let expected_hash = sha256_hex(&bytes);

    let dir = staging_dir.as_ref().to_path_buf();
    std::fs::create_dir_all(&dir)
        .map_err(|e| format!("failed to create staging dir {:?}: {e}", dir))?;
    let dest = dir.join("sixm_adapter_vodka.asi");
    std::fs::write(&dest, &bytes)
        .map_err(|e| format!("failed to write staged adapter {:?}: {e}", dest))?;

    let verify_bytes = std::fs::read(&dest)
        .map_err(|e| format!("failed to re-read staged adapter {:?}: {e}", dest))?;
    let actual_hash = sha256_hex(&verify_bytes);
    if actual_hash != expected_hash {
        return Err(format!(
            "staged adapter SHA-256 mismatch: expected {expected_hash}, got {actual_hash}"
        ));
    }

    Ok(StagedAdapter {
        staging_dir: dir,
        staged_asi_path: dest,
        sha256_hex: actual_hash,
        size_bytes: verify_bytes.len() as u64,
    })
}

/// Builds a SixM direct-start zero-UAC VODKA launch plan (`vodka.exe run --execute --console <model> <game_exe> -- -skipToIIS`)
/// with `LARP_GAME_DIR`, `LARP_MODS_DIR`, `LARP_DATA_DIR` / `LARP_CACHE_DIR` (reusing the user's
/// `app.skuza.vodka` savegame & shader cache when present), `LARP_RESOLUTION`, `SIXM_BOOT_BYPASS_MODE=native_param`,
/// and `RP_VODKA_AUTOSTART=1`.
pub fn build_launch_plan(
    install: &DetectedInstall,
    variant: RunnerVariant,
    mods_dir: impl AsRef<Path>,
    server_ws_url: &str,
    nui_ipc_bind: &str,
) -> Result<LaunchPlan, String> {
    let runner = match variant {
        RunnerVariant::Vodka => install.vodka_exe.as_ref(),
        RunnerVariant::VodkaRdna => install.vodka_rdna_exe.as_ref(),
    }
    .ok_or_else(|| format!("selected runner {:?} not found in {:?}", variant, install.game_root))?;

    let game_exe = install
        .game_exe
        .as_ref()
        .ok_or_else(|| format!("Game/game_scarlett_master.exe not found in {:?}", install.game_root))?;

    let game_dir = install.game_root.join("Game");
    let console_model =
        std::env::var("SIXM_VODKA_CONSOLE").unwrap_or_else(|_| "series-s".to_string());
    let resolution =
        std::env::var("LARP_RESOLUTION").unwrap_or_else(|_| "2560x1440".to_string());

    let mut env = BTreeMap::new();
    env.insert(
        "LARP_GAME_DIR".into(),
        game_dir.to_string_lossy().into_owned(),
    );
    env.insert("LARP_NO_MODS".into(), "0".into());
    env.insert("LARP_MODS_DIR_ONLY".into(), "1".into());
    env.insert(
        "LARP_MODS_DIR".into(),
        mods_dir.as_ref().to_string_lossy().into_owned(),
    );

    // Reuse existing VODKA user data (savegame + accepted legal terms) & pre-compiled shader cache
    // from `%APPDATA%\app.skuza.vodka` when present so boot skips Legal Terms & cold shader compile.
    if let Ok(appdata) = std::env::var("APPDATA") {
        let vodka_appdata = PathBuf::from(appdata).join("app.skuza.vodka");
        let data_dir = vodka_appdata.join("data");
        let cache_dir = vodka_appdata.join("cache");
        if data_dir.exists() {
            env.insert(
                "LARP_DATA_DIR".into(),
                data_dir.to_string_lossy().into_owned(),
            );
        }
        if cache_dir.exists() {
            env.insert(
                "LARP_CACHE_DIR".into(),
                cache_dir.to_string_lossy().into_owned(),
            );
        }
    }

    env.insert("LARP_RESOLUTION".into(), resolution);
    env.insert("LARP_RAIN_FIX".into(), "1".into());
    env.insert("LARP_ASYNC_COMPUTE".into(), "1".into());
    env.insert("LARP_VSYNC".into(), "0".into());
    env.insert("SIXM_BOOT_BYPASS_MODE".into(), "native_param".into());
    env.insert("SIXM_BOOT_STAGE_TIMEOUT_SECS".into(), "60".into());
    if let Ok(cb) = std::env::var("SIXM_HARNESS_CALLBACK_URL") {
        if !cb.trim().is_empty() {
            env.insert("SIXM_HARNESS_CALLBACK_URL".into(), cb);
        }
    }
    env.insert("RP_VODKA_AUTOSTART".into(), "1".into());
    env.insert("RP_SERVER_URL".into(), server_ws_url.to_string());
    env.insert("RP_NUI_IPC_BIND".into(), nui_ipc_bind.to_string());
    env.insert(
        "RP_VODKA_LOG_FILE".into(),
        mods_dir
            .as_ref()
            .join("sixm_adapter_vodka.log")
            .to_string_lossy()
            .into_owned(),
    );

    Ok(LaunchPlan {
        executable: runner.clone(),
        args: vec![
            "run".into(),
            "--execute".into(),
            "--console".into(),
            console_model,
            game_exe.to_string_lossy().into_owned(),
            "--".into(),
            "-skipToIIS".into(),
        ],
        env,
    })
}
