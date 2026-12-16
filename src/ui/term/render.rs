//! Fixed-cell GPU text. Each dirty line becomes one cached egui text mesh.
//! Keep atlas coordinates in texels until egui tessellates the frame, so a
//! texture allocation later in the frame cannot invalidate our normalized UVs.
use crate::ui::style::{Paint, Theme, mix, mono};
use alacritty_terminal::{
    term::cell::Flags,
    vte::ansi::{CursorShape, NamedColor, Rgb},
};
use eframe::egui::{
    Color32, FontFamily, FontId, Galley, Mesh, Painter, Pos2, Rect, Stroke, StrokeKind, Vec2, pos2,
    vec2,
};
use pirogue::terminal::{Display, Palette, Size};
use std::{collections::HashMap, sync::Arc};

fn color(rgb: Rgb) -> Color32 {
    Color32::from_rgb(rgb.r, rgb.g, rgb.b)
}

pub fn dimensions(painter: &Painter, rect: Rect, points: f32) -> (Size, Vec2) {
    let scale = painter.ctx().pixels_per_point();
    let metrics = painter.layout_no_wrap("M".into(), mono(points), Color32::WHITE);
    let width = (metrics.size().x * scale).round().max(5.);
    let height = (metrics.size().y * scale * 1.07).ceil().max(10.);
    let cell = vec2(width, height) / scale;
    let size = Size::new(
        (rect.width() / cell.x) as u16,
        (rect.height() / cell.y) as u16,
        width as u16,
        height as u16,
    );
    (size, cell)
}

#[derive(Default)]
pub(super) struct Renderer {
    // The cached marker also detects texture atlas rebuilds after font,
    // scale or monitor changes, including while a tab was hidden.
    marker: Option<Arc<Galley>>,
    theme: Option<Theme>,
    columns: usize,
    glyphs: HashMap<(char, bool), Arc<Galley>>,
    rows: Vec<Option<Arc<Galley>>>,
}

pub(super) struct Grid<'a> {
    pub painter: &'a Painter,
    pub cell: Vec2,
    pub rect: Rect,
    pub points: f32,
    pub p: Paint,
    pub palette: &'a Palette,
}

impl Renderer {
    pub fn show(&mut self, g: &Grid<'_>, d: &mut Display, focused: bool) {
        let marker = g
            .painter
            .layout_no_wrap("M".into(), mono(g.points), Color32::WHITE);
        let cols = d.lines.first().map_or(0, Vec::len);
        if self
            .marker
            .as_ref()
            .is_none_or(|a| !Arc::ptr_eq(a, &marker))
            || self.theme != Some(g.p.name)
            || self.columns != cols
            || self.glyphs.len() > 4096
        {
            self.glyphs.clear();
            self.rows.clear();
            self.theme = Some(g.p.name);
            self.columns = cols;
            self.marker = Some(marker.clone());
        }
        self.rows.resize(d.lines.len(), None);
        let background = color(g.palette.get(&d.colors, NamedColor::Background as usize));
        g.painter.rect_filled(g.rect, 0, background);
        for r in 0..d.lines.len() {
            if d.changed[r] || self.rows[r].is_none() {
                self.rows[r] = Some(self.line(g, d, r, background, &marker));
                d.changed[r] = false;
            }
            if let Some(row) = &self.rows[r]
                && row.num_vertices != 0
            {
                g.painter.galley(
                    g.rect.min + vec2(0., g.cell.y * r as f32),
                    row.clone(),
                    g.p.text,
                );
            }
        }
        if let Some((row, col, shape)) = d.cursor {
            let ink = color(g.palette.get(&d.colors, NamedColor::Cursor as usize));
            let r = Rect::from_min_size(
                g.rect.min + vec2(col as f32 * g.cell.x, row as f32 * g.cell.y),
                g.cell,
            );
            match if focused {
                shape
            } else {
                CursorShape::HollowBlock
            } {
                CursorShape::Underline => {
                    g.painter.rect_filled(
                        Rect::from_min_max(pos2(r.left(), r.bottom() - 2.), r.max),
                        0,
                        ink,
                    );
                }
                CursorShape::Beam => {
                    g.painter
                        .rect_filled(Rect::from_min_size(r.min, vec2(2., g.cell.y)), 0, ink);
                }
                CursorShape::Block | CursorShape::HollowBlock => {
                    if focused && shape == CursorShape::Block {
                        g.painter.rect_filled(r, 0, ink.gamma_multiply(0.38));
                    }
                    g.painter
                        .rect_stroke(r, 0, Stroke::new(1.25_f32, ink), StrokeKind::Inside);
                }
                CursorShape::Hidden => (),
            }
        }
    }

