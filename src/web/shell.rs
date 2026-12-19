//! The program in every tab of the browser demo. It edits a line like Piro, parses it with
//! Piro's own parser and runs Piro's own tools, but over the demo's in-memory files. A few
//! well-known commands replay invented output. Everything else says plainly that it can't run.
#[path = "../shell/builtin.rs"]
mod builtin;
#[path = "../shell/parse.rs"]
mod parse;

use crate::clock::Instant;
use crate::files::{clean, home, invalid, label, unsafe_char};
use crate::{fs, web};
pub use parse::quoted;
use std::collections::{BTreeMap, VecDeque};
use std::ffi::OsString;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;
use unicode_width::UnicodeWidthChar;

const TOOLS: &[&str] = &["grep", "find", "disk", "apps", "clean", "lane"];
const COMMANDS: &[&str] = &[
    "apps", "cargo", "cat", "cd", "clean", "clear", "disk", "echo", "exit", "find", "grep", "help",
    "lane", "ls", "npm", "piro", "pwd",
];
const HELP: &str = "This is a demo shell in your browser. Its files are invented and nothing runs
on your computer. Tab completes, the arrow keys recall commands.

  ls [DIR]   cd DIR   pwd        Look around the storefront project
  cat FILE   echo ...   clear    Read a file, print text, clear the screen
  piro find cart                 Search file names
  piro grep cart_total           Search inside files
  piro disk assets               Show what takes up space
  piro apps    piro lane list    The same data as the Apps and Lanes pages
  cargo test   npm run dev       Replay a test run or a dev server
  exit                           End this session

Ctrl+click a path in the output to open it in Files.";

/// Only names the program. The demo shell decides what to show for it.
pub fn resolve_program(name: &str) -> io::Result<PathBuf> {
    Ok(Path::new(web::BIN).join(name))
}

/// The lane variables of the session whose command is running, as its environment would hold.
static CONTEXT: Mutex<Vec<(&str, String)>> = Mutex::new(Vec::new());

pub(crate) fn context(key: &str) -> Result<String, std::env::VarError> {
    let vars = CONTEXT.lock().unwrap_or_else(|e| e.into_inner());
    let found = vars.iter().find(|(name, _)| *name == key);
    found
        .map(|(_, value)| value.clone())
        .ok_or(std::env::VarError::NotPresent)
}

/// What a program list would show for each session, by invented process number.
pub(crate) struct Process {
    pub name: String,
    pub children: Vec<u32>,
    pub dir: PathBuf,
}

static PROCESSES: Mutex<BTreeMap<u32, Process>> = Mutex::new(BTreeMap::new());

pub(crate) fn processes<T>(f: impl FnOnce(&BTreeMap<u32, Process>) -> T) -> T {
    f(&PROCESSES.lock().unwrap_or_else(|e| e.into_inner()))
}

/// Output that arrives over time, as a real command's would.
struct Replay {
    name: &'static str,
    /// Text, then the pause after it in milliseconds.
    steps: VecDeque<(u32, String)>,
    due: Instant,
    /// A dev server keeps logging requests until Ctrl+C.
    serving: Option<u64>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Piro,
    Bash,
    /// A monitor has no prompt and ignores keys.
    Monitor,
}

