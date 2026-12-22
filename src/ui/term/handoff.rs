//! Moving the live tabs of one window to the next Pirogue process. See
//! `crate::ui::restart` for the handshake. Stopping happens on the paint
//! thread without blocking; packing happens on the restart worker.
use super::{Monitor, Pair, Pointer, Profile, Renderer, Tab, Tabs, compose, lanes, links, paste};
use pirogue::{
    files::clean,
    job::Job,
    lanes::{Lane, Lease, Store},
    terminal::{Outgoing, Palette, Parcel, Terminal, clipboard::is_screenshot},
};
use serde::{Deserialize, Serialize};
use std::{io, path::PathBuf, time::Duration};

/// Everything about a tab except its terminal.
#[derive(Serialize, Deserialize, Clone, Debug)]
pub(crate) struct TabPlan {
    pub name: String,
    pub color: Option<[u8; 3]>,
    pub profile: Profile,
    pub root: PathBuf,
    pub monitor: Option<Monitor>,
    /// Whether the program may ask for gated clipboard writes and prompted reads.
    pub osc52: bool,
    /// The bound lane and its open run ID.
    pub lane: Option<(Lane, Option<String>)>,
    /// Screenshot files this tab owns. The next Pirogue deletes them later.
    pub files: Vec<PathBuf>,
    /// An unsent composer draft.
    pub compose: String,
    pub active: bool,
}

/// Window-wide terminal state: font size and the split, if any.
#[derive(Serialize, Deserialize, Clone, Copy, Debug)]
pub(crate) struct TabLayout {
    pub points: f32,
    /// The split panes by position among the moved tabs, the divider
    /// position and whether the panes are stacked.
    pub pair: Option<([usize; 2], f32, bool)>,
}

/// A stopped tab on its way out: its window-local ID, terminal and plan.
pub(crate) struct Departure {
    pub id: u64,
    pub out: Outgoing,
    pub plan: TabPlan,
}

impl Tabs {
    /// Why this window cannot hand its tabs over right now, if it cannot.
    pub(crate) fn hold_reason(&self) -> Option<String> {
        if self.closing.is_some() || self.editor.is_some() || self.board.modal() {
            return Some("Finish the open dialog first.".into());
        }
        if self.movement.pending.is_some() || self.movement.press.is_some() {
            return Some("Finish moving the tab first.".into());
        }
        // A tab whose program ended closes instead of moving. Its unsent
        // draft would go with it.
        if let Some(ended) = self
            .tabs
            .iter()
            .find(|t| t.term.exited() && (t.composer.open || !t.composer.text.is_empty()))
        {
            return Some(format!(
                "Copy the unsent draft in {}, then close that tab.",
                clean(&ended.name)
            ));
        }
        let busy = self.tabs.iter().find(|t| {
            !t.term.exited()
                && (t.review.is_some()
                    || t.composer.open
                    || t.clipboard.reading()
                    || !t.term.transferable())
        })?;
        let name = clean(&busy.name);
        Some(if busy.review.is_some() {
            format!("Finish the paste review in {name}.")
        } else if busy.composer.open {
            format!("Insert or close the composer in {name}.")
        } else if busy.clipboard.reading() {
            format!("Answer the clipboard request in {name}.")
        } else if busy.term.hides_console() {
            format!("{name} cannot move on this version of Windows.")
        } else {
            format!("{name} cannot move to another Pirogue. Close it before restarting.")
        })
    }

    /// Stop every live tab for a restart. All or nothing: on failure every
    /// tab stopped so far resumes before the error returns.
    pub(crate) fn depart(&mut self) -> io::Result<Vec<Departure>> {
        let mut done = Vec::new();
        for i in 0..self.tabs.len() {
            if self.tabs[i].term.exited() {
                continue;
            }
            let tab = &mut self.tabs[i];
            tab.clipboard.cancel();
            tab.focus(false);
            match tab.term.begin_handoff() {
                Ok(out) => {
                    let plan = TabPlan {
                        name: tab.name.clone(),
                        color: tab.color,
                        profile: tab.profile,
                        root: tab.root.clone(),
                        monitor: tab.monitor,
                        osc52: tab.osc52,
                        lane: tab
                            .live
                            .binding
                            .clone()
                            .map(|lane| (lane, tab.live.run().map(str::to_owned))),
                        files: tab.clipboard.file_paths(),
                        compose: tab.composer.text.clone(),
                        active: tab.id == self.active,
                    };
                    done.push(Departure {
                        id: tab.id,
                        out,
                        plan,
                    });
                }
                Err(e) => {
                    self.resume(done);
                    return Err(e);
                }
            }
        }
        Ok(done)
    }

    pub(crate) fn layout(&self, moving: &[Departure]) -> TabLayout {
        let at = |id| moving.iter().position(|d| d.id == id);
        TabLayout {
            points: self.points,
            pair: self
                .pair
                .as_ref()
                .and_then(|p| Some(([at(p.ids[0])?, at(p.ids[1])?], p.fraction, p.stacked))),
        }
    }

