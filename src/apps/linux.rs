//! Parse system package metadata without a privileged daemon or modifying package state.
use super::{Action, Control, Evidence, Inventory, Measurement, Program, at_midnight};
use crate::files::{clean, epoch, home, invalid, read_limited, regular, unsafe_char};
use flate2::read::GzDecoder;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

fn valid(name: &str) -> bool {
    name.len() <= 256
        && name
            .as_bytes()
            .first()
            .is_some_and(|c| c.is_ascii_alphanumeric())
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"+.-_:".contains(&b))
}

pub(super) fn read(out: &mut Inventory, ctl: &Control) -> io::Result<()> {
    if let Ok(data) =
        regular(Path::new("/var/lib/dpkg/status")).and_then(|f| read_limited(f, 64 << 20))
    {
        let logs = history(ctl);
        parse(&String::from_utf8_lossy(&data), &logs, out, ctl)?;
        out.notes.push("First install uses retained dpkg logs. A package list modification is an update estimate. Desktop usage depends on GNOME activity records.".into());
    } else {
        out.notes
            .push("No readable dpkg status database on this host".into());
    }
    let mut flatpaks = vec![PathBuf::from("/var/lib/flatpak/app")];
    if let Some(h) = home() {
        flatpaks.push(h.join(".local/share/flatpak/app"));
    }
    for (index, path) in flatpaks.into_iter().enumerate() {
        for entry in fs::read_dir(&path)
            .into_iter()
            .flatten()
            .flatten()
            .take(20_000)
        {
            ctl.check()?;
            let id = entry.file_name().to_string_lossy().into_owned();
            if !valid(&id) {
                continue;
            }
            let Ok(dir) = entry.path().join("current/active/files").canonicalize() else {
                continue;
            };
            if !dir.starts_with(&path) {
                continue;
            }
            out.programs.push(Program {
                name: id.clone(),
                source: "Flatpak",
                package: id,
                action: Action::Flatpak { user: index != 0 },
                location: Some(dir),
                ..Program::default()
            });
            ctl.add(1, 0);
        }
    }
    last_usage(out, ctl);
    ctl.check()
}

#[derive(Default)]
struct Log {
    first: Option<i64>,
    update: Option<i64>,
}

fn history(ctl: &Control) -> HashMap<String, Log> {
    let mut logs = HashMap::new();
    for n in 0..=12 {
        if ctl.stopped() {
            break;
        }
        let file = match n {
            0 => "/var/log/dpkg.log".into(),
            1 => "/var/log/dpkg.log.1".into(),
            n => format!("/var/log/dpkg.log.{n}.gz"),
        };
        let Ok(handle) = regular(Path::new(&file)) else {
            continue;
        };
        let data = if n > 1 {
            read_limited(GzDecoder::new(handle), 16 << 20)
        } else {
            read_limited(handle, 16 << 20)
        };
        if let Ok(bytes) = data {
            log_rows(&String::from_utf8_lossy(&bytes), &mut logs);
        }
    }
    logs
}

fn log_rows(text: &str, logs: &mut HashMap<String, Log>) {
    for line in text.lines() {
        let mut columns = line.split_ascii_whitespace();
        let Some(day) = columns.next() else {
            continue;
        };
        let _time = columns.next();
        let (Some(verb @ ("install" | "upgrade")), Some(name)) = (columns.next(), columns.next())
        else {
            continue;
        };
        if !valid(name) {
            continue;
        }
        let Some(unix) = at_midnight(day) else {
            continue;
        };
        let log = logs.entry(name.to_owned()).or_default();
        if verb == "install" && columns.next() == Some("<none>") {
            log.first = Some(log.first.map_or(unix, |prev| prev.min(unix)));
        }
        log.update = log.update.max(Some(unix));
    }
}

fn manifest(package: &str) -> Option<PathBuf> {
    if !valid(package) {
        return None;
    }
    let base = Path::new("/var/lib/dpkg/info");
    let candidate = base.join(format!("{package}.list"));
    if candidate.is_file() {
        Some(candidate)
    } else {
        let (name, _) = package.split_once(':')?;
        let fallback = base.join(format!("{name}.list"));
        fallback.is_file().then_some(fallback)
    }
}

