//! Pirogue's ConPTY backend. Adapted from `alacritty_terminal` 0.26
//! (`src/tty/windows`, Apache-2.0) so that Pirogue owns every handle of a
//! pseudoconsole and can hand a live session to a newer Pirogue process.
//!
//! A pseudoconsole is three kernel objects plus two pipes: the signal pipe
//! (resize and shutdown), the console reference, the conhost process, the
//! input pipe and the output pipe. Whoever holds them controls the session.
//! Windows only exposes them through the opaque `HPCON`. Its layout is the
//! `PseudoConsole` struct of OpenConsole's `winconpty.h`, unchanged since
//! Windows 10 1809. Each field is checked before it is trusted, and a
//! session that fails the check still works but cannot be handed off.
use super::Frozen;
use alacritty_terminal::{
    event::{OnResize, WindowSize},
    tty::{ChildEvent, EventedPty, EventedReadWrite, PTY_CHILD_EVENT_TOKEN, PTY_READ_WRITE_TOKEN},
};
use polling::{
    Event, PollMode, Poller,
    os::iocp::{CompletionPacket, PollerIocpExt},
};
use std::{
    collections::{HashMap, HashSet, VecDeque},
    ffi::{OsStr, c_void},
    io,
    os::windows::{
        ffi::OsStrExt,
        io::{AsHandle, AsRawHandle, BorrowedHandle, FromRawHandle, OwnedHandle, RawHandle},
        process::ExitStatusExt,
    },
    path::Path,
    process::ExitStatus,
    sync::{
        Arc, Condvar, Mutex, MutexGuard,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread::JoinHandle,
    time::{Duration, Instant},
};
use windows::Win32::{
    Foundation::{
        DUPLICATE_SAME_ACCESS, DuplicateHandle, ERROR_OPERATION_ABORTED, GetHandleInformation,
        HANDLE, INVALID_HANDLE_VALUE, WAIT_OBJECT_0,
    },
    Storage::FileSystem::{FILE_TYPE_CHAR, FILE_TYPE_PIPE, GetFileType, ReadFile, WriteFile},
    System::{
        Console::{COORD, ClosePseudoConsole, CreatePseudoConsole, HPCON, ResizePseudoConsole},
        IO::CancelSynchronousIo,
        Memory::{
            MEM_COMMIT, MEMORY_BASIC_INFORMATION, PAGE_EXECUTE_READ, PAGE_EXECUTE_READWRITE,
            PAGE_EXECUTE_WRITECOPY, PAGE_GUARD, PAGE_READONLY, PAGE_READWRITE, PAGE_WRITECOPY,
            VirtualQuery,
        },
        Pipes::CreatePipe,
        Threading::{
            CREATE_UNICODE_ENVIRONMENT, CreateProcessW, DeleteProcThreadAttributeList,
            EXTENDED_STARTUPINFO_PRESENT, GetCurrentProcess, GetExitCodeProcess, GetProcessId,
            INFINITE, InitializeProcThreadAttributeList, LPPROC_THREAD_ATTRIBUTE_LIST,
            PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE, PROCESS_INFORMATION, RegisterWaitForSingleObject,
            STARTF_USESTDHANDLES, STARTUPINFOEXW, TerminateProcess, UnregisterWaitEx,
            UpdateProcThreadAttribute, WT_EXECUTEINWAITTHREAD, WT_EXECUTEONLYONCE,
            WaitForSingleObject,
        },
    },
};

/// Matches the event loop's read buffer, as in Alacritty.
const CAPACITY: usize = 0x10_0000;
/// `PTY_SIGNAL_RESIZE_WINDOW` from OpenConsole's `winconpty.h`.
const SIGNAL_RESIZE: u16 = 8;

fn handle(owned: &OwnedHandle) -> HANDLE {
    HANDLE(owned.as_raw_handle())
}

fn os(e: windows::core::Error) -> io::Error {
    io::Error::from_raw_os_error(e.code().0 & 0xffff)
}

/// Take ownership of a raw handle value returned by Windows.
///
/// # Safety
/// `raw` must be a valid, open handle that nothing else will close.
unsafe fn own(raw: HANDLE) -> OwnedHandle {
    // SAFETY: guaranteed by the caller.
    unsafe { OwnedHandle::from_raw_handle(raw.0) }
}

/// How the session's console is controlled.
enum Console {
    /// Pirogue holds the signal pipe, the console reference and conhost.
    Owned {
        signal: OwnedHandle,
        reference: OwnedHandle,
        conhost: OwnedHandle,
    },
    /// The `HPCON` failed validation. Windows' own calls still work.
    Kernel(HPCON),
}

// SAFETY: an HPCON is an opaque pointer that Windows allows any thread to
// use, and the owned handles are plain kernel handles. Only `Session` holds a
// `Console`, behind a mutex, so it never needs to be `Sync`.
unsafe impl Send for Console {}

impl Console {
    fn resize(&self, size: COORD) {
        match self {
            Console::Owned { signal, .. } => {
                // [id, width, height] as unsigned shorts, as `_ResizePseudoConsole` writes.
                let mut packet = [0u8; 6];
                packet[..2].copy_from_slice(&SIGNAL_RESIZE.to_le_bytes());
                packet[2..4].copy_from_slice(&size.X.to_le_bytes());
                packet[4..].copy_from_slice(&size.Y.to_le_bytes());
                let mut n = 0;
                // SAFETY: the signal handle is open for the life of `self` and the
                // buffer outlives this synchronous call.
                let _ = unsafe { WriteFile(handle(signal), Some(&packet), Some(&mut n), None) };
            }
            // SAFETY: the HPCON stays valid until `close`.
            Console::Kernel(hpc) => unsafe {
                let _ = ResizePseudoConsole(*hpc, size);
            },
        }
    }

    /// End the console like `ClosePseudoConsole`: breaking the signal pipe
    /// makes conhost disconnect its clients and exit. The output reader keeps
    /// draining meanwhile, so conhost can never block on a full pipe.
    fn close(self) {
        match self {
            Console::Owned {
                signal,
                reference,
                conhost,
            } => {
                drop(signal);
                drop(reference);
                // SAFETY: conhost is a process handle owned here.
                unsafe {
                    if WaitForSingleObject(handle(&conhost), 5_000) != WAIT_OBJECT_0 {
                        let _ = TerminateProcess(handle(&conhost), 1);
                    }
                }
            }
            // SAFETY: called once, after which the HPCON is never used.
            Console::Kernel(hpc) => unsafe { ClosePseudoConsole(hpc) },
        }
    }
}

/// Read the handles behind an `HPCON` if they look exactly as expected.
///
/// # Safety
/// `hpc` must come from a successful `CreatePseudoConsole` and must not have
/// been closed.
unsafe fn adopt_console(hpc: HPCON) -> Console {
    #[repr(C)]
    struct PseudoConsole {
        signal: HANDLE,
        reference: HANDLE,
        conhost: HANDLE,
    }
    let at = hpc.0 as *const PseudoConsole;
    if !readable(at.cast(), size_of::<PseudoConsole>())
        || !(at as usize).is_multiple_of(align_of::<PseudoConsole>())
    {
        return Console::Kernel(hpc);
    }
    // SAFETY: `at` is non-null, aligned and points into committed readable
    // memory for the whole struct, as checked just above. kernel32 keeps the
    // block until ClosePseudoConsole, which has not been called.
    let raw = unsafe { std::ptr::read(at) };
    let values = [raw.signal, raw.reference, raw.conhost].map(|h| h.0 as usize);
    let distinct = values[0] != values[1] && values[1] != values[2] && values[0] != values[2];
    let distinct = distinct
        && [raw.signal, raw.reference, raw.conhost]
            .into_iter()
            .all(real);
    // SAFETY: the checks only query handle types and process IDs.
    let valid = distinct
        && unsafe {
            !raw.signal.is_invalid()
                && !raw.reference.is_invalid()
                && !raw.conhost.is_invalid()
                && GetFileType(raw.signal) == FILE_TYPE_PIPE
                && GetFileType(raw.reference) == FILE_TYPE_CHAR
                && GetProcessId(raw.conhost) != 0
                && super::image_name(raw.conhost).is_some_and(|name| {
                    name.eq_ignore_ascii_case("conhost.exe")
                        || name.eq_ignore_ascii_case("OpenConsole.exe")
                })
        };
    if !valid {
        return Console::Kernel(hpc);
    }
    // The handles now belong to Pirogue. The small heap block behind the
    // HPCON is deliberately not freed: Windows does not document its
    // allocator, and freeing it with the wrong one would corrupt the heap.
    // SAFETY: validated above. kernel32 will never close them because the
    // HPCON is never passed to ClosePseudoConsole again.
    unsafe {
        Console::Owned {
            signal: own(raw.signal),
            reference: own(raw.reference),
            conhost: own(raw.conhost),
        }
    }
}

/// Whether `h` is an open handle in this process's handle table. Windows'
/// pseudo-handles, such as the current process or thread, are negative and
/// are refused before the table is asked.
fn real(h: HANDLE) -> bool {
    let mut flags = 0;
    // SAFETY: only queries the handle table entry for this value. A value
    // that names nothing fails the call without effect.
    (h.0 as isize) > 0 && unsafe { GetHandleInformation(h, &mut flags) }.is_ok()
}

/// Whether `len` bytes from `at` lie in one committed, readable region.
fn readable(at: *const c_void, len: usize) -> bool {
    if at.is_null() {
        return false;
    }
    let mut info = MEMORY_BASIC_INFORMATION::default();
    // SAFETY: VirtualQuery only describes the address space and never reads
    // through `at`. `info` is a live local of the size passed.
    let n = unsafe { VirtualQuery(Some(at), &mut info, size_of::<MEMORY_BASIC_INFORMATION>()) };
    let readable = PAGE_READONLY.0
        | PAGE_READWRITE.0
        | PAGE_WRITECOPY.0
        | PAGE_EXECUTE_READ.0
        | PAGE_EXECUTE_READWRITE.0
        | PAGE_EXECUTE_WRITECOPY.0;
    let start = info.BaseAddress as usize;
    let end = start.saturating_add(info.RegionSize);
    n == size_of::<MEMORY_BASIC_INFORMATION>()
        && info.State == MEM_COMMIT
        && (info.Protect.0 & readable) != 0
        && (info.Protect.0 & PAGE_GUARD.0) == 0
        && (at as usize) >= start
        && (at as usize)
            .checked_add(len)
            .is_some_and(|last| last <= end)
}

/// A one-way byte queue between a blocking pipe thread and the event loop.
struct Queue {
    state: Mutex<QueueState>,
    changed: Condvar,
}

#[derive(Default)]
struct QueueState {
    bytes: VecDeque<u8>,
    interest: Option<(Arc<Poller>, Event, PollMode)>,
    /// The pipe thread must stop at its next opportunity.
    stop: bool,
    /// The pipe thread is inside a blocking call.
    busy: bool,
    /// The pipe ended.
    closed: bool,
    /// Read and drop output, for a console that is shutting down and must
    /// never block on a full pipe.
    discard: bool,
    /// The event loop has been told the output ended. Telling it again on
    /// every wake would spin until the child's exit arrives.
    told: bool,
}

impl Queue {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::default(),
            changed: Condvar::new(),
        })
    }
    fn lock(&self) -> MutexGuard<'_, QueueState> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }
    /// Wake the event loop if it asked for this direction.
    fn post(state: &mut QueueState, readable: bool) {
        if let Some((poller, event, mode)) = &state.interest
            && (if readable {
                event.readable
            } else {
                event.writable
            })
        {
            let _ = poller.post(CompletionPacket::new(*event));
            if matches!(mode, PollMode::Oneshot | PollMode::EdgeOneshot) {
                state.interest = None;
            }
        }
    }
}

