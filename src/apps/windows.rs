mod history;
mod registry;

pub(super) fn steam_path() -> Option<PathBuf> {
    registry::steam_path()
}
use super::{Action, Control, Evidence, Inventory, Program};
use crate::files::{clean, invalid, unsafe_char};
use ::windows::Management::Deployment::PackageManager;
use ::windows::Win32::{
    Storage::FileSystem::GetDriveTypeW,
    System::{
        SystemInformation::GetSystemDirectoryW,
        Threading::CREATE_NO_WINDOW,
        WinRT::{RO_INIT_MULTITHREADED, RoInitialize, RoUninitialize},
    },
    UI::{Shell::ShellExecuteW, WindowsAndMessaging::SW_SHOWNORMAL},
};
use ::windows::core::{HSTRING, w};
use std::io;
use std::os::windows::process::CommandExt;
use std::path::{Component, Path, PathBuf, Prefix};
use std::process::Command;

pub(super) fn read(out: &mut Inventory, ctl: &Control) -> io::Result<()> {
    let mut usage = history::Usage::collect(ctl);
    registry::launches(&mut usage);
    let installs = history::installer_events(ctl);
    let count = registry::packages(out, ctl, &usage, &installs)?;
    if count == 0 {
        out.notes
            .push("No desktop uninstall records were visible".into());
    }
    if store_packages(out, &usage, ctl).is_err() {
        out.notes
            .push("The current user’s Store packages are unavailable".into());
    }
    out.notes.push("First install uses the earliest matching MSI success or Store add in retained logs. History may be incomplete. Repairs and updates can change the installer date.".into());
    out.notes.push("Last use shows a running executable or a matching Explorer launch. Other launchers and disabled activity tracking leave gaps.".into());
    ctl.check()
}

pub(super) fn filetime(ticks: i64) -> Option<i64> {
    let sec = ticks.checked_div(10_000_000)?.checked_sub(11_644_473_600)?;
    (sec > 0 && sec <= time::OffsetDateTime::now_utc().unix_timestamp() + 86400).then_some(sec)
}

struct WinRt;
impl Drop for WinRt {
    fn drop(&mut self) {
        // SAFETY: constructed only on the thread that initialized this apartment.
        unsafe { RoUninitialize() }
    }
}

fn store_packages(
    out: &mut Inventory,
    usage: &history::Usage,
    ctl: &Control,
) -> ::windows::core::Result<()> {
    // SAFETY: initialize for this worker only. Release all objects before teardown.
    unsafe {
        RoInitialize(RO_INIT_MULTITHREADED)?;
    }
    let _apt = WinRt;
    let manager = PackageManager::new()?;
    let installs = history::store_events(ctl);
    let packages = manager.FindPackagesByUserSecurityId(&HSTRING::new())?;
    for package in packages.into_iter().take(16_384) {
        if ctl.stopped() {
            break;
        }
        if package.IsFramework().unwrap_or(false) || package.IsResourcePackage().unwrap_or(false) {
            continue;
        }
        let Ok(id) = package.Id() else {
            continue;
        };
        let family = id.FamilyName().unwrap_or_default().to_string_lossy();
        let name = package
            .DisplayName()
            .ok()
            .filter(|s| !s.is_empty())
            .or_else(|| id.Name().ok())
            .unwrap_or_default();
        let display_name = if name.len() == 36 && product_id(&format!("{{{}}}", name.display())) {
            id.Name().unwrap_or_else(|_| name.clone())
        } else {
            name
        };
        let location = package
            .InstalledPath()
            .ok()
            .map(|p| PathBuf::from(p.to_os_string()))
            .filter(|p| local(p));
        let version = id
            .Version()
            .map(|v| format!("{}.{}.{}.{}", v.Major, v.Minor, v.Build, v.Revision))
            .unwrap_or_default();
        let updated = package
            .InstalledDate()
            .ok()
            .and_then(|d| filetime(d.universal_time))
            .map(|unix| Evidence::instant(unix, "Package install or update"));
        if display_name.is_empty() {
            continue;
        }
        out.programs.push(Program {
            name: clean(&display_name.to_string_lossy()),
            version,
            publisher: clean(
                &package
                    .PublisherDisplayName()
                    .unwrap_or_default()
                    .to_string_lossy(),
            ),
            source: "MSIX",
            first_install: installs.get(&family.to_lowercase()).map(|&unix| {
                Evidence::instant(
                    unix,
                    "Earliest retained Store add for this user and package family",
                )
            }),
            updated,
            last_used: usage.lookup(location.as_deref(), None, Some(&family)),
            location,
            package: family.clone(),
            action: Action::Store(family),
            ..Program::default()
        });
        ctl.add(1, 0);
    }
    Ok(())
}

