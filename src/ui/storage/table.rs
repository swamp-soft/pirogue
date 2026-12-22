use super::{Icon, Id, Intent, Kind, Mode, Paint, Scan, Storage, Tone, map, w};
use crate::ui::{
    icon::draw,
    style::{mix, sans, strong},
};
use eframe::egui::{self, Rect, Sense, Stroke, StrokeKind, Ui, pos2, vec2};
use pirogue::{
    disk::Metric,
    files::{bytes, counted, date, label},
};

impl Storage {
    pub(super) fn table(
        &mut self,
        ui: &mut Ui,
        p: Paint,
        tree: &Scan,
        intent: &mut Option<Intent>,
    ) {
        let width = ui.available_width();
        let mode = self.filter.mode;
        let is_types = mode == Mode::Types;
        let is_dup = mode == Mode::Duplicates;
        let measure = self.filter.metric;
        let size_name = if measure == Metric::Logical {
            "Logical"
        } else {
            "On disk"
        };
        let third = if is_dup {
            "Group"
        } else if is_types {
            "Files"
        } else if mode == Mode::Map {
            "Details"
        } else {
            "Modified"
        };
        let labels = [
            if is_types { "Extension" } else { "Name" },
            size_name,
            third,
        ];
        let thirds = width > 456.;
        let (r, _) = ui.allocate_exact_size(vec2(width, 29.), Sense::hover());
        ui.painter().rect_filled(r, 5., p.raised);
        let split = width - if thirds { 214. } else { 116. };
        for (i, &text) in labels.iter().enumerate().take(if thirds { 3 } else { 2 }) {
            let offset = [11., split, split + 105.][i];
            w::cell(
                ui,
                Rect::from_min_size(r.min + vec2(offset, 0.), vec2(100., r.height())),
                text,
                strong(12.5),
                p.secondary,
            );
        }
        let row_height = if mode == Mode::Map || is_types {
            39.
        } else {
            50.
        };
        let count = match mode {
            Mode::Types => self.rows.types.len(),
            Mode::Duplicates => self.rows.dupe_rows.len(),
            _ => self.rows.ids.len(),
        };
        let mut select = None;
        let mut pick = None;
        let mut enter = None;
        let mut ext = None;
        let bottom = if self.selection.is_some() { 40. } else { 0. };
        let mut scroll = egui::ScrollArea::vertical()
            .id_salt("indexed")
            .max_height((ui.available_height() - bottom).max(25.))
            .auto_shrink([false, false]);
        if std::mem::take(&mut self.reset_scroll) {
            scroll = scroll.vertical_scroll_offset(0.);
        }
        ui.spacing_mut().item_spacing.y = 0.;
        scroll.show_rows(ui, row_height, count, |ui, range| {
            for idx in range {
                let (r, response) = w::row(ui, row_height);
                let y = r.center().y;
                let x = r.left();
                let amount = Rect::from_min_size(pos2(x + split, r.top()), vec2(100., r.height()));
                let last = amount.translate(vec2(105., 0.));
                let dot = pos2(x + 14., y);
                if is_types {
                    let t = &self.rows.types[idx];
                    let c = map::color(p, idx as Id);
                    w::row_fill(ui, p, r, &response, false);
                    let width = (split - 45.) * (t.size as f32 / self.rows.total.max(1) as f32);
                    ui.painter().rect_filled(
                        Rect::from_min_size(pos2(x + 33., y + 10.), vec2(width, 3.)),
                        2.,
                        c,
                    );
                    ui.painter().circle_filled(dot, 4., c);
                    w::cell(
                        ui,
                        Rect::from_min_size(
                            pos2(x + 33., r.top() - 2.),
                            vec2(split - 42., r.height()),
                        ),
                        &t.name(),
                        strong(13.5),
                        p.text,
                    );
                    w::cell(ui, amount, &bytes(t.size), sans(13.), p.text);
                    if thirds {
                        w::cell(ui, last, &t.count.to_string(), sans(13.), p.secondary);
                    }
                    if response.clicked() {
                        ext = Some(t.extension.clone());
                    }
                    continue;
                }
                let (group, id) = if is_dup {
                    self.rows.dupe_rows[idx]
                } else {
                    (0, self.rows.ids[idx])
                };
                let node = tree.node(id);
                let dir = node.kind == Kind::Directory;
                let alias = node.kind == Kind::Alias;
                let checked = self.picked.contains(&id);
                w::row_fill(
                    ui,
                    p,
                    r.shrink2(vec2(0., 1.)),
                    &response,
                    self.selection == Some(id),
                );
                let tint = map::color(p, if is_dup { group as Id } else { id });
                if dir {
                    draw(ui.painter(), Icon::Folder, dot, 17., tint);
                } else if !alias {
                    let box_rect = Rect::from_center_size(dot, vec2(15., 15.));
                    let check = ui.interact(
                        box_rect.expand(4.),
                        ui.scope_id().with(("select", id)),
                        Sense::click(),
                    );
                    let edge = if checked || check.hovered() {
                        p.accent
                    } else {
                        p.quiet
                    };
                    ui.painter().rect(
                        box_rect,
                        3.,
                        if checked { p.accent } else { p.base },
                        Stroke::new(1_f32, edge),
                        StrokeKind::Inside,
                    );
                    if checked {
                        draw(ui.painter(), Icon::Check, dot, 14., p.base);
                    }
                    if check
                        .on_hover_text("Include this file in the cleanup review")
                        .clicked()
                    {
                        pick = Some(id);
                    }
                } else {
                    draw(ui.painter(), Icon::Copy, dot, 15., p.quiet);
                }
                let wide = mode != Mode::Map;
                let center = if wide { y - 9. } else { y };
                let text_box =
                    Rect::from_min_size(pos2(x + 31., center - 11.), vec2(split - 42., 22.));
                let name = label(node.name());
                if !wide && !dir {
                    ui.painter().rect_filled(
                        Rect::from_min_size(pos2(x + 31., y + 12.), vec2(18., 2.)),
                        1.,
                        tint,
                    );
                }
                w::cell(ui, text_box, &name, strong(13.), p.text);
                if wide {
                    let parent = node
                        .parent()
                        .map(|id| label(&tree.path(id)))
                        .unwrap_or_default();
                    w::cell(
                        ui,
                        text_box.translate(vec2(0., 18.)),
                        &parent,
                        sans(12.),
                        p.quiet,
                    );
                }
                let size = if alias {
                    "Hard link".into()
                } else {
                    format!(
                        "{}{}",
                        if node.partial { "~" } else { "" },
                        bytes(node.bytes(measure))
                    )
                };
                w::cell(
                    ui,
                    amount,
                    &size,
                    sans(13.),
                    if node.partial { p.amber } else { p.secondary },
                );
                if thirds {
                    let text = if is_dup {
                        format!("#{}", group + 1)
                    } else if dir {
                        counted(node.files, "file", "files")
                    } else {
                        date(node.modified())
                    };
                    w::cell(
                        ui,
                        last,
                        &text,
                        sans(12.5),
                        if is_dup { tint } else { p.quiet },
                    );
                }
                if response.clicked() {
                    if dir {
                        enter = Some(id)
                    } else {
                        select = Some(id)
                    }
                }
                if response.double_clicked() && !dir {
                    *intent = Some(Intent::Open(tree.path(id), None));
                }
                let response = response.on_hover_ui(|ui| {
                    ui.label(label(&tree.path(id)));
                    if alias {
                        w::caption(ui, p, "An additional name for a file already counted.");
                    } else {
                        w::caption(
                            ui,
                            p,
                            format!(
                                "{} allocated  ·  {} logical",
                                bytes(node.bytes(Metric::Allocated)),
                                bytes(node.bytes(Metric::Logical))
                            ),
                        );
                    }
                    if is_dup
                        && let Some(set) = &self.dupes
                        && let Some(g) = set.groups.get(group)
                    {
                        ui.colored_label(
                            mix(p.secondary, p.accent, 0.5),
                            format!(
                                "{} exact copies  ·  BLAKE3 {}",
                                g.files
                                    .iter()
                                    .filter(|&&f| tree.node(f).kind == Kind::File)
                                    .count(),
                                &g.blake3[..16]
                            ),
                        );
                    }
                });
                response.context_menu(|ui| {
                    if dir && ui.button("Open folder").clicked() {
                        enter = Some(id);
                        ui.close();
                    }
                    if !dir && ui.button("Preview").clicked() {
                        *intent = Some(Intent::Open(tree.path(id), None));
                        ui.close();
                    }
                    if !alias
                        && !dir
                        && ui
                            .button(if checked {
                                "Remove from review"
                            } else {
                                "Select for review"
                            })
                            .clicked()
                    {
                        pick = Some(id);
                        ui.close();
                    }
                    if ui.button("Copy path").clicked() {
                        if let Some(path) = tree.path(id).to_str() {
                            crate::ui::copy::text(ui.ctx(), path.to_string());
                        }
                        ui.close();
                    }
                    if ui.button("Browse here").clicked() {
                        *intent = Some(Intent::Browse(tree.path(if dir {
                            id
                        } else {
                            node.parent().unwrap_or(0)
                        })));
                        ui.close();
                    }
                });
            }
        });
        if let Some(id) = self.selection {
            ui.add_space(7.);
            ui.horizontal(|ui| {
                if w::tool(ui, p, Icon::Close, "Clear file focus").clicked() {
                    self.selection = None;
                }
                if w::action(ui, p, Icon::File, "Preview", Tone::Normal).clicked() {
                    *intent = Some(Intent::Open(tree.path(id), None));
                }
                if tree.node(id).kind == Kind::File
                    && w::action(
                        ui,
                        p,
                        Icon::Check,
                        if self.picked.contains(&id) {
                            "Deselect"
                        } else {
                            "Select"
                        },
                        Tone::Quiet,
                    )
                    .clicked()
                {
                    pick = Some(id);
                }
                w::ellipsis(ui, &label(tree.node(id).name()), sans(13.), p.secondary);
            });
        }
        if let Some(id) = enter {
            self.enter(id);
        }
        if let Some(id) = select {
            self.selection = Some(id);
        }
        if let Some(id) = pick {
            self.toggle(id);
        }
        if let Some(ext) = ext {
            self.filter.mode = Mode::Largest;
            self.filter.extension = Some(ext);
            self.rebuild();
        }
    }
}
