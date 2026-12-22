//! Per-installation, per-login launch routing. Keep all live PTYs inside
//! one native host. Only bounded, typed launch requests cross this socket.
//! This listener cannot attach to another process or run arbitrary programs.
mod peer;
mod wire;
use crate::Options;
use crossbeam_channel::{Receiver, Sender, bounded};
use eframe::egui::{Context, ViewportId};
use interprocess::{
    ConnectWaitMode,
    local_socket::{
        ConnectOptions, GenericNamespaced, Listener, ListenerNonblockingMode, ListenerOptions,
        Stream, prelude::*,
    },
};
use pirogue::{
    files::{read_limited, regular, replace},
    state,
};
use std::{
    io::{self, Read, Write},
    path::{Path, PathBuf},
    thread,
    time::{Duration, Instant},
};
use wire::Request;

const MAX: usize = 32 * 1024;
const WAIT: Duration = Duration::from_secs(3);
/// Tests that do not exercise expiry wait this long instead, so a stalled
/// runner delays them but never turns the pause into a protocol failure.
#[cfg(test)]
const PATIENT: Duration = Duration::from_secs(60);
const ROOT: ViewportId = ViewportId::ROOT;

pub enum Route {
    Sent,
    Native(Option<Host>),
}
pub struct Host {
    _lease: Lease,
    listener: Listener,
}
pub struct Inbox {
    _lease: Lease,
    requests: Receiver<Incoming>,
}
pub struct Incoming {
    pub options: Options,
    pub origin: Option<String>,
    deadline: Instant,
    answer: Sender<bool>,
}
impl Incoming {
    pub fn take(self) -> Option<(Options, Option<String>, Sender<bool>)> {
        (Instant::now() < self.deadline).then_some((self.options, self.origin, self.answer))
    }
}

struct Lease {
    _file: state::Locked,
    ticket: PathBuf,
}

impl Drop for Lease {
    fn drop(&mut self) {
        // The private endpoint is ephemeral. The kernel releases our lock
        // even after a hard exit. The next owner replaces a stale ticket.
        let _ = std::fs::remove_file(&self.ticket);
    }
}

pub fn route(opts: &Options) -> io::Result<Route> {
    // Exec keeps the caller's full environment and process lifetime.
    // Never forward executable arguments, worker protocols or capture paths.
    if opts.shot.is_some() || opts.launch.standalone || opts.command.is_some() {
        return Ok(Route::Native(None));
    }
    let Ok((path, key)) = namespace() else {
        return Ok(Route::Native(None));
    };
    let lock = path.join(format!("{key}.lock"));
    let ticket = path.join(format!("{key}.endpoint"));
    let start = Instant::now();
    loop {
        match state::lock(&lock) {
            Ok(Some(file)) => {
                let lease = Lease {
                    _file: file,
                    ticket,
                };
                return Ok(Route::Native(bind(lease).ok()));
            }
            Err(_) => return Ok(Route::Native(None)),
            Ok(None) => {}
        }
        if let Ok((socket, pid)) = connect(&ticket) {
            peer::verify(&socket, Some(pid))?;
            return forward(socket, opts, WAIT).map(|()| Route::Sent);
        }
        if start.elapsed() > WAIT {
            return Err(io::Error::other(
                "The open Pirogue instance is busy. Retry or use --standalone.",
            ));
        }
        thread::sleep(Duration::from_millis(20));
    }
}

fn namespace() -> io::Result<(PathBuf, String)> {
    let base = state::root()?;
    state::private(&base, true)?;
    let path = base.join("windows");
    state::private(&path, true)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if std::fs::symlink_metadata(&path)?.mode() & 0o077 != 0 {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
    }
    let exe = std::env::current_exe()?.canonicalize()?;
    let meta = exe.metadata()?;
    let scope = format!(
        "pirogue-v1-{}-{}-{}-{:?}",
        env!("CARGO_PKG_VERSION"),
        peer::scope()?,
        meta.len(),
        meta.modified()?
    );
    let mut h = blake3::Hasher::new();
    h.update(scope.as_bytes());
    h.update(exe.as_os_str().as_encoded_bytes());
    Ok((path, h.finalize().to_hex()[..24].to_owned()))
}

fn bind(lease: Lease) -> io::Result<Host> {
    let mut bytes = [0; 16];
    getrandom::fill(&mut bytes).map_err(|_| io::Error::other("No endpoint entropy"))?;
    let id = format!("piro-{:032x}", u128::from_ne_bytes(bytes));
    let listener = ListenerOptions::new()
        .name(id.as_str().to_ns_name::<GenericNamespaced>()?)
        .nonblocking(ListenerNonblockingMode::Stream)
        .create_sync()?;
    let mut temp = tempfile::NamedTempFile::new_in(lease.ticket.parent().unwrap())?;
    write!(temp, "{} {id}", std::process::id())?;
    replace(temp, &lease.ticket)?;
    Ok(Host {
        _lease: lease,
        listener,
    })
}

