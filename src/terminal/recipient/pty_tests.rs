//! The only "agents" here are disposable copies of this test executable.
//! No network, clipboard access, prompt submission or installed agent needed.
use super::{Client, current};
use crate::terminal::{Palette, Size, Terminal};
use std::{
    io::{Read, Write},
    time::{Duration, Instant},
};

/// Copy an executable from another process. Written here, the copy's open
/// descriptor could reach a child that another test thread is forking, and on
/// Linux running the copy fails with "Text file busy" until that child execs.
fn copy_exe(from: &std::path::Path, to: &std::path::Path) {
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

#[test]
#[ignore = "child process of native_agent_key_delivery only"]
fn read_shortcut() {
    let exe = std::env::current_exe().unwrap();
    let name = exe.file_stem().unwrap().to_str().unwrap();
    assert!(matches!(name, "codex" | "claude" | "agy"));
    assert_eq!(std::env::var("TERM_PROGRAM").unwrap(), "Pirogue");

    #[cfg(windows)]
    {
        use windows::Win32::System::Console::{
            ENABLE_VIRTUAL_TERMINAL_INPUT, GetStdHandle, STD_INPUT_HANDLE, SetConsoleMode,
        };
        // SAFETY: This disposable child uses a private ConPTY. The process
        // owns its standard input handle throughout the mode change.
        unsafe {
            let handle = GetStdHandle(STD_INPUT_HANDLE).unwrap();
            SetConsoleMode(handle, ENABLE_VIRTUAL_TERMINAL_INPUT).unwrap();
        }
    }
    #[cfg(unix)]
    {
        use rustix::termios::{OptionalActions, tcgetattr, tcsetattr};
        let input = std::io::stdin();
        let mut raw = tcgetattr(&input).unwrap();
        raw.make_raw();
        tcsetattr(&input, OptionalActions::Now, &raw).unwrap();
    }
    // Enable bracketed paste as a real editor would. Shortcuts are keys.
    print!("\x1b[?2004hREADY\r\n");
    std::io::stdout().flush().unwrap();
    let mut buf = [0; 2];
    let count = if cfg!(windows) && name == "claude" {
        2
    } else {
        1
    };
    std::io::stdin().read_exact(&mut buf[..count]).unwrap();
    println!("RECEIVED {:02x} {:02x}", buf[0], buf[1]);
    std::io::stdout().flush().unwrap();
    // On Windows the console host can still hold this line when a child exits,
    // and the line would be lost with it. Exit only once the test has read it
    // and sent one more byte.
    std::io::stdin().read_exact(&mut buf[..1]).unwrap();
}

fn wait(term: &mut Terminal, needle: &str) {
    let start = Instant::now();
    loop {
        // Read the exit before the screen. Alacritty parses a child's last output before it
        // marks the terminal exited, so a child that had exited by now has all of its output on
        // the screen we read next. Reading the exit afterwards fails when the child prints and
        // exits between the two reads, as the children here do.
        let exited = term.exited();
        term.refresh();
        if term.display.text().contains(needle) {
            break;
        }
        assert!(
            start.elapsed() < Duration::from_secs(8) && !exited,
            "missing {needle}"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn native_agent_key_delivery() {
    crate::initialize_process().unwrap();
    let dir = tempfile::tempdir().unwrap();
    for (name, expected) in [
        ("codex", Client::Codex),
        ("agy", Client::Agy),
        ("claude", Client::Claude),
    ] {
        let path = dir
            .path()
            .join(format!("{name}{}", std::env::consts::EXE_SUFFIX));
        copy_exe(&std::env::current_exe().unwrap(), &path);
        let (tx, _rx) = crossbeam_channel::bounded(1);
        let mut term = Terminal::start(
            &path,
            vec![
                "--ignored".into(),
                "--exact".into(),
                "terminal::recipient::pty_tests::read_shortcut".into(),
                "--nocapture".into(),
                "--test-threads=1".into(),
            ],
            dir.path(),
            Size::new(100, 24, 9, 18),
            Palette::new([0; 16], 0xffffff, 0, 0xffffff),
            tx,
        )
        .unwrap();
        wait(&mut term, "READY");
        let client = current(term.child_pid()).unwrap().client;
        assert_eq!(client, expected);
        let rows = super::session_programs(&[None, term.child_pid()]).unwrap();
        assert!(rows[0].is_none());
        let label = rows[1].as_deref().unwrap();
        assert!(label.starts_with(name) && label.ends_with(&term.child_pid().unwrap().to_string()));
        term.type_bytes(client.shortcut().unwrap().1.to_vec());
        let key = if cfg!(windows) && expected == Client::Claude {
            "1b 76"
        } else {
            "16 00"
        };
        wait(&mut term, &format!("RECEIVED {key}"));
        // The child exits once it reads this byte. Release the executable
        // before the temporary directory is dropped.
        term.type_bytes(b"q".to_vec());
        let start = Instant::now();
        while !term.exited() && start.elapsed() < Duration::from_secs(10) {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(term.exited(), "the child did not exit");
    }
}
