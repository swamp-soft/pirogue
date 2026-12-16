#![cfg_attr(windows, windows_subsystem = "windows")]
mod ui;

use eframe::egui;
use pirogue::files::{home, invalid};
use pirogue::terminal::Profile;
use std::io;
use std::path::PathBuf;
use ui::{Page, style::Theme};

pub struct Options {
    page: Page,
    theme: Theme,
    profile: Profile,
    command: Option<(PathBuf, Vec<String>)>,
    monitor: Option<ui::Monitor>,
    split: Option<bool>,
    root: PathBuf,
    file: Option<PathBuf>,
    query: String,
    shot: Option<PathBuf>,
    size: [f32; 2],
}

fn parse() -> io::Result<Options> {
    let mut args = std::env::args_os().skip(1);
    let mut options = Options {
        page: Page::Terminal,
        theme: Theme::default(),
        profile: Profile::default(),
        command: None,
        monitor: None,
        split: None,
        root: std::env::current_dir().or_else(|e| home().ok_or(e))?,
        file: None,
        query: String::new(),
        shot: None,
        size: [1360., 850.],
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
    if options.monitor.is_some() && (options.command.is_some() || options.page != Page::Terminal) {
        return Err(invalid("Choose one startup view or command"));
    }
    if !options.root.is_dir() {
        return Err(invalid("Working directory unavailable"));
    }
    Ok(options)
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    pirogue::initialize_process()?;
    if pirogue::preview::pdf_worker()? {
        return Ok(());
    }
    if let Some(flag) = std::env::args_os().nth(1) {
        if flag == "--version" || flag == "-V" {
            println!("pirogue {}", env!("CARGO_PKG_VERSION"));
            return Ok(());
        }
        if flag == "--help" || flag == "-h" {
            println!(
                "pirogue [--cwd DIR] [--size WIDTHxHEIGHT] [--theme THEME]
  --profile piro|system   --split vertical|horizontal   -e PROGRAM [ARG...]
  --files   --open FILE   --search   --storage   --apps   --query TERMS
  --room   --agent-view   --hardware-view   --display-view   (Hogwatch)
  Themes    bayou, graphite, dusk, ember, oled, paper
  Ctrl+Shift+P opens commands. Use piro --help for CLI tools."
            );
            return Ok(());
        }
    }
    let options = parse()?;
    let title = if options.shot.is_some() {
        "Pirogue · QA"
    } else {
        "Pirogue"
    };
    let native = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title(title)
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
        title,
        native,
        Box::new(move |cc| Ok(Box::new(ui::Workbench::new(cc, options)))),
    )?;
    Ok(())
}