pub(crate) struct Demo {
    pid: u32,
    kind: Kind,
    vars: Vec<(&'static str, String)>,
    out: Vec<u8>,
    cols: usize,
    dir: PathBuf,
    previous: PathBuf,
    line: Vec<char>,
    at: usize,
    /// Terminal rows between the prompt's first row and the cursor.
    below: usize,
    history: Vec<String>,
    recall: usize,
    status: u8,
    replay: Option<Replay>,
    ended: bool,
}

impl Demo {
    pub fn new(
        program: &Path,
        args: &[String],
        dir: &Path,
        cols: u16,
        vars: Vec<(&'static str, String)>,
    ) -> Self {
        static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(4120);
        let pid = NEXT.fetch_add(36, std::sync::atomic::Ordering::Relaxed);
        let name = program.file_name().unwrap_or_default().to_string_lossy();
        let mut demo = Self {
            pid,
            kind: match &*name {
                "bash" => Kind::Bash,
                "hogwatch-tui" => Kind::Monitor,
                _ => Kind::Piro,
            },
            vars,
            out: Vec::new(),
            cols: cols.into(),
            dir: dir.to_owned(),
            previous: dir.to_owned(),
            line: Vec::new(),
            at: 0,
            below: 0,
            history: ["piro grep cart_total", "npm run dev", "cargo test"]
                .map(String::from)
                .into(),
            recall: 3,
            status: 0,
            replay: None,
            ended: false,
        };
        demo.greet(&name);
        demo.register();
        if demo.kind != Kind::Monitor {
            demo.prompt();
        }
        // The first tabs open with something already on screen.
        if let [.., flag, command] = args
            && flag == "--replay"
        {
            demo.input(command.as_bytes());
            demo.input(b"\r");
            if let Some(replay) = &mut demo.replay {
                replay.steps.iter_mut().for_each(|s| s.0 = 0);
                replay.due = Instant::now();
            }
            demo.poll(Instant::now());
        }
        demo
    }

    fn greet(&mut self, program: &str) {
        match program {
            "bash" => self.say("\x1b[90mA demo shell in your browser. Type help.\x1b[0m\n"),
            "hogwatch-tui" => self.say(
                "\x1b[1;36mHogwatch\x1b[0m\n\n\
                 In the app, this tab runs Hogwatch's terminal view with live readings from your\n\
                 computer. This demo can't see your computer, so there is nothing to show here.\n",
            ),
            "claude" | "codex" | "agy" => self.say(&format!(
                "In the app, this lane starts \x1b[1m{program}\x1b[0m in {}.\n\
                 \x1b[90mNo agent runs in this browser demo. Here is the demo shell instead.\x1b[0m\n\n",
                label(&self.dir.clone())
            )),
            _ => self.say(&format!(
                "\x1b[1;36mPiro\x1b[0m  {}    \x1b[90mBrowser demo   help lists commands\x1b[0m\n",
                env!("CARGO_PKG_VERSION")
            )),
        }
    }

    pub fn pid(&self) -> u32 {
        self.pid
    }
    pub fn ended(&self) -> bool {
        self.ended
    }
    pub fn resize(&mut self, cols: u16) {
        self.cols = cols.into();
        // The terminal reflows the prompt itself. Only remember where the cursor now is.
        self.below = (self.prompt_text().1 + width(&self.line[..self.at])) / self.cols;
    }

    fn register(&self) {
        let mut all = PROCESSES.lock().unwrap_or_else(|e| e.into_inner());
        let name = match self.kind {
            Kind::Piro => "piro",
            Kind::Bash => "bash",
            Kind::Monitor => "hogwatch-tui",
        };
        let child = self.pid + 4;
        let process = |name: &str, children| Process {
            name: name.into(),
            children,
            dir: self.dir.clone(),
        };
        if let Some(replay) = &self.replay {
            all.insert(self.pid, process(name, vec![child]));
            all.insert(child, process(replay.name, vec![]));
        } else {
            all.insert(self.pid, process(name, vec![]));
            all.remove(&child);
        }
    }

    fn say(&mut self, text: &str) {
        for part in text.split_inclusive('\n') {
            match part.strip_suffix('\n') {
                Some(line) => {
                    self.out.extend_from_slice(line.as_bytes());
                    self.out.extend_from_slice(b"\r\n");
                }
                None => self.out.extend_from_slice(part.as_bytes()),
            }
        }
    }

    /// The prompt with its colors, and its width in cells.
    fn prompt_text(&self) -> (String, usize) {
        let dir = label(&self.dir);
        let failed = match self.status {
            0 => String::new(),
            n => format!(" [{n}]"),
        };
        let (text, plain) = if self.kind == Kind::Bash {
            let dir = match dir.strip_prefix(web::HOME) {
                Some(rest) => format!("~{rest}"),
                None => dir,
            };
            (
                format!("\x1b[1;32mdemo\x1b[0m:\x1b[1;34m{dir}\x1b[0m$ "),
                format!("demo:{dir}$ "),
            )
        } else {
            (
                format!("\x1b[1;36m{dir}\x1b[0;31m{failed}\x1b[0;32m > \x1b[0m"),
                format!("{dir}{failed} > "),
            )
        };
        let cells = plain.chars().filter_map(UnicodeWidthChar::width).sum();
        (text, cells)
    }

    fn prompt(&mut self) {
        self.line.clear();
        self.at = 0;
        self.below = 0;
        self.recall = self.history.len();
        self.draw();
    }

    /// Repaint from the start of the prompt, then put the cursor back inside the line.
    fn draw(&mut self) {
        let (prompt, cells) = self.prompt_text();
        let mut text = String::from("\r");
        if self.below > 0 {
            text += &format!("\x1b[{}A", self.below);
        }
        text += &prompt;
        text.extend(&self.line);
        let end = cells + width(&self.line);
        if end.is_multiple_of(self.cols) {
            text += "\r\n";
        }
        text += "\x1b[J";
        let cursor = cells + width(&self.line[..self.at]);
        let up = end / self.cols - cursor / self.cols;
        if up > 0 {
            text += &format!("\x1b[{up}A");
        }
        text += &format!("\x1b[{}G", cursor % self.cols + 1);
        self.below = cursor / self.cols;
        self.out.extend_from_slice(text.as_bytes());
    }

    /// Keys and pasted text, encoded for a terminal as the app would send them to a program.
    pub fn input(&mut self, bytes: &[u8]) {
        if self.kind == Kind::Monitor {
            return;
        }
        let text = String::from_utf8_lossy(bytes).into_owned();
        let mut chars = text.chars().peekable();
        while !self.ended
            && let Some(c) = chars.next()
        {
            if self.replay.is_some() {
                if c == '\x03' {
                    self.say("^C\n");
                    self.finish(130);
                }
                continue;
            }
            match c {
                '\x1b' => {
                    let mut code = String::new();
                    if matches!(chars.peek(), Some('[' | 'O')) {
                        chars.next();
                        for c in chars.by_ref() {
                            code.push(c);
                            if c.is_ascii_alphabetic() || c == '~' {
                                break;
                            }
                        }
                    }
                    self.motion(&code);
                }
                '\r' | '\n' => self.enter(),
                '\t' => self.complete(),
                '\x03' => {
                    self.at = self.line.len();
                    self.draw();
                    self.say("\n");
                    self.status = 130;
                    self.prompt();
                }
                '\x04' if self.line.is_empty() => {
                    self.say("\n");
                    self.ended = true;
                }
                '\x01' => self.motion("H"),
                '\x05' => self.motion("F"),
                '\x7f' | '\x08' if self.at > 0 => {
                    self.at -= 1;
                    self.line.remove(self.at);
                    self.draw();
                }
                '\x17' => {
                    let start = self.word(false);
                    self.line.drain(start..self.at);
                    self.at = start;
                    self.draw();
                }
                '\x15' => {
                    self.line.drain(..self.at);
                    self.at = 0;
                    self.draw();
                }
                '\x0b' => {
                    self.line.truncate(self.at);
                    self.draw();
                }
                '\x0c' => {
                    self.out.extend_from_slice(b"\x1b[2J\x1b[H");
                    self.below = 0;
                    self.draw();
                }
                c if !c.is_control() && self.line.len() < 2000 => {
                    self.line.insert(self.at, c);
                    self.at += 1;
                    self.draw();
                }
                _ => {}
            }
        }
    }

    fn word(&self, forward: bool) -> usize {
        let mut at = self.at;
        if forward {
            while at < self.line.len() && self.line[at] == ' ' {
                at += 1;
            }
            while at < self.line.len() && self.line[at] != ' ' {
                at += 1;
            }
        } else {
            while at > 0 && self.line[at - 1] == ' ' {
                at -= 1;
            }
            while at > 0 && self.line[at - 1] != ' ' {
                at -= 1;
            }
        }
        at
    }

    fn motion(&mut self, code: &str) {
        match code {
            "A" if self.recall > 0 => {
                self.recall -= 1;
                self.line = self.history[self.recall].chars().collect();
                self.at = self.line.len();
            }
            "B" if self.recall < self.history.len() => {
                self.recall += 1;
                let line = self.history.get(self.recall);
                self.line = line.map_or_else(Vec::new, |s| s.chars().collect());
                self.at = self.line.len();
            }
            "C" if self.at < self.line.len() => self.at += 1,
            "D" if self.at > 0 => self.at -= 1,
            "1;5C" | "1;3C" => self.at = self.word(true),
            "1;5D" | "1;3D" => self.at = self.word(false),
            "H" | "1~" => self.at = 0,
            "F" | "4~" => self.at = self.line.len(),
            "3~" if self.at < self.line.len() => {
                self.line.remove(self.at);
            }
            _ => return,
        }
        self.draw();
    }

    fn complete(&mut self) {
        let head: String = self.line[..self.at].iter().collect();
        let Ok((start, word, first)) = parse::completing(&head) else {
            return;
        };
        let split = word.rfind('/').map_or(0, |i| i + 1);
        let (folder, partial) = word.split_at(split);
        let mut options = Vec::new();
        if first && folder.is_empty() {
            let names = COMMANDS.iter().filter(|n| n.starts_with(partial));
            options.extend(names.map(|n| format!("{n} ")));
        } else if let Ok(dir) = self.locate(if folder.is_empty() { "." } else { folder }) {
            for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
                let name = entry.file_name().to_string_lossy().into_owned();
                if name.starts_with(partial) && (!name.starts_with('.') || partial.starts_with('.'))
                {
                    let folder = entry.file_type().is_ok_and(|t| t.is_dir());
                    options.push(name + if folder { "/" } else { " " });
                }
            }
        }
        let Some(one) = options.first() else { return };
        let shared = options.iter().skip(1).fold(one.len(), |n, other| {
            let same = one.bytes().zip(other.bytes()).take_while(|(a, b)| a == b);
            n.min(same.count())
        });
        let shared = one.floor_char_boundary(shared);
        if shared > partial.len() {
            let mut word = format!("{folder}{}", &one[..shared]);
            if word.trim_end().contains(' ')
                && let Ok(quoted) = quoted(word.trim_end())
            {
                word = quoted;
            }
            let kept = head[..start].chars().count();
            let word: Vec<char> = word.chars().collect();
            self.line.splice(kept..self.at, word.iter().copied());
            self.at = kept + word.len();
            self.draw();
        } else if options.len() > 1 {
            let (line, at) = (self.line.clone(), self.at);
            self.at = line.len();
            self.draw();
            self.say(&format!("\n{}\n", options.join(" ")));
            self.prompt();
            (self.line, self.at) = (line, at);
            self.draw();
        }
    }

