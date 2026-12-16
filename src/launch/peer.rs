//! Authenticate the other end of the local socket in both directions. A
//! terminal ID, a path in a request, or knowing the pipe name is not proof.
use interprocess::local_socket::{Stream, prelude::*};
use std::{io, path::PathBuf};

fn denied() -> io::Error {
    io::ErrorKind::PermissionDenied.into()
}

#[cfg(unix)]
pub(super) fn scope() -> io::Result<String> {
    let display = |key| std::env::var(key).unwrap_or_default();
    Ok(format!(
        "{}:{}:{}",
        rustix::process::geteuid().as_raw(),
        display("DISPLAY"),
        display("WAYLAND_DISPLAY")
    ))
}

#[cfg(target_os = "linux")]
fn process_path(_socket: &Stream, pid: Option<i32>) -> io::Result<(u32, PathBuf)> {
    let pid = pid.filter(|&p| p > 0).ok_or_else(denied)?;
    Ok((pid as u32, std::fs::read_link(format!("/proc/{pid}/exe"))?))
}

#[cfg(target_os = "macos")]
fn process_path(socket: &Stream, _pid: Option<i32>) -> io::Result<(u32, PathBuf)> {
    use std::ffi::OsStr;
    use std::os::{
        fd::{AsFd, AsRawFd},
        unix::ffi::OsStrExt,
    };
    let fd = match socket {
        Stream::UdSocket(s) => s.as_fd().as_raw_fd(),
        #[allow(unreachable_patterns)]
        _ => return Err(denied()),
    };
    let mut pid: libc::pid_t = 0;
    let len = std::mem::size_of_val(&pid) as libc::socklen_t;
    let mut n = len;
    // SAFETY: the connected socket remains borrowed. LOCAL_PEERPID supplies
    // one pid_t. Both the output size and result are checked before use.
    if unsafe {
        libc::getsockopt(
            fd,
            libc::SOL_LOCAL,
            libc::LOCAL_PEERPID,
            (&raw mut pid).cast(),
            &mut n,
        )
    } != 0
        || n != len
        || pid <= 0
    {
        return Err(denied());
    }
    let mut path = [0; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
    // SAFETY: the length in bytes matches the live array. proc_pidpath
    // reports the byte length excluding the terminating NUL.
    let len = unsafe { libc::proc_pidpath(pid, path.as_mut_ptr().cast(), path.len() as u32) };
    if len <= 0 || len as usize >= path.len() {
        return Err(denied());
    }
    Ok((
        pid as u32,
        PathBuf::from(OsStr::from_bytes(&path[..len as usize])),
    ))
}

#[cfg(unix)]
pub(super) fn verify(socket: &Stream, expected: Option<u32>) -> io::Result<()> {
    let creds = socket.peer_creds()?;
    if creds.euid() != Some(rustix::process::geteuid().as_raw()) {
        return Err(denied());
    }
    let (pid, path) = process_path(socket, creds.pid())?;
    if expected.is_some_and(|p| p != pid)
        || path.canonicalize()? != std::env::current_exe()?.canonicalize()?
    {
        return Err(denied());
    }
    Ok(())
}

#[cfg(windows)]
pub(super) use win::{scope, verify};

#[cfg(windows)]
mod win {
    use super::*;
    use std::{ffi::OsString, os::windows::ffi::OsStringExt};
    use windows::{
        Win32::{
            Foundation::{CloseHandle, HANDLE},
            Security::{
                GetTokenInformation, TOKEN_ELEVATION, TOKEN_QUERY, TOKEN_STATISTICS,
                TokenElevation, TokenStatistics,
            },
            System::Threading::{
                GetCurrentProcess, OpenProcess, OpenProcessToken, PROCESS_NAME_WIN32,
                PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
            },
            UI::WindowsAndMessaging::AllowSetForegroundWindow,
        },
        core::PWSTR,
    };
    struct Owned(HANDLE);
    impl Drop for Owned {
        fn drop(&mut self) {
            // SAFETY: only successful OpenProcess and OpenProcessToken calls
            // can construct this wrapper. No pseudo-handle is stored.
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }

    fn logon(process: HANDLE) -> io::Result<(i32, u32, bool)> {
        let mut token = HANDLE::default();
        // SAFETY: process remains valid and the out slot receives one new handle.
        unsafe { OpenProcessToken(process, TOKEN_QUERY, &mut token) }.map_err(io::Error::other)?;
        let token = Owned(token);
        let mut stats = TOKEN_STATISTICS::default();
        let mut elevation = TOKEN_ELEVATION::default();
        let mut len = 0;
        let n = size_of::<TOKEN_STATISTICS>() as u32;
        // SAFETY: each class uses its precise aligned POD buffer and full byte
        // count. The token stays owned until both fixed-size queries finish.
        unsafe {
            GetTokenInformation(
                token.0,
                TokenStatistics,
                Some((&raw mut stats).cast()),
                n,
                &mut len,
            )
        }
        .map_err(io::Error::other)?;
        if len != n {
            return Err(denied());
        }
        let n = size_of::<TOKEN_ELEVATION>() as u32;
        // SAFETY: TOKEN_ELEVATION is the fixed output of TokenElevation.
        unsafe {
            GetTokenInformation(
                token.0,
                TokenElevation,
                Some((&raw mut elevation).cast()),
                n,
                &mut len,
            )
        }
        .map_err(io::Error::other)?;
        if len != n {
            return Err(denied());
        }
        Ok((
            stats.AuthenticationId.HighPart,
            stats.AuthenticationId.LowPart,
            elevation.TokenIsElevated != 0,
        ))
    }
    fn current() -> io::Result<(i32, u32, bool)> {
        // SAFETY: this process's pseudo-handle is borrowed only for the query.
        logon(unsafe { GetCurrentProcess() })
    }
    pub(crate) fn scope() -> io::Result<String> {
        Ok(format!("{:?}", current()?))
    }

    pub(crate) fn verify(socket: &Stream, expected: Option<u32>) -> io::Result<()> {
        let pid = socket
            .peer_creds()?
            .pid()
            .filter(|&pid| pid != 0)
            .ok_or_else(denied)?;
        if expected.is_some_and(|p| p != pid) {
            return Err(denied());
        }
        // SAFETY: the PID comes from the connected named pipe. Only limited
        // identity queries are requested. The returned handle is owned once.
        let process = Owned(
            unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }
                .map_err(io::Error::other)?,
        );
        if logon(process.0)? != current()? {
            return Err(denied());
        }
        let mut buf = vec![0u16; 32768];
        let mut n = buf.len() as u32;
        // SAFETY: the process handle is live. The count is in UTF-16 units,
        // and no slice is formed until the returned length is bounded.
        unsafe {
            QueryFullProcessImageNameW(
                process.0,
                PROCESS_NAME_WIN32,
                PWSTR(buf.as_mut_ptr()),
                &mut n,
            )
        }
        .map_err(io::Error::other)?;
        let name = OsString::from_wide(buf.get(..n as usize).ok_or_else(denied)?);
        if PathBuf::from(name).canonicalize()? != std::env::current_exe()?.canonicalize()? {
            return Err(denied());
        }
        if expected.is_some() {
            // SAFETY: grant focus only to the verified instance handling this launch.
            unsafe {
                let _ = AllowSetForegroundWindow(pid);
            }
        }
        Ok(())
    }
}
