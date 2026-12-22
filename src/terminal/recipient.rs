//! Identify a session's programs on demand, never from a title, prompt
//! or escape sequence. This is a routing hint, not an identity credential.
//! Agent processes receive only the same key as a human would type.
use super::Profile;
use std::io;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Client {
    Shell(Profile),
    Claude,
    Codex,
    Agy,
    Monitor,
    Other,
}

impl Client {
    pub(super) fn shortcut(self) -> Option<(&'static str, &'static [u8])> {
        match self {
            Self::Claude if cfg!(windows) => Some(("Claude Code", b"\x1bv")),
            Self::Claude => Some(("Claude Code", b"\x16")),
            Self::Codex => Some(("Codex", b"\x16")),
            Self::Agy => Some(("agy", b"\x16")),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Recipient {
    pub client: Client,
    pid: u32,
}

struct Process {
    name: String,
    children: Vec<u32>,
}

fn classify(name: &str) -> Option<Client> {
    let name = name.to_ascii_lowercase();
    Some(match name.strip_suffix(".exe").unwrap_or(&name) {
        "claude" => Client::Claude,
        "codex" => Client::Codex,
        "agy" => Client::Agy,
        "hogwatch-tui" | "hogwatch" => Client::Monitor,
        "piro" | "powershell" | "pwsh" => Client::Shell(Profile::Piro),
        "cmd" | "bash" | "zsh" | "fish" | "sh" | "dash" => Client::Shell(Profile::System),
        "node" | "npm" | "npx" | "env" => Client::Other,
        _ => return None,
    })
}

fn identify(root: u32, mut lookup: impl FnMut(u32) -> Option<Process>) -> Recipient {
    let mut pid = root;
    let other = Recipient {
        client: Client::Other,
        pid: root,
    };
    // A native agent can have many tools and servers of its own. Stop there.
    // Follow only a single chain through known shells and package launchers.
    for _ in 0..12 {
        let Some(process) = lookup(pid) else {
            return other;
        };
        let Some(client) = classify(&process.name) else {
            return Recipient { pid, ..other };
        };
        if matches!(client, Client::Shell(_) | Client::Other) {
            match process.children.as_slice() {
                [child] if *child != pid => {
                    pid = *child;
                    continue;
                }
                [] => {}
                _ => return Recipient { pid, ..other },
            }
        }
        return Recipient { client, pid };
    }
    other
}

pub(super) fn current(root: Option<u32>) -> io::Result<Recipient> {
    let root = root.ok_or_else(|| io::Error::other("Cannot identify this terminal session"))?;
    Ok(identify(root, process_lookup()?))
}

/// A bounded hint for each tab's close dialog. Never use these labels to
/// decide whether it is safe to disconnect a session. A shell can be busy
/// even with no children, and a process can disappear during inspection.
pub fn session_programs(roots: &[Option<u32>]) -> io::Result<Vec<Option<String>>> {
    let lookup = process_lookup()?;
    Ok(roots
        .iter()
        .map(|root| describe((*root)?, &lookup))
        .collect())
}

/// Folders the tab's programs are working in, most specific first: the program
/// a key press would reach (an agent, or the shell itself), then the shell.
/// Only used to resolve relative paths that must already exist on disk.
pub fn working_dirs(root: Option<u32>) -> Vec<std::path::PathBuf> {
    let Some(root) = root else {
        return Vec::new();
    };
    let mut pids = Vec::new();
    if let Ok(lookup) = process_lookup() {
        pids.push(identify(root, &lookup).pid);
    }
    if !pids.contains(&root) {
        pids.push(root);
    }
    let mut dirs = Vec::new();
    for dir in pids.into_iter().filter_map(cwd_of) {
        if !dirs.contains(&dir) {
            dirs.push(dir);
        }
    }
    dirs
}

/// Read a process's current folder from its PEB (x64 layout, stable since Vista).
#[cfg(all(windows, target_pointer_width = "64"))]
fn cwd_of(pid: u32) -> Option<std::path::PathBuf> {
    use std::os::windows::ffi::OsStringExt;
    use windows::Wdk::System::Threading::{NtQueryInformationProcess, ProcessBasicInformation};
    use windows::Win32::{
        Foundation::CloseHandle,
        System::{
            Diagnostics::Debug::ReadProcessMemory,
            Threading::{OpenProcess, PROCESS_QUERY_INFORMATION, PROCESS_VM_READ},
        },
    };
    // PROCESS_BASIC_INFORMATION: ExitStatus (padded), PebBaseAddress, then four more words.
    let mut basic = [0usize; 6];
    // SAFETY: the handle is used only inside this block and closed once. Every
    // read targets a caller-owned buffer of exactly the length passed, and a
    // failed or short read ends the lookup. Offsets follow the documented x64
    // PEB (ProcessParameters at 0x20) and RTL_USER_PROCESS_PARAMETERS
    // (CurrentDirectory.DosPath UNICODE_STRING at 0x38: length, then buffer at 0x40).
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_INFORMATION | PROCESS_VM_READ, false, pid).ok()?;
        let read = |address: usize, buffer: &mut [u8]| {
            let mut done = 0;
            ReadProcessMemory(
                handle,
                address as *const _,
                buffer.as_mut_ptr().cast(),
                buffer.len(),
                Some(&mut done),
            )
            .is_ok()
                && done == buffer.len()
        };
        let path = (|| {
            let status = NtQueryInformationProcess(
                handle,
                ProcessBasicInformation,
                basic.as_mut_ptr().cast(),
                size_of_val(&basic) as u32,
                std::ptr::null_mut(),
            );
            if status.0 < 0 || basic[1] == 0 {
                return None;
            }
            let mut word = [0u8; 8];
            // The PEB is the program's own memory, so its pointers are untrusted numbers.
            read(basic[1].checked_add(0x20)?, &mut word).then_some(())?;
            let params = usize::from_ne_bytes(word);
            let mut text = [0u8; 16];
            (params != 0 && read(params.checked_add(0x38)?, &mut text)).then_some(())?;
            let len = usize::from(u16::from_ne_bytes([text[0], text[1]]));
            let buffer = usize::from_ne_bytes(text[8..16].try_into().ok()?);
            if len == 0 || len % 2 != 0 || buffer == 0 {
                return None;
            }
            let mut raw = vec![0u8; len];
            read(buffer, &mut raw).then_some(())?;
            let wide: Vec<u16> = raw
                .as_chunks::<2>()
                .0
                .iter()
                .map(|c| u16::from_ne_bytes(*c))
                .collect();
            let path = std::path::PathBuf::from(std::ffi::OsString::from_wide(&wide));
            // A share as the working folder would send every hover to the network.
            (path.is_absolute() && super::links::local(&path)).then_some(path)
        })();
        let _ = CloseHandle(handle);
        path
    }
}

#[cfg(target_os = "linux")]
fn cwd_of(pid: u32) -> Option<std::path::PathBuf> {
    std::fs::read_link(format!("/proc/{pid}/cwd")).ok()
}

#[cfg(target_arch = "wasm32")]
fn cwd_of(pid: u32) -> Option<std::path::PathBuf> {
    crate::shell::processes(|all| all.get(&pid).map(|p| p.dir.clone()))
}

/// The demo's sessions, under invented process numbers.
#[cfg(target_arch = "wasm32")]
fn process_lookup() -> io::Result<impl Fn(u32) -> Option<Process>> {
    Ok(|pid: u32| {
        crate::shell::processes(|all| {
            all.get(&pid).map(|p| Process {
                name: p.name.clone(),
                children: p.children.clone(),
            })
        })
    })
}

/// macOS and 32-bit Windows fall back to the tab's own folder.
#[cfg(not(any(
    all(windows, target_pointer_width = "64"),
    target_os = "linux",
    target_arch = "wasm32"
)))]
fn cwd_of(_pid: u32) -> Option<std::path::PathBuf> {
    None
}

