//! CPU-only PDF rendering in a short-lived worker with a capped memory
//! budget, timeout, and fixed binary response format. No script or link actions.
use super::{Picture, pipe};
use crate::{
    files::{invalid, read_limited},
    job::Control,
};
use std::{
    fs::File,
    io::{self, Write},
};

const SIDE: u32 = 2400;
const MAX_PAGES: u32 = 100_000;
const INPUT: usize = 64 << 20;
const BUDGET: usize = 768 << 20;
const MAGIC: &[u8; 4] = b"KPF1";

pub(super) fn render(file: File, page: u32, max_side: usize, ctl: &Control) -> io::Result<Picture> {
    let side = max_side.clamp(1, SIDE as usize) as u32;
    if !(1..=MAX_PAGES).contains(&page) || file.metadata()?.len() > INPUT as u64 {
        return Err(invalid(
            "PDF preview supports pages 1–100000 and files up to 64 MiB",
        ));
    }
    let data = pipe::read(
        "@piro-pdf",
        &["--pdf-worker", &page.to_string(), &side.to_string()],
        file,
        16 + 4 * (side * side) as usize,
        ctl,
    )?;
    ctl.check()?;
    decode(data, page, side)
}
fn decode(mut data: Vec<u8>, page: u32, side: u32) -> io::Result<Picture> {
    let bad = || invalid("Invalid PDF worker response");
    if data.len() < 16 || !data.starts_with(MAGIC) {
        return Err(bad());
    }
    let field = |start: usize| {
        u32::from_le_bytes([
            data[start],
            data[start + 1],
            data[start + 2],
            data[start + 3],
        ])
    };
    let (n, w, h) = (field(4), field(8), field(12));
    if n < page
        || n > MAX_PAGES
        || w == 0
        || h == 0
        || w.max(h) > side
        || side > SIDE
        || data.len() != 16 + 4 * (w * h) as usize
    {
        return Err(bad());
    }
    data.drain(..16);
    let pixels = image::RgbaImage::from_raw(w, h, data).ok_or_else(bad)?;
    Ok(Picture {
        pixels,
        original: [w, h],
        pages: Some((page, n)),
    })
}

/// Only the desktop host dispatches this internal entry point, before
/// graphics startup. A document arrives on a regular inherited file handle.
pub fn pdf_worker() -> io::Result<bool> {
    let mut args = std::env::args_os().skip(1);
    if args.next().as_deref() != Some(std::ffi::OsStr::new("--pdf-worker")) {
        return Ok(false);
    }
    let mut number = || {
        args.next()
            .and_then(|s| s.to_str()?.parse::<u32>().ok())
            .ok_or_else(|| invalid("Invalid PDF argument"))
    };
    let page = number()?;
    let side = number()?;
    if args.next().is_some() || !(1..=MAX_PAGES).contains(&page) || !(1..=SIDE).contains(&side) {
        return Err(invalid("Invalid PDF page or size"));
    }
    let file = worker_input()?;
    let meta = file.metadata()?;
    if !meta.is_file() || meta.len() > INPUT as u64 {
        return Err(invalid("Expected a PDF below 64 MiB"));
    }
    let data = read_limited(file, INPUT)?;
    let mut out = io::stdout().lock();
    raster(data, page, side, &mut out)?;
    out.flush()?;
    Ok(true)
}

// Darwin counts the process's existing mappings (including the shared
// library cache) against RLIMIT_AS and rejects a cap below current usage.
// Measure this worker before reading any document bytes. Existing stricter
// limits still win in worker_input.
#[cfg(target_os = "macos")]
fn worker_address_limit() -> io::Result<u64> {
    let mut stats = std::mem::MaybeUninit::<libc::proc_taskinfo>::uninit();
    let length = size_of::<libc::proc_taskinfo>() as i32;
    // SAFETY: this process's PID is valid. PROC_PIDTASKINFO writes one
    // aligned proc_taskinfo into the supplied buffer. Require an exact
    // byte count before reading any field.
    let mapped = unsafe {
        if libc::proc_pidinfo(
            std::process::id() as libc::pid_t,
            libc::PROC_PIDTASKINFO,
            0,
            stats.as_mut_ptr().cast(),
            length,
        ) != length
        {
            return Err(io::Error::other("PDF worker memory baseline unavailable"));
        }
        stats.assume_init().pti_virtual_size
    };
    mapped
        .checked_add(BUDGET as u64)
        .filter(|_| mapped > 0)
        .ok_or_else(|| invalid("Invalid PDF worker memory baseline"))
}

#[cfg(unix)]
fn worker_input() -> io::Result<File> {
    use rustix::process::{Resource, Rlimit, getrlimit, setrlimit};
    use std::os::fd::AsFd;
    if rustix::fs::FileType::from_raw_mode(rustix::fs::fstat(io::stdout())?.st_mode)
        != rustix::fs::FileType::Fifo
    {
        return Err(invalid("Expected a PDF response pipe"));
    }
    for (resource, max) in [
        #[cfg(target_os = "macos")]
        (Resource::As, worker_address_limit()?),
        #[cfg(not(target_os = "macos"))]
        (Resource::As, BUDGET as u64),
        (Resource::Core, 0),
        (Resource::Cpu, 18),
    ] {
        let old = getrlimit(resource);
        let ceiling = Some(
            old.maximum
                .unwrap_or(max)
                .min(old.current.unwrap_or(max))
                .min(max),
        );
        setrlimit(
            resource,
            Rlimit {
                current: ceiling,
                maximum: ceiling,
            },
        )?;
    }
    Ok(File::from(io::stdin().as_fd().try_clone_to_owned()?))
}

