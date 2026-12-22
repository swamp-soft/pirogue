#![cfg_attr(windows, windows_subsystem = "windows")]
// The browser demo has no launch options, so parts that only serve them have no caller there.
#![cfg_attr(target_arch = "wasm32", allow(dead_code))]
#[cfg(not(target_arch = "wasm32"))]
mod launch;
mod ui;

use pirogue::terminal::Profile;
use std::path::PathBuf;
use ui::{Page, style::Theme};
#[cfg(not(target_arch = "wasm32"))]
use {
    eframe::egui,
    pirogue::files::{home, invalid},
    std::io::{self, Write},
    std::process::ExitCode,
};

#[derive(Default)]
pub struct Launch {
    new_window: bool,
    standalone: bool,
    explicit_theme: bool,
    /// Set by --size. Saved window geometry applies only without it.
    explicit_size: bool,
    /// Set by any page, view or command flag. The last page applies only without one.
    explicit_page: bool,
    /// Set by --cwd or --open. The last Files folder applies only without one.
    explicit_root: bool,
    /// Set by --no-osc52. Saved terminal.osc52 applies only without it.
    explicit_osc52: bool,
}
impl Options {
    fn at(root: PathBuf) -> Self {
        Self {
            launch: Launch::default(),
            page: Page::Terminal,
            lane_key: None,
            workspace: None,
            theme: Theme::default(),
            profile: Profile::default(),
            command: None,
            title: None,
            tab_color: None,
            qa_tab: false,
            monitor: None,
            split: None,
            root,
            file: None,
            query: String::new(),
            shot: None,
            qa_overlay: None,
            qa_close: false,
            qa_compose: false,
            #[cfg(windows)]
            qa_restart: None,
            size: [1360., 850.],
            position: None,
            maximized: false,
            native_frame: false,
            osc52: true,
            saved: None,
            persist: false,
        }
    }
    fn window_title(&self) -> String {
        if self.shot.is_some() {
            "Pirogue · QA".to_owned()
        } else if let Some(label) = &self.title {
            format!("{label} · Pirogue")
        } else if let Some((program, _)) = &self.command {
            let name =
                pirogue::files::clean(&program.file_stem().unwrap_or_default().to_string_lossy());
            format!("{} · Pirogue", name.chars().take(48).collect::<String>())
        } else {
            "Pirogue".to_owned()
        }
    }
}
pub struct Options {
    launch: Launch,
    page: Page,
    lane_key: Option<String>,
    workspace: Option<String>,
    theme: Theme,
    profile: Profile,
    command: Option<(PathBuf, Vec<String>)>,
    title: Option<String>,
    tab_color: Option<[u8; 3]>,
    qa_tab: bool,
    monitor: Option<ui::Monitor>,
    split: Option<bool>,
    root: PathBuf,
    file: Option<PathBuf>,
    query: String,
    shot: Option<PathBuf>,
    qa_overlay: Option<ui::Overlay>,
    qa_close: bool,
    qa_compose: bool,
    /// Restart once this file exists, for automated restart checks.
    #[cfg(windows)]
    qa_restart: Option<PathBuf>,
    size: [f32; 2],
    /// Where the window opens. A remembered place is on a connected monitor.
    position: Option<ui::saved::Spot>,
    maximized: bool,
    native_frame: bool,
    osc52: bool,
    /// Remembered preferences for this window's pages.
    saved: Option<ui::saved::Saved>,
    /// Save preferences on exit. Never for captures.
    persist: bool,
}

#[cfg(not(target_arch = "wasm32"))]
fn session_title(value: &std::ffi::OsStr) -> io::Result<String> {
    value
        .to_str()
        .filter(|s| !s.chars().any(pirogue::files::unsafe_char))
        .map(str::trim)
        .filter(|s| !s.is_empty() && s.chars().count() <= 48)
        .map(str::to_owned)
        .ok_or_else(|| invalid("Use 1 to 48 printable characters for --title"))
}

