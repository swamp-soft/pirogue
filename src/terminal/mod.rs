//! One Alacritty state machine and a real PTY per tab. The parser never calls
//! egui. A one-slot notification channel coalesces bursts from all tabs.
#[cfg_attr(target_arch = "wasm32", path = "clipboard/web.rs")]
pub mod clipboard;
mod colors;
pub mod copy;
pub mod links;
mod recipient;
#[cfg(target_arch = "wasm32")]
mod web;
pub use colors::{Palette, Retint};
pub use recipient::{session_programs, working_dirs};
pub mod input;

use crate::clock::{Duration, Instant};
use crate::files::{invalid, regular};
use alacritty_terminal::{
    Term,
    event::{Event, EventListener, WindowSize},
    grid::{Dimensions, Scroll},
    index::{Column, Line, Point, Side},
    selection::{Selection, SelectionRange, SelectionType},
    sync::FairMutex,
    term::{
        ClipboardType, Config, Osc52, TermDamage, TermMode, cell::Cell, color::Colors,
        point_to_viewport, viewport_to_point,
    },
    vte::ansi::CursorShape,
};
#[cfg(not(target_arch = "wasm32"))]
use alacritty_terminal::{
    event_loop::{EventLoop, EventLoopSender, Msg},
    tty,
};
use crossbeam_channel::Sender;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{
    Arc, Mutex, OnceLock,
    atomic::{AtomicBool, AtomicU64, Ordering},
};
#[cfg(target_arch = "wasm32")]
use web::{EventLoopSender, Msg};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub enum Profile {
    #[default]
    Piro,
    System,
}

