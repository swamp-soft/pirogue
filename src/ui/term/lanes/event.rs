use super::*;
use pirogue::lanes::Pulse;

#[derive(Default)]
pub(in crate::ui::term) struct Live {
    pub(in crate::ui::term) binding: Option<Lane>,
    pub(super) lease: Option<Lease>,
    pub(super) pulse: Option<Pulse>,
    pub(super) last_output: Option<Instant>,
    pub(super) unread: bool,
    pub(super) attention: bool,
    pub(super) over: [bool; 4],
    output: u64,
    ended: bool,
}

pub(super) struct Notice {
    pub(super) tab: u64,
    title: String,
    detail: String,
    warn: bool,
    at: Instant,
}

impl Live {
    /// The live run this tab holds, for a restart handoff.
    #[cfg(windows)]
    pub(in crate::ui::term) fn run(&self) -> Option<&str> {
        self.lease.as_ref().map(Lease::run)
    }
    /// Re-attach the run after the previous Pirogue released it.
    #[cfg(windows)]
    pub(in crate::ui::term) fn resume(&mut self, lease: Lease) {
        self.lease = Some(lease);
    }
}

impl Tab {
    pub(in crate::ui::term) fn exit_label(&self) -> String {
        let result = match self.term.outcome() {
            Some(s) => s
                .code()
                .map_or_else(|| s.to_string(), |code| format!("Exit {code}")),
            None => "Disconnected · exit status unavailable".into(),
        };
        format!("{result}    ·    Ctrl+Shift+T opens a new tab")
    }
    pub(super) fn end_state(&self) -> (Phase, Option<i32>) {
        if self.term.exited() || self.term.outcome().is_some() {
            (Phase::Exited, self.term.outcome().and_then(|s| s.code()))
        } else {
            (Phase::Closed, None)
        }
    }
    pub(super) fn state(&self) -> &'static str {
        if self.term.exited() {
            return match self.term.outcome() {
                Some(s) if s.success() => "Exited",
                Some(_) => "Failed",
                None => "Disconnected",
            };
        }
        if let Some(pulse) = self.live.pulse {
            return pulse.signal.label();
        }
        if self.live.attention {
            return "Bell";
        }
        if self
            .live
            .last_output
            .is_some_and(|i| i.elapsed() < Duration::from_secs(3))
        {
            "Output"
        } else {
            "Open"
        }
    }
}

pub(in crate::ui::term) fn marker(ui: &Ui, p: Paint, t: &Tab, rect: Rect) {
    let color = if t.live.over.contains(&true) || t.state() == "Failed" {
        p.rose
    } else if t.live.attention || t.state() == "Waiting" {
        p.amber
    } else if t.state() == "Done" {
        p.accent
    } else if t.live.unread {
        p.blue
    } else {
        return;
    };
    let pos = pos2(rect.left() + 23., rect.top() + 9.);
    ui.painter().circle_filled(pos, 5., p.base);
    ui.painter().circle_filled(pos, 3.5, color);
}

impl Board {
    pub(super) fn notify(&mut self, t: &Tab, detail: &str, warn: bool) {
        // A noisy client can occupy at most one slot. Never send PTY text to
        // Windows notifications or let a bell steal keyboard focus.
        self.notices.retain(|e| e.tab != t.id);
        if self.notices.len() >= 8 {
            self.notices.pop_front();
        }
        self.notices.push_back(Notice {
            tab: t.id,
            title: t.name.clone(),
            detail: detail.to_owned(),
            warn,
            at: Instant::now(),
        });
    }
}

impl Tabs {
    pub(super) fn events(&mut self, ctx: &egui::Context, page: Page) {
        let focused = ctx.input(|i| i.focused);
        for t in &mut self.tabs {
            let visible = page == Page::Terminal
                && (focused || self.editor.is_some())
                && (self.active == t.id
                    || self
                        .pair
                        .as_ref()
                        .is_some_and(|pair| pair.ids.contains(&t.id)));
            let output = t.term.output_epoch();
            if t.live.output != output {
                t.live.output = output;
                t.live.last_output = Some(Instant::now());
                t.live.unread = !visible;
            }
            if visible {
                t.live.unread = false;
                t.live.attention = false;
            }
            if t.term.bell() && !visible && !t.live.attention {
                t.live.attention = true;
                self.board.notify(t, "Terminal bell", false);
            }
            if !t.live.ended && t.term.exited() {
                t.live.ended = true;
                t.live.over = [false; 4];
                if let Some(lease) = t.live.lease.take() {
                    let (phase, code) = t.end_state();
                    self.board.finish(lease, phase, code);
                    ctx.request_repaint_after(Duration::from_millis(50));
                }
                let result = t.term.outcome();
                let label = result.map_or_else(
                    || "Disconnected".into(),
                    |s| {
                        s.code()
                            .map_or_else(|| s.to_string(), |n| format!("Exited  ·  {n}"))
                    },
                );
                self.board
                    .notify(t, &label, result.is_none_or(|s| !s.success()));
                continue;
            }
            if let Some(lane) = &t.live.binding
                && t.live.lease.is_some()
            {
                let usage = t
                    .term
                    .child_pid()
                    .and_then(|pid| self.board.sample()?.usage(pid));
                let over = usage.map_or([false; 4], |s| s.exceeded(lane.budget));
                if over.contains(&true) && !t.live.over.contains(&true) {
                    let names = ["CPU", "RAM", "GPU", "VRAM"]
                        .into_iter()
                        .zip(over)
                        .filter_map(|(name, above)| above.then_some(name))
                        .collect::<Vec<_>>()
                        .join(" + ");
                    self.board
                        .notify(t, &format!("Over budget  ·  {names}"), true);
                }
                t.live.over = over;
            }
        }
    }

