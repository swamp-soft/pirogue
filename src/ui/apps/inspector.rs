use super::*;

impl Apps {
    pub(super) fn inspector(
        &mut self,
        ui: &mut Ui,
        p: Paint,
        id: usize,
        compact: bool,
        intent: &mut Option<Intent>,
    ) {
        let item = &self.data.programs[id];
        let height = ui.available_height();
        w::card(p, 16).show(ui, |ui| {
            ui.set_min_height((height - 35.).max(40.));
            ui.set_min_width(ui.available_width());
            if compact {
                ui.horizontal(|ui| {
                    if w::action(ui, p, Icon::Back, "Back to results", Tone::Quiet).clicked() {
                        self.detail = false;
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if w::tool(ui, p, Icon::Layers, "Sources and coverage").clicked() {
                            self.dialog = Some(Dialog::Sources);
                        }
                    });
                });
            }
            egui::ScrollArea::vertical()
                .id_salt(("details", id))
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    ui.set_max_width((ui.available_width() - 12.).max(125.));
                    ui.horizontal(|ui| {
                        let (r, _) = ui.allocate_exact_size(vec2(44., 44.), egui::Sense::hover());
                        icon_tile(ui, p, r.center(), item, 44.);
                        ui.vertical(|ui| {
                            w::ellipsis(ui, &item.name, strong(16.), p.text);
                            w::ellipsis(ui, &item.publisher, sans(12.5), p.quiet);
                        });
                    });
                    ui.horizontal(|ui| {
                        w::pill(ui, p, item.source, p.blue);
                        w::ellipsis(ui, &item.version, mono(12.), p.secondary);
                    });
                    ui.add_space(5.);
                    ui.separator();
                    if item.source == "Steam entry" {
                        w::caption(ui, p, "Windows registration only. No matching local Steam installation was confirmed.");
                    }
                    w::label(ui, p, "Storage");
                    detail_line(ui, p, "Reported size", item.reported.map(bytes), None);
                    detail_line(
                        ui,
                        p,
                        "On disk",
                        item.measured.as_ref().map(|m| bytes(m.allocated)),
                        None,
                    );
                    if let Some(m) = &item.measured {
                        detail_line(ui, p, "Logical size", Some(bytes(m.logical)), None);
                        detail_line(ui, p, "Files", Some(m.files.to_string()), None);
                        if let Some(value) = gap(item) {
                            detail_line(
                                ui,
                                p,
                                "Size gap",
                                Some(value),
                                Some("Allocated bytes minus installer estimate"),
                            );
                        }
                        if m.partial {
                            ui.colored_label(
                                p.amber,
                                "Partial measurement. Some files were skipped.",
                            );
                        }
                        w::caption(ui, p, m.scope);
                    } else if !item.can_measure() {
                        w::caption(
                            ui,
                            p,
                            "The installer supplied no usable local path or manifest.",
                        );
                    }
                    if let Some(msg) = &self.failures[id] {
                        ui.colored_label(p.amber, msg);
                    }
                    if self.measuring == Some(id) {
                        if w::action(ui, p, Icon::Close, "Stop measuring", Tone::Normal).clicked() {
                            self.pending.clear();
                            self.measure = None;
                            self.measuring = None;
                        }
                    } else if item.can_measure() {
                        ui.add_enabled_ui(
                            self.measuring.is_none() && self.pending.is_empty(),
                            |ui| {
                                if w::action(
                                    ui,
                                    p,
                                    Icon::Disk,
                                    if item.measured.is_some() {
                                        "Measure again"
                                    } else {
                                        "Measure on disk"
                                    },
                                    Tone::Normal,
                                )
                                .clicked()
                                {
                                    self.pending.push_back(id);
                                    ui.ctx().request_repaint();
                                }
                            },
                        );
                    }
                    if let Some(path) = &item.location {
                        w::ellipsis(ui, &label(path), mono(12.), p.quiet);
                        ui.horizontal_wrapped(|ui| {
                            if w::action(ui, p, Icon::Folder, "Browse", Tone::Quiet).clicked() {
                                match item.checked_folder() {
                                    Ok(dir) => *intent = Some(Intent::Browse(dir)),
                                    Err(e) => self.message = Some(clean(&e.to_string())),
                                }
                            }
                            if w::action(ui, p, Icon::Grid, "Inspect", Tone::Quiet).clicked() {
                                match item.checked_folder() {
                                    Ok(dir) => *intent = Some(Intent::Scan(dir)),
                                    Err(e) => self.message = Some(clean(&e.to_string())),
                                }
                            }
                        });
                    }
                    ui.add_space(5.);
                    ui.separator();
                    w::label(ui, p, "Recorded activity");
                    for (key, evidence) in [
                        ("First install", &item.first_install),
                        ("Install / update", &item.updated),
                        ("Last used", &item.last_used),
                    ] {
                        detail_line(
                            ui,
                            p,
                            key,
                            evidence.as_ref().map(|v| v.display_date()),
                            evidence.as_ref().map(|v| v.source),
                        );
                    }
                    w::caption(
                        ui,
                        p,
                        "A dash means no local evidence. Hover a date for its source.",
                    );
                    ui.add_space(5.);
                    ui.separator();
                    #[cfg(target_os = "linux")]
                    if item.action == apps::Action::Protected {
                        w::caption(ui, p, "Removal unavailable. Linux marks this package as essential or protected.");
                        return;
                    }
                    let (icon, tone) = if matches!(item.action, apps::Action::Steam(_)) {
                        (Icon::Apps, Tone::Normal)
                    } else {
                        (Icon::Trash, Tone::Danger)
                    };
                    if w::action(ui, p, icon, manage_label(item), tone).clicked() {
                        self.dialog = Some(Dialog::Manage(id));
                    }
                });
        });
    }
}
