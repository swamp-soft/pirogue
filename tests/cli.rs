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
    cmd.env("LOCALAPPDATA", root)
        .env("XDG_CACHE_HOME", folder)
        .env("TMPDIR", folder)
        .arg(n);
    cmd
}

#[test]
fn cleanup_without_an_interactive_confirmation_leaves_every_file_in_place() {
    let base = tempfile::tempdir().unwrap();
    let root = base.path();
    let dir = root.join("Temp");
    fs::create_dir(&dir).unwrap();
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
    run(cleanup(root, &dir, "1").arg("--review"), 2);
    run(cleanup(root, &dir, "1").args(["--review", "--json"]), 2);
    run(cleanup(root, &dir, "1").arg("--recovery"), 2);
    run(cleanup(root, &dir, "1").args(["--days", "0"]), 2);
    assert_eq!(fs::read(&stale).unwrap(), b"fixture only");
    assert_eq!(fs::read(&fresh).unwrap(), b"new");
}
