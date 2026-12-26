use serde_json::json;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::time::Duration;
use uuid::Uuid;

/// GTA VI 1.0.2.1 (`game_scarlett_master.exe`) static boot-flow RVAs discovered via RE (`journal#136`).
/// - `GAME_INIT_STATE_RVA` (`0x098F828C`): `CGame::Init` switch-table state (`u32`, read at `0x1d839de`).
/// - `BOOT_FLOW_UI_ACTIVE_RVA` (`0x07127450`): `u8` flag set to `1` by `0x21b9cf0` when IIS UI app `0x9ad090d9` launches, cleared by `FinishBootFlow` (`0x21b7020`).
/// - `BOOT_FLOW_DONE_RVA` (`0x07453F18`): `u8` flag checked by `0x5ea7ce0` after `BOOT_FLOW` exits in `WaitForBootFlow` (`0x21b758e`).
/// - `PROFILE_MGR_RVA` (`0x078AC9C8`): `g_ProfileMgr` checked by `0x41e8c0` in `CGame::Init` state 3 (`0x21b7070`).
///   Entry `active_idx * 0x50 + 0x18` holds the non-zero sign-in timestamp written by `0x5862370`.
///   NOTE: Patching `.text` at `0x41e8c0` triggers integrity `int 3` at `0x31f50`, so we ONLY touch `.bss` data!
/// - `PROFILE_INDEX_RVA` (`0x078ACBA0`): `&g_ProfileIdx` (`i32`).
/// - `ACTIVE_PAD_INDEX_RVA` (`0x06C31B50`): `g_ActivePadIndex` (`i32`, returned by `0x5268610`).
///   Must be set to `0` alongside `g_ProfileIdx = 0`, otherwise GTA VI displays "CONTROLLER DISCONNECTED".
pub const GAME_INIT_STATE_RVA: usize = 0x098F_828C;
pub const BOOT_FLOW_UI_ACTIVE_RVA: usize = 0x0712_7450;
pub const BOOT_FLOW_DONE_RVA: usize = 0x0745_3F18;
pub const PROFILE_MGR_RVA: usize = 0x078A_C9C8;
pub const PROFILE_INDEX_RVA: usize = 0x078A_CBA0;
pub const ACTIVE_PAD_INDEX_RVA: usize = 0x06C3_1B50;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BootBypassMode {
    /// Set `sysParam` gate (`0x07453ED0=1, 0x07453ED4=0`) so `0x21b9c80` skips IIS UI app `0x9ad090d9` natively.
    NativeParam,
    /// Legacy verified `draws == 12` single `SendInput(VK_RETURN)` confirm pulse.
    SendInputFallback,
    /// Do not modify boot flow or send input; only emit boot-stage callbacks & watchdog alerts.
    ObserveOnly,
}

impl BootBypassMode {
    pub fn from_str_opt(s: Option<&str>) -> Self {
        match s.unwrap_or("native_param").trim().to_ascii_lowercase().as_str() {
            "sendinput" | "sendinput_fallback" | "fallback" => Self::SendInputFallback,
            "observe" | "observe_only" | "none" | "off" => Self::ObserveOnly,
            _ => Self::NativeParam,
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Self::NativeParam => "native_param",
            Self::SendInputFallback => "sendinput_fallback",
            Self::ObserveOnly => "observe_only",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BootStage {
    AdapterLoaded,
    ShaderCompile,
    IisScreen,
    LoadingSliders,
    World3dReady,
    BootComplete,
}

impl BootStage {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::AdapterLoaded => "adapter_loaded",
            Self::ShaderCompile => "shader_compile",
            Self::IisScreen => "iis_screen",
            Self::LoadingSliders => "loading_sliders",
            Self::World3dReady => "world_3d_ready",
            Self::BootComplete => "boot_complete",
        }
    }

    pub fn is_post_shader(&self) -> bool {
        matches!(
            self,
            Self::IisScreen | Self::LoadingSliders | Self::World3dReady
        )
    }
}

#[derive(Debug, Clone, Default)]
pub struct BootProbeSample {
    pub elapsed_s: u64,
    pub draws: Option<u32>,
    pub fps: Option<u32>,
    pub init_state: Option<u32>,
    pub ui_active_flag: Option<u8>,
    pub boot_done_flag: Option<u8>,
    pub script_tick_alive: bool,
    pub local_ped_spawned: bool,
    pub title: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BootTrackerEvent {
    StageChanged {
        from: BootStage,
        to: BootStage,
        elapsed_s: u64,
    },
    InternalStateChanged {
        init_state: Option<u32>,
        ui_active_flag: Option<u8>,
        boot_done_flag: Option<u8>,
        draws: Option<u32>,
        elapsed_s: u64,
    },
    StageTimeout {
        stage: BootStage,
        stuck_s: u64,
        total_elapsed_s: u64,
    },
}

/// Deterministic boot-stage state machine & 60-second post-shader watchdog.
/// Pure logic so unit + mocked-HTTP integration tests verify every transition and timeout.
pub struct BootStageTracker {
    stage: BootStage,
    stage_entered_at_s: u64,
    post_shader_timeout_s: u64,
    shader_timeout_s: u64,
    timeout_emitted_for_stage: bool,
    seen_shader_compile: bool,
    last_init_state: Option<u32>,
    last_ui_active: Option<u8>,
    last_boot_done: Option<u8>,
}

impl BootStageTracker {
    pub fn new(post_shader_timeout_s: u64) -> Self {
        Self {
            stage: BootStage::AdapterLoaded,
            stage_entered_at_s: 0,
            post_shader_timeout_s: post_shader_timeout_s.max(5),
            shader_timeout_s: 600,
            timeout_emitted_for_stage: false,
            seen_shader_compile: false,
            last_init_state: None,
            last_ui_active: None,
            last_boot_done: None,
        }
    }

