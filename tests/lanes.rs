//! Real CLI and PTY integration against an isolated per-test state directory.
use pirogue::{
    lanes::{Lane, Phase, Signal, Store},
    terminal::{Palette, Size, Terminal},
};
use serde_json::Value;
use std::{
    path::Path,
    process::{Command, Output},
    time::{Duration, Instant},
};

fn cli(dir: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_piro"))
        .current_dir(dir)
        .env("LOCALAPPDATA", dir)
        .env("XDG_STATE_HOME", dir)
        .env_remove("PIROGUE_RUN")
        .env_remove("PIROGUE_LANE")
        .arg("lane")
        .args(args)
        .output()
        .unwrap()
}
fn listing(dir: &Path) -> Value {
    let out = cli(dir, &["list", "--workspace", "Studio", "--json"]);
    assert!(out.status.success());
    let json: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(json["schema"], "pirogue.lanes.v1");
    json["lanes"].clone()
}

#[test]
fn cli_edits_are_deliberate_redacted_and_do_not_touch_the_project() {
    let root = tempfile::tempdir().unwrap();
    let d = root.path();
    let private = d.join("private-project");
    std::fs::create_dir(&private).unwrap();
    let marker = private.join("keep.txt");
    std::fs::write(&marker, "unchanged").unwrap();
    let fake = format!("{:08x}-{:04x}-{:04x}-{:04x}-{:012x}", 1, 2, 3, 4, 5);
    let add = cli(
        d,
        &[
            "add",
            "build",
            "--workspace",
            "Studio",
            "--client",
            "codex",
            "--session",
            &fake,
            "--cwd",
            "private-project",
            "--title",
            "Compile",
            "--color",
            "ff5522",
            "--cores",
            "2.5",
            "--gpu-pct",
            "50",
        ],
    );
    assert!(add.status.success());
    let saved = listing(d);
    assert_eq!(saved[0]["state"], "ready");
    assert_eq!(saved[0]["budget"]["millicores"], 2500);
    assert_eq!(saved[0]["resume"], true);
    let text = saved.to_string();
    assert!(!text.contains(&fake) && !text.contains("private-project") && !text.contains("run_id"));
    for args in [
        &["remove", "build", "--confirm", "other"][..],
        &["edit", "build", "--session", "latest"],
        &["edit", "build", "--gpu-pct", "101"],
        &["edit", "build", "--client", "agy"],
        &["notify", "running", "--progress", "34"],
        &["add", "build"],
    ] {
        assert!(!cli(d, args).status.success());
        assert_eq!(listing(d), saved);
    }
    assert!(
        cli(
            d,
            &["edit", "build", "--title", "Package", "--color", "none"]
        )
        .status
        .success()
    );
    let edited = listing(d);
    assert!(edited[0]["color"].is_null());
    assert_eq!(edited[0]["title"], "Package");
    assert!(
        cli(d, &["remove", "build", "--confirm", "build"])
            .status
            .success()
    );
    assert!(listing(d).as_array().unwrap().is_empty());
    assert_eq!(std::fs::read_to_string(marker).unwrap(), "unchanged");
}

fn await_state(term: &mut Terminal, reason: &str, test: impl Fn(&Terminal) -> bool) {
    let start = Instant::now();
    loop {
        term.refresh();
        if test(term) {
            break;
        }
        assert!(
            start.elapsed() < Duration::from_secs(15),
            "Timed out waiting for {reason}"
        );
        std::thread::sleep(Duration::from_millis(25));
    }
}

