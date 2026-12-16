//! Cross the actual process boundary, including the resource limits and
//! pipe format. No local documents, optional software or display needed.
use std::io::{Seek, Write};
use std::process::{Command, Output, Stdio};

fn pdf() -> Vec<u8> {
    let mut data = b"%PDF-1.7\n".to_vec();
    let mut offsets = Vec::new();
    let mut objects = vec![
        "<< /Type /Catalog /Pages 2 0 R >>".to_owned(),
        "<< /Type /Pages /Count 2 /Kids [3 0 R 4 0 R] >>".to_owned(),
    ];
    for page in 0..2 {
        objects.push(format!(
            "<< /Type /Page /Parent 2 0 R /Resources << >> /MediaBox [0 0 300 400] /Contents {} 0 R >>",
            5 + page
        ));
    }
    for color in ["1 0 0", "0 0 1"] {
        let commands = format!("{color} rg 0 0 300 400 re f\n");
        objects.push(format!(
            "<< /Length {} >>\nstream\n{commands}endstream",
            commands.len()
        ));
    }
    for (i, obj) in objects.iter().enumerate() {
        offsets.push(data.len());
        writeln!(data, "{} 0 obj\n{obj}\nendobj", i + 1).unwrap();
    }
    let start = data.len();
    let size = offsets.len() + 1;
    writeln!(data, "xref\n0 {size}\n0000000000 65535 f ").unwrap();
    for offset in offsets {
        writeln!(data, "{offset:010} 00000 n ").unwrap();
    }
    writeln!(
        data,
        "trailer\n<< /Size {size} /Root 1 0 R >>\nstartxref\n{start}\n%%EOF"
    )
    .unwrap();
    data
}

fn render(input: &[u8], page: &str, size: &str) -> Output {
    let mut f = tempfile::tempfile().unwrap();
    f.write_all(input).unwrap();
    f.rewind().unwrap();
    let mut process = Command::new(env!("CARGO_BIN_EXE_pirogue"));
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        process.creation_flags(windows::Win32::System::Threading::CREATE_NO_WINDOW.0);
    }
    process
        .args(["--pdf-worker", page, size])
        .stdin(f)
        .stdout(Stdio::piped())
        .output()
        .unwrap()
}

#[test]
fn pages_render_and_worker_exits_cleanly() {
    let document = pdf();
    for (page, color) in [("1", [255, 0, 0, 255]), ("2", [0, 0, 255, 255])] {
        let out = render(&document, page, "160");
        assert!(out.status.success(), "{out:?}");
        assert_eq!(out.stdout.len(), 16 + 120 * 160 * 4);
        assert_eq!(&out.stdout[..4], b"KPF1");
        for (field, expected) in out.stdout[4..16]
            .as_chunks::<4>()
            .0
            .iter()
            .zip([2u32, 120, 160])
        {
            assert_eq!(*field, expected.to_le_bytes());
        }
        let center = 16 + (80 * 120 + 60) * 4;
        assert_eq!(&out.stdout[center..center + 4], color);
    }
}

#[test]
fn invalid_pages_and_oversized_requests_produce_no_frame() {
    let doc = pdf();
    for (data, page, size) in [
        (doc.as_slice(), "3", "200"),
        (&doc, "0", "200"),
        (&doc, "1", "2401"),
        (b"<html/>", "1", "100"),
    ] {
        let out = render(data, page, size);
        assert!(!out.status.success());
        assert!(out.stdout.is_empty());
    }
}
