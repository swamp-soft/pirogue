//! Restarting Pirogue without stopping the programs in its terminals.
//!
//! The running Pirogue (the source) starts the next one (the target) and
//! hands it every live session over the target's own stdin and stdout:
//!
//! 1. target -> `Reply::Hello` with its protocol version.
//! 2. The source stops each tab, captures its screen and duplicates its
//!    handles straight into the target, then sends the `Manifest`.
//! 3. The target validates everything, adopts the sessions, opens its
//!    windows and paints once, then -> `Reply::Ready`.
//! 4. The source exits without teardown. The target then takes over lane
//!    runs and the launch socket, which the source held until it exited.
//!
//! Until `Ready` arrives the source can resume every session, so a broken
//! build cannot take terminals down. This is the shape of graceful binary
//! upgrades such as nginx's and Envoy's hot restart. Handles go only to a
//! process this Pirogue started, never through the launch socket, and the
//! target is this executable or a build the user picked and confirmed.
use super::{
    Page,
    saved::Saved,
    style::Theme,
    term::handoff::{Departure, TabLayout, TabPlan},
};
use pirogue::{
    files::{clean, invalid, regular},
    job::Job,
    terminal::{Parcel, pty::duplicate_into, snapshot::Snapshot},
};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::{
    collections::HashSet,
    io::{self, Read, Write},
    os::windows::io::{AsHandle, AsRawHandle, FromRawHandle, OwnedHandle},
    panic::AssertUnwindSafe,
    path::{Path, PathBuf},
    process::{Child, ChildStdin, ChildStdout, Command, Stdio},
    sync::mpsc,
    sync::{Arc, Mutex},
    time::Duration,
};
use windows::Win32::{
    Foundation::{HANDLE, WAIT_OBJECT_0},
    System::{
        Console::{GetStdHandle, STD_ERROR_HANDLE, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE},
        Threading::{OpenProcess, PROCESS_SYNCHRONIZE, TerminateProcess, WaitForSingleObject},
    },
};

pub(crate) const PROTOCOL: u16 = 1;
/// A manifest carries every tab's scrollback. Far below this in practice.
const FRAME_LIMIT: usize = 1 << 30;
/// Replies carry a version or a short reason. The new Pirogue can be any
/// build the user names, and stray output from a broken one would otherwise
/// read as a large frame, so replies get a small limit of their own.
const REPLY_LIMIT: usize = 4 << 10;
/// The most of a reply's text that is shown.
const SHOWN: usize = 300;
const HELLO: Duration = Duration::from_secs(20);
/// Sending the manifest. The new Pirogue reads it before anything else.
const SEND: Duration = Duration::from_secs(30);
const READY: Duration = Duration::from_secs(60);

#[derive(Serialize, Deserialize, Debug)]
pub(crate) enum Reply {
    Hello { protocol: u16, version: String },
    Ready,
    Failed(String),
}

#[derive(Serialize, Deserialize)]
pub(crate) struct Manifest {
    pub protocol: u16,
    pub source: u32,
    /// The source's launch lock, duplicated into the target, if it owned
    /// the launch socket. A standalone or `-e` instance did not, so its
    /// successor must not take the socket either.
    pub launch: Option<u64>,
    /// Whether the desktop saves its preferences when it closes.
    pub persist: bool,
    pub windows: Vec<WindowPlan>,
}

#[derive(Serialize, Deserialize)]
pub(crate) struct WindowPlan {
    /// The label from `--title`, if any.
    pub title: Option<String>,
    pub theme: String,
    pub native: bool,
    pub root: PathBuf,
    pub position: Option<[f32; 2]>,
    pub size: Option<[f32; 2]>,
    pub maximized: bool,
    pub layout: TabLayout,
    /// Whether new tabs may use gated OSC 52. Saved preferences only narrow it.
    pub osc52: bool,
    /// What the window would save on exit: page, folders, sorts and views.
    /// Each value is validated again by `Saved::set`.
    pub prefs: Vec<(String, String)>,
    /// QA only: write this capture once the window is back.
    pub shot: Option<PathBuf>,
    pub tabs: Vec<(TabPlan, Parcel)>,
}

impl WindowPlan {
    /// Startup options for the window that receives these tabs.
    pub(crate) fn options(&self) -> crate::Options {
        let root = Some(self.root.clone())
            .filter(|p| p.is_dir())
            .or_else(pirogue::files::home)
            .unwrap_or_else(|| self.root.clone());
        let mut options = crate::Options::at(root);
        options.title = self
            .title
            .as_deref()
            .and_then(|t| crate::session_title(std::ffi::OsStr::new(t)).ok());
        options.theme = Theme::parse(&self.theme).unwrap_or_default();
        options.native_frame = self.native;
        options.osc52 = self.osc52;
        if let Some([w, h]) = self.size.filter(|s| s.iter().all(|v| v.is_finite())) {
            options.size = [w.clamp(560., 8192.), h.clamp(420., 8192.)];
        }
        options.maximized = self.maximized;
        let mut saved = Saved::default();
        for (key, value) in &self.prefs {
            saved.set(key, value);
        }
        // Where the window was, unless that is nowhere sensible.
        options.position = self
            .position
            .filter(|p| p.iter().all(|v| v.is_finite() && v.abs() < 100_000.))
            .map(|p| saved.spot(p.into()));
        options.page = saved
            .get("page")
            .and_then(|name| Page::ALL.into_iter().find(|p| p.name() == name))
            .unwrap_or(Page::Terminal);
        options.saved = Some(saved);
        options
    }