/// Raw handle values cross threads as integers. Ownership stays with
/// `Session`, which joins both threads before releasing the handles.
#[derive(Clone, Copy)]
struct Raw(usize);
impl Raw {
    fn of(owned: &OwnedHandle) -> Self {
        Self(owned.as_raw_handle() as usize)
    }
    fn handle(self) -> HANDLE {
        HANDLE(self.0 as RawHandle)
    }
}

fn reader_thread(conout: Raw, queue: Arc<Queue>) -> io::Result<JoinHandle<()>> {
    std::thread::Builder::new()
        .name("pirogue-pty-reader".into())
        .spawn(move || {
            let mut buf = vec![0u8; 0x1_0000];
            loop {
                {
                    let mut s = queue.lock();
                    while s.bytes.len() >= CAPACITY && !s.stop && !s.discard {
                        s = queue.changed.wait(s).unwrap_or_else(|e| e.into_inner());
                    }
                    if s.stop {
                        return;
                    }
                    s.busy = true;
                }
                let mut n = 0;
                // SAFETY: the output handle outlives this thread (see `Raw`).
                let result =
                    unsafe { ReadFile(conout.handle(), Some(&mut buf), Some(&mut n), None) };
                let mut s = queue.lock();
                s.busy = false;
                match result {
                    // A freeze cancelled the read before any byte was consumed.
                    Err(e) if e.code() == ERROR_OPERATION_ABORTED.to_hresult() => {
                        if s.stop {
                            return;
                        }
                    }
                    Ok(()) if n > 0 && s.discard => (),
                    Ok(()) if n > 0 => {
                        s.bytes.extend(&buf[..n as usize]);
                        Queue::post(&mut s, true);
                    }
                    _ => {
                        s.closed = true;
                        Queue::post(&mut s, true);
                        return;
                    }
                }
            }
        })
}

