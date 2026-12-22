//! One Alacritty state machine and a real PTY per tab. The parser never calls
//! egui. A one-slot notification channel coalesces bursts from all tabs.
pub mod address;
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

/// The user's selection, kept across redraws. Alacritty drops a selection
/// whenever a program erases a line or screen area under it, which agent
/// interfaces do on every redraw. The highlight returns while the same text
/// is in place, and the text the user last saw highlighted stays copyable.
#[derive(Default)]
struct Gesture {
    kept: Option<Kept>,
    /// The selection while the button is held, in case a redraw drops it.
    drag: Option<Selection>,
}

struct Kept {
    /// Where the text was. A resize that changes the column count moves
    /// every cell, so only the text survives it.
    selection: Option<Selection>,
    text: String,
}

/// Larger selections are still copyable but are not compared on redraw.
const RESTORE_LIMIT: usize = 256 * 1024;

fn restore<T>(kept: &mut Option<Kept>, term: &mut Term<T>) {
    let Some(k) = kept else { return };
    match (&term.selection, &k.selection) {
        // Follow Alacritty's rotation as output scrolls.
        (Some(live), _) => k.selection = Some(live.clone()),
        (None, Some(place)) if k.text.len() <= RESTORE_LIMIT => {
            term.selection = Some(place.clone());
            if term.selection_to_string().as_deref() != Some(k.text.as_str()) {
                term.selection = None;
            }
        }
        _ => (),
    }
}

/// Resize the emulator and carry the remembered selections the way Alacritty
/// carries its own: moved with the content when only the line count changes,
/// dropped when the column count changes. Restoring old coordinates on a
/// narrower grid would index past the end of a row, so only the kept text
/// survives that.
///
/// A height change can move the content into or out of the scrollback. When a
/// redraw has hidden the selection, its position is lent to Alacritty for the
/// resize, so it moves by exactly the lines the content moved, and then stays
/// hidden until `restore` finds its text again. A hidden drag that cannot be
/// lent alongside the kept selection is dropped rather than left behind.
fn resize_keeping<T>(gesture: &mut Gesture, term: &mut Term<T>, size: Size) {
    let columns_changed = term.columns() != size.columns();
    let lent = if columns_changed || term.selection.is_some() {
        None
    } else if let Some(place) = gesture.kept.as_ref().and_then(|k| k.selection.clone()) {
        term.selection = Some(place);
        gesture.drag = None;
        Some(true)
    } else if let Some(place) = gesture.drag.clone() {
        term.selection = Some(place);
        Some(false)
    } else {
        None
    };
    term.resize(size);
    match lent {
        Some(kept) => {
            let moved = term.selection.take();
            match (kept, &mut gesture.kept) {
                (true, Some(k)) => k.selection = moved,
                _ => gesture.drag = moved,
            }
        }
        None => {
            if gesture.drag.is_some() {
                gesture.drag = term.selection.clone();
            }
            if let Some(k) = &mut gesture.kept {
                k.selection = term.selection.clone();
            }
        }
    }
}