#[cfg(not(target_arch = "wasm32"))]
fn parse() -> io::Result<Options> {
    let mut args = std::env::args_os().skip(1);
    let cwd = std::env::current_dir().or_else(|e| home().ok_or(e))?;
    // Finder can start a bundle in /. Keep terminal invocations and explicit
    // working directories exact, including a shell deliberately opened at /.
    #[cfg(target_os = "macos")]
    let cwd = if cwd == std::path::Path::new("/") && pirogue::login_path::finder_launch() {
        home().unwrap_or(cwd)
    } else {
        cwd
    };
    let mut options = Options::at(cwd);
    while let Some(arg) = args.next() {
        let flag = arg.to_str().ok_or_else(|| invalid("Expected an option"))?;
        if matches!(
            flag,
            "-e" | "--exec"
                | "--room"
                | "--agent-view"
                | "--hardware-view"
                | "--display-view"
                | "--lanes"
                | "--lane"
                | "--workspace"
                | "--apps"
                | "--files"
                | "--search"
                | "--storage"
                | "--open"
                | "--split"
                | "--title"
                | "--tab-color"
                | "--profile"
        ) {
            options.launch.explicit_page = true;
        }
        if matches!(flag, "--cwd" | "--open") {
            options.launch.explicit_root = true;
        }
        if flag == "--size" {
            options.launch.explicit_size = true;
        }
        let mut next = || {
            args.next()
                .ok_or_else(|| invalid(format!("Missing value for {flag}")))
        };
        match flag {
            "-e" | "--exec" => {
                let exe = next()?;
                let exe = pirogue::shell::resolve_program(
                    exe.to_str()
                        .ok_or_else(|| invalid("Invalid program path"))?,
                )?;
                let argv = args
                    .map(|v| v.into_string().map_err(|_| invalid("Invalid argument")))
                    .collect::<io::Result<Vec<_>>>()?;
                options.command = Some((exe, argv));
                options.page = Page::Terminal;
                break;
            }
            "--title" => options.title = Some(session_title(&next()?)?),
            "--tab-color" => {
                options.tab_color = Some(pirogue::lanes::parse_color(
                    next()?.to_str().unwrap_or_default(),
                )?)
            }
            "--split" => {
                options.split = Some(match next()?.to_str() {
                    Some("vertical") => false,
                    Some("horizontal") => true,
                    _ => return Err(invalid("Use --split vertical or --split horizontal")),
                })
            }
            "--room" | "--agent-view" | "--hardware-view" | "--display-view" => {
                options.monitor = Some(match flag {
                    "--room" => ui::Monitor::Room,
                    "--agent-view" => ui::Monitor::Agents,
                    "--hardware-view" => ui::Monitor::Hardware,
                    _ => ui::Monitor::Displays,
                });
                options.page = Page::Terminal;
            }
            "--lanes" => options.page = Page::Lanes,
            "--lane" => {
                let id = next()?;
                options.lane_key = Some(pirogue::lanes::key(id.to_str().unwrap_or_default())?);
                options.page = Page::Lanes;
            }
            "--workspace" => {
                let v = session_title(&next()?)?;
                if v.chars().count() > 40 {
                    return Err(invalid("Use 1–40 characters for the workspace"));
                }
                options.workspace = Some(v);
                options.page = Page::Lanes;
            }
            "--apps" => options.page = Page::Apps,
            "--files" => options.page = Page::Files,
            "--search" => options.page = Page::Search,
            "--storage" => options.page = Page::Storage,
            "--open" => {
                options.page = Page::Files;
                options.file = Some(std::path::absolute(next()?)?);
            }
            "--cwd" => options.root = std::path::absolute(next()?)?,
            "--query" => {
                options.query = next()?
                    .into_string()
                    .map_err(|_| invalid("Expected a search string"))?
            }
            "--profile" => {
                options.profile = match next()?.to_str() {
                    Some("piro") => Profile::Piro,
                    Some("system") => Profile::System,
                    _ => return Err(invalid("Expected piro or system")),
                }
            }
            "--theme" => {
                options.launch.explicit_theme = true;
                let theme = next()?;
                options.theme = theme
                    .to_str()
                    .and_then(Theme::parse)
                    .ok_or_else(|| invalid("Unknown theme"))?;
            }
            "--qa-shot" => options.shot = Some(PathBuf::from(next()?)),
            "--qa-overlay" => {
                if options.qa_overlay.is_some()
                    || options.qa_close
                    || options.qa_tab
                    || options.qa_compose
                {
                    return Err(invalid("Choose only one --qa-overlay"));
                }
                match next()?.to_str() {
                    Some("commands") => options.qa_overlay = Some(ui::Overlay::Commands),
                    Some("themes") => options.qa_overlay = Some(ui::Overlay::Theme),
                    #[cfg(windows)]
                    Some("restart") => options.qa_overlay = Some(ui::Overlay::Build),
                    Some("close") => options.qa_close = true,
                    Some("tab") => options.qa_tab = true,
                    Some("compose") => options.qa_compose = true,
                    _ => {
                        return Err(invalid(
                            "Expected --qa-overlay commands, themes, tab, compose or close",
                        ));
                    }
                }
            }
            #[cfg(windows)]
            "--qa-restart" => options.qa_restart = Some(std::path::absolute(next()?)?),
            "--native-frame" => options.native_frame = true,
            "--no-osc52" => {
                options.osc52 = false;
                options.launch.explicit_osc52 = true;
            }
            "--new-window" => options.launch.new_window = true,
            "--standalone" => options.launch.standalone = true,
            "--size" => {
                let v = next()?;
                let (width, height) = v
                    .to_str()
                    .and_then(|v| v.split_once('x'))
                    .ok_or_else(|| invalid("Expected WIDTHxHEIGHT"))?;
                let side = |txt: &str, min| {
                    txt.parse::<u16>()
                        .ok()
                        .filter(|&n| n >= min && n <= 8192)
                        .map(f32::from)
                        .ok_or_else(|| invalid("Unsupported window size"))
                };
                options.size = [side(width, 560)?, side(height, 420)?];
            }
            _ => return Err(invalid(format!("Unknown option: {flag}"))),
        }
    }
    if (options.lane_key.is_some() || options.workspace.is_some()) && options.page != Page::Lanes
        || options.page == Page::Lanes
            && (options.split.is_some() || options.monitor.is_some() || options.file.is_some())
    {
        return Err(invalid(
            "Choose a single startup page for --lanes, --lane or --workspace",
        ));
    }
    if (options.qa_overlay.is_some() || options.qa_close || options.qa_tab || options.qa_compose)
        && options.shot.is_none()
    {
        return Err(invalid("--qa-overlay requires --qa-shot"));
    }
    if (options.qa_tab || options.qa_compose || options.tab_color.is_some())
        && options.page != Page::Terminal
    {
        return Err(invalid("Tab options require the terminal page"));
    }
    if options.qa_close && options.page != Page::Terminal {
        return Err(invalid("Use --qa-overlay close with a terminal"));
    }
    if options.monitor.is_some() && (options.command.is_some() || options.page != Page::Terminal) {
        return Err(invalid("Choose one startup view or command"));
    }
    if !options.root.is_dir() {
        return Err(invalid("Working directory unavailable"));
    }
    Ok(options)
}