fn writer_thread(conin: Raw, queue: Arc<Queue>) -> io::Result<JoinHandle<()>> {
    std::thread::Builder::new()
        .name("pirogue-pty-writer".into())
        .spawn(move || {
            let mut chunk = Vec::with_capacity(0x1_0000);
            loop {
                {
                    let mut s = queue.lock();
                    while s.bytes.is_empty() && !s.stop {
                        s = queue.changed.wait(s).unwrap_or_else(|e| e.into_inner());
                    }
                    if s.stop {
                        return;
                    }
                    let take = s.bytes.len().min(0x1_0000);
                    chunk.clear();
                    chunk.extend(s.bytes.drain(..take));
                    s.busy = true;
                }
                let mut done = 0;
                while done < chunk.len() {
                    let mut n = 0;
                    // SAFETY: the input handle outlives this thread (see `Raw`).
                    let result = unsafe {
                        WriteFile(conin.handle(), Some(&chunk[done..]), Some(&mut n), None)
                    };
                    if result.is_err() || n == 0 {
                        let mut s = queue.lock();
                        s.busy = false;
                        s.closed = true;
                        // The loop may be waiting for room; let it see the error.
                        Queue::post(&mut s, false);
                        queue.changed.notify_all();
                        return;
                    }
                    done += n as usize;
                }
                let mut s = queue.lock();
                s.busy = false;
                Queue::post(&mut s, false);
                queue.changed.notify_all();
            }
        })
}

/// Reports the child's exit to the event loop from a Windows wait callback.
struct Exit {
    events: Mutex<Option<mpsc::Sender<ChildEvent>>>,
    interest: Mutex<Option<(Arc<Poller>, Event)>>,
    child: Raw,
}

/// `timed_out` is a Win32 BOOLEAN. The wait is registered with `INFINITE`, so it is always 0.
unsafe extern "system" fn exited(context: *mut c_void, timed_out: u8) {
    if timed_out != 0 {
        return;
    }
    // SAFETY: `context` is the `Arc<Exit>` leaked in `Watch::new`. The wait is
    // unregistered with completion before that reference is reclaimed.
    let exit = unsafe { &*(context as *const Exit) };
    let mut code = 0;
    // SAFETY: the child handle outlives the registered wait.
    let status = unsafe { GetExitCodeProcess(exit.child.handle(), &mut code) }
        .ok()
        .map(|()| ExitStatus::from_raw(code));
    if let Some(tx) = exit.events.lock().unwrap_or_else(|e| e.into_inner()).take() {
        let _ = tx.send(ChildEvent::Exited(status));
    }
    if let Some((poller, event)) = &*exit.interest.lock().unwrap_or_else(|e| e.into_inner()) {
        let _ = poller.post(CompletionPacket::new(*event));
    }
}

