//! Every copy gesture in the desktop goes through here. egui-winit reaches the
//! system clipboard only with eframe's `clipboard` feature, which eframe 0.38
//! no longer enables when its default features are off. Without it every copy
//! stays inside the process.
//!
//! On Windows a worker owns the write instead: egui-winit writes on the UI
//! thread through arboard, gives up after five attempts 5 ms apart if another
//! program holds the clipboard and reports the failure only to a log. The
//! status bar of the window that copied shows the worker's outcome. Text
//! fields copy through egui, so the desktop moves those copies here too.
use eframe::egui::{Context, ViewportId};
use pirogue::{
    clock::{Duration, Instant},
    files::clean,
    job::Job,
};
use std::sync::{Mutex, MutexGuard};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Outcome {
    Copying,
    Copied(usize),
    Failed(String),
}

impl Outcome {
    pub(crate) fn message(&self) -> String {
        match self {
            Outcome::Copying => "Copying…".into(),
            Outcome::Copied(1) => "Copied 1 character".into(),
            Outcome::Copied(n) => format!("Copied {n} characters"),
            Outcome::Failed(e) => e.clone(),
        }
    }
    pub(crate) fn failed(&self) -> bool {
        matches!(self, Outcome::Failed(_))
    }
}

struct State {
    job: Option<Job<usize>>,
    last: Option<(Instant, ViewportId, Outcome)>,
}

static STATE: Mutex<State> = Mutex::new(State {
    job: None,
    last: None,
});

fn state() -> MutexGuard<'static, State> {
    STATE.lock().unwrap_or_else(|e| e.into_inner())
}

/// Replace the clipboard text. The newest gesture always wins: an older
/// write that is still waiting is cancelled before this one starts.
pub(crate) fn text(ctx: &Context, text: String) {
    let chars = text.chars().count();
    let mut s = state();
    s.job = None;
    let viewport = ctx.viewport_id();
    if cfg!(all(windows, not(test))) {
        s.job = Some(start(text, chars));
        s.last = Some((Instant::now(), viewport, Outcome::Copying));
    } else {
        // Tests observe the egui command and never touch the OS clipboard.
        ctx.copy_text(text);
        s.last = Some((Instant::now(), viewport, Outcome::Copied(chars)));
    }
    ctx.request_repaint();
}

#[cfg(windows)]
fn start(text: String, chars: usize) -> Job<usize> {
    Job::start("copy", move |ctl| {
        pirogue::terminal::clipboard::write_text(&text, ctl).map(|()| chars)
    })
}

#[cfg(not(windows))]
fn start(_: String, _: usize) -> Job<usize> {
    unreachable!("only Windows uses the clipboard worker")
}

/// The latest copy outcome for the window asking, while it is recent.
pub(crate) fn status(ctx: &Context) -> Option<Outcome> {
    let mut s = state();
    if let Some(result) = Job::poll(&mut s.job)
        && let Some((when, _, outcome)) = &mut s.last
    {
        *when = Instant::now();
        *outcome = match result {
            Ok(n) => Outcome::Copied(n),
            Err(e) => Outcome::Failed(clean(&e.to_string())),
        };
    }
    let (when, viewport, outcome) = s.last.as_ref()?;
    if *viewport != ctx.viewport_id() {
        return None;
    }
    let keep = Duration::from_secs(if outcome.failed() { 10 } else { 4 });
    let age = when.elapsed();
    if s.job.is_some() {
        ctx.request_repaint_after(Duration::from_millis(30));
    } else if age < keep {
        ctx.request_repaint_after(keep - age);
    } else {
        return None;
    }
    Some(outcome.clone())
}