    /// Lane runs to take back once the source has exited.
    pub(crate) fn runs(&self) -> Vec<(String, String)> {
        self.tabs
            .iter()
            .filter_map(|(plan, _)| {
                let (lane, run) = plan.lane.as_ref()?;
                Some((lane.key.clone(), run.clone()?))
            })
            .collect()
    }
}

pub(crate) fn send<T: Serialize>(w: &mut impl Write, value: &T) -> io::Result<()> {
    let bytes = postcard::to_stdvec(value).map_err(io::Error::other)?;
    if bytes.len() > FRAME_LIMIT {
        return Err(invalid("Too much terminal history to hand over"));
    }
    w.write_all(&(bytes.len() as u32).to_le_bytes())?;
    w.write_all(&bytes)?;
    w.flush()
}

/// Read one frame of at most `limit` bytes. The buffer grows with the bytes
/// that actually arrive, never with the length a frame claims.
pub(crate) fn receive<T: DeserializeOwned>(r: &mut impl Read, limit: usize) -> io::Result<T> {
    let mut len = [0u8; 4];
    r.read_exact(&mut len)?;
    let len = u32::from_le_bytes(len) as usize;
    if len > limit {
        return Err(invalid("Restart message too large"));
    }
    let mut bytes = Vec::new();
    r.take(len as u64).read_to_end(&mut bytes)?;
    if bytes.len() != len {
        return Err(io::ErrorKind::UnexpectedEof.into());
    }
    postcard::from_bytes(&bytes).map_err(|_| invalid("Unreadable restart message"))
}

/// Text from the new Pirogue, cleaned and shortened for display.
fn shown(text: &str) -> String {
    clean(text).chars().take(SHOWN).collect()
}

/// Read one reply, giving up after `wait`.
fn reply_within(mut out: ChildStdout, wait: Duration) -> io::Result<(Reply, ChildStdout)> {
    let (tx, rx) = mpsc::sync_channel(1);
    std::thread::Builder::new()
        .name("pirogue-restart-reply".into())
        .spawn(move || {
            let reply = receive::<Reply>(&mut out, REPLY_LIMIT);
            let _ = tx.send(reply.map(|r| (r, out)));
        })?;
    rx.recv_timeout(wait)
        .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "The new Pirogue did not answer"))?
}