struct Watch {
    wait: HANDLE,
    exit: Arc<Exit>,
    events: mpsc::Receiver<ChildEvent>,
}

// SAFETY: the wait handle is only used to unregister, from any thread.
unsafe impl Send for Watch {}

impl Watch {
    fn new(child: Raw) -> io::Result<Self> {
        let (tx, events) = mpsc::channel();
        let exit = Arc::new(Exit {
            events: Mutex::new(Some(tx)),
            interest: Mutex::new(None),
            child,
        });
        let context = Arc::into_raw(exit.clone()) as *const c_void;
        let mut wait = HANDLE::default();
        // SAFETY: `context` stays valid until `stop` unregisters the wait with
        // completion and reclaims it. The callback never blocks.
        let registered = unsafe {
            RegisterWaitForSingleObject(
                &mut wait,
                child.handle(),
                Some(exited),
                Some(context),
                INFINITE,
                WT_EXECUTEINWAITTHREAD | WT_EXECUTEONLYONCE,
            )
        };
        if let Err(e) = registered {
            // SAFETY: the wait was never registered, so this is the only owner.
            unsafe { drop(Arc::from_raw(context as *const Exit)) };
            return Err(os(e));
        }
        Ok(Self { wait, exit, events })
    }

    /// Unregister and wait for any running callback before reclaiming it.
    fn stop(self) {
        // SAFETY: `wait` came from RegisterWaitForSingleObject and is
        // unregistered exactly once. INVALID_HANDLE_VALUE waits for callbacks.
        unsafe {
            let _ = UnregisterWaitEx(self.wait, Some(INVALID_HANDLE_VALUE));
            drop(Arc::from_raw(Arc::as_ptr(&self.exit)));
        }
    }
}

/// One live pseudoconsole and its child. `Terminal` and the event loop's
/// `Pty` share it. The `Pty` never closes a session that was frozen.
pub struct Session {
    console: Mutex<Option<Console>>,
    conin: OwnedHandle,
    conout: OwnedHandle,
    child: OwnedHandle,
    pid: u32,
    input: Arc<Queue>,
    output: Arc<Queue>,
    threads: Mutex<Vec<JoinHandle<()>>>,
    frozen: AtomicBool,
}

/// The pipes and kernel objects of a session, as handle values valid in a
/// specific process. Produced by `Session::export`.
#[derive(Clone, Copy, Debug, serde::Serialize, serde::Deserialize, PartialEq, Eq)]
pub struct Handles {
    pub conin: u64,
    pub conout: u64,
    pub signal: u64,
    pub reference: u64,
    pub conhost: u64,
    pub child: u64,
    pub pid: u32,
}

fn wide(s: &OsStr) -> Vec<u16> {
    s.encode_wide().chain(Some(0)).collect()
}

/// Quote one argument the way the Microsoft C runtime parses it (from the
/// Rust standard library, as Alacritty uses it).
fn push_arg(cmd: &mut String, arg: &str) {
    let quote = arg.is_empty() || arg.contains([' ', '\t']);
    if quote {
        cmd.push('"');
    }
    let mut backslashes = 0;
    for c in arg.chars() {
        if c == '\\' {
            backslashes += 1;
        } else {
            if c == '"' {
                cmd.extend(std::iter::repeat_n('\\', backslashes + 1));
            }
            backslashes = 0;
        }
        cmd.push(c);
    }
    if quote {
        cmd.extend(std::iter::repeat_n('\\', backslashes));
        cmd.push('"');
    }
}

/// Windows environment names are case-insensitive. The first spelling wins:
/// explicit variables first, then the inherited environment. CreateProcessW
/// documents the block as sorted by name ignoring case, as std sorts it.
fn environment(custom: &HashMap<String, String>) -> Vec<u16> {
    let mut seen = HashSet::new();
    let custom = custom
        .iter()
        .map(|(k, v)| (OsStr::new(k).to_owned(), OsStr::new(v).to_owned()));
    let mut vars: Vec<_> = custom
        .chain(std::env::vars_os())
        .filter_map(|(key, value)| {
            let name: Vec<u16> = key
                .to_string_lossy()
                .to_uppercase()
                .encode_utf16()
                .collect();
            seen.insert(name.clone()).then_some((name, key, value))
        })
        .collect();
    vars.sort_by(|a, b| a.0.cmp(&b.0));
    let mut block = Vec::new();
    for (_, key, value) in vars {
        block.extend(key.encode_wide());
        block.push(u16::from(b'='));
        block.extend(value.encode_wide());
        block.push(0);
    }
    // An empty block is two NULs.
    if block.is_empty() {
        block.push(0);
    }
    block.push(0);
    block
}

fn coord(size: WindowSize) -> COORD {
    COORD {
        X: size.num_cols as i16,
        Y: size.num_lines as i16,
    }
}