    fn line(
        &mut self,
        g: &Grid<'_>,
        d: &Display,
        r: usize,
        bg: Color32,
        marker: &Arc<Galley>,
    ) -> Arc<Galley> {
        let row = &d.lines[r];
        let mut mesh = Mesh::default();
        let size = vec2(g.cell.x * row.len() as f32, g.cell.y);
        let mut start = 0;
        let mut last = bg;
        let mut n = 0;
        for (c, cell) in row.iter().enumerate() {
            let mut fill = if cell.flags.contains(Flags::INVERSE) {
                color(g.palette.resolve(&d.colors, cell.fg, cell.flags))
            } else {
                color(g.palette.resolve(&d.colors, cell.bg, Flags::empty()))
            };
            if d.selected(r, c) {
                fill = mix(g.p.base, g.p.accent, 0.36);
            }
            if fill != last {
                if last != bg {
                    run(&mut mesh, g.cell, last, start, c);
                }
                last = fill;
                start = c;
            }
            if !cell.c.is_whitespace() {
                n += 1;
            }
        }
        if last != bg {
            run(&mut mesh, g.cell, last, start, row.len());
        }
        let index_start = mesh.indices.len();
        let vertex_start = mesh.vertices.len();
        mesh.reserve_vertices(4 * n);
        mesh.reserve_triangles(2 * n);
        for (c, cell) in row.iter().enumerate() {
            let flags = cell.flags;
            if flags.intersects(
                Flags::HIDDEN | Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER,
            ) || (cell.c == ' ' && !flags.intersects(Flags::ALL_UNDERLINES | Flags::STRIKEOUT))
            {
                continue;
            }
            let fg = if d.selected(r, c) {
                g.p.text
            } else if flags.contains(Flags::INVERSE) {
                color(g.palette.resolve(&d.colors, cell.bg, Flags::empty()))
            } else {
                color(g.palette.resolve(&d.colors, cell.fg, flags))
            };
            let span = if flags.contains(Flags::WIDE_CHAR) {
                2.
            } else {
                1.
            };
            let cell_rect = Rect::from_min_size(
                pos2(c as f32 * g.cell.x, 0.),
                vec2(g.cell.x * span, g.cell.y),
            );
            if cell.c != ' ' && !block(&mut mesh, cell_rect, cell.c, fg) {
                let style = Glyph {
                    bounds: cell_rect,
                    flags,
                    fg,
                };
                self.glyph(&mut mesh, g, cell.c, &style);
                if let Some(marks) = cell.zerowidth() {
                    for &mark in marks.iter().take(12) {
                        if !pirogue::files::unsafe_char(mark)
                            && !matches!(mark, '\u{fe0e}' | '\u{fe0f}')
                        {
                            self.glyph(&mut mesh, g, mark, &style);
                        }
                    }
                }
            }
            if flags.intersects(Flags::STRIKEOUT | Flags::ALL_UNDERLINES) {
                let line = |mesh: &mut Mesh, y: f32| {
                    mesh.add_colored_rect(
                        Rect::from_min_size(pos2(cell_rect.left(), y), vec2(cell_rect.width(), 1.)),
                        fg,
                    )
                };
                if flags.contains(Flags::STRIKEOUT) {
                    line(&mut mesh, g.cell.y * 0.54);
                }
                if flags.intersects(Flags::ALL_UNDERLINES) {
                    line(&mut mesh, g.cell.y - 2.);
                }
                if flags.contains(Flags::DOUBLE_UNDERLINE) {
                    line(&mut mesh, g.cell.y - 4.);
                }
            }
        }
        let mut result = (**marker).clone();
        result.rect = Rect::from_min_size(Pos2::ZERO, size);
        result.mesh_bounds = result.rect;
        result.num_vertices = mesh.vertices.len();
        result.num_indices = mesh.indices.len();
        let placed = &mut result.rows[0];
        placed.pos = Pos2::ZERO;
        let row = Arc::make_mut(&mut placed.row);
        row.size = size;
        row.visuals.mesh_bounds = result.rect;
        row.visuals.glyph_index_start = index_start;
        row.visuals.glyph_vertex_range = vertex_start..result.num_vertices;
        row.visuals.mesh = mesh;
        Arc::new(result)
    }

