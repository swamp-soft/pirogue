//! The browser demo's inventory. Every program and publisher here is invented, and their
//! folders exist only in memory, so measuring one works.
use super::{Evidence, Inventory, Program};
use crate::clock::SystemTime;
use crate::files::{epoch, invalid};
use crate::web::project::{APPS, mib};
use std::io;

const DAY: i64 = 86_400;

pub(super) fn read(out: &mut Inventory) {
    let now = epoch(SystemTime::now()).unwrap_or(0);
    let day = |ago: u32| (now / DAY - i64::from(ago)) * DAY;
    out.programs.extend(APPS.iter().map(|app| {
        Program {
            name: app.name.into(),
            version: app.version.into(),
            publisher: app.publisher.into(),
            source: app.source,
            reported: app.reported.map(mib),
            first_install: Some(Evidence::calendar(day(app.first), "Example record")),
            updated: app
                .updated
                .map(|n| Evidence::calendar(day(n), "Example record")),
            last_used: app
                .used
                .map(|n| Evidence::instant(now - i64::from(n) * DAY - 5400, "Example record")),
            location: app.actual.map(|_| app.folder().into()),
            package: app.name.to_lowercase().replace(' ', "-"),
            ..Program::default()
        }
    }));
    out.notes.push(
        "These programs are invented. The app lists what is installed on your computer.".into(),
    );
}

fn unavailable() -> io::Result<Option<String>> {
    Err(invalid(
        "This opens your system's own installer in the app. The browser demo has none.",
    ))
}

pub fn manage(_: &Program) -> io::Result<Option<String>> {
    unavailable()
}

pub fn store(_: &str) -> io::Result<Option<String>> {
    unavailable()
}
