//! One read-only, backpressured Hogwatch stream for a window. No process
//! labels, command lines, task identities or full samples are retained.
use super::Budget;
use crate::files::invalid;
use crossbeam_channel::{Receiver, Sender, bounded, select};
use serde::Deserialize;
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
pub const STALE: Duration = Duration::from_secs(6);

#[derive(Clone, Copy, Debug, Default, Deserialize)]
pub struct Machine {
    pub cpu_pct: f32,
    pub logical_cpus: u32,
    pub idle_cores: Option<f32>,
    pub memory_bytes: u64,
    pub available_bytes: Option<u64>,
    pub gpu_pct: Option<f32>,
    pub free_vram_bytes: Option<u64>,
}

#[derive(Clone, Copy, Debug, Default, Deserialize)]
pub struct Slots {
    pub cpu: Option<u64>,
    pub gpu: Option<u64>,
    pub combined: Option<u64>,
}

#[derive(Debug, Deserialize)]
pub struct Queue {
    pub status: String,
    pub slots: Option<Slots>,
    pub waiting: Option<u64>,
    pub claimed: Option<u64>,
}

#[derive(Debug, Default, Deserialize)]
pub struct Usage {
    pub pid: u32,
    pub state: String,
    pub processes: Option<usize>,
    pub cpu_cores: Option<f32>,
    pub memory_bytes: Option<u64>,
    pub gpu_pct: Option<f32>,
    pub vram_bytes: Option<u64>,
    #[serde(default)]
    pub gpu_partial: bool,
    #[serde(default)]
    pub vram_partial: bool,
}

impl Usage {
    pub fn exceeded(&self, b: Budget) -> [bool; 4] {
        let above = |bytes: Option<u64>, mib: Option<u32>| {
            bytes
                .zip(mib)
                .is_some_and(|(n, max)| n > u64::from(max) * 1_048_576)
        };
        if self.state != "ok" {
            return [false; 4];
        }
        [
            self.cpu_cores
                .zip(b.millicores)
                .is_some_and(|(f, max)| f > max as f32 / 1000.),
            above(self.memory_bytes, b.memory_mib),
            self.gpu_pct
                .zip(b.gpu_pct)
                .is_some_and(|(f, max)| f > max as f32),
            above(self.vram_bytes, b.vram_mib),
        ]
    }
}

#[derive(Debug, Deserialize)]
pub struct Sample {
    schema: String,
    seq: u64,
    pub machine: Machine,
    pub queue: Option<Queue>,
    #[serde(default)]
    pub roots: Vec<Usage>,
}

impl Sample {
    pub fn usage(&self, pid: u32) -> Option<&Usage> {
        self.roots.iter().find(|r| r.pid == pid && r.state == "ok")
    }
}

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

pub struct Reading {
    pub sample: Sample,
    pub at: Instant,
}

impl Reading {
    pub fn fresh(&self) -> bool {
        self.at.elapsed() < STALE
    }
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

    #[test]
    fn budgets_compare_known_values_only() {
        let sample = Usage {
            state: "ok".into(),
            cpu_cores: Some(1.501),
            memory_bytes: Some(1024 * 1024),
            vram_bytes: Some(1024 * 1024 + 1),
            ..Default::default()
        };
        assert_eq!(
            sample.exceeded(Budget {
                millicores: Some(1500),
                gpu_pct: Some(1),
                memory_mib: Some(1),
                vram_mib: Some(1)
            }),
            [true, false, false, true]
        );
    }
}