impl Session {
    /// Start `program` with `args` on a new pseudoconsole.
    pub fn spawn(
        program: &Path,
        args: &[String],
        dir: &Path,
        env: &HashMap<String, String>,
        size: WindowSize,
    ) -> io::Result<Arc<Self>> {
        let program = program
            .to_str()
            .filter(|p| !p.contains('"'))
            .ok_or_else(|| io::Error::other("Invalid executable name"))?;
        let mut cmd = format!("\"{program}\"");
        for arg in args {
            cmd.push(' ');
            push_arg(&mut cmd, arg);
        }
        let mut cmd: Vec<u16> = wide(OsStr::new(&cmd));
        let dir = wide(dir.as_os_str());
        let env = environment(env);
        let (mut conin_pty, mut conin, mut conout, mut conout_pty) = Default::default();
        // SAFETY: each out parameter is a local HANDLE. Ownership of every
        // returned handle is taken immediately below.
        unsafe {
            CreatePipe(&mut conin_pty, &mut conin, None, 0).map_err(os)?;
            let (conin_pty, conin) = (own(conin_pty), own(conin));
            CreatePipe(&mut conout, &mut conout_pty, None, 0).map_err(os)?;
            let (conout, conout_pty) = (own(conout), own(conout_pty));
            let hpc = CreatePseudoConsole(coord(size), handle(&conin_pty), handle(&conout_pty), 0)
                .map_err(os)?;
            // conhost now holds its own ends.
            drop((conin_pty, conout_pty));
            let console = adopt_console(hpc);
            let mut bytes = 0;
            let _ = InitializeProcThreadAttributeList(None, 1, None, &mut bytes);
            // Pointer-aligned storage that outlives every use of `list`. The
            // list is deleted below only if it was initialized.
            let mut attributes = vec![0usize; bytes.div_ceil(size_of::<usize>()).max(1)];
            let list = LPPROC_THREAD_ATTRIBUTE_LIST(attributes.as_mut_ptr().cast());
            let initialized = InitializeProcThreadAttributeList(Some(list), 1, None, &mut bytes);
            let started = initialized
                .clone()
                .and_then(|()| {
                    UpdateProcThreadAttribute(
                        list,
                        0,
                        PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE as usize,
                        Some(hpc.0 as *const c_void),
                        size_of::<HPCON>(),
                        None,
                        None,
                    )
                })
                .and_then(|()| {
                    let mut info = STARTUPINFOEXW::default();
                    info.StartupInfo.cb = size_of::<STARTUPINFOEXW>() as u32;
                    // Null standard handles keep the child on the pseudoconsole
                    // and stop it inheriting any of Pirogue's handles.
                    info.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
                    info.lpAttributeList = list;
                    let mut process = PROCESS_INFORMATION::default();
                    CreateProcessW(
                        None,
                        Some(windows::core::PWSTR(cmd.as_mut_ptr())),
                        None,
                        None,
                        false,
                        EXTENDED_STARTUPINFO_PRESENT | CREATE_UNICODE_ENVIRONMENT,
                        Some(env.as_ptr().cast()),
                        windows::core::PCWSTR(dir.as_ptr()),
                        &info.StartupInfo,
                        &mut process,
                    )
                    .map(|()| process)
                });
            if initialized.is_ok() {
                DeleteProcThreadAttributeList(list);
            }
            drop(attributes);
            let process = match started {
                Ok(process) => process,
                Err(e) => {
                    // Closing waits for conhost, up to five seconds, and this can be the UI
                    // thread. If no thread starts either, an owned console ends as its handles
                    // drop, and one that only Windows can close stays until Pirogue exits.
                    let _ = std::thread::Builder::new()
                        .name("console close".into())
                        .spawn(move || console.close());
                    return Err(os(e));
                }
            };
            drop(own(process.hThread));
            let session = Self::new(
                Some(console),
                conin,
                conout,
                own(process.hProcess),
                process.dwProcessId,
            );
            session.thaw(Vec::new())?;
            Ok(session)
        }
    }

    /// Take over a session exported by a predecessor into this process. The
    /// session stays idle, reading and writing nothing, until `thaw`, which
    /// the caller runs only once the predecessor can no longer resume it.
    ///
    /// # Safety
    /// Every value in `h` must be a handle duplicated into this process for
    /// exclusive use by the caller, and not yet owned here. The kind of each
    /// is checked before ownership is taken. On error none is closed, since a
    /// value that fails the checks may belong to something else.
    ///
    /// `pending` is output the predecessor read but did not parse. It is
    /// queued ahead of anything read here.
    pub unsafe fn adopt(h: Handles, pending: Vec<u8>) -> io::Result<Arc<Self>> {
        check(&h)?;
        let raw = |v: u64| HANDLE(v as usize as RawHandle);
        // SAFETY: guaranteed by the caller, and each value is a distinct,
        // valid handle of the kind it is used as (see `check`).
        let session = unsafe {
            Self::new(
                Some(Console::Owned {
                    signal: own(raw(h.signal)),
                    reference: own(raw(h.reference)),
                    conhost: own(raw(h.conhost)),
                }),
                own(raw(h.conin)),
                own(raw(h.conout)),
                own(raw(h.child)),
                h.pid,
            )
        };
        session.frozen.store(true, Ordering::Release);
        session.output.lock().bytes.extend(pending);
        Ok(session)
    }

    /// Stop both pipe threads and wait for them. A thread between releasing
    /// its queue and entering a blocking call misses a single cancel, so the
    /// cancel repeats until the thread ends.
    fn stop_threads(&self) {
        for queue in [&self.input, &self.output] {
            queue.lock().stop = true;
            queue.changed.notify_all();
        }
        let threads = std::mem::take(&mut *self.threads.lock().unwrap_or_else(|e| e.into_inner()));
        for thread in threads {
            while !thread.is_finished() {
                // SAFETY: the thread handle is live until joined below.
                unsafe {
                    let _ = CancelSynchronousIo(HANDLE(thread.as_raw_handle()));
                }
                std::thread::sleep(Duration::from_millis(2));
            }
            let _ = thread.join();
        }
    }

