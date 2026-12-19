//! Explicit, single-frame, write-once QA capture. I/O does not overwrite a
//! previous image, including if a path was replaced after parsing the CLI.
use eframe::egui;
use image::{ExtendedColorType, ImageEncoder, codecs::png::PngEncoder};
use pirogue::clock::Instant;
use std::{
    fs::File,
    io::{self, Write},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};

pub struct Capture {
    path: PathBuf,
    start: Instant,
    sent: bool,
    /// Filled once the picture is written, or fails to be.
    result: Arc<Mutex<Option<io::Result<()>>>>,
}
impl Capture {
    pub fn new(path: PathBuf) -> Self {
        Self {
            path,
            start: Instant::now(),
            sent: false,
            result: Arc::default(),
        }
    }
    pub fn update(&mut self, ctx: &egui::Context, ready: bool) {
        let saved = self.result.lock().unwrap().take();
        if let Some(saved) = saved {
            if let Err(e) = saved {
                eprintln!("Capture failed: {e}");
            }
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        } else if !self.sent
            && (ready || self.start.elapsed() > Duration::from_secs(16))
            && self.start.elapsed() > Duration::from_millis(2100)
        {
            let (path, result) = (self.path.clone(), self.result.clone());
            let callback = egui::ScreenshotCallback::new(move |image| {
                *result.lock().unwrap() = Some(save(&path, &image));
            });
            ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot(callback));
            self.sent = true;
        } else if self.start.elapsed() > Duration::from_secs(20) {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
        ctx.request_repaint_after(Duration::from_millis(40));
    }
}

fn save(path: &Path, image: &egui::ColorImage) -> io::Result<()> {
    let [width, height] = image.resolution();
    let mut out = io::BufWriter::new(File::create_new(path)?);
    let data: Vec<u8> = image.pixels().iter().flat_map(|c| c.to_array()).collect();
    PngEncoder::new(&mut out)
        .write_image(&data, width as u32, height as u32, ExtendedColorType::Rgba8)
        .map_err(io::Error::other)?;
    out.flush()
}
