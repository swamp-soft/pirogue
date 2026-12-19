//! The browser demo's sessions: what is open at the start, and how programs take their turn on
//! a page without threads.
use super::{Paint, Profile, Tabs, Terminal, egui};
use std::path::{Path, PathBuf};
use std::time::Duration;

impl Tabs {
    /// Run every session up to now, then come back when one has more to print.
    pub(in crate::ui) fn pump(&mut self, ctx: &egui::Context, p: Paint) {
        if !self.initialized {
            self.grid = super::Size::new(110, 32, 9, 19);
            self.example(p);
        }
        for tab in &mut self.tabs {
            let before = tab.term.output_epoch();
            if let Some(wait) = tab.term.pump() {
                ctx.request_repaint_after(wait.max(Duration::from_millis(15)));
            }
            if tab.term.output_epoch() != before {
                ctx.request_repaint();
            }
        }
    }

    /// Three sessions with something in them: a finished test run, a dev server bound to a saved
    /// lane, and an idle prompt.
    pub(super) fn example(&mut self, p: Paint) {
        self.initialized = true;
        let project = Path::new(pirogue::web::PROJECT);
        self.example_shell(p, project, "Tests", Some([99, 184, 165]), &["cargo test"]);
        let first = self.active;
        self.example_lane(p, "shell", "npm run dev");
        self.example_shell(p, project, "Piro", None, &[]);
        if first != 0 {
            self.choose(first);
        }
    }

    fn example_shell(
        &mut self,
        p: Paint,
        dir: &Path,
        name: &str,
        color: Option<[u8; 3]>,
        replay: &[&str],
    ) {
        let (path, args) = example_program(replay);
        let term = Terminal::spawn(
            &path,
            args,
            dir,
            self.grid,
            p.palette(),
            self.wake.clone(),
            None,
            self.osc52,
        );
        self.add(term, dir, Profile::Piro, None, name.into(), None);
        if let Some(tab) = self.current() {
            tab.color = color;
        }
    }
}

/// The demo shell, with a command already run in it.
pub(super) fn example_program(replay: &[&str]) -> (PathBuf, Vec<String>) {
    let args = replay
        .iter()
        .flat_map(|command| ["--replay".to_owned(), (*command).to_owned()])
        .collect();
    (Path::new(pirogue::web::BIN).join("piro"), args)
}
