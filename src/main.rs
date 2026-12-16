#![cfg_attr(windows, windows_subsystem = "windows")]
mod ui;

use eframe::egui;
use pirogue::files::{home, invalid};
use pirogue::terminal::Profile;
use std::io::{self, Write};
use std::path::PathBuf;
use std::process::ExitCode;
use ui::{Page, style::Theme};

pub struct Options {
    page: Page,
    theme: Theme,
    profile: Profile,
    command: Option<(PathBuf, Vec<String>)>,
    title: Option<String>,
    monitor: Option<ui::Monitor>,
    split: Option<bool>,
    root: PathBuf,
    file: Option<PathBuf>,
    query: String,
    shot: Option<PathBuf>,
    qa_overlay: Option<ui::Overlay>,
    qa_close: bool,
    size: [f32; 2],
    native_frame: bool,
}

fn session_title(value: &std::ffi::OsStr) -> io::Result<String> {
    value
        .to_str()
        .filter(|s| !s.chars().any(pirogue::files::unsafe_char))
        .map(str::trim)
        .filter(|s| !s.is_empty() && s.chars().count() <= 48)
        .map(str::to_owned)
        .ok_or_else(|| invalid("Use 1 to 48 printable characters for --title"))
}

fn parse() -> io::Result<Options> {
    let mut args = std::env::args_os().skip(1);
    let mut options = Options {
        page: Page::Terminal,
        theme: Theme::default(),
        profile: Profile::default(),
        command: None,
        title: None,
        monitor: None,
        split: None,
        root: std::env::current_dir().or_else(|e| home().ok_or(e))?,
        file: None,
        query: String::new(),
        shot: None,
        qa_overlay: None,
        qa_close: false,
        size: [1360., 850.],
        native_frame: false,
    };
    while let Some(arg) = args.next() {
        let flag = arg.to_str().ok_or_else(|| invalid("Expected an option"))?;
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
                let theme = next()?;
                options.theme = Theme::ALL
                    .into_iter()
                    .find(|t| theme.eq_ignore_ascii_case(t.name()))
                    .ok_or_else(|| invalid("Unknown theme"))?;
            }
            "--qa-shot" => options.shot = Some(PathBuf::from(next()?)),
            "--qa-overlay" => {
                if options.qa_overlay.is_some() || options.qa_close {
                    return Err(invalid("Choose only one --qa-overlay"));
                }
                match next()?.to_str() {
                    Some("commands") => options.qa_overlay = Some(ui::Overlay::Commands),
                    Some("themes") => options.qa_overlay = Some(ui::Overlay::Theme),
                    Some("close") => options.qa_close = true,
                    _ => return Err(invalid("Expected --qa-overlay commands, themes or close")),
                }
            }
            "--native-frame" => options.native_frame = true,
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
    if (options.qa_overlay.is_some() || options.qa_close) && options.shot.is_none() {
        return Err(invalid("--qa-overlay requires --qa-shot"));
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

fn start(worker: bool) -> io::Result<()> {
    if worker {
        return pirogue::preview::pdf_worker().map(|_| ());
    }
    if let Some(flag) = std::env::args_os().nth(1) {
        if flag == "--version" || flag == "-V" {
            return report(concat!("pirogue ", env!("CARGO_PKG_VERSION")), false);
        }
        if flag == "--help" || flag == "-h" {
            return report(
                "pirogue [--cwd DIR] [--size WIDTHxHEIGHT] [--theme THEME]
  --native-frame   Use the system title bar and borders
  --title LABEL    Name the window and first terminal tab (up to 48 characters)
  --profile piro|system   --split vertical|horizontal   -e PROGRAM [ARG...]
  --files   --open FILE   --search   --storage   --apps   --query TERMS
  --room   --agent-view   --hardware-view   --display-view   (Hogwatch)
  Themes    bayou, graphite, dusk, ember, oled, paper
  Ctrl+Shift+P opens commands. Use piro --help for CLI tools.",
                false,
            );
        }
    }
    let options = parse()?;
    let title = if options.shot.is_some() {
        "Pirogue · QA".to_owned()
    } else if let Some(label) = &options.title {
        format!("{label} · Pirogue")
    } else if let Some((program, _)) = &options.command {
        let name =
            pirogue::files::clean(&program.file_stem().unwrap_or_default().to_string_lossy());
        format!("{} · Pirogue", name.chars().take(48).collect::<String>())
    } else {
        "Pirogue".to_owned()
    };
    let native = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title(title)
            .with_decorations(options.native_frame)
            .with_app_id("pirogue")
            .with_icon(ui::app_icon())
            .with_inner_size(options.size)
            .with_min_inner_size([560., 420.])
            .with_active(options.shot.is_none())
            .with_drag_and_drop(true),
        renderer: eframe::Renderer::Glow,
        depth_buffer: 24,
        vsync: true,
        ..Default::default()
    };
    eframe::run_native(
        "Pirogue",
        native,
        Box::new(move |cc| Ok(Box::new(ui::Workbench::new(cc, options)))),
    )
    .map_err(|e| io::Error::other(e.to_string()))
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
