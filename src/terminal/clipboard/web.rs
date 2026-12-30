//! A page can't read the clipboard by itself. The browser hands over text when the visitor
//! presses its paste key, which the workbench receives as an ordinary paste event.
use super::{
    Profile,
    input::{self, Shell},
    recipient::{self, Client, Recipient},
};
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
    Files {
        paste: input::Checked,
        expected: Recipient,
    },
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

pub fn prepare_files(
    root: Option<u32>,
    profile: Profile,
    paths: &[PathBuf],
    ctl: &Control,
) -> io::Result<Paste> {
    ctl.check()?;
    let target = recipient::current(root)?;
    if target.client == Client::Monitor {
        return Err(invalid(
            "Use a shell tab for paste. Hogwatch treats keys as commands.",
        ));
    }
    if !target.resolved {
        return Err(invalid(
            "Could not identify a single foreground program in this tab. Paste again when one program is active.",
        ));
    }
    let shell = match target.client {
        Client::Shell(shell) => shell,
        _ => Shell::from_profile(profile),
    };
    let text = input::path_words_for(shell, paths)?;
    let paste = input::prepare_paste(&text)?;
    ctl.check()?;
    if !target.matches_current(root) {
        return Err(invalid("The active program changed. Paste again."));
    }
    Ok(Paste::Files {
        paste,
        expected: target,
    })
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Request(Mode);

impl Request {
    pub fn new(mode: Mode) -> Self {
        Self(mode)
    }
    pub fn mode(self) -> Mode {
        self.0
    }
    pub fn with_mode(self, mode: Mode) -> Self {
        Self(mode)
    }
    pub fn check(self) -> io::Result<()> {
        Ok(())
    }
    pub fn prepare(&mut self, _: Option<u32>, _: Profile, _: &Control) -> io::Result<Paste> {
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

pub fn read_text_request(_: &mut Request, ctl: &Control) -> io::Result<String> {
    read_text(ctl)
}
