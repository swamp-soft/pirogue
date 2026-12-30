//! UI workers have a bounded response and a cooperative stop token. Dropping
//! a view never joins an unresponsive disk, driver, decoder or network share.
use std::io;
use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicU64, Ordering::Relaxed},
    mpsc::{self, Receiver, RecvTimeoutError, TryRecvError},
};
use std::time::Duration;

#[derive(Default)]
struct Progress {
    cancelled: AtomicBool,
    items: AtomicU64,
    bytes: AtomicU64,
}

#[derive(Clone, Default)]
pub struct Control(Arc<Progress>);

impl Control {
    pub fn cancel(&self) {
        self.0.cancelled.store(true, Relaxed);
    }
    pub fn stopped(&self) -> bool {
        self.0.cancelled.load(Relaxed)
    }
    pub fn check(&self) -> io::Result<()> {
        if self.stopped() {
            Err(io::Error::new(io::ErrorKind::Interrupted, "Cancelled"))
        } else {
            Ok(())
        }
    }
    pub fn add(&self, items: u64, bytes: u64) {
        self.0.items.fetch_add(items, Relaxed);
        self.0.bytes.fetch_add(bytes, Relaxed);
    }
    pub fn progress(&self) -> (u64, u64) {
        (self.0.items.load(Relaxed), self.0.bytes.load(Relaxed))
    }
}

pub struct Job<T> {
    pub control: Control,
    reply: Receiver<io::Result<T>>,
}

impl<T: Send + 'static> Job<T> {
    pub fn start(
        name: &str,
        work: impl FnOnce(&Control) -> io::Result<T> + Send + 'static,
    ) -> Self {
        let (tx, reply) = mpsc::sync_channel(1);
        let control = Control::default();
        let worker = control.clone();
        // A browser page has one thread, and everything the demo reads is already in memory.
        #[cfg(target_arch = "wasm32")]
        {
            let _ = (name, tx.send(work(&worker)));
            Self { control, reply }
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            let port = tx.clone();
            let started = std::thread::Builder::new()
                .name(name.into())
                .spawn(move || {
                    let _ = port.send(work(&worker));
                });
            if let Err(e) = started {
                let _ = tx.send(Err(e));
            }
            Self { control, reply }
        }
    }

    /// A job whose result is already buffered and ready to poll.
    pub fn done(result: io::Result<T>) -> Self {
        let (tx, reply) = mpsc::sync_channel(1);
        let _ = tx.send(result);
        Self {
            control: Control::default(),
            reply,
        }
    }

    /// Take a completed job exactly once, leaving an in-flight job in place.
    pub fn poll(slot: &mut Option<Self>) -> Option<io::Result<T>> {
        let result = slot.as_mut()?.try_result()?;
        *slot = None;
        Some(result)
    }

    /// For a group of jobs, remove a job from the group after consuming its result.
    pub fn try_result(&mut self) -> Option<io::Result<T>> {
        let result = match self.reply.try_recv() {
            Ok(r) => r,
            Err(TryRecvError::Empty) => return None,
            Err(TryRecvError::Disconnected) => Err(ended()),
        };
        Some(result)
    }

    /// Like `try_result`, but give a job in flight up to `limit` to complete.
    pub fn wait(&mut self, limit: Duration) -> Option<io::Result<T>> {
        match self.reply.recv_timeout(limit) {
            Ok(r) => Some(r),
            Err(RecvTimeoutError::Timeout) => None,
            Err(RecvTimeoutError::Disconnected) => Some(Err(ended())),
        }
    }
}

fn ended() -> io::Error {
    io::Error::other("Worker ended unexpectedly")
}

impl<T> Drop for Job<T> {
    fn drop(&mut self) {
        self.control.cancel();
    }
}

pub fn threads() -> usize {
    std::thread::available_parallelism()
        .map_or(2, usize::from)
        .clamp(1, 8)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dropping_a_job_signals_every_copy() {
        let job = Job::start("test", |_| Ok(()));
        let ctl = job.control.clone();
        drop(job);
        assert_eq!(ctl.check().unwrap_err().kind(), io::ErrorKind::Interrupted);
    }

    #[test]
    fn a_worker_that_checks_the_token_reports_cancellation() {
        use std::time::{Duration, Instant};
        let job = Job::start("test", |ctl| -> io::Result<()> {
            loop {
                ctl.check()?;
                std::thread::sleep(Duration::from_millis(1));
            }
        });
        job.control.cancel();
        let mut slot = Some(job);
        let start = Instant::now();
        let reported = loop {
            if let Some(result) = Job::poll(&mut slot) {
                break result;
            }
            assert!(
                start.elapsed() < crate::PATIENCE,
                "the cancelled worker did not report"
            );
            std::thread::sleep(Duration::from_millis(1));
        };
        assert!(slot.is_none(), "poll must take the reported job");
        assert_eq!(reported.unwrap_err().kind(), io::ErrorKind::Interrupted);
    }
}
