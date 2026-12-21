use alacritty_terminal::{index::Side, selection::SelectionType, term::TermMode};
use pirogue::terminal::{Palette, Size, Terminal};
use std::{
    path::Path,
    time::{Duration, Instant},
};

fn wait(term: &mut Terminal, check: impl Fn(&Terminal) -> bool, reason: &str) {
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(10) {
        term.refresh();
        if check(term) {
            return;
        }
        term.display.changed.fill(false);
        std::thread::sleep(Duration::from_millis(30));
    }
    // Terminal text can contain private paths. Keep failure diagnostics local.
    panic!(
        "Timed out waiting for {reason}. PTY closed = {}, mode = {:?}",
        term.exited(),
        term.display.mode
    );
}

/// Copy an executable from another process. Written here, the copy's open
/// descriptor could reach a child that another test thread is forking, and on
/// Linux running the copy fails with "Text file busy" until that child execs.
fn copy_exe(from: &Path, to: &Path) {
    #[cfg(unix)]
    assert!(
        std::process::Command::new("cp")
            .arg(from)
            .arg(to)
            .status()
            .unwrap()
            .success()
    );
    #[cfg(not(unix))]
    std::fs::copy(from, to).unwrap();
}

/// Whether Piro waits at a prompt, below the last line containing `after`,
/// with `status` before the " > " and `input` typed after it.
fn waiting(term: &Terminal, after: &str, status: &str, input: &str) -> bool {
    let text = term.display.text();
    let lines: Vec<&str> = text
        .lines()
        .map(str::trim_end)
        .filter(|l| !l.is_empty())
        .collect();
    let prompt = format!("{status} > {input}");
    lines
        .iter()
        .rposition(|l| l.contains(after))
        .is_some_and(|at| {
            at + 1 < lines.len() && lines[lines.len() - 1].ends_with(prompt.trim_end())
        })
}

#[test]
fn native_shell_survives_resize_and_interrupt() {
    pirogue::initialize_process().unwrap();
    let dir = tempfile::Builder::new()
        .prefix("shell test ")
        .tempdir()
        .unwrap();
    let exe = dir.path().join(if cfg!(windows) {
        "piro tool.exe"
    } else {
        "piro tool"
    });
    copy_exe(Path::new(env!("CARGO_BIN_EXE_piro")), &exe);
    let (tx, _rx) = crossbeam_channel::bounded(1);
    let p = Palette::new([0; 16], 0xffffff, 0, 0xffffff);
    let mut term = Terminal::start(
        &exe,
        vec!["shell".into()],
        dir.path(),
        Size::new(110, 28, 8, 18),
        p,
        tx,
    )
    .unwrap();
    wait(
        &mut term,
        |s| s.display.text().contains("history") && s.display.text().contains('>'),
        "initial prompt",
    );
    term.type_bytes(b"echo test''1234 | cat -\r".to_vec());
    wait(
        &mut term,
        |s| s.display.text().lines().any(|l| l.trim() == "test1234"),
        "pipeline output",
    );
    let (row, col) = term
        .display
        .text()
        .lines()
        .enumerate()
        .find_map(|(r, l)| l.find("test1234").map(|c| (r, c)))
        .unwrap();
    term.select(row, col, Side::Left, Some(SelectionType::Simple));
    term.select(row, col + 7, Side::Right, None);
    assert_eq!(term.copy().as_deref(), Some("test1234"));
    // A copy dismisses the selection, so the next Ctrl+C interrupts.
    assert_eq!(term.copy_and_clear(true).as_deref(), Some("test1234"));
    assert_eq!(term.copy(), None);
    // Each step waits for what the shell shows. Ctrl+C is a key only while
    // the line editor reads input, so it goes once the typed line is echoed.
    wait(
        &mut term,
        |s| waiting(s, "test1234", "", ""),
        "the prompt after the pipeline",
    );
    term.resize(Size::new(81, 19, 10, 20));
    term.type_bytes(b"echo discard".to_vec());
    wait(
        &mut term,
        |s| waiting(s, "test1234", "", "echo discard"),
        "the typed line",
    );
    term.type_bytes(vec![3]);
    // The next prompt shows the status of the interrupted line.
    wait(
        &mut term,
        |s| waiting(s, "> echo discard", " [130]", ""),
        "the prompt after Ctrl+C",
    );
    term.type_bytes(b"echo after''interrupt\r".to_vec());
    wait(
        &mut term,
        |s| {
            s.display
                .text()
                .lines()
                .any(|l| l.trim() == "afterinterrupt")
        },
        "second prompt",
    );
    assert!(!term.display.text().lines().any(|l| l.trim() == "discard"));
    assert_eq!(term.display.lines.len(), 19);
    assert_eq!(term.display.lines[0].len(), 81);
    term.type_bytes(b"exit\r".to_vec());
    wait(&mut term, Terminal::exited, "shell exit");
}

