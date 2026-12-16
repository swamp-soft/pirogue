//! Keep application activity local. Only a timestamp and its evidence type
//! go into the report. Never retain event XML, arguments or unrelated paths.
use super::{Control, Evidence, local};
use ::windows::{
    Win32::{
        Foundation::{CloseHandle, HANDLE},
        System::{Diagnostics::ToolHelp::*, EventLog::*, Threading::*},
    },
    core::{PWSTR, w},
};
use quick_xml::{Reader, events::Event};
use std::collections::BTreeMap;
use std::path::Path;

#[derive(Default)]
pub(super) struct Usage {
    launches: BTreeMap<String, i64>,
    running: BTreeMap<String, i64>,
}

fn key(s: &str) -> String {
    s.trim_end_matches(['\\', '/'])
        .replace('/', "\\")
        .to_lowercase()
}

impl Usage {
    pub(super) fn launched(&mut self, mut app: String, when: i64) {
        // Only resolve fixed, known local folder tokens, never an arbitrary
        // Shell namespace entry embedded in an activity record.
        for (token, var) in [
            ("{6D809377-6AF0-444B-8957-A3773F02200E}", "ProgramW6432"),
            (
                "{7C5A40EF-A0FB-4BFC-874A-C0F2E0B9FA8E}",
                "ProgramFiles(x86)",
            ),
            ("{905E63B6-C1BF-494E-B29C-65B732D3D21A}", "ProgramFiles"),
            ("{F1B32785-6FBA-4FCF-9D55-7B8E7F157091}", "LOCALAPPDATA"),
        ] {
            if app
                .get(..token.len())
                .is_some_and(|p| p.eq_ignore_ascii_case(token))
                && let Ok(base) = std::env::var(var)
            {
                app.replace_range(..token.len(), &base);
                break;
            }
        }
        let app = key(&app);
        if (app.ends_with(".exe") && local(Path::new(&app))) || app.contains('!') {
            self.launches
                .entry(app)
                .and_modify(|v| *v = (*v).max(when))
                .or_insert(when);
        }
    }

    pub(super) fn collect(ctl: &Control) -> Self {
        let mut result = Self::default();
        // SAFETY: The snapshot is read-only. Every acquired handle is closed
        // on this thread. PROCESSENTRY32W.dwSize is set before enumeration.
        unsafe {
            let Ok(snap) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else {
                return result;
            };
            let mut row = PROCESSENTRY32W {
                dwSize: size_of::<PROCESSENTRY32W>() as u32,
                ..Default::default()
            };
            let mut status = Process32FirstW(snap, &mut row);
            let mut path = vec![0u16; 32_768];
            let now = time::OffsetDateTime::now_utc().unix_timestamp();
            while !ctl.stopped() && status.is_ok() {
                if let Ok(process) =
                    OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, row.th32ProcessID)
                {
                    if let Some(image) = image_name(process, &mut path) {
                        result.running.insert(key(&image), now);
                    }
                    let _ = CloseHandle(process);
                }
                status = Process32NextW(snap, &mut row);
            }
            let _ = CloseHandle(snap);
        }
        result
    }

    pub(super) fn lookup(
        &self,
        dir: Option<&Path>,
        icon: Option<&Path>,
        family: Option<&str>,
    ) -> Option<Evidence> {
        let dir = dir.map(|p| format!("{}\\", key(&p.to_string_lossy())));
        let icon = icon.map(|p| key(&p.to_string_lossy()));
        let family = family.map(|s| format!("{}!", key(s)));
        for (map, source) in [
            (&self.running, "Executable running at scan"),
            (&self.launches, "Explorer launch record"),
        ] {
            let mut when = icon.as_ref().and_then(|s| map.get(s)).copied();
            for prefix in [&dir, &family].into_iter().flatten() {
                let last = map
                    .range(prefix.clone()..)
                    .take_while(|(name, _)| name.starts_with(prefix))
                    .filter(|(name, _)| {
                        !matches!(
                            name.rsplit('\\').next(),
                            Some("uninstall.exe" | "update.exe" | "setup.exe")
                        )
                    })
                    .map(|(_, t)| *t)
                    .max();
                when = when.max(last);
            }
            if let Some(unix) = when {
                return Some(Evidence::instant(unix, source));
            }
        }
        None
    }
}

