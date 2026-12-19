//! Invented readings for the browser demo, with the same shape as Hogwatch's stream. Nothing
//! here measures the visitor's computer.
use super::{Machine, Queue, Reading, Sample, Slots, Usage};
use crate::clock::{Duration, Instant};
use crossbeam_channel::Sender;
use std::{io, path::PathBuf};

const GIB: f32 = 1_073_741_824.;
const EVERY: Duration = Duration::from_millis(1900);

pub struct Feed {
    pub roots: Vec<u32>,
    last: Option<Instant>,
    seq: u64,
}

/// A slow wave between 0 and 1. Primes keep the readings from moving together.
fn wave(seq: u64, speed: f32, offset: f32) -> f32 {
    let t = seq as f32 * speed + offset;
    (0.5 + 0.35 * t.sin() + 0.15 * (t * 2.7).sin()).clamp(0., 1.)
}

/// The command a session is replaying.
fn running(pid: u32) -> Option<String> {
    crate::shell::processes(|all| {
        let child = all.get(&pid)?.children.first()?;
        Some(all.get(child)?.name.clone())
    })
}

impl Feed {
    pub fn start(
        _resolve: impl FnOnce() -> io::Result<PathBuf> + Send + 'static,
        roots: Vec<u32>,
        _wake: Sender<()>,
    ) -> io::Result<Self> {
        // Continue the same curves when a tab opens or closes.
        let seq = crate::lanes::now_ms() / EVERY.as_millis() as u64;
        Ok(Self {
            roots,
            last: None,
            seq,
        })
    }

    pub fn poll(&mut self) -> Option<io::Result<Reading>> {
        if self.last.is_some_and(|t| t.elapsed() < EVERY) {
            return None;
        }
        let now = Instant::now();
        self.last = Some(now);
        self.seq += 1;
        let seq = self.seq % 100_000;
        let roots: Vec<_> = self
            .roots
            .iter()
            .enumerate()
            .map(|(i, &pid)| {
                let busy = wave(seq, 0.31, i as f32 * 1.9);
                // A prompt is idle. A replayed command uses what its real one might.
                let (processes, cores, memory) = match running(pid).as_deref() {
                    None => (1, 0.01 * busy, 0.011),
                    Some("cargo") => (9, 4.5 + 2.5 * busy, 1.3 + 0.6 * busy),
                    Some(_) => (4, 0.25 + 0.9 * busy, 0.42 + 0.12 * busy),
                };
                Usage {
                    pid,
                    state: "ok".into(),
                    processes: Some(processes),
                    cpu_cores: Some(cores),
                    memory_bytes: Some((memory * GIB) as u64),
                    gpu_pct: Some(0.),
                    vram_bytes: Some(0),
                    ..Usage::default()
                }
            })
            .collect();
        let cpu = 16. + 32. * wave(seq, 0.23, 0.4);
        Some(Ok(Reading {
            at: now,
            sample: Sample {
                schema: "hogwatch.agents.v1".into(),
                seq,
                machine: Machine {
                    cpu_pct: cpu,
                    logical_cpus: 16,
                    idle_cores: Some(16. * (1. - cpu / 100.)),
                    memory_bytes: (32. * GIB) as u64,
                    available_bytes: Some(((15. + 3. * wave(seq, 0.07, 2.)) * GIB) as u64),
                    gpu_pct: Some(6. + 22. * wave(seq, 0.17, 4.)),
                    free_vram_bytes: Some(((8.6 + 0.8 * wave(seq, 0.11, 1.)) * GIB) as u64),
                },
                queue: Some(Queue {
                    status: "ok".into(),
                    slots: Some(Slots {
                        cpu: Some(3),
                        gpu: Some(1),
                        combined: Some(3),
                    }),
                    waiting: Some(1),
                    claimed: Some(2),
                }),
                roots,
            },
        }))
    }
}