fn parse(
    status: &str,
    logs: &HashMap<String, Log>,
    out: &mut Inventory,
    ctl: &Control,
) -> io::Result<()> {
    for block in status.split("\n\n") {
        ctl.check()?;
        let mut name = "";
        let mut arch = "";
        let mut app = Program {
            source: "dpkg",
            ..Program::default()
        };
        let mut installed = false;
        let mut protected = false;
        for line in block.lines().filter(|s| !s.starts_with(' ')) {
            let Some((key, value)) = line.split_once(": ") else {
                continue;
            };
            match key {
                "Status" => installed = value.ends_with(" ok installed"),
                "Essential" | "Protected" => protected |= value.trim().eq_ignore_ascii_case("yes"),
                "Package" => name = value,
                "Architecture" => arch = value,
                "Version" => app.version = clean(value),
                "Installed-Size" => {
                    app.reported = value.parse::<u64>().ok().and_then(|n| n.checked_mul(1024))
                }
                "Maintainer" => {
                    app.publisher = clean(value.split('<').next().unwrap_or_default().trim())
                }
                _ => {}
            }
        }
        if !installed || !valid(name) || !valid(arch) {
            continue;
        }
        app.name = name.into();
        app.package = format!("{name}:{arch}");
        if let Some(log) = logs.get(&app.package) {
            app.first_install = log.first.map(|unix| Evidence {
                unix,
                source: "Earliest retained dpkg install",
            });
            app.updated = log.update.map(|unix| Evidence {
                unix,
                source: "Last dpkg install or upgrade log",
            });
        }
        if app.updated.is_none()
            && let Some(path) = manifest(&app.package)
            && let Ok(m) = path.symlink_metadata()
            && m.is_file()
            && let Some(unix) = m.modified().ok().and_then(epoch)
        {
            app.updated = Some(Evidence {
                unix,
                source: "Package file-list timestamp, approximate",
            });
        }
        app.action = if protected {
            Action::Protected
        } else {
            Action::Apt(app.package.clone())
        };
        out.programs.push(app);
        ctl.add(1, 0);
    }
    Ok(())
}

pub(super) fn measure(package: &str, ctl: &Control) -> io::Result<Measurement> {
    let path = manifest(package).ok_or_else(|| invalid("Package file list is unavailable"))?;
    let list = read_limited(regular(&path)?, 32 << 20)?;
    let mut found = HashSet::new();
    let mut result = Measurement {
        logical: 0,
        allocated: 0,
        files: 0,
        partial: false,
        scope: "Regular files from the package manifest, including any shared files",
    };
    for row in list.split(|&b| b == b'\n').filter(|s| !s.is_empty()) {
        use std::os::unix::ffi::OsStrExt;
        ctl.check()?;
        let file = Path::new(std::ffi::OsStr::from_bytes(row));
        if !file.is_absolute()
            || file
                .components()
                .any(|c| c == std::path::Component::ParentDir)
            || ["/dev", "/proc", "/sys", "/run"]
                .iter()
                .any(|p| file.starts_with(p))
        {
            result.partial = true;
            continue;
        }
        let Ok(m) = file.symlink_metadata() else {
            result.partial = true;
            continue;
        };
        if !m.is_file() || !found.insert((m.dev(), m.ino())) {
            continue;
        }
        result.logical = result.logical.saturating_add(m.len());
        result.allocated = result
            .allocated
            .saturating_add(m.blocks().saturating_mul(512));
        result.files += 1;
        ctl.add(1, m.len());
    }
    Ok(result)
}

fn usage(xml: &str) -> HashMap<String, i64> {
    use quick_xml::{Reader, events::Event};
    let mut r = Reader::from_str(xml);
    let mut times: HashMap<String, i64> = HashMap::new();
    let now = time::OffsetDateTime::now_utc().unix_timestamp();
    while let Ok(e) = r.read_event() {
        match e {
            Event::Empty(e) | Event::Start(e) if e.local_name().as_ref() == "application" => {
                let (Ok(Some(id)), Ok(Some(time))) =
                    (e.try_get_attribute("id"), e.try_get_attribute("last-seen"))
                else {
                    continue;
                };
                let Ok(when) = time.value.parse::<i64>() else {
                    continue;
                };
                if valid(&id.value) && (1..=now).contains(&when) {
                    times
                        .entry(id.value.into_owned())
                        .and_modify(|n| *n = (*n).max(when))
                        .or_insert(when);
                }
            }
            Event::DocType(_) | Event::Eof => break,
            _ => {}
        }
    }
    times
}

fn last_usage(out: &mut Inventory, ctl: &Control) {
    let Some(dir) = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| home().map(|p| p.join(".local/share")))
    else {
        return;
    };
    let Ok(data) =
        regular(&dir.join("gnome-shell/application_state")).and_then(|f| read_limited(f, 8 << 20))
    else {
        return;
    };
    let times = usage(&String::from_utf8_lossy(&data));
    if times.is_empty() {
        return;
    }
    for app in &mut out.programs {
        if ctl.stopped() {
            break;
        }
        let when = if app.source == "Flatpak" {
            times.get(&format!("{}.desktop", app.package)).copied()
        } else {
            let Some(list) = manifest(&app.package) else {
                continue;
            };
            let Ok(data) = regular(&list).and_then(|f| read_limited(f, 4 << 20)) else {
                continue;
            };
            String::from_utf8_lossy(&data)
                .lines()
                .filter_map(|line| {
                    times
                        .get(line.strip_prefix("/usr/share/applications/")?)
                        .copied()
                })
                .max()
        };
        app.last_used = when.map(|unix| Evidence {
            unix,
            source: "GNOME Shell last seen",
        });
    }
}