fn image_name(process: HANDLE, path: &mut [u16]) -> Option<String> {
    let mut len = path.len() as u32;
    // SAFETY: caller owns the live process handle and the writable UTF-16
    // buffer. Verify the returned unit count before decoding.
    unsafe {
        QueryFullProcessImageNameW(
            process,
            PROCESS_NAME_WIN32,
            PWSTR(path.as_mut_ptr()),
            &mut len,
        )
        .ok()?;
    }
    String::from_utf16(path.get(..len as usize)?).ok()
}

pub(super) type Installs = BTreeMap<(String, String), i64>;

struct Log(EVT_HANDLE);
impl Drop for Log {
    fn drop(&mut self) {
        // SAFETY: owned, successful query or event result closed once.
        unsafe {
            let _ = EvtClose(self.0);
        }
    }
}

/// Use the caller's SID for the event filter only. The report never includes it.
fn current_user() -> Option<String> {
    use ::windows::Win32::{
        Foundation::{HLOCAL, LocalFree},
        Security::{
            Authorization::ConvertSidToStringSidW, GetTokenInformation, SECURITY_MAX_SID_SIZE,
            TOKEN_QUERY, TOKEN_USER, TokenUser,
        },
    };
    #[repr(C)]
    struct User {
        info: TOKEN_USER,
        sid: [u8; SECURITY_MAX_SID_SIZE as usize],
    }
    let mut buf = User {
        info: TOKEN_USER::default(),
        sid: [0; SECURITY_MAX_SID_SIZE as usize],
    };
    let mut token = HANDLE::default();
    let mut needed = 0u32;
    let mut sid = PWSTR::null();
    // SAFETY: own the query-only token until GetTokenInformation returns.
    // The aligned output has space for TOKEN_USER and the maximum inline
    // SID. Its pointer remains valid until conversion finishes. The OS owns
    // the terminated result until we copy it and release it with LocalFree.
    unsafe {
        OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token).ok()?;
        let valid = GetTokenInformation(
            token,
            TokenUser,
            Some((&raw mut buf).cast()),
            size_of::<User>() as u32,
            &mut needed,
        );
        let _ = CloseHandle(token);
        valid.ok()?;
        if needed as usize > size_of::<User>() || (needed as usize) < size_of::<TOKEN_USER>() {
            return None;
        }
        ConvertSidToStringSidW(buf.info.User.Sid, &mut sid).ok()?;
        if sid.is_null() {
            return None;
        }
        let text = sid.to_string().ok();
        let _ = LocalFree(Some(HLOCAL(sid.0.cast())));
        text.filter(|x| {
            x.starts_with("S-") && x[2..].bytes().all(|b| b.is_ascii_digit() || b == b'-')
        })
    }
}

fn visit_events(
    channel: ::windows::core::PCWSTR,
    query: &str,
    ctl: &Control,
    mut visit: impl FnMut(&str),
) {
    if ctl.stopped() {
        return;
    }
    let query = ::windows::core::HSTRING::from(query);
    // SAFETY: channel and query are terminated and live across EvtQuery.
    // EvtNext receives a slice with its precise capacity. Wrap and drop all
    // returned event handles even if cancellation arrives in the middle of a
    // batch. EvtRender writes into the bounded UTF-16 buffer only.
    unsafe {
        let Ok(session) = EvtQuery(
            None,
            channel,
            &query,
            EvtQueryChannelPath.0 | EvtQueryReverseDirection.0,
        ) else {
            return;
        };
        let session = Log(session);
        let mut data = vec![0u16; 32_768];
        const BATCH: usize = 16;
        let mut remaining = 2048;
        while remaining != 0 && !ctl.stopped() {
            let mut handles = [0isize; BATCH];
            let mut count = 0;
            let cap = remaining.min(BATCH);
            if EvtNext(session.0, &mut handles[..cap], 300, 0, &mut count).is_err()
                || count == 0
                || count as usize > cap
            {
                break;
            }
            remaining -= count as usize;
            for &raw in &handles[..count as usize] {
                let entry = Log(EVT_HANDLE(raw));
                if ctl.stopped() {
                    continue;
                }
                let (mut used, mut props) = (0, 0);
                if EvtRender(
                    None,
                    entry.0,
                    EvtRenderEventXml.0,
                    (data.len() * 2) as u32,
                    Some(data.as_mut_ptr().cast()),
                    &mut used,
                    &mut props,
                )
                .is_err()
                    || !used.is_multiple_of(2)
                {
                    continue;
                }
                if let Some(units) = data.get(..used as usize / 2)
                    && let Ok(xml) = String::from_utf16(units)
                {
                    visit(xml.trim_end_matches('\0'));
                }
            }
        }
    }
}