fn connect(ticket: &Path) -> io::Result<(Stream, u32)> {
    let bad = || io::Error::from(io::ErrorKind::InvalidData);
    let raw = read_limited(regular(ticket)?, 80)?;
    let (pid, id) = std::str::from_utf8(&raw)
        .map_err(|_| bad())?
        .split_once(' ')
        .ok_or_else(bad)?;
    let pid = pid.parse::<u32>().ok().filter(|p| *p > 0).ok_or_else(bad)?;
    if !id
        .strip_prefix("piro-")
        .is_some_and(|s| s.len() == 32 && s.bytes().all(|b| b.is_ascii_hexdigit()))
    {
        return Err(bad());
    }
    let socket = ConnectOptions::new()
        .name(id.to_ns_name::<GenericNamespaced>()?)
        .wait_mode(ConnectWaitMode::Timeout(Duration::from_millis(300)))
        .nonblocking_stream(true)
        .connect_sync()?;
    Ok((socket, pid))
}

// Named pipes do not have SO_RCVTIMEO. Use nonblocking reads and writes on
// both platforms, with one absolute deadline even for a trickle of bytes.
fn transfer(
    deadline: Instant,
    n: usize,
    mut op: impl FnMut(usize) -> io::Result<usize>,
) -> io::Result<()> {
    let mut i = 0;
    while i < n {
        if Instant::now() >= deadline {
            return Err(io::ErrorKind::TimedOut.into());
        }
        match op(i) {
            Ok(0) => return Err(io::ErrorKind::UnexpectedEof.into()),
            Ok(sent) => i += sent,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e)
                if e.kind() == io::ErrorKind::WouldBlock
                    || (cfg!(windows) && e.raw_os_error() == Some(232)) =>
            {
                thread::sleep(Duration::from_millis(3))
            }
            Err(e) => return Err(e),
        }
    }
    Ok(())
}
fn send(mut s: &Stream, data: &[u8], deadline: Instant) -> io::Result<()> {
    transfer(deadline, data.len(), |i| s.write(&data[i..]))
}
#[cfg(windows)]
fn available(s: &Stream) -> io::Result<usize> {
    use std::os::windows::io::{AsHandle, AsRawHandle};
    use windows::Win32::{Foundation::HANDLE, System::Pipes::PeekNamedPipe};
    let pipe = match s {
        Stream::NamedPipe(pipe) => pipe,
        #[allow(unreachable_patterns)]
        _ => return Err(io::ErrorKind::InvalidInput.into()),
    };
    let mut count = 0;
    // SAFETY: the connection keeps the handle live. Ask only for the byte
    // count in the server-owned queue. There is exactly one reader.
    unsafe {
        PeekNamedPipe(
            HANDLE(pipe.as_handle().as_raw_handle()),
            None,
            0,
            None,
            Some(&mut count),
            None,
        )
    }
    .map_err(io::Error::other)?;
    if count == 0 {
        Err(io::ErrorKind::WouldBlock.into())
    } else {
        Ok(count as usize)
    }
}
fn receive(mut s: &Stream, data: &mut [u8], deadline: Instant) -> io::Result<()> {
    transfer(deadline, data.len(), |i| {
        // PIPE_NOWAIT may report an empty connected pipe as ERROR_NO_DATA,
        // which maps to EOF in Rust. Distinguish it from an actual exit.
        #[cfg(windows)]
        let n = available(s)?.min(data.len() - i);
        #[cfg(unix)]
        let n = data.len() - i;
        s.read(&mut data[i..i + n])
    })
}

fn forward(socket: Stream, opts: &Options, wait: Duration) -> io::Result<()> {
    let data = serde_json::to_vec(&Request::capture(opts))?;
    if data.len() > MAX {
        return Err(io::Error::other(
            "Launch request too long. Use --standalone.",
        ));
    }
    let deadline = Instant::now() + wait;
    send(&socket, &(data.len() as u32).to_le_bytes(), deadline)
        .map_err(|e| io::Error::other(format!("Cannot send launch header ({e})")))?;
    send(&socket, &data, deadline)
        .map_err(|e| io::Error::other(format!("Cannot send launch request ({e})")))?;
    let mut reply = [0u8];
    receive(&socket, &mut reply, deadline).map_err(|_| {
        io::Error::other("No launch confirmation. Check the open Pirogue window before retrying.")
    })?;
    if reply[0] == 1 {
        Ok(())
    } else {
        Err(io::Error::other(
            "Pirogue is busy or full. Complete the open dialog or use --new-window.",
        ))
    }
}