    fn new(
        console: Option<Console>,
        conin: OwnedHandle,
        conout: OwnedHandle,
        child: OwnedHandle,
        pid: u32,
    ) -> Arc<Self> {
        Arc::new(Self {
            console: Mutex::new(console),
            conin,
            conout,
            child,
            pid,
            input: Queue::new(),
            output: Queue::new(),
            threads: Mutex::default(),
            frozen: AtomicBool::new(false),
        })
    }

    /// Start or restart the pipe threads. `pending` output is parsed first.
    pub fn thaw(&self, pending: Vec<u8>) -> io::Result<()> {
        for queue in [&self.input, &self.output] {
            let mut s = queue.lock();
            s.stop = false;
            s.closed = false;
            s.discard = false;
            s.told = false;
        }
        {
            let mut out = self.output.lock();
            let later = std::mem::take(&mut out.bytes);
            out.bytes.extend(pending);
            out.bytes.extend(later);
        }
        let started =
            reader_thread(Raw::of(&self.conout), self.output.clone()).and_then(|reader| {
                let mut threads = self.threads.lock().unwrap_or_else(|e| e.into_inner());
                threads.push(reader);
                threads.push(writer_thread(Raw::of(&self.conin), self.input.clone())?);
                Ok(())
            });
        if let Err(e) = started {
            // Both run or neither does. Unread output stays queued.
            self.stop_threads();
            return Err(e);
        }
        self.frozen.store(false, Ordering::Release);
        Ok(())
    }

    pub fn pid(&self) -> u32 {
        self.pid
    }

    /// Whether the session can be handed to another process.
    pub fn transferable(&self) -> bool {
        matches!(
            *self.console.lock().unwrap_or_else(|e| e.into_inner()),
            Some(Console::Owned { .. })
        )
    }

    /// A `Pty` for an alacritty event loop over this session, and a way to
    /// wait until that `Pty` is gone.
    pub fn pty(self: &Arc<Self>) -> io::Result<(Pty, Gone)> {
        let (alive, gone) = mpsc::sync_channel(0);
        Ok((
            Pty {
                watch: Some(Watch::new(Raw::of(&self.child))?),
                reader: Reader(self.output.clone()),
                writer: Writer(self.input.clone()),
                session: self.clone(),
                _alive: alive,
            },
            Gone(gone),
        ))
    }

    /// Mark the session as moving. From now on the event loop's `Pty` leaves
    /// it running when dropped. Call before stopping the event loop.
    pub fn hold(&self) {
        self.frozen.store(true, Ordering::Release);
    }

    /// Abandon a `hold` before the pipes were frozen.
    pub fn unhold(&self) {
        self.frozen.store(false, Ordering::Release);
    }

    /// Stop both pipe threads without losing a byte that reached the pipes.
    /// Call it after `hold` and after the event loop has stopped. Unsent input
    /// in the pipe queue is flushed first. Output that was read but not parsed
    /// is returned for the next owner to parse. Input the event loop had not
    /// yet passed on, and output it held back inside a synchronized update,
    /// went with the loop.
    pub fn freeze(&self, timeout: Duration) -> io::Result<Frozen> {
        debug_assert!(
            self.frozen.load(Ordering::Acquire),
            "hold the session first"
        );
        let deadline = Instant::now() + timeout;
        {
            let mut s = self.input.lock();
            while (!s.bytes.is_empty() || s.busy) && !s.closed {
                let left = deadline.saturating_duration_since(Instant::now());
                if left.is_zero() {
                    return Err(io::Error::new(
                        io::ErrorKind::TimedOut,
                        "A program in a tab is not reading its input",
                    ));
                }
                s = self
                    .input
                    .changed
                    .wait_timeout(s, left)
                    .unwrap_or_else(|e| e.into_inner())
                    .0;
            }
        }
        // A read blocked in ReadFile consumes nothing when cancelled.
        self.stop_threads();
        let pending = std::mem::take(&mut self.output.lock().bytes).into();
        Ok(Frozen { pending })
    }

    /// Duplicate every handle into `target`, which must be a process handle
    /// with PROCESS_DUP_HANDLE access. The session here keeps its own handles
    /// until this process exits, so a failed handoff loses nothing.
    pub fn export(&self, target: HANDLE) -> io::Result<Handles> {
        let console = self.console.lock().unwrap_or_else(|e| e.into_inner());
        let Some(Console::Owned {
            signal,
            reference,
            conhost,
        }) = console.as_ref()
        else {
            return Err(io::Error::other(
                "This Windows build hides a terminal's console. Close it before restarting.",
            ));
        };
        let dup = |owned: &OwnedHandle| duplicate_into(owned.as_handle(), target);
        Ok(Handles {
            conin: dup(&self.conin)?,
            conout: dup(&self.conout)?,
            signal: dup(signal)?,
            reference: dup(reference)?,
            conhost: dup(conhost)?,
            child: dup(&self.child)?,
            pid: self.pid,
        })
    }

    fn resize(&self, size: WindowSize) {
        if let Some(console) = &*self.console.lock().unwrap_or_else(|e| e.into_inner()) {
            console.resize(coord(size));
        }
    }

    /// End the session. The event loop no longer reads output, so the
    /// reader drops it from here on: conhost flushes its last output while
    /// it disconnects, and must never block on a full pipe.
    fn close(&self) {
        {
            let mut s = self.output.lock();
            s.discard = true;
            s.bytes.clear();
        }
        self.output.changed.notify_all();
        let console = self
            .console
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        if let Some(console) = console {
            console.close();
        }
        self.stop_threads();
    }
}