/// Ends the new Pirogue if a write to it is still blocked at the deadline,
/// which breaks the pipe and so ends the write. Dropping it disarms it, and
/// once the drop returns no kill can follow: the kill happens under the same
/// lock the drop takes.
struct Watchdog {
    disarmed: Arc<Mutex<bool>>,
    wake: Option<mpsc::Sender<()>>,
    /// The only place a kill can happen. Tests join it after disarming.
    #[cfg(test)]
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Watchdog {
    fn arm(child: &Child, limit: Duration) -> io::Result<Self> {
        let process = child.as_handle().try_clone_to_owned()?;
        let disarmed = Arc::new(Mutex::new(false));
        let (wake, rx) = mpsc::channel::<()>();
        let flag = disarmed.clone();
        let thread = std::thread::Builder::new()
            .name("pirogue-restart-watchdog".into())
            .spawn(move || {
                if rx.recv_timeout(limit) == Err(mpsc::RecvTimeoutError::Timeout) {
                    let disarmed = flag.lock().unwrap_or_else(|e| e.into_inner());
                    if !*disarmed {
                        // SAFETY: `process` is an owned handle to the child
                        // with the access std opened it with, open for the call.
                        unsafe {
                            let _ = TerminateProcess(HANDLE(process.as_raw_handle()), 1);
                        }
                    }
                }
            })?;
        #[cfg(not(test))]
        drop(thread);
        Ok(Self {
            disarmed,
            wake: Some(wake),
            #[cfg(test)]
            thread: Some(thread),
        })
    }
}

impl Drop for Watchdog {
    fn drop(&mut self) {
        *self.disarmed.lock().unwrap_or_else(|e| e.into_inner()) = true;
        self.wake = None;
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Target {
    /// This executable, for example after an update replaced it.
    This,
    /// A newer build the user picked: a folder or its `pirogue.exe`.
    Build(PathBuf),
}

/// Staged builds kept besides the one starting and the one running.
const KEEP_BUILDS: usize = 3;

/// Copy a build into a private folder named by its content hash, with its
/// `piro.exe`. Windows locks a running executable, so running from a copy
/// keeps the original folder free for the next build.
fn stage(path: &Path) -> io::Result<PathBuf> {
    let base = pirogue::state::root()?.join("builds");
    pirogue::state::private(&base, true)?;
    let exe = stage_in(path, &base)?;
    let running = std::env::current_exe().ok();
    prune(
        &base,
        &[exe.parent(), running.as_deref().and_then(Path::parent)],
    );
    Ok(exe)
}

fn stage_in(path: &Path, base: &Path) -> io::Result<PathBuf> {
    // A relative path would depend on whichever folder Pirogue started in.
    if !path.is_absolute() {
        return Err(invalid("Give the full path of the build"));
    }
    let exe = if path.is_dir() {
        path.join("pirogue.exe")
    } else {
        path.to_path_buf()
    };
    if !exe
        .file_name()
        .is_some_and(|n| n.eq_ignore_ascii_case("pirogue.exe"))
    {
        return Err(invalid("Choose a folder or a pirogue.exe"));
    }
    let cli = exe.with_file_name("piro.exe");
    // Hash what is copied, not what was read before, so a build finishing
    // meanwhile can never be staged under another build's name.
    let temp = tempfile::Builder::new()
        .prefix("staging-")
        .tempdir_in(base)?;
    let mut hash = blake3::Hasher::new();
    let mut buf = vec![0; 1 << 16];
    for (from, name) in [(&exe, "pirogue.exe"), (&cli, "piro.exe")] {
        let mut src = regular(from).map_err(|_| {
            invalid("The folder needs both pirogue.exe and piro.exe from the same build")
        })?;
        let mut dst = std::fs::File::create_new(temp.path().join(name))?;
        loop {
            let n = src.read(&mut buf)?;
            if n == 0 {
                break;
            }
            hash.update(&buf[..n]);
            dst.write_all(&buf[..n])?;
        }
    }
    let dir = base.join(&hash.finalize().to_hex()[..20]);
    let complete = |d: &Path| d.join("pirogue.exe").is_file() && d.join("piro.exe").is_file();
    if complete(&dir) {
        // Mark it as recently used. A running copy refuses this, harmlessly.
        if let Ok(f) = std::fs::File::options()
            .write(true)
            .open(dir.join("pirogue.exe"))
        {
            let _ = f.set_modified(std::time::SystemTime::now());
        }
        return Ok(dir.join("pirogue.exe"));
    }
    match std::fs::rename(temp.path(), &dir) {
        Ok(()) => {
            let _ = temp.keep();
            Ok(dir.join("pirogue.exe"))
        }
        // Another restart staged it first.
        Err(_) if complete(&dir) => Ok(dir.join("pirogue.exe")),
        // A damaged folder holds the name. Run from the fresh copy instead.
        Err(_) => Ok(temp.keep().join("pirogue.exe")),
    }
}

/// Remove all but the newest staged builds, except those in `keep`.
fn prune(base: &Path, keep: &[Option<&Path>]) {
    let canonical = |p: &Path| std::fs::canonicalize(p).ok();
    let keep: Vec<_> = keep.iter().flatten().filter_map(|p| canonical(p)).collect();
    let Ok(entries) = std::fs::read_dir(base) else {
        return;
    };
    let mut old: Vec<_> = entries
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
        .filter(|e| canonical(&e.path()).is_none_or(|p| !keep.contains(&p)))
        .filter_map(|e| {
            // Without the program it is a copy being made, or what is left of a deleted build.
            let used = std::fs::metadata(e.path().join("pirogue.exe"))
                .and_then(|m| m.modified())
                .or_else(|_| e.metadata()?.created())
                .ok()?;
            Some((used, e.path()))
        })
        .collect();
    old.sort_by_key(|b| std::cmp::Reverse(b.0));
    for (_, dir) in old.into_iter().skip(KEEP_BUILDS) {
        let _ = remove_unused(&dir);
    }
}

/// Delete a staged build only if none of its files is in use: not running,
/// and no tab running its `piro.exe`. Every file is held exclusively and
/// marked before any is deleted, and the marks are withdrawn if one fails,
/// so an error means that nothing was deleted. The build cannot start meanwhile.
fn remove_unused(dir: &Path) -> io::Result<()> {
    use std::os::windows::fs::OpenOptionsExt;
    use windows::Win32::Storage::FileSystem::{
        DELETE, FILE_DISPOSITION_INFO, FileDispositionInfo, SetFileInformationByHandle,
    };
    let mark = |file: &std::fs::File, delete: bool| {
        let info = FILE_DISPOSITION_INFO {
            DeleteFile: u8::from(delete),
        };
        // SAFETY: `file` is an open handle with DELETE access. `info` is a
        // live, aligned local whose exact size is passed.
        unsafe {
            SetFileInformationByHandle(
                HANDLE(file.as_raw_handle()),
                FileDispositionInfo,
                (&raw const info).cast(),
                size_of::<FILE_DISPOSITION_INFO>() as u32,
            )
        }
        .map_err(io::Error::other)
    };
    let mut held = Vec::new();
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        if !entry.file_type()?.is_file() {
            return Err(invalid("Unexpected contents in a staged build"));
        }
        held.push(
            std::fs::OpenOptions::new()
                .access_mode(DELETE.0)
                .share_mode(0)
                .open(entry.path())?,
        );
    }
    for (i, file) in held.iter().enumerate() {
        // A mapped program image refuses deletion even when no handle is open.
        if let Err(e) = mark(file, true) {
            for done in &held[..i] {
                let _ = mark(done, false);
            }
            return Err(e);
        }
    }
    drop(held);
    // Another program can hold a file in a way that lets it be deleted, as a virus scanner does.
    // The file stays in the folder until that ends, though nothing can open it. The next restart
    // removes the folder then.
    let _ = std::fs::remove_dir(dir);
    Ok(())
}

pub(crate) struct Started {
    child: Child,
    stdin: ChildStdin,
    stdout: ChildStdout,
}

fn start(target: Target) -> io::Result<Started> {
    let elsewhere = matches!(target, Target::Build(_));
    let exe = match target {
        Target::This => std::env::current_exe()?,
        Target::Build(path) => stage(&path)?,
    };
    let mut command = Command::new(&exe);
    // A staged build has no Hogwatch beside it. Point it at the one this
    // Pirogue uses, unless one is configured already.
    if elsewhere
        && std::env::var_os("PIROGUE_HOGWATCH_TUI").is_none()
        && let Ok(hogwatch) = super::monitor::installed()
    {
        command.env("PIROGUE_HOGWATCH_TUI", hogwatch);
    }
    let mut child = command
        .arg("--adopt")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    let (stdin, stdout) = (child.stdin.take().unwrap(), child.stdout.take().unwrap());
    let hello = reply_within(stdout, HELLO);
    let fail = |child: &mut Child, e: io::Error| {
        let _ = child.kill();
        let _ = child.wait();
        Err(e)
    };
    match hello {
        Ok((Reply::Hello { protocol, .. }, stdout)) if protocol == PROTOCOL => Ok(Started {
            child,
            stdin,
            stdout,
        }),
        Ok((Reply::Hello { version, .. }, _)) => fail(
            &mut child,
            invalid(format!(
                "Pirogue {} cannot take over sessions from this version",
                shown(&version)
            )),
        ),
        Ok(_) => fail(&mut child, invalid("The new Pirogue answered out of order")),
        Err(e) => fail(&mut child, e),
    }
}

pub(crate) enum Moved {
    Ready,
    /// The sessions to resume, per window index, and why.
    Failed(String, Vec<(usize, Vec<Departure>)>),
}

/// Pack every stopped tab into the target, send the manifest and wait for
/// the target to confirm. On any failure the target is stopped and every
/// session comes back for the caller to resume.
fn hand_over(
    mut started: Started,
    mut windows: Vec<(usize, WindowPlan, Vec<Departure>)>,
    lock: Option<OwnedHandle>,
    persist: bool,
) -> Moved {
    let target = HANDLE(started.child.as_raw_handle());
    // A panic here must still return every session to be resumed.
    let attempt = std::panic::catch_unwind(AssertUnwindSafe(|| -> io::Result<()> {
        let mut plans = Vec::with_capacity(windows.len());
        for (_, plan, departures) in &mut windows {
            let mut tabs = Vec::with_capacity(departures.len());
            for d in departures.iter_mut() {
                tabs.push((d.plan.clone(), d.out.pack(target)?));
            }
            plans.push(WindowPlan {
                tabs,
                title: plan.title.clone(),
                theme: plan.theme.clone(),
                native: plan.native,
                root: plan.root.clone(),
                position: plan.position,
                size: plan.size,
                maximized: plan.maximized,
                layout: plan.layout,
                osc52: plan.osc52,
                prefs: plan.prefs.clone(),
                shot: plan.shot.clone(),
            });
        }
        // The source keeps its own lock handle until it exits. With this
        // duplicate the lock is never free between the two processes.
        let launch = match &lock {
            Some(h) => Some(duplicate_into(h.as_handle(), target)?),
            None => None,
        };
        let watchdog = Watchdog::arm(&started.child, SEND)?;
        send(
            &mut started.stdin,
            &Manifest {
                protocol: PROTOCOL,
                source: std::process::id(),
                launch,
                persist,
                windows: plans,
            },
        )?;
        drop(watchdog);
        let stdout = started.stdout;
        match reply_within(stdout, READY)? {
            (Reply::Ready, _) => Ok(()),
            (Reply::Failed(why), _) => Err(io::Error::other(shown(&why))),
            _ => Err(invalid("The new Pirogue answered out of order")),
        }
    }));
    let mut result =
        attempt.unwrap_or_else(|_| Err(io::Error::other("The handoff stopped unexpectedly")));
    if result.is_ok() && started.child.try_wait().is_ok_and(|s| s.is_some()) {
        result = Err(io::Error::other("The new Pirogue exited after starting"));
    }
    match result {
        Ok(()) => Moved::Ready,
        Err(e) => {
            let _ = started.child.kill();
            let _ = started.child.wait();
            // Resuming waits for each stopped loop to let go of its PTY. Do
            // that here rather than on the paint thread.
            for (_, _, departures) in &mut windows {
                for d in departures.iter_mut() {
                    d.out.settle();
                }
            }
            Moved::Failed(
                format!("Restart canceled. Your sessions kept running here. {e}"),
                windows.into_iter().map(|(i, _, d)| (i, d)).collect(),
            )
        }
    }
}

/// The source side of a restart in progress, polled by the desktop.
pub(crate) enum Restart {
    Starting {
        job: Job<Started>,
        origin: usize,
    },
    /// The target answered. The desktop stops its tabs next.
    Started {
        started: Started,
        origin: usize,
    },
    Moving {
        job: Job<Moved>,
        origin: usize,
        sessions: usize,
        /// What the worker takes when it starts. If it never starts, every
        /// session is still here to resume.
        unsent: Arc<Mutex<Option<Payload>>>,
    },
}

type Payload = (
    Started,
    Vec<(usize, WindowPlan, Vec<Departure>)>,
    Option<OwnedHandle>,
);

/// What the desktop must do after polling.
pub(crate) enum Step {
    Wait,
    /// The target is up. Stop every tab, then call `move_tabs` or `cancel`.
    Depart,
    /// The target confirmed. Leave without teardown.
    Exit,
    /// Resume these sessions and show the message in the window at `origin`.
    Resume(usize, String, Vec<(usize, Vec<Departure>)>),
}

impl Restart {
    pub(crate) fn begin(target: Target, origin: usize) -> Self {
        Self::Starting {
            job: Job::start("pirogue-restart", move |_| start(target)),
            origin,
        }
    }

