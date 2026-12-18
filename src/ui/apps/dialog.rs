use super::*;

impl Apps {
    pub(super) fn dialog(&mut self, ctx: &egui::Context, p: Paint, intent: &mut Option<Intent>) {
        let Some(dialog) = &self.dialog else { return };
        let mut accepted = false;
        let mut close = false;
        let answer = egui::Modal::new(egui::Id::unique("apps-dialog")).show(ctx, |ui| {
            ui.set_width((ctx.content_rect().width() - 60.).clamp(260., 430.));
            ui.spacing_mut().item_spacing.y = 10.;
            match dialog {
                Dialog::Sources => {
                    w::title(ui, p, "Sources and coverage");
                    scroll_details(ui, |ui| coverage(ui, p, &self.data));
                    close = w::action(ui, p, Icon::Check, "Done", Tone::Normal).clicked();
                }
                Dialog::Add => {
                    w::title(ui, p, "Add apps");
                    let (hint, label) = if cfg!(windows) {
                        ui.label("Send this search to Microsoft Store to choose an app and review permissions.");
                        ("Store search", "Open Store")
                    } else if cfg!(target_os="macos") {
                        ui.label("Search the Mac App Store to review apps and permissions.");
                        ("App Store search","Open App Store")
                    } else {
                        ui.label("Enter a Debian package name. Review the command in a new shell before running it.");
                        ("Package name", "Stage in shell")
                    };
                    let width = ui.available_width();
                    let field = w::field(ui, p, "add", &mut self.add_query, hint, width);
                    if std::mem::take(&mut self.focus_add) {
                        field.request_focus();
                    }
                    let enabled = !cfg!(target_os="linux") || !self.add_query.trim().is_empty();
                    ui.horizontal(|ui| {
                        close = w::action(ui, p, Icon::Close, "Cancel", Tone::Quiet).clicked();
                        accepted = ui.add_enabled_ui(enabled, |ui| {
                            w::action(ui, p, Icon::Plus, label, Tone::Primary).clicked()
                        }).inner;
                    });
                }
                Dialog::Manage(id) => {
                    let item = &self.data.programs[*id];
                    w::title(ui, p, manage_label(item));
                    scroll_details(ui, |ui| manage_details(ui, item));
                    ui.horizontal(|ui| {
                        close = w::action(ui, p, Icon::Close, "Cancel", Tone::Quiet).clicked();
                        let label = if cfg!(target_os="linux") {
                            "Stage in shell"
                        } else if matches!(item.action, apps::Action::Steam(_)) {
                            "Open Steam"
                        } else if cfg!(target_os="macos") {
                            "Show in Finder"
                        } else {
                            "Continue in Windows"
                        };
                        accepted = w::action(ui, p, Icon::Next, label, Tone::Normal).clicked();
                    });
                }
            }
        });
        if close || answer.should_close() {
            self.dialog = None;
        } else if accepted {
            let result = match dialog {
                Dialog::Add => apps::store(self.add_query.trim()),
                Dialog::Manage(id) => apps::manage(&self.data.programs[*id]),
                Dialog::Sources => return,
            };
            match result {
                Ok(Some(cmd)) => *intent = Some(Intent::Stage(cmd)),
                Ok(None) => self.message = Some("Refresh the inventory after you finish.".into()),
                Err(e) => self.message = Some(clean(&e.to_string())),
            }
            self.dialog = None;
        }
    }
}

fn scroll_details(ui: &mut Ui, add: impl FnOnce(&mut Ui)) {
    let h = (ui.ctx().content_rect().height() - 162.).clamp(120., 540.);
    egui::ScrollArea::vertical().max_height(h).show(ui, |ui| {
        ui.set_width((ui.available_width() - 10.).max(100.));
        add(ui);
    });
}

fn coverage(ui: &mut Ui, p: Paint, data: &Inventory) {
    let items = &data.programs;
    for (key, count) in [
        (
            "Size reported",
            items.iter().filter(|x| x.reported.is_some()).count(),
        ),
        (
            "Measurable",
            items.iter().filter(|x| x.can_measure()).count(),
        ),
        (
            "First install",
            items.iter().filter(|x| x.first_install.is_some()).count(),
        ),
        (
            "Install or update",
            items.iter().filter(|x| x.updated.is_some()).count(),
        ),
        (
            "Last activity",
            items.iter().filter(|x| x.last_used.is_some()).count(),
        ),
    ] {
        detail_line(
            ui,
            p,
            key,
            Some(format!("{count} of {}", items.len())),
            None,
        );
    }
    for note in &data.notes {
        ui.label(note);
    }
    w::caption(
        ui,
        p,
        "Dates use local time. Installer calendar dates keep the recorded day. Shared directories can appear in several results. Actual space recovered after removal can differ from the measured amount.",
    );
}

fn manage_details(ui: &mut Ui, item: &Program) {
    ui.label(RichText::new(&item.name).font(strong(16.)));
    ui.label(format!("{}   {}", item.publisher, item.version));
    if let apps::Action::Steam(id) = item.action {
        ui.label("Use the Steam library to review this installation. The link selects the game without requesting removal.");
        ui.monospace(format!("steam://nav/games/details/{id}"));
        return;
    }
    #[cfg(windows)]
    if let apps::Action::Msi(code) = &item.action {
        ui.label("Open the interactive Windows Installer removal dialog. Check that the product matches before confirming removal in Windows.");
        ui.monospace(code);
    } else {
        ui.label("Open Windows Settings to review or remove this app. If Windows shows the full list, search for the name shown above.");
    }
    #[cfg(target_os="macos")]
    ui.label("Reveal the bundle in Finder to review it. Use the developer’s uninstaller if one is provided.");
    #[cfg(target_os = "linux")]
    {
        ui.label("Stage the package manager command in a new Piro shell. Review dependencies there before confirming removal.");
        if let Ok(Some(cmd)) = apps::manage(item) {
            ui.monospace(cmd);
        }
    }
}