#[cfg(windows)]
fn worker_input() -> io::Result<File> {
    use std::os::windows::io::{AsHandle, AsRawHandle};
    use windows::Win32::{
        Foundation::{CloseHandle, HANDLE},
        Storage::FileSystem::{FILE_TYPE_PIPE, GetFileType},
        System::{
            JobObjects::{
                AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_ACTIVE_PROCESS,
                JOB_OBJECT_LIMIT_PROCESS_MEMORY, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
                JobObjectExtendedLimitInformation, SetInformationJobObject,
            },
            Threading::GetCurrentProcess,
        },
    };
    let out = io::stdout();
    // SAFETY: stdout is live and its handle is borrowed only for this query.
    if unsafe { GetFileType(HANDLE(out.as_raw_handle())) } != FILE_TYPE_PIPE {
        return Err(invalid("Expected a PDF response pipe"));
    }
    let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
    limits.BasicLimitInformation.LimitFlags =
        JOB_OBJECT_LIMIT_PROCESS_MEMORY | JOB_OBJECT_LIMIT_ACTIVE_PROCESS;
    limits.BasicLimitInformation.ActiveProcessLimit = 1;
    limits.ProcessMemoryLimit = BUDGET;
    // SAFETY: only this worker joins the unnamed job. The precise native
    // structure is live for the call. Closing the sole handle is safe since
    // Windows keeps the job alive while it has a member process.
    unsafe {
        let job = CreateJobObjectW(None, None)?;
        let result = SetInformationJobObject(
            job,
            JobObjectExtendedLimitInformation,
            std::ptr::from_ref(&limits).cast(),
            std::mem::size_of_val(&limits) as u32,
        )
        .and_then(|()| AssignProcessToJobObject(job, GetCurrentProcess()));
        CloseHandle(job)?;
        result?;
    }
    Ok(File::from(io::stdin().as_handle().try_clone_to_owned()?))
}
fn raster(data: Vec<u8>, page: u32, side: u32, mut out: impl Write) -> io::Result<()> {
    use hayro::{
        PixmapSettings, RenderCache, hayro_syntax::Pdf, vello_cpu::color::palette::css::WHITE,
    };
    if memchr::memmem::find(&data[..data.len().min(1024)], b"%PDF-").is_none() {
        return Err(invalid("Missing PDF header"));
    }
    let pdf = Pdf::new(data).map_err(|_| invalid("Invalid or encrypted PDF"))?;
    let pages = pdf.pages();
    if pages.len() > MAX_PAGES as usize {
        return Err(invalid("PDF page count exceeds preview limit"));
    }
    let source = pages
        .get(page.saturating_sub(1) as usize)
        .ok_or_else(|| invalid("Page outside PDF"))?;
    let (w, h) = source.render_dimensions();
    if ![w, h]
        .into_iter()
        .all(|v| v.is_finite() && (0.1..=1_000_000.).contains(&v))
    {
        return Err(invalid("Invalid PDF dimensions"));
    }
    let scale = side as f32 / w.max(h);
    if (w.min(h) * scale) < 1. {
        return Err(invalid("Invalid PDF aspect ratio"));
    }
    let pix = hayro::render(
        source,
        &RenderCache::new(),
        &Default::default(),
        &Default::default(),
        &PixmapSettings {
            x_scale: scale,
            y_scale: scale,
            bg_color: WHITE,
        },
    );
    out.write_all(MAGIC)?;
    for n in [
        pages.len() as u32,
        u32::from(pix.width()),
        u32::from(pix.height()),
    ] {
        out.write_all(&n.to_le_bytes())?;
    }
    out.write_all(pix.data_as_u8_slice())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn worker_response_dimensions_are_checked_before_constructing_image() {
        let mut buf = b"KPF1".to_vec();
        for n in [1u32, 1, 1] {
            buf.extend(n.to_le_bytes());
        }
        buf.extend([0xff; 4]);
        assert!(decode(buf.clone(), 1, 200).is_ok());
        assert!(decode(buf.clone(), 2, 200).is_err());
        buf.push(0);
        assert!(decode(buf.clone(), 1, 200).is_err());
        buf[8..12].fill(0xff);
        assert!(decode(buf, 1, 200).is_err());
        assert!(raster(vec![0; 256], 1, 300, io::sink()).is_err());
    }
    #[test]
    #[ignore = "requires a local two-page PDF supplied in PIROGUE_TEST_PDF"]
    fn actual_pdf_pages() {
        let path = std::env::var_os("PIROGUE_TEST_PDF").expect("PIROGUE_TEST_PDF");
        let data = std::fs::read(path).unwrap();
        let mut prev = None;
        for page in 1..=2 {
            let mut buf = Vec::new();
            raster(data.clone(), page, 1600, &mut buf).unwrap();
            let pic = decode(buf, page, 1600).unwrap();
            assert_eq!(pic.pages, Some((page, 2)));
            assert_eq!(pic.pixels.height(), 1600);
            let digest = blake3::hash(&pic.pixels);
            assert_ne!(prev, Some(digest));
            prev = Some(digest);
        }
        assert!(raster(data, 3, 1600, io::sink()).is_err());
    }
}