fn describe(root: u32, lookup: impl Fn(u32) -> Option<Process>) -> Option<String> {
    let target = identify(root, &lookup);
    let process = lookup(target.pid)?;
    let label = |name: &str, pid| {
        let name: String = crate::files::clean(name).chars().take(48).collect();
        format!("{name}  ·  PID {pid}")
    };
    if target.client == Client::Other
        && process.children.len() > 1
        && classify(&process.name).is_some()
    {
        // A pipeline or a shell with background jobs has no single target.
        // Show at most two child names. Never inspect their arguments.
        let mut names = process
            .children
            .iter()
            .take(2)
            .map(|&pid| {
                lookup(pid).map_or_else(|| format!("PID {pid}"), |child| label(&child.name, pid))
            })
            .collect::<Vec<_>>();
        if process.children.len() > 2 {
            names.push("…".into());
        }
        return Some(names.join("    /    "));
    }
    Some(label(&process.name, target.pid))
}

/// What Windows says about when a process started.
#[cfg(any(windows, test))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Start {
    /// In 100 ns units since 1601, by the system clock.
    At(u64),
    /// No process has this ID any more.
    Gone,
    /// The process exists but will not say, as when it belongs to another user.
    Unknown,
}

/// The children of `parent` among those Toolhelp lists for it. Toolhelp keeps
/// the parent ID each process had at launch, and Windows reuses IDs, so a
/// program left over from an earlier holder of the ID, such as the compiler
/// helper vctip.exe, would otherwise look like a child of a new shell. A real
/// child starts no earlier than its parent.
///
/// Leave out only a process that has ended or that started before `parent`.
/// One that cannot be placed stays, so a paste or the close dialog never
/// mistakes a shell that is running something for an idle one.
///
/// Start times come from the system clock. If it is set back while a shell
/// runs, programs the shell starts before the clock catches up are left out.
#[cfg(any(windows, test))]
fn started_after(parent: u32, listed: &[u32], started: impl Fn(u32) -> Start) -> Vec<u32> {
    if listed.is_empty() {
        return Vec::new();
    }
    let born = started(parent);
    listed
        .iter()
        .copied()
        .filter(|&pid| {
            pid != parent
                && match (born, started(pid)) {
                    (_, Start::Gone) => false,
                    (Start::At(born), Start::At(t)) => t >= born,
                    _ => true,
                }
        })
        .collect()
}

