//! Selected fields from Add/Remove Programs and the current user's recorded
//! Explorer application launches. No UninstallString is ever read or run.
use super::{
    Action, Control, Evidence, Inventory, Program, filetime,
    history::{Installs, Usage},
    local, product_id,
};
use crate::files::clean;
use ::windows::{
    Win32::{
        Foundation::{ERROR_NO_MORE_ITEMS, ERROR_SUCCESS},
        System::Registry::*,
    },
    core::{HSTRING, PCWSTR, PWSTR},
};
use std::io;
use std::path::PathBuf;

const UNINSTALL: &str = r"Software\Microsoft\Windows\CurrentVersion\Uninstall";
const LAUNCH: &str = r"Software\Microsoft\Windows\CurrentVersion\Explorer\UserAssist\{CEBFF5CD-ACE2-4F4F-9178-9926F41749EA}\Count";

struct Key(HKEY);
impl Drop for Key {
    fn drop(&mut self) {
        // SAFETY: only successfully opened keys are wrapped in Key.
        unsafe {
            let _ = RegCloseKey(self.0);
        }
    }
}
impl Key {
    fn open(parent: HKEY, path: &str, view: REG_SAM_FLAGS) -> Option<Self> {
        let mut result = HKEY::default();
        let path = HSTRING::from(path);
        // SAFETY: parent is predefined or borrowed from a live open key,
        // path is terminated, and result is valid writable storage.
        let code = unsafe { RegOpenKeyExW(parent, &path, None, KEY_READ | view, &mut result) };
        (code == ERROR_SUCCESS).then(|| Self(result))
    }

    fn text(&self, field: &str) -> Option<String> {
        let name = HSTRING::from(field);
        let mut buf = [0u16; 4096];
        let mut bytes = size_of_val(&buf) as u32;
        // SAFETY: the u16 array has exactly bytes writable bytes. Do not
        // evaluate expandable strings or accept arbitrary registry types.
        let code = unsafe {
            RegGetValueW(
                self.0,
                PCWSTR::null(),
                &name,
                RRF_RT_REG_SZ | RRF_RT_REG_EXPAND_SZ | RRF_NOEXPAND,
                None,
                Some(buf.as_mut_ptr().cast()),
                Some(&mut bytes),
            )
        };
        if code != ERROR_SUCCESS || !bytes.is_multiple_of(2) {
            return None;
        }
        let units = buf.get(..bytes as usize / 2)?;
        let s = String::from_utf16(units).ok()?;
        let s = s.trim_end_matches('\0').trim();
        (!s.is_empty() && !s.contains('\0')).then(|| s.to_owned())
    }

    fn dword(&self, field: &str) -> Option<u32> {
        let name = HSTRING::from(field);
        let mut value = 0u32;
        let mut bytes = 4;
        // SAFETY: the key is live and a four-byte output matches REG_DWORD.
        let code = unsafe {
            RegGetValueW(
                self.0,
                PCWSTR::null(),
                &name,
                RRF_RT_REG_DWORD,
                None,
                Some((&raw mut value).cast()),
                Some(&mut bytes),
            )
        };
        (code == ERROR_SUCCESS && bytes == 4).then_some(value)
    }
}

pub(super) fn steam_path() -> Option<PathBuf> {
    let root = Key::open(HKEY_CURRENT_USER, r"Software\Valve\Steam", REG_SAM_FLAGS(0))?;
    Some(PathBuf::from(root.text("SteamPath")?.replace('/', "\\")))
}

fn date(value: &str) -> Option<Evidence> {
    if value.len() != 8 || !value.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let unix =
        crate::apps::at_midnight(&format!("{}-{}-{}", &value[..4], &value[4..6], &value[6..]))?;
    (unix > 0 && unix < time::OffsetDateTime::now_utc().unix_timestamp() + 86400).then_some(
        Evidence::calendar(unix, "Installer date, possibly a repair or update"),
    )
}