    /// Take back tabs after the next Pirogue failed to start.
    pub(crate) fn resume(&mut self, moving: Vec<Departure>) {
        for d in moving {
            if let Some(tab) = self.tabs.iter_mut().find(|t| t.id == d.id)
                && let Err(e) = tab.term.resume(d.out)
            {
                tab.error = Some(clean(&format!("This terminal could not resume: {e}")));
            }
        }
    }

    /// Build the tabs handed over by the previous Pirogue, in order.
    pub(crate) fn arrive(
        &mut self,
        tabs: Vec<(TabPlan, Parcel)>,
        layout: TabLayout,
        palette: Palette,
    ) -> io::Result<()> {
        let mut active = None;
        let mut ids = Vec::with_capacity(tabs.len());
        for (plan, parcel) in tabs {
            // SAFETY: the parent Pirogue duplicated these handles into this
            // process for this tab only, and nothing else owns them.
            let term = unsafe { Terminal::adopt(parcel, palette, self.wake.clone(), plan.osc52)? };
            let id = self.next;
            self.next += 1;
            ids.push(id);
            let mut live = lanes::Live::default();
            live.binding = plan.lane.as_ref().map(|(lane, _)| lane.clone());
            let mut clipboard = paste::Flow::default();
            // Only screenshots the clipboard stored: these files are deleted
            // later, so a damaged plan must not name any other file.
            clipboard.hand_files(
                plan.files
                    .into_iter()
                    .filter(|p| is_screenshot(p))
                    .collect(),
            );
            self.tabs.push(Tab {
                id,
                profile: plan.profile,
                root: plan.root,
                name: plan.name,
                color: plan.color,
                monitor: plan.monitor,
                term,
                live,
                renderer: Renderer::default(),
                retint: None,
                pointer: Pointer::default(),
                links: links::Links::default(),
                clipboard,
                error: None,
                review: None,
                composer: compose::Composer::draft(plan.compose),
                draft: None,
                ime: String::new(),
                focus: false,
                osc52: plan.osc52,
            });
            if plan.active || active.is_none() {
                active = Some(id);
            }
        }
        if let Some(id) = active {
            self.active = id;
        }
        if layout.points.is_finite() {
            self.points = layout.points.round().clamp(10., 32.);
        }
        if let Some(([a, b], fraction, stacked)) = layout.pair
            && a != b
            && let (Some(&a), Some(&b)) = (ids.get(a), ids.get(b))
        {
            self.pair = Some(Pair {
                ids: [a, b],
                fraction: if fraction.is_finite() {
                    fraction.clamp(0.25, 0.75)
                } else {
                    0.5
                },
                stacked,
            });
        }
        // Nothing may start here, not even a fresh shell, until the previous
        // Pirogue has exited. `activate` decides then.
        self.initialized = true;
        Ok(())
    }

    /// Start every adopted terminal and own its screenshots, once the
    /// previous Pirogue has exited and can no longer resume them.
    pub(crate) fn activate(&mut self) {
        for tab in &mut self.tabs {
            tab.clipboard.own_handed();
            if let Err(e) = tab.term.activate() {
                tab.error = Some(clean(&format!("This terminal could not start: {e}")));
            }
        }
        // A window that received no live tab starts a shell when it shows
        // its terminals.
        if self.tabs.is_empty() {
            self.initialized = false;
        }
    }

    /// The lane runs this window's tabs hold from the previous Pirogue, as
    /// session, lane key and run ID.
    pub(crate) fn lane_runs(&self, runs: &[(String, String)]) -> Vec<(String, String, String)> {
        self.tabs
            .iter()
            .filter_map(|tab| {
                let lane = tab.live.binding.as_ref()?;
                let (_, run) = runs.iter().find(|(key, _)| *key == lane.key)?;
                Some((tab.term.session().to_owned(), lane.key.clone(), run.clone()))
            })
            .collect()
    }
}

/// Take lane runs back from the previous Pirogue on a worker, so the agents'
/// `PIROGUE_RUN` stays connected. Each run waits a few seconds for the
/// previous owner's guard.
pub(crate) fn resume_runs(wanted: Vec<(String, String, String)>) -> Option<Job<Resumed>> {
    (!wanted.is_empty()).then(|| {
        Job::start("lane-resume", move |_| {
            let store = Store::local()?;
            Ok(wanted
                .into_iter()
                .map(|(session, key, run)| {
                    (session, store.resume(&key, &run, Duration::from_secs(5)))
                })
                .collect())
        })
    })
}

/// Lane runs taken back after a restart, by terminal session. A session
/// keeps its ID when its tab moves to another window.
pub(crate) type Resumed = Vec<(String, io::Result<Lease>)>;
