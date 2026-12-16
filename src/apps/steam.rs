//! Local Steam library metadata. A Windows uninstall registration can
//! survive a moved or disconnected library. Only a matching manifest and
//! directory provide evidence of an accessible installation.
use super::{Action, Control, Evidence, Inventory, Program};
use crate::files::{clean, is_link, read_limited, regular, unsafe_char};
use std::collections::{HashMap, HashSet};
use std::path::{Component, Path, PathBuf};

const LIMIT: usize = 2 << 20;
const MAX_LIBRARIES: usize = 32;
const MAX_MANIFESTS: usize = 8192;
const TOTAL_BYTES: usize = 64 << 20;
pub(super) const RECORD: &str = "Steam entry";

#[cfg(any(windows, test))]
pub(super) fn registration(id: &str) -> Option<u32> {
    decimal(id.strip_prefix("Steam App ")?)
}

fn decimal(s: &str) -> Option<u32> {
    let value = s.parse::<u32>().ok()?;
    (value != 0 && value.to_string() == s).then_some(value)
}

fn get_text(path: &Path, budget: &mut usize) -> Option<String> {
    let file = regular(path).ok()?;
    let limit = LIMIT.min(*budget);
    if file.metadata().ok()?.len() > limit as u64 {
        return None;
    }
    let bytes = read_limited(file, limit).ok()?;
    *budget = budget.saturating_sub(bytes.len());
    String::from_utf8(bytes).ok()
}

/// Restricted KeyValues reader for quoted library files. Ignore nested
/// settings, credentials and owner IDs. Do not support includes, conditionals
/// or expansion. No recursion, bounded nesting, no interpretation of paths.
struct Kv<'a>(&'a str);

impl Kv<'_> {
    fn skip(&mut self) {
        self.0 = self.0.trim_start_matches(char::is_whitespace);
    }
    fn token(&mut self, prefix: char) -> bool {
        self.skip();
        if let Some(rest) = self.0.strip_prefix(prefix) {
            self.0 = rest;
            true
        } else {
            false
        }
    }
    fn string(&mut self) -> Option<String> {
        if !self.token('"') {
            return None;
        }
        let mut s = String::new();
        let mut escaped = false;
        for (i, c) in self.0.char_indices() {
            if i > 4096 || c.is_control() {
                return None;
            }
            if escaped {
                if !matches!(c, '\\' | '"') {
                    return None;
                }
                escaped = false;
                s.push(c);
            } else if c == '\\' {
                escaped = true;
            } else if c == '"' {
                self.0 = &self.0[i + 1..];
                return Some(s);
            } else {
                s.push(c);
            }
        }
        None
    }
    fn visit(text: &str, root: &str, mut pair: impl FnMut(usize, &str, String)) -> Option<()> {
        let mut tokens = Kv(text.trim_start_matches('\u{feff}'));
        if !tokens.string()?.eq_ignore_ascii_case(root) || !tokens.token('{') {
            return None;
        }
        let mut depth = 1usize;
        while depth > 0 {
            if tokens.token('}') {
                depth -= 1;
                continue;
            }
            let key = tokens.string()?;
            if tokens.token('{') {
                depth += 1;
                if depth > 16 {
                    return None;
                }
            } else {
                pair(depth, &key, tokens.string()?);
            }
        }
        tokens.0.trim().is_empty().then_some(())
    }
}

fn origins() -> Vec<PathBuf> {
    #[cfg(windows)]
    {
        super::windows::steam_path().into_iter().collect()
    }
    #[cfg(target_os = "macos")]
    {
        crate::files::home()
            .map(|h| h.join("Library/Application Support/Steam"))
            .into_iter()
            .collect()
    }
    #[cfg(target_os = "linux")]
    {
        let Some(h) = crate::files::home() else {
            return Vec::new();
        };
        vec![
            h.join(".local/share/Steam"),
            h.join(".var/app/com.valvesoftware.Steam/data/Steam"),
        ]
    }
}

