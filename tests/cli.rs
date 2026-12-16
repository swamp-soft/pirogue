//! Exercise the public CLI contract against synthetic, disposable worktrees.
//! No interactive confirmation or OS application manager is used here.
use serde_json::Value;
use std::ffi::OsStr;
use std::fs::{self, FileTimes};
use std::path::Path;
use std::process::{Command, Output, Stdio};
use std::time::{Duration, SystemTime};

fn command(name: &str) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_piro"));
    cmd.arg(name).stdin(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(windows::Win32::System::Threading::CREATE_NO_WINDOW.0);
    }
    cmd
}

fn run(cmd: &mut Command, status: i32) -> Output {
    let output = cmd.output().unwrap();
    assert_eq!(
        output.status.code(),
        Some(status),
        "{cmd:?} failed with {}",
        String::from_utf8_lossy(&output.stderr)
    );
    output
}
fn report(cmd: &mut Command) -> Value {
    serde_json::from_slice(&run(cmd.arg("--json"), 0).stdout).unwrap()
}

#[test]
fn search_and_space_agree_on_link_and_ignore_rules() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path();
    let nested = dir.join("folder");
    fs::create_dir(&nested).unwrap();
    let text = b"Hello needle\nsample\r\n";
    fs::write(nested.join("file + %.md"), text).unwrap();
    fs::write(dir.join("copy"), text).unwrap();
    fs::hard_link(dir.join("copy"), dir.join("link")).unwrap();
    fs::write(dir.join("ignore"), b"hidden needle\n").unwrap();
    fs::write(dir.join(".gitignore"), b"ignore\n").unwrap();
    fs::write(dir.join("binary"), b"\x00needle").unwrap();
    let disk = report(
        command("disk")
            .arg(dir)
            .args(["--duplicates", "--min-kib", "0"]),
    );
    assert_eq!(disk["stats"]["hard_link_aliases"], 1);
    assert_eq!(disk["root"]["files"], 5);
    assert_eq!(disk["root"]["logical"], text.len() * 2 + 14 + 7 + 7);
    let groups = disk["duplicates"]["groups"].as_array().unwrap();
    assert_eq!(groups.len(), 1);
    assert_eq!(groups[0]["copies"], 2);
    let matches = report(command("grep").arg("needle").arg(dir));
    let hits = matches["hits"].as_array().unwrap();
    assert_eq!(hits.len(), 3);
    for hit in hits {
        assert_eq!(hit["line"], 1);
        assert_eq!(hit["column"], 7);
    }
    let names = report(command("find").arg("file").arg(dir));
    assert_eq!(names["hits"].as_array().unwrap().len(), 1);
    let lines = run(
        command("grep")
            .args(["-i", "--regex", "^hello"])
            .arg(dir)
            .arg("--jsonl"),
        0,
    );
    let rows: Vec<_> = std::str::from_utf8(&lines.stdout)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).unwrap())
        .collect();
    assert_eq!(rows.len(), 3);
    assert!(
        run(command("grep").arg("_ABSENT_").arg(dir), 1)
            .stdout
            .is_empty()
    );
    run(command("grep").args(["-r", "["]).arg(dir), 2);
    run(command("disk").arg(dir).args(["--top", "0"]), 2);
    run(command("apps").args(["--filter", "bad"]), 2);
}

fn cleanup(root: &Path, folder: &Path, n: impl AsRef<OsStr>) -> Command {
    let mut cmd = command("clean");
    cmd.env("HOME", root)
        .env("LOCALAPPDATA", root)
        .env("XDG_CACHE_HOME", folder)
        .env("TMPDIR", folder)
        .arg(n);
    cmd
}

