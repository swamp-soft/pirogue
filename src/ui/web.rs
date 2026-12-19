//! The browser demo's entry points. The page calls `start` with a canvas, then `show` and
//! `set_theme` from its own controls. The whole interface after that is the desktop's own.
use super::{Desktop, Intent, Page, Workbench, style::Theme};
use crate::Options;
use eframe::{WebOptions, WebRunner, egui::Context};
use std::cell::RefCell;
use std::path::Path;
use wasm_bindgen::prelude::*;
use web_sys::HtmlCanvasElement;

/// Faces for `style::fonts`, under the file names its lists already look for.
pub(super) const FONTS: [(&str, &[u8]); 4] = [
    (
        "Inter-Regular.ttf",
        include_bytes!("../../web/fonts/sans.ttf"),
    ),
    (
        "Inter-SemiBold.ttf",
        include_bytes!("../../web/fonts/sans-semibold.ttf"),
    ),
    (
        "CascadiaMono.ttf",
        include_bytes!("../../web/fonts/mono.ttf"),
    ),
    (
        "consolab.ttf",
        include_bytes!("../../web/fonts/mono-bold.ttf"),
    ),
];

thread_local! {
    static PAGE: RefCell<Option<(WebRunner, Context)>> = const { RefCell::new(None) };
}

fn page(name: &str) -> Page {
    Page::ALL
        .into_iter()
        .find(|p| p.name().eq_ignore_ascii_case(name))
        .unwrap_or(Page::Terminal)
}

/// Run the demo in `canvas`, open on one page. Resolves once the first frame can be drawn.
#[wasm_bindgen]
pub async fn start(
    canvas: HtmlCanvasElement,
    page_name: String,
    theme: String,
) -> Result<(), JsValue> {
    let mut options = Options::at(pirogue::web::PROJECT.into());
    options.page = page(&page_name);
    options.theme = Theme::parse(&theme).unwrap_or_default();
    // The browser owns the window, so the title bar shows no window buttons.
    options.native_frame = true;
    let runner = WebRunner::new();
    let handle = runner.clone();
    runner
        .start(
            canvas,
            WebOptions::default(),
            Box::new(move |cc| {
                let ctx = cc.egui_ctx.clone();
                let desktop = Desktop::new(cc, options);
                desktop.window(|app| app.example(&ctx));
                PAGE.set(Some((handle, ctx)));
                Ok(Box::new(desktop))
            }),
        )
        .await
}

impl Workbench {
    /// Give every page something to show before the visitor first opens it.
    fn example(&mut self, ctx: &Context) {
        let project = Path::new(pirogue::web::PROJECT);
        self.browser.preview(ctx, project.join("README.md"), None);
        self.find.set(project, Some("cart_total"));
        self.storage.open(project, true);
    }
}

fn change(intent: Intent) {
    PAGE.with_borrow(|page| {
        if let Some((runner, ctx)) = page
            && let Some(desktop) = runner.app_mut::<Desktop>()
        {
            desktop.window(|app| {
                app.overlay = None;
                app.terminals.close_dialog();
                app.accept(ctx, intent);
            });
        }
    });
}

/// Switch pages. Unknown names open the terminal.
#[wasm_bindgen]
pub fn show(page_name: &str) {
    change(Intent::Page(page(page_name)));
}

/// Switch themes by id. Unknown ids select the default.
#[wasm_bindgen]
pub fn set_theme(theme: &str) {
    change(Intent::Theme(Theme::parse(theme).unwrap_or_default()));
}
