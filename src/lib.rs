//! Shared, synchronous workbench services used by the desktop and CLI.
//! Indexes live in memory. No resident daemon, database or network requests.
#![deny(unsafe_op_in_unsafe_fn)]

pub mod apps;
pub mod cli;
pub mod disk;
pub mod files;
pub mod job;
pub mod lanes;
#[cfg(unix)]
pub mod login_path;
pub mod preview;
pub mod search;
pub mod shell;
pub mod state;
pub mod terminal;
pub mod themes;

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
