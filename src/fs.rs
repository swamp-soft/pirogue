//! Every file the workbench reads goes through here. The desktop uses the standard library
//! unchanged. The browser demo has no disk and reads its invented project from memory instead.
#[cfg(target_arch = "wasm32")]
pub use crate::web::fs::*;
#[cfg(not(target_arch = "wasm32"))]
pub use std::fs::*;
