//! Explicit review is the only route from selection to a file operation.
#[cfg(all(test, windows))]
mod tests;

use crate::ui::{
    icon::Icon,
    style::{Paint, mono, strong},
    widgets::{self as w, Tone},
};
use eframe::egui::{self, RichText, Ui};
#[cfg(windows)]
use pirogue::disk::cleanup::{
    MAX_FILES,
    recovery::{self, Purge, Saved},
};
use pirogue::{
    disk::{
        Id, Scan,
        cleanup::{Outcome, Plan, plan_files},
    },
    files::{bytes, clean, counted, date, label},
    job::Job,
};
use std::{path::PathBuf, sync::Arc, time::Duration};

#[derive(Default)]
pub(in crate::ui) struct Review {
    check: Option<Job<Plan>>,
    apply: Option<Job<Outcome>>,
    plan: Option<Plan>,
    /// The code typed to purge from Pirogue Recovery. Reversible moves need none.
    #[cfg(windows)]
    answer: String,
    done: Option<Outcome>,
    verb: &'static str,
    #[cfg(windows)]
    win: Recovery,
}
#[cfg(windows)]
#[derive(Default)]
struct Recovery {
    store: bool,
    loading: Option<Job<Vec<Saved>>>,
    entries: Option<Vec<Saved>>,
    chosen: std::collections::BTreeSet<usize>,
    purge: Option<Purge>,
    restore: Option<Saved>,
}

impl Review {
    pub fn start(&mut self, scan: Arc<Scan>, ids: Vec<Id>) {
        if !self.active() {
            *self = Self {
                check: Some(Job::start("verify-selection", move |ctl| {
                    scan.plan(&ids, ctl)
                })),
                ..Default::default()
            };
        }
    }
    /// Review files picked in a folder listing. `skipped` explains entries that were picked but
    /// cannot be moved this way, such as folders, so the review lists them instead of dropping them.
    pub fn start_files(&mut self, paths: Vec<PathBuf>, skipped: Vec<String>) {
        if !self.active() {
            *self = Self {
                check: Some(Job::start("verify-selection", move |ctl| {
                    let mut plan = plan_files(&paths, ctl)?;
                    plan.rejected.extend(skipped);
                    Ok(plan)
                })),
                ..Default::default()
            };
        }
    }
    #[cfg(test)]
    pub fn planned(&self) -> Option<&Plan> {
        self.plan.as_ref()
    }
    pub fn busy(&self) -> bool {
        self.apply.is_some()
    }
    pub fn active(&self) -> bool {
        #[cfg(windows)]
        if self.win.loading.is_some()
            || self.win.entries.is_some()
            || self.win.purge.is_some()
            || self.win.restore.is_some()
        {
            return true;
        }
        self.check.is_some() || self.plan.is_some() || self.done.is_some() || self.busy()
    }
    #[cfg(windows)]
    pub fn recovery(&mut self) {
        if !self.active() {
            self.win = Recovery {
                loading: Some(Job::start("recovery-list", |_| recovery::list())),
                ..Default::default()
            };
        }
    }
    fn failed(&mut self, e: std::io::Error) {
        self.done = Some(Outcome {
            moved: 0,
            errors: vec![clean(&e.to_string())],
        });
    }
    pub fn poll(&mut self, ctx: &egui::Context) -> bool {
        if let Some(result) = Job::poll(&mut self.check) {
            match result {
                Ok(plan) => self.plan = Some(plan),
                Err(e) => self.failed(e),
            }
        }
        #[cfg(windows)]
        if let Some(result) = Job::poll(&mut self.win.loading) {
            match result {
                Ok(items) => self.win.entries = Some(items),
                Err(e) => self.failed(e),
            }
        }
        if self.active() {
            ctx.request_repaint_after(Duration::from_millis(70));
        }
        if let Some(result) = Job::poll(&mut self.apply) {
            match result {
                Ok(done) => {
                    let changed = done.moved > 0;
                    self.done = Some(done);
                    return changed;
                }
                Err(e) => self.failed(e),
            }
        }
        false
    }
    pub fn show(&mut self, ctx: &egui::Context, p: Paint) {
        if !self.active() {
            return;
        }
        let mut cancel = false;
        let answer = egui::Modal::new(egui::Id::unique("file-review")).show(ctx, |ui| {
            let height = ctx.content_rect().height();
            ui.set_width((ctx.content_rect().width() - 64.).min(668.));
            // Keep overflow discoverable even when the pointer is elsewhere.
            ui.spacing_mut().scroll = egui::style::ScrollStyle::thin();
            if self.busy() {
                w::busy(ui, p, "Applying the confirmed operation…");
                return;
            }
            if let Some(result) = &self.done {
                cancel = result_panel(ui, p, result, self.verb, height);
                return;
            }
            if self.plan.is_some() {
                self.plan_panel(ui, p, height, &mut cancel);
                return;
            }
            #[cfg(windows)]
            if self.recovery_ui(ui, p, height, &mut cancel) {
                return;
            }
            w::busy(ui, p, "Verifying file identities and permissions…");
            cancel = w::action(ui, p, Icon::Close, "Cancel", Tone::Quiet).clicked();
        });
        if !self.busy() && (cancel || answer.should_close()) {
            *self = Self::default();
        }
    }

