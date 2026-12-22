//! A window owns every PTY, even when the user is on a different page.
//! Ask before disconnecting live sessions. Process inspection only adds
//! context, so a failed or slow lookup never bypasses the confirmation.
use super::{Icon, Paint, Tab, Tabs, Tone, egui, strong, w};
use crate::ui::style::sans;
use pirogue::{job::Job, terminal::session_programs};
use std::time::Duration;

#[cfg(test)]
mod tests;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Target {
    Tab(u64),
    Window,
}

struct Row {
    title: String,
    pid: Option<u32>,
    program: Option<String>,
}

pub(super) struct Review {
    target: Target,
    rows: Vec<Row>,
    lookup: Option<Job<Vec<Option<String>>>>,
}

impl Review {
    fn new(target: Target, tabs: &[Tab]) -> Option<Self> {
        let rows: Vec<_> = tabs
            .iter()
            .filter(|t| {
                !t.term.exited() && (target == Target::Window || target == Target::Tab(t.id))
            })
            .map(|t| Row {
                title: format!("Tab {}    {}", t.id, t.name),
                pid: t.term.child_pid(),
                program: None,
            })
            .collect();
        if rows.is_empty() {
            return None;
        }
        let roots: Vec<_> = rows.iter().map(|row| row.pid).collect();
        Some(Self {
            target,
            rows,
            lookup: Some(Job::start("session-programs", move |_| {
                session_programs(&roots)
            })),
        })
    }

    fn poll(&mut self, ctx: &egui::Context) {
        if let Some(Ok(programs)) = Job::poll(&mut self.lookup) {
            for (row, program) in self.rows.iter_mut().zip(programs) {
                row.program = program;
            }
        }
        if self.lookup.is_some() {
            ctx.request_repaint_after(Duration::from_millis(16));
        }
    }

    fn show(&mut self, ctx: &egui::Context, p: Paint, busy: bool) -> Option<bool> {
        self.poll(ctx);
        let (heading, action) = match self.target {
            Target::Tab(_) => ("Close this tab?", "Close tab"),
            Target::Window => ("Close this window?", "Close window"),
        };
        let modal = egui::Modal::new(egui::Id::unique("close-sessions"))
            .frame(w::card(p, 20))
            .show(ctx, |ui| {
                ui.set_width(420_f32.min(ui.ctx().content_rect().width() - 64.).max(240.));
                w::title(ui, p, heading);
                let message = if self.rows.len() == 1 {
                    "Disconnecting this session can stop running programs.".to_owned()
                } else {
                    format!(
                        "Disconnecting {} sessions can stop running programs.",
                        self.rows.len()
                    )
                };
                ui.colored_label(p.secondary, message);
                ui.add_space(7.);
                // Fixed line heights keep both choices still when the lookup finishes.
                egui::ScrollArea::vertical()
                    .max_height(162.)
                    .show(ui, |ui| {
                        for row in &self.rows {
                            egui::Frame::new()
                                .fill(p.raised)
                                .corner_radius(7.)
                                .inner_margin(egui::Margin::symmetric(12, 6))
                                .show(ui, |ui| {
                                    ui.spacing_mut().item_spacing.y = 1.;
                                    w::ellipsis(ui, &row.title, strong(13.), p.text);
                                    if let Some(label) = &row.program {
                                        w::ellipsis(ui, label, sans(13.), p.blue);
                                    } else {
                                        let text = if self.lookup.is_some() {
                                            "Checking programs…".to_owned()
                                        } else if let Some(pid) = row.pid {
                                            format!("Program unavailable  ·  Session PID {pid}")
                                        } else {
                                            "Program unavailable".to_owned()
                                        };
                                        w::ellipsis(ui, &text, sans(13.), p.secondary);
                                    }
                                });
                        }
                    });
                ui.add_space(9.);
                if busy {
                    ui.colored_label(p.amber, "Wait for the storage operation to finish.");
                }
                ui.horizontal(|ui| {
                    let keep = w::action(ui, p, Icon::Back, "Keep open", Tone::Primary);
                    let close = ui
                        .add_enabled_ui(!busy, |ui| {
                            w::action(ui, p, Icon::Close, action, Tone::Danger)
                        })
                        .inner;
                    (keep.clicked(), close.clicked())
                })
                .inner
            });
        let (keep, close) = modal.inner;
        if keep || modal.should_close() {
            Some(false)
        } else if close && !busy {
            Some(true)
        } else {
            None
        }
    }
}

impl Tabs {
    pub(super) fn ask_close(&mut self, id: u64) {
        if self.closing.is_none() {
            self.closing = Review::new(Target::Tab(id), &self.tabs);
            if self.closing.is_none() {
                self.close(id);
            }
        }
    }

    pub(super) fn ask_window_close(&mut self) {
        if self.closing.is_none() {
            self.closing = Review::new(Target::Window, &self.tabs);
        }
    }

    /// Whether closing the window would end a program.
    pub fn live(&self) -> bool {
        self.tabs.iter().any(|t| !t.term.exited())
    }

    pub fn closing(&self) -> bool {
        self.closing.is_some()
    }

    pub fn guard_window(&mut self, ctx: &egui::Context, busy: bool, capture: bool) {
        // eframe delivers our Close command as an event on the next frame.
        // Do not leave an outstanding approval if that event is dropped.
        let frame = ctx.cumulative_frame_nr();
        self.approved_frame = self.approved_frame.filter(|approved| *approved >= frame);
        let approved = self.approved_frame == Some(frame);
        if !ctx.input(|i| i.viewport().close_requested()) {
            return;
        }
        if !busy && (capture || approved) {
            return;
        }
        if !busy {
            self.ask_window_close();
        }
        if busy || self.closing() {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
        }
    }

    pub fn confirm_close(&mut self, ctx: &egui::Context, p: Paint, busy: bool) {
        let Some(review) = &mut self.closing else {
            return;
        };
        let Some(approve) = review.show(ctx, p, busy) else {
            return;
        };
        let target = review.target;
        self.closing = None;
        if approve && !busy {
            match target {
                Target::Tab(id) => self.close(id),
                Target::Window => {
                    self.approved_frame = Some(ctx.cumulative_frame_nr() + 1);
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
            }
        }
        ctx.request_repaint();
    }
}
