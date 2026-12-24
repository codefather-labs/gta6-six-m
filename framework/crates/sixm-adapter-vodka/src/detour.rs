use std::ffi::c_void;

/// Encodes an x86-64 14-byte absolute indirect jump `FF 25 00 00 00 00 <abs64>`
/// padded with `0x90` (NOP) up to `patch_len` bytes.
pub fn encode_abs_jmp_patch(dest_addr: usize, patch_len: usize) -> Result<Vec<u8>, String> {
    if patch_len < 14 {
        return Err(format!("patch_len must be >= 14, got {patch_len}"));
    }
    let mut patch = Vec::with_capacity(patch_len);
    patch.extend_from_slice(&[0xFF, 0x25, 0x00, 0x00, 0x00, 0x00]);
    patch.extend_from_slice(&(dest_addr as u64).to_le_bytes());
    while patch.len() < patch_len {
        patch.push(0x90);
    }
    Ok(patch)
}

#[cfg(windows)]
extern "system" {
    fn VirtualAlloc(
        lp_address: *mut c_void,
        dw_size: usize,
        fl_allocation_type: u32,
        fl_protect: u32,
    ) -> *mut c_void;
    fn VirtualFree(lp_address: *mut c_void, dw_size: usize, dw_free_type: u32) -> i32;
    fn VirtualProtect(
        lp_address: *mut c_void,
        dw_size: usize,
        fl_new_protect: u32,
        lpfl_old_protect: *mut u32,
    ) -> i32;
    fn GetCurrentProcess() -> *mut c_void;
    fn FlushInstructionCache(
        h_process: *mut c_void,
        lp_base_address: *const c_void,
        dw_size: usize,
    ) -> i32;
}

/// Self-contained x86-64 trampoline detour (zero external C++ detour libraries).
/// Copies `patch_len` original prologue bytes into an RWX trampoline followed by an absolute
/// jump back to `target + patch_len`, and restores the original prologue cleanly on `Drop`.
pub struct X64TrampolineDetour {
    target: *mut u8,
    trampoline: *mut u8,
    original_bytes: Vec<u8>,
    active: bool,
}

unsafe impl Send for X64TrampolineDetour {}
unsafe impl Sync for X64TrampolineDetour {}

impl X64TrampolineDetour {
    #[cfg(windows)]
    pub unsafe fn install(
        target: *mut u8,
        hook: *const u8,
        patch_len: usize,
        expected_prologue: Option<&[u8]>,
    ) -> Result<Self, String> {
        const MEM_COMMIT_RESERVE: u32 = 0x3000;
        const PAGE_EXECUTE_READWRITE: u32 = 0x40;

        if target.is_null() || hook.is_null() {
            return Err("target and hook pointers must be non-null".into());
        }
        if patch_len < 14 {
            return Err(format!("patch_len must be >= 14, got {patch_len}"));
        }

        let live_prologue = std::slice::from_raw_parts(target, patch_len);
        if let Some(expected) = expected_prologue {
            if expected.len() != patch_len || live_prologue != expected {
                return Err("target prologue bytes do not match expected signature".into());
            }
        }
        let original_bytes = live_prologue.to_vec();

        // 1. Allocate RWX trampoline: [original patch_len bytes][14-byte abs jmp to target + patch_len]
        let tramp_size = patch_len + 14;
        let tramp = VirtualAlloc(
            std::ptr::null_mut(),
            tramp_size,
            MEM_COMMIT_RESERVE,
            PAGE_EXECUTE_READWRITE,
        ) as *mut u8;
        if tramp.is_null() {
            return Err("VirtualAlloc failed for trampoline".into());
        }

        std::ptr::copy_nonoverlapping(original_bytes.as_ptr(), tramp, patch_len);
        let return_addr = (target as usize) + patch_len;
        let back_jmp = encode_abs_jmp_patch(return_addr, 14)?;
        std::ptr::copy_nonoverlapping(back_jmp.as_ptr(), tramp.add(patch_len), 14);
        FlushInstructionCache(GetCurrentProcess(), tramp as *const c_void, tramp_size);

        // 2. Patch target with 14-byte abs jmp to `hook` + NOP padding
        let patch = encode_abs_jmp_patch(hook as usize, patch_len)?;
        let mut old_protect: u32 = 0;
        if VirtualProtect(
            target as *mut c_void,
            patch_len,
            PAGE_EXECUTE_READWRITE,
            &mut old_protect,
        ) == 0
        {
            VirtualFree(tramp as *mut c_void, 0, 0x8000);
            return Err("VirtualProtect failed on target".into());
        }
        std::ptr::copy_nonoverlapping(patch.as_ptr(), target, patch_len);
        let mut _ignored: u32 = 0;
        VirtualProtect(target as *mut c_void, patch_len, old_protect, &mut _ignored);
        FlushInstructionCache(GetCurrentProcess(), target as *const c_void, patch_len);

        Ok(Self {
            target,
            trampoline: tramp,
            original_bytes,
            active: true,
        })
    }

    pub fn trampoline_ptr(&self) -> *const u8 {
        self.trampoline as *const u8
    }

    pub fn is_active(&self) -> bool {
        self.active
    }

    #[cfg(windows)]
    pub unsafe fn uninstall(&mut self) {
        if !self.active {
            return;
        }
        const PAGE_EXECUTE_READWRITE: u32 = 0x40;
        let len = self.original_bytes.len();
        let mut old_protect: u32 = 0;
        if VirtualProtect(
            self.target as *mut c_void,
            len,
            PAGE_EXECUTE_READWRITE,
            &mut old_protect,
        ) != 0
        {
            std::ptr::copy_nonoverlapping(self.original_bytes.as_ptr(), self.target, len);
            let mut _ignored: u32 = 0;
            VirtualProtect(self.target as *mut c_void, len, old_protect, &mut _ignored);
            FlushInstructionCache(GetCurrentProcess(), self.target as *const c_void, len);
        }
        if !self.trampoline.is_null() {
            VirtualFree(self.trampoline as *mut c_void, 0, 0x8000);
            self.trampoline = std::ptr::null_mut();
        }
        self.active = false;
    }
}

impl Drop for X64TrampolineDetour {
    fn drop(&mut self) {
        #[cfg(windows)]
        unsafe {
            self.uninstall();
        }
    }
}