pub struct Terminal {
    state: Arc<FairMutex<Term<Listener>>>,
    proxy: Listener,
    tx: EventLoopSender,
    child_pid: Option<u32>,
    session: String,
    size: Size,
    gesture: Mutex<Gesture>,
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
            gesture: Mutex::default(),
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
        {
            let mut term = self.state.lock();
            resize_keeping(&mut self.gesture(), &mut term, size);
        }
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
        self.gesture().kept = None;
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
    fn gesture(&self) -> std::sync::MutexGuard<'_, Gesture> {
        self.gesture.lock().unwrap_or_else(|e| e.into_inner())
    }
    /// The selected text, or the text of the user's last selection that a
    /// program has since redrawn away.
    pub fn copy(&self) -> Option<String> {
        let live = self
            .state
            .lock()
            .selection_to_string()
            .filter(|s| !s.is_empty());
        live.or_else(|| self.gesture().kept.as_ref().map(|k| k.text.clone()))
    }
    /// Copy the selection and dismiss it, as Windows Terminal does, so the next Ctrl+C reaches
    /// the program as an interrupt instead of copying the same text again.
    ///
    /// A program can clear Alacritty's selection between frames, so this also takes the text
    /// of the user's last selection while it was highlighted in the last painted frame.
    /// `hidden` accepts it even after it disappeared, for gestures that cannot mean an
    /// interrupt, such as Ctrl+Shift+C or the menu.
    pub fn copy_and_clear(&self, hidden: bool) -> Option<String> {
        let shown = hidden || self.display.selection.is_some();
        let text = {
            let mut term = self.state.lock();
            let mut gesture = self.gesture();
            let text = term
                .selection_to_string()
                .filter(|s| !s.is_empty())
                .or_else(|| {
                    gesture
                        .kept
                        .as_ref()
                        .filter(|_| shown)
                        .map(|k| k.text.clone())
                });
            if text.is_some() {
                term.selection = None;
                gesture.kept = None;
            }
            text
        };
        if text.is_some() {
            self.proxy.wake();
        }
        text
    }
    /// Whether a copy gesture would find text, without taking it.
    pub fn has_selection(&self) -> bool {
        self.display.selection.is_some() || self.gesture().kept.is_some()
    }
    /// Remember the selection at the end of a gesture, so it survives a redraw.
    pub fn keep_selection(&self) {
        let kept = {
            let term = self.state.lock();
            term.selection
                .clone()
                .zip(term.selection_to_string().filter(|s| !s.is_empty()))
                .map(|(selection, text)| Kept {
                    selection: Some(selection),
                    text,
                })
        };
        let mut gesture = self.gesture();
        gesture.drag = None;
        gesture.kept = kept;
    }
    pub fn select_all(&self) {
        self.select_everything();
        self.keep_selection();
    }
    fn select_everything(&self) {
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
        let mut gesture = self.gesture();
        if begin.is_some() {
            gesture.kept = None;
        }
        let vp = Point::new(
            r.min(term.screen_lines() - 1),
            Column(c.min(term.columns() - 1)),
        );
        let pt = viewport_to_point(term.grid().display_offset(), vp);
        if let Some(ty) = begin {
            term.selection = Some(Selection::new(ty, pt, side));
        } else {
            // A redraw may have dropped the selection while the button is held.
            if term.selection.is_none() {
                term.selection = gesture.drag.clone();
            }
            if let Some(sel) = &mut term.selection {
                sel.update(pt, side);
            }
        }
        gesture.drag = term.selection.clone();
        drop((term, gesture));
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
        restore(&mut self.gesture().kept, &mut t);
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

#[cfg(test)]
mod selection_tests {
    use super::*;
    use alacritty_terminal::{event::VoidListener, vte::ansi::Processor};

    fn screen(text: &[u8]) -> (Term<VoidListener>, Processor) {
        let mut term = Term::new(Config::default(), &Size::new(40, 6, 8, 16), VoidListener);
        let mut parser: Processor = Processor::new();
        parser.advance(&mut term, text);
        (term, parser)
    }

    fn kept(term: &mut Term<VoidListener>, line: i32, from: usize, to: usize) -> Option<Kept> {
        let mut sel = Selection::new(
            SelectionType::Simple,
            Point::new(Line(line), Column(from)),
            Side::Left,
        );
        sel.update(Point::new(Line(line), Column(to)), Side::Right);
        term.selection = Some(sel.clone());
        let text = term.selection_to_string().unwrap();
        Some(Kept {
            selection: Some(sel),
            text,
        })
    }

    #[test]
    fn a_redraw_of_the_same_text_keeps_the_highlight() {
        let (mut term, mut parser) = screen(b"prompt\r\nselect me please\r\nspinner 1");
        let mut kept = kept(&mut term, 1, 7, 8);
        assert_eq!(kept.as_ref().unwrap().text, "me");
        // Ink erases and rewrites its lines on every spinner frame.
        parser.advance(
            &mut term,
            b"\x1b[1A\r\x1b[2Kselect me please\r\n\x1b[2Kspinner 2",
        );
        assert!(term.selection.is_none(), "Alacritty drops it on erase");
        restore(&mut kept, &mut term);
        assert_eq!(term.selection_to_string().as_deref(), Some("me"));
    }

    #[test]
    fn changed_text_is_not_highlighted_but_stays_copyable() {
        let (mut term, mut parser) = screen(b"select me please");
        let mut kept = kept(&mut term, 0, 7, 8);
        parser.advance(&mut term, b"\r\x1b[2Kselect it please");
        restore(&mut kept, &mut term);
        assert!(term.selection.is_none());
        assert_eq!(kept.unwrap().text, "me");
    }

    #[test]
    fn a_clear_screen_and_identical_repaint_keeps_the_highlight() {
        let (mut term, mut parser) = screen(b"one\r\ntwo\r\nthree");
        let mut kept = kept(&mut term, 1, 0, 2);
        parser.advance(&mut term, b"\x1b[H\x1b[2Jone\r\ntwo\r\nthree");
        assert!(term.selection.is_none());
        restore(&mut kept, &mut term);
        assert_eq!(term.selection_to_string().as_deref(), Some("two"));
    }

    fn block(term: &mut Term<VoidListener>) -> Gesture {
        let mut sel = Selection::new(
            SelectionType::Block,
            Point::new(Line(0), Column(50)),
            Side::Right,
        );
        sel.update(Point::new(Line(1), Column(60)), Side::Right);
        term.selection = Some(sel.clone());
        let text = term.selection_to_string().unwrap();
        Gesture {
            kept: Some(Kept {
                selection: Some(sel.clone()),
                text,
            }),
            drag: Some(sel),
        }
    }

    #[test]
    fn a_narrower_grid_keeps_the_text_but_not_the_old_columns() {
        let wide = Size::new(80, 6, 8, 16);
        let mut term = Term::new(Config::default(), &wide, VoidListener);
        let mut parser: Processor = Processor::new();
        let row = |c: u8| [c; 80];
        parser.advance(&mut term, &row(b'a'));
        parser.advance(&mut term, b"\r\n");
        parser.advance(&mut term, &row(b'b'));
        let mut gesture = block(&mut term);
        let text = gesture.kept.as_ref().unwrap().text.clone();
        assert_eq!(text, format!("{}\n{}", "a".repeat(10), "b".repeat(10)));

        resize_keeping(&mut gesture, &mut term, Size::new(40, 6, 8, 16));
        restore(&mut gesture.kept, &mut term);
        assert!(term.selection.is_none());
        assert!(gesture.drag.is_none());
        // This panicked when the old block was put back on 40 columns.
        assert_eq!(term.selection_to_string(), None);
        assert_eq!(gesture.kept.unwrap().text, text);
    }

    #[test]
    fn a_taller_grid_keeps_the_highlight() {
        let mut term = Term::new(Config::default(), &Size::new(80, 6, 8, 16), VoidListener);
        let mut parser: Processor = Processor::new();
        parser.advance(&mut term, &[b'a'; 80]);
        parser.advance(&mut term, b"\r\n");
        parser.advance(&mut term, &[b'b'; 80]);
        let mut gesture = block(&mut term);
        let text = gesture.kept.as_ref().unwrap().text.clone();

        resize_keeping(&mut gesture, &mut term, Size::new(80, 9, 8, 16));
        term.selection = None;
        restore(&mut gesture.kept, &mut term);
        assert_eq!(term.selection_to_string(), Some(text));
        assert!(gesture.drag.is_some());
    }

    #[test]
    fn a_taller_grid_keeps_a_selection_a_redraw_had_hidden() {
        let mut term = Term::new(Config::default(), &Size::new(80, 6, 8, 16), VoidListener);
        let mut parser: Processor = Processor::new();
        parser.advance(&mut term, &[b'a'; 80]);
        parser.advance(&mut term, b"\r\n");
        parser.advance(&mut term, &[b'b'; 80]);
        let mut gesture = block(&mut term);
        let text = gesture.kept.as_ref().unwrap().text.clone();
        // A program redraw dropped Alacritty's copy just before the resize.
        term.selection = None;
        resize_keeping(&mut gesture, &mut term, Size::new(80, 9, 8, 16));
        restore(&mut gesture.kept, &mut term);
        assert_eq!(term.selection_to_string(), Some(text));
    }

    #[test]
    fn a_hidden_selection_moves_with_the_content_through_scrollback() {
        // The cursor sits on the last line, so a shorter grid pushes the top
        // lines into the scrollback and a taller one brings them back.
        let (mut term, mut parser) = screen(b"one\r\ntwo\r\nthree\r\nfour\r\nfive\r\nsix");
        let mut gesture = Gesture {
            kept: kept(&mut term, 4, 0, 3),
            drag: None,
        };
        assert_eq!(gesture.kept.as_ref().unwrap().text, "five");
        for lines in [4, 6, 3] {
            // Streaming output redrew the screen and dropped Alacritty's copy.
            parser.advance(&mut term, b"\x1b[s\x1b[u");
            term.selection = None;
            resize_keeping(&mut gesture, &mut term, Size::new(40, lines, 8, 16));
            restore(&mut gesture.kept, &mut term);
            assert_eq!(
                term.selection_to_string().as_deref(),
                Some("five"),
                "{lines} lines"
            );
        }
    }
}
