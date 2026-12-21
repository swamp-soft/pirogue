//! A live shell moves between two processes. This test process starts the
//! shell and hands it to a second copy of itself over that copy's stdin, as
//! a restarting Pirogue hands sessions to its successor. The copy must show
//! the restored screen, run a new command in the same shell process and
//! close it. A second test abandons a handoff and resumes the original.
#![cfg(windows)]

use pirogue::terminal::{Palette, Parcel, Size, Terminal};
use std::{
    io::{Read, Write},
    os::windows::io::AsRawHandle,
    path::Path,
    process::{Command, Stdio},
    time::{Duration, Instant},
};
use windows::Win32::{
    Foundation::{CloseHandle, ERROR_PIPE_CONNECTED, HANDLE, WAIT_OBJECT_0, WAIT_TIMEOUT},
    Storage::FileSystem::{FILE_FLAG_FIRST_PIPE_INSTANCE, PIPE_ACCESS_OUTBOUND},
    System::{
        Pipes::{
            ConnectNamedPipe, CreateNamedPipeW, GetNamedPipeClientProcessId,
            PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE,
        },
        Threading::{OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject},
    },
};

const ROLE: &str = "PIROGUE_HANDOFF_ROLE";

fn palette() -> Palette {
    Palette::new([0; 16], 0xffffff, 0, 0xffffff)
}

fn wait(term: &mut Terminal, check: impl Fn(&Terminal) -> bool, reason: &str) {
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(15) {
        term.refresh();
        if check(term) {
            return;
        }
        std::thread::sleep(Duration::from_millis(30));
    }
    panic!("Timed out waiting for {reason}. Closed = {}", term.exited());
}

fn lines(term: &Terminal, text: &str) -> bool {
    term.display.text().lines().any(|l| l.trim() == text)
}

fn shell(dir: &Path) -> Terminal {
    pirogue::initialize_process().unwrap();
    let (tx, _rx) = crossbeam_channel::bounded(1);
    let mut term = Terminal::start(
        Path::new(env!("CARGO_BIN_EXE_piro")),
        vec!["shell".into()],
        dir,
        Size::new(90, 24, 8, 16),
        palette(),
        tx,
    )
    .unwrap();
    wait(&mut term, |t| t.display.text().contains(" >"), "prompt");
    term.type_bytes(b"echo before''handoff\r".to_vec());
    wait(&mut term, |t| lines(t, "beforehandoff"), "first command");
    term
}

/// A process held open from while it is known to run, so its ID can be
/// reused by another process without the checks noticing.
struct Process(HANDLE);

impl Process {
    fn open(pid: u32) -> Self {
        // SAFETY: a synchronize-only handle that this value owns and closes once.
        Self(unsafe { OpenProcess(PROCESS_SYNCHRONIZE, false, pid) }.unwrap())
    }
    fn running(&self) -> bool {
        // SAFETY: the handle is open for this value's lifetime.
        unsafe { WaitForSingleObject(self.0, 0) == WAIT_TIMEOUT }
    }
    fn ends_within(&self, limit: Duration) -> bool {
        let ms = u32::try_from(limit.as_millis()).unwrap();
        // SAFETY: as above.
        unsafe { WaitForSingleObject(self.0, ms) == WAIT_OBJECT_0 }
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        // SAFETY: the handle came from OpenProcess and is closed only here.
        let _ = unsafe { CloseHandle(self.0) };
    }
}

/// A one-way pipe that a shell command reads a line from. Returns its name
/// and, once a command opens it, the reading process and the pipe.
fn gate() -> (
    String,
    std::sync::mpsc::Receiver<Option<(u32, std::fs::File)>>,
) {
    use std::os::windows::io::FromRawHandle;
    let mut seed = [0u8; 8];
    getrandom::fill(&mut seed).unwrap();
    let name = format!(r"\\.\pipe\pirogue-test-{:016x}", u64::from_ne_bytes(seed));
    let wide: Vec<u16> = name.encode_utf16().chain([0]).collect();
    // SAFETY: the name is NUL-terminated and outlives the call. The new
    // handle is checked, then owned by the File below. Only programs on this
    // computer can open the pipe.
    let pipe = unsafe {
        let handle = CreateNamedPipeW(
            windows::core::PCWSTR(wide.as_ptr()),
            PIPE_ACCESS_OUTBOUND | FILE_FLAG_FIRST_PIPE_INSTANCE,
            PIPE_TYPE_BYTE | PIPE_REJECT_REMOTE_CLIENTS,
            1,
            4096,
            4096,
            0,
            None,
        );
        assert!(!handle.is_invalid(), "{}", std::io::Error::last_os_error());
        std::fs::File::from_raw_handle(handle.0)
    };
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let handle = HANDLE(pipe.as_raw_handle());
        // SAFETY: `pipe` owns the handle and lives through both calls. The
        // process ID is written to a local.
        let reader = unsafe {
            let connected = ConnectNamedPipe(handle, None);
            let mut pid = 0;
            (connected.is_ok()
                || connected.is_err_and(|e| e.code() == ERROR_PIPE_CONNECTED.to_hresult()))
            .then(|| {
                GetNamedPipeClientProcessId(handle, &mut pid)
                    .ok()
                    .map(|()| pid)
            })
            .flatten()
        };
        let _ = tx.send(reader.map(|pid| (pid, pipe)));
    });
    (name, rx)
}

