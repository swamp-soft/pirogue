//! Identify a session's programs on demand, never from a title, prompt
//! or escape sequence. This is a routing hint, not an identity credential.
//! Agent processes receive only the same key as a human would type.
use super::input::Shell;
use std::io;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Client {
    Shell(Shell),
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

/// Executable identity of a process instance, distinguishing both PID reuse
/// (different creation timestamp / unique ID) and in-place `exec` replacement
/// (different binary or kernel exec generation).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum ExeId {
    #[cfg(any(target_os = "linux", test))]
    Inode {
        dev: u64,
        ino: u64,
        path: Option<std::path::PathBuf>,
    },
    #[cfg(any(target_os = "macos", test))]
    MacOs {
        uuid: [u8; 16],
        idversion: i32,
        path: std::path::PathBuf,
    },
    #[cfg(any(windows, target_arch = "wasm32", test))]
    Path(std::path::PathBuf),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Identity {
    /// Process creation timestamp (Windows 100 ns FILETIME, Linux `/proc/<pid>/stat`
    /// field 22 `starttime`, macOS `proc_bsdinfo` `(pbi_start_tvsec, pbi_start_tvusec)`).
    start: Option<(u64, u64)>,
    /// Executable image identity (`None` when the OS could not verify the binary).
    exe: Option<ExeId>,
    /// Short executable name (`szExeFile` / `comm` / `proc_name`).
    name: String,
}

impl Identity {
    fn unknown() -> Self {
        Self {
            start: None,
            exe: None,
            name: String::new(),
        }
    }

    #[cfg(test)]
    pub(super) fn stub(name: &str) -> Self {
        Self {
            start: Some((1, 0)),
            exe: Some(ExeId::Path(std::path::PathBuf::from(name))),
            name: name.into(),
        }
    }

    fn matches(&self, other: &Self) -> bool {
        self.start.is_some()
            && self.exe.is_some()
            && self.start == other.start
            && self.exe == other.exe
            && self.name == other.name
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Recipient {
    pub(super) client: Client,
    pub(super) pid: u32,
    pub(super) resolved: bool,
    pub(super) identity: Identity,
}

impl Recipient {
    pub fn current(root: Option<u32>) -> io::Result<Self> {
        current(root)
    }

    /// Whether `other` is the same uniquely resolved process instance and executable.
    pub(super) fn same_instance(&self, other: &Self) -> bool {
        self.resolved
            && other.resolved
            && self.client == other.client
            && self.pid == other.pid
            && self.identity.matches(&other.identity)
    }

    /// Whether the session's active foreground program is uniquely resolved and
    /// is still the same process instance and executable as when this recipient
    /// was identified.
    pub fn matches_current(&self, root: Option<u32>) -> bool {
        self.resolved && current(root).is_ok_and(|now| self.same_instance(&now))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Tty {
    /// Controlling terminal device number (`tty_nr`, field 7 of Linux `/proc/<pid>/stat`).
    nr: i32,
    /// Process group ID (`pgrp`, field 5).
    pgrp: i32,
    /// Foreground process group of the controlling terminal (`tpgid`, field 8).
    tpgid: i32,
}

impl Tty {
    fn owns_foreground(self, root_nr: i32, root_tpgid: i32) -> bool {
        self.nr == root_nr && self.tpgid == root_tpgid && self.pgrp == root_tpgid
    }
}

struct Process {
    name: String,
    children: Vec<u32>,
    /// Whether the OS child listing hit its scan budget before reading every child.
    children_truncated: bool,
    /// Controlling terminal and process-group ownership (`Some` on Linux `/proc`).
    tty: Option<Tty>,
    /// Process creation timestamp used to reject PID reuse.
    start: Option<(u64, u64)>,
    /// Verified executable identity used to reject in-place `exec` replacement.
    exe: Option<ExeId>,
}

impl Process {
    fn identity(&self) -> Identity {
        Identity {
            start: self.start,
            exe: self.exe.clone(),
            name: self.name.clone(),
        }
    }
}

fn classify(name: &str) -> Option<Client> {
    let name = name.to_ascii_lowercase();
    Some(match name.strip_suffix(".exe").unwrap_or(&name) {
        "claude" => Client::Claude,
        "codex" => Client::Codex,
        "agy" => Client::Agy,
        "hogwatch-tui" | "hogwatch" => Client::Monitor,
        "piro" => Client::Shell(Shell::Piro),
        "powershell" | "pwsh" => Client::Shell(Shell::PowerShell),
        "cmd" => Client::Shell(Shell::Cmd),
        "bash" | "zsh" | "sh" | "dash" => Client::Shell(Shell::Posix),
        "fish" => Client::Shell(Shell::Fish),
        "node" | "npm" | "npx" | "env" => Client::Other,
        _ => return None,
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MonitorScan {
    Found(u32),
    Clear,
    Incomplete,
}

/// Bounded BFS for a Hogwatch monitor below `roots` on this tab's terminal so
/// an unrecognized wrapper or multi-child tree cannot hide a monitor tab.
/// Inspects every retained direct child before descending into grandchildren.
fn find_monitor(
    roots: &[u32],
    parent: u32,
    root_tty: Option<(i32, i32)>,
    lookup: &mut impl FnMut(u32) -> Option<Process>,
) -> MonitorScan {
    use std::collections::{HashSet, VecDeque};
    const VISIT_LIMIT: usize = 128;
    const DEPTH_LIMIT: usize = 12;
    let mut queue = VecDeque::new();
    let mut seen = HashSet::from([parent]);
    let mut incomplete = false;
    for &child in roots {
        if seen.insert(child) {
            queue.push_back((child, 0usize));
        }
    }
    let mut visited = 0usize;
    while let Some((pid, depth)) = queue.pop_front() {
        if visited >= VISIT_LIMIT {
            incomplete = true;
            break;
        }
        visited += 1;
        let Some(process) = lookup(pid) else {
            incomplete = true;
            continue;
        };
        if let (Some((root_nr, _)), Some(tty)) = (root_tty, process.tty)
            && tty.nr != 0
            && tty.nr != root_nr
        {
            // A descendant attached to a different PTY does not read this tab.
            continue;
        }
        if classify(&process.name) == Some(Client::Monitor) {
            return MonitorScan::Found(pid);
        }
        if let Some((root_nr, root_tpgid)) = root_tty {
            match process.tty {
                None => incomplete = true,
                // Same controlling TTY reported a different foreground pgrp mid-scan.
                // Keep scanning for a Monitor veto, then report Incomplete so the
                // caller fails closed rather than trusting an earlier snapshot.
                Some(tty) if tty.nr == root_nr && tty.tpgid != root_tpgid => {
                    incomplete = true;
                }
                _ => {}
            }
        }
        if process.children_truncated {
            incomplete = true;
        }
        if depth + 1 >= DEPTH_LIMIT {
            if !process.children.is_empty() {
                incomplete = true;
            }
            continue;
        }
        for &child in &process.children {
            if seen.insert(child) {
                queue.push_back((child, depth + 1));
            }
        }
    }
    if incomplete {
        MonitorScan::Incomplete
    } else {
        MonitorScan::Clear
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FgScan {
    Active,
    None,
    Incomplete,
}

/// Bounded BFS testing whether `root_child` or a same-TTY descendant belongs to
/// this tab's foreground process group `(root_tty_nr, root_tpgid)`.
/// Allows Linux to follow nested interactive shells (such as `piro -> bash -> codex`)
/// while retaining monitor vetoes, ambiguity checks, and positive TTY ownership.
fn subtree_has_foreground(
    root_child: u32,
    parent: u32,
    root_tty_nr: i32,
    root_tpgid: i32,
    lookup: &mut impl FnMut(u32) -> Option<Process>,
) -> FgScan {
    use std::collections::{HashSet, VecDeque};
    const VISIT_LIMIT: usize = 128;
    const DEPTH_LIMIT: usize = 12;
    let mut queue = VecDeque::from([(root_child, 0usize)]);
    let mut seen = HashSet::from([parent, root_child]);
    let mut incomplete = false;
    let mut visited = 0usize;
    while let Some((pid, depth)) = queue.pop_front() {
        if visited >= VISIT_LIMIT {
            incomplete = true;
            break;
        }
        visited += 1;
        let Some(process) = lookup(pid) else {
            incomplete = true;
            continue;
        };
        let Some(tty) = process.tty else {
            incomplete = true;
            continue;
        };
        if tty.nr != 0 && tty.nr != root_tty_nr {
            // A descendant attached to a different PTY does not read this tab.
            continue;
        }
        if tty.nr == root_tty_nr && tty.tpgid != root_tpgid {
            // The foreground process group on this tab's TTY changed mid-scan.
            return FgScan::Incomplete;
        }
        if tty.owns_foreground(root_tty_nr, root_tpgid) {
            return FgScan::Active;
        }
        if process.children_truncated {
            incomplete = true;
        }
        if depth + 1 >= DEPTH_LIMIT {
            if !process.children.is_empty() {
                incomplete = true;
            }
            continue;
        }
        for &child in &process.children {
            if seen.insert(child) {
                queue.push_back((child, depth + 1));
            }
        }
    }
    if incomplete {
        FgScan::Incomplete
    } else {
        FgScan::None
    }
}

fn identify(root: u32, lookup: impl FnMut(u32) -> Option<Process>) -> Recipient {
    identify_with(root, false, lookup)
}

fn identify_with(
    root: u32,
    require_tty: bool,
    mut lookup: impl FnMut(u32) -> Option<Process>,
) -> Recipient {
    let mut pid = root;
    let mut verified = true;
    let mut root_tty: Option<(i32, i32)> = None;
    let unresolved = |pid| Recipient {
        client: Client::Other,
        pid,
        resolved: false,
        identity: Identity::unknown(),
    };
    let monitor_hit = |pid| Recipient {
        client: Client::Monitor,
        pid,
        resolved: true,
        identity: Identity::unknown(),
    };
    // A native agent can have many tools and servers of its own. Stop there.
    // Follow only a single chain through known shells and package launchers.
    for step in 0..12 {
        let Some(process) = lookup(pid) else {
            return unresolved(pid);
        };
        if step == 0 {
            if let Some(tty) = process.tty
                && tty.nr != 0
                && tty.tpgid > 0
            {
                root_tty = Some((tty.nr, tty.tpgid));
            } else if require_tty {
                // On Linux, require positive controlling-TTY foreground evidence;
                // still classify a Hogwatch root or scan visible children before failing closed.
                if classify(&process.name) == Some(Client::Monitor) {
                    return Recipient {
                        client: Client::Monitor,
                        pid,
                        resolved: true,
                        identity: process.identity(),
                    };
                }
                if let MonitorScan::Found(monitor) =
                    find_monitor(&process.children, pid, None, &mut lookup)
                {
                    return monitor_hit(monitor);
                }
                return unresolved(pid);
            }
        }
        let Some(client) = classify(&process.name) else {
            if !process.children.is_empty() || process.children_truncated {
                // An unrecognized wrapper with descendants could host Hogwatch
                // or another interactive program; fail closed.
                if let MonitorScan::Found(monitor) =
                    find_monitor(&process.children, pid, root_tty, &mut lookup)
                {
                    return monitor_hit(monitor);
                }
                return unresolved(pid);
            }
            let fg_ok = root_tty.is_none_or(|(nr, tpgid)| {
                process.tty.is_some_and(|t| t.owns_foreground(nr, tpgid))
            });
            return Recipient {
                client: Client::Other,
                pid,
                resolved: verified && fg_ok,
                identity: process.identity(),
            };
        };
        if matches!(client, Client::Shell(_) | Client::Other) {
            let children: Vec<u32> = process
                .children
                .iter()
                .copied()
                .filter(|&c| c != pid)
                .collect();
            if !children.is_empty() || process.children_truncated {
                // When kernel controlling-TTY ownership is available (Linux),
                // check same-TTY foreground children before returning the shell
                // so synchronous children sharing the shell's pgrp (such as
                // commands launched by Piro) are followed instead of masked.
                if let Some((nr, tpgid)) = root_tty {
                    let scan = find_monitor(&children, pid, Some((nr, tpgid)), &mut lookup);
                    if let MonitorScan::Found(monitor) = scan {
                        return monitor_hit(monitor);
                    }
                    if process.children_truncated || scan != MonitorScan::Clear {
                        return unresolved(pid);
                    }
                    let mut fg_children = Vec::new();
                    let mut fg_incomplete = false;
                    for &c in &children {
                        match subtree_has_foreground(c, pid, nr, tpgid, &mut lookup) {
                            FgScan::Active => fg_children.push(c),
                            FgScan::None => {}
                            FgScan::Incomplete => fg_incomplete = true,
                        }
                    }
                    if fg_incomplete {
                        return unresolved(pid);
                    }
                    let mut parent_stable = |expected_child: Option<u32>, expected_fg: bool| {
                        lookup(pid).filter(|fresh| {
                            fresh.identity() == process.identity()
                                && fresh.tty == process.tty
                                && !fresh.children_truncated
                                && expected_child.is_none_or(|c| fresh.children.contains(&c))
                                && fresh
                                    .children
                                    .iter()
                                    .all(|&c| c == pid || children.contains(&c))
                                && (!expected_fg
                                    || fresh.tty.is_some_and(|t| t.owns_foreground(nr, tpgid)))
                        })
                    };
                    if fg_children.len() == 1 {
                        if parent_stable(Some(fg_children[0]), false).is_none() {
                            return unresolved(pid);
                        }
                        pid = fg_children[0];
                        verified = true;
                        continue;
                    }
                    if fg_children.len() > 1 {
                        return unresolved(pid);
                    }
                    let shell_owns_fg = process.tty.is_some_and(|t| t.owns_foreground(nr, tpgid));
                    if shell_owns_fg && let Some(fresh) = parent_stable(None, true) {
                        return Recipient {
                            client,
                            pid,
                            resolved: true,
                            identity: fresh.identity(),
                        };
                    }
                    return unresolved(pid);
                }
                if process.children_truncated {
                    if let MonitorScan::Found(monitor) =
                        find_monitor(&children, pid, None, &mut lookup)
                    {
                        return monitor_hit(monitor);
                    }
                    return unresolved(pid);
                }
                match children.as_slice() {
                    [child] => {
                        // Piro has no background job syntax, so its sole child is
                        // always foreground. Other shells without kernel foreground
                        // proof (Windows/macOS) mark the walk unverified unless it
                        // reaches an explicit agent or monitor.
                        if client != Client::Shell(Shell::Piro) {
                            verified = false;
                        }
                        pid = *child;
                        continue;
                    }
                    _ => {
                        if let MonitorScan::Found(monitor) =
                            find_monitor(&children, pid, None, &mut lookup)
                        {
                            return monitor_hit(monitor);
                        }
                        return unresolved(pid);
                    }
                }
            }
        }
        // When kernel TTY ownership is active, require the resolved leaf to
        // actually belong to this tab's foreground process group. A positively
        // identified monitor always reports Monitor so paste guards stay active.
        if client == Client::Monitor {
            return Recipient {
                client,
                pid,
                resolved: true,
                identity: process.identity(),
            };
        }
        // A recognized agent can spawn ordinary tools (rg, git, node, MCP
        // servers), so stop descending here, but still apply the bounded
        // monitor veto so an agent cannot conceal a Hogwatch descendant.
        if matches!(client, Client::Agy | Client::Claude | Client::Codex)
            && (!process.children.is_empty() || process.children_truncated)
        {
            let scan = find_monitor(&process.children, pid, root_tty, &mut lookup);
            if let MonitorScan::Found(monitor) = scan {
                return monitor_hit(monitor);
            }
            if process.children_truncated || scan != MonitorScan::Clear {
                return unresolved(pid);
            }
            if let Some((nr, tpgid)) = root_tty {
                // Revalidate the agent's identity, controlling-TTY foreground
                // ownership, and scanned child set after descending so a
                // mid-scan foreground handoff or newly spawned child fails closed.
                let Some(fresh) = lookup(pid).filter(|fresh| {
                    fresh.identity() == process.identity()
                        && fresh.tty == process.tty
                        && !fresh.children_truncated
                        && fresh.tty.is_some_and(|t| t.owns_foreground(nr, tpgid))
                        && fresh
                            .children
                            .iter()
                            .all(|&c| c == pid || process.children.contains(&c))
                }) else {
                    return unresolved(pid);
                };
                return Recipient {
                    client,
                    pid,
                    resolved: true,
                    identity: fresh.identity(),
                };
            }
        }
        let fg_ok = root_tty
            .is_none_or(|(nr, tpgid)| process.tty.is_some_and(|t| t.owns_foreground(nr, tpgid)));
        let resolved =
            fg_ok && (matches!(client, Client::Agy | Client::Claude | Client::Codex) || verified);
        return Recipient {
            client,
            pid,
            resolved,
            identity: process.identity(),
        };
    }
    unresolved(root)
}

pub fn current(root: Option<u32>) -> io::Result<Recipient> {
    let root = root.ok_or_else(|| io::Error::other("Cannot identify this terminal session"))?;
    Ok(identify_with(
        root,
        cfg!(target_os = "linux"),
        process_lookup()?,
    ))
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
                children_truncated: false,
                tty: None,
                start: Some((u64::from(pid), 0)),
                exe: Some(ExeId::Path(std::path::PathBuf::from(&p.name))),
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
fn process_meta(pid: u32) -> (Start, Option<std::path::PathBuf>) {
    use std::os::windows::ffi::OsStringExt;
    use windows::{
        Win32::{
            Foundation::{
                CloseHandle, ERROR_INSUFFICIENT_BUFFER, ERROR_INVALID_PARAMETER, FILETIME,
            },
            System::Threading::{
                GetProcessTimes, OpenProcess, PROCESS_NAME_WIN32,
                PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
            },
        },
        core::PWSTR,
    };
    let mut times = [FILETIME::default(); 4];
    // SAFETY: the handle is opened and closed once inside this block. Every
    // output buffer (`times`, `buf`) is owned, writable, and outlives its call.
    unsafe {
        let handle = match OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) {
            Ok(handle) => handle,
            // How OpenProcess reports an ID that no process has.
            Err(e) if e.code() == ERROR_INVALID_PARAMETER.to_hresult() => {
                return (Start::Gone, None);
            }
            Err(_) => return (Start::Unknown, None),
        };
        let [created, exited, kernel, user] = &mut times;
        let start = if GetProcessTimes(handle, created, exited, kernel, user).is_ok() {
            Start::At(u64::from(times[0].dwHighDateTime) << 32 | u64::from(times[0].dwLowDateTime))
        } else {
            Start::Unknown
        };
        let mut buf = vec![0u16; 1024];
        let mut exe = None;
        for _ in 0..2 {
            let mut n = buf.len() as u32;
            match QueryFullProcessImageNameW(
                handle,
                PROCESS_NAME_WIN32,
                PWSTR(buf.as_mut_ptr()),
                &mut n,
            ) {
                Ok(()) => {
                    if let Some(slice) = buf.get(..n as usize)
                        && !slice.is_empty()
                    {
                        exe = Some(std::path::PathBuf::from(std::ffi::OsString::from_wide(
                            slice,
                        )));
                    }
                    break;
                }
                Err(e)
                    if e.code() == ERROR_INSUFFICIENT_BUFFER.to_hresult() && buf.len() < 32_768 =>
                {
                    buf.resize(32_768, 0);
                }
                Err(_) => break,
            }
        }
        let _ = CloseHandle(handle);
        (start, exe)
    }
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
    // Read each process's creation time and image path once per snapshot so repeated lookups agree.
    let meta_cache: RefCell<HashMap<u32, (Start, Option<std::path::PathBuf>)>> =
        RefCell::new(HashMap::new());
    let meta = move |pid| {
        meta_cache
            .borrow_mut()
            .entry(pid)
            .or_insert_with(|| process_meta(pid))
            .clone()
    };
    Ok(move |pid| {
        let name = entries.get(&pid)?.clone();
        let listed = children.get(&pid).map_or(&[][..], Vec::as_slice);
        let (start, exe) = meta(pid);
        let start = match start {
            Start::At(t) => Some((t, 0)),
            Start::Gone | Start::Unknown => None,
        };
        Some(Process {
            name,
            children: started_after(pid, listed, |p| meta(p).0),
            children_truncated: false,
            tty: None,
            start,
            exe: exe.map(ExeId::Path),
        })
    })
}

/// Parse controlling terminal (`tty_nr`, field 7), process group (`pgrp`,
/// field 5), foreground group (`tpgid`, field 8) and process creation time
/// (`starttime`, field 22) from Linux `/proc/<pid>/stat`, handling spaces and
/// parentheses in the process name.
#[cfg(any(target_os = "linux", test))]
fn proc_stat(stat: &str) -> Option<(Tty, u64)> {
    let rest = stat.rsplit_once(')')?.1;
    let mut fields = rest.split_ascii_whitespace();
    let pgrp = fields.nth(2)?.parse().ok()?;
    let nr = fields.nth(1)?.parse().ok()?;
    let tpgid = fields.next()?.parse().ok()?;
    let starttime = fields.nth(13)?.parse().ok()?;
    Some((Tty { nr, pgrp, tpgid }, starttime))
}

#[cfg(any(target_os = "linux", test))]
const LINUX_CHILDREN_LIMIT: usize = 64;
#[cfg(any(target_os = "linux", test))]
const LINUX_CHILDREN_BYTES: usize = 1024;
#[cfg(any(target_os = "linux", test))]
const LINUX_TASKS_LIMIT: usize = 64;

#[cfg(any(target_os = "linux", test))]
fn parse_linux_children(raw: &str) -> Option<(Vec<u32>, bool)> {
    let byte_truncated = raw.len() > LINUX_CHILDREN_BYTES;
    let slice = if byte_truncated {
        let end = raw.floor_char_boundary(LINUX_CHILDREN_BYTES);
        // Drop a trailing partial PID token at the byte cutoff.
        match raw[..end].rfind(char::is_whitespace) {
            Some(cut) => &raw[..cut],
            None => "",
        }
    } else {
        raw
    };
    let mut children = Vec::new();
    let mut count_truncated = false;
    for token in slice.split_whitespace() {
        if children.len() >= LINUX_CHILDREN_LIMIT {
            count_truncated = true;
            break;
        }
        children.push(token.parse().ok()?);
    }
    Some((children, byte_truncated || count_truncated))
}

#[cfg(any(target_os = "linux", test))]
fn merge_linux_children<'a>(tasks: impl IntoIterator<Item = Option<&'a str>>) -> (Vec<u32>, bool) {
    let mut children = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let mut truncated = false;
    let mut count = 0usize;
    for task in tasks {
        if count >= LINUX_TASKS_LIMIT {
            truncated = true;
            break;
        }
        count += 1;
        let Some(raw) = task else {
            truncated = true;
            continue;
        };
        let Some((ids, part_truncated)) = parse_linux_children(raw) else {
            truncated = true;
            continue;
        };
        if part_truncated {
            truncated = true;
        }
        for id in ids {
            if seen.insert(id) {
                if children.len() >= LINUX_CHILDREN_LIMIT {
                    truncated = true;
                    break;
                }
                children.push(id);
            }
        }
    }
    if count == 0 {
        truncated = true;
    }
    (children, truncated)
}

#[cfg(target_os = "linux")]
fn read_linux_task_children(path: &std::path::Path) -> Option<String> {
    use std::io::Read;
    let mut ids = String::new();
    std::fs::File::open(path)
        .ok()?
        .take((LINUX_CHILDREN_BYTES + 1) as u64)
        .read_to_string(&mut ids)
        .ok()?;
    Some(ids)
}

#[cfg(target_os = "linux")]
fn read_linux_children(pid: u32) -> Option<(Vec<u32>, bool)> {
    let task_dir = std::path::PathBuf::from(format!("/proc/{pid}/task"));
    let entries = std::fs::read_dir(&task_dir).ok()?;
    let mut raw_tasks: Vec<Option<String>> = Vec::new();
    let leader_name = std::ffi::OsString::from(pid.to_string());
    let mut extra_truncated = false;
    // Inspect the thread-group leader first when readable so a busy worker
    // pool cannot crowd it out of the task budget.
    let leader_path = task_dir.join(&leader_name).join("children");
    let mut saw_leader = false;
    if let Some(raw) = read_linux_task_children(&leader_path) {
        raw_tasks.push(Some(raw));
        saw_leader = true;
    }
    for entry in entries {
        let Ok(entry) = entry else {
            if raw_tasks.len() < LINUX_TASKS_LIMIT {
                raw_tasks.push(None);
            } else {
                extra_truncated = true;
                break;
            }
            continue;
        };
        let name = entry.file_name();
        if saw_leader && name == leader_name {
            continue;
        }
        if raw_tasks.len() >= LINUX_TASKS_LIMIT {
            extra_truncated = true;
            break;
        }
        raw_tasks.push(read_linux_task_children(&entry.path().join("children")));
    }
    let (children, mut truncated) = merge_linux_children(raw_tasks.iter().map(Option::as_deref));
    truncated |= extra_truncated;
    Some((children, truncated))
}

#[cfg(target_os = "linux")]
fn process_lookup() -> io::Result<impl Fn(u32) -> Option<Process>> {
    use std::os::unix::fs::MetadataExt;
    Ok(|pid: u32| {
        let name = std::fs::read_to_string(format!("/proc/{pid}/comm")).ok()?;
        let stat = std::fs::read_to_string(format!("/proc/{pid}/stat"))
            .ok()
            .and_then(|s| proc_stat(&s));
        let (tty, start) = match stat {
            Some((tty, starttime)) => (Some(tty), Some((starttime, 0))),
            None => (None, None),
        };
        let exe_link = format!("/proc/{pid}/exe");
        let exe = std::fs::metadata(&exe_link).ok().map(|meta| ExeId::Inode {
            dev: meta.dev(),
            ino: meta.ino(),
            path: std::fs::read_link(&exe_link).ok(),
        });
        let (children, children_truncated) = read_linux_children(pid)?;
        Some(Process {
            name: name.strip_suffix('\n')?.to_owned(),
            children,
            children_truncated,
            tty,
            start,
            exe,
        })
    })
}

#[cfg(any(target_os = "macos", test))]
fn parse_macos_childpids(rc: i32, errno: i32, ids: &[i32]) -> Option<(Vec<u32>, bool)> {
    if rc < 0 || (rc == 0 && errno != 0) {
        return None;
    }
    let count = usize::try_from(rc).ok()?;
    let truncated = count >= ids.len();
    let usable = count.min(ids.len());
    let children = ids[..usable]
        .iter()
        .copied()
        .filter(|id| *id > 0)
        .map(|id| id as u32)
        .collect();
    Some((children, truncated))
}

/// XNU `struct proc_uniqidentifierinfo` returned by `proc_pidinfo(..., PROC_PIDUNIQIDENTIFIERINFO)`.
/// `p_uniqueid` never repeats across PID reuse, `p_idversion` increments on every `fork`
/// and `execve` (even for same-path re-exec), and `p_uuid` identifies the Mach-O image.
#[cfg(target_os = "macos")]
const PROC_PIDUNIQIDENTIFIERINFO: libc::c_int = 17;

#[cfg(target_os = "macos")]
#[repr(C)]
struct ProcUniqIdentifierInfo {
    p_uuid: [u8; 16],
    p_uniqueid: u64,
    p_puniqueid: u64,
    p_idversion: i32,
    p_reserve2: u32,
    p_reserve3: u64,
    p_reserve4: u64,
}

#[cfg(target_os = "macos")]
const _: () = assert!(size_of::<ProcUniqIdentifierInfo>() == 56);

#[cfg(target_os = "macos")]
fn process_lookup() -> io::Result<impl Fn(u32) -> Option<Process>> {
    use std::os::unix::ffi::OsStrExt;
    Ok(|pid: u32| {
        let pid = i32::try_from(pid).ok().filter(|p| *p > 0)?;
        let mut bytes = [0u8; 1024];
        let mut ids = [0i32; 256];
        let mut path_buf = vec![0u8; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
        let uniq_size = size_of::<ProcUniqIdentifierInfo>() as i32;
        // SAFETY: all buffers (`bytes`, `ids`, `path_buf`, `uniq`) are live and
        // writable for the byte lengths supplied, `libc::__error()` returns this
        // thread's writable errno slot, and no pointer escapes any libproc call.
        // Names, paths, and child PIDs are read only within returned lengths.
        let (n, rc, err, uniq_rc, uniq, path_n) = unsafe {
            let n = libc::proc_name(pid, bytes.as_mut_ptr().cast(), bytes.len() as u32);
            let errno = libc::__error();
            *errno = 0;
            let rc =
                libc::proc_listchildpids(pid, ids.as_mut_ptr().cast(), size_of_val(&ids) as i32);
            let err = *errno;
            let mut uniq: ProcUniqIdentifierInfo = std::mem::zeroed();
            let uniq_rc = libc::proc_pidinfo(
                pid,
                PROC_PIDUNIQIDENTIFIERINFO,
                0,
                (&raw mut uniq).cast(),
                uniq_size,
            );
            let path_n =
                libc::proc_pidpath(pid, path_buf.as_mut_ptr().cast(), path_buf.len() as u32);
            (n, rc, err, uniq_rc, uniq, path_n)
        };
        if n <= 0 || n as usize >= bytes.len() {
            return None;
        }
        let (children, children_truncated) = parse_macos_childpids(rc, err, &ids)?;
        let name = std::str::from_utf8(&bytes[..n as usize])
            .ok()?
            .trim_end_matches('\0')
            .to_owned();
        let uniq = (uniq_rc == uniq_size).then_some(uniq);
        let start = uniq
            .as_ref()
            .map(|u| (u.p_uniqueid, u64::from(u.p_idversion as u32)));
        let exe = uniq.and_then(|u| {
            (path_n > 0 && (path_n as usize) < path_buf.len()).then(|| {
                let slice = &path_buf[..path_n as usize];
                let end = slice.iter().position(|b| *b == 0).unwrap_or(slice.len());
                ExeId::MacOs {
                    uuid: u.p_uuid,
                    idversion: u.p_idversion,
                    path: std::path::PathBuf::from(std::ffi::OsStr::from_bytes(&slice[..end])),
                }
            })
        });
        Some(Process {
            name,
            children,
            children_truncated,
            tty: None,
            start,
            exe,
        })
    })
}

#[cfg(test)]
mod pty_tests;

#[cfg(test)]
mod tests {
    use super::*;

    fn proc(name: &str, children: Vec<u32>) -> Process {
        Process {
            name: name.into(),
            children,
            children_truncated: false,
            tty: None,
            start: Some((100, 0)),
            exe: Some(ExeId::Path(std::path::PathBuf::from(name))),
        }
    }

    fn linux_proc(name: &str, children: Vec<u32>, tty: Tty, truncated: bool) -> Process {
        Process {
            name: name.into(),
            children,
            children_truncated: truncated,
            tty: Some(tty),
            start: Some((100, 0)),
            exe: Some(ExeId::Inode {
                dev: 1,
                ino: 1000,
                path: Some(std::path::PathBuf::from(format!("/usr/bin/{name}"))),
            }),
        }
    }

    fn chain(names: &[&str]) -> Client {
        identify(1, |pid| {
            Some(proc(
                names.get(pid as usize - 1)?,
                if pid as usize == names.len() {
                    vec![]
                } else {
                    vec![pid + 1]
                },
            ))
        })
        .client
    }

    #[test]
    fn target_is_tab_local_and_stops_before_agent_tools() {
        assert_eq!(chain(&["piro.exe"]), Client::Shell(Shell::Piro));
        assert_eq!(chain(&["pwsh.exe"]), Client::Shell(Shell::PowerShell));
        assert_eq!(chain(&["powershell.exe"]), Client::Shell(Shell::PowerShell));
        assert_eq!(chain(&["cmd.exe"]), Client::Shell(Shell::Cmd));
        assert_eq!(chain(&["bash"]), Client::Shell(Shell::Posix));
        assert_eq!(chain(&["bash.exe"]), Client::Shell(Shell::Posix));
        assert_eq!(chain(&["fish"]), Client::Shell(Shell::Fish));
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
        let many = identify(1, |pid| match pid {
            1 => Some(proc("bash", vec![2, 3])),
            2 => Some(proc("sleep", vec![])),
            3 => Some(proc("vim", vec![])),
            _ => None,
        });
        assert_eq!(many.client, Client::Other);
        assert!(!many.resolved);

        // Changing the child set under the same root stays unresolved or catches Hogwatch.
        let with_hogwatch = identify(1, |pid| match pid {
            1 => Some(proc("bash", vec![2, 4])),
            2 => Some(proc("sleep", vec![])),
            4 => Some(proc("hogwatch-tui.exe", vec![])),
            _ => None,
        });
        assert_eq!(with_hogwatch.client, Client::Monitor);
        assert!(with_hogwatch.resolved);

        // An unrecognized wrapper with children fails closed, and still catches Hogwatch below it.
        let wrapper = identify(1, |pid| match pid {
            1 => Some(proc("piro.exe", vec![2])),
            2 => Some(proc("python.exe", vec![3])),
            3 => Some(proc("helper.exe", vec![])),
            _ => None,
        });
        assert!(!wrapper.resolved);
        let wrapped_hogwatch = identify(1, |pid| match pid {
            1 => Some(proc("piro.exe", vec![2])),
            2 => Some(proc("python.exe", vec![3])),
            3 => Some(proc("hogwatch-tui.exe", vec![])),
            _ => None,
        });
        assert_eq!(wrapped_hogwatch.client, Client::Monitor);
        assert!(wrapped_hogwatch.resolved);

        // Without kernel foreground info, a sole child of a job-control shell is unverified
        // unless it reaches an explicit agent; Piro has no background jobs so its sole leaf resolves.
        let unverified_bg = identify(1, |pid| match pid {
            1 => Some(proc("bash", vec![2])),
            2 => Some(proc("sleep", vec![])),
            _ => None,
        });
        assert!(!unverified_bg.resolved);
        let bash_agent = identify(1, |pid| match pid {
            1 => Some(proc("bash", vec![2])),
            2 => Some(proc("agy.exe", vec![3, 4])),
            3 => Some(proc("rg.exe", vec![])),
            4 => Some(proc("node.exe", vec![])),
            _ => None,
        });
        assert_eq!(bash_agent.client, Client::Agy);
        assert!(bash_agent.resolved);

        // An agent cannot conceal a Hogwatch descendant on Windows/macOS, while
        // ordinary agent tools stay allowed and truncated/unreadable agent subtrees fail closed.
        let codex_hogwatch = identify(1, |pid| match pid {
            1 => Some(proc("pwsh.exe", vec![2])),
            2 => Some(proc("codex.exe", vec![3])),
            3 => Some(proc("hogwatch-tui.exe", vec![])),
            _ => None,
        });
        assert_eq!(codex_hogwatch.client, Client::Monitor);
        assert!(codex_hogwatch.resolved);
        let nested_agent_hogwatch = identify(1, |pid| match pid {
            1 => Some(proc("pwsh.exe", vec![2])),
            2 => Some(proc("codex.exe", vec![3, 4])),
            3 => Some(proc("rg.exe", vec![])),
            4 => Some(proc("cmd.exe", vec![5])),
            5 => Some(proc("hogwatch-tui.exe", vec![])),
            _ => None,
        });
        assert_eq!(nested_agent_hogwatch.client, Client::Monitor);
        assert!(nested_agent_hogwatch.resolved);
        let agent_missing_child = identify(1, |pid| match pid {
            1 => Some(proc("pwsh.exe", vec![2])),
            2 => Some(proc("codex.exe", vec![3])),
            _ => None,
        });
        assert!(!agent_missing_child.resolved);
        let agent_truncated = identify(1, |pid| match pid {
            1 => Some(proc("pwsh.exe", vec![2])),
            2 => Some(Process {
                children_truncated: true,
                ..proc("codex.exe", vec![3])
            }),
            3 => Some(proc("rg.exe", vec![])),
            _ => None,
        });
        assert!(!agent_truncated.resolved);
        let root_agent_linux_same_tty = identify_with(1, true, |pid| match pid {
            1 => Some(linux_proc(
                "codex",
                vec![2],
                Tty {
                    nr: 34816,
                    pgrp: 1,
                    tpgid: 1,
                },
                false,
            )),
            2 => Some(linux_proc(
                "hogwatch-tui",
                vec![],
                Tty {
                    nr: 34816,
                    pgrp: 1,
                    tpgid: 1,
                },
                false,
            )),
            _ => None,
        });
        assert_eq!(root_agent_linux_same_tty.client, Client::Monitor);
        let root_agent_linux_other_tty = identify_with(1, true, |pid| match pid {
            1 => Some(linux_proc(
                "codex",
                vec![2],
                Tty {
                    nr: 34816,
                    pgrp: 1,
                    tpgid: 1,
                },
                false,
            )),
            2 => Some(linux_proc(
                "hogwatch-tui",
                vec![],
                Tty {
                    nr: 34817,
                    pgrp: 2,
                    tpgid: 2,
                },
                false,
            )),
            _ => None,
        });
        assert_eq!(root_agent_linux_other_tty.client, Client::Codex);
        assert!(root_agent_linux_other_tty.resolved);

        // Linux agent mid-scan handoffs: conflicting same-TTY tpgid observed on a
        // child during `find_monitor` must fail closed (while still preserving a
        // sibling Monitor veto), and post-scan revalidation must reject a handoff
        // or newly spawned child that appeared after the scan completed.
        let agent_child_tpgid_conflict = identify_with(1, true, |pid| match pid {
            1 => Some(linux_proc(
                "codex",
                vec![2],
                Tty {
                    nr: 34816,
                    pgrp: 100,
                    tpgid: 100,
                },
                false,
            )),
            2 => Some(linux_proc(
                "rg",
                vec![],
                Tty {
                    nr: 34816,
                    pgrp: 200,
                    tpgid: 200,
                },
                false,
            )),
            _ => None,
        });
        assert!(!agent_child_tpgid_conflict.resolved);

        let agent_conflict_with_sibling_monitor = identify_with(1, true, |pid| match pid {
            1 => Some(linux_proc(
                "codex",
                vec![2, 3],
                Tty {
                    nr: 34816,
                    pgrp: 100,
                    tpgid: 100,
                },
                false,
            )),
            2 => Some(linux_proc(
                "rg",
                vec![],
                Tty {
                    nr: 34816,
                    pgrp: 200,
                    tpgid: 200,
                },
                false,
            )),
            3 => Some(linux_proc(
                "hogwatch-tui",
                vec![],
                Tty {
                    nr: 34816,
                    pgrp: 200,
                    tpgid: 200,
                },
                false,
            )),
            _ => None,
        });
        assert_eq!(agent_conflict_with_sibling_monitor.client, Client::Monitor);

        let mut agent_reads = 0usize;
        let agent_handoff_before_revalidation = identify_with(1, true, |pid| match pid {
            1 => {
                agent_reads += 1;
                let tpgid = if agent_reads == 1 { 100 } else { 200 };
                Some(linux_proc(
                    "codex",
                    vec![2],
                    Tty {
                        nr: 34816,
                        pgrp: 100,
                        tpgid,
                    },
                    false,
                ))
            }
            2 => Some(linux_proc(
                "rg",
                vec![],
                Tty {
                    nr: 34816,
                    pgrp: 100,
                    tpgid: 100,
                },
                false,
            )),
            _ => None,
        });
        assert!(!agent_handoff_before_revalidation.resolved);

        let mut child_reads = 0usize;
        let agent_new_child_before_revalidation = identify_with(1, true, |pid| match pid {
            1 => {
                child_reads += 1;
                let children = if child_reads == 1 {
                    vec![2]
                } else {
                    vec![2, 3]
                };
                Some(linux_proc(
                    "codex",
                    children,
                    Tty {
                        nr: 34816,
                        pgrp: 100,
                        tpgid: 100,
                    },
                    false,
                ))
            }
            2 => Some(linux_proc(
                "rg",
                vec![],
                Tty {
                    nr: 34816,
                    pgrp: 100,
                    tpgid: 100,
                },
                false,
            )),
            _ => None,
        });
        assert!(!agent_new_child_before_revalidation.resolved);
        let piro_leaf = identify(1, |pid| match pid {
            1 => Some(proc("piro.exe", vec![2])),
            2 => Some(proc("vim", vec![])),
            _ => None,
        });
        assert!(piro_leaf.resolved);

        // With Linux controlling-TTY ownership, background jobs stay ignored, a child
        // owning a *different* PTY never hijacks this tab, 4+ children resolve cleanly,
        // and truncated child lists fail closed.
        assert_eq!(
            proc_stat("42 (my (app)) S 1 42 1 34816 99 4194304 0 0 0 0 1 2 0 0 20 0 1 0 123456 0"),
            Some((
                Tty {
                    nr: 34816,
                    pgrp: 42,
                    tpgid: 99,
                },
                123456,
            ))
        );
        assert_eq!(proc_stat("42 (short) S 1 42 1 34816 99 0"), None);
        let tab_tty = 34816;
        let other_tty = 34817;
        // Child owns foreground of a DIFFERENT PTY while bash still owns this tab's TTY.
        let other_pty = identify(1, |pid| match pid {
            1 => Some(linux_proc(
                "bash",
                vec![2],
                Tty {
                    nr: tab_tty,
                    pgrp: 1,
                    tpgid: 1,
                },
                false,
            )),
            2 => Some(linux_proc(
                "pwsh",
                vec![],
                Tty {
                    nr: other_tty,
                    pgrp: 2,
                    tpgid: 2,
                },
                false,
            )),
            _ => None,
        });
        assert_eq!(other_pty.client, Client::Shell(Shell::Posix));
        assert_eq!(other_pty.pid, 1);
        assert!(other_pty.resolved);

        // Three background children followed by a 4th foreground child (and 4th-position Hogwatch).
        let (parsed, truncated) = parse_linux_children("2 3 4 5\n").unwrap();
        assert_eq!((parsed, truncated), (vec![2, 3, 4, 5], false));
        let fourth_fg = identify(1, |pid| match pid {
            1 => Some(linux_proc(
                "bash",
                vec![2, 3, 4, 5],
                Tty {
                    nr: tab_tty,
                    pgrp: 1,
                    tpgid: 5,
                },
                false,
            )),
            2..=4 => Some(linux_proc(
                "sleep",
                vec![],
                Tty {
                    nr: tab_tty,
                    pgrp: pid as i32,
                    tpgid: 5,
                },
                false,
            )),
            5 => Some(linux_proc(
                "vim",
                vec![],
                Tty {
                    nr: tab_tty,
                    pgrp: 5,
                    tpgid: 5,
                },
                false,
            )),
            _ => None,
        });
        assert_eq!(fourth_fg.client, Client::Other);
        assert_eq!(fourth_fg.pid, 5);
        assert!(fourth_fg.resolved);

        let fourth_hogwatch = identify(1, |pid| match pid {
            1 => Some(linux_proc(
                "bash",
                vec![2, 3, 4, 5],
                Tty {
                    nr: tab_tty,
                    pgrp: 1,
                    tpgid: 5,
                },
                false,
            )),
            2..=4 => Some(linux_proc(
                "sleep",
                vec![],
                Tty {
                    nr: tab_tty,
                    pgrp: pid as i32,
                    tpgid: 5,
                },
                false,
            )),
            5 => Some(linux_proc(
                "hogwatch-tui",
                vec![],
                Tty {
                    nr: tab_tty,
                    pgrp: 5,
                    tpgid: 5,
                },
                false,
            )),
            _ => None,
        });
        assert_eq!(fourth_hogwatch.client, Client::Monitor);
        assert!(fourth_hogwatch.resolved);

        // Truncated child listing fails closed when the shell does not own the foreground.
        let many_ids: String = (2..=80).map(|n| format!("{n} ")).collect();
        let (capped, truncated) = parse_linux_children(&many_ids).unwrap();
        assert_eq!(capped.len(), LINUX_CHILDREN_LIMIT);
        assert!(truncated);
        let truncated_fg = identify(1, |pid| match pid {
            1 => Some(linux_proc(
                "bash",
                vec![2],
                Tty {
                    nr: tab_tty,
                    pgrp: 1,
                    tpgid: 2,
                },
                true,
            )),
            2 => Some(linux_proc(
                "vim",
                vec![],
                Tty {
                    nr: tab_tty,
                    pgrp: 2,
                    tpgid: 2,
                },
                false,
            )),
            _ => None,
        });
        assert!(!truncated_fg.resolved);

        // `find_monitor` uses BFS over all direct children (catching position 33+ and
        // skipping deep branches) and skips monitors attached to a different PTY.
        let deep_sibling_hogwatch = identify(1, |pid| match pid {
            1 => Some(proc("python.exe", vec![100, 200])),
            100 => Some(proc("hogwatch-tui.exe", vec![])),
            200..=214 => Some(proc("sub.exe", vec![pid + 1])),
            215 => Some(proc("leaf.exe", vec![])),
            _ => None,
        });
        assert_eq!(deep_sibling_hogwatch.client, Client::Monitor);
        assert!(deep_sibling_hogwatch.resolved);

        // Monitor at direct-child position 33 (out of 40) is found by BFS.
        let children_40: Vec<u32> = (2..=41).collect();
        let pos33_hogwatch = identify_with(1, true, |pid| match pid {
            1 => Some(linux_proc(
                "bash",
                children_40.clone(),
                Tty {
                    nr: tab_tty,
                    pgrp: 1,
                    tpgid: 1,
                },
                false,
            )),
            34 => Some(linux_proc(
                "hogwatch-tui",
                vec![],
                Tty {
                    nr: tab_tty,
                    pgrp: 1,
                    tpgid: 1,
                },
                false,
            )),
            2..=41 => Some(linux_proc(
                "sleep",
                vec![],
                Tty {
                    nr: tab_tty,
                    pgrp: pid as i32,
                    tpgid: 1,
                },
                false,
            )),
            _ => None,
        });
        assert_eq!(pos33_hogwatch.client, Client::Monitor);
        assert!(pos33_hogwatch.resolved);

        // A Hogwatch attached to a DIFFERENT PTY does not veto an idle shell on this tab's TTY.
        let other_pty_hogwatch = identify_with(1, true, |pid| match pid {
            1 => Some(linux_proc(
                "bash",
                vec![2],
                Tty {
                    nr: tab_tty,
                    pgrp: 1,
                    tpgid: 1,
                },
                false,
            )),
            2 => Some(linux_proc(
                "hogwatch-tui",
                vec![],
                Tty {
                    nr: other_tty,
                    pgrp: 2,
                    tpgid: 2,
                },
                false,
            )),
            _ => None,
        });
        assert_eq!(other_pty_hogwatch.client, Client::Shell(Shell::Posix));
        assert!(other_pty_hogwatch.resolved);

        // On Linux, Piro shares the foreground pgrp with synchronous children: follow a unique
        // child (e.g. codex) and treat a multi-child pipeline as unresolved.
        let piro_shared_codex = identify_with(1, true, |pid| match pid {
            1 => Some(linux_proc(
                "piro",
                vec![2],
                Tty {
                    nr: tab_tty,
                    pgrp: 1,
                    tpgid: 1,
                },
                false,
            )),
            2 => Some(linux_proc(
                "codex",
                vec![],
                Tty {
                    nr: tab_tty,
                    pgrp: 1,
                    tpgid: 1,
                },
                false,
            )),
            _ => None,
        });
        assert_eq!(piro_shared_codex.client, Client::Codex);
        assert_eq!(piro_shared_codex.pid, 2);
        assert!(piro_shared_codex.resolved);

        let piro_pipeline = identify_with(1, true, |pid| match pid {
            1 => Some(linux_proc(
                "piro",
                vec![2, 3],
                Tty {
                    nr: tab_tty,
                    pgrp: 1,
                    tpgid: 1,
                },
                false,
            )),
            2 | 3 => Some(linux_proc(
                "cat",
                vec![],
                Tty {
                    nr: tab_tty,
                    pgrp: 1,
                    tpgid: 1,
                },
                false,
            )),
            _ => None,
        });
        assert!(!piro_pipeline.resolved);

        // On Linux (`require_tty = true`), a Hogwatch PTY root with missing or invalid
        // TTY metadata still classifies as Client::Monitor so all paste paths stay blocked.
        let missing_tty_monitor = identify_with(1, true, |pid| match pid {
            1 => Some(proc("hogwatch-tui", vec![])),
            _ => None,
        });
        assert_eq!(missing_tty_monitor.client, Client::Monitor);
        assert!(missing_tty_monitor.resolved);
        let invalid_tty_monitor = identify_with(1, true, |pid| match pid {
            1 => Some(linux_proc(
                "hogwatch",
                vec![],
                Tty {
                    nr: 0,
                    pgrp: 1,
                    tpgid: -1,
                },
                false,
            )),
            _ => None,
        });
        assert_eq!(invalid_tty_monitor.client, Client::Monitor);
        assert!(invalid_tty_monitor.resolved);

        // On Linux, nested interactive shells (piro -> bash -> codex, even with
        // background jobs) follow the unique subtree owning the foreground group,
        // while ambiguous branches, unknown wrappers, and monitors stay guarded.
        let nested_codex = identify_with(1, true, |pid| match pid {
            1 => Some(linux_proc(
                "piro",
                vec![2, 10],
                Tty {
                    nr: tab_tty,
                    pgrp: 1,
                    tpgid: 3,
                },
                false,
            )),
            10 => Some(linux_proc(
                "sleep",
                vec![],
                Tty {
                    nr: tab_tty,
                    pgrp: 10,
                    tpgid: 3,
                },
                false,
            )),
            2 => Some(linux_proc(
                "bash",
                vec![3, 11],
                Tty {
                    nr: tab_tty,
                    pgrp: 1,
                    tpgid: 3,
                },
                false,
            )),
            11 => Some(linux_proc(
                "tail",
                vec![],
                Tty {
                    nr: tab_tty,
                    pgrp: 11,
                    tpgid: 3,
                },
                false,
            )),
            3 => Some(linux_proc(
                "codex",
                vec![4],
                Tty {
                    nr: tab_tty,
                    pgrp: 3,
                    tpgid: 3,
                },
                false,
            )),
            4 => Some(linux_proc(
                "rg",
                vec![],
                Tty {
                    nr: tab_tty,
                    pgrp: 3,
                    tpgid: 3,
                },
                false,
            )),
            _ => None,
        });
        assert_eq!(nested_codex.client, Client::Codex);
        assert_eq!(nested_codex.pid, 3);
        assert!(nested_codex.resolved);

        // Nested unknown wrapper hosting a foreground agent still fails closed.
        let nested_unknown = identify_with(1, true, |pid| match pid {
            1 => Some(linux_proc(
                "piro",
                vec![2],
                Tty {
                    nr: tab_tty,
                    pgrp: 1,
                    tpgid: 3,
                },
                false,
            )),
            2 => Some(linux_proc(
                "python",
                vec![3],
                Tty {
                    nr: tab_tty,
                    pgrp: 2,
                    tpgid: 3,
                },
                false,
            )),
            3 => Some(linux_proc(
                "codex",
                vec![],
                Tty {
                    nr: tab_tty,
                    pgrp: 3,
                    tpgid: 3,
                },
                false,
            )),
            _ => None,
        });
        assert!(!nested_unknown.resolved);

        // Two branches both reaching foreground processes fail closed as ambiguous.
        let nested_ambiguous = identify_with(1, true, |pid| match pid {
            1 => Some(linux_proc(
                "piro",
                vec![2, 3],
                Tty {
                    nr: tab_tty,
                    pgrp: 1,
                    tpgid: 5,
                },
                false,
            )),
            2 => Some(linux_proc(
                "bash",
                vec![4],
                Tty {
                    nr: tab_tty,
                    pgrp: 2,
                    tpgid: 5,
                },
                false,
            )),
            3 => Some(linux_proc(
                "sh",
                vec![5],
                Tty {
                    nr: tab_tty,
                    pgrp: 3,
                    tpgid: 5,
                },
                false,
            )),
            4 => Some(linux_proc(
                "vim",
                vec![],
                Tty {
                    nr: tab_tty,
                    pgrp: 5,
                    tpgid: 5,
                },
                false,
            )),
            5 => Some(linux_proc(
                "cat",
                vec![],
                Tty {
                    nr: tab_tty,
                    pgrp: 5,
                    tpgid: 5,
                },
                false,
            )),
            _ => None,
        });
        assert!(!nested_ambiguous.resolved);

        // Nested Hogwatch under piro -> bash still vetoes immediately.
        let nested_hogwatch = identify_with(1, true, |pid| match pid {
            1 => Some(linux_proc(
                "piro",
                vec![2],
                Tty {
                    nr: tab_tty,
                    pgrp: 1,
                    tpgid: 3,
                },
                false,
            )),
            2 => Some(linux_proc(
                "bash",
                vec![3],
                Tty {
                    nr: tab_tty,
                    pgrp: 1,
                    tpgid: 3,
                },
                false,
            )),
            3 => Some(linux_proc(
                "hogwatch-tui",
                vec![],
                Tty {
                    nr: tab_tty,
                    pgrp: 3,
                    tpgid: 3,
                },
                false,
            )),
            _ => None,
        });
        assert_eq!(nested_hogwatch.client, Client::Monitor);
        assert!(nested_hogwatch.resolved);

        // On Linux (`require_tty = true`), unreadable stat, missing TTY, or an idle shell whose
        // pgrp != tpgid all fail closed instead of falling back to unverified heuristics.
        assert!(
            !identify_with(1, true, |pid| match pid {
                1 => Some(proc("bash", vec![2])),
                2 => Some(proc("agy", vec![])),
                _ => None,
            })
            .resolved
        );
        assert!(
            !identify_with(1, true, |pid| match pid {
                1 => Some(linux_proc(
                    "bash",
                    vec![],
                    Tty {
                        nr: tab_tty,
                        pgrp: 1,
                        tpgid: 99,
                    },
                    false,
                )),
                _ => None,
            })
            .resolved
        );

        // On Linux, an unreadable child or missing child TTY marks inspection incomplete
        // and fails closed (for both the shell and a seemingly-unique sibling), while a
        // positively identified Hogwatch sibling still vetoes immediately.
        assert!(
            !identify_with(1, true, |pid| match pid {
                1 => Some(linux_proc(
                    "piro",
                    vec![2],
                    Tty {
                        nr: tab_tty,
                        pgrp: 1,
                        tpgid: 1,
                    },
                    false,
                )),
                _ => None,
            })
            .resolved
        );
        assert!(
            !identify_with(1, true, |pid| match pid {
                1 => Some(linux_proc(
                    "piro",
                    vec![2],
                    Tty {
                        nr: tab_tty,
                        pgrp: 1,
                        tpgid: 1,
                    },
                    false,
                )),
                2 => Some(proc("helper", vec![])),
                _ => None,
            })
            .resolved
        );
        assert!(
            !identify_with(1, true, |pid| match pid {
                1 => Some(linux_proc(
                    "bash",
                    vec![2, 3],
                    Tty {
                        nr: tab_tty,
                        pgrp: 1,
                        tpgid: 2,
                    },
                    false,
                )),
                2 => Some(linux_proc(
                    "vim",
                    vec![],
                    Tty {
                        nr: tab_tty,
                        pgrp: 2,
                        tpgid: 2,
                    },
                    false,
                )),
                _ => None,
            })
            .resolved
        );
        let unreadable_sibling_hogwatch = identify_with(1, true, |pid| match pid {
            1 => Some(linux_proc(
                "bash",
                vec![2, 3],
                Tty {
                    nr: tab_tty,
                    pgrp: 1,
                    tpgid: 1,
                },
                false,
            )),
            3 => Some(linux_proc(
                "hogwatch-tui",
                vec![],
                Tty {
                    nr: tab_tty,
                    pgrp: 3,
                    tpgid: 1,
                },
                false,
            )),
            _ => None,
        });
        assert_eq!(unreadable_sibling_hogwatch.client, Client::Monitor);
        assert!(unreadable_sibling_hogwatch.resolved);

        // Multi-task Linux child merging deduplicates across worker threads and
        // propagates unreadable tasks and task/child budget truncation.
        assert_eq!(
            merge_linux_children([Some(""), Some("10 20"), Some("20 30\n")]),
            (vec![10, 20, 30], false)
        );
        assert_eq!(
            merge_linux_children([Some("10"), None, Some("20")]),
            (vec![10, 20], true)
        );
        assert_eq!(merge_linux_children(std::iter::empty()), (vec![], true));
        let too_many_tasks = std::iter::repeat_n(Some(""), LINUX_TASKS_LIMIT + 1);
        assert_eq!(merge_linux_children(too_many_tasks), (vec![], true));
        let task_a: String = (1..=40).map(|n| format!("{n} ")).collect();
        let task_b: String = (35..=70).map(|n| format!("{n} ")).collect();
        let (merged, merged_trunc) =
            merge_linux_children([Some(task_a.as_str()), Some(task_b.as_str())]);
        assert_eq!(merged.len(), LINUX_CHILDREN_LIMIT);
        assert!(merged_trunc);

        // macOS `proc_listchildpids` returns 0 with errno != 0 on failure and
        // indicates possible truncation when filling the 256-entry buffer.
        assert_eq!(
            parse_macos_childpids(0, 0, &[0; 256]),
            Some((vec![], false))
        );
        assert_eq!(parse_macos_childpids(0, 1, &[0; 256]), None);
        assert_eq!(parse_macos_childpids(-1, 0, &[0; 256]), None);
        assert_eq!(
            parse_macos_childpids(2, 0, &[10, 20, 99, 0]),
            Some((vec![10, 20], false))
        );
        let full_buf: [i32; 256] = std::array::from_fn(|i| (i + 10) as i32);
        let (mac_children, mac_trunc) = parse_macos_childpids(256, 0, &full_buf).unwrap();
        assert_eq!(mac_children.len(), 256);
        assert!(mac_trunc);

        // A missing lookup is unresolved, and changing Piro's leaf child changes the recipient.
        assert!(!identify(1, |_| None).resolved);
        let first_leaf = identify(1, |pid| match pid {
            1 => Some(proc("piro.exe", vec![2])),
            2 => Some(proc("vim", vec![])),
            _ => None,
        });
        let second_leaf = identify(1, |pid| match pid {
            1 => Some(proc("piro.exe", vec![3])),
            3 => Some(proc("vim", vec![])),
            _ => None,
        });
        assert!(first_leaf.resolved && second_leaf.resolved);
        assert_ne!(first_leaf, second_leaf);

        // Recipient identity catches both Linux in-place `execve` (same PID, same
        // starttime, same Client::Other, different executable) and PID reuse
        // (same PID, same executable, different start time), and fails closed when
        // process start time or executable identity is missing.
        let mut vim = linux_proc(
            "vim",
            vec![],
            Tty {
                nr: tab_tty,
                pgrp: 2,
                tpgid: 2,
            },
            false,
        );
        vim.start = Some((500, 0));
        vim.exe = Some(ExeId::Inode {
            dev: 1,
            ino: 10,
            path: Some("/usr/bin/vim".into()),
        });
        let before_exec = identify_with(1, true, |pid| match pid {
            1 => Some(linux_proc(
                "bash",
                vec![2],
                Tty {
                    nr: tab_tty,
                    pgrp: 1,
                    tpgid: 2,
                },
                false,
            )),
            2 => Some(Process {
                name: vim.name.clone(),
                children: vec![],
                children_truncated: false,
                tty: vim.tty,
                start: vim.start,
                exe: vim.exe.clone(),
            }),
            _ => None,
        });
        assert!(before_exec.same_instance(&before_exec));
        // Same PID + same starttime + same Client::Other, but execve replaced binary.
        let after_exec = identify_with(1, true, |pid| match pid {
            1 => Some(linux_proc(
                "bash",
                vec![2],
                Tty {
                    nr: tab_tty,
                    pgrp: 1,
                    tpgid: 2,
                },
                false,
            )),
            2 => Some(Process {
                name: "vim".into(),
                children: vec![],
                children_truncated: false,
                tty: vim.tty,
                start: Some((500, 0)),
                exe: Some(ExeId::Inode {
                    dev: 1,
                    ino: 99,
                    path: Some("/tmp/vim".into()),
                }),
            }),
            _ => None,
        });
        assert!(!before_exec.same_instance(&after_exec));
        // Same PID + same executable, but different process creation time (PID reuse).
        let reused_pid = identify_with(1, true, |pid| match pid {
            1 => Some(linux_proc(
                "bash",
                vec![2],
                Tty {
                    nr: tab_tty,
                    pgrp: 1,
                    tpgid: 2,
                },
                false,
            )),
            2 => Some(Process {
                name: vim.name.clone(),
                children: vec![],
                children_truncated: false,
                tty: vim.tty,
                start: Some((501, 0)),
                exe: vim.exe.clone(),
            }),
            _ => None,
        });
        assert!(!before_exec.same_instance(&reused_pid));
        // On Linux, a conflicting foreground group (`tpgid`) observed on a same-TTY
        // child or during the final shell recheck must fail closed rather than
        // approving the stale shell snapshot.
        let conflicting_child_tpgid = identify_with(1, true, |pid| match pid {
            1 => Some(linux_proc(
                "bash",
                vec![2],
                Tty {
                    nr: tab_tty,
                    pgrp: 1,
                    tpgid: 1,
                },
                false,
            )),
            2 => Some(linux_proc(
                "vim",
                vec![],
                Tty {
                    nr: tab_tty,
                    pgrp: 2,
                    tpgid: 2,
                },
                false,
            )),
            _ => None,
        });
        assert!(!conflicting_child_tpgid.resolved);

        let shell_reads = std::cell::Cell::new(0usize);
        let shell_handed_off_mid_scan = identify_with(1, true, |pid| match pid {
            1 => {
                let n = shell_reads.get();
                shell_reads.set(n + 1);
                Some(linux_proc(
                    "bash",
                    vec![2],
                    Tty {
                        nr: tab_tty,
                        pgrp: 1,
                        tpgid: if n == 0 { 1 } else { 2 },
                    },
                    false,
                ))
            }
            2 => Some(linux_proc(
                "sleep",
                vec![],
                Tty {
                    nr: tab_tty,
                    pgrp: 2,
                    tpgid: 1,
                },
                false,
            )),
            _ => None,
        });
        assert!(!shell_handed_off_mid_scan.resolved);

        // On Linux, if a second foreground pipeline child appears under the parent
        // after its initial child list was read while the first child stays unchanged,
        // parent revalidation on descent must fail closed rather than approving child 1.
        let descent_reads = std::cell::Cell::new(0usize);
        let pipeline_added_mid_descent = identify_with(1, true, |pid| match pid {
            1 => {
                let n = descent_reads.get();
                descent_reads.set(n + 1);
                Some(linux_proc(
                    "bash",
                    if n == 0 { vec![2] } else { vec![2, 3] },
                    Tty {
                        nr: tab_tty,
                        pgrp: 1,
                        tpgid: 2,
                    },
                    false,
                ))
            }
            2 | 3 => Some(linux_proc(
                "cat",
                vec![],
                Tty {
                    nr: tab_tty,
                    pgrp: 2,
                    tpgid: 2,
                },
                false,
            )),
            _ => None,
        });
        assert!(!pipeline_added_mid_descent.resolved);

        // macOS same-path binary replacement or re-exec of the identical image
        // keeps PID, name, path, and uniqueid identical (and UUID for identical-image
        // re-exec), but XNU increments `idversion`, so `same_instance` rejects both.
        let mac_before = identify(1, |pid| match pid {
            1 => Some(proc("zsh", vec![2])),
            2 => Some(Process {
                name: "agy".into(),
                children: vec![],
                children_truncated: false,
                tty: None,
                start: Some((777, 10)),
                exe: Some(ExeId::MacOs {
                    uuid: [1; 16],
                    idversion: 10,
                    path: "/opt/bin/agy".into(),
                }),
            }),
            _ => None,
        });
        let mac_reexec_same_path = identify(1, |pid| match pid {
            1 => Some(proc("zsh", vec![2])),
            2 => Some(Process {
                name: "agy".into(),
                children: vec![],
                children_truncated: false,
                tty: None,
                start: Some((777, 11)),
                exe: Some(ExeId::MacOs {
                    uuid: [2; 16],
                    idversion: 11,
                    path: "/opt/bin/agy".into(),
                }),
            }),
            _ => None,
        });
        let mac_reexec_identical_image = identify(1, |pid| match pid {
            1 => Some(proc("zsh", vec![2])),
            2 => Some(Process {
                name: "agy".into(),
                children: vec![],
                children_truncated: false,
                tty: None,
                start: Some((777, 11)),
                exe: Some(ExeId::MacOs {
                    uuid: [1; 16],
                    idversion: 11,
                    path: "/opt/bin/agy".into(),
                }),
            }),
            _ => None,
        });
        assert!(mac_before.same_instance(&mac_before));
        assert!(!mac_before.same_instance(&mac_reexec_same_path));
        assert!(!mac_before.same_instance(&mac_reexec_identical_image));

        // Missing start time or missing executable never matches even against itself.
        let missing_id = identify(1, |pid| match pid {
            1 => Some(Process {
                name: "piro.exe".into(),
                children: vec![],
                children_truncated: false,
                tty: None,
                start: None,
                exe: None,
            }),
            _ => None,
        });
        assert!(!missing_id.same_instance(&missing_id));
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
            Some(proc(name, children))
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
            Some(proc(name, started_after(pid, listed, started)))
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
            Some(proc(name, started_after(pid, listed, started)))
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
        let (own, own_exe) = process_meta(me);
        let (theirs, their_exe) = process_meta(child.id());
        drop(child.stdin.take());
        child.wait().unwrap();
        assert!(found.children.contains(&child.id()), "{:?}", found.children);
        assert!(own_exe.is_some() && their_exe.is_some());
        let (Start::At(own), Start::At(theirs)) = (own, theirs) else {
            panic!("{own:?} {theirs:?}");
        };
        assert!(theirs >= own);
        assert_eq!(process_meta(u32::MAX - 3).0, Start::Gone);
        // The System process always exists, though only some accounts may open it.
        assert_ne!(process_meta(4).0, Start::Gone);
    }
}