    pub(crate) fn message(&self) -> String {
        match self {
            Restart::Starting { .. } | Restart::Started { .. } => {
                "Starting the new Pirogue…".into()
            }
            Restart::Moving { sessions, .. } => format!(
                "Handing {sessions} live {} to the new Pirogue…",
                if *sessions == 1 {
                    "session"
                } else {
                    "sessions"
                }
            ),
        }
    }

    pub(crate) fn poll(&mut self) -> Step {
        match self {
            Restart::Starting { job, origin } => {
                let origin = *origin;
                match job.try_result() {
                    None => Step::Wait,
                    Some(Ok(started)) => {
                        *self = Restart::Started { started, origin };
                        Step::Depart
                    }
                    Some(Err(e)) => Step::Resume(
                        origin,
                        format!("Restart canceled. {}", clean(&e.to_string())),
                        Vec::new(),
                    ),
                }
            }
            Restart::Started { .. } => Step::Depart,
            Restart::Moving {
                job,
                origin,
                unsent,
                ..
            } => match job.try_result() {
                None => Step::Wait,
                Some(Ok(Moved::Ready)) => Step::Exit,
                Some(Ok(Moved::Failed(why, back))) => Step::Resume(*origin, why, back),
                // The worker could not start, so the sessions never left.
                Some(Err(e)) => {
                    let back = unsent
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .take()
                        .map(|(mut started, windows, _)| {
                            let _ = started.child.kill();
                            let _ = started.child.wait();
                            windows.into_iter().map(|(i, _, d)| (i, d)).collect()
                        })
                        .unwrap_or_default();
                    Step::Resume(
                        *origin,
                        format!("Restart canceled. {}", clean(&e.to_string())),
                        back,
                    )
                }
            },
        }
    }