    fn glyph(&mut self, mesh: &mut Mesh, g: &Grid<'_>, ch: char, style: &Glyph) {
        let bold = style.flags.contains(Flags::BOLD);
        let glyph = self.glyphs.entry((ch, bold)).or_insert_with(|| {
            let face = if bold {
                FontId::new(g.points, FontFamily::Name("bold-mono".into()))
            } else {
                mono(g.points)
            };
            g.painter
                .layout_no_wrap(ch.to_string(), face, Color32::WHITE)
        });
        let Some(row) = glyph.rows.first() else {
            return;
        };
        let scale = glyph.pixels_per_point;
        let shift = style.bounds.center().to_vec2() - glyph.size() / 2. + row.pos.to_vec2();
        let shift = (shift * scale).round() / scale;
        let m = &row.visuals.mesh;
        let offset = mesh.vertices.len() as u32;
        mesh.indices.extend(m.indices.iter().map(|&i| i + offset));
        mesh.vertices.extend(m.vertices.iter().map(|&v| {
            let mut out = v;
            out.pos += shift;
            if style.flags.contains(Flags::ITALIC) {
                out.pos.x += 0.14 * (g.cell.y * 0.64 - out.pos.y);
            }
            out.color = style.fg;
            out
        }));
    }
}

struct Glyph {
    bounds: Rect,
    flags: Flags,
    fg: Color32,
}
fn run(mesh: &mut Mesh, cell: Vec2, color: Color32, from: usize, to: usize) {
    mesh.add_colored_rect(
        Rect::from_min_max(
            pos2(from as f32 * cell.x, 0.),
            pos2(to as f32 * cell.x, cell.y),
        ),
        color,
    );
}

/// Keep block charts contiguous and Braille charts aligned even when system
/// fonts lack the corresponding symbols or use different metrics.
fn block(mesh: &mut Mesh, r: Rect, ch: char, color: Color32) -> bool {
    let mut rect = r;
    match ch {
        '\u{2581}'..='\u{2588}' => {
            rect.min.y = rect.bottom() - r.height() * (ch as u32 - 0x2580) as f32 / 8.
        }
        '\u{2589}'..='\u{258f}' => {
            rect.max.x = rect.left() + r.width() * (0x2590 - ch as u32) as f32 / 8.
        }
        '▀' => rect.max.y = r.center().y,
        '▐' => rect.min.x = r.center().x,
        '─' | '━' => {
            let thick = if ch == '─' { 1. } else { 2. };
            rect = Rect::from_min_size(
                pos2(r.left(), (r.center().y - thick * 0.5).floor()),
                vec2(r.width(), thick),
            );
        }
        '│' | '┃' => {
            let thick = if ch == '│' { 1. } else { 2. };
            rect = Rect::from_min_size(
                pos2((r.center().x - thick * 0.5).floor(), r.top()),
                vec2(thick, r.height()),
            );
        }
        '\u{2800}'..='\u{28ff}' => {
            let bits = ch as u32 - 0x2800;
            let sz = (r.width() / 4.).round().max(1.);
            for (i, (x, y)) in [
                (0, 0),
                (0, 1),
                (0, 2),
                (1, 0),
                (1, 1),
                (1, 2),
                (0, 3),
                (1, 3),
            ]
            .into_iter()
            .enumerate()
            {
                if bits & (1 << i) != 0 {
                    let at = r.min
                        + vec2(
                            (x as f32 + 0.5) * r.width() / 2.,
                            (y as f32 + 0.5) * r.height() / 4.,
                        );
                    mesh.add_colored_rect(Rect::from_center_size(at, Vec2::splat(sz)), color);
                }
            }
            return true;
        }
        _ => return false,
    }
    mesh.add_colored_rect(rect, color);
    true
}
