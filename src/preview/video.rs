//! Silent local motion preview. FFmpeg receives an already opened, seekable
//! file on descriptor 0. No URLs, playlists, file paths or user arguments are
//! passed to its protocol, format or filter parsers.
use super::pipe;
use crate::{
    files::{invalid, regular},
    job::{Control, Job},
};
use crossbeam_channel::{Receiver, SendTimeoutError, Sender, bounded};
use serde::Deserialize;
use std::{
    fs::File,
    io::{self, Read},
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};

const INPUT: &[&str] = &[
    "-v",
    "error",
    "-max_alloc",
    "134217728",
    "-protocol_whitelist",
    "fd",
    "-format_whitelist",
    "mov,mp4,m4a,3gp,3g2,mj2,matroska,webm,avi,mpeg,mpegts,flv",
    "-max_pixels",
    "34000000",
    "-threads",
    "2",
    "-fd",
    "0",
    "-i",
    "fd:",
];

#[derive(Debug, Clone)]
pub struct Video {
    path: PathBuf,
    pub original: [u32; 2],
    pub codec: String,
    pub duration: Option<f64>,
    pub fps: f64,
    aspect: f64,
}
#[derive(Deserialize, Default)]
struct Probe {
    streams: Vec<Stream>,
    #[serde(default)]
    format: Format,
}
#[derive(Deserialize, Default)]
struct Format {
    duration: Option<String>,
}
#[derive(Deserialize)]
struct Stream {
    codec_name: String,
    width: u32,
    height: u32,
    duration: Option<String>,
    avg_frame_rate: Option<String>,
    sample_aspect_ratio: Option<String>,
    #[serde(default)]
    side_data_list: Vec<Side>,
}
#[derive(Deserialize)]
struct Side {
    rotation: Option<i32>,
}

fn ratio(s: &str) -> Option<f64> {
    let (a, b) = s.split_once(['/', ':'])?;
    let n = a.parse::<f64>().ok()? / b.parse::<f64>().ok()?;
    (n > 0. && n.is_finite()).then_some(n)
}
fn duration(s: &str) -> Option<f64> {
    s.parse::<f64>().ok().filter(|t| *t > 0. && *t <= 604800.)
}

pub(super) fn probe(path: &Path, file: File, ctl: &Control) -> io::Result<Video> {
    let args = [
        "-select_streams",
        "V:0",
        "-show_entries",
        "stream=height,width,codec_name,duration,avg_frame_rate,sample_aspect_ratio:stream_side_data=rotation:format=duration",
        "-of",
        "json",
    ];
    let buf = pipe::read(
        "ffprobe",
        &[args.as_slice(), INPUT].concat(),
        file,
        256 << 10,
        ctl,
    )?;
    let probe: Probe = serde_json::from_slice(&buf)?;
    let Some(stream) = probe.streams.into_iter().next() else {
        return Err(invalid("No video stream"));
    };
    let [w, h] = [stream.width, stream.height];
    if w == 0 || h == 0 || w > 16_384 || h > 16_384 || u64::from(w) * u64::from(h) > 34_000_000 {
        return Err(invalid("Unsupported frame size (34 megapixel limit)"));
    }
    let duration = stream
        .duration
        .as_deref()
        .and_then(duration)
        .or_else(|| probe.format.duration.as_deref().and_then(duration));
    let fps = stream
        .avg_frame_rate
        .as_deref()
        .and_then(ratio)
        .unwrap_or(30.)
        .clamp(1., 60.);
    let sar = stream
        .sample_aspect_ratio
        .as_deref()
        .and_then(ratio)
        .unwrap_or(1.)
        .clamp(0.1, 10.);
    let rotated = stream
        .side_data_list
        .iter()
        .filter_map(|s| s.rotation)
        .any(|n| n.rem_euclid(180) == 90);
    let aspect = f64::from(w) / f64::from(h) * sar;
    Ok(Video {
        path: path.to_owned(),
        duration,
        codec: stream.codec_name,
        original: if rotated { [h, w] } else { [w, h] },
        aspect: if rotated { 1. / aspect } else { aspect },
        fps,
    })
}

/// One NV12 image. A dedicated luma plane is followed by interleaved UV pairs.
/// The renderer performs limited-range BT.709 conversion on the GPU.
pub struct Frame {
    pub size: [u32; 2],
    pub pts: f64,
    pub nv12: Vec<u8>,
}

pub struct Player {
    frames: Receiver<Arc<Frame>>,
    decoder: Option<Job<()>>,
    pub fps: f64,
    pub size: [u32; 2],
}
impl Player {
    /// Poll without blocking the event loop. Drain buffered frames before EOF.
    pub fn poll(&mut self) -> io::Result<Option<Arc<Frame>>> {
        if let Ok(frame) = self.frames.try_recv() {
            return Ok(Some(frame));
        }
        if let Some(result) = Job::poll(&mut self.decoder) {
            result?;
        }
        Ok(self.frames.try_recv().ok())
    }
    pub fn ended(&self) -> bool {
        self.decoder.is_none() && self.frames.is_empty()
    }
}

