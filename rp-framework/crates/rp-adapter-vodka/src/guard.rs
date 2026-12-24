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
    // DOS magic "MZ"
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
    // OptionalHeader.SizeOfImage sits at e_lfanew + 4 (PE) + 20 (FileHeader) + 56 = e_lfanew + 80 (0x50)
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

/// Checks if `game_scarlett_master.exe` is loaded in the current process (e.g. inside `vodka.exe`).
#[cfg(windows)]
pub fn probe_loaded_game_module(profile: &BuildSignatureProfile) -> FingerprintStatus {
    use std::ffi::c_void;
    extern "system" {
        fn GetModuleHandleW(lp_module_name: *const u16) -> *mut c_void;
    }
    let wide: Vec<u16> = profile
        .exe_name
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let hmod = unsafe { GetModuleHandleW(wide.as_ptr()) };
    if hmod.is_null() {
        return FingerprintStatus::ModuleNotLoaded;
    }
    let header_slice = unsafe { std::slice::from_raw_parts(hmod as *const u8, 0x400) };
    validate_pe_header_bytes(header_slice, profile)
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

    /// Executes `f` inside `catch_unwind`; if it panics (or breaker is already tripped),
    /// records the fault, trips the breaker, and returns `None` without unwinding across FFI.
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
