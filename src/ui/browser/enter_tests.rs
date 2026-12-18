//! Enter while a typed filter is still being applied. Nothing here moves or opens a file.
use super::*;
use crate::ui::style::{self, Theme};
use egui::{Context, Event, RawInput};

fn draw(ctx: &Context, files: &mut Browser, intent: &mut Option<Intent>, events: Vec<Event>) {
    files.poll(ctx);
    let _ = crate::ui::style::headless(
        ctx,
        RawInput {
            screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(1200., 800.))),
            events,
            ..Default::default()
        },
        |ui| {
            egui::CentralPanel::default()
                .show(ui, |ui| files.show(ui, Theme::BAYOU.paint(), intent, true));
        },
    );
}

fn until(
    ctx: &Context,
    files: &mut Browser,
    intent: &mut Option<Intent>,
    what: &str,
    done: impl Fn(&Browser, &Option<Intent>) -> bool,
) {
    let start = Instant::now();
    while !done(files, intent) {
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "timed out waiting for {what}"
        );
        std::thread::sleep(Duration::from_millis(5));
        draw(ctx, files, intent, vec![]);
    }
}

fn enter() -> Event {
    Event::Key {
        key: Key::Enter,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: Modifiers::NONE,
    }
}

#[test]
fn enter_after_a_filter_that_matched_nothing_opens_the_new_match() {
    let tmp = tempfile::tempdir().unwrap();
    for name in ["alpha.txt", "beta.txt"] {
        std::fs::write(tmp.path().join(name), b"x").unwrap();
    }
    let ctx = Context::default();
    style::fonts(&ctx);
    Theme::BAYOU.apply(&ctx);
    let mut files = Browser::default();
    let mut intent = None;
    files.open(tmp.path());
    until(&ctx, &mut files, &mut intent, "the listing", |f, _| {
        f.rows.len() == 2 && f.ready()
    });
    // A filter that matches nothing, applied.
    files.filter.text = "zzz".into();
    files.filter();
    until(&ctx, &mut files, &mut intent, "no matches", |f, _| {
        f.rows.is_empty() && f.ready()
    });
    // The person types a matching filter and presses Enter before it is applied.
    files.filter.text = "beta".into();
    files.delayed = Some(Instant::now());
    draw(&ctx, &mut files, &mut intent, vec![enter()]);
    until(
        &ctx,
        &mut files,
        &mut intent,
        "the match to open",
        |_, i| i.is_some(),
    );
    let Some(Intent::Open(path, None)) = intent else {
        panic!("expected to open beta.txt");
    };
    assert_eq!(path.file_name().unwrap(), "beta.txt");
}

#[test]
fn a_failed_sort_never_opens_a_stale_row() {
    let ctx = Context::default();
    let mut files = Browser {
        open_when_sorted: true,
        keep: Some("kept.txt".into()),
        ..Browser::default()
    };
    files.sorting = Some(Job::start("sort entries", |_| {
        Err(std::io::Error::other("stopped"))
    }));
    let start = Instant::now();
    while files.sorting.is_some() {
        assert!(start.elapsed() < Duration::from_secs(10));
        std::thread::sleep(Duration::from_millis(5));
        files.poll(&ctx);
    }
    assert!(!files.open_when_sorted);
    assert!(files.keep.is_none());
    assert!(files.error.is_some());
}
