pub mod context;
pub mod scarlett_1_0_2_1;

pub use context::{EntityHandle128, Gta6NativeCallCtx, NativeContext, NativeHandler, NativeInvoker, ScrVec3};
pub use scarlett_1_0_2_1::{
    DirectRvaNativeInvoker, NativeEntry, NativeId, SCARLETT_1_0_2_1_NATIVES,
};
