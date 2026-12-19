//! Open one saved lane at the start of the browser demo, so the board has a live session.
use super::{Lane, Profile, Store, Tabs, Terminal};
use crate::ui::{style::Paint, term::web::example_program};

impl Tabs {
    /// The host page can switch pages while a lane dialog is open. Left open, it would keep the
    /// terminal from taking keys without being visible there.
    pub(in crate::ui) fn close_dialog(&mut self) {
        self.board.dialog = None;
    }

    pub(in crate::ui::term) fn example_lane(&mut self, p: Paint, key: &str, replay: &str) {
        let started = (|| {
            let store = Store::local()?;
            let entry = store.list()?.into_iter().find(|e| e.lane.key == key);
            let entry = entry.ok_or(std::io::ErrorKind::NotFound)?;
            let lease = store.begin(&entry)?;
            let (path, args) = example_program(&[replay]);
            let term = Terminal::spawn(
                &path,
                args,
                &entry.lane.cwd,
                self.grid,
                p.palette(),
                self.wake.clone(),
                Some(&lease),
                self.osc52,
            )?;
            Ok::<(Lane, Terminal, _), std::io::Error>((entry.lane, term, lease))
        })();
        match started {
            Ok((lane, term, lease)) => {
                let (dir, name) = (lane.cwd.clone(), lane.title.clone());
                self.add(Ok(term), &dir, Profile::Piro, None, name, None);
                if let Some(tab) = self.current() {
                    tab.color = lane.color;
                    tab.live.binding = Some(lane);
                    tab.live.lease = Some(lease);
                }
                self.board.refresh();
            }
            Err(e) => self.board.error = Some(e.to_string()),
        }
    }
}
