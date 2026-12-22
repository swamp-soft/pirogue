//! Drive the real Files page with egui input. Nothing here confirms a move.
use super::*;
use crate::ui::style::{self, Theme};
use egui::{Context, Event, PointerButton, Pos2, RawInput, Shape};

struct Harness {
    ctx: Context,
    files: Browser,
    frame: u32,
    labels: Vec<(String, Pos2)>,
    intent: Option<Intent>,
}

impl Harness {
    fn new(dir: &Path) -> Self {
        let ctx = Context::default();
        style::fonts(&ctx);
        Theme::BAYOU.apply(&ctx);
        let mut files = Browser::default();
        files.open(dir);
        let mut h = Self {
            ctx,
            files,
            frame: 0,
            labels: vec![],
            intent: None,
        };
        h.until("the listing", |f| !f.rows.is_empty() && f.ready());
        h
    }
    fn draw(&mut self, events: Vec<Event>) {
        self.draw_with(events, Modifiers::NONE);
    }
    fn draw_with(&mut self, mut events: Vec<Event>, modifiers: Modifiers) {
        events.insert(0, Event::ModifiersChanged(modifiers));
        self.frame += 1;
        self.files.poll(&self.ctx);
        let (files, intent) = (&mut self.files, &mut self.intent);
        let out = crate::ui::style::headless(
            &self.ctx,
            RawInput {
                time: Some(f64::from(self.frame) / 60.),
                screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(1200., 800.))),
                events,
                ..Default::default()
            },
            |ui| {
                egui::CentralPanel::default()
                    .show(ui, |ui| files.show(ui, Theme::BAYOU.paint(), intent, true));
            },
        );
        self.labels = out
            .shapes
            .into_iter()
            .filter_map(|s| match s.shape {
                Shape::Text(t) => Some((t.galley.text().to_owned(), t.pos + t.galley.size() * 0.5)),
                _ => None,
            })
            .collect();
    }
    fn click(&mut self, label: &str, modifiers: Modifiers, double: bool) {
        let pos = self
            .labels
            .iter()
            .find_map(|(l, pos)| (l == label).then_some(*pos))
            .unwrap_or_else(|| panic!("no row {label}"));
        let button = |pressed| Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers,
        };
        self.draw_with(vec![Event::PointerMoved(pos)], modifiers);
        for _ in 0..if double { 2 } else { 1 } {
            self.draw_with(vec![button(true)], modifiers);
            self.draw_with(vec![button(false)], modifiers);
        }
        self.frame += 60;
        self.draw(vec![]);
    }
    fn until(&mut self, what: &str, done: impl Fn(&Browser) -> bool) {
        let start = Instant::now();
        while !done(&self.files) {
            assert!(
                start.elapsed() < pirogue::PATIENCE,
                "timed out waiting for {what}"
            );
            std::thread::sleep(Duration::from_millis(5));
            self.draw(vec![]);
        }
    }
    fn key(&mut self, key: Key, modifiers: Modifiers) {
        self.draw_with(
            vec![Event::Key {
                key,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers,
            }],
            modifiers,
        );
        self.draw(vec![]);
    }
}

#[test]
fn keys_select_rows_and_delete_reviews_only_the_picked_files() {
    let tmp = tempfile::tempdir().unwrap();
    // Browse the folder by the name a person would type, not its canonical form.
    let dir = tmp.path().to_path_buf();
    fs_write(&dir.join("a-first.txt"));
    fs_write(&dir.join("b-second.txt"));
    std::fs::create_dir(dir.join("folder")).unwrap();
    let mut h = Harness::new(&dir);
    // Folders sort first: folder, a-first.txt, b-second.txt.
    assert_eq!(h.files.rows.len(), 3);

    h.key(Key::ArrowDown, Modifiers::NONE);
    h.key(Key::ArrowDown, Modifiers::NONE);
    assert_eq!(h.files.last_row, Some(1));
    assert!(h.files.selection.contains(OsStr::new("a-first.txt")));
    assert_eq!(h.files.selection.len(), 1);
    // Enter would open; selecting never does.
    assert!(h.files.viewer.is_none());

    h.key(Key::ArrowUp, Modifiers::SHIFT);
    assert_eq!(h.files.selection.len(), 2, "Shift+Up extends to the folder");
    h.key(Key::End, Modifiers::NONE);
    assert_eq!(h.files.selection.len(), 1);
    h.key(Key::A, Modifiers::COMMAND);
    assert_eq!(h.files.selection.len(), 3);

    // A re-sort keeps the same entries selected.
    h.files.filter.reverse = !h.files.filter.reverse;
    h.files.filter();
    h.until("the re-sort", |f| f.sorting.is_none());
    assert_eq!(h.files.selection.len(), 3);

    // Shift+Delete is not Delete, even when a slow frame brings the whole shortcut at once.
    let quick = |pressed| Event::Key {
        key: Key::Delete,
        physical_key: None,
        pressed,
        repeat: false,
        modifiers: Modifiers::SHIFT,
    };
    h.draw(vec![quick(true), quick(false)]);
    assert!(!h.files.review.active());

    h.key(Key::Delete, Modifiers::NONE);
    h.until("the review", |f| f.review.planned().is_some());
    let plan = h.files.review.planned().unwrap();
    let mut planned: Vec<_> = plan.items().iter().map(|i| i.path.clone()).collect();
    planned.sort();
    let real = dir.canonicalize().unwrap();
    assert_eq!(
        planned,
        [real.join("a-first.txt"), real.join("b-second.txt")]
    );
    assert_eq!(plan.rejected.len(), 1);
    assert!(plan.rejected[0].contains("folders can't be moved from Files yet"));
    // The review owns the keyboard: Delete again starts nothing new.
    assert!(h.files.review.active());
    assert!(dir.join("a-first.txt").exists() && dir.join("b-second.txt").exists());
}

