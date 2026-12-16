//! Read property lists as data. Do not load bundle code, enumerate a user's
//! whole home folder or interpret bundle dates as installation evidence.
use super::{Action, Control, Inventory, Program};
use crate::files::{clean, home, invalid, read_limited, regular, unsafe_char};
use objc2_foundation::{NSData, NSDictionary, NSPropertyListSerialization, NSString};
use std::{
    io,
    path::{Path, PathBuf},
};

fn metadata(path: &Path) -> Option<(String, String)> {
    let data = read_limited(regular(path).ok()?, 2 * 1024 * 1024).ok()?;
    objc2::rc::autoreleasepool(|_| {
        let bytes = NSData::with_bytes(&data);
        // SAFETY: immutable input lives through the call and the optional
        // format output is null. Validate both the container and each value.
        let value = unsafe {
            NSPropertyListSerialization::propertyListWithData_options_format_error(
                &bytes,
                objc2_foundation::NSPropertyListReadOptions::empty(),
                std::ptr::null_mut(),
            )
            .ok()?
        };
        let pairs = value.downcast_ref::<NSDictionary>()?;
        let get = |key: &str| {
            let raw = pairs.objectForKey(&NSString::from_str(key))?;
            let text = raw.downcast_ref::<NSString>()?.to_string();
            (!text.chars().any(unsafe_char) && text.len() <= 256).then_some(text)
        };
        let version = get("CFBundleShortVersionString")
            .or_else(|| get("CFBundleVersion"))
            .unwrap_or_default();
        Some((version, get("CFBundleIdentifier").unwrap_or_default()))
    })
}

pub(super) fn read(out: &mut Inventory, ctl: &Control) -> io::Result<()> {
    let mut dirs = vec![
        PathBuf::from("/Applications"),
        PathBuf::from("/System/Applications"),
    ];
    if let Some(home) = home() {
        dirs.push(home.join("Applications"));
    }
    let mut budget = 8192;
    for root in dirs {
        for dir in [root.clone(), root.join("Utilities")] {
            if dir.canonicalize().ok().as_ref() != Some(&dir) {
                continue;
            }
            let Ok(entries) = std::fs::read_dir(&dir) else {
                continue;
            };
            for entry in entries {
                ctl.check()?;
                if budget == 0 {
                    out.notes
                        .push("Application scan limit reached.".to_string());
                    return Ok(());
                }
                budget -= 1;
                let Ok(entry) = entry else { continue };
                let path = entry.path();
                if !path
                    .extension()
                    .is_some_and(|s| s.eq_ignore_ascii_case("app"))
                    || !entry.file_type().is_ok_and(|f| f.is_dir())
                    || path.to_str().is_none_or(|s| s.chars().any(unsafe_char))
                {
                    continue;
                }
                let name = clean(&path.file_stem().unwrap_or_default().to_string_lossy());
                let info = path.join("Contents/Info.plist");
                let (version, package) = if info.canonicalize().ok().as_ref() == Some(&info) {
                    metadata(&info).unwrap_or_default()
                } else {
                    Default::default()
                };
                out.programs.push(Program {
                    name,
                    version,
                    package,
                    source: "macOS bundle",
                    location: Some(path),
                    ..Default::default()
                });
            }
        }
    }
    out.notes.push("System and user Applications folders, including Utilities. Bundle version comes from Info.plist. Dates are omitted without reliable evidence.".into());
    Ok(())
}

fn open(args: &[&str]) -> io::Result<Option<String>> {
    let status = std::process::Command::new("/usr/bin/open")
        .args(args)
        .status()?;
    if !status.success() {
        return Err(io::Error::other(
            "macOS could not open the requested destination",
        ));
    }
    Ok(None)
}

pub fn manage(app: &Program) -> io::Result<Option<String>> {
    if let Action::Steam(id) = app.action
        && id != 0
    {
        return open(&[&format!("steam://nav/games/details/{id}")]);
    }
    let folder = app.checked_folder()?;
    let path = folder
        .to_str()
        .filter(|s| !s.chars().any(unsafe_char))
        .ok_or_else(|| invalid("Invalid bundle path"))?;
    if !path.to_ascii_lowercase().ends_with(".app") {
        return Err(invalid("Choose an installed application bundle"));
    }
    open(&["-R", path])
}

pub fn store(query: &str) -> io::Result<Option<String>> {
    if query.len() > 128 || query.chars().any(unsafe_char) {
        return Err(invalid("Use a short App Store search"));
    }
    if query.is_empty() {
        return open(&["macappstore://apps.apple.com/"]);
    }
    let encoded = query
        .as_bytes()
        .iter()
        .map(|b| format!("%{b:02X}"))
        .collect::<String>();
    open(&[&format!(
        "macappstore://apps.apple.com/search?term={encoded}"
    )])
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn version_from_inert_bundle_data() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("Info.plist");
        std::fs::write(&p,b"<plist version=\"1.0\"><dict><key>CFBundleVersion</key><string>3.2</string></dict></plist>").unwrap();
        assert_eq!(metadata(&p).unwrap().0, "3.2");
        std::fs::write(&p, b"broken").unwrap();
        assert!(metadata(&p).is_none());
    }
}