#[cfg(windows)]
fn started(pid: u32) -> Start {
    use windows::Win32::{
        Foundation::{CloseHandle, ERROR_INVALID_PARAMETER, FILETIME},
        System::Threading::{GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION},
    };
    let mut times = [FILETIME::default(); 4];
    // SAFETY: the handle is used only inside this block and closed once. The
    // four FILETIME values are writable locals that outlive the call.
    unsafe {
        let handle = match OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) {
            Ok(handle) => handle,
            // How OpenProcess reports an ID that no process has.
            Err(e) if e.code() == ERROR_INVALID_PARAMETER.to_hresult() => return Start::Gone,
            Err(_) => return Start::Unknown,
        };
        let [created, exited, kernel, user] = &mut times;
        let read = GetProcessTimes(handle, created, exited, kernel, user);
        let _ = CloseHandle(handle);
        if read.is_err() {
            return Start::Unknown;
        }
    }
    Start::At(u64::from(times[0].dwHighDateTime) << 32 | u64::from(times[0].dwLowDateTime))
}

#[cfg(windows)]
fn process_lookup() -> io::Result<impl Fn(u32) -> Option<Process>> {
    use std::{cell::RefCell, collections::HashMap};
    use windows::Win32::{
        Foundation::{CloseHandle, ERROR_NO_MORE_FILES},
        System::Diagnostics::ToolHelp::*,
    };
    let mut entries = HashMap::new();
    let mut children: HashMap<u32, Vec<u32>> = HashMap::new();
    // SAFETY: This thread owns the read-only snapshot. The initialized
    // PROCESSENTRY32W is writable for its declared size during each call.
    // Copy only bounded executable names and parent IDs, then close once.
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0).map_err(io::Error::other)?;
        let mut row = PROCESSENTRY32W {
            dwSize: size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        let mut result = Process32FirstW(snap, &mut row);
        while result.is_ok() {
            let len = row
                .szExeFile
                .iter()
                .position(|c| *c == 0)
                .unwrap_or(row.szExeFile.len());
            let name = String::from_utf16_lossy(&row.szExeFile[..len]);
            if !name.eq_ignore_ascii_case("conhost.exe")
                && !name.eq_ignore_ascii_case("OpenConsole.exe")
            {
                entries.insert(row.th32ProcessID, name);
                children
                    .entry(row.th32ParentProcessID)
                    .or_default()
                    .push(row.th32ProcessID);
            }
            result = Process32NextW(snap, &mut row);
        }
        let _ = CloseHandle(snap);
        if let Err(e) = result
            && e.code() != ERROR_NO_MORE_FILES.to_hresult()
        {
            return Err(io::Error::other(e));
        }
    }
    // Read each start once, so that repeated lookups in one snapshot agree.
    let starts = RefCell::new(HashMap::new());
    let started = move |pid| {
        *starts
            .borrow_mut()
            .entry(pid)
            .or_insert_with(|| started(pid))
    };
    Ok(move |pid| {
        let listed = children.get(&pid).map_or(&[][..], Vec::as_slice);
        Some(Process {
            name: entries.get(&pid)?.clone(),
            children: started_after(pid, listed, &started),
        })
    })
}