    fn locate(&self, path: &str) -> io::Result<PathBuf> {
        let path = match path.strip_prefix('~') {
            Some("") => home().unwrap_or_default(),
            Some(rest) if rest.starts_with('/') => home().unwrap_or_default().join(&rest[1..]),
            _ => self.dir.join(path),
        };
        fs::canonicalize(&path)
    }

    fn enter(&mut self) {
        self.at = self.line.len();
        self.draw();
        self.say("\n");
        let line: String = self.line.iter().collect();
        if !line.trim().is_empty() {
            if self.history.last() != Some(&line) && !line.chars().any(unsafe_char) {
                self.history.push(line.clone());
            }
            self.status = self.execute(&line).unwrap_or_else(|e| {
                self.say(&format!("\x1b[31mpiro\x1b[0m  {}\n", clean(&e.to_string())));
                1
            });
        }
        if self.replay.is_none() && !self.ended {
            self.prompt();
        }
        self.register();
    }

    fn execute(&mut self, line: &str) -> io::Result<u8> {
        let mut status = 0;
        for stages in parse::line(line)? {
            let [command] = stages.as_slice() else {
                return Err(invalid(
                    "This demo shell runs one command at a time. Pipes work in the app.",
                ));
            };
            status = self.run(command)?;
            if status != 0 || self.ended || self.replay.is_some() {
                break;
            }
        }
        Ok(status)
    }

