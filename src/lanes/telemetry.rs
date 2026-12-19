//! One read-only, backpressured Hogwatch stream for a window. No process
//! labels, command lines, task identities or full samples are retained.
use super::Budget;
use crate::clock::{Duration, Instant};
use serde::Deserialize;

#[cfg(not(target_arch = "wasm32"))]
mod stream;
#[cfg(target_arch = "wasm32")]
#[path = "telemetry/web.rs"]
mod stream;
pub use stream::Feed;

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

pub struct Reading {
    pub sample: Sample,
    pub at: Instant,
}

impl Reading {
    pub fn fresh(&self) -> bool {
        self.at.elapsed() < STALE
    }
}

#[cfg(test)]
mod tests {
    use super::*;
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