#[cfg(target_os = "linux")]
fn process_lookup() -> io::Result<impl Fn(u32) -> Option<Process>> {
    use std::io::Read;
    Ok(|pid: u32| {
        let name = std::fs::read_to_string(format!("/proc/{pid}/comm")).ok()?;
        let mut ids = String::new();
        std::fs::File::open(format!("/proc/{pid}/task/{pid}/children"))
            .ok()?
            .take(128)
            .read_to_string(&mut ids)
            .ok()?;
        Some(Process {
            name: name.strip_suffix('\n')?.to_owned(),
            children: ids
                .split_whitespace()
                .take(3)
                .map(str::parse)
                .collect::<Result<_, _>>()
                .ok()?,
        })
    })
}

#[cfg(target_os = "macos")]
fn process_lookup() -> io::Result<impl Fn(u32) -> Option<Process>> {
    Ok(|pid: u32| {
        let pid = i32::try_from(pid).ok().filter(|p| *p > 0)?;
        let mut bytes = [0u8; 1024];
        let mut ids = [0i32; 256];
        // SAFETY: both live buffers have space for the byte lengths supplied.
        // Children are zero initialized and names are consumed only within
        // the returned range. No pointer escapes either libproc call.
        let (n, rc) = unsafe {
            (
                libc::proc_name(pid, bytes.as_mut_ptr().cast(), bytes.len() as u32),
                libc::proc_listchildpids(
                    pid,
                    ids.as_mut_ptr().cast(),
                    std::mem::size_of_val(&ids) as i32,
                ),
            )
        };
        if n <= 0 || n as usize >= bytes.len() || rc < 0 {
            return None;
        }
        let name = std::str::from_utf8(&bytes[..n as usize])
            .ok()?
            .trim_end_matches('\0')
            .to_owned();
        let children = ids
            .into_iter()
            .filter(|id| *id > 0)
            .map(|n| n as u32)
            .collect();
        Some(Process { name, children })
    })
}

#[cfg(test)]
mod pty_tests;

#[cfg(test)]
mod tests {
    use super::*;

    fn chain(names: &[&str]) -> Client {
        identify(1, |pid| {
            Some(Process {
                name: names.get(pid as usize - 1)?.to_string(),
                children: if pid as usize == names.len() {
                    vec![]
                } else {
                    vec![pid + 1]
                },
            })
        })
        .client
    }

    #[test]
    fn target_is_tab_local_and_stops_before_agent_tools() {
        assert_eq!(chain(&["piro.exe"]), Client::Shell(Profile::Piro));
        assert_eq!(chain(&["bash"]), Client::Shell(Profile::System));
        assert_eq!(
            chain(&["piro.exe", "CMD.EXE", "node.exe", "codex.exe", "rg.exe"]),
            Client::Codex
        );
        assert_eq!(chain(&["piro", "claude", "node"]), Client::Claude);
        assert_eq!(chain(&["agy.exe", "cmd.exe", "claude.exe"]), Client::Agy);
        assert_eq!(chain(&["piro.exe", "hogwatch-tui.exe"]), Client::Monitor);
        assert_eq!(chain(&["bash", "vim"]), Client::Other);
        assert_eq!(chain(&["fake-codex.exe"]), Client::Other);
        assert_eq!(chain(&["node"]), Client::Other);
        let many = identify(1, |_| {
            Some(Process {
                name: "bash".into(),
                children: vec![2, 3],
            })
        });
        assert_eq!(many.client, Client::Other);
    }

