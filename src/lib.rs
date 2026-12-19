//! Shared, synchronous workbench services used by the desktop and CLI.
//! Indexes live in memory. No resident daemon, database or network requests.
#![deny(unsafe_op_in_unsafe_fn)]
// The browser demo leaves out whole features, so some shared helpers have no caller there.
#![cfg_attr(target_arch = "wasm32", allow(dead_code, unused_imports))]

pub mod apps;
pub mod cli;
pub mod clock;
pub mod disk;
pub mod files;
pub mod fs;
pub mod job;
pub mod lanes;
#[cfg(unix)]
pub mod login_path;
pub mod preview;
pub mod search;
#[cfg_attr(target_arch = "wasm32", path = "web/shell.rs")]
pub mod shell;
#[cfg_attr(target_arch = "wasm32", path = "web/state.rs")]
pub mod state;
pub mod terminal;
pub mod themes;
#[cfg(target_arch = "wasm32")]
pub mod web;

/// Restrict optional library resolution to system DLLs before initializing
/// graphics, shell integration, terminal services or a COM apartment.
pub fn initialize_process() -> std::io::Result<()> {
    #[cfg(windows)]
    {
        use windows::Win32::System::LibraryLoader::{
            LOAD_LIBRARY_SEARCH_SYSTEM32, SetDefaultDllDirectories,
        };
        // SAFETY: no pointers. Only narrows DLL lookup in this process.
        unsafe { SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_SYSTEM32) }
            .map_err(std::io::Error::other)?;
    }
    Ok(())
}