    fn run(&mut self, command: &[String]) -> io::Result<u8> {
        // Piro's tools resolve relative paths against the working folder, as a process would.
        fs::set_current_dir(&self.dir)?;
        CONTEXT
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone_from(&self.vars);
        let words: Vec<&str> = command.iter().map(String::as_str).collect();
        let args = |from: usize| {
            let rest = command[from..].iter();
            rest.map(OsString::from).collect::<Vec<_>>()
        };
        let mut out = Vec::new();
        let result = match words.as_slice() {
            ["exit", ..] => {
                self.ended = true;
                Ok(0)
            }
            ["clear"] => {
                self.out.extend_from_slice(b"\x1b[2J\x1b[3J\x1b[H");
                Ok(0)
            }
            ["cd", rest @ ..] => self.enter_folder(rest),
            ["help" | "ls" | "pwd" | "cat" | "echo", ..] => {
                builtin::write(words[0], &args(1), &mut out)
            }
            ["piro", "shell", ..] => Err(invalid("You are already in the demo shell")),
            ["piro"] | ["piro", "help" | "--help"] => builtin::write("help", &[], &mut out),
            ["piro", ..] => crate::cli::run_to(&args(1), &mut out),
            [tool, ..] if TOOLS.contains(tool) => crate::cli::run_to(&args(0), &mut out),
            ["cargo", "test" | "t"] => self.play("cargo", cargo(true), None),
            ["cargo", "build" | "check" | "b" | "c"] => self.play("cargo", cargo(false), None),
            ["npm", "run", "dev"] => self.play("node", server(), Some(7)),
            _ => {
                let _ = writeln!(
                    out,
                    "\x1b[33m{}\x1b[0m can't run here. This is a demo shell in your browser, with \
                     invented files.\nType \x1b[1mhelp\x1b[0m to see what works. In the app, this \
                     tab is a real terminal.",
                    clean(words[0])
                );
                Ok(127)
            }
        };
        self.say(&String::from_utf8_lossy(&out));
        result
    }

