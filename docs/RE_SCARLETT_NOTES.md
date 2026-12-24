# Static Reverse-Engineering Notes — GTA VI Scarlett Build (`1.0.2.1`) & VODKA Host

> All binary metadata below is derived from static PE32+ inspection via REA (`reverse-engineer-anything`), PE section table parsing, and `Game/MicrosoftGame.Config`. Static analysis does not establish runtime reachability or dynamically resolved addresses.

## 1. Observed Target Identity

| Artifact | Path | Format / Arch | Size (bytes) | SHA-256 | Image Base | REA Evidence ID |
| --- | --- | --- | ---: | --- | --- | --- |
| Game Title | `Game/game_scarlett_master.exe` | PE32+ / amd64 (64-bit) | `120,181,760` | `e95020b2fa4a721db3df59fdecf75621730ac559d8835252f6c3b658d5a08993` | `0x140000000` | `ev_5b6bb33020cc32d9f7194ae9264ef333dc5ef91f88b86d9ad27d3977e57ed0ae`, `ev_2327db0dff4f00242d69d1c08ae1fdcb5dd57034cd03c35182b39e52e6e5cd1b` |
| VODKA Runner | `VodkaLauncher/vodka.exe` | PE32+ / amd64 (64-bit) | `41,388,032` | `b9df5fb8354f0c940c2549e86c330996f026f0b571927f3e58c8b7a2148aa346` | `0x140000000` | `ev_6e35c10281a1cf5dabd63b3f1730523c1e21a27dce7e2b855f9232903c004f30` |

From `Game/MicrosoftGame.Config`:
- **TitleId:** `7952987A`
- **Identity:** `RockstarGamesInc.28872443D20A7`, **Version:** `1.0.2.1`
- **TargetDeviceFamily:** `Scarlett` (Xbox Series X|S)

## 2. Observed PE Exports & Mod-Loader Surface

### `VodkaLauncher/vodka.exe` (REA `ev_6e35c10281a1cf5dabd63b3f1730523c1e21a27dce7e2b855f9232903c004f30`)
- **Exports (2 total):** `D3D12SDKPath` (RVA `0x12dabc0`), `D3D12SDKVersion` (RVA `0x12dabd4`) — standard Direct3D 12 Agility SDK exports only.
- **Finding:** `vodka.exe` does **not** expose a custom C-ABI mod SDK export table. Native `.dll`/`.asi` mods enter via standard Windows `LoadLibraryW` (`DllMain`).
- **Observed `.rdata` mod-loader env switches (`0x12e1aaa`):**
  - `LARP_MODS_DIR` — extra mod search directory.
  - `LARP_MODS_DIR_ONLY` — isolates mod loading strictly to `LARP_MODS_DIR` (ideal for SIXM Launcher clean staging!).
  - `LARP_NO_MODS` — `0` enables native mods, `1` disables them.

### `Game/game_scarlett_master.exe` (REA `ev_2327db0dff4f00242d69d1c08ae1fdcb5dd57034cd03c35182b39e52e6e5cd1b`)
- **Exports (1 total):** `__XMemAllocationHooks__` (RVA `0x6844380`, VA `0x146844380`).
- **Imphash (pefile MD5):** `eb03ed12c66f4960e523f3c2c37b3970` (`68` DLLs, `587` imports, `0` delay-load imports).
- **Key Imported Subsystems:** `d3d12_xs.dll` (3), `xg_xs.dll` (2), `XboxBvhBuilder.dll` (7), `xmem.dll` (12), `xapu.dll` (5), `AcpHal.dll` (9), `chad.dll` (5), `Bink2Scarlett.dll` (23), `amd_fidelityfx_loader_xbox.dll` (4), `GameInput.dll` (1), `libHttpClient.GDK.dll` (38), `WS2_32.dll` (25), `WINHTTP.dll` (15), `MSVCP140.dll` (113).

## 3. Observed PE Section Layout (`game_scarlett_master.exe`)

| Section | Virtual Addr (RVA) | Virtual Size | Raw Ptr | Raw Size | Notes |
| --- | --- | --- | --- | --- | --- |
| `.text` | `0x00001000` | `0x05f3f966` (~99.87 MB) | `0x00000400` | `0x05f3fa00` | Executable x86-64 game code (AOB scan target) |
| `.rdata` | `0x05f41000` | `0x008a0c0c` | `0x05f3fe00` | `0x008a0e00` | Read-only constants, vtables, import/export dirs |
| `.data` | `0x067e2000` | `0x043ec398` | `0x067e0c00` | `0x00622e00` | Global singletons (`CPedFactory`, native table ptrs, pools) |
| `.pdata` | `0x0abcf000` | `0x0036cbac` | `0x06e03a00` | `0x0036cc00` | x64 unwind table (~298k function entries) |
| `.tls` | `0x0af3d000` | `0x00001481` | `0x07170800` | `0x00001600` | Thread-local storage (RAGE `scrThread` TLS context) |
| `.xbld` | `0x0af40000` | `0x000006b9` | `0x07172600` | `0x00000800` | Xbox Scarlett build metadata |
| `.reloc` | `0x0af41000` | `0x0012a350` | `0x07172e00` | `0x0012a400` | Base relocations |