pub(super) fn installer_events(ctl: &Control) -> Installs {
    let mut times = Installs::new();
    visit_events(
        w!("Application"),
        "*[System[Provider[@Name='MsiInstaller'] and (EventID=1033)]]",
        ctl,
        |xml| {
            if let Some((name, maker, date)) = event(xml) {
                times
                    .entry((name, maker))
                    .and_modify(|v| *v = (*v).min(date))
                    .or_insert(date);
            }
        },
    );
    times
}

/// Event 400 is successful completion. Operation 1 is Add. Staging,
/// registration, provisioning and removal are not install evidence.
pub(super) fn store_events(ctl: &Control) -> BTreeMap<String, i64> {
    let mut times = BTreeMap::<String, i64>::new();
    if let Some(sid) = current_user() {
        let query = format!(
            "*[System[EventID=400 and Security[@UserID='{sid}']] and EventData[Data[@Name='DeploymentOperation']='1']]"
        );
        visit_events(
            w!("Microsoft-Windows-AppXDeploymentServer/Operational"),
            &query,
            ctl,
            |xml| {
                if let Some((family, date)) = store_event(xml) {
                    times
                        .entry(family)
                        .and_modify(|v| *v = (*v).min(date))
                        .or_insert(date);
                }
            },
        );
    }
    times
}

fn family(full: &str) -> Option<String> {
    use ::windows::Win32::{
        Foundation::ERROR_SUCCESS, Storage::Packaging::Appx::PackageFamilyNameFromFullName,
    };
    if full.is_empty() || full.len() > 512 || full.contains('\0') {
        return None;
    }
    let input = ::windows::core::HSTRING::from(full);
    let mut buf = [0u16; 128];
    let mut len = buf.len() as u32;
    // SAFETY: PackageFamilyNameFromFullName reads a live NUL-terminated
    // input, receives the exact output capacity, and counts the terminator.
    if unsafe { PackageFamilyNameFromFullName(&input, &mut len, Some(PWSTR(buf.as_mut_ptr()))) }
        != ERROR_SUCCESS
    {
        return None;
    }
    let units = buf.get(..len as usize)?.strip_suffix(&[0])?;
    String::from_utf16(units)
        .ok()
        .filter(|s| !s.is_empty())
        .map(|s| s.to_lowercase())
}

fn store_event(xml: &str) -> Option<(String, i64)> {
    let mut op = None;
    let mut package = None;
    let date = fields(xml, |name, value| match name {
        b"DeploymentOperation" => op = Some(value == "1"),
        b"PackageFullName" => package = family(value),
        _ => {}
    })?;
    if !op? {
        return None;
    }
    Some((package?, date))
}

fn event(xml: &str) -> Option<(String, String, i64)> {
    let mut data = Vec::with_capacity(5);
    let date = fields(xml, |_, value| {
        if data.len() < 5 {
            data.push(value.to_lowercase());
        }
    })?;
    if data.len() < 5 || data[3] != "0" || data[0].is_empty() || data[4].is_empty() {
        return None;
    }
    let publisher = data.pop()?;
    Some((data.swap_remove(0), publisher, date))
}

