//! User-defined terminal lanes. A definition is data, never a shell fragment.
//! No implicit session discovery, command history or terminal output on disk.
mod cli;
mod store;
pub mod telemetry;

use crate::{
    clock::{SystemTime, UNIX_EPOCH},
    files::{absolute, invalid, unsafe_char},
    shell,
    terminal::Profile,
};
use serde::{Deserialize, Serialize};
use std::{io, path::PathBuf};

pub use cli::{GUIDE, run};
pub use store::{Lease, Store};

pub const LIMIT: usize = 64;
pub const DEFAULT_WORKSPACE: &str = "Main";

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Client {
    #[default]
    Piro,
    Codex,
    Claude,
    Agy,
    System,
}

impl Client {
    pub const ALL: [Self; 5] = [
        Self::Piro,
        Self::Codex,
        Self::Claude,
        Self::Agy,
        Self::System,
    ];

    pub fn id(self) -> &'static str {
        match self {
            Self::Piro => "piro",
            Self::Codex => "codex",
            Self::Claude => "claude",
            Self::Agy => "agy",
            Self::System => "system",
        }
    }
    pub fn name(self) -> &'static str {
        match self {
            Self::Piro => "Piro",
            Self::Codex => "Codex",
            Self::Claude => "Claude",
            Self::Agy => "agy",
            Self::System => Profile::System.name(),
        }
    }
    pub fn agent(self) -> bool {
        !matches!(self, Self::Piro | Self::System)
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Budget {
    pub millicores: Option<u32>,
    pub memory_mib: Option<u32>,
    pub gpu_pct: Option<u32>,
    pub vram_mib: Option<u32>,
}

impl Budget {
    pub fn any(self) -> bool {
        self != Self::default()
    }
    fn validate(self) -> io::Result<()> {
        for (limit, max, name) in [
            (self.millicores, 4_096_000, "CPU millicores"),
            (self.memory_mib, 67_108_864, "RAM in MiB"),
            (self.gpu_pct, 100, "GPU percent"),
            (self.vram_mib, 16_777_216, "VRAM in MiB"),
        ] {
            if limit.is_some_and(|n| n == 0 || n > max) {
                return Err(invalid(format!(
                    "Use 1 to {max} for {name}, or leave it blank"
                )));
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Lane {
    pub key: String,
    pub title: String,
    pub workspace: String,
    pub client: Client,
    pub cwd: PathBuf,
    pub session: Option<String>,
    pub color: Option<[u8; 3]>,
    pub budget: Budget,
}

pub fn key(s: &str) -> io::Result<String> {
    if !s.as_bytes().first().is_some_and(u8::is_ascii_alphanumeric)
        || s.len() > 40
        || !s
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
    {
        return Err(invalid(
            "Use 1–40 letters, digits, - or _ for the key. Start with a letter or digit.",
        ));
    }
    Ok(s.to_ascii_lowercase())
}

fn safe(s: &str, limit: usize) -> bool {
    !s.is_empty() && s.trim() == s && s.chars().count() <= limit && !s.chars().any(unsafe_char)
}

pub fn parse_color(s: &str) -> io::Result<[u8; 3]> {
    let hex = s.strip_prefix('#').unwrap_or(s);
    if hex.len() != 6 || !hex.bytes().all(|c| c.is_ascii_hexdigit()) {
        return Err(invalid("Use six hex digits, such as #209D82"));
    }
    let rgb = u32::from_str_radix(hex, 16)
        .map_err(invalid_number)?
        .to_be_bytes();
    Ok([rgb[1], rgb[2], rgb[3]])
}

fn invalid_number(_: std::num::ParseIntError) -> io::Error {
    invalid("Expected a number")
}

pub fn hex([r, g, b]: [u8; 3]) -> String {
    format!("#{r:02X}{g:02X}{b:02X}")
}

pub fn cores(input: &str) -> io::Result<u32> {
    let err = || invalid("Use a positive core count with up to three decimal places");
    let (major, minor) = input.split_once('.').unwrap_or((input, ""));
    if major.is_empty()
        || minor.len() > 3
        || !major
            .bytes()
            .chain(minor.bytes())
            .all(|c| c.is_ascii_digit())
    {
        return Err(err());
    }
    let fraction = format!("{minor:0<3}").parse::<u32>().map_err(|_| err())?;
    major
        .parse::<u32>()
        .ok()
        .and_then(|n| n.checked_mul(1000))
        .and_then(|n| n.checked_add(fraction))
        .filter(|n| *n > 0)
        .ok_or_else(err)
}

// Some clients also accept titles and shortcuts like "latest". Only the
// full UUID form is unambiguous for saved, repeatable launches.
fn exact_session(id: &str) -> bool {
    id.len() == 36
        && id.bytes().enumerate().all(|(i, b)| {
            if matches!(i, 8 | 13 | 18 | 23) {
                b == b'-'
            } else {
                b.is_ascii_hexdigit()
            }
        })
        && id.bytes().any(|b| !matches!(b, b'0' | b'-'))
}

#[cfg(test)]
fn synthetic_id() -> String {
    format!("{:08x}-{:04x}-{:04x}-{:04x}-{:012x}", 1, 2, 3, 4, 5)
}

impl Lane {
    pub fn new(id: String, cwd: PathBuf) -> Self {
        Self {
            title: id.clone(),
            key: id,
            cwd,
            workspace: DEFAULT_WORKSPACE.to_owned(),
            client: Client::Piro,
            session: None,
            color: None,
            budget: Budget::default(),
        }
    }

    pub fn validate(&self) -> io::Result<()> {
        if key(&self.key)? != self.key {
            return Err(invalid("Use a lowercase lane key"));
        }
        if !safe(&self.title, 64) {
            return Err(invalid("Give this lane a title of 1–64 visible characters"));
        }
        if !safe(&self.workspace, 40) {
            return Err(invalid("Use 1–40 visible characters for the workspace"));
        }
        if !absolute(&self.cwd) || !self.cwd.to_str().is_some_and(|s| safe(s, 4096)) {
            return Err(invalid(
                "Choose an absolute working directory without control characters",
            ));
        }
        #[cfg(windows)]
        if !matches!(self.cwd.components().next(),Some(std::path::Component::Prefix(p)) if matches!(p.kind(),std::path::Prefix::Disk(_) | std::path::Prefix::VerbatimDisk(_)))
        {
            return Err(invalid("Use a local drive for the working folder"));
        }
        if let Some(s) = &self.session
            && (!self.client.agent() || !exact_session(s))
        {
            return Err(invalid(
                "Use the full conversation UUID, or leave blank to start a new session",
            ));
        }
        self.budget.validate()
    }

    pub fn same_target(&self, other: &Self) -> bool {
        (self.client, &self.session, &self.cwd) == (other.client, &other.session, &other.cwd)
    }

    /// Resolve a fixed executable and structured arguments only at launch.
    pub fn program(&self) -> io::Result<(PathBuf, Vec<String>)> {
        self.validate()?;
        if !crate::fs::metadata(&self.cwd).is_ok_and(|m| m.is_dir()) {
            return Err(invalid(
                "Working directory unavailable. Edit the lane to choose another folder.",
            ));
        }
        let verb = match self.client {
            Client::Piro => return Profile::Piro.program(),
            Client::System => return Profile::System.program(),
            Client::Codex => "resume",
            Client::Claude => "--resume",
            Client::Agy => "--conversation",
        };
        let path = shell::resolve_program(self.client.id())?;
        let args = self
            .session
            .as_ref()
            .map(|s| vec![verb.to_string(), s.clone()])
            .unwrap_or_default();
        Ok((path, args))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Signal {
    Running,
    Waiting,
    Done,
    Failed,
}

impl Signal {
    pub fn label(self) -> &'static str {
        match self {
            Self::Running => "Running",
            Self::Waiting => "Waiting",
            Self::Done => "Done",
            Self::Failed => "Failed",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Pulse {
    pub signal: Signal,
    pub progress: Option<u8>,
    pub at_ms: u64,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Phase {
    #[default]
    Ready,
    Live,
    Exited,
    Closed,
    Interrupted,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Status {
    pub phase: Phase,
    pub started_ms: Option<u64>,
    pub ended_ms: Option<u64>,
    pub code: Option<i32>,
    pub pulse: Option<Pulse>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    run: String,
}

impl Status {
    pub fn label(&self) -> &'static str {
        match self.phase {
            Phase::Ready => "Ready",
            Phase::Live => self.pulse.map_or("Live", |p| p.signal.label()),
            Phase::Exited => match self.code {
                Some(0) => "Exited",
                Some(_) => "Failed",
                None => "Disconnected",
            },
            Phase::Closed => "Closed",
            Phase::Interrupted => "Interrupted",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Entry {
    pub lane: Lane,
    pub status: Status,
}

pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn inputs_are_not_shell_fragments() {
        let mut lane = Lane::new("one".to_owned(), std::env::current_dir().unwrap());
        lane.client = Client::Codex;
        for session in [
            "--last",
            "--continue",
            "x y z 123",
            "one;two",
            "abc\0def",
            "../name",
            "foo",
            "latest",
            "session-title",
            "a".repeat(36).as_str(),
        ] {
            lane.session = Some(session.into());
            assert!(lane.validate().is_err());
        }
        lane.session = Some(synthetic_id());
        assert!(lane.validate().is_ok());
        lane.client = Client::Piro;
        assert!(lane.validate().is_err());
        assert!(key("../a").is_err());
        assert_eq!(key("QA-01").unwrap(), "qa-01");
    }

    #[test]
    fn colors_and_limits_round_trip() {
        assert_eq!(hex(parse_color("aA34F1").unwrap()), "#AA34F1");
        for bad in ["#eee", "red", "#11223β", "0x1234", "12345678"] {
            assert!(parse_color(bad).is_err());
        }
        assert_eq!(cores("1.5").unwrap(), 1500);
        assert_eq!(cores("0.025").unwrap(), 25);
        for bad in ["", "0", "-1", "3..1", "0.0001", "1e5", "NaN", "4294968"] {
            assert!(cores(bad).is_err());
        }
    }
}