    /// Hand the stopped tabs to the target. Only valid after `Step::Depart`.
    pub(crate) fn move_tabs(
        self,
        windows: Vec<(usize, WindowPlan, Vec<Departure>)>,
        lock: Option<OwnedHandle>,
        persist: bool,
    ) -> Self {
        let Restart::Started { started, origin } = self else {
            unreachable!("tabs move only after the target answered");
        };
        let sessions = windows.iter().map(|w| w.2.len()).sum();
        let unsent = Arc::new(Mutex::new(Some((started, windows, lock))));
        let payload = unsent.clone();
        Restart::Moving {
            job: Job::start("pirogue-restart", move |_| {
                let taken = payload.lock().unwrap_or_else(|e| e.into_inner()).take();
                let (started, windows, lock) =
                    taken.ok_or_else(|| io::Error::other("The restart already moved"))?;
                Ok(hand_over(started, windows, lock, persist))
            }),
            origin,
            sessions,
            unsent,
        }
    }

    /// Stop the target before any tab moved. Returns the origin window.
    pub(crate) fn cancel(self) -> usize {
        match self {
            Restart::Started {
                mut started,
                origin,
            } => {
                let _ = started.child.kill();
                let _ = started.child.wait();
                origin
            }
            Restart::Starting { origin, .. } | Restart::Moving { origin, .. } => origin,
        }
    }
}

/// The previous Pirogue, opened while it waits for `Ready`, so its process
/// ID cannot have been reused yet.
pub(crate) struct Source(OwnedHandle, u32);

impl Source {
    pub(crate) fn open(pid: u32) -> io::Result<Self> {
        // SAFETY: a synchronize-only handle with no pointers involved. It is
        // owned by the returned value and closed on drop.
        let handle =
            unsafe { OpenProcess(PROCESS_SYNCHRONIZE, false, pid) }.map_err(io::Error::other)?;
        // SAFETY: `handle` was just opened by this process and nothing else
        // owns it.
        Ok(Self(unsafe { OwnedHandle::from_raw_handle(handle.0) }, pid))
    }

    /// The previous Pirogue's process ID, to name it to the user.
    pub(crate) fn pid(&self) -> u32 {
        self.1
    }

    /// Whether the source may still be running. While it runs it can resume
    /// the sessions, and if it does it ends this process first, so a wait
    /// that fails must not count as an exit.
    pub(crate) fn running(&self) -> bool {
        // SAFETY: the handle is owned and open. A zero timeout only polls.
        unsafe { WaitForSingleObject(HANDLE(self.0.as_raw_handle()), 0) != WAIT_OBJECT_0 }
    }