#[test]
fn cleanup_without_an_interactive_confirmation_leaves_every_file_in_place() {
    let base = tempfile::tempdir().unwrap();
    let root = base.path();
    // macOS offers ~/Library/Caches before TMPDIR. Both locations must
    // resolve inside the fixture even if the runner has existing caches.
    let dir = root.join(if cfg!(target_os = "macos") {
        "Library/Caches"
    } else {
        "Temp"
    });
    fs::create_dir_all(&dir).unwrap();
    let stale = dir.join("disposable-old");
    let fresh = dir.join("new");
    fs::write(&stale, "fixture only").unwrap();
    fs::write(&fresh, "new").unwrap();
    let oldest = SystemTime::UNIX_EPOCH + Duration::from_secs(946684800);
    fs::File::options()
        .write(true)
        .open(&stale)
        .unwrap()
        .set_times(FileTimes::new().set_modified(oldest))
        .unwrap();

    let preview = report(&mut cleanup(root, &dir, "1"));
    assert_eq!(preview["preview_only"], true);
    assert!(preview["plan"].get("token").is_none());
    let items = preview["plan"]["items"].as_array().unwrap();
    assert_eq!(items.len(), 1);
    assert!(
        items[0]["path"]
            .as_str()
            .unwrap()
            .ends_with("disposable-old")
    );
    let review = run(cleanup(root, &dir, "1").arg("--review"), 2);
    let output = String::from_utf8(review.stdout).unwrap();
    assert!(!output.contains("Type TRASH"));
    #[cfg(windows)]
    {
        // Exercise the actual volume policy without writing to the registry.
        // The fixture and isolated recovery root are on the same volume.
        assert!(preview["plan"].get("recovery_blocked").is_none());
        let blocked = preview["plan"]["recycle_blocked"].as_str();
        let error = String::from_utf8(review.stderr).unwrap();
        if let Some(reason) = blocked {
            assert!(output.contains(reason));
            assert!(output.contains("--review --recovery"));
            assert!(error.contains("Destination unavailable"));
        } else {
            assert!(!output.contains("--review --recovery"));
            assert!(error.contains("interactive terminal"));
        }
        let alternate = run(cleanup(root, &dir, "1").args(["--review", "--recovery"]), 2);
        assert!(String::from_utf8_lossy(&alternate.stderr).contains("interactive terminal"));
        assert!(!root.join("Pirogue").exists());
    }
    run(cleanup(root, &dir, "1").args(["--review", "--json"]), 2);
    run(cleanup(root, &dir, "1").arg("--recovery"), 2);
    run(cleanup(root, &dir, "1").args(["--days", "0"]), 2);
    assert_eq!(fs::read(&stale).unwrap(), b"fixture only");
    assert_eq!(fs::read(&fresh).unwrap(), b"new");
}

#[test]
fn shell_does_not_continue_after_a_failed_or_interrupted_program() {
    #[cfg(windows)]
    let cases = [
        ("cmd /d /c 'exit -1073741819'", 255),
        ("cmd /d /c 'exit -1073741510'", 130),
        ("cmd /d /c 'exit 256'", 255),
        ("cmd /d /c 'exit 37'", 37),
    ];
    #[cfg(unix)]
    let cases = [
        ("sh -c 'kill -INT $$'", 130),
        ("sh -c 'kill -TERM $$'", 143),
        ("sh -c 'exit 37'", 37),
    ];
    for (child, status) in cases {
        let result = run(
            command("shell").args(["-c", &format!("{child} && echo CONTINUED")]),
            status,
        );
        assert!(result.stdout.is_empty(), "{result:?}");
        assert!(result.stderr.is_empty(), "{result:?}");
    }
    let success = run(command("shell").args(["-c", "echo one && echo two"]), 0);
    assert_eq!(success.stdout, b"one\ntwo\n");
}

#[test]
fn shell_preserves_join_controls_but_rejects_direction_overrides_and_escapes() {
    let text = "👩‍👩‍👧‍👦 می\u{200c}روم";
    let output = run(command("shell").args(["-c", &format!("echo '{text}'")]), 0);
    assert_eq!(
        String::from_utf8(output.stdout).unwrap(),
        format!("{text}\n")
    );
    for hidden in ['\x1b', '\u{200b}', '\u{202e}', '\u{2066}'] {
        run(
            command("shell").args(["-c", &format!("echo a{hidden}b")]),
            2,
        );
    }
}