#[test]
fn delete_on_a_folder_alone_explains_instead_of_reviewing() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().canonicalize().unwrap();
    std::fs::create_dir(dir.join("only-folder")).unwrap();
    let mut h = Harness::new(&dir);
    h.key(Key::ArrowDown, Modifiers::NONE);
    h.key(Key::Delete, Modifiers::NONE);
    assert!(!h.files.review.active());
    assert!(
        h.files
            .error
            .as_deref()
            .is_some_and(|e| e.starts_with("Folders can't be moved from Files yet"))
    );
}

#[test]
fn every_item_that_could_not_be_opened_is_named() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().canonicalize().unwrap();
    // Refused before the platform sees them, so nothing starts here.
    for name in ["one.bat", "two.bat"] {
        std::fs::write(dir.join(name), "").unwrap();
    }
    let mut h = Harness::new(&dir);
    // The second starts while the first may still be on its way.
    h.files.hand_off(Handoff::Open, dir.join("one.bat"));
    h.files.hand_off(Handoff::Open, dir.join("two.bat"));
    h.until("both answers", |b| !b.handing_off());
    let error = h.files.error.clone().unwrap();
    let mut lines: Vec<_> = error.lines().collect();
    lines.sort();
    assert_eq!(lines.len(), 2, "{error}");
    for (line, name) in lines.iter().zip(["one.bat", "two.bat"]) {
        assert!(
            line.starts_with(&format!("{name}: Pirogue does not start")),
            "{error}"
        );
    }
}

#[test]
fn a_click_selects_modifiers_add_and_a_double_click_opens() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().canonicalize().unwrap();
    for name in ["one.txt", "two.txt", "three.txt"] {
        fs_write(&dir.join(name));
    }
    let mut h = Harness::new(&dir);
    h.click("one.txt", Modifiers::NONE, false);
    assert!(h.intent.is_none(), "a click never opens");
    assert!(h.files.selection.contains(OsStr::new("one.txt")));
    h.click("two.txt", Modifiers::COMMAND, false);
    assert_eq!(h.files.selection.len(), 2);
    h.click("one.txt", Modifiers::COMMAND, false);
    assert!(!h.files.selection.contains(OsStr::new("one.txt")));
    // Name order is one, three, two; the anchor is now one.
    h.click("two.txt", Modifiers::SHIFT, false);
    assert_eq!(h.files.selection.len(), 3);
    h.click("three.txt", Modifiers::NONE, true);
    assert!(matches!(&h.intent, Some(Intent::Open(p, None)) if p == &dir.join("three.txt")));
}

#[test]
fn delete_never_reaches_a_row_that_is_not_selected() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().canonicalize().unwrap();
    for name in ["one.txt", "two.txt"] {
        fs_write(&dir.join(name));
    }
    let mut h = Harness::new(&dir);
    h.key(Key::ArrowDown, Modifiers::NONE);
    assert_eq!(h.files.selection.len(), 1);
    // Escape clears the selection; the focus row stays but is not highlighted.
    h.key(Key::Escape, Modifiers::NONE);
    assert!(h.files.selection.is_empty() && h.files.last_row.is_some());
    h.key(Key::Delete, Modifiers::NONE);
    assert!(
        !h.files.review.active(),
        "Delete reviewed an unselected file"
    );
    assert_eq!(
        h.files.error.as_deref(),
        Some("Select one or more files to move.")
    );
    // The same after Ctrl+click takes the only selected entry out.
    h.click("one.txt", Modifiers::NONE, false);
    h.click("one.txt", Modifiers::COMMAND, false);
    assert!(h.files.selection.is_empty());
    h.key(Key::Delete, Modifiers::NONE);
    assert!(
        !h.files.review.active(),
        "Delete reviewed a deselected file"
    );
}

#[test]
fn a_reload_after_files_leave_never_pairs_old_rows_with_new_entries() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().canonicalize().unwrap();
    for name in ["a.txt", "b.txt", "c.txt"] {
        fs_write(&dir.join(name));
    }
    let mut h = Harness::new(&dir);
    h.key(Key::End, Modifiers::NONE);
    assert_eq!(h.files.last_row, Some(2));
    // Two files leave, as after a move, and Files reads the folder again.
    std::fs::remove_file(dir.join("a.txt")).unwrap();
    std::fs::remove_file(dir.join("b.txt")).unwrap();
    h.files.reload();
    h.until("the new listing", |f| f.ready() && f.rows.len() == 1);
    // The highlight followed c.txt by name, and the gone files left the selection.
    assert_eq!(h.files.last_row, Some(0));
    assert_eq!(h.files.selection.len(), 1);
    assert!(h.files.selection.contains(OsStr::new("c.txt")));
}

#[test]
fn quick_ctrl_or_shift_clicks_select_and_never_open() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().canonicalize().unwrap();
    for name in ["one.txt", "two.txt"] {
        fs_write(&dir.join(name));
    }
    std::fs::create_dir(dir.join("folder")).unwrap();
    let mut h = Harness::new(&dir);
    h.click("one.txt", Modifiers::NONE, false);
    h.click("two.txt", Modifiers::COMMAND, true);
    assert!(
        h.intent.is_none(),
        "a quick Ctrl double click opened a file"
    );
    assert!(h.files.selection.contains(OsStr::new("one.txt")));
    h.click("folder", Modifiers::SHIFT, true);
    assert!(h.intent.is_none());
    assert_eq!(
        h.files.root, dir,
        "a quick Shift double click opened the folder"
    );
    assert_eq!(h.files.selection.len(), 3);
}

fn fs_write(path: &Path) {
    std::fs::write(path, b"fixture").unwrap();
}
