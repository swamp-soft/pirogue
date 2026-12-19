//! Drive actual egui responses and the real Recovery worker in a child
//! process with a new, isolated local app-data directory. No desktop input.
use super::*;
use crate::ui::style::{self, Theme};
use egui::{Context, Event, Modifiers, PointerButton, Pos2, RawInput, Rect, Shape, vec2};
use pirogue::{
    disk::{self, Metric},
    job::Control,
};
use std::{env, fs, path::PathBuf, process::Command, time::Instant};

#[derive(Default)]
struct Harness {
    ctx: Context,
    view: Review,
    frame: u32,
    labels: Vec<(String, Pos2)>,
}

impl Harness {
    fn draw(&mut self, events: Vec<Event>) {
        self.frame += 1;
        self.view.poll(&self.ctx);
        let out = crate::ui::style::headless(
            &self.ctx,
            RawInput {
                time: Some(f64::from(self.frame) / 60.),
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(560., 420.))),
                events,
                ..Default::default()
            },
            |ui| self.view.show(ui.ctx(), Theme::BAYOU.paint()),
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

    fn settle(&mut self) {
        for _ in 0..4 {
            self.draw(vec![]);
        }
    }

    fn click(&mut self, name: &str) {
        let pos = if name == "cleanup-code" {
            self.ctx
                .read_response(egui::Id::unique(name))
                .unwrap()
                .rect
                .center()
        } else {
            self.labels
                .iter()
                .find_map(|(label, pos)| (label == name).then_some(*pos))
                .unwrap_or_else(|| panic!("Missing button {name}"))
        };
        assert!((0.0..560.).contains(&pos.x) && (0.0..420.).contains(&pos.y));
        let button = |pressed| Event::PointerButton {
            pos,
            pressed,
            button: PointerButton::Primary,
            modifiers: Modifiers::NONE,
        };
        self.draw(vec![Event::PointerMoved(pos), button(true)]);
        self.draw(vec![button(false)]);
        self.settle();
    }
}

#[test]
fn isolated_review_move() {
    const CHILD: &str = "PIROGUE_PRIVATE_REVIEW_DIR";
    let Some(root) = env::var_os(CHILD) else {
        let root = tempfile::Builder::new()
            .prefix("piro-review-")
            .tempdir()
            .unwrap();
        let result = Command::new(env::current_exe().unwrap())
            .args([
                "--exact",
                "ui::storage::review::tests::isolated_review_move",
            ])
            .env(CHILD, root.path())
            .env("LOCALAPPDATA", root.path())
            .current_dir(root.path())
            .output()
            .unwrap();
        let log = String::from_utf8_lossy(&result.stdout);
        assert!(result.status.success() && log.contains("1 passed"), "{log}");
        return;
    };

    let root = PathBuf::from(root).canonicalize().unwrap();
    assert_eq!(root, env::current_dir().unwrap().canonicalize().unwrap());
    assert_eq!(
        root.parent().unwrap(),
        env::temp_dir().canonicalize().unwrap()
    );
    assert!(
        root.file_name()
            .unwrap()
            .to_string_lossy()
            .starts_with("piro-review-")
    );
    assert_eq!(recovery::location().unwrap(), root.join("Pirogue/Recovery"));
    assert_eq!(fs::read_dir(&root).unwrap().count(), 0);

    let file = root.join("review fixture.txt");
    fs::write(&file, b"unchanged").unwrap();
    let ctl = Control::default();
    let tree = disk::scan(&root, disk::Options::default(), &ctl).unwrap();
    let mut plan = tree.plan(&tree.largest(Metric::Logical, 1), &ctl).unwrap();
    assert_eq!(plan.items().len(), 1);
    let token = plan.recovery_token();
    assert!(plan.recovery_blocked.is_none());
    // Model the disabled drive even when CI uses a volume with a working bin.
    let blocked = "The Windows Recycle Bin is disabled on this drive.";
    plan.recycle_blocked = Some(blocked);

    let mut ui = Harness::default();
    style::fonts(&ui.ctx);
    Theme::BAYOU.apply(&ui.ctx);
    ui.view.plan = Some(plan);
    ui.settle();
    assert!(ui.labels.iter().any(|(s, _)| s == blocked));
    assert!(
        !ui.labels
            .iter()
            .any(|(s, _)| s == "Move file" || s.starts_with("TRASH "))
    );
    // A reversible move needs no typed code: the button confirms it, and the worker
    // still checks the reviewed plan's code.
    ui.click("Pirogue Recovery");
    assert!(
        ui.ctx
            .read_response(egui::Id::unique("cleanup-code"))
            .is_none()
    );
    ui.click("Recycle Bin");
    assert!(ui.labels.iter().any(|(s, _)| s == blocked));
    assert!(!ui.labels.iter().any(|(s, _)| s == "Move file"));
    assert_eq!(fs::read(&file).unwrap(), b"unchanged");
    assert!(!root.join("Pirogue").exists());
    ui.click("Pirogue Recovery");
    assert!(!token.is_empty());
    ui.click("Move file");
    let start = Instant::now();
    while ui.view.busy() && start.elapsed() < Duration::from_secs(10) {
        std::thread::sleep(Duration::from_millis(10));
        ui.draw(vec![]);
    }
    let result = ui.view.done.as_ref().expect("missing worker outcome");
    assert_eq!(result.moved, 1, "{:?}", result.errors);
    assert!(!file.exists());
    let entries = recovery::list().unwrap();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].original, file);
    recovery::restore(&entries[0].key).unwrap();
    assert_eq!(fs::read(&file).unwrap(), b"unchanged");
    assert!(recovery::list().unwrap().is_empty());
}