impl Drop for Session {
    /// The pipe threads use raw handle values, so they end before any handle
    /// closes. A session that is not moving and not provisional ends here if
    /// nothing ended it before, for example when starting it failed.
    fn drop(&mut self) {
        if self.frozen.load(Ordering::Acquire) || PROVISIONAL.load(Ordering::Acquire) {
            self.stop_threads();
        } else {
            self.close();
        }
    }
}

/// Check every handle value a predecessor sent before any is owned: none is
/// empty or repeated, the pipes are pipes, the console reference is a
/// character device, the child is the stated process and conhost is a
/// console host.
fn check(h: &Handles) -> io::Result<()> {
    let damaged = || io::Error::other("A terminal handed over is damaged");
    let raw = |v: u64| HANDLE(v as usize as RawHandle);
    let values = [h.conin, h.conout, h.signal, h.reference, h.conhost, h.child];
    let mut seen = HashSet::new();
    if h.pid == 0 || values.iter().any(|&v| !real(raw(v)) || !seen.insert(v)) {
        return Err(damaged());
    }
    // SAFETY: these calls only query the type or process of a handle value.
    // A value that names nothing, or something else, fails them harmlessly.
    let valid = unsafe {
        [h.conin, h.conout, h.signal]
            .iter()
            .all(|&v| GetFileType(raw(v)) == FILE_TYPE_PIPE)
            // The console reference is a handle on the console driver.
            && GetFileType(raw(h.reference)) == FILE_TYPE_CHAR
            && GetProcessId(raw(h.child)) == h.pid
            && GetProcessId(raw(h.conhost)) != 0
            && super::image_name(raw(h.conhost)).is_some_and(|name| {
                name.eq_ignore_ascii_case("conhost.exe")
                    || name.eq_ignore_ascii_case("OpenConsole.exe")
            })
    };
    if valid { Ok(()) } else { Err(damaged()) }
}

pub struct Reader(Arc<Queue>);
pub struct Writer(Arc<Queue>);

impl io::Read for Reader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let mut s = self.0.lock();
        let n = s.bytes.len().min(buf.len());
        let (front, back) = s.bytes.as_slices();
        let first = front.len().min(n);
        buf[..first].copy_from_slice(&front[..first]);
        buf[first..n].copy_from_slice(&back[..n - first]);
        s.bytes.drain(..n);
        if n > 0 {
            self.0.changed.notify_all();
        }
        // Level-triggered: wake the loop again while bytes remain.
        if !s.bytes.is_empty() {
            Queue::post(&mut s, true);
        } else if s.closed {
            s.told = true;
        }
        Ok(n)
    }
}

impl io::Write for Writer {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let mut s = self.0.lock();
        if s.closed {
            return Err(io::ErrorKind::BrokenPipe.into());
        }
        let n = buf.len().min(CAPACITY.saturating_sub(s.bytes.len()));
        s.bytes.extend(&buf[..n]);
        if n > 0 {
            self.0.changed.notify_all();
        }
        Ok(n)
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// The alacritty event loop's view of a session.
pub struct Pty {
    session: Arc<Session>,
    reader: Reader,
    writer: Writer,
    watch: Option<Watch>,
    /// Never used to send. Dropping it tells `Gone` the loop let go.
    _alive: mpsc::SyncSender<()>,
}

/// Reports when an event loop's `Pty` was dropped. The loop's thread drops
/// it as the thread ends, because the loop is never joined: whatever joins a
/// finished thread also drops its result, and dropping a `Pty` can wait for
/// conhost, which must never happen on the paint thread.
pub struct Gone(mpsc::Receiver<()>);

impl Gone {
    /// Wait until the `Pty` is dropped.
    pub fn wait(&self) {
        let _ = self.0.recv();
    }
}

fn keyed(mut event: Event, key: usize) -> Event {
    event.key = key;
    event
}

impl Pty {
    fn interest(&mut self, poller: &Arc<Poller>, event: Event, mode: PollMode) {
        let rw = keyed(event, PTY_READ_WRITE_TOKEN);
        for (queue, readable) in [(&self.session.output, true), (&self.session.input, false)] {
            let mut s = queue.lock();
            s.interest = Some((poller.clone(), rw, mode));
            let ready = if readable {
                !s.bytes.is_empty() || (s.closed && !s.told)
            } else {
                s.bytes.len() < CAPACITY || s.closed
            };
            if ready {
                Queue::post(&mut s, readable);
            }
        }
        if let Some(watch) = &self.watch {
            *watch
                .exit
                .interest
                .lock()
                .unwrap_or_else(|e| e.into_inner()) =
                Some((poller.clone(), keyed(event, PTY_CHILD_EVENT_TOKEN)));
            // The child may have exited before the loop registered.
            if watch
                .exit
                .events
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .is_none()
            {
                let _ = poller.post(CompletionPacket::new(keyed(event, PTY_CHILD_EVENT_TOKEN)));
            }
        }
    }
}

impl EventedReadWrite for Pty {
    type Reader = Reader;
    type Writer = Writer;

