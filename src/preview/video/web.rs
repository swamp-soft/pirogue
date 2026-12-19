//! The browser demo has no FFmpeg, so it never opens a video. These types keep the viewer's
//! playback code compiling unchanged.
use crate::files::invalid;
use std::{io, sync::Arc};

#[derive(Debug, Clone)]
pub struct Video {
    pub original: [u32; 2],
    pub codec: String,
    pub duration: Option<f64>,
    pub fps: f64,
}

pub struct Frame {
    pub size: [u32; 2],
    pub pts: f64,
    pub nv12: Vec<u8>,
}

pub struct Player {
    pub fps: f64,
    pub size: [u32; 2],
}

impl Player {
    pub fn poll(&mut self) -> io::Result<Option<Arc<Frame>>> {
        Err(invalid("Video needs the desktop app"))
    }
    pub fn ended(&self) -> bool {
        true
    }
}

impl Video {
    pub fn play(&self, _seconds: f64, size: [u32; 2]) -> Player {
        Player {
            fps: self.fps,
            size,
        }
    }
}
