//! Write the Mac and documentation icon from the same drawing used by build.rs.
#[path = "../src/logo.rs"]
mod logo;

use image::{ExtendedColorType, ImageEncoder, codecs::png::PngEncoder};
use std::fs::File;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let path = std::env::args_os()
        .nth(1)
        .ok_or("Usage: cargo run --locked --example export_icon -- new-file.png [airceo]")?;
    // Packages use the default colors. `airceo` writes that theme's variant.
    let ink = if std::env::args().nth(2).as_deref() == Some("airceo") {
        &logo::AIRCEO
    } else {
        &logo::DEFAULT
    };
    let side = 1024;
    PngEncoder::new(File::create_new(path)?).write_image(
        &logo::rgba(side, ink),
        side,
        side,
        ExtendedColorType::Rgba8,
    )?;
    Ok(())
}