#[cfg(windows)]
#[test]
fn windows_executables_can_have_dots_and_scripts_require_explicit_opt_in() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path();
    fs::copy(env!("CARGO_BIN_EXE_piro"), dir.join("tool.v2.exe")).unwrap();
    for name in [r".\tool.v2", r".\tool.v2.exe"] {
        let out = run(
            command("shell")
                .current_dir(dir)
                .args(["-c", &format!("{name} --version")]),
            0,
        );
        assert!(out.stdout.starts_with(b"piro "));
    }
    for ext in ["cmd", "bat"] {
        let name = format!("shim_{ext}");
        let path = format!("{name}.{ext}");
        fs::write(dir.join(&path), "@echo UNEXPECTED").unwrap();
        for arg in [&name, &path] {
            let out = run(
                command("shell")
                    .env("PATH", dir)
                    .current_dir(dir)
                    .args(["-c", arg]),
                1,
            );
            assert!(out.stdout.is_empty());
            let msg = String::from_utf8(out.stderr).unwrap();
            assert!(msg.contains(&format!("cmd /c {arg}")), "{msg}");
        }
    }
}

#[test]
fn desktop_cli_is_scriptable_and_uses_plain_bounded_diagnostics() {
    let desktop = || Command::new(env!("CARGO_BIN_EXE_pirogue"));
    for opt in ["--help", "--version", "-h", "-V"] {
        let out = run(desktop().arg(opt), 0);
        assert!(out.stdout.starts_with(b"pirogue "));
        assert!(out.stderr.is_empty());
    }
    let bad = format!("--bogus\u{1b}{}", "é".repeat(5000));
    let out = run(desktop().arg(bad), 2);
    assert!(out.stdout.is_empty());
    let msg = String::from_utf8(out.stderr).unwrap();
    assert!(msg.starts_with("pirogue: Unknown option: --bogus"), "{msg}");
    assert!(msg.contains("--help"));
    assert!(!msg.contains('\x1b'));
    assert!(msg.len() < 2048);
    let out = run(desktop().arg("--theme"), 2);
    assert!(
        String::from_utf8(out.stderr)
            .unwrap()
            .contains("Missing value")
    );
}

#[test]
fn listings_distinguish_links_and_singular_counts() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path();
    fs::create_dir(dir.join("folder")).unwrap();
    fs::write(dir.join("one.txt"), b"one").unwrap();
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        run(
            Command::new("cmd.exe")
                .creation_flags(windows::Win32::System::Threading::CREATE_NO_WINDOW.0)
                .current_dir(dir)
                .args(["/d", "/c", "mklink", "/J", "junction", "folder"]),
            0,
        );
    }
    #[cfg(unix)]
    std::os::unix::fs::symlink("folder", dir.join("junction")).unwrap();
    let list = run(command("shell").current_dir(dir).args(["-c", "ls"]), 0);
    let text = String::from_utf8(list.stdout).unwrap();
    let link = text
        .lines()
        .find(|line| line.ends_with("junction@"))
        .unwrap();
    assert!(link.contains("LINK") && !link.contains("0 B"), "{link}");
    #[cfg(windows)]
    assert!(link.contains("DIR LINK"));
    let space = run(command("disk").arg(dir), 0);
    let text = String::from_utf8(space.stdout).unwrap();
    assert!(text.contains("1 file in 2 folders"), "{text}");
    assert!(text.contains("Skipped 1 link, "), "{text}");
}

#[cfg(target_os = "linux")]
#[test]
fn ls_uses_the_offset_at_the_event_across_both_dst_seasons() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path();
    // At 07:30 UTC, California is on the preceding day in winter and the
    // same day in summer. Use a POSIX TZ string so CI needs no zoneinfo.
    for (name, when) in [
        ("winter", time::macros::datetime!(2024-01-02 07:30 UTC)),
        ("summer", time::macros::datetime!(2024-07-02 07:30 UTC)),
    ] {
        let ts = SystemTime::UNIX_EPOCH + Duration::from_secs(when.unix_timestamp() as u64);
        fs::File::create(dir.join(name))
            .unwrap()
            .set_times(FileTimes::new().set_modified(ts))
            .unwrap();
    }
    let output = run(
        command("shell")
            .current_dir(dir)
            .env("TZ", "PST8PDT,M3.2.0,M11.1.0")
            .args(["-c", "ls"]),
        0,
    );
    let s = String::from_utf8(output.stdout).unwrap();
    assert!(
        s.lines()
            .any(|l| l.starts_with("2024-01-01") && l.ends_with("winter")),
        "{s}"
    );
    assert!(
        s.lines()
            .any(|l| l.starts_with("2024-07-02") && l.ends_with("summer")),
        "{s}"
    );
}
