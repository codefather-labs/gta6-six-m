use crate::natives::scarlett_1_0_2_1::NativeId;
use rp_protocol::Vec3;
use std::ffi::c_void;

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

/// RAGE 9 `scrNativeHandler` calling convention.
pub type NativeHandler = unsafe extern "C" fn(*mut NativeContext);

/// 16-byte-aligned RAGE `scrNativeCallContext` ABI structure.
/// Holds inline argument and return slot buffers so calls never allocate on the script tick.
#[repr(C, align(16))]
pub struct NativeContext {
    pub ret_ptr: *mut u64,
    pub arg_count: u32,
    pub _pad0: u32,
    pub arg_ptr: *mut u64,
    pub data_count: i32,
    pub _pad1: u32,
    pub vector_refs: [*mut c_void; 4],
    pub vector_scratch: [f32; 16],
    pub args: [u64; 32],
    pub returns: [u64; 8],
}

impl NativeContext {
    pub fn new() -> Self {
        Self {
            ret_ptr: std::ptr::null_mut(),
            arg_count: 0,
            _pad0: 0,
            arg_ptr: std::ptr::null_mut(),
            data_count: 0,
            _pad1: 0,
            vector_refs: [std::ptr::null_mut(); 4],
            vector_scratch: [0.0; 16],
            args: [0; 32],
            returns: [0; 8],
        }
    }

    /// Binds `ret_ptr` and `arg_ptr` to this struct's inline buffers.
    /// Must be called after the `NativeContext` is at its final stack address before invoking.
    pub fn bind_self(&mut self) {
        self.ret_ptr = self.returns.as_mut_ptr();
        self.arg_ptr = self.args.as_mut_ptr();
    }

    pub fn reset(&mut self) {
        self.arg_count = 0;
        self.data_count = 0;
        self.returns.fill(0);
        self.bind_self();
    }

    pub fn push_u64(&mut self, v: u64) {
        let idx = self.arg_count as usize;
        if idx < self.args.len() {
            self.args[idx] = v;
            self.arg_count += 1;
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

/// Abstract native invoker so `DirectScarlettDriver` can be tested 100% headlessly
/// with a `MockNativeInvoker` and bound to real RAGE 9 RVAs inside live VODKA.
pub trait NativeInvoker: Send + Sync {
    fn invoke(&self, id: NativeId, ctx: &mut NativeContext) -> bool;
}
