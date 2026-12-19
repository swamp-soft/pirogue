//! Optional local media decoders. Only fixed program names and locally
//! generated parameters. No shell or current-directory executable lookup.
use crate::{
    files::{invalid, read_limited},
    job::Control,
};
use std::{
    fs::File,
    io,
    path::PathBuf,
    process::{Child, ChildStdout, Command, Stdio},
    sync::mpsc,
    time::{Duration, Instant},
};

fn program(name: &str) -> io::Result<PathBuf> {
    if name == "@piro-pdf" {
        #[cfg(any(windows, target_os = "macos"))]
        return std::env::current_exe();
        #[cfg(target_os = "linux")]
        return Ok(PathBuf::from("/proc/self/exe"));
    }
    // Only fixed program names reach this lookup: a name is never a path, so
    // it cannot escape the directories below however a caller derives it.
    if name.is_empty() || !name.bytes().all(|b| b.is_ascii_alphanumeric()) {
        return Err(invalid("Invalid decoder name"));
    }
    let mut dirs = Vec::new();
    if let Some(path) = std::env::var_os("PIROGUE_MEDIA_DIR").map(PathBuf::from) {
        if !path.is_absolute() {
            return Err(invalid("PIROGUE_MEDIA_DIR must be absolute"));
        }
        dirs.push(path);
    }
    #[cfg(windows)]
    {
        if let Some(home) = crate::files::home() {
            dirs.push(home.join("scoop/apps/ffmpeg/current/bin"));
        }
        dirs.push(PathBuf::from(r"C:\Program Files\ffmpeg\bin"));
    }
    #[cfg(target_os = "linux")]
    dirs.push(PathBuf::from("/usr/bin"));
    #[cfg(target_os = "macos")]
    dirs.extend([
        PathBuf::from("/opt/homebrew/bin"),
        PathBuf::from("/usr/local/bin"),
    ]);
    let filename = format!("{name}{}", std::env::consts::EXE_SUFFIX);
    dirs.into_iter()
        .map(|d| d.join(&filename))
        .find(|p| p.is_file())
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::NotFound,
                format!("Missing {filename}. Install FFmpeg 7+ or set PIROGUE_MEDIA_DIR."),
            )
        })
}

pub(super) struct Process(Child);
impl Drop for Process {
    fn drop(&mut self) {
        if !matches!(self.0.try_wait(), Ok(Some(_))) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
}
impl Process {
    pub fn start(tool: &str, args: &[&str], file: File) -> io::Result<(Self, ChildStdout)> {
        let path = program(tool)?;
        let mut cmd = Command::new(&path);
        cmd.args(args)
            .current_dir(
                path.parent()
                    .ok_or_else(|| invalid("Missing decoder path"))?,
            )
            .stdin(file)
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .env_remove("FFREPORT")
            .env_remove("AV_LOG_FORCE_COLOR")
            .env("LC_ALL", "C");
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x08000000); // CREATE_NO_WINDOW
        }
        let mut proc = Self(cmd.spawn()?);
        let out = proc
            .0
            .stdout
            .take()
            .ok_or_else(|| io::Error::other("Missing decoder output"))?;
        Ok((proc, out))
    }
    pub fn finished(&mut self) -> io::Result<bool> {
        match self.0.try_wait()? {
            None => Ok(false),
            Some(exit) if exit.success() => Ok(true),
            Some(_) => Err(invalid(
                "Cannot decode this file. Check the format, encryption and installed decoder version.",
            )),
        }
    }
}

pub(super) fn read(
    tool: &str,
    args: &[&str],
    file: File,
    max: usize,
    ctl: &Control,
) -> io::Result<Vec<u8>> {
    ctl.check()?;
    let (mut process, stdout) = Process::start(tool, args, file)?;
    let (tx, rx) = mpsc::sync_channel(1);
    std::thread::Builder::new()
        .name("media output".into())
        .spawn(move || {
            let _ = tx.send(read_limited(stdout, max));
        })?;
    let start = Instant::now();
    let mut result = None;
    loop {
        ctl.check()?;
        if start.elapsed() > Duration::from_secs(20) {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "Media probe timed out",
            ));
        }
        if result.is_none() {
            match rx.recv_timeout(Duration::from_millis(25)) {
                Ok(bytes) => result = Some(bytes?),
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    return Err(io::Error::other("Media worker interrupted"));
                }
                Err(mpsc::RecvTimeoutError::Timeout) => continue,
            }
        }
        if process.finished()? {
            return result.ok_or_else(|| invalid("Missing media output"));
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decoder_names_are_fixed_words_and_never_paths() {
        // The in-process PDF worker resolves to this executable.
        assert!(program("@piro-pdf").is_ok());
        // A known decoder either resolves inside a trusted directory or
        // reports the install hint, never a name error.
        for name in ["ffmpeg", "ffprobe"] {
            match program(name) {
                Ok(path) => assert!(path.is_absolute(), "{path:?}"),
                Err(e) => assert!(e.to_string().contains("Missing"), "{e}"),
            }
        }
        // Anything that is not a plain word is refused before any lookup.
        for name in [
            "",
            "../ffmpeg",
            "ff/mpeg",
            r"ff\mpeg",
            "ff probe",
            "ffmpeg.exe",
            "ff-mpeg",
        ] {
            let err = program(name).unwrap_err();
            assert_eq!(err.kind(), io::ErrorKind::InvalidInput, "{name}");
        }
    }
}
