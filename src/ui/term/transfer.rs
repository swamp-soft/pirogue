//! The move operation is synchronous on the event loop. Validate both ends
//! before removing a tab. Neither FDs nor user input ever cross an IPC link.
use super::{Paint, Pointer, Renderer, Tabs, egui};
use egui::{Rect, ViewportId};

pub(crate) enum Request {
    New,
    Drag(u64),
    Move(u64, Option<ViewportId>),
}

#[derive(Default)]
pub(crate) struct Movement {
    pub pending: Option<Request>,
    pub choices: Vec<(ViewportId, String)>,
    pub strip: Option<Rect>,
    pub slots: Vec<Rect>,
    pub(super) press: Option<(u64, egui::Pos2)>,
}

impl Movement {
    pub(super) fn continue_drag(&mut self, ctx: &egui::Context) {
        let Some((id, start)) = self.press else {
            return;
        };
        let (current, down, exit) = ctx.input(|i| {
            (
                i.pointer.interact_pos(),
                i.pointer.primary_down(),
                i.key_pressed(egui::Key::Escape),
            )
        });
        if !down || exit || self.pending.is_some() {
            self.press = None;
            return;
        }
        if current.is_some_and(|p| p.distance_sq(start) >= 36.) {
            self.press = None;
            self.pending = Some(Request::Drag(id));
        }
    }
    /// Insert *between* tabs, respecting horizontal scrolling. A drop on
    /// the rest of another terminal appends to the end of its tab strip.
    pub fn insertion(&self, p: egui::Pos2) -> usize {
        if self.strip.is_some_and(|r| r.expand(9.).contains(p)) {
            self.slots.partition_point(|r| r.center().x < p.x)
        } else {
            self.slots.len()
        }
    }
    pub fn marker(&self, index: usize) -> Option<Rect> {
        let row = self.strip?;
        let x = self.slots.get(index).map_or_else(
            || self.slots.last().map_or(row.left(), |r| r.right() + 1.5),
            |r| r.left() - 1.5,
        );
        Some(Rect::from_center_size(
            egui::pos2(x.clamp(row.left(), row.right()), row.center().y),
            egui::vec2(3., row.height()),
        ))
    }
}

fn adjusted_slot(from: usize, before: usize, n: usize) -> usize {
    before.min(n).saturating_sub(usize::from(from < before))
}

impl Tabs {
    pub fn editing(&self) -> bool {
        self.editor.is_some()
    }
    pub fn owns(&self, session: &str) -> bool {
        self.tabs.iter().any(|t| t.term.session() == session)
    }
    pub fn title_for(&self, id: u64) -> Option<&str> {
        self.tabs
            .iter()
            .find(|t| t.id == id)
            .map(|t| t.name.as_str())
    }
    pub fn can_receive(&self, n: usize) -> bool {
        self.tabs.len() + n <= 16
            && !self.committing()
            && !self.modal()
            && self.approved_frame.is_none()
    }
    pub fn warning(&mut self, reason: &str) {
        self.error = Some(reason.to_owned());
    }
    pub fn reorder(&mut self, id: u64, before: usize) {
        if let Some(i) = self.tabs.iter().position(|t| t.id == id) {
            let dest = adjusted_slot(i, before, self.tabs.len());
            let tab = self.tabs.remove(i);
            self.tabs.insert(dest, tab);
            self.choose(id);
            self.reveal = true;
        }
    }
    pub fn transfer(&mut self, id: u64, target: &mut Self, at: usize) -> bool {
        if !self.can_receive(0) || !target.can_receive(1) {
            return false;
        }
        let Some(mut tab) = self.detach(id) else {
            return false;
        };
        self.board.moved_out(id);
        tab.focus(false);
        // Preserve staged images and history. Unfinished paste gestures and
        // selection drags are tied to the old window and must never replay.
        tab.cancel_pending_paste("Paste canceled when moving the tab.");
        tab.pointer = Pointer::default();
        tab.ime.clear();
        tab.renderer = Renderer::default();
        tab.term.move_window(target.wake.clone());
        let next = target.next;
        target.next += 1;
        tab.id = next;
        target.initialized = true;
        target.tabs.insert(at.min(target.tabs.len()), tab);
        target.choose(next);
        target.error = None;
        true
    }

    pub fn launch_tab(&mut self, opts: crate::Options, p: Paint, origin: Option<&str>) {
        let after = origin.and_then(|s| self.tabs.iter().position(|t| t.term.session() == s));
        let n = self.tabs.len();

        let profile = self.profile;
        let osc52 = self.osc52;
        self.profile = opts.profile;
        self.osc52 &= opts.osc52;
        self.pair = None;
        self.prepare(
            opts.command,
            opts.monitor,
            opts.split,
            (opts.title, opts.tab_color, false),
            false,
        );
        self.start(p, &opts.root);
        self.profile = profile;
        self.osc52 = osc52;
        if let Some(i) = after
            && self.tabs.len() > n
        {
            let added = self.tabs.len() - n;
            self.tabs[i + 1..].rotate_right(added);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reorder_handles_the_vacated_gap_and_both_edges() {
        assert_eq!(adjusted_slot(0, 3, 3), 2);
        assert_eq!(adjusted_slot(1, 1, 3), 1);
        assert_eq!(adjusted_slot(1, 2, 3), 1);
        assert_eq!(adjusted_slot(2, 0, 3), 0);
        assert_eq!(adjusted_slot(2, usize::MAX, 3), 2);
    }
    #[test]
    fn insertion_respects_scrolled_columns_and_clips_the_marker() {
        let row = Rect::from_min_size(egui::pos2(12., 60.), egui::vec2(400., 36.));
        let slots = (0..4)
            .map(|i| {
                Rect::from_min_size(
                    egui::pos2(-100. + 120. * i as f32, 60.),
                    egui::vec2(116., 32.),
                )
            })
            .collect();
        let data = Movement {
            strip: Some(row),
            slots,
            ..Default::default()
        };
        assert_eq!(data.insertion(egui::pos2(24., 69.)), 1);
        assert_eq!(data.insertion(egui::pos2(98., 69.)), 2);
        assert_eq!(data.insertion(egui::pos2(98., 300.)), 4);
        assert_eq!(data.marker(0).unwrap().center().x, row.left());
    }
}