/// Do not follow junctions, mapped shares or symlinked directories discovered
/// via application data. On Linux only inspect the standard home libraries.
fn local_dir(path: &Path) -> bool {
    if !path.is_absolute() || path.to_string_lossy().chars().any(unsafe_char) {
        return false;
    }
    #[cfg(windows)]
    if super::windows::check_location(path).is_err() {
        return false;
    }
    #[cfg(unix)]
    if path.canonicalize().as_deref().ok() != Some(path) {
        return false;
    }
    path.symlink_metadata()
        .is_ok_and(|m| m.is_dir() && !is_link(&m))
}

fn libraries(roots: Vec<PathBuf>, budget: &mut usize) -> Vec<PathBuf> {
    let mut places = Vec::new();
    for base in roots {
        let apps = base.join("steamapps");
        if !local_dir(&apps) {
            continue;
        }
        places.push(apps.clone());
        #[cfg(windows)]
        if let Some(text) = get_text(&apps.join("libraryfolders.vdf"), budget) {
            let mut more = Vec::new();
            let ok = Kv::visit(&text, "libraryfolders", |depth, key, value| {
                if depth == 2 && key == "path" && more.len() < MAX_LIBRARIES {
                    more.push(PathBuf::from(value).join("steamapps"));
                }
            });
            if ok.is_some() {
                places.extend(more.into_iter().filter(|path| local_dir(path)));
            }
        }
    }
    #[cfg(unix)]
    let _ = budget;
    places.sort();
    places.dedup();
    places.truncate(MAX_LIBRARIES);
    places
}

struct Installed {
    id: u32,
    name: String,
    location: PathBuf,
    version: Option<String>,
    reported: Option<u64>,
    last: Option<Evidence>,
    updated: Option<Evidence>,
}

fn manifest(base: &Path, id: u32, text: &str, now: i64) -> Option<Installed> {
    let mut fields = HashMap::new();
    let mut duplicate = false;
    Kv::visit(text, "AppState", |depth, key, value| {
        if depth == 1
            && matches!(
                key,
                "appid"
                    | "name"
                    | "installdir"
                    | "StateFlags"
                    | "buildid"
                    | "SizeOnDisk"
                    | "LastPlayed"
                    | "LastUpdated"
            )
        {
            duplicate |= fields.insert(key.to_owned(), value).is_some();
        }
    })?;
    if duplicate
        || decimal(fields.get("appid")?)? != id
        || fields.get("StateFlags")?.parse::<u32>().ok()? & 4 == 0
    {
        return None;
    }
    let dir = fields.get("installdir")?;
    let name = clean(fields.get("name")?.trim());
    if name.is_empty()
        || dir.contains(['\\', '/', ':'])
        || dir.ends_with([' ', '.'])
        || dir.chars().any(unsafe_char)
        || !matches!(
            Path::new(dir).components().next(),
            Some(Component::Normal(_))
        )
    {
        return None;
    }
    let when = |key: &str, source| {
        let unix = fields.get(key)?.parse::<i64>().ok()?;
        (1..=now)
            .contains(&unix)
            .then_some(Evidence::instant(unix, source))
    };
    Some(Installed {
        id,
        name,
        location: base.join("common").join(dir),
        version: fields
            .get("buildid")
            .and_then(|v| decimal(v))
            .map(|n| format!("Build {n}")),
        reported: fields
            .get("SizeOnDisk")
            .and_then(|v| v.parse::<u64>().ok())
            .filter(|&n| n > 0 && n < (1 << 60)),
        last: when(
            "LastPlayed",
            "Steam LastPlayed for this library, possibly another user",
        ),
        updated: when("LastUpdated", "Steam LastUpdated for this library"),
    })
}

fn merge(item: &mut Program, game: Installed) {
    item.name = game.name;
    item.source = "Steam";
    item.action = Action::Steam(game.id);
    item.package = format!("steam:{}", game.id);
    item.location = Some(game.location);
    if let Some(version) = game.version {
        item.version = version;
    }
    item.reported = game.reported.or(item.reported);
    item.updated = game.updated.or(item.updated.take());
    if game.last.as_ref().map(|e| e.unix) > item.last_used.as_ref().map(|e| e.unix) {
        item.last_used = game.last;
    }
}