fn frame(out: &mut impl Write, bytes: &[u8]) {
    out.write_all(&(bytes.len() as u32).to_le_bytes()).unwrap();
    out.write_all(bytes).unwrap();
    out.flush().unwrap();
}

#[test]
fn a_live_shell_moves_to_another_process() {
    if std::env::var_os(ROLE).is_some() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let mut term = shell(dir.path());
    let pid = term.child_pid().unwrap();
    let shell_process = Process::open(pid);
    let mut copy = Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "handoff_target",
            "--nocapture",
            "--test-threads=1",
        ])
        .env(ROLE, "target")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()
        .unwrap();
    let mut out = term.begin_handoff().unwrap();
    let parcel = out.pack(HANDLE(copy.as_raw_handle())).unwrap();
    frame(
        copy.stdin.as_mut().unwrap(),
        &postcard::to_stdvec(&parcel).unwrap(),
    );
    // The successor owns the session now. Releasing ours must not end it.
    drop(out);
    drop(term);
    assert!(
        shell_process.running(),
        "the shell outlived its first owner's handles"
    );
    frame(copy.stdin.as_mut().unwrap(), b"released");
    let mut report = String::new();
    copy.stdout
        .take()
        .unwrap()
        .read_to_string(&mut report)
        .unwrap();
    assert!(copy.wait().unwrap().success(), "{report}");
    assert!(report.contains(&format!("adopted pid {pid}")), "{report}");
    assert!(report.contains("restored screen"), "{report}");
    assert!(report.contains("first owner released"), "{report}");
    assert!(report.contains("new command ran"), "{report}");
    assert!(report.contains("closed"), "{report}");
    assert!(
        shell_process.ends_within(Duration::from_secs(15)),
        "closing the adopted tab ends the shell"
    );
}

/// Runs only as the second process of the test above.
#[test]
fn handoff_target() {
    if std::env::var(ROLE).as_deref() != Ok("target") {
        return;
    }
    let mut stdin = std::io::stdin().lock();
    let mut len = [0u8; 4];
    stdin.read_exact(&mut len).unwrap();
    let mut bytes = vec![0; u32::from_le_bytes(len) as usize];
    stdin.read_exact(&mut bytes).unwrap();
    let parcel: Parcel = postcard::from_bytes(&bytes).unwrap();
    let (tx, _rx) = crossbeam_channel::bounded(1);
    // SAFETY: the parent duplicated these handles into this process for us.
    let mut term = unsafe { Terminal::adopt(parcel, palette(), tx, true) }.unwrap();
    println!("adopted pid {}", term.child_pid().unwrap());
    wait(&mut term, |t| lines(t, "beforehandoff"), "restored screen");
    println!("restored screen");
    stdin.read_exact(&mut len).unwrap();
    let mut note = vec![0; u32::from_le_bytes(len) as usize];
    stdin.read_exact(&mut note).unwrap();
    assert_eq!(note, b"released");
    println!("first owner released");
    // As the desktop does once the old Pirogue confirmed it will not resume.
    term.activate().unwrap();
    term.type_bytes(b"echo after''handoff\r".to_vec());
    wait(&mut term, |t| lines(t, "afterhandoff"), "new command");
    println!("new command ran");
    term.type_bytes(b"exit\r".to_vec());
    wait(&mut term, Terminal::exited, "shell exit");
    println!("closed");
}

#[test]
fn an_abandoned_handoff_resumes_the_original() {
    if std::env::var_os(ROLE).is_some() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let mut term = shell(dir.path());
    let pid = term.child_pid().unwrap();
    // A successor that dies before anything reaches it.
    let system = std::env::var_os("SystemRoot").expect("Windows sets SystemRoot");
    let mut dead = Command::new(Path::new(&system).join(r"System32\cmd.exe"))
        .args(["/d", "/c", "exit", "3"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    assert_eq!(dead.wait().unwrap().code(), Some(3));
    // A command that prints once the test releases it. Its opening the pipe
    // shows it runs, so the session can freeze with it waiting.
    let (name, opened) = gate();
    term.type_bytes(format!("cmd /d /c \"set /p x=<{name} & echo still here\"\r").into_bytes());
    let (reader, mut pipe) = opened
        .recv_timeout(Duration::from_secs(15))
        .expect("the command opens the pipe")
        .expect("the pipe reports its reader");
    let reader = Process::open(reader);
    let mut out = term.begin_handoff().unwrap();
    assert!(
        out.pack(HANDLE(dead.as_raw_handle())).is_err(),
        "a process that has ended takes no handles"
    );
    // The command prints and exits while the session is frozen.
    pipe.write_all(b"go\r\n").unwrap();
    drop(pipe);
    assert!(
        reader.ends_within(Duration::from_secs(15)),
        "the released command ends"
    );
    term.resume(out).unwrap();
    wait(
        &mut term,
        |t| lines(t, "still here"),
        "output written while frozen",
    );
    assert!(lines(&term, "beforehandoff"));
    assert_eq!(term.child_pid(), Some(pid));
    term.type_bytes(b"exit\r".to_vec());
    wait(&mut term, Terminal::exited, "shell exit");
}