    fn plan_panel(&mut self, ui: &mut Ui, p: Paint, height: f32, cancel: &mut bool) {
        let Some(plan) = &self.plan else { return };
        let heading = ui.scope(|ui| w::title(ui, p, "Review cleanup")).response;
        ui.label(format!(
            "{}   ·   {} on disk   ·   {} logical   ·   {} skipped",
            file_count(plan.items().len()),
            bytes(plan.allocated),
            bytes(plan.logical),
            plan.rejected.len()
        ));
        #[cfg(windows)]
        ui.horizontal(|ui| {
            for (label, store) in [("Recycle Bin", false), ("Pirogue Recovery", true)] {
                if w::switch(ui, p, self.win.store == store, label).clicked() {
                    self.win.store = store;
                    self.answer.clear();
                }
            }
        });
        #[cfg(windows)]
        let (token, help) = if self.win.store {
            (
                plan.recovery_token(),
                "Move files to Pirogue Recovery on this drive. Restore or purge them there. Moving alone frees no space.",
            )
        } else {
            (
                plan.token().to_string(),
                "Windows must offer recycling. Restore from the Recycle Bin or empty it separately to release space.",
            )
        };
        #[cfg(not(windows))]
        let (token, help) = (
            plan.token().to_string(),
            if cfg!(target_arch = "wasm32") {
                "In this demo, the files leave the example project until you reload the page. The app moves them to the Recycle Bin or Trash."
            } else if cfg!(target_os = "macos") {
                "Move owned files to Trash. Use Finder to restore them."
            } else {
                "Move owned files to your home Trash on the same filesystem. Use the desktop Trash to restore them or release space."
            },
        );
        #[cfg(windows)]
        let blocked = plan.destination_blocked(self.win.store);
        #[cfg(not(windows))]
        let blocked: Option<&str> = None;
        if let Some(reason) = blocked {
            ui.colored_label(p.amber, reason);
            #[cfg(windows)]
            if !self.win.store && plan.recovery_blocked.is_none() {
                w::caption(ui, p, "Choose Pirogue Recovery to review a separate move.");
            }
        } else {
            w::caption(ui, p, help);
        }
        let max_height = (height - 290.).clamp(68., 350.);
        let list = egui::ScrollArea::vertical()
            .min_scrolled_height(max_height)
            .max_height(max_height)
            .show(ui, |ui| {
                ui.set_max_width((ui.available_width() - 12.).max(100.));
                for item in plan.items() {
                    file_row(
                        ui,
                        p,
                        &label(&item.path),
                        item.allocated,
                        item.modified_unix,
                    );
                }
                for err in &plan.rejected {
                    ui.colored_label(p.amber, format!("Skipped   {}", clean(err)));
                }
            });
        if list.content_size.y > list.inner_rect.height() + 1. {
            ui.painter().text(
                egui::pos2(ui.max_rect().right() - 4., heading.rect.center().y),
                egui::Align2::RIGHT_CENTER,
                "Scroll to review",
                strong(13.),
                p.secondary,
            );
        }
        if plan.items().is_empty() || blocked.is_some() {
            *cancel = w::action(ui, p, Icon::Back, "Back to selection", Tone::Normal).clicked();
            return;
        }
        let action = if plan.items().len() == 1 {
            "Move file"
        } else {
            "Move files"
        };
        // A move can be undone from the destination, so the button is the confirmation. The
        // plan's code still travels with it: the worker refuses a plan that changed since review.
        // Permanent removal from Recovery keeps the typed code.
        let confirm = ui
            .horizontal(|ui| {
                *cancel = w::action(ui, p, Icon::Back, "Cancel", Tone::Quiet).clicked();
                w::action(ui, p, Icon::Trash, action, Tone::Danger).clicked()
            })
            .inner;
        if confirm {
            let plan = self.plan.take().expect("validated plan");
            let answer = token;
            #[cfg(windows)]
            let store = self.win.store;
            self.verb = "moved";
            self.apply = Some(Job::start("cleanup", move |_| {
                #[cfg(windows)]
                if store {
                    return plan.store(&answer);
                }
                plan.recycle(&answer)
            }));
        }
    }