    pub fn stage(&self) -> BootStage {
        self.stage
    }

    pub fn step(&mut self, sample: &BootProbeSample) -> Vec<BootTrackerEvent> {
        let mut events = Vec::new();

        // 1. Track internal RAGE 9 CGame::Init / BOOT_FLOW state transitions
        let internal_changed = sample.init_state != self.last_init_state
            || sample.ui_active_flag != self.last_ui_active
            || sample.boot_done_flag != self.last_boot_done;
        if internal_changed
            && (sample.init_state.is_some()
                || sample.ui_active_flag.is_some()
                || sample.boot_done_flag.is_some())
        {
            self.last_init_state = sample.init_state;
            self.last_ui_active = sample.ui_active_flag;
            self.last_boot_done = sample.boot_done_flag;
            events.push(BootTrackerEvent::InternalStateChanged {
                init_state: sample.init_state,
                ui_active_flag: sample.ui_active_flag,
                boot_done_flag: sample.boot_done_flag,
                draws: sample.draws,
                elapsed_s: sample.elapsed_s,
            });
        }

        // 2. Determine target boot stage
        let next_stage = if sample.local_ped_spawned && sample.draws.unwrap_or(0) >= 500 {
            BootStage::BootComplete
        } else if sample.draws.unwrap_or(0) >= 1000 {
            BootStage::World3dReady
        } else if sample.draws == Some(12)
            || sample.draws == Some(20)
            || sample.ui_active_flag == Some(1)
            || sample.init_state == Some(3)
            || sample.init_state == Some(13)
        {
            BootStage::IisScreen
        } else if sample.draws == Some(8)
            && (self.seen_shader_compile
                || self.stage == BootStage::IisScreen
                || sample.init_state.unwrap_or(0) >= 16)
        {
            BootStage::LoadingSliders
        } else if self.stage == BootStage::AdapterLoaded
            && (!sample.title.is_empty() || sample.draws.is_some())
        {
            self.seen_shader_compile = true;
            BootStage::ShaderCompile
        } else if self.stage == BootStage::ShaderCompile
            && (sample.draws == Some(1) || sample.draws == Some(2))
            && sample.elapsed_s.saturating_sub(self.stage_entered_at_s) >= 20
        {
            // Post-shader black screen (draws == 1..2 sustained after shader compile) -> treat as post-shader stall stage
            BootStage::IisScreen
        } else {
            self.stage
        };

        // Never regress backward once we reach LoadingSliders / World3dReady / BootComplete
        let rank = |s: BootStage| match s {
            BootStage::AdapterLoaded => 0,
            BootStage::ShaderCompile => 1,
            BootStage::IisScreen => 2,
            BootStage::LoadingSliders => 3,
            BootStage::World3dReady => 4,
            BootStage::BootComplete => 5,
        };
        if rank(next_stage) > rank(self.stage) {
            let from = self.stage;
            self.stage = next_stage;
            self.stage_entered_at_s = sample.elapsed_s;
            self.timeout_emitted_for_stage = false;
            events.push(BootTrackerEvent::StageChanged {
                from,
                to: next_stage,
                elapsed_s: sample.elapsed_s,
            });
        }

        // 3. Enforce per-stage watchdog timeout (60s for post-shader stages, 600s for shader compile)
        if self.stage != BootStage::BootComplete && !self.timeout_emitted_for_stage {
            let stuck_s = sample.elapsed_s.saturating_sub(self.stage_entered_at_s);
            let limit = if self.stage.is_post_shader() {
                self.post_shader_timeout_s
            } else {
                self.shader_timeout_s
            };
            if stuck_s >= limit {
                self.timeout_emitted_for_stage = true;
                events.push(BootTrackerEvent::StageTimeout {
                    stage: self.stage,
                    stuck_s,
                    total_elapsed_s: sample.elapsed_s,
                });
            }
        }

        events
    }
}

/// Parses `http://127.0.0.1:PORT/path` and sends a harness callback JSON POST using a
/// minimal stdlib `TcpStream` (2s timeout, zero async/reqwest dependency in watcher thread).
pub fn post_harness_callback(callback_url: &str, label: &str, text: &str) -> Result<(), String> {
    let trimmed = callback_url.trim();
    let rest = trimmed
        .strip_prefix("http://")
        .ok_or_else(|| "only http:// localhost callback URLs are supported".to_string())?;
    let (host_port, path) = match rest.find('/') {
        Some(idx) => (&rest[..idx], &rest[idx..]),
        None => (rest, "/"),
    };
    let addr: SocketAddr = host_port
        .parse()
        .map_err(|e| format!("invalid callback host:port '{host_port}': {e}"))?;
    let body = json!({
        "uuid": Uuid::new_v4().to_string(),
        "type": "notification",
        "label": label,
        "text": text,
    })
    .to_string();

    let mut stream = TcpStream::connect_timeout(&addr, Duration::from_secs(2))
        .map_err(|e| format!("connect {addr}: {e}"))?;
    let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(2)));