    fn enter_folder(&mut self, args: &[&str]) -> io::Result<u8> {
        let dir = match args {
            [] => self.locate("~")?,
            ["-"] => self.previous.clone(),
            [dir] => self.locate(dir)?,
            _ => return Err(invalid("Use cd [DIRECTORY]")),
        };
        if !fs::metadata(&dir)?.is_dir() {
            return Err(invalid("Not a folder"));
        }
        self.previous = std::mem::replace(&mut self.dir, dir);
        Ok(0)
    }

    fn play(
        &mut self,
        name: &'static str,
        steps: Vec<(u32, String)>,
        serving: Option<u64>,
    ) -> io::Result<u8> {
        self.replay = Some(Replay {
            name,
            steps: steps.into(),
            due: Instant::now(),
            serving,
        });
        Ok(0)
    }

    fn finish(&mut self, status: u8) {
        self.replay = None;
        self.status = status;
        self.prompt();
        self.register();
    }

    /// Print whatever is due. Returns how long to wait before calling again.
    pub fn poll(&mut self, now: Instant) -> Option<Duration> {
        loop {
            let replay = self.replay.as_mut()?;
            // Skip the backlog after the page was in the background.
            if now.duration_since(replay.due) > Duration::from_secs(8) {
                replay.due = now;
            }
            if replay.due > now {
                return Some(replay.due - now);
            }
            if let Some((wait, text)) = replay.steps.pop_front() {
                replay.due += Duration::from_millis(wait.into());
                self.say(&text);
            } else if let Some(n) = &mut replay.serving {
                *n += 1;
                let step = request(*n);
                replay.steps.push_back(step);
            } else {
                self.finish(0);
                return None;
            }
        }
    }