pub(super) fn read(out: &mut Inventory, ctl: &Control) -> std::io::Result<()> {
    let mut bytes = TOTAL_BYTES;
    let mut remaining = MAX_MANIFESTS;
    let mut registered = HashMap::new();
    for (index, program) in out.programs.iter().enumerate() {
        if program.source == RECORD {
            registered.insert(program.package.clone(), index);
        }
    }
    let mut seen = HashSet::new();
    let now = time::OffsetDateTime::now_utc().unix_timestamp();
    for base in libraries(origins(), &mut bytes) {
        let Ok(entries) = base.read_dir() else {
            continue;
        };
        for file in entries.flatten().take(32_768) {
            ctl.check()?;
            if remaining == 0 || bytes == 0 {
                break;
            }
            let file_name = file.file_name();
            let Some(id) = file_name
                .to_str()
                .and_then(|s| s.strip_prefix("appmanifest_"))
                .and_then(|s| s.strip_suffix(".acf"))
                .and_then(decimal)
            else {
                continue;
            };
            remaining -= 1;
            if seen.contains(&id) {
                continue;
            }
            let Some(data) = get_text(&file.path(), &mut bytes) else {
                continue;
            };
            let Some(game) = manifest(&base, id, &data, now) else {
                continue;
            };
            if !local_dir(&game.location) {
                continue;
            }
            seen.insert(id);
            if let Some(&index) = registered.get(&format!("steam:{id}")) {
                merge(&mut out.programs[index], game);
            } else {
                let mut item = Program::default();
                merge(&mut item, game);
                out.programs.push(item);
                ctl.add(1, 0);
            }
        }
    }
    if !registered.is_empty() || !seen.is_empty() {
        out.notes.push(format!("Steam confirmed {} local installs. LastPlayed can include another user of this library.", seen.len()));
        if !registered.is_empty() {
            out.notes.push("Steam entry marks a Windows registration without a matched local manifest and install folder. A library drive may be disconnected.".into());
        }
    }
    if remaining == 0 || bytes == 0 {
        out.notes
            .push("Steam manifest inspection reached the local limit.".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r#""AppState" {
        "appid" "321"
        "name" "Sample"
        "installdir" "Example"
        "StateFlags" "4"
        "LastPlayed" "1234"
        "LastUpdated" "123"
        "SizeOnDisk" "2097152"
        "UserConfig" { "installdir" "poison" }
    }"#;

    #[test]
    fn merges_only_confirmed_installs_without_faking_history() {
        let base = Path::new("steamapps");
        assert_eq!(registration("Steam App 321"), Some(321));
        assert_eq!(registration("Steam App +321"), None);
        assert_eq!(registration("Steam App 321 extra"), None);
        let game = manifest(base, 321, SAMPLE, 2000).unwrap();
        assert_eq!(game.location, base.join("common/Example"));
        let mut program = Program {
            last_used: Some(Evidence::instant(1500, "recent")),
            ..Default::default()
        };
        merge(&mut program, game);
        assert_eq!(program.reported, Some(2 << 20));
        assert_eq!(program.last_used.as_ref().unwrap().source, "recent");
        assert_eq!(program.updated.unwrap().unix, 123);
        assert!(program.first_install.is_none());
        assert!(manifest(base, 321, SAMPLE, 1000).unwrap().last.is_none());
        assert!(manifest(base, 123, SAMPLE, 2000).is_none());
    }

    #[test]
    fn rejects_ambiguous_or_nonlocal_manifest_fields() {
        for folder in [
            "..", ".", "../Game", "Game/..", "Z:stream", "Game.", r"\\share", "",
        ] {
            assert!(
                manifest(
                    Path::new("."),
                    321,
                    &SAMPLE.replace("Example", folder),
                    2000
                )
                .is_none()
            );
        }
        for data in [
            SAMPLE.replace("\"4\"", "\"2\""),
            SAMPLE.replace("\"321\"", "\"321\" \"appid\" \"322\""),
            format!("{SAMPLE} garbage"),
            format!("{}{}", &SAMPLE[..SAMPLE.len() - 1], "\"a\" {".repeat(24)),
        ] {
            assert!(manifest(Path::new("."), 321, &data, 2000).is_none());
        }
        let mut path = String::new();
        Kv::visit(
            r#""libraryfolders" { "0" { "path" "D:\\Library" } }"#,
            "libraryfolders",
            |depth, key, value| {
                if depth == 2 && key == "path" {
                    path = value
                }
            },
        )
        .unwrap();
        assert_eq!(path, r"D:\Library");
    }
}
