use super::*;
use pirogue::lanes::{DEFAULT_WORKSPACE, cores, hex, key, parse_color};
use std::path::PathBuf;

pub(super) enum Dialog {
    Edit(Box<Form>),
    Forget(Box<Lane>),
    Review(Box<Entry>, Option<u64>),
}

pub(super) struct Form {
    original: Option<Lane>,
    pinned: bool,
    id: String,
    title: String,
    workspace: String,
    client: Client,
    cwd: String,
    session: String,
    color: String,
    limits: [String; 4],
    section: usize,
    pub(super) error: Option<String>,
}

impl Form {
    pub(super) fn new(lane: Lane, edit: bool, pinned: bool) -> Self {
        let b = lane.budget;
        Self {
            original: edit.then(|| lane.clone()),
            pinned,
            id: lane.key,
            title: lane.title,
            workspace: lane.workspace,
            client: lane.client,
            cwd: lane.cwd.to_str().unwrap_or_default().to_owned(),
            session: lane.session.unwrap_or_default(),
            color: lane.color.map(hex).unwrap_or_default(),
            limits: [
                b.millicores
                    .map(|v| (v as f64 / 1000.).to_string())
                    .unwrap_or_default(),
                b.memory_mib.map(|v| v.to_string()).unwrap_or_default(),
                b.gpu_pct.map(|v| v.to_string()).unwrap_or_default(),
                b.vram_mib.map(|v| v.to_string()).unwrap_or_default(),
            ],
            section: 0,
            error: None,
        }
    }

    pub(super) fn fresh(root: &Path, workspace: Option<&str>, client: Client) -> Self {
        let mut lane = Lane::new(String::new(), root.to_owned());
        lane.workspace = workspace.unwrap_or(DEFAULT_WORKSPACE).to_string();
        lane.client = client;
        Self::new(lane, false, false)
    }

    fn lane(&self) -> io::Result<Lane> {
        let title = self.title.trim();
        let generated = title
            .to_ascii_lowercase()
            .split(|c: char| !c.is_ascii_alphanumeric())
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join("-");
        let id = key(if self.id.trim().is_empty() {
            &generated[..generated.len().min(40)]
        } else {
            self.id.trim()
        })?;
        let amount = |i: usize| -> io::Result<Option<u32>> {
            let raw = self.limits[i].trim();
            if raw.is_empty() {
                Ok(None)
            } else if i == 0 {
                cores(raw).map(Some)
            } else {
                raw.parse()
                    .map(Some)
                    .map_err(|_| invalid("Use a whole number for memory, GPU or VRAM"))
            }
        };
        let lane = Lane {
            title: if title.is_empty() {
                id.clone()
            } else {
                title.to_owned()
            },
            workspace: self.workspace.trim().to_owned(),
            client: self.client,
            cwd: PathBuf::from(&self.cwd),
            session: (!self.session.trim().is_empty()).then(|| self.session.trim().to_owned()),
            color: if self.color.is_empty() {
                None
            } else {
                Some(parse_color(&self.color)?)
            },
            budget: Budget {
                millicores: amount(0)?,
                memory_mib: amount(1)?,
                gpu_pct: amount(2)?,
                vram_mib: amount(3)?,
            },
            key: id,
        };
        lane.validate()?;
        Ok(lane)
    }

    fn field(ui: &mut Ui, p: Paint, name: &str, value: &mut String, hint: &str, limit: usize) {
        ui.horizontal(|ui| {
            let (r, _) = ui.allocate_exact_size(vec2(103., 28.), Sense::hover());
            w::cell(ui, r, name, sans(13.), p.secondary);
            ui.add(
                egui::TextEdit::singleline(value)
                    .align(egui::Align2::LEFT_CENTER)
                    .id_salt(name)
                    .char_limit(limit)
                    .desired_width((ui.available_width() - 4.).max(88.))
                    .hint_text(hint),
            );
        });
    }