impl Profile {
    pub fn name(self) -> &'static str {
        match self {
            Self::Piro => "Piro",
            Self::System => {
                if cfg!(windows) {
                    "Command Prompt"
                } else if cfg!(target_os = "macos") {
                    "Zsh"
                } else {
                    "Bash"
                }
            }
        }
    }
    /// The demo shell answers for every program. These paths only tell it which one to show.
    #[cfg(target_arch = "wasm32")]
    pub(crate) fn program(self) -> io::Result<(PathBuf, Vec<String>)> {
        let name = if self == Self::Piro { "piro" } else { "bash" };
        Ok((Path::new(crate::web::BIN).join(name), Vec::new()))
    }
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn program(self) -> io::Result<(PathBuf, Vec<String>)> {
        if self == Self::Piro {
            let exe = std::env::current_exe()?.with_file_name(if cfg!(windows) {
                "piro.exe"
            } else {
                "piro"
            });
            regular(&exe).map_err(|_| {
                invalid("Keep the piro executable beside pirogue, or start a system shell")
            })?;
            return Ok((exe, vec!["shell".into()]));
        }
        #[cfg(windows)]
        {
            use windows::Win32::System::SystemInformation::GetSystemDirectoryW;
            let mut buf = [0u16; 1024];
            // SAFETY: the API receives the complete writable slice and returns
            // its initialized length. Truncation is rejected.
            let n = unsafe { GetSystemDirectoryW(Some(&mut buf)) } as usize;
            if n == 0 || n >= buf.len() {
                return Err(io::Error::last_os_error());
            }
            let sys =
                String::from_utf16(&buf[..n]).map_err(|_| invalid("Invalid system directory"))?;
            Ok((
                PathBuf::from(sys).join("cmd.exe"),
                vec!["/D".into(), "/V:OFF".into()],
            ))
        }
        #[cfg(target_os = "macos")]
        {
            Ok(("/bin/zsh".into(), vec!["-i".into()]))
        }
        #[cfg(target_os = "linux")]
        {
            Ok(("/bin/bash".into(), vec!["-i".into()]))
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Size {
    pub cols: u16,
    pub rows: u16,
    pub width: u16,
    pub height: u16,
}
impl Size {
    pub fn new(cols: u16, rows: u16, width: u16, height: u16) -> Self {
        Self {
            cols: cols.clamp(2, 640),
            rows: rows.clamp(1, 256),
            width: width.clamp(1, 96),
            height: height.clamp(1, 128),
        }
    }
    fn window(self) -> WindowSize {
        WindowSize {
            num_cols: self.cols,
            num_lines: self.rows,
            cell_width: self.width,
            cell_height: self.height,
        }
    }
}
impl Dimensions for Size {
    fn total_lines(&self) -> usize {
        self.screen_lines()
    }
    fn screen_lines(&self) -> usize {
        self.rows.into()
    }
    fn columns(&self) -> usize {
        self.cols.into()
    }
}
struct Info {
    palette: Palette,
    size: Size,
    burst: (Instant, usize),
}

struct Shared {
    wake: Mutex<Sender<()>>,
    dirty: AtomicBool,
    exited: AtomicBool,
    outcome: OnceLock<std::process::ExitStatus>,
    output: AtomicU64,
    bell: AtomicBool,
    info: Mutex<Info>,
    tx: OnceLock<EventLoopSender>,
    write: Mutex<Option<copy::Write>>,
    read: Mutex<Option<copy::Read>>,
}
#[derive(Clone)]
struct Listener(Arc<Shared>);

impl Listener {
    fn new(wake: Sender<()>, size: Size, palette: Palette) -> Self {
        Self(Arc::new(Shared {
            wake: Mutex::new(wake),
            dirty: AtomicBool::new(false),
            exited: AtomicBool::new(false),
            outcome: OnceLock::new(),
            output: AtomicU64::new(0),
            bell: AtomicBool::new(false),
            info: Mutex::new(Info {
                size,
                palette,
                burst: (Instant::now(), 0),
            }),
            tx: OnceLock::new(),
            write: Mutex::new(None),
            read: Mutex::new(None),
        }))
    }
    fn wake(&self) {
        if !self.0.dirty.swap(true, Ordering::AcqRel) {
            self.signal();
        }
    }
    // A hidden tab may stay dirty for hours. Discrete events must still
    // wake the current window, without scheduling a frame per PTY write.
    fn signal(&self) {
        if let Ok(wake) = self.0.wake.lock() {
            let _ = wake.try_send(());
        }
    }
}
impl EventListener for Listener {
    fn send_event(&self, event: Event) {
        match event {
            // No child-supplied title, link or notification crosses into app chrome.
            // Clipboard requests wait here for the UI: it accepts a write only right after
            // input the program received, and answers a read only when the user allows it.
            Event::ClipboardStore(ClipboardType::Clipboard, text) => {
                if let Ok(mut slot) = self.0.write.lock() {
                    *slot = Some(copy::Write::new(text));
                }
                self.signal();
            }
            Event::ClipboardLoad(ClipboardType::Clipboard, format) => {
                if let Ok(mut slot) = self.0.read.lock() {
                    *slot = Some(copy::Read::new(format));
                }
                self.signal();
            }
            Event::Wakeup => {
                self.0.output.fetch_add(1, Ordering::Relaxed);
                self.wake();
            }
            Event::CursorBlinkingChange => self.wake(),
            Event::ChildExit(status) => {
                let _ = self.0.outcome.set(status);
                self.signal();
            }
            Event::Exit => {
                self.0.exited.store(true, Ordering::Release);
                self.signal();
            }
            Event::Bell => {
                if !self.0.bell.swap(true, Ordering::AcqRel) {
                    self.signal();
                }
            }
            Event::PtyWrite(_) | Event::TextAreaSizeRequest(_) | Event::ColorRequest(..) => {
                let Ok(mut info) = self.0.info.lock() else {
                    return;
                };
                if info.burst.0.elapsed() > Duration::from_millis(100) {
                    info.burst = (Instant::now(), 0)
                }
                // The PTY queue is unbounded upstream. Limit automated replies.
                if info.burst.1 >= 320 {
                    return;
                }
                let response = match event {
                    Event::PtyWrite(s) => s,
                    Event::TextAreaSizeRequest(fmt) => fmt(info.size.window()),
                    Event::ColorRequest(i, fmt) if i < info.palette.0.len() => {
                        fmt(info.palette.0[i])
                    }
                    _ => return,
                };
                info.burst.1 += 1;
                if response.len() <= 1024
                    && let Some(tx) = self.0.tx.get()
                {
                    let _ = tx.send(Msg::Input(response.into_bytes().into()));
                }
            }
            _ => (),
        }
    }
}

#[derive(Default)]
pub struct Display {
    pub lines: Vec<Vec<Cell>>,
    pub changed: Vec<bool>,
    pub colors: Colors,
    pub selection: Option<SelectionRange>,
    pub cursor: Option<(usize, usize, CursorShape)>,
    pub mode: TermMode,
    pub offset: usize,
    pub history: usize,
}
impl Display {
    pub fn selected(&self, r: usize, c: usize) -> bool {
        self.selection.is_some_and(|range| {
            range.contains(viewport_to_point(self.offset, Point::new(r, Column(c))))
        })
    }
    pub fn text(&self) -> String {
        self.lines
            .iter()
            .map(|l| {
                l.iter()
                    .map(|c| c.c)
                    .collect::<String>()
                    .trim_end()
                    .to_string()
            })
            .collect::<Vec<_>>()
            .join("\n")
    }
}

pub struct Terminal {
    state: Arc<FairMutex<Term<Listener>>>,
    proxy: Listener,
    tx: EventLoopSender,
    child_pid: Option<u32>,
    session: String,
    size: Size,
    pub display: Display,
    #[cfg(target_arch = "wasm32")]
    host: web::Host,
}

impl Terminal {
    pub fn new(
        profile: Profile,
        dir: &Path,
        size: Size,
        palette: Palette,
        wake: Sender<()>,
    ) -> io::Result<Self> {
        Self::new_with_osc52(profile, dir, size, palette, wake, true)
    }
    pub fn new_with_osc52(
        profile: Profile,
        dir: &Path,
        size: Size,
        palette: Palette,
        wake: Sender<()>,
        osc52: bool,
    ) -> io::Result<Self> {
        let (path, args) = profile.program()?;
        Self::spawn(&path, args, dir, size, palette, wake, None, osc52)
    }
    /// Direct launch for callers supplying a trusted absolute executable path.
    /// Terminal text and file associations never enter this path.
    pub fn start(
        path: &Path,
        args: Vec<String>,
        dir: &Path,
        size: Size,
        palette: Palette,
        wake: Sender<()>,
    ) -> io::Result<Self> {
        Self::spawn(path, args, dir, size, palette, wake, None, true)
    }

    /// The two lane identifiers are injected into this PTY only. Process-global
    /// environment mutation would leak them into unrelated tabs.
    pub fn start_bound(
        path: &Path,
        args: Vec<String>,
        dir: &Path,
        size: Size,
        palette: Palette,
        wake: Sender<()>,
        lane: Option<&crate::lanes::Lease>,
    ) -> io::Result<Self> {
        Self::spawn(path, args, dir, size, palette, wake, lane, true)
    }

    /// Launch a trusted absolute executable path with explicit lane binding and OSC 52 policy.
    #[cfg(not(target_arch = "wasm32"))]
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
        if !path.is_absolute() || !dir.is_absolute() || !dir.is_dir() {
            return Err(invalid("Use an absolute program and working directory"));
        }
        let program = path
            .to_str()
            .ok_or_else(|| invalid("Invalid program path"))?
            .to_string();
        // Alacritty escapes arguments, but its Windows command-line builder
        // appends the executable verbatim with a null lpApplicationName.
        #[cfg(windows)]
        let program = {
            if program.contains('"') {
                return Err(invalid("Invalid executable name"));
            }
            format!("\"{program}\"")
        };
        let mut options = tty::Options {
            shell: Some(tty::Shell::new(program, args)),
            working_directory: Some(dir.to_path_buf()),
            drain_on_exit: true,
            env: [
                ("TERM".into(), "xterm-256color".into()),
                ("COLORTERM".into(), "truecolor".into()),
                ("TERM_PROGRAM".into(), "Pirogue".into()),
                (
                    "TERM_PROGRAM_VERSION".into(),
                    env!("CARGO_PKG_VERSION").into(),
                ),
            ]
            .into(),
            #[cfg(windows)]
            escape_args: true,
        };
        // This opaque routing hint follows a PTY when a tab moves. It is
        // neither a capability nor an agent's conversation identifier.
        let mut seed = [0; 16];
        getrandom::fill(&mut seed).map_err(|_| invalid("Cannot assign terminal identity"))?;
        let session = format!("{:032x}", u128::from_ne_bytes(seed));
        options.env.insert("PIROGUE_TAB".into(), session.clone());
        if let Some(lease) = lane {
            for (key, value) in lease.env() {
                options.env.insert(key.into(), value.into());
            }
        } else {
            // An unbound shell must not inherit a parent client's run token
            // when Pirogue itself was launched from inside another lane.
            for key in ["PIROGUE_LANE", "PIROGUE_RUN"] {
                if std::env::var_os(key).is_some() {
                    options.env.insert(key.into(), String::new());
                }
            }
        }
        let proxy = Listener::new(wake, size, palette);
        let state = Arc::new(FairMutex::new(Term::new(
            config(osc52),
            &size,
            proxy.clone(),
        )));
        let pty = tty::new(&options, size.window(), 0)?;
        #[cfg(windows)]
        let child_pid = pty.child_watcher().pid().map(|pid| pid.get());
        #[cfg(unix)]
        let child_pid = Some(pty.child().id());
        let run = EventLoop::new(state.clone(), proxy.clone(), pty, true, false)?;
        let tx = run.channel();
        let _ = proxy.0.tx.set(tx.clone());
        // The detached loop owns the PTY. Its destructor can wait for console
        // drainage on Windows and must never run on the paint thread.
        drop(run.spawn());
        proxy.wake();
        Ok(Self {
            state,
            proxy,
            tx,
            child_pid,
            session,
            size,
            display: Display::default(),
        })
    }
    /// Process created with this PTY. Its identity never comes from terminal output.
    pub fn child_pid(&self) -> Option<u32> {
        self.child_pid
    }
    pub fn session(&self) -> &str {
        &self.session
    }
    pub fn size(&self) -> Size {
        self.size
    }
    pub fn resize(&mut self, size: Size) {
        if self.size == size {
            return;
        }
        self.size = size;
        self.state.lock().resize(size);
        if let Ok(mut info) = self.proxy.0.info.lock() {
            info.size = size;
        }
        let _ = self.tx.send(Msg::Resize(size.window()));
        self.proxy.wake();
    }
    pub fn palette(&self, palette: Palette) {
        if let Ok(mut info) = self.proxy.0.info.lock() {
            info.palette = palette;
        }
    }
    pub fn output_epoch(&self) -> u64 {
        self.proxy.0.output.load(Ordering::Relaxed)
    }
    /// Retarget only repaint notifications. The PTY, grid, selection, exit
    /// watcher and scrollback all remain owned by this same terminal.
    pub fn move_window(&self, destination: Sender<()>) {
        let mut wake = self.proxy.0.wake.lock().unwrap_or_else(|e| e.into_inner());
        *wake = destination;
        self.proxy.0.dirty.store(true, Ordering::Release);
        let _ = wake.try_send(());
    }

    pub fn outcome(&self) -> Option<std::process::ExitStatus> {
        self.proxy.0.outcome.get().copied()
    }
    pub fn exited(&self) -> bool {
        self.proxy.0.exited.load(Ordering::Acquire)
    }
    pub fn bell(&self) -> bool {
        self.proxy.0.bell.swap(false, Ordering::AcqRel)
    }
    /// The latest clipboard write the program requested, once.
    pub fn take_write(&self) -> Option<copy::Write> {
        self.proxy.0.write.lock().ok()?.take()
    }
    /// The latest clipboard read the program requested, once.
    pub fn take_read(&self) -> Option<copy::Read> {
        self.proxy.0.read.lock().ok()?.take()
    }
    /// Answer a clipboard read with text the user allowed the program to see.
    pub fn answer(&self, read: &copy::Read, text: &str) {
        self.input(read.reply(text));
    }
    pub fn input(&self, data: Vec<u8>) {
        if !data.is_empty() && data.len() <= input::INPUT_LIMIT && !self.exited() {
            let _ = self.tx.send(Msg::Input(data.into()));
        }
    }
    pub fn type_bytes(&self, data: Vec<u8>) {
        {
            let mut term = self.state.lock();
            if term.grid().display_offset() != 0 {
                term.scroll_display(Scroll::Bottom);
            }
            term.selection = None;
        }
        self.input(data);
        self.proxy.wake();
    }
    pub fn scroll(&self, by: Scroll) {
        self.state.lock().scroll_display(by);
        self.proxy.wake();
    }
    pub fn copy(&self) -> Option<String> {
        self.state
            .lock()
            .selection_to_string()
            .filter(|s| !s.is_empty())
    }
    /// Copy the selection and dismiss it, as Windows Terminal does, so the next Ctrl+C reaches
    /// the program as an interrupt instead of copying the same text again.
    pub fn copy_and_clear(&self) -> Option<String> {
        let text = {
            let mut term = self.state.lock();
            let text = term.selection_to_string().filter(|s| !s.is_empty());
            if text.is_some() {
                term.selection = None;
            }
            text
        };
        if text.is_some() {
            self.proxy.wake();
        }
        text
    }
    pub fn select_all(&self) {
        let mut t = self.state.lock();
        let mut sel = Selection::new(
            SelectionType::Lines,
            Point::new(t.topmost_line(), Column(0)),
            Side::Left,
        );
        sel.update(
            Point::new(t.bottommost_line(), t.last_column()),
            Side::Right,
        );
        t.selection = Some(sel);
        self.proxy.wake();
    }
    pub fn select(&self, r: usize, c: usize, side: Side, begin: Option<SelectionType>) {
        let mut term = self.state.lock();
        let vp = Point::new(
            r.min(term.screen_lines() - 1),
            Column(c.min(term.columns() - 1)),
        );
        let pt = viewport_to_point(term.grid().display_offset(), vp);
        if let Some(ty) = begin {
            term.selection = Some(Selection::new(ty, pt, side));
        } else if let Some(sel) = &mut term.selection {
            sel.update(pt, side);
        }
        self.proxy.wake();
    }
    /// Copy only invalidated rows. All layout and glyph rasterization happen
    /// after the PTY lock is released, even for a frame-sized redraw.
    pub fn refresh(&mut self) -> bool {
        // Show what a key press printed in the same frame.
        #[cfg(target_arch = "wasm32")]
        self.pump();
        if !self.proxy.0.dirty.swap(false, Ordering::AcqRel) {
            return false;
        }
        let mut t = self.state.lock();
        let rows = t.screen_lines();
        let d = &mut self.display;
        d.lines.resize_with(rows, Vec::new);
        d.changed.resize(rows, true);
        match t.damage() {
            TermDamage::Full => d.changed.fill(true),
            TermDamage::Partial(damage) => {
                for row in damage {
                    if let Some(ch) = d.changed.get_mut(row.line) {
                        *ch = true;
                    }
                }
            }
        }
        t.reset_damage();
        let view = t.renderable_content();
        if d.selection != view.selection
            || d.offset != view.display_offset
            || (0..alacritty_terminal::term::color::COUNT).any(|i| d.colors[i] != view.colors[i])
        {
            d.changed.fill(true);
        }
        d.colors = *view.colors;
        d.selection = view.selection;
        d.mode = view.mode;
        d.offset = view.display_offset;
        d.history = t.history_size();
        d.cursor = point_to_viewport(d.offset, view.cursor.point)
            .filter(|p| p.line < rows && view.cursor.shape != CursorShape::Hidden)
            .map(|p| (p.line, p.column.0, view.cursor.shape));
        for r in (0..rows).filter(|&r| d.changed[r]) {
            let line = Line(r as i32 - d.offset as i32);
            d.lines[r].clear();
            d.lines[r].extend_from_slice(&t.grid()[line][..]);
        }
        true
    }
}

/// Programs may ask to write or read the clipboard (OSC 52) unless disabled.
/// When enabled, the UI decides each request.
fn config(osc52: bool) -> Config {
    Config {
        scrolling_history: 6_000,
        osc52: if osc52 {
            Osc52::CopyPaste
        } else {
            Osc52::Disabled
        },
        ..Config::default()
    }
}

impl Drop for Terminal {
    fn drop(&mut self) {
        let _ = self.tx.send(Msg::Shutdown);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alacritty_terminal::vte::ansi::{Processor, Rgb};

    fn listener() -> (Listener, crossbeam_channel::Receiver<()>) {
        let (wake, woken) = crossbeam_channel::bounded(1);
        let palette = Palette([Rgb::default(); alacritty_terminal::term::color::COUNT]);
        (
            Listener::new(wake, Size::new(80, 24, 8, 16), palette),
            woken,
        )
    }

    /// Everything the terminal state machine reports for `bytes` written by a program.
    fn events(bytes: &[u8], osc52: bool) -> Vec<String> {
        #[derive(Clone, Default)]
        struct Recorder(Arc<Mutex<Vec<String>>>);
        impl EventListener for Recorder {
            fn send_event(&self, event: Event) {
                self.0.lock().unwrap().push(format!("{event:?}"));
            }
        }
        let recorder = Recorder::default();
        let mut term = Term::new(config(osc52), &Size::new(80, 24, 8, 16), recorder.clone());
        Processor::<alacritty_terminal::vte::ansi::StdSyncHandler>::new().advance(&mut term, bytes);
        recorder.0.lock().unwrap().clone()
    }

    #[test]
    fn programs_can_ask_to_write_and_read_the_clipboard() {
        let seen = events(b"\x1b]52;c;aGk=\x07\x1b]52;c;?\x07", true);
        assert!(
            seen.contains(&"ClipboardStore(Clipboard, hi)".to_string()),
            "{seen:?}"
        );
        assert!(
            seen.contains(&"ClipboardLoad(Clipboard)".to_string()),
            "{seen:?}"
        );
    }

    #[test]
    fn osc52_disabled_ignores_clipboard_requests() {
        let seen = events(b"\x1b]52;c;aGk=\x07\x1b]52;c;?\x07", false);
        assert!(seen.is_empty(), "{seen:?}");
    }

    #[test]
    fn the_latest_clipboard_requests_wait_for_the_ui_once() {
        let (proxy, woken) = listener();
        let store = |ty, text: &str| Event::ClipboardStore(ty, text.into());
        proxy.send_event(store(ClipboardType::Clipboard, "one"));
        proxy.send_event(store(ClipboardType::Clipboard, "two"));
        // X11's primary selection isn't the clipboard and never reaches it.
        proxy.send_event(store(ClipboardType::Selection, "three"));
        assert!(woken.try_recv().is_ok());
        let write = proxy.0.write.lock().unwrap().take().unwrap();
        assert_eq!(write.text.as_deref(), Ok("two"));
        assert!(proxy.0.write.lock().unwrap().is_none());

        let load = |ty, tag: &'static str| {
            Event::ClipboardLoad(ty, Arc::new(move |text: &str| format!("{tag}:{text}")))
        };
        proxy.send_event(load(ClipboardType::Selection, "primary"));
        assert!(proxy.0.read.lock().unwrap().is_none());
        proxy.send_event(load(ClipboardType::Clipboard, "first"));
        proxy.send_event(load(ClipboardType::Clipboard, "second"));
        let read = proxy.0.read.lock().unwrap().take().unwrap();
        assert_eq!(read.reply("hi"), b"second:hi");
    }
}
