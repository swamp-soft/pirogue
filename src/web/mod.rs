//! The browser demo's stand-ins for an operating system: files, programs and readings that are
//! all invented. Compiled only for WebAssembly, so nothing here reaches the desktop app.
pub mod fs;
pub(crate) mod project;

/// Where every tab and page starts.
pub const PROJECT: &str = "/home/demo/storefront";
pub const HOME: &str = "/home/demo";
/// Where the pretend programs live. Paths below it only name a program to the demo shell.
pub const BIN: &str = "/opt/pirogue";