    fn fields(&mut self, ui: &mut Ui, p: Paint) {
        match self.section {
            0 => {
                Self::field(
                    ui,
                    p,
                    "Lane name",
                    &mut self.title,
                    "Build, Review, Research…",
                    64,
                );
                ui.add_enabled_ui(self.original.is_none(), |ui| {
                    Self::field(ui, p, "CLI key", &mut self.id, "Automatic from name", 40)
                });
                Self::field(ui, p, "Workspace", &mut self.workspace, "Main", 40);
                ui.add_enabled_ui(!self.pinned, |ui| {
                    ui.horizontal(|ui| {
                        let (r, _) = ui.allocate_exact_size(vec2(103., 28.), Sense::hover());
                        w::cell(ui, r, "Client", sans(13.), p.secondary);
                        let old = self.client;
                        egui::ComboBox::from_id_salt("client")
                            .width(152.)
                            .selected_text(self.client.name())
                            .show_ui(ui, |ui| {
                                for c in Client::ALL {
                                    ui.selectable_value(&mut self.client, c, c.name());
                                }
                            });
                        if self.client != old {
                            self.session.clear();
                        }
                    });
                    Self::field(
                        ui,
                        p,
                        "Start folder",
                        &mut self.cwd,
                        "Absolute directory",
                        4096,
                    );
                    if self.client.agent() {
                        Self::field(
                            ui,
                            p,
                            "Session ID",
                            &mut self.session,
                            "Blank opens a new conversation",
                            128,
                        );
                    }
                });
                let hint = if self.pinned {
                    "Close the active lane to change its launch settings."
                } else if self.client.agent() {
                    "Use a full conversation UUID. Saving a lane never launches a client."
                } else {
                    "Save a reusable starting folder. Shell history stays in memory."
                };
                w::caption(ui, p, hint);
            }
            1 => {
                for (i, (name, hint)) in [
                    ("CPU cores", "2.5"),
                    ("RAM · MiB", "4096"),
                    ("GPU · %", "60"),
                    ("VRAM · MiB", "8192"),
                ]
                .into_iter()
                .enumerate()
                {
                    Self::field(ui, p, name, &mut self.limits[i], hint, 10);
                }
                w::caption(
                    ui,
                    p,
                    "Leave a field blank to disable its warning. Limits apply to the terminal process tree. No throttling or termination.",
                );
                w::caption(
                    ui,
                    p,
                    "GPU and VRAM require per-process counters. Unavailable readings stay blank.",
                );
            }
            _ => {
                w::caption(ui, p, "Use the same color on the tab and the lane board.");
                color::swatches(ui, p, &mut self.color);
            }
        }
    }
}

enum Decision {
    Save(Box<Lane>, Option<Box<Lane>>),
    Forget(Box<Lane>),
    Start(Box<Entry>, Option<u64>),
    Cancel,
}

impl Dialog {
    fn heading(&self) -> (&'static str, &'static str, Icon, Tone) {
        match self {
            Self::Edit(f) => (
                if f.original.is_some() {
                    "Edit lane"
                } else {
                    "New lane"
                },
                "Save lane",
                Icon::Check,
                Tone::Primary,
            ),
            Self::Forget(_) => ("Forget lane?", "Forget", Icon::Trash, Tone::Danger),
            Self::Review(entry, _) => (
                "Review launch",
                if entry.lane.session.is_some() {
                    "Resume"
                } else {
                    "Start"
                },
                Icon::Play,
                Tone::Primary,
            ),
        }
    }

    // Keep the buttons still when switching form sections. Confirmations
    // only need room for the relevant details, with scrolling for long paths.
    fn body_height(&self, viewport_height: f32) -> f32 {
        let desired: f32 = match self {
            Self::Edit(_) => 298.,
            Self::Forget(_) => 78.,
            Self::Review(entry, _) => {
                let mut height = 92.;
                if entry.lane.client.agent() {
                    height += 36.;
                }
                if entry.status.phase == Phase::Interrupted {
                    height += 44.;
                }
                height
            }
        };
        desired.min((viewport_height - 176.).max(126.))
    }