    pub fn take(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.out)
    }
}

impl Drop for Demo {
    fn drop(&mut self) {
        let mut all = PROCESSES.lock().unwrap_or_else(|e| e.into_inner());
        all.remove(&self.pid);
        all.remove(&(self.pid + 4));
    }
}

fn width(chars: &[char]) -> usize {
    chars.iter().filter_map(|c| c.width()).sum()
}

const OK: &str = "\x1b[32;1mok\x1b[0m";

fn cargo(test: bool) -> Vec<(u32, String)> {
    let verb = |word: &str, rest: &str| format!("\x1b[32;1m{word:>12}\x1b[0m {rest}\n");
    let mut steps = vec![
        (420, verb("Compiling", "payments v1.4.0")),
        (560, verb("Compiling", "catalog v1.4.0")),
        (900, verb("Compiling", "storefront v1.4.0")),
        (
            350,
            "\x1b[33;1mwarning\x1b[0m: unused variable: `discount`\n  \
             \x1b[36m-->\x1b[0m src/checkout.rs:11:13\n\n"
                .into(),
        ),
    ];
    if !test {
        steps.push((0, verb("Finished", "`dev` profile in 2.23s")));
        return steps;
    }
    steps.push((200, verb("Finished", "`test` profile in 2.23s")));
    let running = verb("Running", "unittests src/main.rs");
    steps.push((260, running + "\nrunning 6 tests\n"));
    for name in [
        "cart::tests::cart_total_includes_delivery",
        "cart::tests::empty_cart_is_free",
        "checkout::tests::amount_matches_cart",
        "api::orders::tests::rejects_a_changed_amount",
        "api::orders::tests::accepts_the_real_amount",
        "session::tests::cart_survives_expiry",
    ] {
        steps.push((70, format!("test {name} ... {OK}\n")));
    }
    steps.push((
        0,
        format!("\ntest result: {OK}. 6 passed; 0 failed; finished in 0.04s\n\n"),
    ));
    steps
}

fn server() -> Vec<(u32, String)> {
    vec![
        (
            380,
            "\n> storefront-web@1.4.0 dev\n> serve --watch src\n\n".into(),
        ),
        (
            900,
            "  \x1b[32;1mready\x1b[0m in 412 ms\n\n  \x1b[90mLocal\x1b[0m    \
             \x1b[36mhttp://localhost:5173\x1b[0m\n  \x1b[90mSource\x1b[0m   web/src\n\n"
                .into(),
        ),
        (700, log("GET", "/", 200, 14)),
        (500, log("GET", "/src/checkout.tsx", 200, 6)),
        (1400, log("GET", "/api/cart", 200, 9)),
    ]
}

fn log(verb: &str, path: &str, code: u16, ms: u64) -> String {
    let color = if code < 400 { 32 } else { 33 };
    format!("  \x1b[{color}m{code}\x1b[0m  {verb:<4} {path:<28} \x1b[90m{ms} ms\x1b[0m\n")
}

fn request(n: u64) -> (u32, String) {
    let pick = fs::noise(41, n);
    let wait = 1300 + (pick >> 20) % 4200;
    let ms = 4 + (pick >> 40) % 38;
    let text = match pick % 9 {
        0 => "  \x1b[36mupdate\x1b[0m  web/src/checkout.tsx\n".into(),
        1 => log("POST", "/api/cart/items", 201, ms),
        2 => log("GET", "/api/products?page=2", 200, ms),
        3 => log("GET", "/assets/photos/mug-front.png", 304, 2),
        4 => log("GET", "/api/cart", 200, ms),
        5 => log("GET", "/api/products/mug", 200, ms),
        6 => log("GET", "/api/orders/latest", 404, 3),
        7 => log("POST", "/api/checkout", 200, ms + 30),
        _ => log("GET", "/api/delivery-date", 200, ms),
    };
    (wait as u32, text)
}