#[test]
#[ignore = "requires HOGWATCH_TEST_BIN and an isolated user config directory"]
fn real_dashboard() {
    pirogue::initialize_process().unwrap();
    let path = std::env::var_os("HOGWATCH_TEST_BIN").unwrap();
    let (tx, _rx) = crossbeam_channel::bounded(1);
    let p = Palette::new([0; 16], 0xffffff, 0, 0xffffff);
    let mut term = Terminal::start(
        Path::new(&path),
        vec!["--room".into()],
        &std::env::current_dir().unwrap(),
        Size::new(152, 44, 9, 18),
        p,
        tx,
    )
    .unwrap();
    wait(
        &mut term,
        |s| s.display.text().contains("Situation Room"),
        "Situation Room",
    );
    assert!(term.display.mode.intersects(TermMode::MOUSE_MODE));
    term.type_bytes(b"\x1b[15~".to_vec());
    wait(
        &mut term,
        |s| s.display.text().contains("Combined") && s.display.text().contains("GPU"),
        "agent capacity",
    );
    term.resize(Size::new(80, 24, 10, 20));
    term.type_bytes(b"\x1b[18~".to_vec());
    wait(
        &mut term,
        |s| s.display.text().contains("Situation Room") && s.display.lines.len() == 24,
        "compact Situation Room",
    );
    term.type_bytes(b"q".to_vec());
    wait(&mut term, Terminal::exited, "dashboard exit");
}

#[test]
fn narrow_prompt_stays_on_one_line_and_keeps_the_actual_directory() {
    pirogue::initialize_process().unwrap();
    let root = tempfile::tempdir().unwrap();
    let dir = root
        .path()
        .join("folder with spaces and a very long name")
        .join("bayou");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("sentinel.txt"), "directory preserved\n").unwrap();
    let (tx, _rx) = crossbeam_channel::bounded(1);
    let mut term = Terminal::start(
        Path::new(env!("CARGO_BIN_EXE_piro")),
        vec!["shell".into()],
        &dir,
        Size::new(32, 12, 9, 18),
        Palette::new([0; 16], 0xffffff, 0, 0xffffff),
        tx,
    )
    .unwrap();
    wait(
        &mut term,
        |s| s.display.text().lines().any(|l| l.contains("bayou >")),
        "path and prompt on one narrow line",
    );
    term.type_bytes(b"cat sentinel.txt\r".to_vec());
    wait(
        &mut term,
        |s| s.display.text().contains("directory preserved"),
        "read in the original working directory",
    );
    term.type_bytes(b"exit\r".to_vec());
    wait(&mut term, Terminal::exited, "shell exit");
}

#[test]
fn shell_displays_failure_and_excludes_private_history_in_a_real_terminal() {
    pirogue::initialize_process().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let (tx, _rx) = crossbeam_channel::bounded(1);
    let mut term = Terminal::start(
        Path::new(env!("CARGO_BIN_EXE_piro")),
        vec!["shell".into()],
        dir.path(),
        Size::new(144, 25, 9, 18),
        Palette::new([0; 16], 0xffffff, 0, 0xffffff),
        tx,
    )
    .unwrap();
    wait(
        &mut term,
        |t| t.display.text().contains(" >"),
        "first prompt",
    );
    #[cfg(windows)]
    let (failure, marker) = ("cmd /d /c 'exit -1073741819'", "[255] >");
    #[cfg(unix)]
    let (failure, marker) = ("sh -c 'kill -INT $$'", "[130] >");
    term.type_bytes(format!("{failure} && echo CONTINUED\r").into_bytes());
    wait(
        &mut term,
        |t| t.display.text().contains(marker),
        "failed program marker",
    );
    assert!(!term.display.text().lines().any(|l| l.trim() == "CONTINUED"));
    term.type_bytes(b"echo kept-command\r".to_vec());
    wait(
        &mut term,
        |t| t.display.text().lines().any(|l| l.trim() == "kept-command"),
        "public command",
    );
    term.type_bytes(b" echo private-command\r".to_vec());
    wait(
        &mut term,
        |t| {
            t.display
                .text()
                .lines()
                .any(|l| l.trim() == "private-command")
        },
        "private command",
    );
    // Up and Enter must recall the previous public command.
    term.type_bytes(b"\x1b[A\r".to_vec());
    wait(
        &mut term,
        |t| {
            t.display
                .text()
                .lines()
                .filter(|l| l.trim() == "kept-command")
                .count()
                == 2
        },
        "history recall",
    );
    assert_eq!(
        term.display
            .text()
            .lines()
            .filter(|l| l.trim() == "private-command")
            .count(),
        1
    );
    term.type_bytes(b"exit\r".to_vec());
    wait(&mut term, Terminal::exited, "shell exit");
}

