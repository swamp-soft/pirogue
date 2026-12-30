//! The browser demo's pseudo-terminal. The state machine, grid and renderer are the app's own.
//! Only the program on the other side differs: a demo shell that runs on the page itself.
use super::{Display, Listener, Palette, Size, Terminal, config};
use crate::clock::{Duration, Instant};
use crate::files::{absolute, invalid};
use crate::shell::Demo;
use alacritty_terminal::{
    Term,
    event::{Event, EventListener, WindowSize},
    sync::FairMutex,
    vte::ansi::{Processor, Timeout},
};
use crossbeam_channel::Sender;
use std::borrow::Cow;
use std::io;
use std::path::Path;
use std::sync::{Arc, Mutex, PoisonError};

pub(super) enum Msg {
    Input(Cow<'static, [u8]>),
    Resize(WindowSize),
    Shutdown,
}

#[derive(Clone, Default)]
pub(super) struct EventLoopSender(Arc<Mutex<Vec<Msg>>>);

impl EventLoopSender {
    pub(super) fn send(&self, message: Msg) -> Result<(), ()> {
        self.0.lock().map_err(|_| ())?.push(message);
        Ok(())
    }
}

/// Synchronized updates need a timer thread. The demo's programs never ask for one.
#[derive(Default)]
pub(super) struct NoTimeout;

impl Timeout for NoTimeout {
    fn set_timeout(&mut self, _: Duration) {}
    fn clear_timeout(&mut self) {}
    fn pending_timeout(&self) -> bool {
        false
    }
}

pub(super) struct Host {
    demo: Demo,
    parser: Processor<NoTimeout>,
}

impl Terminal {
    #[allow(clippy::too_many_arguments)]
    pub fn spawn(
        path: &Path,
        args: Vec<String>,
        dir: &Path,
        size: Size,
        palette: Palette,
        wake: Sender<()>,
        lane: Option<&crate::lanes::Lease>,
        osc52: bool,
    ) -> io::Result<Self> {
        if !absolute(path) || !crate::fs::metadata(dir).is_ok_and(|m| m.is_dir()) {
            return Err(invalid("Use an absolute program and working directory"));
        }
        let mut seed = [0; 16];
        getrandom::fill(&mut seed).map_err(|_| invalid("Cannot assign terminal identity"))?;
        let proxy = Listener::new(wake, size, palette);
        let state = Term::new(config(osc52), &size, proxy.clone());
        let tx = EventLoopSender::default();
        proxy.set_sender(&tx);
        let vars = lane.map_or_else(Vec::new, |lease| {
            lease
                .env()
                .map(|(key, value)| (key, value.to_owned()))
                .into()
        });
        let demo = Demo::new(path, &args, dir, size.cols, vars);
        let mut terminal = Self {
            state: Arc::new(FairMutex::new(state)),
            proxy,
            tx,
            paste_gen: Arc::new(Mutex::new(0)),
            child_pid: Some(demo.pid()),
            session: format!("{:032x}", u128::from_ne_bytes(seed)),
            size,
            gesture: Default::default(),
            display: Display::default(),
            host: Host {
                demo,
                parser: Processor::new(),
            },
        };
        terminal.pump();
        Ok(terminal)
    }

    /// Hand waiting input to the demo shell and its output to the state machine. Returns how
    /// long until the shell has more to print.
    pub fn pump(&mut self) -> Option<Duration> {
        let host = &mut self.host;
        let messages =
            std::mem::take(&mut *self.tx.0.lock().unwrap_or_else(PoisonError::into_inner));
        for message in messages {
            match message {
                Msg::Input(bytes) => host.demo.input(&bytes),
                Msg::Resize(size) => host.demo.resize(size.num_cols),
                Msg::Shutdown => {}
            }
        }
        let next = host.demo.poll(Instant::now());
        let output = host.demo.take();
        if !output.is_empty() {
            host.parser.advance(&mut *self.state.lock(), &output);
            self.proxy.send_event(Event::Wakeup);
        }
        if host.demo.ended() && !self.exited() {
            self.proxy.send_event(Event::ChildExit(Default::default()));
            self.proxy.send_event(Event::Exit);
        }
        next
    }
}