impl Host {
    pub fn start(self, ctx: Context) -> io::Result<Inbox> {
        let (tx, requests) = bounded(4);
        let listener = self.listener;
        thread::Builder::new()
            .name("pirogue-launch".into())
            .spawn(move || {
                for stream in listener.incoming() {
                    match stream {
                        Ok(socket) => {
                            // A rejected client must not stop the listener or
                            // write untrusted launch data into application logs.
                            let _ = accept(socket, &ctx, &tx, WAIT);
                        }
                        Err(e)
                            if matches!(
                                e.kind(),
                                io::ErrorKind::Interrupted | io::ErrorKind::WouldBlock
                            ) =>
                        {
                            continue;
                        }
                        Err(_) => break,
                    }
                }
            })?;
        Ok(Inbox {
            _lease: self._lease,
            requests,
        })
    }
}

impl Inbox {
    pub fn next(&self) -> Option<Incoming> {
        self.requests.try_recv().ok()
    }
}

fn accept(socket: Stream, ctx: &Context, tx: &Sender<Incoming>, wait: Duration) -> io::Result<()> {
    peer::verify(&socket, None)?;
    let deadline = Instant::now() + wait;
    let mut header = [0; 4];
    receive(&socket, &mut header, deadline)?;
    let n = u32::from_le_bytes(header) as usize;
    if !(1..=MAX).contains(&n) {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut data = vec![0; n];
    receive(&socket, &mut data, deadline)?;
    let (options, origin) = serde_json::from_slice::<Request>(&data)?.decode()?;
    let (answer, reply) = bounded(1);
    let ok = if tx
        .try_send(Incoming {
            options,
            origin,
            deadline,
            answer,
        })
        .is_ok()
    {
        ctx.request_repaint_of(ROOT);
        reply.recv_deadline(deadline).unwrap_or(false)
    } else {
        false
    };
    send(&socket, &[u8::from(ok)], deadline)
}

#[test]
fn protocol_rejects_partial_reads_and_expired_requests() {
    assert!(transfer(Instant::now() + PATIENT, 4, |i| Ok(usize::from(i == 0))).is_err());
    assert!(transfer(Instant::now(), 4, |_| Ok(4)).is_err());
    assert!(transfer(Instant::now() + PATIENT, 4, |_| Ok(1)).is_ok());
}

#[test]
fn local_launch_authenticates_both_peers_and_waits_for_the_ui() {
    let temp = tempfile::tempdir().unwrap();
    let ticket = temp.path().join("test.endpoint");
    let host = bind(Lease {
        _file: state::lock(&temp.path().join("test.lock"))
            .unwrap()
            .unwrap(),
        ticket: ticket.clone(),
    })
    .unwrap();
    for allowed in [true, false] {
        let (client, pid) = connect(&ticket).unwrap();
        let server = host.listener.accept().unwrap();
        assert_eq!(pid, std::process::id());
        assert!(peer::verify(&client, Some(0)).is_err());
        peer::verify(&client, Some(pid)).unwrap();
        let (tx, rx) = bounded(1);
        let mut opts = Options::at(temp.path().to_path_buf());
        opts.title = Some("Compile".into());
        opts.launch.new_window = !allowed;
        // With the real deadlines a sender stalled past three seconds gives up
        // and finishes early. Neither side may give up here, so the sender can
        // finish only after the answer below.
        thread::scope(|s| {
            let host = s.spawn(move || accept(server, &Context::default(), &tx, PATIENT));
            let sender = s.spawn(move || forward(client, &opts, PATIENT));
            let (request, _, answer) = rx.recv_timeout(PATIENT).unwrap().take().unwrap();
            assert_eq!(request.title.as_deref(), Some("Compile"));
            assert_eq!(request.launch.new_window, !allowed);
            assert_eq!(request.root, temp.path());
            assert!(!sender.is_finished());
            answer.send(allowed).unwrap();
            host.join().unwrap().unwrap();
            assert_eq!(sender.join().unwrap().is_ok(), allowed);
        });
    }
    drop(host);
    assert!(!ticket.exists());
}

#[test]
fn a_new_owner_replaces_a_stale_ticket_that_another_launch_is_reading() {
    let temp = tempfile::tempdir().unwrap();
    let ticket = temp.path().join("test.endpoint");
    // A hard exit left this ticket behind, and a second launch is reading it.
    std::fs::write(&ticket, format!("1 piro-{:032x}", 0)).unwrap();
    let reader = regular(&ticket).unwrap();
    let host = bind(Lease {
        _file: state::lock(&temp.path().join("test.lock"))
            .unwrap()
            .unwrap(),
        ticket: ticket.clone(),
    })
    .unwrap();
    drop(reader);
    let (_client, pid) = connect(&ticket).unwrap();
    assert_eq!(pid, std::process::id());
    drop(host);
    assert!(!ticket.exists());
}