fn package_name(name: &str) -> bool {
    let (package, arch) = name.split_once(':').unwrap_or((name, "native"));
    let alnum = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit();
    valid(name)
        && package.len() >= 2
        && !package.ends_with('-')
        && package.bytes().all(|b| alnum(b) || b".+-".contains(&b))
        && arch.as_bytes().first().is_some_and(|b| alnum(*b))
        && arch.bytes().all(|b| alnum(b) || b == b'-')
}

/// The workbench stages a command for review. It does not ask for privileges
/// or answer the package manager's confirmation prompt.
pub fn manage(program: &Program) -> io::Result<Option<String>> {
    if let Action::Steam(id) = program.action
        && id != 0
    {
        return Ok(Some(format!(
            "/usr/bin/xdg-open steam://nav/games/details/{id}"
        )));
    }
    if program.action == Action::Protected {
        return Err(invalid("dpkg marks this package as essential or protected"));
    }
    if let Action::Apt(name) = &program.action
        && package_name(name)
    {
        return Ok(Some(format!("/usr/bin/sudo /usr/bin/apt remove -- {name}")));
    }
    if let Action::Flatpak { user } = program.action
        && valid(&program.package)
    {
        let scope = if user { "--user" } else { "--system" };
        return Ok(Some(format!(
            "/usr/bin/flatpak uninstall {scope} -- {}",
            program.package
        )));
    }
    Err(invalid("No supported package manager for this app"))
}

pub fn store(search: &str) -> io::Result<Option<String>> {
    if search.len() > 128 || search.chars().any(unsafe_char) || !package_name(search) {
        return Err(invalid("Enter one exact Debian package name"));
    }
    Ok(Some(format!(
        "/usr/bin/sudo /usr/bin/apt install -- {search}"
    )))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn installed_packages_only_and_history_has_provenance() {
        let mut logs = HashMap::new();
        log_rows(
            "2024-06-14 15:01:00 install example:amd64 <none> 1.1\n2025-02-04 18:37:21 upgrade example:amd64 1.1 1.2",
            &mut logs,
        );
        let mut v = Inventory::default();
        parse("Package: example\nStatus: install ok installed\nArchitecture: amd64\nInstalled-Size: 12\nVersion: 1.2\n\nPackage: old\nStatus: deinstall ok config-files\nArchitecture: amd64", &logs, &mut v, &Control::default()).unwrap();
        assert_eq!(v.programs.len(), 1);
        let app = &v.programs[0];
        assert_eq!(app.reported, Some(12 * 1024));
        assert!(app.first_install.as_ref().unwrap().unix < app.updated.as_ref().unwrap().unix);
        assert!(app.last_used.is_none());
        assert_eq!(
            manage(app).unwrap().as_deref(),
            Some("/usr/bin/sudo /usr/bin/apt remove -- example:amd64")
        );
    }

    #[test]
    fn protected_system_packages_have_no_removal_action() {
        for flag in ["Essential", "Protected"] {
            let status = format!(
                "Package: item\nArchitecture: amd64\nStatus: install ok installed\n{flag}: yes\n"
            );
            let mut inventory = Inventory::default();
            parse(
                &status,
                &HashMap::new(),
                &mut inventory,
                &Control::default(),
            )
            .unwrap();
            let item = &inventory.programs[0];
            assert_eq!(item.action, Action::Protected);
            assert!(manage(item).is_err());
        }
    }

    #[test]
    fn flatpak_commands_preserve_install_scope() {
        for (user, expected) in [(true, "--user"), (false, "--system")] {
            let item = Program {
                action: Action::Flatpak { user },
                package: "org.example.App".into(),
                ..Default::default()
            };
            assert_eq!(
                manage(&item).unwrap().unwrap(),
                format!("/usr/bin/flatpak uninstall {expected} -- org.example.App")
            );
        }
    }

    #[test]
    fn validates_manager_arguments_and_desktop_timestamps() {
        for text in [
            "../bad",
            "-y",
            "a && b",
            "$(whoami)",
            "x;bad",
            "x\ny",
            "wrong-",
            "bad:",
            "bad:amd64:all",
            "bad:arm+",
        ] {
            assert!(store(text).is_err());
        }
        let data = usage(
            r#"<context><application id="org.demo.desktop" last-seen="1716030041"/><application id="bad" last-seen="-1"/></context>"#,
        );
        assert_eq!(data.len(), 1);
    }
}