    /// Attach the lane runs taken back after a restart whose sessions are in
    /// this window, and return the rest. A run whose program ended meanwhile
    /// ends at once rather than staying live.
    #[cfg(windows)]
    pub(in crate::ui) fn attach_runs(
        &mut self,
        resumed: crate::ui::term::handoff::Resumed,
    ) -> crate::ui::term::handoff::Resumed {
        let mut rest = Vec::new();
        for (session, result) in resumed {
            let Some(t) = self.tabs.iter_mut().find(|t| t.term.session() == session) else {
                rest.push((session, result));
                continue;
            };
            match result {
                Err(e) => t.error = Some(pirogue::files::clean(&e.to_string())),
                Ok(lease) if !t.live.ended => t.live.resume(lease),
                Ok(lease) => {
                    let (phase, code) = t.end_state();
                    self.board.finish(lease, phase, code);
                }
            }
        }
        rest
    }

    /// End lane runs taken back after a restart whose tabs no longer exist.
    #[cfg(windows)]
    pub(in crate::ui) fn end_runs(&mut self, orphans: crate::ui::term::handoff::Resumed) {
        for (_, result) in orphans {
            if let Ok(lease) = result {
                self.board.finish(lease, Phase::Closed, None);
            }
        }
    }

    /// Before a restart exits: close the runs of tabs whose program ended.
    /// Moving tabs keep theirs open for the next Pirogue.
    #[cfg(windows)]
    pub(in crate::ui) fn end_exited(&mut self) {
        for t in self.tabs.iter_mut().filter(|t| t.term.exited()) {
            if let Some(lease) = t.live.lease.take() {
                let (phase, code) = t.end_state();
                let _ = lease.end(phase, code);
            }
        }
    }

    pub fn record_close(&mut self) {
        // The event loop has exited. Record explicit closes before releasing
        // locks. A failed write leaves an interrupted marker for the next boot.
        self.board.feed = None;
        for t in &mut self.tabs {
            if let Some(lease) = t.live.lease.take() {
                let (phase, code) = t.end_state();
                let _ = lease.end(phase, code);
            }
        }
    }

    pub fn notices(&mut self, ctx: &egui::Context, p: Paint) -> bool {
        let ttl = Duration::from_secs(6);
        self.board.notices.retain(|n| n.at.elapsed() < ttl);
        let Some(n) = self.board.notices.back() else {
            return false;
        };
        ctx.request_repaint_after(ttl.saturating_sub(n.at.elapsed()));
        let id = n.tab;
        let mut focus = false;
        let mut close = false;
        egui::Area::new(egui::Id::unique("lane-event"))
            .anchor(Align2::RIGHT_BOTTOM, vec2(-15., -40.))
            .order(egui::Order::Foreground)
            .movable(false)
            .show(ctx, |ui| {
                w::card(p, 10).show(ui, |ui| {
                    ui.horizontal(|ui| {
                        let (rect, hit) = ui.allocate_exact_size(vec2(241., 42.), Sense::click());
                        let tone = if n.warn { p.rose } else { p.accent };
                        ui.painter().rect_filled(
                            Rect::from_min_size(rect.min, vec2(3., rect.height())),
                            2.,
                            tone,
                        );
                        let area = rect.shrink2(vec2(12., 0.));
                        let (title, subtitle) = area.split_top_bottom_at_fraction(0.5);
                        w::cell(
                            ui,
                            title,
                            &n.title,
                            strong(14.),
                            if hit.hovered() { p.accent } else { p.text },
                        );
                        w::cell(ui, subtitle, &n.detail, sans(13.), tone);
                        focus = hit.on_hover_text("Show this tab").clicked();
                        close = w::tool(ui, p, Icon::Close, "Dismiss").clicked();
                    });
                });
            });
        if focus || close {
            self.board.notices.pop_back();
        }
        if focus && self.tabs.iter().any(|t| t.id == id) {
            self.choose(id);
            true
        } else {
            false
        }
    }
}
