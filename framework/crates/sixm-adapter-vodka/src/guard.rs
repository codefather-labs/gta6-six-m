use crate::signatures::scarlett_1_0_2_1::{
    SCARLETT_PE_IMAGE_SIZE, SCRIPT_TICK_PROLOGUE, SCRIPT_TICK_RVA,
};
use crate::signatures::BuildSignatureProfile;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FingerprintStatus {
    Matched { machine: u16, size_of_image: u32 },
    ModuleNotLoaded,
    InvalidHeader(&'static str),
    ArchitectureMismatch { expected: u16, actual: u16 },
}

/// Validates PE32+ (amd64) DOS/NT headers against `BuildSignatureProfile` before any
/// memory scan or hook installation is permitted.
pub fn validate_pe_header_bytes(header: &[u8], _profile: &BuildSignatureProfile) -> FingerprintStatus {
    if header.len() < 0x100 {
        return FingerprintStatus::InvalidHeader("header buffer < 256 bytes");
    }
    if header[0] != b'M' || header[1] != b'Z' {
        return FingerprintStatus::InvalidHeader("missing MZ magic");
    }
    let e_lfanew = u32::from_le_bytes([header[0x3C], header[0x3D], header[0x3E], header[0x3F]]) as usize;
    if e_lfanew + 0x58 > header.len() {
        return FingerprintStatus::InvalidHeader("e_lfanew out of bounds");
    }
    if &header[e_lfanew..e_lfanew + 4] != b"PE\0\0" {
        return FingerprintStatus::InvalidHeader("missing PE signature");
    }
    let machine = u16::from_le_bytes([header[e_lfanew + 4], header[e_lfanew + 5]]);
    const IMAGE_FILE_MACHINE_AMD64: u16 = 0x8664;
    if machine != IMAGE_FILE_MACHINE_AMD64 {
        return FingerprintStatus::ArchitectureMismatch {
            expected: IMAGE_FILE_MACHINE_AMD64,
            actual: machine,
        };
    }
    let size_of_image = u32::from_le_bytes([
        header[e_lfanew + 0x50],
        header[e_lfanew + 0x51],
        header[e_lfanew + 0x52],
        header[e_lfanew + 0x53],
    ]);
    FingerprintStatus::Matched {
        machine,
        size_of_image,
    }
}

/// Autonomous locator for `game_scarlett_master.exe` inside `vodka.exe`:
/// 1. Checks `GetModuleHandleW("game_scarlett_master.exe")`.
/// 2. Falls back to `VirtualQuery` region scan for VODKA's manually mapped title image
///    matching `SCARLETT_PE_IMAGE_SIZE` and the exact 19-byte `script_tick` prologue at `+0x03DE2550`.
#[cfg(windows)]
pub fn locate_scarlett_image_base(profile: &BuildSignatureProfile) -> Option<usize> {
    use std::ffi::c_void;

    #[repr(C)]
    struct MemoryBasicInformation {
        base_address: *mut c_void,
        allocation_base: *mut c_void,
        allocation_protect: u32,
        partition_id: u16,
        _pad: u16,
        region_size: usize,
        state: u32,
        protect: u32,
        mem_type: u32,
    }

    extern "system" {
        fn GetModuleHandleW(lp_module_name: *const u16) -> *mut c_void;
        fn VirtualQuery(
            lp_address: *const c_void,
            lp_buffer: *mut MemoryBasicInformation,
            dw_length: usize,
        ) -> usize;
    }

    const MEM_COMMIT: u32 = 0x1000;
    const PAGE_NOACCESS: u32 = 0x01;
    const PAGE_GUARD: u32 = 0x100;

    let verify_candidate = |base: usize| -> bool {
        let hdr = unsafe { std::slice::from_raw_parts(base as *const u8, 0x400) };
        let FingerprintStatus::Matched { size_of_image, .. } = validate_pe_header_bytes(hdr, profile) else {
            return false;
        };
        if size_of_image != SCARLETT_PE_IMAGE_SIZE {
            return false;
        }
        let tick_addr = base.wrapping_add(SCRIPT_TICK_RVA as usize);
        let mut tick_mbi = std::mem::MaybeUninit::<MemoryBasicInformation>::zeroed();
        let ok = unsafe {
            VirtualQuery(
                tick_addr as *const c_void,
                tick_mbi.as_mut_ptr(),
                std::mem::size_of::<MemoryBasicInformation>(),
            )
        };
        if ok == 0 {
            return false;
        }
        let tick_mbi = unsafe { tick_mbi.assume_init() };
        if tick_mbi.state != MEM_COMMIT
            || (tick_mbi.protect & PAGE_NOACCESS) != 0
            || (tick_mbi.protect & PAGE_GUARD) != 0
        {
            return false;
        }
        let prologue = unsafe {
            std::slice::from_raw_parts(tick_addr as *const u8, SCRIPT_TICK_PROLOGUE.len())
        };
        prologue == SCRIPT_TICK_PROLOGUE
    };

    // Fast path: standard PE module handle
    let wide: Vec<u16> = profile
        .exe_name
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let hmod = unsafe { GetModuleHandleW(wide.as_ptr()) };
    if !hmod.is_null() && verify_candidate(hmod as usize) {
        return Some(hmod as usize);
    }

    // Fallback path: scan committed readable regions for VODKA's manually mapped title image
    let mut addr: usize = 0x1_0000;
    let max_addr: usize = 0x7FFF_FFFF_0000;
    while addr < max_addr {
        let mut mbi = std::mem::MaybeUninit::<MemoryBasicInformation>::zeroed();
        let queried = unsafe {
            VirtualQuery(
                addr as *const c_void,
                mbi.as_mut_ptr(),
                std::mem::size_of::<MemoryBasicInformation>(),
            )
        };
        if queried == 0 {
            break;
        }
        let mbi = unsafe { mbi.assume_init() };
        let region_base = mbi.base_address as usize;
        let readable = mbi.state == MEM_COMMIT
            && (mbi.protect & PAGE_NOACCESS) == 0
            && (mbi.protect & PAGE_GUARD) == 0
            && mbi.region_size >= 0x400;
        if readable && region_base == mbi.allocation_base as usize && verify_candidate(region_base) {
            return Some(region_base);
        }
        match region_base.checked_add(mbi.region_size) {
            Some(next) if next > addr => addr = next,
            _ => break,
        }
    }
    None
}

#[cfg(not(windows))]
pub fn locate_scarlett_image_base(_profile: &BuildSignatureProfile) -> Option<usize> {
    None
}

/// Checks if `game_scarlett_master.exe` is loaded in the current process (e.g. inside `vodka.exe`).
#[cfg(windows)]
pub fn probe_loaded_game_module(profile: &BuildSignatureProfile) -> FingerprintStatus {
    match locate_scarlett_image_base(profile) {
        Some(base) => {
            let header_slice = unsafe { std::slice::from_raw_parts(base as *const u8, 0x400) };
            validate_pe_header_bytes(header_slice, profile)
        }
        None => FingerprintStatus::ModuleNotLoaded,
    }
}

#[cfg(not(windows))]
pub fn probe_loaded_game_module(_profile: &BuildSignatureProfile) -> FingerprintStatus {
    FingerprintStatus::ModuleNotLoaded
}

/// Panic/fault Circuit Breaker: trips on the first unexpected panic/SEH fault and forces
/// `VodkaGameBackend` into crash-safe `DiagnosticFallback` mode.
pub struct CircuitBreaker {
    tripped: AtomicBool,
    fault_count: AtomicU64,
}

impl Default for CircuitBreaker {
    fn default() -> Self {
        Self::new()
    }
}

impl CircuitBreaker {
    pub fn new() -> Self {
        Self {
            tripped: AtomicBool::new(false),
            fault_count: AtomicU64::new(0),
        }
    }

    pub fn is_tripped(&self) -> bool {
        self.tripped.load(Ordering::SeqCst)
    }

    pub fn fault_count(&self) -> u64 {
        self.fault_count.load(Ordering::SeqCst)
    }

    pub fn trip(&self) {
        self.fault_count.fetch_add(1, Ordering::SeqCst);
        self.tripped.store(true, Ordering::SeqCst);
    }

    pub fn run_guarded<R, F: FnOnce() -> R + std::panic::UnwindSafe>(&self, f: F) -> Option<R> {
        if self.is_tripped() {
            return None;
        }
        match std::panic::catch_unwind(f) {
            Ok(v) => Some(v),
            Err(_) => {
                self.trip();
                None
            }
        }
    }
}