#[test]
fn bound_shell_notifies_across_a_window_move() {
    // A fresh child process gives this test and its PTY the same disposable
    // state without mutating the environment of any other test thread.
    if std::env::var_os("PIROGUE_FIXTURE_WORKER").is_none() {
        let dir = tempfile::tempdir().unwrap();
        let child = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "bound_shell_notifies_across_a_window_move",
                "--nocapture",
            ])
            .current_dir(dir.path())
            .env("XDG_STATE_HOME", dir.path())
            .env("LOCALAPPDATA", dir.path())
            .env("PIROGUE_FIXTURE_WORKER", dir.path())
            .status()
            .unwrap();
        assert!(child.success());
        return;
    }
    let dir = std::env::current_dir().unwrap();
    let expected = std::path::PathBuf::from(std::env::var_os("PIROGUE_FIXTURE_WORKER").unwrap());
    assert_eq!(
        std::env::var_os("LOCALAPPDATA").unwrap(),
        expected.as_os_str()
    );
    assert_eq!(
        std::env::var_os("XDG_STATE_HOME").unwrap(),
        expected.as_os_str()
    );
    assert_eq!(
        dir.canonicalize().unwrap(),
        expected.canonicalize().unwrap()
    );
    pirogue::initialize_process().unwrap();
    let store = Store::local().unwrap();
    let lane = Lane::new("test-pty".into(), dir.clone());
    assert!(store.list().unwrap().is_empty());
    store.save(None, &lane).unwrap();
    let lease = store.begin(&store.list().unwrap()[0]).unwrap();
    let (tx, _) = crossbeam_channel::bounded(1);
    let mut term = Terminal::start_bound(
        Path::new(env!("CARGO_BIN_EXE_piro")),
        vec!["shell".into()],
        &dir,
        Size::new(100, 23, 9, 18),
        Palette::new([0; 16], 0xffffff, 0, 0xffffff),
        tx,
        Some(&lease),
    )
    .unwrap();
    let id = term.child_pid().unwrap();
    await_state(&mut term, "prompt", |t| {
        t.display.text().contains("history")
    });
    term.type_bytes(b"echo session-kept\r".to_vec());
    await_state(&mut term, "output", |t| {
        t.display.text().lines().any(|s| s.trim() == "session-kept")
    });
    let (tx, rx) = crossbeam_channel::bounded(1);
    term.move_window(tx);
    rx.try_recv()
        .expect("moving a terminal wakes its new window at once");
    // The marker prints only after `lane notify` succeeds, and a failure
    // returns to a prompt that shows its status. Either way the CLI has
    // exited, so the store is read once, after its last write.
    term.type_bytes(b"lane notify waiting --progress 32 && echo notify''-done\r".to_vec());
    await_state(&mut term, "lane notify to finish", |t| {
        t.display
            .text()
            .lines()
            .any(|s| s.trim() == "notify-done" || s.ends_with("] >"))
    });
    let screen = term.display.text();
    // Only the CLI's own messages. Other lines can contain private paths.
    let errors: Vec<_> = screen.lines().filter(|s| s.starts_with("piro")).collect();
    assert!(
        screen.lines().any(|s| s.trim() == "notify-done"),
        "lane notify failed: {errors:?}"
    );
    let status = store.list().unwrap()[0].status.clone();
    assert_eq!(status.phase, Phase::Live);
    assert_eq!(status.pulse.unwrap().signal, Signal::Waiting);
    assert_eq!(status.pulse.unwrap().progress, Some(32));
    assert_eq!(term.child_pid(), Some(id));
    assert!(term.display.text().contains("session-kept"));
    assert!(
        !cli(&dir, &["remove", "test-pty", "--confirm", "test-pty"])
            .status
            .success()
    );
    term.type_bytes(b"exit 7\r".to_vec());
    await_state(&mut term, "exit status", |t| t.exited());
    let code = term.outcome().unwrap().code();
    assert_eq!(code, Some(7));
    lease.end(Phase::Exited, code).unwrap();
    let ended = store.list().unwrap()[0].status.clone();
    assert_eq!(ended.label(), "Failed");
    assert_eq!(ended.code, Some(7));
}

#[test]
fn portable_shell_prefers_its_own_pair_without_adding_the_project_to_path() {
    let private = tempfile::tempdir().unwrap();
    let exe = env!("CARGO_BIN_EXE_piro");
    let desktop = env!("CARGO_BIN_EXE_pirogue");
    assert_eq!(Path::new(exe).parent(), Path::new(desktop).parent());
    let mut piro = Command::new(exe);
    piro.current_dir(private.path())
        .env("PATH", "")
        .env("TERM_PROGRAM", "Pirogue")
        .env("PIROGUE_TAB", "a".repeat(32))
        .args(["shell", "-c", "pirogue --version && piro --version"]);
    let result = piro.output().unwrap();
    assert!(
        result.status.success(),
        "{:?}",
        String::from_utf8_lossy(&result.stderr)
    );
    let stdout = String::from_utf8(result.stdout).unwrap();
    let version = env!("CARGO_PKG_VERSION");
    assert_eq!(
        stdout.lines().collect::<Vec<_>>(),
        [format!("pirogue {version}"), format!("piro {version}")]
    );
    // A regular invocation in an unrelated terminal still respects PATH.
    assert!(
        !piro
            .env_remove("PIROGUE_TAB")
            .output()
            .unwrap()
            .status
            .success()
    );
}
