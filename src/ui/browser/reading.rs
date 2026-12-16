//! Keep text costs tied to the viewport. Paragraph heights are estimated on
//! resize and refined only for visible material. Source rows are fixed height.
use crate::ui::{
    style::{Paint, mix, mono, sans, strong},
    widgets as w,
};
use eframe::egui::{
    self, Align2, Rect, RichText, Stroke, TextFormat, Ui, pos2, text::LayoutJob, vec2,
};
use pirogue::preview::{
    Source,
    document::{Block, Document, Style},
};

#[derive(Default)]
pub(super) struct Reading {
    pub target: Option<u64>,
    pub jump: bool,
    width: u32,
    zoom: u32,
    offsets: Vec<f32>,
    heights: Vec<f32>,
}

fn heading(level: u8) -> f32 {
    match level {
        1 => 30.,
        2 => 21.,
        3 => 18.,
        _ => 16.,
    }
}
fn paragraph(block: &Block, p: Paint, zoom: f32, width: f32) -> LayoutJob {
    let mut job = LayoutJob::default();
    job.wrap.max_width = width;
    job.wrap.break_anywhere = false;
    for run in &block.content {
        let f = run.format;
        let pre = block.style == Style::Pre;
        let (font, color) = match block.style {
            Style::Heading(n) => (strong(heading(n) * zoom), p.text),
            _ if pre || f.code => (mono(14. * zoom), p.accent),
            _ if f.bold => (strong(16. * zoom), p.text),
            _ => (
                sans(16. * zoom),
                if block.style == Style::Quote {
                    p.secondary
                } else {
                    p.text
                },
            ),
        };
        let fmt = TextFormat {
            font_id: font,
            color: if f.link { p.blue } else { color },
            background: if f.code {
                p.raised
            } else {
                egui::Color32::TRANSPARENT
            },
            strikethrough: if f.strike {
                Stroke::new(1_f32, p.secondary)
            } else {
                Stroke::NONE
            },
            italics: f.italic || block.style == Style::Quote,
            ..Default::default()
        };
        job.append(&run.text, 0., fmt);
    }
    job
}
fn table(
    ui: &mut Ui,
    p: Paint,
    b: &Block,
    pos: egui::Pos2,
    width: f32,
    zoom: f32,
    row: usize,
) -> f32 {
    let cols = b.cells.len().max(1);
    let per_row = cols.min((width / (90. * zoom)).floor().max(1.) as usize);
    let cell_width = width / per_row as f32;
    let font = if b.table_header {
        strong(14. * zoom)
    } else {
        sans(14. * zoom)
    };
    let fg = if b.table_header { p.text } else { p.secondary };
    let mut y = pos.y;
    for (group, cells) in b.cells.chunks(per_row).enumerate() {
        let galleys = cells
            .iter()
            .map(|s| {
                ui.painter()
                    .layout(s.to_owned(), font.clone(), fg, (cell_width - 18.).max(12.))
            })
            .collect::<Vec<_>>();
        let h = galleys.iter().map(|g| g.size().y).fold(15_f32, f32::max) + 12.;
        let band = Rect::from_min_size(pos2(pos.x, y), vec2(width, h));
        if b.table_header {
            ui.painter().rect_filled(band, 4., p.raised);
        }
        ui.painter()
            .hline(band.x_range(), band.bottom(), Stroke::new(1_f32, p.line));
        for (j, galley) in galleys.into_iter().enumerate() {
            let cell = Rect::from_min_size(
                pos2(pos.x + cell_width * j as f32 + 8., y + 6.),
                vec2(cell_width - 16., h - 10.),
            );
            let mut child = w::area(ui, &format!("table-{row}-{group}-{j}"), cell);
            child.add(egui::Label::new(galley).selectable(true));
        }
        y += h;
    }
    y - pos.y
}
impl Reading {
    pub fn new() -> Self {
        Self {
            jump: true,
            ..Default::default()
        }
    }
    pub fn document(&mut self, ui: &mut Ui, p: Paint, doc: &Document, zoom: f32) {
        let mut scroller = egui::ScrollArea::vertical().id_salt("reader");
        if std::mem::take(&mut self.jump) {
            scroller = scroller.vertical_scroll_offset(0.);
        }
        scroller
            .auto_shrink([false, false])
            .show_viewport(ui, |ui, vp| {
                let available = (ui.available_width() - 30.).max(64.);
                let width = available.min(840. * zoom);
                let left = ui.min_rect().left() + (ui.available_width() - width) * 0.5;
                let top = ui.min_rect().top() + 12.;
                if self.heights.len() != doc.blocks.len()
                    || self.width != width as u32
                    || self.zoom != zoom.to_bits()
                {
                    self.heights = doc
                        .blocks
                        .iter()
                        .map(|b| {
                            let len = b.content.iter().map(|r| r.text.len()).sum::<usize>();
                            let rows = (len as f32 * 7. * zoom / width).ceil().max(1.);
                            (rows * 21.
                                + if matches!(b.style, Style::Heading(_) | Style::Pre) {
                                    27.
                                } else {
                                    12.
                                })
                                * zoom
                        })
                        .collect();
                    self.width = width as u32;
                    self.zoom = zoom.to_bits();
                    self.reindex();
                }
                let start = self
                    .offsets
                    .partition_point(|y| *y < vp.top() - 12.)
                    .saturating_sub(1);
                let mut y = self.offsets.get(start).copied().unwrap_or(0.);
                let mut changed = false;
                for (i, block) in doc.blocks.iter().enumerate().skip(start) {
                    if y > vp.bottom() + 48. {
                        break;
                    }
                    let rule = block.style == Style::Rule;
                    let pre = block.style == Style::Pre;
                    let quote = block.style == Style::Quote;
                    let heading = matches!(block.style, Style::Heading(_));
                    let extra = if heading && i > 0 { 9. } else { 0. };
                    let inset = if pre || quote { 14. } else { 0. };
                    let pad = if pre { 12. } else { 0. };
                    let mut h = 18.;
                    if block.style == Style::Table {
                        h = table(ui, p, block, pos2(left, top + y), width, zoom, i);
                    } else if rule {
                        ui.painter().hline(
                            left..=left + width,
                            top + y + 3.,
                            Stroke::new(1_f32, p.line),
                        );
                    } else {
                        let job = paragraph(block, p, zoom, width - 2. * inset);
                        let galley = ui.painter().layout_job(job);
                        let pos = pos2(left, top + y + extra);
                        let size = vec2(width, galley.size().y + 2. * pad);
                        let r = Rect::from_min_size(pos, size);
                        if pre {
                            ui.painter().rect_filled(r, 7., p.base);
                        }
                        if quote {
                            ui.painter().rect_filled(
                                Rect::from_min_size(pos, vec2(3., size.y)),
                                2.,
                                p.accent,
                            );
                        }
                        let mut row =
                            w::area(ui, &format!("paragraph-{i}"), r.shrink2(vec2(inset, pad)));
                        row.add(egui::Label::new(galley).selectable(true));
                        h = size.y
                            + extra
                            + match block.style {
                                Style::Bullet => 6.,
                                Style::Table => 5.,
                                _ => 13.,
                            } * zoom;
                    }
                    if (self.heights[i] - h).abs() > 0.1 {
                        self.heights[i] = h;
                        changed = true;
                    }
                    y += h;
                }
                if changed {
                    self.reindex();
                    ui.ctx().request_repaint();
                }
                ui.set_min_height(self.offsets.last().copied().unwrap_or(0.) + 24.);
            });
    }
    fn reindex(&mut self) {
        self.offsets.clear();
        self.offsets.push(0.);
        let mut y = 0.;
        for &h in &self.heights {
            y += h;
            self.offsets.push(y);
        }
    }
    pub fn source(&mut self, ui: &mut Ui, p: Paint, text: &Source, zoom: f32) {
        if text.lines.is_empty() {
            w::caption(ui, p, "Empty file");
            return;
        }
        let font = mono(14. * zoom);
        let row = ui.fonts_mut(|f| f.row_height(&font)).ceil() + 4.;
        let gutter = if text.hex {
            8.
        } else {
            ((text.first + text.lines.len() as u64).ilog10() as f32 + 1.) * font.size * 0.68 + 24.
        };
        let mut scroller = egui::ScrollArea::both()
            .id_salt("source")
            .auto_shrink([false, false]);
        if std::mem::take(&mut self.jump) {
            let line = self.target.unwrap_or(text.first);
            let offset = line.saturating_sub(text.first) as f32 * row;
            scroller =
                scroller.scroll_offset(vec2(0., (offset - ui.available_height() * 0.32).max(0.)));
        }
        ui.spacing_mut().item_spacing = egui::Vec2::ZERO;
        let w = ui.available_width();
        scroller.show_rows(ui, row, text.lines.len(), |ui, range| {
            for i in range {
                let n = text.first + i as u64;
                let selected = self.target == Some(n);
                let origin = ui.next_widget_position();
                let r = Rect::from_min_size(origin, vec2(w, row));
                if selected {
                    ui.painter()
                        .rect_filled(r, 3., mix(p.surface, p.accent, 0.14));
                }
                if !text.hex {
                    ui.painter().text(
                        pos2(origin.x + gutter - 14., r.center().y),
                        Align2::RIGHT_CENTER,
                        n.to_string(),
                        mono(12. * zoom),
                        if selected { p.accent } else { p.quiet },
                    );
                }
                let color = if selected {
                    p.accent
                } else if text.hex {
                    p.secondary
                } else {
                    p.text
                };
                ui.horizontal(|ui| {
                    ui.set_height(row);
                    ui.add_space(gutter);
                    ui.add(
                        egui::Label::new(
                            RichText::new(&text.lines[i])
                                .font(font.clone())
                                .color(color),
                        )
                        .extend()
                        .selectable(true),
                    );
                });
            }
        });
    }
}
