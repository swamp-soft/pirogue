//! PTY backends that Pirogue owns, so a live session can move to a newer
//! Pirogue process during a restart without stopping its program.
#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub use self::windows::{Gone, Handles, Pty, Session, duplicate_into, is_provisional, provisional};

/// What a frozen session leaves behind for its next owner.
#[derive(Debug, Default)]
pub struct Frozen {
    /// Output read from the program but not yet parsed by the emulator.
    pub pending: Vec<u8>,
}

/// File name of a process's executable, for validation and messages only.
#[cfg(windows)]
pub(crate) fn image_name(process: ::windows::Win32::Foundation::HANDLE) -> Option<String> {
    use ::windows::{
        Win32::System::Threading::{PROCESS_NAME_WIN32, QueryFullProcessImageNameW},
        core::PWSTR,
    };
    let mut buf = [0u16; 1024];
    let mut n = buf.len() as u32;
    // SAFETY: the caller's handle is live for this call. The count is in
    // UTF-16 units of the stack buffer and is bounded before slicing.
    unsafe {
        QueryFullProcessImageNameW(process, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut n)
    }
    .ok()?;
    let path = String::from_utf16_lossy(buf.get(..n as usize)?);
    std::path::Path::new(&path)
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
}
