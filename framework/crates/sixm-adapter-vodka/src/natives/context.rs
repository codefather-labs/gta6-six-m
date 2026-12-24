use crate::natives::scarlett_1_0_2_1::NativeId;
use sixm_protocol::Vec3;

/// RAGE 9 script vector layout: each f32 component occupies an 8-byte stack slot.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct ScrVec3 {
    pub x: f32,
    pub _pad0: u32,
    pub y: f32,
    pub _pad1: u32,
    pub z: f32,
    pub _pad2: u32,
}

impl From<Vec3> for ScrVec3 {
    fn from(v: Vec3) -> Self {
        Self {
            x: v.x,
            _pad0: 0,
            y: v.y,
            _pad1: 0,
            z: v.z,
            _pad2: 0,
        }
    }
}

impl From<ScrVec3> for Vec3 {
    fn from(v: ScrVec3) -> Self {
        Self {
            x: v.x,
            y: v.y,
            z: v.z,
        }
    }
}

/// Exact GTA VI (RAGE 9, build 1.0.2.1) `Gta6NativeCallCtx` ABI (24 bytes):
/// `args` pointer FIRST, `result` pointer SECOND, `arg_count` THIRD, `reserved` FOURTH.
#[repr(C)]
pub struct Gta6NativeCallCtx {
    pub args: *mut u64,
    pub result: *mut u64,
    pub arg_count: i32,
    pub reserved: i32,
}

/// Exact GTA VI RAGE 9 `scrNativeHandler` calling convention.
pub type NativeHandler = unsafe extern "C" fn(*mut Gta6NativeCallCtx);

/// 16-byte-aligned wrapper owning inline argument & return buffers for `Gta6NativeCallCtx`.
/// Zero heap allocations on the hot `script_tick` path.
#[repr(C, align(16))]
pub struct NativeContext {
    pub raw: Gta6NativeCallCtx,
    pub args: [u64; 32],
    pub returns: [u64; 8],
}

impl NativeContext {
    pub fn new() -> Self {
        Self {
            raw: Gta6NativeCallCtx {
                args: std::ptr::null_mut(),
                result: std::ptr::null_mut(),
                arg_count: 0,
                reserved: 0,
            },
            args: [0; 32],
            returns: [0; 8],
        }
    }

    /// Binds `raw.args` and `raw.result` to this struct's inline buffers at its current stack address.
    pub fn bind_self(&mut self) {
        self.raw.args = self.args.as_mut_ptr();
        self.raw.result = self.returns.as_mut_ptr();
    }

    pub fn reset(&mut self) {
        self.raw.arg_count = 0;
        self.raw.reserved = 0;
        self.returns.fill(0);
        self.bind_self();
    }

    pub fn push_u64(&mut self, v: u64) {
        let idx = self.raw.arg_count as usize;
        if idx < self.args.len() {
            self.args[idx] = v;
            self.raw.arg_count += 1;
        }
    }

    pub fn push_i32(&mut self, v: i32) {
        self.push_u64((v as u32) as u64);
    }

    pub fn push_u32(&mut self, v: u32) {
        self.push_u64(v as u64);
    }

    pub fn push_f32(&mut self, v: f32) {
        self.push_u64(v.to_bits() as u64);
    }

    pub fn push_bool(&mut self, v: bool) {
        self.push_u64(if v { 1 } else { 0 });
    }

    pub fn push_ptr<T>(&mut self, ptr: *const T) {
        self.push_u64(ptr as usize as u64);
    }

    pub fn arg_u64(&self, idx: usize) -> u64 {
        self.args.get(idx).copied().unwrap_or(0)
    }

    pub fn arg_f32(&self, idx: usize) -> f32 {
        f32::from_bits(self.arg_u64(idx) as u32)
    }

    pub fn set_return_u64(&mut self, v: u64) {
        self.returns[0] = v;
    }

    pub fn set_return_i32(&mut self, v: i32) {
        self.returns[0] = (v as u32) as u64;
    }

    pub fn set_return_f32(&mut self, v: f32) {
        self.returns[0] = v.to_bits() as u64;
    }

    pub fn set_return_ptr<T>(&mut self, ptr: *const T) {
        self.returns[0] = ptr as usize as u64;
    }

    pub fn set_return_vec3(&mut self, v: Vec3) {
        let sv = ScrVec3::from(v);
        unsafe {
            std::ptr::write(self.returns.as_mut_ptr() as *mut ScrVec3, sv);
        }
    }

    pub fn result_u64(&self) -> u64 {
        self.returns[0]
    }

    pub fn result_i32(&self) -> i32 {
        self.returns[0] as u32 as i32
    }

    pub fn result_f32(&self) -> f32 {
        f32::from_bits(self.returns[0] as u32)
    }

    pub fn result_bool(&self) -> bool {
        (self.returns[0] & 0xFF) != 0
    }

    pub fn result_ptr<T>(&self) -> *const T {
        self.returns[0] as usize as *const T
    }

    pub fn result_vec3(&self) -> Vec3 {
        let sv = unsafe { std::ptr::read(self.returns.as_ptr() as *const ScrVec3) };
        Vec3::from(sv)
    }
}

impl Default for NativeContext {
    fn default() -> Self {
        Self::new()
    }
}

/// Abstract native invoker so `DirectScarlettDriver` is 100% testable headlessly
/// with `MockNativeInvoker` and invokes real RAGE 9 RVAs on `script_tick` inside VODKA.
pub trait NativeInvoker: Send + Sync {
    fn invoke(&self, id: NativeId, ctx: &mut NativeContext) -> bool;
}