    fn body(&mut self, ui: &mut Ui, p: Paint) {
        match self {
            Self::Edit(f) => f.fields(ui, p),
            Self::Forget(l) => {
                w::label(ui, p, format!("Remove “{}” from {}?", l.title, l.workspace));
                w::caption(
                    ui,
                    p,
                    "This forgets the local lane and its status. Your files and client conversation stay in place.",
                );
            }
            Self::Review(e, _) => {
                let l = &e.lane;
                w::label(
                    ui,
                    p,
                    format!(
                        "{}    ·    {}    ·    {}",
                        l.title,
                        l.workspace,
                        l.client.name()
                    ),
                );
                ui.add(
                    egui::Label::new(
                        egui::RichText::new(label(&l.cwd))
                            .font(mono(13.))
                            .color(p.blue),
                    )
                    .wrap(),
                );
                if let Some(session) = &l.session {
                    ui.label(format!("Resume exact session  {session}"));
                } else if l.client.agent() {
                    ui.label("Start a new conversation. No existing session is selected.");
                }
                if e.status.phase == Phase::Interrupted {
                    ui.colored_label(p.amber, "Previous connection interrupted. Check for surviving jobs before starting another worker.");
                }
                w::caption(
                    ui,
                    p,
                    "The client runs with your current permissions. Only open a folder you trust.",
                );
            }
        }
    }

    fn confirm(&mut self) -> Option<Decision> {
        match self {
            Self::Forget(l) => Some(Decision::Forget(l.clone())),
            Self::Review(entry, beside) => Some(Decision::Start(entry.clone(), *beside)),
            Self::Edit(f) => match f.lane() {
                Ok(lane) => Some(Decision::Save(
                    Box::new(lane),
                    f.original.clone().map(Box::new),
                )),
                Err(e) => {
                    f.error = Some(clean(&e.to_string()));
                    None
                }
            },
        }
    }

    fn content(&mut self, ui: &mut Ui, p: Paint, busy: bool) -> Option<Decision> {
        let viewport = ui.ctx().content_rect();
        ui.set_width((viewport.width() - 68.).clamp(325., 525.));
        if busy {
            ui.disable();
        }
        let (title, button, icon, tone) = self.heading();
        w::title(ui, p, title);
        if let Self::Edit(f) = self {
            ui.horizontal(|ui| {
                for (i, name) in ["Setup", "Budget", "Tab color"].into_iter().enumerate() {
                    if w::switch(ui, p, f.section == i, name).clicked() {
                        f.section = i;
                    }
                }
            });
        }
        ui.spacing_mut().item_spacing.y = 5.;
        ui.spacing_mut().scroll.floating = false;
        let height = self.body_height(viewport.height());
        egui::ScrollArea::vertical()
            .id_salt("lane-form")
            .auto_shrink([false, false])
            .max_height(height)
            .min_scrolled_height(height)
            .show(ui, |ui| {
                ui.set_min_height(height);
                self.body(ui, p);
            });
        if let Self::Edit(f) = self
            && let Some(message) = &f.error
        {
            w::ellipsis(ui, message, strong(13.), p.rose).on_hover_text(message);
        }
        ui.separator();
        let mut action = None;
        ui.horizontal(|ui| {
            if w::action(ui, p, Icon::Close, "Cancel", Tone::Quiet).clicked() {
                action = Some(Decision::Cancel);
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let text = if busy { "Working…" } else { button };
                if w::action(ui, p, icon, text, tone).clicked() {
                    action = self.confirm();
                }
            });
        });
        action
    }
}

impl Board {
    pub(super) fn dialog(&mut self, ctx: &egui::Context, p: Paint) -> Option<board::Command> {
        let busy = self.busy();
        let dialog = self.dialog.as_mut()?;
        let id = egui::Id::unique(("lane-editor", dialog.heading().0));
        let modal = egui::Modal::new(id)
            .area(egui::Modal::default_area(id).fade_in(false))
            .show(ctx, |ui| dialog.content(ui, p, busy));
        let action = if !busy && modal.should_close() {
            Decision::Cancel
        } else {
            modal.inner?
        };
        match action {
            Decision::Save(lane, old) => self.save(old.map(|x| *x), *lane),
            Decision::Forget(lane) => self.remove(*lane),
            Decision::Start(entry, beside) => return Some(board::Command::Start(entry, beside)),
            Decision::Cancel => self.dialog = None,
        }
        ctx.request_repaint();
        None
    }
}