    let req = format!(
        "POST {path} HTTP/1.1\r\nHost: {host_port}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
        body.len(),
        body
    );
    stream
        .write_all(req.as_bytes())
        .map_err(|e| format!("write callback: {e}"))?;
    let mut resp = [0u8; 256];
    let _ = stream.read(&mut resp);
    Ok(())
}

/// Parses `(fps, draws)` from a VODKA window title like
/// `VODKA (v0.1.0) | 30 fps | 2984 draws/frame | ...`.
pub fn parse_title_metrics(title: &str) -> (Option<u32>, Option<u32>) {
    let draws = title.find("draws/frame").and_then(|idx| {
        let before = title[..idx].trim_end();
        before
            .rsplit(|c: char| !c.is_ascii_digit())
            .next()
            .and_then(|s| s.parse::<u32>().ok())
    });
    let fps = title.find("fps").and_then(|idx| {
        let before = title[..idx].trim_end();
        before
            .rsplit(|c: char| !c.is_ascii_digit())
            .next()
            .and_then(|s| s.parse::<u32>().ok())
    });
    (fps, draws)
}

#[cfg(windows)]
fn is_readable_rw_ptr(addr: usize, writable: bool) -> bool {
    if !(0x10000..=0x0000_7FFF_FFFF_0000).contains(&addr) {
        return false;
    }
    #[repr(C)]
    struct MemoryBasicInformation {
        base_address: *mut std::ffi::c_void,
        allocation_base: *mut std::ffi::c_void,
        allocation_protect: u32,
        partition_id: u16,
        _pad: u16,
        region_size: usize,
        state: u32,
        protect: u32,
        type_: u32,
    }
    extern "system" {
        fn VirtualQuery(
            lp_address: *const std::ffi::c_void,
            lp_buffer: *mut MemoryBasicInformation,
            dw_length: usize,
        ) -> usize;
    }
    const MEM_COMMIT: u32 = 0x1000;
    const PAGE_GUARD: u32 = 0x100;
    const PAGE_NOACCESS: u32 = 0x01;
    const PAGE_READWRITE: u32 = 0x04;
    const PAGE_EXECUTE_READWRITE: u32 = 0x40;

    let mut mbi = std::mem::MaybeUninit::<MemoryBasicInformation>::zeroed();
    let res = unsafe {
        VirtualQuery(
            addr as *const std::ffi::c_void,
            mbi.as_mut_ptr(),
            std::mem::size_of::<MemoryBasicInformation>(),
        )
    };
    if res == 0 {
        return false;
    }
    let mbi = unsafe { mbi.assume_init() };
    if mbi.state != MEM_COMMIT || (mbi.protect & PAGE_GUARD) != 0 || (mbi.protect & 0xFF) == PAGE_NOACCESS {
        return false;
    }
    if writable {
        let base_prot = mbi.protect & 0xFF;
        base_prot == PAGE_READWRITE || base_prot == PAGE_EXECUTE_READWRITE
    } else {
        true
    }
}

