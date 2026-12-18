//! The local launch protocol is data only. No environment block, inline
//! script, clipboard, terminal output or target PID is imported as a command.
use crate::{
    Options, Profile,
    ui::{Monitor, Page, style::Theme},
};
use pirogue::files::{invalid, unsafe_char};
use serde::{Deserialize, Serialize};
use std::{io, path::PathBuf};

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Request {
    origin: Option<String>,
    root: PathBuf,
    title: Option<String>,
    color: Option<[u8; 3]>,
    page: Page,
    theme: Option<String>,
    profile: Profile,
    monitor: Option<Monitor>,
    split: Option<bool>,
    lane: Option<String>,
    workspace: Option<String>,
    file: Option<PathBuf>,
    query: String,
    size: [f32; 2],
    native: bool,
    new_window: bool,
    osc52: bool,
}

impl Request {
    pub(super) fn capture(o: &Options) -> Self {
        Self {
            origin: std::env::var("PIROGUE_TAB").ok().filter(|s| valid_hint(s)),
            root: o.root.clone(),
            title: o.title.clone(),
            color: o.tab_color,
            page: o.page,
            theme: o.launch.explicit_theme.then(|| o.theme.id().to_string()),
            profile: o.profile,
            monitor: o.monitor,
            split: o.split,
            lane: o.lane_key.clone(),
            workspace: o.workspace.clone(),
            file: o.file.clone(),
            query: o.query.clone(),
            size: o.size,
            native: o.native_frame,
            new_window: o.launch.new_window,
            osc52: o.osc52,
        }
    }
    pub(super) fn decode(self) -> io::Result<(Options, Option<String>)> {
        let bad = || invalid("Invalid Pirogue launch request");
        if self.origin.as_deref().is_some_and(|s| !valid_hint(s))
            || !(560.0..=8192.0).contains(&self.size[0])
            || !(420.0..=8192.0).contains(&self.size[1])
            || !plain_path(&self.root)
            || !self.root.is_dir()
            || self
                .file
                .as_ref()
                .is_some_and(|p| !plain_path(p) || self.page != Page::Files)
            || ((self.split.is_some() || self.monitor.is_some() || self.color.is_some())
                && self.page != Page::Terminal)
            || ((self.lane.is_some() || self.workspace.is_some()) && self.page != Page::Lanes)
            || self.query.len() > 4096
            || self.query.chars().any(unsafe_char)
        {
            return Err(bad());
        }
        let mut o = Options::at(self.root);
        o.page = self.page;
        o.profile = self.profile;
        o.monitor = self.monitor;
        o.split = self.split;
        o.tab_color = self.color;
        o.title = self
            .title
            .as_deref()
            .map(|s| crate::session_title(s.as_ref()))
            .transpose()?;
        o.workspace = self
            .workspace
            .as_deref()
            .map(|s| crate::session_title(s.as_ref()))
            .transpose()?;
        o.lane_key = self.lane.as_deref().map(pirogue::lanes::key).transpose()?;
        o.query = self.query;
        o.file = self.file;
        o.size = self.size;
        o.native_frame = self.native;
        o.launch.new_window = self.new_window;
        o.osc52 = self.osc52;
        o.launch.explicit_osc52 = !self.osc52;
        if let Some(t) = self.theme {
            o.launch.explicit_theme = true;
            o.theme = Theme::parse(&t).ok_or_else(bad)?;
        }
        Ok((o, self.origin))
    }
}

fn valid_hint(s: &str) -> bool {
    s.len() == 32 && s.bytes().all(|b| b.is_ascii_hexdigit())
}
fn plain_path(p: &std::path::Path) -> bool {
    #[cfg(windows)]
    if !matches!(p.components().next(),Some(std::path::Component::Prefix(x)) if matches!(x.kind(),std::path::Prefix::Disk(_)|std::path::Prefix::VerbatimDisk(_)))
    {
        return false;
    }
    p.is_absolute()
        && p.to_str()
            .is_some_and(|s| s.len() <= 16384 && !s.chars().any(unsafe_char))
}

#[test]
fn invalid_or_privileged_options_do_not_cross_the_wire() {
    let mut opts = Options::at(std::env::current_dir().unwrap());
    let mut request = Request::capture(&opts);
    let (decoded, _) = request.decode().unwrap();
    assert!(decoded.osc52);
    opts.osc52 = false;
    let raw_disabled = serde_json::to_vec(&Request::capture(&opts)).unwrap();
    let (decoded, _) = serde_json::from_slice::<Request>(&raw_disabled)
        .unwrap()
        .decode()
        .unwrap();
    assert!(!decoded.osc52 && decoded.launch.explicit_osc52);
    opts.osc52 = true;
    request = Request::capture(&opts);
    request.title = Some("a\nspoof".into());
    assert!(request.decode().is_err());
    let mut raw = serde_json::to_value(Request::capture(&opts)).unwrap();
    for key in ["command", "args", "env", "shot", "qa_close", "worker"] {
        raw[key] = serde_json::json!(true);
        assert!(serde_json::from_value::<Request>(raw.clone()).is_err());
        raw.as_object_mut().unwrap().remove(key);
    }
}
