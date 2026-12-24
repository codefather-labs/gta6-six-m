use crate::guard::{probe_loaded_game_module, FingerprintStatus};
use crate::queue::GameTickCommand;
use crate::signatures::scarlett_1_0_2_1::{SCARLETT_HOOK_SLOTS, SCARLETT_PROFILE};
use rp_client_core::LocalPlayerSample;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DriverSelection {
    Auto,
    Vise,
    Direct,
    Fallback,
}

impl DriverSelection {
    pub fn from_env() -> Self {
        match std::env::var("RP_VODKA_DRIVER")
            .unwrap_or_else(|_| "auto".into())
            .to_ascii_lowercase()
            .as_str()
        {
            "vise" => Self::Vise,
            "direct" => Self::Direct,
            "fallback" => Self::Fallback,
            _ => Self::Auto,
        }
    }
}

/// Internal driver boundary inside `rp-adapter-vodka` allowing Stage 1 (VODKA/VISE)
/// and Stage 2 (launcher-independent direct Scarlett hook) to share the exact same adapter core.
pub trait ScarlettDriver: Send + Sync {
    fn driver_name(&self) -> &'static str;
    fn is_live_hooked(&self) -> bool;
    fn read_local_sample(&self, fallback: LocalPlayerSample) -> LocalPlayerSample;
    fn apply_tick_commands(&self, commands: &[GameTickCommand]);
}

pub struct DiagnosticFallbackDriver;

impl ScarlettDriver for DiagnosticFallbackDriver {
    fn driver_name(&self) -> &'static str {
        "diagnostic-fallback"
    }

    fn is_live_hooked(&self) -> bool {
        false
    }

    fn read_local_sample(&self, fallback: LocalPlayerSample) -> LocalPlayerSample {
        fallback
    }

    fn apply_tick_commands(&self, _commands: &[GameTickCommand]) {}
}

pub struct VisePluginDriver {
    hooked: bool,
}

impl VisePluginDriver {
    pub fn try_probe() -> Option<Self> {
        // Check if VISE C-ABI host module is loaded in the current process
        #[cfg(windows)]
        {
            use std::ffi::c_void;
            extern "system" {
                fn GetModuleHandleW(lp_module_name: *const u16) -> *mut c_void;
            }
            let wide: Vec<u16> = "vise-core.dll".encode_utf16().chain(std::iter::once(0)).collect();
            let h = unsafe { GetModuleHandleW(wide.as_ptr()) };
            if !h.is_null() {
                return Some(Self { hooked: true });
            }
        }
        None
    }
}

impl ScarlettDriver for VisePluginDriver {
    fn driver_name(&self) -> &'static str {
        "vise-plugin-abi"
    }

    fn is_live_hooked(&self) -> bool {
        self.hooked
    }

    fn read_local_sample(&self, fallback: LocalPlayerSample) -> LocalPlayerSample {
        fallback
    }

    fn apply_tick_commands(&self, _commands: &[GameTickCommand]) {}
}

pub struct DirectScarlettDriver {
    hooked: bool,
}

impl DirectScarlettDriver {
    pub fn try_probe() -> Option<Self> {
        let fp = probe_loaded_game_module(&SCARLETT_PROFILE);
        let has_tick_pattern = SCARLETT_HOOK_SLOTS.game_tick_hook_pattern.is_some();
        if matches!(fp, FingerprintStatus::Matched { .. }) && has_tick_pattern {
            Some(Self { hooked: true })
        } else {
            None
        }
    }
}

impl ScarlettDriver for DirectScarlettDriver {
    fn driver_name(&self) -> &'static str {
        "direct-scarlett-aob"
    }

    fn is_live_hooked(&self) -> bool {
        self.hooked
    }

    fn read_local_sample(&self, fallback: LocalPlayerSample) -> LocalPlayerSample {
        fallback
    }

    fn apply_tick_commands(&self, _commands: &[GameTickCommand]) {}
}

pub fn select_driver(selection: DriverSelection) -> Box<dyn ScarlettDriver> {
    match selection {
        DriverSelection::Fallback => Box::new(DiagnosticFallbackDriver),
        DriverSelection::Vise => VisePluginDriver::try_probe()
            .map(|d| Box::new(d) as Box<dyn ScarlettDriver>)
            .unwrap_or_else(|| Box::new(DiagnosticFallbackDriver)),
        DriverSelection::Direct => DirectScarlettDriver::try_probe()
            .map(|d| Box::new(d) as Box<dyn ScarlettDriver>)
            .unwrap_or_else(|| Box::new(DiagnosticFallbackDriver)),
        DriverSelection::Auto => {
            if let Some(v) = VisePluginDriver::try_probe() {
                Box::new(v)
            } else if let Some(d) = DirectScarlettDriver::try_probe() {
                Box::new(d)
            } else {
                Box::new(DiagnosticFallbackDriver)
            }
        }
    }
}