/// The browser demo has its own entry points in `ui/web.rs`.
#[cfg(target_arch = "wasm32")]
fn main() {}

#[cfg(not(target_arch = "wasm32"))]
fn main() -> ExitCode {
    // The PDF worker has a binary protocol and no interactive fallback.
    let worker = std::env::args_os()
        .nth(1)
        .is_some_and(|a| a == "--pdf-worker");
    match pirogue::initialize_process().and_then(|()| start(worker)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(_) if worker => ExitCode::FAILURE,
        Err(e) if e.kind() == io::ErrorKind::BrokenPipe => ExitCode::SUCCESS,
        Err(e) => {
            let usage = e.kind() == io::ErrorKind::InvalidInput;
            let mut message = pirogue::files::clean(&e.to_string());
            if message.len() > 1024 {
                message.truncate(message.floor_char_boundary(1024));
                message.push('…');
            }
            let hint = if usage {
                "\nRun pirogue --help for usage."
            } else {
                ""
            };
            let _ = report(&format!("pirogue: {message}{hint}"), true);
            ExitCode::from(if usage { 2 } else { 1 })
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn report(message: &str, error: bool) -> io::Result<()> {
    #[cfg(windows)]
    if !console_available(error) {
        use windows::{
            Win32::UI::WindowsAndMessaging::{MB_ICONERROR, MB_ICONINFORMATION, MessageBoxW},
            core::{HSTRING, w},
        };
        // An Explorer launch has no console. Automated QA must never wait
        // for a user to dismiss a dialog.
        if !std::env::args_os().any(|a| a == "--qa-shot") {
            let icon = if error {
                MB_ICONERROR
            } else {
                MB_ICONINFORMATION
            };
            // SAFETY: no owner handle. Both strings are NUL-terminated and
            // remain live through the synchronous call.
            unsafe { MessageBoxW(None, &HSTRING::from(message), w!("Pirogue"), icon) };
        }
        return Ok(());
    }
    if error {
        writeln!(io::stderr().lock(), "{message}")
    } else {
        writeln!(io::stdout().lock(), "{message}")
    }
}

/// A GUI-subsystem executable does not inherit the parent's console by
/// default. Respect an explicitly redirected handle (including NUL) first.
/// Attach only for text output so normal launches remain console-free.
#[cfg(windows)]
fn console_available(error: bool) -> bool {
    use windows::Win32::{
        Storage::FileSystem::{FILE_TYPE_UNKNOWN, GetFileType},
        System::Console::{
            ATTACH_PARENT_PROCESS, AttachConsole, GetStdHandle, STD_ERROR_HANDLE, STD_OUTPUT_HANDLE,
        },
    };
    let stream = if error {
        STD_ERROR_HANDLE
    } else {
        STD_OUTPUT_HANDLE
    };
    // SAFETY: standard handles are borrowed for the file-type query only.
    // No handle is closed. AttachConsole uses a constant process selector.
    unsafe {
        GetStdHandle(stream).is_ok_and(|h| !h.is_invalid() && GetFileType(h) != FILE_TYPE_UNKNOWN)
            || AttachConsole(ATTACH_PARENT_PROCESS).is_ok()
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn start(worker: bool) -> io::Result<()> {
    if worker {
        return pirogue::preview::pdf_worker().map(|_| ());
    }
    #[cfg(windows)]
    if std::env::args_os().nth(1).is_some_and(|a| a == "--adopt") {
        return adopt();
    }
    if let Some(flag) = std::env::args_os().nth(1) {
        if flag == "--list-themes" || flag == "--export-theme" {
            return report(
                &pirogue::themes::command(&std::env::args_os().skip(1).collect::<Vec<_>>())?,
                false,
            );
        }
        if flag == "--version" || flag == "-V" {
            return report(concat!("pirogue ", env!("CARGO_PKG_VERSION")), false);
        }
        if flag == "--help" || flag == "-h" {
            return report(
                "pirogue [--cwd DIR] [--size WIDTHxHEIGHT] [--theme THEME]
  Opens a tab in the calling or most recently active Pirogue window.
  --new-window     Open another window for live tab moves    Ctrl+Shift+N
  --standalone     Run an isolated instance
  --native-frame   Use the system title bar and borders
  --no-osc52       Disable program clipboard writes and reads (OSC 52)
  --tab-color RRGGBB    Set the first tab color. Right-click any tab to edit it.
  --title LABEL    Name the window and first terminal tab (up to 48 characters)
  --profile piro|system   --split vertical|horizontal   -e PROGRAM [ARG...]
  --lanes   --workspace NAME   --lane KEY    Review saved lanes without starting them
  --files   --open FILE   --search   --storage   --apps   --query TERMS
  --room   --agent-view   --hardware-view   --display-view   (Hogwatch)
  --list-themes    --export-theme ID FILE.ini
  Themes    bayou, airceo, midnight, oled, nord, gruvbox, tokyo-night, catppuccin, daylight
  Ctrl+Shift+P opens commands. Use piro --help for CLI tools.",
                false,
            );
        }
    }
    // Before parsing (`-e` resolves through PATH) and before routing or the event loop start any
    // thread: a Finder launch adopts the login shell's PATH for every tab.
    #[cfg(target_os = "macos")]
    if let Some(path) = pirogue::login_path::finder_login_path() {
        // SAFETY: nothing before this point in main or start() starts a thread, and launch
        // routing, eframe and every worker start after it. finder_login_path joined its only
        // reader thread before returning a PATH, so no other thread can read or write the
        // environment during this call.
        unsafe { std::env::set_var("PATH", path) };
    }
    let mut options = parse()?;
    let host = match launch::route(&options)? {
        launch::Route::Sent => return Ok(()),
        launch::Route::Native(host) => host,
    };
    // Only a new desktop window restores and saves preferences.
    ui::saved::attach(&mut options, ui::saved::Store::local());
    let viewport = viewport(&options).with_active(options.shot.is_none());
    eframe::run_native(
        "Pirogue",
        native(viewport),
        Box::new(move |cc| {
            let inbox = host.map(|h| h.start(cc.egui_ctx.clone())).transpose()?;
            Ok(Box::new(ui::Desktop::new(cc, options, inbox)))
        }),
    )
    .map_err(|e| io::Error::other(e.to_string()))
}

#[cfg(not(target_arch = "wasm32"))]
fn viewport(options: &Options) -> egui::ViewportBuilder {
    let mut viewport = egui::ViewportBuilder::default()
        .with_title(options.window_title())
        .with_decorations(options.native_frame)
        .with_app_id("pirogue")
        .with_icon(ui::app_icon(options.theme))
        .with_inner_size(options.size)
        .with_min_inner_size([560., 420.])
        .with_maximized(options.maximized)
        .with_drag_and_drop(true);
    if let Some(spot) = options.position {
        viewport = viewport.with_position(spot.corner);
    }
    viewport
}

#[cfg(not(target_arch = "wasm32"))]
fn native(viewport: egui::ViewportBuilder) -> eframe::NativeOptions {
    eframe::NativeOptions {
        viewport,
        renderer: eframe::Renderer::Glow,
        depth_buffer: 24,
        clipboard_shortcuts: ui::shortcuts::FROM_WINIT,
        glow_options: eframe::egui_glow::GlowConfiguration {
            vsync: true,
            ..Default::default()
        },
        #[cfg(windows)]
        event_loop_builder: Some(Box::new(ui::turns::share)),
        ..Default::default()
    }
}

/// The new process of a restart. It talks only to the Pirogue that started
/// it, over its own stdin and stdout, and never routes or opens a default tab.
#[cfg(windows)]
fn adopt() -> io::Result<()> {
    use ui::restart;
    use windows::Win32::{
        Storage::FileSystem::{FILE_TYPE_PIPE, GetFileType},
        System::Console::{GetStdHandle, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE},
    };
    // SAFETY: standard handles are only queried, never closed.
    let piped = unsafe {
        [STD_INPUT_HANDLE, STD_OUTPUT_HANDLE].into_iter().all(|s| {
            GetStdHandle(s).is_ok_and(|h| !h.is_invalid() && GetFileType(h) == FILE_TYPE_PIPE)
        })
    };
    if !piped {
        return Err(invalid("--adopt is used only by Pirogue's own restart"));
    }
    let (manifest, source) = restart::receive_manifest()?;
    // Until the old Pirogue hears Ready it may resume every session, so no
    // failure here may close one: a panic leaves at once, without unwinding
    // into the adopted terminals, and drops leave sessions open.
    pirogue::terminal::pty::provisional(true);
    std::panic::set_hook(Box::new(|_| {
        restart::refuse("The new Pirogue stopped while starting.")
    }));
    let viewport = viewport(&manifest.windows[0].options()).with_active(true);
    let result = eframe::run_native(
        "Pirogue",
        native(viewport),
        Box::new(move |cc| Ok(Box::new(ui::Desktop::arrive(cc, manifest, source)))),
    );
    match result {
        // Closed before the old Pirogue exited: it may still resume.
        Ok(()) if pirogue::terminal::pty::is_provisional() => {
            restart::refuse("The new Pirogue closed while starting.")
        }
        Ok(()) => Ok(()),
        Err(e) => restart::refuse(&pirogue::files::clean(&e.to_string())),
    }
}

#[cfg(test)]
mod tests {
    use super::session_title;

    #[test]
    fn title_is_bounded_printable_and_trimmed() {
        for bad in [
            "",
            "  ",
            "bad\nlabel",
            "abc\u{202e}",
            "\tlabel",
            &"a".repeat(49),
        ] {
            assert!(session_title(bad.as_ref()).is_err());
        }
        assert_eq!(
            session_title("  Tests · 01  ".as_ref()).unwrap(),
            "Tests · 01"
        );
    }
}