    #[cfg(windows)]
    fn recovery_ui(&mut self, ui: &mut Ui, p: Paint, height: f32, cancel: &mut bool) -> bool {
        if let Some(entry) = &self.win.restore {
            w::title(ui, p, "Restore saved file?");
            file_row(
                ui,
                p,
                &label(&entry.original),
                entry.bytes,
                entry.saved_unix,
            );
            ui.label(
                "The original directory must still match. An existing file will never be replaced.",
            );
            ui.horizontal(|ui| {
                *cancel = w::action(ui, p, Icon::Close, "Cancel", Tone::Quiet).clicked();
                if w::action(ui, p, Icon::Undo, "Restore", Tone::Primary).clicked() {
                    let key = entry.key.clone();
                    self.verb = "restored";
                    self.apply = Some(Job::start("restore", move |_| {
                        recovery::restore(&key)?;
                        Ok(Outcome {
                            moved: 1,
                            errors: vec![],
                        })
                    }));
                }
            });
            return true;
        }
        if let Some(plan) = &self.win.purge {
            w::title(ui, p, "Permanently remove saved files?");
            ui.colored_label(
                p.rose,
                "These recovery copies cannot be restored after removal.",
            );
            egui::ScrollArea::vertical()
                .max_height((height - 235.).clamp(75., 320.))
                .show(ui, |ui| {
                    for item in plan.entries() {
                        file_row(ui, p, &label(&item.original), item.bytes, item.saved_unix);
                    }
                });
            if confirmed(
                ui,
                p,
                &mut self.answer,
                plan.token(),
                "Permanently remove",
                cancel,
            ) {
                let plan = self.win.purge.take().expect("reviewed recovery selection");
                let answer = std::mem::take(&mut self.answer);
                self.verb = "purged";
                self.apply = Some(Job::start("purge-saved", move |_| plan.confirm(&answer)));
            }
            return true;
        }
        let Some(entries) = &self.win.entries else {
            return false;
        };
        w::title(ui, p, "Pirogue Recovery");
        w::caption(
            ui,
            p,
            "Saved files still occupy space. Restore a file or select saved copies for a separate permanent removal review.",
        );
        if entries.is_empty() {
            ui.label("No saved files.");
        }
        let mut restore = None;
        egui::ScrollArea::vertical()
            .max_height((height - 195.).clamp(90., 445.))
            .show(ui, |ui| {
                for (i, item) in entries.iter().enumerate() {
                    ui.horizontal(|ui| {
                        let mut selected = self.win.chosen.contains(&i);
                        if ui
                            .add_enabled(
                                selected || self.win.chosen.len() < MAX_FILES,
                                egui::Checkbox::without_text(&mut selected),
                            )
                            .changed()
                        {
                            if selected {
                                self.win.chosen.insert(i);
                            } else {
                                self.win.chosen.remove(&i);
                            }
                        }
                        if w::tool(ui, p, Icon::Undo, "Restore to original path").clicked() {
                            restore = Some(item.clone());
                        }
                        ui.vertical(|ui| {
                            file_row(ui, p, &label(&item.original), item.bytes, item.saved_unix)
                        });
                    });
                }
            });
        ui.horizontal(|ui| {
            *cancel = w::action(ui, p, Icon::Close, "Close", Tone::Quiet).clicked();
            ui.add_enabled_ui(!self.win.chosen.is_empty(), |ui| {
                if w::action(
                    ui,
                    p,
                    Icon::Trash,
                    &format!("Review purge ({})", self.win.chosen.len()),
                    Tone::Danger,
                )
                .clicked()
                {
                    let chosen = self
                        .win
                        .chosen
                        .iter()
                        .map(|&i| entries[i].clone())
                        .collect();
                    self.win.purge = Purge::new(chosen).ok();
                }
            });
        });
        self.win.restore = restore;
        true
    }
}
fn file_count(n: usize) -> String {
    counted(n, "file", "files")
}