    unsafe fn register(
        &mut self,
        poller: &Arc<Poller>,
        event: Event,
        mode: PollMode,
    ) -> io::Result<()> {
        self.interest(poller, event, mode);
        Ok(())
    }
    fn reregister(&mut self, poller: &Arc<Poller>, event: Event, mode: PollMode) -> io::Result<()> {
        self.interest(poller, event, mode);
        Ok(())
    }
    fn deregister(&mut self, _: &Arc<Poller>) -> io::Result<()> {
        for queue in [&self.session.output, &self.session.input] {
            queue.lock().interest = None;
        }
        if let Some(watch) = &self.watch {
            *watch
                .exit
                .interest
                .lock()
                .unwrap_or_else(|e| e.into_inner()) = None;
        }
        Ok(())
    }
    fn reader(&mut self) -> &mut Reader {
        &mut self.reader
    }
    fn writer(&mut self) -> &mut Writer {
        &mut self.writer
    }
}

impl EventedPty for Pty {
    fn next_child_event(&mut self) -> Option<ChildEvent> {
        self.watch.as_ref()?.events.try_recv().ok()
    }
}

impl OnResize for Pty {
    fn on_resize(&mut self, size: WindowSize) {
        self.session.resize(size);
    }
}

/// Duplicate one of this process's handles into `target`, returning the
/// handle value there. The caller tells the target what the value means.
pub fn duplicate_into(source: BorrowedHandle<'_>, target: HANDLE) -> io::Result<u64> {
    let mut out = HANDLE::default();
    // SAFETY: `source` is borrowed and open for the call. `target` is a
    // process handle with PROCESS_DUP_HANDLE access, and the duplicate
    // belongs to that process, so this process never closes it.
    unsafe {
        DuplicateHandle(
            GetCurrentProcess(),
            HANDLE(source.as_raw_handle()),
            target,
            &mut out,
            0,
            false,
            DUPLICATE_SAME_ACCESS,
        )
    }
    .map_err(os)?;
    Ok(out.0 as usize as u64)
}

/// Set while this process holds adopted sessions that the previous Pirogue
/// may still resume, because it has not confirmed the restart yet.
static PROVISIONAL: AtomicBool = AtomicBool::new(false);

/// Mark adopted sessions as provisional (`true`) until the restart is
/// confirmed (`false`). A provisional session is never closed here, so a
/// failing new Pirogue cannot end a program the old one will resume.
pub fn provisional(on: bool) {
    PROVISIONAL.store(on, Ordering::Release);
}

/// Whether adopted sessions are still provisional.
pub fn is_provisional() -> bool {
    PROVISIONAL.load(Ordering::Acquire)
}

impl Drop for Pty {
    fn drop(&mut self) {
        if let Some(watch) = self.watch.take() {
            watch.stop();
        }
        // A frozen session is being handed off or will resume, and a
        // provisional one may still resume elsewhere. Leave both alone.
        if !self.session.frozen.load(Ordering::Acquire) && !PROVISIONAL.load(Ordering::Acquire) {
            self.session.close();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn handed_over_handles_pass_the_type_checks_only_in_their_places() {
        let system = std::env::var_os("SystemRoot").expect("Windows sets SystemRoot");
        let cmd = Path::new(&system).join(r"System32\cmd.exe");
        let size = WindowSize {
            num_lines: 10,
            num_cols: 40,
            cell_width: 8,
            cell_height: 16,
        };
        let args = ["/d".to_string(), "/k".to_string()];
        let env = HashMap::from([("PROMPT".to_string(), "ready$G".to_string())]);
        let session =
            Session::spawn(&cmd, &args, &std::env::temp_dir(), &env, size).expect("cmd starts");
        // conhost can miss the end of a console closed while its client is
        // still starting, and the session then waits five seconds for it.
        // conhost writes before cmd runs, so wait for the prompt itself.
        let start = std::time::Instant::now();
        while !session.output.lock().bytes.contains(&b'>') {
            assert!(start.elapsed() < crate::PATIENCE, "cmd shows a prompt");
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        // Two sets of handles on the same objects, so a value can be replaced
        // by another of its own kind without repeating one.
        let mut owned = Vec::new();
        let mut export = || {
            // SAFETY: the pseudo-handle of this process has every access right.
            let h = session
                .export(unsafe { GetCurrentProcess() })
                .expect("a ConPTY session can be handed over, as tests/handoff.rs needs");
            for v in [h.conin, h.conout, h.signal, h.reference, h.conhost, h.child] {
                // SAFETY: export duplicated each value into this process for
                // this test alone, and nothing else owns it.
                owned.push(unsafe { OwnedHandle::from_raw_handle(v as usize as RawHandle) });
            }
            h
        };
        let (h, other) = (export(), export());
        assert!(check(&h).is_ok());
        type Place = fn(&mut Handles) -> &mut u64;
        let places: [(&str, Place, u64); 6] = [
            ("conin", |h| &mut h.conin, other.conin),
            ("conout", |h| &mut h.conout, other.conout),
            ("signal", |h| &mut h.signal, other.signal),
            ("reference", |h| &mut h.reference, other.reference),
            ("conhost", |h| &mut h.conhost, other.conhost),
            ("child", |h| &mut h.child, other.child),
        ];
        let pipe = |name| ["conin", "conout", "signal"].contains(&name);
        for (name, place, _) in places {
            for (kind, _, value) in places {
                let mut changed = h;
                *place(&mut changed) = value;
                // A pipe passes for any other pipe: nothing tells them apart.
                let same = kind == name || (pipe(kind) && pipe(name));
                assert_eq!(check(&changed).is_ok(), same, "{kind} as {name}");
            }
            for value in [0, h.conin, h.reference, h.conhost] {
                let mut changed = h;
                let was = std::mem::replace(place(&mut changed), value);
                assert_eq!(
                    check(&changed).is_ok(),
                    was == value,
                    "{value:#x} as {name}"
                );
            }
        }
        let mut changed = h;
        changed.pid = std::process::id();
        assert!(check(&changed).is_err(), "another process ID");
    }
}
