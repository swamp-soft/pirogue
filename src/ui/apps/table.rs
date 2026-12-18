use super::*;

impl Apps {
    pub(super) fn list(&mut self, ui: &mut Ui, p: Paint, compact: bool, active: bool) {
        if self.ids.is_empty() {
            w::empty(
                ui,
                p,
                Icon::Search,
                "No matching apps",
                if matches!(self.scope, Filter::Measured | Filter::Difference) {
                    "Choose All apps and measure matching results first."
                } else {
                    "Try fewer words, change the filter or refresh the inventory."
                },
            );
            return;
        }
        let width = ui.available_width();
        let mut cols = vec![Sort::Size, Sort::Last];
        if width >= 655. {
            cols.push(Sort::Updated);
        }
        if width >= 795. {
            cols.push(Sort::First);
        }
        if width >= 930. {
            cols.push(Sort::Measured);
        }
        if self.order != Sort::Name && !cols.contains(&self.order) {
            cols.pop();
            cols.push(self.order);
        }
        let col_width = if width < 625. { 102. } else { 113. };
        let split = width - 14. - col_width * cols.len() as f32;
        ui.spacing_mut().item_spacing = vec2(0., 0.);
        let (r, _) = ui.allocate_exact_size(vec2(width, 34.), egui::Sense::hover());
        ui.painter().rect_filled(r, 6., p.raised);
        for (idx, &by) in std::iter::once(&Sort::Name).chain(&cols).enumerate() {
            let (x, wid) = if idx == 0 {
                (10., split - 10.)
            } else {
                (split + (idx - 1) as f32 * col_width, col_width)
            };
            let cell = Rect::from_min_size(r.min + vec2(x, 0.), vec2(wid, r.height()));
            let active = by == self.order;
            let color = if active { p.accent } else { p.secondary };
            let label = match by {
                Sort::Updated => "Updated",
                Sort::First => "First install",
                Sort::Name => "Application",
                _ => by.label(),
            };
            w::cell(ui, cell, label, strong(12.5), color);
            if active {
                draw(
                    ui.painter(),
                    if self.ascending { Icon::Up } else { Icon::Down },
                    cell.left_center()
                        + vec2(
                            ui.painter()
                                .layout_no_wrap(label.to_string(), strong(12.5), color)
                                .size()
                                .x
                                + 13.,
                            0.,
                        ),
                    13.,
                    color,
                );
            }
            let resp = ui
                .interact(cell, ui.scope_id().with(idx), egui::Sense::click())
                .on_hover_cursor(egui::CursorIcon::PointingHand);
            if resp.clicked() {
                self.set_order(by);
            }
            resp.on_hover_text(match by {
                Sort::Gap => "Measured bytes minus reported size. Sorted by absolute difference.",
                Sort::Size=>"Measured allocation when complete, otherwise the reported size.",
                Sort::Last=>"Most recent activity in available local records. A blank is unknown.",
                Sort::First=>"Earliest retained installation record. This can be newer than the original install.",
                Sort::Updated=>"Install or update date supplied by the installer or package manager.",
                _=>by.label(),
            });
        }
        ui.add_space(4.);
        let h = 52.;
        let mut scroll = egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .id_salt("programs");
        if std::mem::take(&mut self.reset_scroll) {
            scroll = scroll.vertical_scroll_offset(0.);
        }
        let nav = if active && !ui.ctx().egui_wants_keyboard_input() {
            ui.input(|i| {
                if i.key_pressed(egui::Key::ArrowDown) {
                    1
                } else if i.key_pressed(egui::Key::ArrowUp) {
                    -1
                } else {
                    0
                }
            })
        } else {
            0
        };
        if active
            && compact
            && !ui.ctx().egui_wants_keyboard_input()
            && ui.input(|i| i.key_pressed(egui::Key::Enter))
        {
            self.detail = true;
        }
        if nav != 0 {
            let row = self
                .selected
                .and_then(|id| self.ids.iter().position(|v| *v == id))
                .unwrap_or(0);
            let target = row.saturating_add_signed(nav).min(self.ids.len() - 1);
            self.selected = Some(self.ids[target]);
            scroll = scroll
                .vertical_scroll_offset((target as f32 * h - ui.available_height() * 0.45).max(0.));
        }
        scroll.show_rows(ui, h, self.ids.len(), |ui, range| {
            for index in range {
                let id = self.ids[index];
                let item = &self.data.programs[id];
                let (r, response) = w::row(ui, h);
                let row = r.shrink2(vec2(0., 1.));
                w::row_fill(ui, p, row, &response, self.selected == Some(id));
                let x = row.left();
                let y = row.center().y;
                icon_tile(ui, p, pos2(x + 26., y), item, 32.);
                let name = Rect::from_min_size(pos2(x + 52., y - 19.), vec2(split - 62., 20.));
                let clipped = w::cell(ui, name, &item.name, strong(14.), p.text);
                let subtitle = if item.publisher.is_empty() {
                    item.source.to_owned()
                } else {
                    item.publisher.clone()
                };
                w::cell(
                    ui,
                    name.translate(vec2(0., 18.)),
                    &subtitle,
                    sans(12.),
                    p.quiet,
                );
                for (j, &by) in cols.iter().enumerate() {
                    let cell = Rect::from_min_size(
                        pos2(x + split + col_width * j as f32, row.top()),
                        vec2(col_width - 4., h),
                    );
                    let (value, fg) = column(item, by, p);
                    let size_bar = by == Sort::Size && item.size().is_some_and(|n| n > 0);
                    if size_bar {
                        let fraction = item.size().unwrap_or(0) as f32 / self.largest as f32;
                        let r = Rect::from_min_size(
                            pos2(cell.left(), cell.center().y + 9.),
                            vec2(cell.width() - 21., 3.),
                        );
                        ui.painter().rect_filled(r, 2., p.line);
                        ui.painter().rect_filled(
                            Rect::from_min_size(r.min, vec2((fraction * r.width()).max(1.), 3.)),
                            2.,
                            p.accent,
                        );
                    }
                    w::cell(
                        ui,
                        cell.translate(vec2(0., if size_bar { -4. } else { 0. })),
                        &value,
                        sans(13.),
                        fg,
                    );
                }
                if self.measuring == Some(id) {
                    ui.put(
                        Rect::from_center_size(pos2(x + split - 13., y), vec2(16., 16.)),
                        egui::Spinner::new().size(13.).color(p.accent),
                    );
                }
                if response.clicked() {
                    self.selected = Some(id);
                    self.detail = compact;
                }
                if clipped {
                    response.on_hover_text(&item.name);
                }
            }
        });
    }
}

fn column(item: &Program, by: Sort, p: Paint) -> (String, Color32) {
    let val = match by {
        Sort::Name => Some(item.name.clone()),
        Sort::Publisher => (!item.publisher.is_empty()).then(|| item.publisher.clone()),
        Sort::Gap => gap(item),
        Sort::Size => item.size().map(bytes),
        Sort::Measured => item
            .measured
            .as_ref()
            .map(|m| format!("{}{}", if m.partial { "~" } else { "" }, bytes(m.allocated))),
        Sort::First => item.first_install.as_ref().map(|e| e.display_date()),
        Sort::Updated => item.updated.as_ref().map(|e| e.display_date()),
        Sort::Last => item.last_used.as_ref().map(|e| e.display_date()),
    };
    match val {
        Some(v)
            if matches!(by, Sort::Measured | Sort::Size)
                && item.measured.as_ref().is_some_and(|m| !m.partial) =>
        {
            (v, p.accent)
        }
        Some(v) if by == Sort::Gap && Filter::Difference.matches(item, 0) => (v, p.amber),
        Some(v) => (v, p.secondary),
        None => ("—".into(), p.quiet),
    }
}
