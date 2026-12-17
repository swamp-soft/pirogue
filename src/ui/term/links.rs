//! Ctrl+click a file path in any program's output to open it in Files.
//! Detection is pure; the disk and process lookups run on a worker so a slow
//! drive never stalls painting.
use super::Tab;
use eframe::egui::{self, Pos2, Rect, Stroke, Vec2};
use pirogue::{
    files::label,
    job::Job,
    terminal::{
        links::{self, Candidate, Target},
        working_dirs,
    },
};
use std::{path::PathBuf, time::Duration};

type Found = Option<(Candidate, Target)>;

#[derive(Default)]
pub(super) struct Links {
    /// The row and candidates being resolved or last resolved under the pointer.
    key: Option<(usize, Vec<Candidate>)>,
    job: Option<Job<Found>>,
    found: Option<(usize, Candidate, Target)>,
    /// A link the user opened, waiting for the workbench to take it.
    pub open: Option<Target>,
}

impl Links {
    pub(super) fn clear(&mut self) {
        self.key = None;
        self.job = None;
        self.found = None;
    }
    /// The resolved link at a cell, if the pointer is over one.
    pub fn at(&self, row: usize, col: usize) -> Option<&Target> {
        self.found
            .as_ref()
            .filter(|(r, c, _)| *r == row && (c.start..c.end).contains(&col))
            .map(|(_, _, t)| t)
    }
}

impl Tab {
    /// Track the path under the pointer. `cell` is `None` when the pointer is elsewhere.
    pub(super) fn hover_link(&mut self, ctx: &egui::Context, cell: Option<(usize, usize)>) {
        if let Some(result) = Job::poll(&mut self.links.job) {
            self.links.found = match (result, &self.links.key) {
                (Ok(Some((c, t))), Some((row, _))) => Some((*row, c, t)),
                _ => None,
            };
        }
        let Some((row, col)) = cell else {
            self.links.clear();
            return;
        };
        let Some(line) = self.term.display.lines.get(row) else {
            self.links.clear();
            return;
        };
        let candidates = links::candidates(line, col);
        if candidates.is_empty() {
            self.links.clear();
            return;
        }
        if self
            .links
            .key
            .as_ref()
            .is_some_and(|(r, c)| *r == row && *c == candidates)
        {
            if self.links.job.is_some() {
                ctx.request_repaint_after(Duration::from_millis(30));
            }
            return;
        }
        self.links.found = None;
        self.links.key = Some((row, candidates.clone()));
        let pid = self.term.child_pid();
        let root: PathBuf = self.root.clone();
        self.links.job = Some(Job::start("terminal-link", move |_| {
            let mut bases = working_dirs(pid);
            if !bases.contains(&root) {
                bases.push(root);
            }
            Ok(links::resolve(&candidates, &bases))
        }));
        ctx.request_repaint_after(Duration::from_millis(30));
    }

    /// Underline the link under the pointer and say what Ctrl+click opens.
    pub(super) fn paint_link(
        &self,
        ui: &egui::Ui,
        painter: &egui::Painter,
        response: &egui::Response,
        rect: Rect,
        cell: Vec2,
        color: egui::Color32,
    ) {
        let Some((row, c, target)) = &self.links.found else {
            return;
        };
        let y = rect.top() + (*row as f32 + 1.) * cell.y - 1.5;
        let x = |col: usize| rect.left() + col as f32 * cell.x;
        painter.hline(x(c.start)..=x(c.end), y, Stroke::new(1_f32, color));
        let held = ui.input(|i| opens(&i.modifiers));
        if held {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        let what = if target.folder { "folder" } else { "file" };
        let key = if cfg!(target_os = "macos") {
            "Cmd"
        } else {
            "Ctrl"
        };
        let line = target
            .line
            .map_or_else(String::new, |n| format!(", line {n}"));
        response.clone().on_hover_text_at_pointer(format!(
            "{key}+click to open this {what} in Files\n{}{line}",
            label(&target.path)
        ));
    }
}

/// Cmd+click on a Mac, where Ctrl+click is a secondary click; Ctrl+click elsewhere.
pub(super) fn opens(m: &egui::Modifiers) -> bool {
    if cfg!(target_os = "macos") {
        m.mac_cmd
    } else {
        m.ctrl
    }
}

/// Cell under a pointer position, or `None` outside the grid.
pub(super) fn cell_at(
    rect: Rect,
    cell: Vec2,
    rows: usize,
    cols: usize,
    at: Pos2,
) -> Option<(usize, usize)> {
    if !rect.contains(at) {
        return None;
    }
    let col = ((at.x - rect.left()) / cell.x) as usize;
    let row = ((at.y - rect.top()) / cell.y) as usize;
    (row < rows && col < cols).then_some((row, col))
}
