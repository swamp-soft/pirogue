//! A page can't read the clipboard by itself. The browser hands over text when the visitor
//! presses its paste key, which the workbench receives as an ordinary paste event.
use super::Profile;
use crate::{files::invalid, job::Control};
use image::RgbaImage;
use std::{io, path::PathBuf};

pub struct Screenshot {
    pub file: PathBuf,
    pub dimensions: (u32, u32),
    pub thumbnail: RgbaImage,
    pub bytes: u64,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Mode {
    Paste,
    Image,
    Path,
    MissingImage,
    CtrlV,
    AltV,
    Text,
}

pub enum Paste {
    Text(String),
    Path {
        word: String,
        shot: Screenshot,
    },
    Shortcut {
        client: &'static str,
        keys: &'static [u8],
    },
    Handled,
}

#[derive(Clone, Copy, Debug)]
pub struct Request(Mode);

impl Request {
    pub fn new(mode: Mode) -> Self {
        Self(mode)
    }
    pub fn check(self) -> io::Result<()> {
        Ok(())
    }
    pub fn prepare(self, _: Option<u32>, _: Profile, _: &Control) -> io::Result<Paste> {
        match self.0 {
            Mode::MissingImage => Ok(Paste::Handled),
            _ => Err(invalid(
                "In this browser demo, paste text with Ctrl+V. Images need the desktop app.",
            )),
        }
    }
}

pub fn read_text(_: &Control) -> io::Result<String> {
    Err(invalid("Programs can't read your clipboard in this demo"))
}