/// A pseudoconsole delivers Shift+Enter as a key record. The single-line
/// prompt must neither run the command early nor lose the text around it.
#[cfg(windows)]
#[test]
fn shift_enter_does_not_submit_a_windows_prompt() {
    use eframe::egui::{Key, Modifiers};
    pirogue::initialize_process().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let (tx, _rx) = crossbeam_channel::bounded(1);
    let p = Palette::new([0; 16], 0xffffff, 0, 0xffffff);
    let mut term = Terminal::start(
        Path::new(env!("CARGO_BIN_EXE_piro")),
        vec!["shell".into()],
        dir.path(),
        Size::new(100, 24, 8, 18),
        p,
        tx,
    )
    .unwrap();
    wait(
        &mut term,
        |s| s.display.text().contains("history") && s.display.text().contains('>'),
        "initial prompt",
    );
    let line_break =
        pirogue::terminal::input::key(Key::Enter, Modifiers::SHIFT, term.display.mode).unwrap();
    term.type_bytes(b"echo first".to_vec());
    term.type_bytes(line_break);
    term.type_bytes(b"''second\r".to_vec());
    wait(
        &mut term,
        |s| s.display.text().lines().any(|l| l.trim() == "firstsecond"),
        "one joined command",
    );
    term.type_bytes(b"exit\r".to_vec());
    wait(&mut term, Terminal::exited, "shell exit");
}

#[test]
fn ctrl_backspace_and_ctrl_delete_remove_whole_words_at_the_prompt() {
    use eframe::egui::{Key, Modifiers};
    pirogue::initialize_process().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let (tx, _rx) = crossbeam_channel::bounded(1);
    let p = Palette::new([0; 16], 0xffffff, 0, 0xffffff);
    let mut term = Terminal::start(
        Path::new(env!("CARGO_BIN_EXE_piro")),
        vec!["shell".into()],
        dir.path(),
        Size::new(100, 24, 8, 18),
        p,
        tx,
    )
    .unwrap();
    wait(
        &mut term,
        |s| s.display.text().contains("history") && s.display.text().contains('>'),
        "initial prompt",
    );
    let key =
        |term: &Terminal, k, m| pirogue::terminal::input::key(k, m, term.display.mode).unwrap();
    // Ctrl+Backspace is the byte of Ctrl+H. ConPTY reports it as Backspace
    // with Ctrl, a word deletion; on Unix it stays a plain backspace.
    term.type_bytes(b"echo alpha beta gamma".to_vec());
    term.type_bytes(key(&term, Key::Backspace, Modifiers::CTRL));
    term.type_bytes(b"\r".to_vec());
    let erased = if cfg!(windows) {
        "alpha beta"
    } else {
        "alpha beta gamm"
    };
    wait(
        &mut term,
        |s| s.display.text().lines().any(|l| l.trim() == erased),
        "Ctrl+Backspace",
    );
    // Until the next prompt the terminal is not in raw mode, so its line
    // editing rather than the shell's would read these keys.
    wait(
        &mut term,
        |s| waiting(s, erased, "", ""),
        "the prompt after Ctrl+Backspace",
    );
    term.type_bytes(b"echo one two three".to_vec());
    for _ in 0..2 {
        term.type_bytes(key(&term, Key::ArrowLeft, Modifiers::CTRL));
    }
    term.type_bytes(key(&term, Key::Delete, Modifiers::CTRL));
    term.type_bytes(b"\r".to_vec());
    wait(
        &mut term,
        |s| s.display.text().lines().any(|l| l.trim() == "one three"),
        "the middle word deleted",
    );
    term.type_bytes(b"exit\r".to_vec());
    wait(&mut term, Terminal::exited, "shell exit");
}