/// Preserve positional empty fields in MSI records. Reading only by
/// non-empty nodes can mistake a language value for a success status.
fn fields(xml: &str, mut field: impl FnMut(&[u8], &str)) -> Option<i64> {
    let mut reader = Reader::from_str(xml);
    let mut date = None;
    let mut inside = false;
    loop {
        let e = reader.read_event().ok()?;
        let empty = matches!(e, Event::Empty(_));
        match e {
            Event::Empty(e) | Event::Start(e) if e.local_name().as_ref() == "TimeCreated" => {
                let t = e.try_get_attribute("SystemTime").ok()??;
                date = Some(
                    time::OffsetDateTime::parse(
                        &t.value,
                        &time::format_description::well_known::Rfc3339,
                    )
                    .ok()?
                    .unix_timestamp(),
                );
            }
            Event::Start(e) if e.local_name().as_ref() == "EventData" => inside = true,
            Event::End(e) if e.local_name().as_ref() == "EventData" => inside = false,
            Event::Start(e) | Event::Empty(e) if inside && e.local_name().as_ref() == "Data" => {
                let name = e.try_get_attribute("Name").ok()?;
                let key = name.as_ref().map_or(&[][..], |a| a.value.as_bytes());
                if empty {
                    field(key, "");
                } else {
                    let text = reader.read_text(e.name()).ok()?;
                    field(key, quick_xml::escape::unescape(&text).ok()?.trim());
                }
            }
            Event::DocType(_) => return None,
            Event::Eof => break,
            _ => {}
        }
    }
    date.filter(|&t| t > 0 && t <= time::OffsetDateTime::now_utc().unix_timestamp() + 86400)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn successful_installer_only() {
        let sample = r#"<Event><TimeCreated SystemTime="2024-05-23T11:02:07.001Z"/><EventData><Data>Kit</Data><Data>1</Data><Data>0</Data><Data>0</Data><Data>X</Data></EventData></Event>"#;
        assert_eq!(event(sample).unwrap().0, "kit");
        assert!(event(&sample.replace(">0<", ">42<")).is_none());
    }

    #[test]
    fn store_adds_only_match_the_valid_package_family() {
        let xml = r#"<Event><System><TimeCreated SystemTime="2025-11-02T14:00:00.005Z"/></System>
            <EventData><Data Name="DeploymentOperation">1</Data>
            <Data Name="PackageFullName">Example.Test_2.3.4.5_x64__8wekyb3d8bbwe</Data>
            <Data Name="PackageDisplayName">Unrelated</Data></EventData></Event>"#;
        assert_eq!(store_event(xml).unwrap().0, "example.test_8wekyb3d8bbwe");
        for op in [2, 4, 5, 6, 27, 29] {
            assert!(store_event(&xml.replace(">1<", &format!(">{op}<"))).is_none());
        }
        assert!(store_event(&xml.replace("PackageFullName", "Path")).is_none());
        assert!(store_event(&xml.replace("_x64__", "")).is_none());
        assert!(store_event(&xml.replace("2025-", "2225-")).is_none());
    }

    #[test]
    fn preserves_missing_msi_fields_and_unescapes_publisher() {
        let xml = r#"<Event><TimeCreated SystemTime="2024-05-23T11:02:07Z"/>
            <EventData><Data>Kit</Data><Data/><Data>42</Data><Data>0</Data><Data>A &amp; B</Data></EventData></Event>"#;
        assert_eq!(event(xml).unwrap().1, "a & b");
        assert!(event(&xml.replace(">0<", ">1<")).is_none());
    }

    #[test]
    fn lookups_use_directory_boundaries() {
        let mut data = Usage::default();
        data.launched(r"C:\Tools\ExamplePlus\app.exe".into(), 123);
        let root = std::path::PathBuf::from(r"C:\Tools\Example");
        assert!(data.lookup(Some(&root), None, None).is_none());
        data.launched(r"C:\Tools\Example\App.exe".into(), 222);
        assert_eq!(data.lookup(Some(&root), None, None).unwrap().unix, 222);
    }
}
