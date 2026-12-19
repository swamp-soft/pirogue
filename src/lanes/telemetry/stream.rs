//! The companion process behind the readings, and the bounded reader over its output.
use super::{Reading, Sample};
use crate::files::invalid;
use crossbeam_channel::{Receiver, Sender, bounded, select};
use std::{
    io::{self, BufRead, BufReader, Read},
    path::PathBuf,
    process::{Command, Stdio},
    sync::{Arc, Mutex},
    thread,
    time::{Duration, Instant},
};

const MAX_LINE: u64 = 256 * 1024;
const TIMEOUT: Duration = Duration::from_secs(12);

fn read_one(reader: &mut impl BufRead, roots: &[u32], expected: u64) -> io::Result<Sample> {
    let mut bytes = Vec::with_capacity(4096);
    let n = reader.take(MAX_LINE + 1).read_until(b'\n', &mut bytes)?;
    if n == 0 {
        return Err(io::Error::new(
            io::ErrorKind::UnexpectedEof,
            "Hogwatch disconnected. Check the companion version.",
        ));
    }
    if n as u64 > MAX_LINE || bytes.last() != Some(&b'\n') {
        return Err(invalid("Incomplete or oversized Hogwatch report"));
    }
    let sample: Sample =
        serde_json::from_slice(&bytes).map_err(|_| invalid("Invalid Hogwatch report"))?;
    if sample.schema != "hogwatch.agents.v1"
        || sample.seq != expected
        || !sample.roots.iter().map(|r| r.pid).eq(roots.iter().copied())
    {
        return Err(invalid(
            "Use the matching Hogwatch build for per-lane readings",
        ));
    }
    Ok(sample)
}

type Slot = Arc<Mutex<Option<io::Result<Reading>>>>;

pub struct Feed {
    pub roots: Vec<u32>,
    // Dropping this sender disconnects the supervisor even when stdout stalls.
    _stop: Sender<()>,
    last: Slot,
}

impl Feed {
    pub fn start(
        resolve: impl FnOnce() -> io::Result<PathBuf> + Send + 'static,
        roots: Vec<u32>,
        wake: Sender<()>,
    ) -> io::Result<Self> {
        if roots.len() > 64 || roots.contains(&0) || roots.windows(2).any(|p| p[0] >= p[1]) {
            return Err(invalid("Use up to 64 distinct, ordered root identifiers"));
        }
        let (tx, rx) = bounded(1);
        let ids = roots.clone();
        let last: Slot = Arc::default();
        let pending = last.clone();
        thread::Builder::new()
            .name("lane-monitor".into())
            .spawn(move || {
                let publish = |value: io::Result<Reading>| {
                    if let Ok(mut latest) = pending.lock() {
                        *latest = Some(value);
                        let _ = wake.try_send(());
                    }
                };
                if let Err(e) = resolve().and_then(|path| supervise(path, ids, rx, &publish)) {
                    publish(Err(e));
                }
            })?;
        Ok(Self {
            roots,
            _stop: tx,
            last,
        })
    }
    pub fn poll(&mut self) -> Option<io::Result<Reading>> {
        self.last.try_lock().ok()?.take()
    }
}

fn supervise(
    path: PathBuf,
    roots: Vec<u32>,
    stop: Receiver<()>,
    publish: &impl Fn(io::Result<Reading>),
) -> io::Result<()> {
    if !path.is_absolute() {
        return Err(invalid("Hogwatch must be an absolute executable path"));
    }
    if stop.try_recv().is_err_and(|e| e.is_disconnected()) {
        return Ok(());
    }
    let mut cmd = Command::new(&path);
    cmd.args([
        "--agents",
        "--no-sensors",
        "--with-queue",
        "--top",
        "1",
        "--interval",
        "2",
        "--jsonl",
        "86400",
    ]);
    if !roots.is_empty() {
        cmd.arg("--roots").arg(
            roots
                .iter()
                .map(u32::to_string)
                .collect::<Vec<_>>()
                .join(","),
        );
    }
    // Never inherit the lane context or a user console. Set a trusted working
    // directory as well as a trusted executable to avoid local DLL discovery.
    cmd.current_dir(
        path.parent()
            .ok_or_else(|| invalid("Invalid companion path"))?,
    )
    .stdin(Stdio::null())
    .stdout(Stdio::piped())
    .stderr(Stdio::null())
    .env_remove("PIROGUE_LANE")
    .env_remove("PIROGUE_RUN");
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        use windows::Win32::System::Threading::CREATE_NO_WINDOW;
        cmd.creation_flags(CREATE_NO_WINDOW.0);
    }
    let mut child = cmd.spawn()?;
    let result = (|| {
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| invalid("Missing Hogwatch output pipe"))?;
        let (tx, rx) = bounded(1);
        thread::Builder::new()
            .name("lane-reader".into())
            .spawn(move || {
                let mut input = BufReader::new(stdout);
                for seq in 1..=86400 {
                    let row = read_one(&mut input, &roots, seq);
                    let failed = row.is_err();
                    if tx.send(row).is_err() || failed {
                        break;
                    }
                }
            })?;
        loop {
            select! {
                recv(stop)->_=>return Ok(()),
                recv(rx)->event=>{
                    let sample=event.map_err(|_|invalid("Hogwatch sampling ended"))??;
                    publish(Ok(Reading{at:Instant::now(),sample}));
                }
                default(TIMEOUT)=>return Err(io::Error::new(io::ErrorKind::TimedOut,"Hogwatch did not respond")),
            }
        }
    })();
    // Only reap the exact child handle created above, never a PID from a report.
    let _ = child.kill();
    let _ = child.wait();
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn bounded_and_scoped_samples() {
        let line=b"{\"schema\":\"hogwatch.agents.v1\",\"seq\":1,\"machine\":{\"logical_cpus\":8,\"cpu_pct\":23.1,\"memory_bytes\":1024},\"roots\":[{\"pid\":41,\"state\":\"missing\"}]}\n";
        let sample = read_one(&mut &line[..], &[41], 1).unwrap();
        assert!(sample.usage(41).is_none());
        assert!(read_one(&mut &line[..], &[42], 1).is_err());
        assert!(read_one(&mut &line[..], &[41], 2).is_err());
        assert!(read_one(&mut &[b' '; MAX_LINE as usize + 10][..], &[], 1).is_err());
        assert!(read_one(&mut &line[..line.len() - 1], &[41], 1).is_err());
    }
}