fn result_panel(ui: &mut Ui, p: Paint, result: &Outcome, verb: &str, height: f32) -> bool {
    let heading = if result.errors.is_empty() {
        "Completed"
    } else {
        "Review the result"
    };
    w::title(ui, p, heading);
    if !verb.is_empty() {
        let count = result.errors.len();
        let unit = if count == 1 { "error" } else { "errors" };
        ui.label(format!(
            "{} {verb}   ·   {count} {unit}",
            file_count(result.moved)
        ));
    }
    if !result.errors.is_empty() {
        #[cfg(windows)]
        if verb == "moved" {
            w::caption(
                ui,
                p,
                "Check the original files. If Windows declined recycling, you can review a move to Pirogue Recovery separately.",
            );
        }
        egui::ScrollArea::vertical()
            .max_height(height * 0.42)
            .show(ui, |ui| {
                ui.set_max_width((ui.available_width() - 12.).max(100.));
                for error in &result.errors {
                    ui.colored_label(p.amber, clean(error));
                }
            });
    }
    w::action(ui, p, Icon::Check, "Done", Tone::Normal).clicked()
}

fn file_row(ui: &mut Ui, p: Paint, path: &str, size: u64, time: i64) {
    ui.label(RichText::new(path).font(mono(12.5)));
    w::caption(ui, p, format!("{}    ·    {}", bytes(size), date(time)));
    ui.separator();
}

#[cfg(windows)]
fn confirmed(
    ui: &mut Ui,
    p: Paint,
    answer: &mut String,
    token: &str,
    label: &str,
    cancel: &mut bool,
) -> bool {
    ui.horizontal_wrapped(|ui| {
        ui.label(RichText::new("Type to confirm").font(strong(13.)));
        ui.monospace(token);
        ui.add(
            egui::TextEdit::singleline(answer)
                .align(egui::Align2::LEFT_CENTER)
                .id(egui::Id::unique("cleanup-code"))
                .font(mono(14.))
                .char_limit(24)
                .desired_width(168.),
        );
    });
    ui.horizontal(|ui| {
        *cancel = w::action(ui, p, Icon::Back, "Cancel", Tone::Quiet).clicked();
        ui.add_enabled_ui(answer == token, |ui| {
            w::action(ui, p, Icon::Trash, label, Tone::Danger).clicked()
        })
        .inner
    })
    .inner
}