    fn value(&self) -> u64 {
        self.0.as_raw_handle() as usize as u64
    }
}

/// Target side: answer the source and read the manifest before any window
/// exists. Every snapshot is checked before any session is adopted, so a
/// damaged manifest is refused while the source can still resume.
pub(crate) fn receive_manifest() -> io::Result<(Manifest, Source)> {
    let mut out = io::stdout().lock();
    send(
        &mut out,
        &Reply::Hello {
            protocol: PROTOCOL,
            version: env!("CARGO_PKG_VERSION").into(),
        },
    )?;
    let manifest: Manifest = receive(&mut io::stdin().lock(), FRAME_LIMIT)?;
    let checked = (|| {
        if manifest.protocol != PROTOCOL || manifest.windows.is_empty() {
            return Err(invalid("Unexpected restart manifest"));
        }
        // Opened first, so its handle value is one the manifest may not reuse.
        let source = Source::open(manifest.source)?;
        distinct(&manifest, source.value())?;
        for window in &manifest.windows {
            for (_, parcel) in &window.tabs {
                Snapshot::decode(&parcel.screen)?;
            }
        }
        Ok(source)
    })();
    match checked {
        Ok(source) => Ok((manifest, source)),
        Err(e) => refuse(&e.to_string()),
    }
}

/// Every handle value in the manifest must be a real value, used once, and
/// none of this process's standard handles or its handle on the source.
/// Pseudo-handles such as the current process or thread are negative. Each
/// terminal checks the kind of its own handles before owning them.
fn distinct(manifest: &Manifest, source: u64) -> io::Result<()> {
    let mut seen = HashSet::from([source]);
    for which in [STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, STD_ERROR_HANDLE] {
        // SAFETY: only reads this process's standard handle values.
        if let Ok(h) = unsafe { GetStdHandle(which) } {
            seen.insert(h.0 as usize as u64);
        }
    }
    let tabs = manifest.windows.iter().flat_map(|w| &w.tabs);
    let values = manifest
        .launch
        .into_iter()
        .chain(tabs.flat_map(|(_, parcel)| {
            let h = &parcel.handles;
            [h.conin, h.conout, h.signal, h.reference, h.conhost, h.child]
        }));
    for value in values {
        if value as i64 <= 0 || !seen.insert(value) {
            return Err(invalid("The restart manifest is damaged"));
        }
    }
    Ok(())
}

/// Tell the source to resume, then leave without running any destructor:
/// dropping an adopted terminal here would end the session it shares.
pub(crate) fn refuse(why: &str) -> ! {
    // The source shows this much, and refuses a reply that is far longer.
    let _ = send(&mut io::stdout().lock(), &Reply::Failed(shown(why)));
    std::process::exit(1)
}

/// Tell the source to exit. If it can no longer hear that but is still
/// running, it will resume the sessions, so this process must let them go.
/// If it is gone, this process is their only owner and keeps them.
pub(crate) fn confirm(source: &Source) {
    if send(&mut io::stdout().lock(), &Reply::Ready).is_err() && source.running() {
        refuse("The previous Pirogue stopped waiting");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_round_trip_and_reject_garbage() {
        let mut buf = Vec::new();
        send(
            &mut buf,
            &Reply::Hello {
                protocol: PROTOCOL,
                version: "9.9".into(),
            },
        )
        .unwrap();
        send(&mut buf, &Reply::Ready).unwrap();
        let mut r = &buf[..];
        assert!(matches!(
            receive::<Reply>(&mut r, REPLY_LIMIT).unwrap(),
            Reply::Hello {
                protocol: PROTOCOL,
                ..
            }
        ));
        assert!(matches!(
            receive::<Reply>(&mut r, REPLY_LIMIT).unwrap(),
            Reply::Ready
        ));
        let mut huge = &(u32::MAX.to_le_bytes())[..];
        assert!(receive::<Reply>(&mut huge, FRAME_LIMIT).is_err());
        let mut short = &buf[..3];
        assert!(receive::<Reply>(&mut short, REPLY_LIMIT).is_err());
        // A reply that claims more than it sends, or more than a reply may
        // hold, is refused without reserving what it claims.
        let mut claims = ((1u32 << 20).to_le_bytes()).to_vec();
        claims.extend([0; 16]);
        assert!(receive::<Reply>(&mut &claims[..], FRAME_LIMIT).is_err());
        assert!(receive::<Reply>(&mut &claims[..], REPLY_LIMIT).is_err());
        let mut long = Vec::new();
        send(&mut long, &Reply::Failed("x".repeat(REPLY_LIMIT))).unwrap();
        assert!(receive::<Reply>(&mut &long[..], REPLY_LIMIT).is_err());
        assert_eq!(shown(&"y".repeat(5000)).chars().count(), SHOWN);
    }

    fn ping(seconds: u32) -> Child {
        let system = std::env::var_os("SystemRoot").expect("Windows sets SystemRoot");
        Command::new(Path::new(&system).join(r"System32\PING.EXE"))
            .args(["-n", &seconds.to_string(), "127.0.0.1"])
            .stdout(Stdio::null())
            .spawn()
            .unwrap()
    }

    #[test]
    fn the_watchdog_ends_a_stuck_target_and_nothing_once_disarmed() {
        let mut stuck = ping(30);
        let dog = Watchdog::arm(&stuck, Duration::from_millis(200)).unwrap();
        let status = stuck.wait().unwrap();
        assert_eq!(status.code(), Some(1), "ended by the watchdog");
        drop(dog);
        // Disarmed long before its limit. Once its thread has ended, nothing
        // can end the target any more.
        let mut fine = ping(30);
        let mut dog = Watchdog::arm(&fine, Duration::from_secs(60)).unwrap();
        let thread = dog.thread.take().unwrap();
        drop(dog);
        thread.join().unwrap();
        assert!(
            fine.try_wait().unwrap().is_none(),
            "a disarmed watchdog never fires"
        );
        let _ = fine.kill();
        let _ = fine.wait();
    }

    fn manifest(launch: Option<u64>, tabs: &[[u64; 6]]) -> Manifest {
        let tabs = tabs
            .iter()
            .map(|h| {
                let plan = TabPlan {
                    name: "t".into(),
                    color: None,
                    profile: pirogue::terminal::Profile::Piro,
                    root: PathBuf::from(r"C:\"),
                    monitor: None,
                    osc52: false,
                    lane: None,
                    files: Vec::new(),
                    compose: String::new(),
                    active: false,
                };
                let parcel = Parcel {
                    handles: pirogue::terminal::pty::Handles {
                        conin: h[0],
                        conout: h[1],
                        signal: h[2],
                        reference: h[3],
                        conhost: h[4],
                        child: h[5],
                        pid: 1,
                    },
                    screen: Vec::new(),
                    pending: Vec::new(),
                    session: String::new(),
                };
                (plan, parcel)
            })
            .collect();
        Manifest {
            protocol: PROTOCOL,
            source: 1,
            launch,
            persist: false,
            windows: vec![WindowPlan {
                title: None,
                theme: String::new(),
                native: false,
                root: PathBuf::from(r"C:\"),
                position: None,
                size: None,
                maximized: false,
                layout: TabLayout {
                    points: 14.,
                    pair: None,
                },
                osc52: false,
                prefs: Vec::new(),
                shot: None,
                tabs,
            }],
        }
    }

    #[test]
    fn a_window_returns_to_its_place_with_the_scale_it_was_measured_at() {
        let mut plan = manifest(None, &[]).windows.remove(0);
        plan.position = Some([1346., 100.]);
        plan.prefs = vec![("scale".into(), "1.5".into())];
        let spot = plan.options().position.unwrap();
        assert_eq!(
            (spot.corner.x, spot.corner.y, spot.scale),
            (1346., 100., 1.5)
        );
        plan.position = Some([f32::INFINITY, 0.]);
        assert_eq!(plan.options().position, None);
    }

    #[test]
    fn handle_values_are_real_and_used_once() {
        // Far above this process's own handles, which `distinct` also
        // refuses: a test runner's redirected output can use small values.
        let at = |v: u64| 0x7f00_0000 + v;
        let source = at(0x9000);
        let one = [0x100, 0x104, 0x108, 0x10c, 0x110, 0x114].map(at);
        let two = [0x200, 0x204, 0x208, 0x20c, 0x210, 0x214].map(at);
        assert!(distinct(&manifest(Some(at(0x300)), &[one, two]), source).is_ok());
        // Repeated within a tab, across tabs, with the launch lock, the
        // source handle, zero, INVALID_HANDLE_VALUE and the current thread.
        let mut repeated = one;
        repeated[3] = repeated[0];
        for (launch, tabs) in [
            (None, vec![repeated]),
            (None, vec![one, one]),
            (Some(one[2]), vec![one]),
            (Some(source), vec![two]),
            (Some(0), vec![one]),
            (Some(u64::MAX), vec![one]),
            (
                None,
                vec![[one[0], one[1], one[2], u64::MAX - 1, one[4], one[5]]],
            ),
        ] {
            assert!(
                distinct(&manifest(launch, &tabs), source).is_err(),
                "{launch:?} {tabs:x?}"
            );
        }
    }

    #[test]
    fn staging_needs_both_executables_and_dedupes_by_content() {
        let base = tempfile::tempdir().unwrap();
        let build = tempfile::tempdir().unwrap();
        let (b, dir) = (base.path(), build.path());
        assert!(stage_in(dir, b).is_err());
        assert!(stage_in(&dir.join("other.exe"), b).is_err());
        std::fs::write(dir.join("pirogue.exe"), b"desktop one").unwrap();
        assert!(stage_in(dir, b).is_err(), "piro.exe is required");
        std::fs::write(dir.join("piro.exe"), b"cli one").unwrap();
        let first = stage_in(dir, b).unwrap();
        assert_eq!(std::fs::read(&first).unwrap(), b"desktop one");
        assert_eq!(
            std::fs::read(first.with_file_name("piro.exe")).unwrap(),
            b"cli one"
        );
        assert_eq!(stage_in(&dir.join("pirogue.exe"), b).unwrap(), first);
        std::fs::write(dir.join("piro.exe"), b"cli two").unwrap();
        let second = stage_in(dir, b).unwrap();
        assert_ne!(second, first);
        // Only the two staged folders remain; no temporary copies linger.
        assert_eq!(std::fs::read_dir(b).unwrap().count(), 2);
    }

    /// Wait for something that a virus scanner can put off, by holding a file that was just written
    /// or started.
    fn until(mut done: impl FnMut() -> bool) {
        let start = std::time::Instant::now();
        while !done() {
            assert!(start.elapsed() < pirogue::PATIENCE);
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// Delete a build, which may take several attempts, but never leaves half of one.
    fn delete(dir: &Path) {
        until(|| {
            let result = remove_unused(dir);
            if let Err(e) = &result {
                let left = ["pirogue.exe", "piro.exe"].map(|name| dir.join(name).exists());
                assert_eq!(left, [true; 2], "{e}");
            }
            result.is_ok()
        });
    }

    #[test]
    fn pruning_keeps_new_running_and_busy_builds() {
        let base = tempfile::tempdir().unwrap();
        let b = base.path();
        let mut dirs = Vec::new();
        for i in 0..6 {
            let d = b.join(format!("build{i}"));
            std::fs::create_dir(&d).unwrap();
            for name in ["pirogue.exe", "piro.exe"] {
                let f = std::fs::File::create(d.join(name)).unwrap();
                f.set_modified(std::time::SystemTime::now() + Duration::from_secs(1_000 + i))
                    .unwrap();
            }
            dirs.push(d);
        }
        // build0 is "running", build1 has a file in use, build5..3 are newest.
        let busy = std::fs::File::open(dirs[1].join("piro.exe")).unwrap();
        // An old unused build goes.
        until(|| {
            prune(b, &[Some(&dirs[0])]);
            !dirs[2].exists()
        });
        assert!(dirs[0].join("pirogue.exe").exists(), "the running build");
        assert!(dirs[1].join("piro.exe").exists() && dirs[1].join("pirogue.exe").exists());
        assert!(
            dirs[3..].iter().all(|d| d.join("pirogue.exe").exists()),
            "the newest builds stay"
        );
        drop(busy);
        until(|| {
            prune(b, &[Some(&dirs[0])]);
            !dirs[1].exists()
        });
    }

    #[test]
    fn a_deleted_build_goes_once_no_program_looks_at_its_files() {
        use std::os::windows::fs::{FileTimesExt, OpenOptionsExt};
        let base = tempfile::tempdir().unwrap();
        let build = |name: &str| {
            let d = base.path().join(name);
            std::fs::create_dir(&d).unwrap();
            for name in ["pirogue.exe", "piro.exe"] {
                std::fs::write(d.join(name), b"").unwrap();
            }
            d
        };
        let old = build("old");
        // This much access doesn't keep a file from being deleted.
        let look = std::fs::OpenOptions::new()
            .access_mode(windows::Win32::Storage::FileSystem::FILE_READ_ATTRIBUTES.0)
            .open(old.join("pirogue.exe"))
            .unwrap();
        delete(&old);
        assert!(!old.join("piro.exe").exists());
        drop(look);
        // Deleting its files changed the folder just now, but the build is older than the others.
        let ago = |s| std::time::SystemTime::now() - Duration::from_secs(s);
        std::fs::OpenOptions::new()
            .access_mode(windows::Win32::Storage::FileSystem::FILE_WRITE_ATTRIBUTES.0)
            .custom_flags(windows::Win32::Storage::FileSystem::FILE_FLAG_BACKUP_SEMANTICS.0)
            .open(&old)
            .unwrap()
            .set_times(std::fs::FileTimes::new().set_created(ago(1_000)))
            .unwrap();
        let new: Vec<_> = (0..KEEP_BUILDS).map(|i| build(&i.to_string())).collect();
        for d in &new {
            let f = std::fs::File::options()
                .write(true)
                .open(d.join("pirogue.exe"))
                .unwrap();
            f.set_modified(ago(500)).unwrap();
        }
        until(|| {
            prune(base.path(), &[]);
            !old.exists()
        });
        assert!(new.iter().all(|d| d.join("pirogue.exe").exists()));
    }

    #[test]
    fn a_running_build_is_never_partly_deleted() {
        // A running program has no open file handle, only a mapped image.
        let base = tempfile::tempdir().unwrap();
        let d = base.path().join("build");
        std::fs::create_dir(&d).unwrap();
        std::fs::write(d.join("piro.exe"), b"cli").unwrap();
        let system = std::env::var_os("SystemRoot").expect("Windows sets SystemRoot");
        let ping = std::path::Path::new(&system).join(r"System32\PING.EXE");
        std::fs::copy(ping, d.join("pirogue.exe")).unwrap();
        let mut child = std::process::Command::new(d.join("pirogue.exe"))
            .args(["-n", "30", "127.0.0.1"])
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap();
        // Windows maps the image before the process is created, so the
        // build is in use as soon as spawn returns.
        let busy = remove_unused(&d);
        let _ = child.kill();
        child.wait().unwrap();
        assert!(busy.is_err());
        assert!(d.join("pirogue.exe").exists() && d.join("piro.exe").exists());
        // Once nothing runs from it, the build goes.
        delete(&d);
        until(|| {
            let _ = remove_unused(&d);
            !d.exists()
        });
    }
}
