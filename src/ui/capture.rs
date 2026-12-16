//! Explicit, single-frame, write-once QA capture. I/O does not overwrite a
//! previous image, including if a path was replaced after parsing the CLI.
use eframe::egui;
use image::{ExtendedColorType, ImageEncoder, codecs::png::PngEncoder};
use std::{
    fs::File,
    io::{self, Write},
    path::PathBuf,
    time::{Duration, Instant},
};

pub struct Capture {
    path: PathBuf,
    start: Instant,
    sent: bool,
}
impl Capture {
    pub fn new(path: PathBuf) -> Self {
        Self {
            path,
            start: Instant::now(),
            sent: false,
        }
    }
    pub fn update(&mut self, ctx: &egui::Context, ready: bool) {
        let img = ctx.input(|i| {
            i.raw.events.iter().find_map(|e| match e {
                egui::Event::Screenshot { image, .. } => Some(image.clone()),
                _ => None,
            })
        });
        if let Some(image) = img {
            if let Err(e) = self.save(&image) {
                eprintln!("Capture failed: {e}");
            }
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        } else if !self.sent
            && (ready || self.start.elapsed() > Duration::from_secs(16))
            && self.start.elapsed() > Duration::from_millis(2100)
        {
            ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot(egui::UserData::default()));
            self.sent = true;
        } else if self.start.elapsed() > Duration::from_secs(20) {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
        ctx.request_repaint_after(Duration::from_millis(40));
    }
    fn save(&self, image: &egui::ColorImage) -> io::Result<()> {
        let mut out = io::BufWriter::new(File::create_new(&self.path)?);
        let data: Vec<u8> = image.pixels.iter().flat_map(|c| c.to_array()).collect();
        PngEncoder::new(&mut out)
            .write_image(
                &data,
                image.width() as u32,
                image.height() as u32,
                ExtendedColorType::Rgba8,
            )
            .map_err(io::Error::other)?;
        out.flush()
    }
}
