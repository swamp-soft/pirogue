//! Installed software, with provenance. Never infer launch or install time
//! from file access timestamps and never execute registry command strings.
mod filter;
#[cfg(not(target_arch = "wasm32"))]
pub mod handoff;
#[cfg(not(target_arch = "wasm32"))]
mod steam;
pub use filter::Filter;
#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
pub use macos::{manage, store};
#[cfg(target_arch = "wasm32")]
mod web;
#[cfg(target_arch = "wasm32")]
pub use web::{manage, store};
#[cfg(windows)]
mod windows;

use crate::{
    disk::{self, Metric, ROOT},
    files::{absolute, invalid, unsafe_char},
    job::Control,
};
use serde::Serialize;
use std::cmp::Ordering;
use std::io;
use std::path::PathBuf;

#[derive(Clone, Debug, Serialize, Default)]
pub struct Program {
    pub name: String,
    pub version: String,
    pub publisher: String,
    pub source: &'static str,
    pub reported: Option<u64>,
    pub measured: Option<Measurement>,
    pub first_install: Option<Evidence>,
    pub updated: Option<Evidence>,
    pub last_used: Option<Evidence>,
    #[serde(skip)]
    pub location: Option<PathBuf>,
    #[serde(skip)]
    pub package: String,
    #[serde(skip)]
    pub action: Action,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct Evidence {
    pub unix: i64,
    pub source: &'static str,
    /// Calendar records use midnight UTC as a sortable encoding only.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub date_only: bool,
}

impl Evidence {
    fn instant(unix: i64, source: &'static str) -> Self {
        Self {
            unix,
            source,
            date_only: false,
        }
    }

    #[cfg(any(test, not(target_os = "macos")))]
    fn calendar(unix: i64, source: &'static str) -> Self {
        Self {
            unix,
            source,
            date_only: true,
        }
    }

    pub fn display_date(&self) -> String {
        if self.date_only {
            time::OffsetDateTime::from_unix_timestamp(self.unix)
                .map(|dt| dt.date().to_string())
                .unwrap_or_else(|_| "—".into())
        } else {
            crate::files::date(self.unix)
        }
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct Measurement {
    pub logical: u64,
    pub allocated: u64,
    pub files: u64,
    pub partial: bool,
    pub scope: &'static str,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Action {
    #[default]
    System,
    Steam(u32),
    #[cfg(windows)]
    Msi(String),
    #[cfg(windows)]
    Store(String),
    #[cfg(target_os = "linux")]
    Apt(String),
    #[cfg(target_os = "linux")]
    Protected,
    #[cfg(target_os = "linux")]
    Flatpak {
        user: bool,
    },
}

#[derive(Default, Debug, Serialize)]
pub struct Inventory {
    pub programs: Vec<Program>,
    pub notes: Vec<String>,
}

#[derive(Clone, Copy, PartialEq, Eq, Default, Debug)]
pub enum Sort {
    #[default]
    Name,
    Publisher,
    Size,
    Measured,
    Gap,
    First,
    Updated,
    Last,
}

impl Sort {
    pub const ALL: [Self; 8] = [
        Self::Name,
        Self::Publisher,
        Self::Size,
        Self::Measured,
        Self::Gap,
        Self::First,
        Self::Updated,
        Self::Last,
    ];
    pub fn label(self) -> &'static str {
        match self {
            Self::Name => "Name",
            Self::Publisher => "Publisher",
            Self::Size => "Size",
            Self::Measured => "On disk",
            Self::Gap => "Size gap",
            Self::First => "First install",
            Self::Updated => "Installed / updated",
            Self::Last => "Last used",
        }
    }

    pub fn compare(self, a: &Program, b: &Program, ascending: bool) -> Ordering {
        let order = |o: Ordering| if ascending { o } else { o.reverse() };
        let metric = |a: Option<u64>, b: Option<u64>| match (a, b) {
            (Some(a), Some(b)) => order(a.cmp(&b)),
            (Some(_), _) => Ordering::Less,
            (_, Some(_)) => Ordering::Greater,
            (None, None) => Ordering::Equal,
        };
        let date = |e: &Option<Evidence>| e.as_ref().and_then(|e| u64::try_from(e.unix).ok());
        let name = || a.name.to_lowercase().cmp(&b.name.to_lowercase());
        match self {
            Self::Name => order(name()),
            Self::Publisher => a
                .publisher
                .is_empty()
                .cmp(&b.publisher.is_empty())
                .then_with(|| order(a.publisher.to_lowercase().cmp(&b.publisher.to_lowercase()))),
            Self::Size => metric(a.size(), b.size()),
            Self::Gap => metric(a.gap(), b.gap()),
            Self::Measured => metric(
                a.measured.as_ref().map(|m| m.allocated),
                b.measured.as_ref().map(|m| m.allocated),
            ),
            Self::First => metric(date(&a.first_install), date(&b.first_install)),
            Self::Updated => metric(date(&a.updated), date(&b.updated)),
            Self::Last => metric(date(&a.last_used), date(&b.last_used)),
        }
        .then_with(name)
        .then_with(|| a.version.cmp(&b.version))
    }
}

impl Program {
    pub fn size(&self) -> Option<u64> {
        self.measured
            .as_ref()
            .filter(|m| !m.partial)
            .map(|m| m.allocated)
            .or(self.reported)
    }