#[cfg(windows)]
fn read_u32_safe(addr: usize) -> Option<u32> {
    if is_readable_rw_ptr(addr, false) {
        Some(unsafe { std::ptr::read_volatile(addr as *const u32) })
    } else {
        None
    }
}

#[cfg(windows)]
fn read_u8_safe(addr: usize) -> Option<u8> {
    if is_readable_rw_ptr(addr, false) {
        Some(unsafe { std::ptr::read_volatile(addr as *const u8) })
    } else {
        None
    }
}

/// Spawns the in-game boot-stage callback reporter, 60-second post-shader stage watchdog,
/// and configurable IIS ("Press X") bypass (`native_param` / `sendinput_fallback` / `observe_only`).
#[cfg(windows)]
pub fn spawn_boot_stage_watchdog(image_base: usize) {
    let callback_url = std::env::var("SIXM_HARNESS_CALLBACK_URL")
        .ok()
        .filter(|s| !s.trim().is_empty());
    let timeout_s = std::env::var("SIXM_BOOT_STAGE_TIMEOUT_SECS")
        .ok()
        .and_then(|s| s.parse::<u64>().ok())
        .unwrap_or(60);
    let bypass_mode = BootBypassMode::from_str_opt(
        std::env::var("SIXM_BOOT_BYPASS_MODE").ok().as_deref(),
    );

    let emit = move |label: &str, msg: String| {
        crate::append_log_line(&format!("[{label}] {msg}"));
        if let Some(ref url) = callback_url {
            if let Err(e) = post_harness_callback(url, label, &msg) {
                crate::append_log_line(&format!("[{label}] callback POST error: {e}"));
            }
        }
    };

    let _ = std::thread::Builder::new()
        .name("sixm-boot-watchdog".into())
        .spawn(move || {
            #[repr(C)]
            #[derive(Clone, Copy)]
            struct KeybdInput {
                w_vk: u16,
                w_scan: u16,
                dw_flags: u32,
                time: u32,
                dw_extra_info: usize,
            }
            #[repr(C)]
            #[derive(Clone, Copy)]
            struct InputUnion {
                ki: KeybdInput,
                _pad: [u8; 8],
            }
            #[repr(C)]
            #[derive(Clone, Copy)]
            struct Input {
                r#type: u32,
                u: InputUnion,
            }
            const _: () = assert!(std::mem::size_of::<Input>() == 40);

            extern "system" {
                fn GetCurrentProcessId() -> u32;
                fn GetCurrentThreadId() -> u32;
            }
            #[link(name = "user32")]
            extern "system" {
                fn EnumWindows(
                    lp_enum_func: unsafe extern "system" fn(isize, isize) -> i32,
                    l_param: isize,
                ) -> i32;
                fn IsWindowVisible(h_wnd: isize) -> i32;
                fn GetWindowTextW(h_wnd: isize, lp_string: *mut u16, n_max_count: i32) -> i32;
                fn SetForegroundWindow(h_wnd: isize) -> i32;
                fn ShowWindow(h_wnd: isize, n_cmd_show: i32) -> i32;
                fn BringWindowToTop(h_wnd: isize) -> i32;
                fn GetForegroundWindow() -> isize;
                fn GetWindowThreadProcessId(h_wnd: isize, lpdw_process_id: *mut u32) -> u32;
                fn AttachThreadInput(id_attach: u32, id_attach_to: u32, f_attach: i32) -> i32;
                fn SendInput(c_inputs: u32, p_inputs: *const Input, cb_size: i32) -> u32;
            }
            struct FindWin {
                pid: u32,
                hwnd: isize,
            }
            unsafe extern "system" fn find_my_win(hwnd: isize, lparam: isize) -> i32 {
                let st = &mut *(lparam as *mut FindWin);
                let mut wpid: u32 = 0;
                GetWindowThreadProcessId(hwnd, &mut wpid);
                if wpid == st.pid && IsWindowVisible(hwnd) != 0 {
                    st.hwnd = hwnd;
                    return 0;
                }
                1
            }

            let my_pid = unsafe { GetCurrentProcessId() };
            let started = std::time::Instant::now();
            let mut tracker = BootStageTracker::new(timeout_s);

            let init_state0 = read_u32_safe(image_base + GAME_INIT_STATE_RVA);
            emit(
                "sixm-boot-stage",
                json!({
                    "event": "adapter_loaded",
                    "pid": my_pid,
                    "image_base": format!("0x{image_base:x}"),
                    "bypass_mode": bypass_mode.as_str(),
                    "stage_timeout_s": timeout_s,
                    "init_state": init_state0,
                })
                .to_string(),
            );

            let mut iis_stable_ticks: u32 = 0;
            let mut pulses: u32 = 0;
            let mut state3_ticks: u32 = 0;
            let mut bss_signin_written = false;
            let boot_done_written = false;

            loop {
                let cur_init_state_pre = read_u32_safe(image_base + GAME_INIT_STATE_RVA);
                let sleep_ms = if cur_init_state_pre == Some(3) || cur_init_state_pre == Some(1) {
                    50
                } else {
                    500
                };
                std::thread::sleep(Duration::from_millis(sleep_ms));
                let elapsed_s = started.elapsed().as_secs();

                let mut fw = FindWin { pid: my_pid, hwnd: 0 };
                unsafe {
                    EnumWindows(find_my_win, (&mut fw as *mut FindWin) as isize);
                }
                let title = if fw.hwnd != 0 {
                    let mut buf = [0u16; 256];
                    let len = unsafe { GetWindowTextW(fw.hwnd, buf.as_mut_ptr(), buf.len() as i32) };
                    if len > 0 {
                        String::from_utf16_lossy(&buf[..len as usize])
                    } else {
                        String::new()
                    }
                } else {
                    String::new()
                };
                let (fps, draws) = parse_title_metrics(&title);

                let cur_init_state = read_u32_safe(image_base + GAME_INIT_STATE_RVA);

                // Stage A (`CGame::Init` state 3 — Xbox Profile Sign-In / `XUserAddAsync` + GameInput pad bind):
                // Fire immediately upon entering `state 3` (while screen is still black at `draws <= 3`)
                // so the Press-X / Continue screen NEVER visibly renders for the user, while still letting
                // `XUserAddAsync` mount the user's Xbox save container (`7952987A`) and bind controller 0.
                // Stops the exact instant `cur_init_state != Some(3)` so no extra keypress leaks into loading.
                if bypass_mode == BootBypassMode::NativeParam
                    && cur_init_state == Some(3)
                    && fw.hwnd != 0
                    && !bss_signin_written
                {
                    state3_ticks += 1;
                    // First pulse after 100ms (2 ticks @ 50ms); if still in state 3, retry every 300ms (6 ticks) up to 12 pulses
                    let should_pulse = (pulses == 0 && state3_ticks >= 2)
                        || (pulses > 0 && pulses < 12 && state3_ticks >= 6);
                    if should_pulse {
                        const INPUT_KEYBOARD: u32 = 1;
                        const KEYEVENTF_KEYUP: u32 = 0x0002;
                        const VK_RETURN: u16 = 0x0D;
                        const SCAN_ENTER: u16 = 0x1C;
                        unsafe {
                            let fg = GetForegroundWindow();
                            let mut fg_pid: u32 = 0;
                            let fg_tid = if fg != 0 {
                                GetWindowThreadProcessId(fg, &mut fg_pid)
                            } else {
                                0
                            };
                            if fg_pid != my_pid {
                                let cur_tid = GetCurrentThreadId();
                                let mut dummy: u32 = 0;
                                let tgt_tid = GetWindowThreadProcessId(fw.hwnd, &mut dummy);
                                if fg_tid != 0 && fg_tid != cur_tid {
                                    AttachThreadInput(cur_tid, fg_tid, 1);
                                }
                                if tgt_tid != 0 && tgt_tid != cur_tid {
                                    AttachThreadInput(cur_tid, tgt_tid, 1);
                                }
                                ShowWindow(fw.hwnd, 9);
                                BringWindowToTop(fw.hwnd);
                                SetForegroundWindow(fw.hwnd);
                                if fg_tid != 0 && fg_tid != cur_tid {
                                    AttachThreadInput(cur_tid, fg_tid, 0);
                                }
                                if tgt_tid != 0 && tgt_tid != cur_tid {
                                    AttachThreadInput(cur_tid, tgt_tid, 0);
                                }
                                std::thread::sleep(Duration::from_millis(60));
                            }
                        }
                        // Re-check `g_GameInitState` right before pressing so we never leak a key past state 3
                        if read_u32_safe(image_base + GAME_INIT_STATE_RVA) == Some(3) {
                            let down = Input {
                                r#type: INPUT_KEYBOARD,
                                u: InputUnion {
                                    ki: KeybdInput {
                                        w_vk: VK_RETURN,
                                        w_scan: SCAN_ENTER,
                                        dw_flags: 0,
                                        time: 0,
                                        dw_extra_info: 0,
                                    },
                                    _pad: [0u8; 8],
                                },
                            };
                            let up = Input {
                                r#type: INPUT_KEYBOARD,
                                u: InputUnion {
                                    ki: KeybdInput {
                                        w_vk: VK_RETURN,
                                        w_scan: SCAN_ENTER,
                                        dw_flags: KEYEVENTF_KEYUP,
                                        time: 0,
                                        dw_extra_info: 0,
                                    },
                                    _pad: [0u8; 8],
                                },
                            };
                            let sd = unsafe { SendInput(1, &down, std::mem::size_of::<Input>() as i32) };
                            std::thread::sleep(Duration::from_millis(50));
                            let su = unsafe { SendInput(1, &up, std::mem::size_of::<Input>() as i32) };
                            pulses += 1;
                            state3_ticks = 0;
                            emit(
                                "sixm-boot-stage",
                                json!({
                                    "event": "state3_xuser_confirm_sent",
                                    "pid": my_pid,
                                    "elapsed_s": elapsed_s,
                                    "pulse": pulses,
                                    "sent": format!("{sd}/{su}"),
                                    "draws": draws,
                                })
                                .to_string(),
                            );
                        }
                    }
                } else {
                    if cur_init_state != Some(3) && pulses > 0 {
                        bss_signin_written = true;
                    }
                    state3_ticks = 0;
                }

                // Note: Do NOT forcibly write `boot_done_flag` (`0x07453F18 = 1`) on `init_state == 13`
                // (`WaitForBootFlow`), because cutting `WaitForBootFlow` short before savegame load
                // leaves the title at 3 draws/frame without loading the user's Vice City save (`7952987A`).
                let _ = boot_done_written;

                let sample = BootProbeSample {
                    elapsed_s,
                    draws,
                    fps,
                    init_state: read_u32_safe(image_base + GAME_INIT_STATE_RVA),
                    ui_active_flag: read_u8_safe(image_base + BOOT_FLOW_UI_ACTIVE_RVA),
                    boot_done_flag: read_u8_safe(image_base + BOOT_FLOW_DONE_RVA),
                    script_tick_alive: crate::driver::is_script_tick_alive(),
                    local_ped_spawned: crate::driver::is_local_ped_spawned(),
                    title: title.clone(),
                };

                for ev in tracker.step(&sample) {
                    match ev {
                        BootTrackerEvent::StageChanged { from, to, elapsed_s } => {
                            emit(
                                "sixm-boot-stage",
                                json!({
                                    "event": "stage_transition",
                                    "pid": my_pid,
                                    "from": from.as_str(),
                                    "to": to.as_str(),
                                    "elapsed_s": elapsed_s,
                                    "draws": sample.draws,
                                    "fps": sample.fps,
                                    "init_state": sample.init_state,
                                    "ui_active_flag": sample.ui_active_flag,
                                    "boot_done_flag": sample.boot_done_flag,
                                    "script_tick_alive": sample.script_tick_alive,
                                    "title": sample.title,
                                })
                                .to_string(),
                            );
                        }
                        BootTrackerEvent::InternalStateChanged {
                            init_state,
                            ui_active_flag,
                            boot_done_flag,
                            draws,
                            elapsed_s,
                        } => {
                            emit(
                                "sixm-boot-stage",
                                json!({
                                    "event": "internal_state",
                                    "pid": my_pid,
                                    "stage": tracker.stage().as_str(),
                                    "elapsed_s": elapsed_s,
                                    "init_state": init_state,
                                    "ui_active_flag": ui_active_flag,
                                    "boot_done_flag": boot_done_flag,
                                    "draws": draws,
                                })
                                .to_string(),
                            );
                        }
                        BootTrackerEvent::StageTimeout {
                            stage,
                            stuck_s,
                            total_elapsed_s,
                        } => {
                            emit(
                                "sixm-boot-timeout",
                                json!({
                                    "event": "stage_timeout",
                                    "pid": my_pid,
                                    "stage": stage.as_str(),
                                    "stuck_s": stuck_s,
                                    "total_elapsed_s": total_elapsed_s,
                                    "draws": sample.draws,
                                    "fps": sample.fps,
                                    "init_state": sample.init_state,
                                    "ui_active_flag": sample.ui_active_flag,
                                    "boot_done_flag": sample.boot_done_flag,
                                    "script_tick_alive": sample.script_tick_alive,
                                    "title": sample.title,
                                })
                                .to_string(),
                            );
                        }
                    }
                }

                // Legacy SendInput fallback if explicitly selected
                if bypass_mode == BootBypassMode::SendInputFallback
                    && fw.hwnd != 0
                    && draws == Some(12)
                    && !sample.script_tick_alive
                    && pulses < 3
                {
                    iis_stable_ticks += 1;
                    if iis_stable_ticks >= 6 {
                        const INPUT_KEYBOARD: u32 = 1;
                        const KEYEVENTF_KEYUP: u32 = 0x0002;
                        const VK_RETURN: u16 = 0x0D;
                        const SCAN_ENTER: u16 = 0x1C;
                        unsafe {
                            let fg = GetForegroundWindow();
                            let mut fg_pid: u32 = 0;
                            let fg_tid = if fg != 0 {
                                GetWindowThreadProcessId(fg, &mut fg_pid)
                            } else {
                                0
                            };
                            if fg_pid != my_pid {
                                let cur_tid = GetCurrentThreadId();
                                let mut dummy: u32 = 0;
                                let tgt_tid = GetWindowThreadProcessId(fw.hwnd, &mut dummy);
                                if fg_tid != 0 && fg_tid != cur_tid {
                                    AttachThreadInput(cur_tid, fg_tid, 1);
                                }
                                if tgt_tid != 0 && tgt_tid != cur_tid {
                                    AttachThreadInput(cur_tid, tgt_tid, 1);
                                }
                                ShowWindow(fw.hwnd, 9);
                                BringWindowToTop(fw.hwnd);
                                SetForegroundWindow(fw.hwnd);
                                if fg_tid != 0 && fg_tid != cur_tid {
                                    AttachThreadInput(cur_tid, fg_tid, 0);
                                }
                                if tgt_tid != 0 && tgt_tid != cur_tid {
                                    AttachThreadInput(cur_tid, tgt_tid, 0);
                                }
                                std::thread::sleep(Duration::from_millis(180));
                            }
                        }
                        let down = Input {
                            r#type: INPUT_KEYBOARD,
                            u: InputUnion {
                                ki: KeybdInput {
                                    w_vk: VK_RETURN,
                                    w_scan: SCAN_ENTER,
                                    dw_flags: 0,
                                    time: 0,
                                    dw_extra_info: 0,
                                },
                                _pad: [0u8; 8],
                            },
                        };
                        let up = Input {
                            r#type: INPUT_KEYBOARD,
                            u: InputUnion {
                                ki: KeybdInput {
                                    w_vk: VK_RETURN,
                                    w_scan: SCAN_ENTER,
                                    dw_flags: KEYEVENTF_KEYUP,
                                    time: 0,
                                    dw_extra_info: 0,
                                },
                                _pad: [0u8; 8],
                            },
                        };
                        let sd = unsafe { SendInput(1, &down, std::mem::size_of::<Input>() as i32) };
                        std::thread::sleep(Duration::from_millis(90));
                        let su = unsafe { SendInput(1, &up, std::mem::size_of::<Input>() as i32) };
                        pulses += 1;
                        iis_stable_ticks = 0;
                        emit(
                            "sixm-boot-stage",
                            json!({
                                "event": "iis_sendinput_pulse",
                                "pid": my_pid,
                                "pulse": pulses,
                                "sent": format!("{sd}/{su}"),
                                "draws": draws,
                            })
                            .to_string(),
                        );
                        std::thread::sleep(Duration::from_secs(4));
                    }
                } else {
                    iis_stable_ticks = 0;
                }

                if tracker.stage() == BootStage::BootComplete {
                    break;
                }
            }
        });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    #[test]
    fn tracker_follows_fivem_direct_boot_without_iis() {
        let mut tr = BootStageTracker::new(60);
        assert_eq!(tr.stage(), BootStage::AdapterLoaded);

        let ev1 = tr.step(&BootProbeSample {
            elapsed_s: 2,
            draws: Some(0),
            title: "VODKA | 60 fps | 0 draws/frame".into(),
            ..Default::default()
        });
        assert!(ev1.contains(&BootTrackerEvent::StageChanged {
            from: BootStage::AdapterLoaded,
            to: BootStage::ShaderCompile,
            elapsed_s: 2,
        }));

        // Direct jump from shader compile -> loading sliders (no IIS screen!)
        let ev2 = tr.step(&BootProbeSample {
            elapsed_s: 25,
            draws: Some(8),
            init_state: Some(16),
            title: "VODKA | 30 fps | 8 draws/frame".into(),
            ..Default::default()
        });
        assert!(ev2.contains(&BootTrackerEvent::StageChanged {
            from: BootStage::ShaderCompile,
            to: BootStage::LoadingSliders,
            elapsed_s: 25,
        }));

        let ev3 = tr.step(&BootProbeSample {
            elapsed_s: 45,
            draws: Some(2984),
            fps: Some(30),
            script_tick_alive: true,
            title: "VODKA | 30 fps | 2984 draws/frame".into(),
            ..Default::default()
        });
        assert!(ev3.contains(&BootTrackerEvent::StageChanged {
            from: BootStage::LoadingSliders,
            to: BootStage::World3dReady,
            elapsed_s: 45,
        }));

        let ev4 = tr.step(&BootProbeSample {
            elapsed_s: 52,
            draws: Some(3100),
            script_tick_alive: true,
            local_ped_spawned: true,
            ..Default::default()
        });
        assert!(ev4.contains(&BootTrackerEvent::StageChanged {
            from: BootStage::World3dReady,
            to: BootStage::BootComplete,
            elapsed_s: 52,
        }));
    }

    #[test]
    fn tracker_fires_60s_watchdog_on_post_shader_stall() {
        let mut tr = BootStageTracker::new(60);
        tr.step(&BootProbeSample {
            elapsed_s: 1,
            draws: Some(0),
            title: "VODKA | 0 draws/frame".into(),
            ..Default::default()
        });
        // Enter IIS / black screen at t=10s
        tr.step(&BootProbeSample {
            elapsed_s: 10,
            draws: Some(12),
            title: "VODKA | 12 draws/frame".into(),
            ..Default::default()
        });
        assert_eq!(tr.stage(), BootStage::IisScreen);

        // At t=69s (59s stuck): no timeout yet
        let ev_before = tr.step(&BootProbeSample {
            elapsed_s: 69,
            draws: Some(12),
            title: "VODKA | 12 draws/frame".into(),
            ..Default::default()
        });
        assert!(ev_before.is_empty());

        // At t=70s (60s stuck): timeout fires ONCE
        let ev_at = tr.step(&BootProbeSample {
            elapsed_s: 70,
            draws: Some(12),
            title: "VODKA | 12 draws/frame".into(),
            ..Default::default()
        });
        assert_eq!(
            ev_at,
            vec![BootTrackerEvent::StageTimeout {
                stage: BootStage::IisScreen,
                stuck_s: 60,
                total_elapsed_s: 70,
            }]
        );

        // At t=75s: deduplicated (does not flood)
        let ev_after = tr.step(&BootProbeSample {
            elapsed_s: 75,
            draws: Some(12),
            title: "VODKA | 12 draws/frame".into(),
            ..Default::default()
        });
        assert!(ev_after.is_empty());
    }

    #[test]
    fn post_harness_callback_delivers_json_payload_to_mock_server() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let handle = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut buf = [0u8; 4096];
            let n = stream.read(&mut buf).unwrap();
            let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nOK");
            String::from_utf8_lossy(&buf[..n]).into_owned()
        });

        let url = format!("http://{addr}/callback/test-session");
        post_harness_callback(&url, "sixm-boot-timeout", "{\"stage\":\"iis_screen\"}").unwrap();
        let raw = handle.join().unwrap();
        assert!(raw.starts_with("POST /callback/test-session HTTP/1.1"));
        assert!(raw.contains("\"label\":\"sixm-boot-timeout\""));
        assert!(raw.contains("\"type\":\"notification\""));
    }

    #[test]
    fn parse_title_metrics_extracts_fps_and_draws() {
        assert_eq!(
            parse_title_metrics("VODKA | 30 fps | 2984 draws/frame | DX12"),
            (Some(30), Some(2984))
        );
        assert_eq!(parse_title_metrics("VODKA"), (None, None));
    }
}