/// Treat installer locations as untrusted data. Do not probe network shares,
/// drive roots, relative components, streams or device namespace strings.
fn local(path: &Path) -> bool {
    let mut parts = path.components();
    if !matches!(parts.next(), Some(Component::Prefix(p)) if matches!(p.kind(), Prefix::Disk(_)))
        || !matches!(parts.next(), Some(Component::RootDir))
        || path.to_string_lossy().chars().any(unsafe_char)
    {
        return false;
    }
    let mut depth = 0;
    for part in parts {
        let Component::Normal(name) = part else {
            return false;
        };
        if name.to_string_lossy().contains(':') {
            return false;
        }
        depth += 1;
    }
    depth >= 2
}

pub(super) fn check_location(path: &Path) -> io::Result<()> {
    if !local(path) {
        return Err(invalid("An explicit local application folder is required"));
    }
    let raw = path.as_os_str().to_string_lossy();
    let root = HSTRING::from(&raw[..3]);
    // SAFETY: checked drive-letter prefix and NUL-terminated root.
    if unsafe { GetDriveTypeW(&root) } != 3 {
        return Err(invalid("Only fixed local drives can be measured"));
    }
    let mut current = PathBuf::new();
    for part in path.components() {
        current.push(part);
        if matches!(part, Component::Normal(_))
            && crate::files::is_link(&current.symlink_metadata()?)
        {
            return Err(invalid("Application path crosses a junction or link"));
        }
    }
    Ok(())
}

fn product_id(s: &str) -> bool {
    s.len() == 38
        && s.starts_with('{')
        && s.ends_with('}')
        && s.as_bytes()[1..37].iter().enumerate().all(|(i, b)| {
            if matches!(i, 8 | 13 | 18 | 23) {
                *b == b'-'
            } else {
                b.is_ascii_hexdigit()
            }
        })
}

fn open_uri(uri: &str) -> io::Result<Option<String>> {
    let uri = HSTRING::from(uri);
    // SAFETY: only fixed settings, numeric Steam or encoded Store URI schemes reach this call.
    // No shell arguments, working directory or elevation request are supplied.
    let result = unsafe { ShellExecuteW(None, w!("open"), &uri, None, None, SW_SHOWNORMAL) };
    if result.0 as usize <= 32 {
        return Err(io::Error::other(
            "Could not open Windows’ application manager",
        ));
    }
    Ok(None)
}

pub fn store(search: &str) -> io::Result<Option<String>> {
    if search.len() > 512 || search.chars().any(unsafe_char) {
        return Err(invalid("Invalid Store query"));
    }
    let encoded: String = search
        .bytes()
        .map(|b| {
            if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) {
                (b as char).to_string()
            } else {
                format!("%{b:02X}")
            }
        })
        .collect();
    open_uri(&format!("ms-windows-store://search/?query={encoded}"))
}

pub fn manage(program: &Program) -> io::Result<Option<String>> {
    match &program.action {
        Action::Steam(id) if *id != 0 => open_uri(&format!("steam://nav/games/details/{id}")),
        Action::Msi(code) if product_id(code) => {
            let mut sys = [0u16; 1024];
            // SAFETY: API has the exact writable slice length. Reject truncation.
            let n = unsafe { GetSystemDirectoryW(Some(&mut sys)) } as usize;
            if n == 0 || n >= sys.len() {
                return Err(io::Error::last_os_error());
            }
            let path = PathBuf::from(String::from_utf16_lossy(&sys[..n]));
            Command::new(path.join("msiexec.exe"))
                .args(["/x", code])
                .current_dir(path)
                .creation_flags(CREATE_NO_WINDOW.0)
                .spawn()?;
            Ok(None)
        }
        Action::Store(family)
            if !family.is_empty()
                && family
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b)) =>
        {
            open_uri(&format!("ms-settings:appsfeatures-app?{family}"))
        }
        _ => open_uri("ms-settings:appsfeatures"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn ignores_command_strings_and_nonlocal_paths() {
        assert!(product_id("{00000000-0000-0000-0000-000000000000}"));
        assert!(!product_id("{00000000-0000-0000-0000-000000000000} /q"));
        assert!(!local(Path::new(r"\\server\share\app")));
        assert!(!local(Path::new(r"C:\parent\..\outside")));
        assert!(!local(Path::new(r"C:\Windows")));
        assert!(local(Path::new(r"C:\Applications\Example")));
    }
}