## 4. Critical RE Finding: Master/Retail Stripped Binary

Static ASCII scan of `game_scarlett_master.exe` returned **0 hits** for unstripped RAGE RTTI/class strings (`scrThread`, `CPedFactory`, `CTheScripts`, `freemode`, `startup`, `scrNative`, `CWorld`, `rage::scr`, `main_persistent`).
- **Implication:** This is a fully symbol-stripped and RTTI-stripped Xbox Scarlett Master build.
- **Concrete Next RE Path (for live hook activation):**
  1. **Option 1 (Fastest Stage 1 path):** Integrate `VisePluginDriver` with VISE (`vise-core.dll` / ViceHook) inside VODKA to immediately get script-thread tick & native invocation without re-deriving every obfuscated native hash.
  2. **Option 2 (Autonomous Stage 2 path):** Cross-reference native 64-bit hashes extracted from `Game/script.rpf` (4.35 MB) against `RegisterNative` call sites in `.text` (`0x1000..0x5f40966`) and validate `scrThread` TLS (`0xaf3d000`) & `CPedFactory` pointers dynamically inside a live VODKA session.

## 5. Campaign Suppression vs Living World Matrix (`CON-4`)

Per `CON-4`, **SIXM** preserves full single-player world life by default and suppresses **only** story-campaign progression:

| Subsystem | Default SIXM Policy | Target RAGE 9 Native / Hook Mechanism |
| --- | --- | --- |
| **Story Campaign & Mission Scripts** | **SUPPRESS** | Identify & terminate/block story controller `scrThread` instances; prevent mission trigger activation |
| **Intro Cutscenes & Forced Camera** | **SUPPRESS** | `CUTSCENE::STOP_CUTSCENE_IMMEDIATELY`, `CAM::RENDER_SCRIPT_CAMS(false)`, `CAM::DO_SCREEN_FADE_IN` |
| **Mission-Free Spawn (`spawnmanager`)** | **OVERRIDE** | `REQUEST_MODEL` -> `SET_PLAYER_MODEL` -> `SET_ENTITY_COORDS_NO_OFFSET` -> `LOAD_SCENE` -> `SET_PLAYER_CONTROL(true)` |
| **Street NPCs & Scenarios** | **KEEP (1.0)** | Keep ped/scenario population multipliers at `1.0` |
| **Traffic, Parked Cars, Aircraft, Boats** | **KEEP (1.0)** | Keep vehicle/random/parked/ambient aircraft & marine dispatch active |
| **Wildlife / Animals** | **KEEP (1.0)** | Do not suppress animal/wildlife population zones |
| **Police, Wanted Level & Law Enforcement** | **KEEP (Default ON)** | Keep `MAX_WANTED_LEVEL` and police/EMS/fire dispatch services enabled by default (configurable per server via `WorldPolicy`) |

### Archive Format Finding (RPF9)
- Observed `Game/script.rpf`, `Game/common.rpf`, `Game/appdata0.rpf`, and `Game/data.rpf` all start with magic `9FPR` (`0x52504639` = **RPF9**) with encrypted/compressed entry name tables (zero plaintext `.ysc` names on disk).
- **Conclusion:** Rather than patching RPF9 archives on disk, Stage 1 should intercept scripts/natives at runtime via **VISE C-ABI** + `gta6-native-db` hashes (`VisePluginDriver`) or direct `.text` `RegisterNative`/`scrThread` hooks (`DirectScarlettDriver`).

## 6. Hook Slot Status (`sixm-adapter-vodka/src/signatures/scarlett_1_0_2_1.rs`)

| Slot | Status | Evidence / Next Step |
| --- | --- | --- |
| `SCARLETT_PROFILE` (`SHA-256`, `imphash`, `image_base`, `size`) | **Verified (Static REA)** | Checked by `BuildFingerprintGuard` & `tests/re_signatures.rs` |
| `SCARLETT_SECTIONS` (`.text`, `.rdata`, `.data`, `.pdata`, `.tls`) | **Verified (Static PE)** | Bounds AOB scans strictly to `.text` (`0x1000..0x5f40966`) |
| `script_tick` (`RVA 0x03DE2550`, 19B prologue) | **Verified Bit-Exact on Disk** | `41 57 41 56 41 55 41 54 56 57 55 53 48 81 EC D8 04 00 00` confirmed at file offset `0x03DE1950` in `Game/game_scarlett_master.exe` |
| Direct RAGE 9 Native Handler RVAs (`1.0.2.1`) | **Mapped (Reference Verified)** | `rage.tools` / `1.0.2.1` handler RVA map enables autonomous Rust `NativeContext` calls on `script_tick` with zero VISE runtime dependency |
| `ped_spawn` & `script_context` AOB scans | **Ready for Live Verification** | Validate inside a live VODKA session under `CircuitBreaker` |