    /// Absolute difference, including both under- and over-reporting.
    pub fn gap(&self) -> Option<u64> {
        let measured = self.measured.as_ref().filter(|m| !m.partial)?;
        Some(measured.allocated.abs_diff(self.reported?))
    }

    /// Lowercase once when indexing. Matching does not allocate per token.
    pub fn search_text(&self) -> String {
        format!(
            "{} {} {} {} {}",
            self.name, self.publisher, self.version, self.package, self.source
        )
        .to_lowercase()
    }

    pub fn can_measure(&self) -> bool {
        self.location.is_some() || self.source == "dpkg"
    }

    pub fn measure(&self, ctl: &Control) -> io::Result<Measurement> {
        #[cfg(target_os = "linux")]
        if self.source == "dpkg" {
            return linux::measure(&self.package, ctl);
        }
        self.measure_folder(ctl)
    }
    pub fn checked_folder(&self) -> io::Result<PathBuf> {
        let root = self
            .location
            .as_deref()
            .ok_or_else(|| invalid("No application directory was reported"))?;
        if !absolute(root)
            || root.parent().is_none()
            || root.to_string_lossy().chars().any(unsafe_char)
        {
            return Err(invalid("Invalid application directory"));
        }
        #[cfg(windows)]
        windows::check_location(root)?;
        Ok(root.to_path_buf())
    }
    fn measure_folder(&self, ctl: &Control) -> io::Result<Measurement> {
        let tree = disk::scan(
            &self.checked_folder()?,
            disk::Options {
                workers: 2,
                max_entries: 500_000,
            },
            ctl,
        )?;
        let node = tree.node(ROOT);
        Ok(Measurement {
            logical: node.bytes(Metric::Logical),
            allocated: node.bytes(Metric::Allocated),
            files: u64::from(node.files),
            partial: node.partial || tree.stats.mounts_skipped > 0 || tree.stats.links_skipped > 0,
            scope: "Install directory, which can include shared files",
        })
    }
}

pub fn inventory(ctl: &Control) -> io::Result<Inventory> {
    ctl.check()?;
    let mut out = Inventory::default();
    #[cfg(windows)]
    windows::read(&mut out, ctl)?;
    #[cfg(target_os = "linux")]
    linux::read(&mut out, ctl)?;
    #[cfg(target_os = "macos")]
    macos::read(&mut out, ctl)?;
    #[cfg(target_arch = "wasm32")]
    web::read(&mut out);
    #[cfg(not(target_arch = "wasm32"))]
    steam::read(&mut out, ctl)?;
    out.programs.sort_by_cached_key(|p| p.name.to_lowercase());
    ctl.check()?;
    Ok(out)
}

#[cfg(target_os = "linux")]
pub use linux::{manage, store};
/// Launch only a fixed OS handler or a separately validated product ID.
/// The UI must request confirmation before this function is called.
#[cfg(windows)]
pub use windows::{manage, store};

#[cfg(any(test, not(target_os = "macos")))]
fn at_midnight(day: &str) -> Option<i64> {
    let date = time::Date::parse(
        day,
        time::macros::format_description!("[year]-[month]-[day]"),
    )
    .ok()?;
    Some(date.midnight().assume_utc().unix_timestamp())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unknown_dates_stay_last_and_measurements_have_a_scope() {
        let mut app = Program {
            reported: Some(1024),
            last_used: Some(Evidence::instant(100, "fixture")),
            measured: Some(Measurement {
                logical: 740,
                allocated: 4096,
                files: 1,
                scope: "fixture",
                partial: true,
            }),
            ..Program::default()
        };
        for order in [true, false] {
            assert_eq!(
                Sort::Last.compare(&app, &Program::default(), order),
                Ordering::Less
            );
        }
        assert_eq!(app.size(), Some(1024));
        app.measured.as_mut().unwrap().partial = false;
        assert_eq!(app.size(), Some(4096));
        assert!(at_midnight("2025-02-29").is_none());
    }

    #[test]
    fn calendar_evidence_does_not_move_to_the_previous_evening() {
        let unix = at_midnight("2024-02-29").unwrap();
        let day = Evidence::calendar(unix, "installer");
        let instant = Evidence::instant(unix, "event");
        assert_eq!(day.display_date(), "2024-02-29");
        assert_eq!(instant.display_date(), crate::files::date(unix));
        assert_eq!(serde_json::to_value(day).unwrap()["date_only"], true);
        assert!(
            serde_json::to_value(instant)
                .unwrap()
                .get("date_only")
                .is_none()
        );
    }
}