impl Video {
    fn fitted(&self, bounds: [u32; 2]) -> [u32; 2] {
        let [w, h] = bounds.map(|n| f64::from(n.clamp(2, 3840)));
        let height = (w / self.aspect)
            .min(h)
            .min(f64::from(self.original[1]))
            .min((8_294_400. / self.aspect).sqrt());
        let even = |n: f64| (n as u32).max(2) & !1;
        [even(height * self.aspect), even(height)]
    }
    pub fn play(&self, seconds: f64, bounds: [u32; 2]) -> Player {
        let path = self.path.clone();
        let start = if seconds.is_finite() {
            seconds.clamp(0., self.duration.unwrap_or(604800.))
        } else {
            0.
        };
        let size = self.fitted(bounds);
        let fps = self.fps.min(if size[0] * size[1] > 2_100_000 {
            30.
        } else {
            60.
        });
        let (tx, frames) = bounded(2);
        let decoder = Job::start("video preview", move |ctl| {
            decode(&path, start, size, fps, tx, ctl)
        });
        Player {
            frames,
            decoder: Some(decoder),
            fps,
            size,
        }
    }
}

fn decode(
    path: &Path,
    start: f64,
    size: [u32; 2],
    fps: f64,
    tx: Sender<Arc<Frame>>,
    ctl: &Control,
) -> io::Result<()> {
    ctl.check()?;
    let file = regular(path)?;
    let position = format!("{start:.6}");
    let [width, height] = size;
    let filter = format!(
        "fps={fps:.6},scale={width}:{height}:flags=bilinear:out_color_matrix=bt709:out_range=tv,setsar=1"
    );
    let pre = ["-nostdin", "-filter_threads", "1", "-ss", &position];
    let post = [
        "-map", "0:V:0", "-an", "-sn", "-dn", "-vf", &filter, "-pix_fmt", "nv12", "-threads", "1",
        "-f", "rawvideo", "pipe:1",
    ];
    let (mut proc, mut stdout) = pipe::Process::start(
        "ffmpeg",
        &[pre.as_slice(), INPUT, post.as_slice()].concat(),
        file,
    )?;
    let length = (width * height) as usize * 3 / 2;
    // An independent supervisor can close the child even if reading from the
    // pipe blocks. A paused or hidden player applies bounded backpressure.
    let reader = ctl.clone();
    let (done, status) = bounded(1);
    std::thread::Builder::new()
        .name("video frames".into())
        .spawn(move || {
            let result = (|| {
                let mut count = 0u64;
                loop {
                    reader.check()?;
                    let mut bytes = vec![0; length];
                    if stdout.read(&mut bytes[..1])? == 0 {
                        if count == 0 {
                            return Err(invalid(
                                "No decoded frames. Check that FFmpeg supports the fd protocol.",
                            ));
                        }
                        return Ok(());
                    }
                    stdout.read_exact(&mut bytes[1..])?;
                    let mut frame = Arc::new(Frame {
                        size,
                        pts: start + count as f64 / fps,
                        nv12: bytes,
                    });
                    loop {
                        reader.check()?;
                        reader.add(1, 0);
                        match tx.send_timeout(frame, Duration::from_millis(100)) {
                            Ok(()) => break,
                            Err(SendTimeoutError::Timeout(f)) => frame = f,
                            Err(SendTimeoutError::Disconnected(_)) => return Ok(()),
                        }
                    }
                    count += 1;
                }
            })();
            let _ = done.send(result);
        })?;
    let mut last = Instant::now();
    let mut generation = 0;
    let mut complete = false;
    loop {
        ctl.check()?;
        if !complete {
            match status.recv_timeout(Duration::from_millis(50)) {
                Ok(r) => {
                    r?;
                    complete = true;
                }
                Err(crossbeam_channel::RecvTimeoutError::Timeout) => (),
                Err(_) => return Err(io::Error::other("Video input worker stopped")),
            }
        } else {
            std::thread::sleep(Duration::from_millis(5));
        }
        if proc.finished()? && complete {
            return Ok(());
        }
        let step = ctl.progress().0;
        if step != generation {
            generation = step;
            last = Instant::now();
        }
        if last.elapsed() > Duration::from_secs(20) {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "Video decoder stalled",
            ));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn scale_and_frame_budget() {
        let mut v = Video {
            path: "test".into(),
            duration: None,
            codec: String::new(),
            original: [7680, 4320],
            fps: 30.,
            aspect: 16. / 9.,
        };
        assert_eq!(v.fitted([4096, 4096]), [3840, 2160]);
        assert_eq!(v.fitted([1000, 800]), [1000, 562]);
        v.aspect = 9. / 16.;
        assert_eq!(v.fitted([640, 1080]), [606, 1080]);
        assert_eq!(ratio("30000/1001"), Some(30000. / 1001.));
        assert!(ratio("1:0").is_none());
        assert!(duration("NaN").is_none());
    }

    #[test]
    #[ignore = "set PIROGUE_TEST_VIDEO to a 3 s 30 fps 1920×1080 testsrc2 MP4"]
    fn actual_motion_preview() {
        let path = PathBuf::from(std::env::var_os("PIROGUE_TEST_VIDEO").unwrap());
        let v = probe(&path, regular(&path).unwrap(), &Control::default()).unwrap();
        assert_eq!(v.original, [1920, 1080]);
        assert_eq!(v.duration, Some(3.));
        let mut player = v.play(1., [640, 360]);
        let start = Instant::now();
        let mut frames = 0;
        let mut first = None;
        while !player.ended() {
            if let Some(frame) = player.poll().unwrap() {
                assert_eq!(frame.nv12.len(), 640 * 360 * 3 / 2);
                assert_eq!(frame.pts, 1. + frames as f64 / 30.);
                let hash = blake3::hash(&frame.nv12);
                if frames == 0 {
                    first = Some(hash);
                }
                if frames == 45 {
                    assert_ne!(Some(hash), first);
                }
                frames += 1;
            } else {
                std::thread::sleep(Duration::from_millis(5))
            }
            assert!(start.elapsed() < Duration::from_secs(35));
        }
        assert_eq!(frames, 60);
    }
}