    #[test]
    fn close_labels_show_children_without_trusting_their_text() {
        let lookup = |pid| {
            let (name, children) = match pid {
                1 => ("piro.exe", vec![2]),
                2 => ("pwsh.exe", vec![3]),
                3 => ("worker.exe", vec![7, 8]),
                4 => ("bash", vec![3, 5, 6]),
                5 => ("\u{202e}bad\nname", vec![]),
                _ => return None,
            };
            Some(Process {
                name: name.into(),
                children,
            })
        };
        assert_eq!(describe(1, lookup).unwrap(), "worker.exe  ·  PID 3");
        let jobs = describe(4, lookup).unwrap();
        assert!(jobs.contains("worker.exe") && jobs.contains("PID 5") && jobs.ends_with('…'));
        assert!(!jobs.chars().any(crate::files::unsafe_char));
        assert!(describe(99, lookup).is_none());
    }

    #[test]
    fn paste_keys_are_single_shortcuts_without_enter() {
        assert_eq!(Client::Codex.shortcut().unwrap().1, b"\x16");
        assert_eq!(Client::Agy.shortcut().unwrap().1, b"\x16");
        #[cfg(windows)]
        assert_eq!(Client::Claude.shortcut().unwrap().1, b"\x1bv");
        #[cfg(unix)]
        assert_eq!(Client::Claude.shortcut().unwrap().1, b"\x16");
        assert!(Client::Monitor.shortcut().is_none());
        assert!(Client::Other.shortcut().is_none());
    }

    #[test]
    fn a_process_started_before_its_listed_parent_is_not_its_child() {
        // Process 10 started at 100. Process 12 started at 50, so it was the
        // child of an earlier process 10. Process 13 has ended. Nobody can say
        // when process 15 started.
        let started = |pid| match pid {
            10 => Start::At(100),
            11 => Start::At(150),
            12 => Start::At(50),
            14 => Start::At(100),
            15 => Start::Unknown,
            _ => Start::Gone,
        };
        assert_eq!(
            started_after(10, &[11, 12, 13, 14, 15, 10], started),
            [11, 14, 15]
        );
        assert!(started_after(10, &[], |_| panic!("nothing to check")).is_empty());
        // Without the parent's own start, only an ended process is ruled out.
        for parent in [15, 99] {
            assert_eq!(started_after(parent, &[11, 12, 13], started), [11, 12]);
        }
        // A shell whose only real child is an agent still reaches the agent
        // when a leftover process carries the shell's ID as its parent.
        let lookup = |pid| {
            let (name, listed): (&str, &[u32]) = match pid {
                10 => ("pwsh.exe", &[12, 11]),
                11 => ("codex.exe", &[]),
                12 => ("vctip.exe", &[]),
                _ => return None,
            };
            Some(Process {
                name: name.into(),
                children: started_after(pid, listed, started),
            })
        };
        assert_eq!(identify(10, lookup).client, Client::Codex);
        assert_eq!(describe(10, lookup).unwrap(), "codex.exe  ·  PID 11");
        // A program that will not say when it started still keeps a paste
        // from being taken for one into an idle shell.
        let lookup = |pid| {
            let (name, listed): (&str, &[u32]) = match pid {
                10 => ("pwsh.exe", &[15]),
                15 => ("installer.exe", &[]),
                _ => return None,
            };
            Some(Process {
                name: name.into(),
                children: started_after(pid, listed, started),
            })
        };
        assert_eq!(identify(10, lookup).client, Client::Other);
        assert_eq!(describe(10, lookup).unwrap(), "installer.exe  ·  PID 15");
    }

    #[cfg(windows)]
    #[test]
    fn a_real_child_is_listed_under_this_process() {
        use std::os::windows::process::CommandExt;
        use std::process::{Command, Stdio};
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let system = std::env::var_os("SystemRoot").unwrap();
        // cmd reads commands from the pipe, so it runs until the pipe closes.
        let mut child = Command::new(std::path::Path::new(&system).join(r"System32\cmd.exe"))
            .args(["/d", "/q"])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()
            .unwrap();
        let me = std::process::id();
        let found = process_lookup().unwrap()(me).unwrap();
        let own = started(me);
        let theirs = started(child.id());
        drop(child.stdin.take());
        child.wait().unwrap();
        assert!(found.children.contains(&child.id()), "{:?}", found.children);
        let (Start::At(own), Start::At(theirs)) = (own, theirs) else {
            panic!("{own:?} {theirs:?}");
        };
        assert!(theirs >= own);
        assert_eq!(started(u32::MAX - 3), Start::Gone);
        // The System process always exists, though only some accounts may open it.
        assert_ne!(started(4), Start::Gone);
    }
}