fn record(
    key: &Key,
    id: &str,
    scope: &'static str,
    usage: &Usage,
    installs: &Installs,
) -> Option<Program> {
    let name = clean(&key.text("DisplayName")?);
    if key.dword("SystemComponent") == Some(1) || key.text("ParentKeyName").is_some() {
        return None;
    }
    let location = key
        .text("InstallLocation")
        .map(|p| PathBuf::from(p.trim_matches('"')))
        .filter(|p| local(p));
    let icon = key
        .text("DisplayIcon")
        .map(|v| {
            let raw = v
                .rsplit_once(',')
                .filter(|(_, i)| i.trim().parse::<i32>().is_ok())
                .map_or(v.as_str(), |(s, _)| s);
            PathBuf::from(raw.trim_matches('"'))
        })
        .filter(|p| local(p));
    let publisher = clean(&key.text("Publisher").unwrap_or_default());
    let steam = crate::apps::steam::registration(id);
    let is_msi = key.dword("WindowsInstaller") == Some(1) && product_id(id);
    let first_install = is_msi
        .then(|| {
            installs
                .get(&(name.to_lowercase(), publisher.to_lowercase()))
                .copied()
        })
        .flatten()
        .map(|unix| {
            Evidence::instant(
                unix,
                "Earliest retained successful MSI event matching name and publisher",
            )
        });
    let updated = key.text("InstallDate").and_then(|d| date(&d));
    let last_used = usage.lookup(location.as_deref(), icon.as_deref(), None);
    let action = if is_msi {
        Action::Msi(id.to_owned())
    } else {
        Action::System
    };
    Some(Program {
        name,
        version: clean(&key.text("DisplayVersion").unwrap_or_default()),
        publisher,
        source: if steam.is_some() {
            crate::apps::steam::RECORD
        } else {
            scope
        },
        package: steam.map_or_else(String::new, |n| format!("steam:{n}")),
        reported: key
            .dword("EstimatedSize")
            .filter(|&x| x > 0 && x != u32::MAX)
            .map(|n| u64::from(n) * 1024),
        first_install,
        updated,
        last_used,
        location,
        action,
        ..Program::default()
    })
}

pub(super) fn packages(
    out: &mut Inventory,
    ctl: &Control,
    usage: &Usage,
    installs: &Installs,
) -> io::Result<usize> {
    for (parent, scope, view) in [
        (HKEY_LOCAL_MACHINE, "Machine", KEY_WOW64_64KEY),
        (HKEY_LOCAL_MACHINE, "Machine · 32", KEY_WOW64_32KEY),
        (HKEY_CURRENT_USER, "User", REG_SAM_FLAGS(0)),
    ] {
        let Some(root) = Key::open(parent, UNINSTALL, view) else {
            continue;
        };
        for i in 0..16_384 {
            ctl.check()?;
            let mut name = [0u16; 512];
            let mut n = name.len() as u32;
            // SAFETY: bounded key-name output, all optional outputs are null.
            let result = unsafe {
                RegEnumKeyExW(
                    root.0,
                    i,
                    Some(PWSTR(name.as_mut_ptr())),
                    &mut n,
                    None,
                    None,
                    None,
                    None,
                )
            };
            if result == ERROR_NO_MORE_ITEMS {
                break;
            }
            if result != ERROR_SUCCESS || n as usize >= name.len() {
                continue;
            }
            let id = String::from_utf16_lossy(&name[..n as usize]);
            if let Some(sub) = Key::open(root.0, &id, view)
                && let Some(program) = record(&sub, &id, scope, usage, installs)
            {
                out.programs.push(program);
                ctl.add(1, 0);
            }
        }
    }
    Ok(out.programs.len())
}

fn decoded(name: &[u16]) -> Option<String> {
    let mut s = String::from_utf16(name).ok()?.into_bytes();
    for c in &mut s {
        *c = match *c {
            b'A'..=b'M' | b'a'..=b'm' => *c + 13,
            b'N'..=b'Z' | b'n'..=b'z' => *c - 13,
            c => c,
        };
    }
    String::from_utf8(s).ok()
}

pub(super) fn launches(usage: &mut Usage) {
    let Some(key) = Key::open(HKEY_CURRENT_USER, LAUNCH, REG_SAM_FLAGS(0)) else {
        return;
    };
    let mut buf = vec![0u16; 4096];
    for index in 0..16_384 {
        let mut data = [0u8; 72];
        let mut count = buf.len() as u32;
        let mut size = data.len() as u32;
        let mut kind = 0;
        // SAFETY: count is in UTF-16 code units, size is in bytes, both
        // writable arrays are in scope. Reject truncated and unknown layouts.
        let code = unsafe {
            RegEnumValueW(
                key.0,
                index,
                Some(PWSTR(buf.as_mut_ptr())),
                &mut count,
                None,
                Some(&mut kind),
                Some(data.as_mut_ptr()),
                Some(&mut size),
            )
        };
        if code == ERROR_NO_MORE_ITEMS {
            break;
        }
        if code != ERROR_SUCCESS
            || size != 72
            || kind != REG_BINARY.0
            || count as usize >= buf.len()
        {
            continue;
        }
        let Some(when) = filetime(i64::from_le_bytes(data[60..68].try_into().unwrap())) else {
            continue;
        };
        if let Some(app) = decoded(&buf[..count as usize]) {
            usage.launched(app, when);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn no_launch_or_installer_dates_from_invalid_fields() {
        assert!(date("20230229").is_none());
        assert!(date("20221201").is_some());
        assert!(filetime(0).is_none());
        assert_eq!(
            decoded(&"Grfg.rkr".encode_utf16().collect::<Vec<_>>()).unwrap(),
            "Test.exe"
        );
    }
}
