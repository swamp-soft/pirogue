//! Build application resources for native Windows packages. All generated
//! files live under Cargo's per-target build directory.
#[path = "src/logo.rs"]
mod logo;
use std::{env, fs, path::PathBuf};

fn main() {
    for file in [
        "Cargo.toml",
        "build.rs",
        "resources/windows.manifest",
        "src/logo.rs",
    ] {
        println!("cargo:rerun-if-changed={file}");
    }
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    let icon = logo::rgba(64, &logo::DEFAULT);
    fs::write(out.join("piro.rgba"), &icon).unwrap();
    // The title bar and window icon switch to this one only in the airceo theme.
    fs::write(out.join("piro-airceo.rgba"), logo::rgba(64, &logo::AIRCEO)).unwrap();
    let target = env::var("TARGET").unwrap();
    if target != "x86_64-pc-windows-msvc" {
        return;
    }
    let version = env!("CARGO_PKG_VERSION");
    let numeric = format!(
        "{},{},{},0",
        env!("CARGO_PKG_VERSION_MAJOR"),
        env!("CARGO_PKG_VERSION_MINOR"),
        env!("CARGO_PKG_VERSION_PATCH")
    );
    fs::write(
        out.join("piro.manifest"),
        include_bytes!("resources/windows.manifest"),
    )
    .unwrap();
    fs::write(out.join("piro.ico"), ico(&icon)).unwrap();
    for (name, description) in [
        ("pirogue", "Pirogue desktop workbench"),
        ("piro", "Piro shell and command-line tools"),
    ] {
        let source = format!(
            r#"
1 24 "piro.manifest"
1 ICON "piro.ico"
1 VERSIONINFO
FILEVERSION {numeric}
PRODUCTVERSION {numeric}
FILEOS 0x40004
FILETYPE 1
BEGIN
  BLOCK "StringFileInfo"
  BEGIN
    BLOCK "040904b0"
    BEGIN
      VALUE "CompanyName", "Pirogue contributors\0"
      VALUE "FileDescription", "{description}\0"
      VALUE "FileVersion", "{version}\0"
      VALUE "InternalName", "{name}\0"
      VALUE "OriginalFilename", "{name}.exe\0"
      VALUE "ProductName", "Pirogue\0"
      VALUE "ProductVersion", "{version}\0"
    END
  END
  BLOCK "VarFileInfo"
  BEGIN
    VALUE "Translation", 0x0409, 1200
  END
END
"#
        );
        let rc = format!("{name}.rc");
        fs::write(out.join(&rc), source).unwrap();
        let status = find_msvc_tools::find(&target, "rc.exe")
            .expect("Install the Windows SDK resource compiler")
            .args(["/nologo", &rc])
            .current_dir(&out)
            .status()
            .expect("Could not launch the resource compiler");
        assert!(status.success(), "Resource compilation failed");
        let resource = out.join(format!("{name}.res"));
        println!("cargo:rustc-link-arg-bin={name}={}", resource.display());
        println!("cargo:rustc-link-arg-bin={name}=/MANIFEST:NO");
    }
}

fn ico(image: &[u8]) -> Vec<u8> {
    let mask = 64 * 64 / 8;
    let mut bytes = vec![0, 0, 1, 0, 1, 0, 64, 64, 0, 0, 1, 0, 32, 0];
    bytes.extend_from_slice(&((40 + image.len() + mask) as u32).to_le_bytes());
    bytes.extend_from_slice(&22_u32.to_le_bytes());
    // A bottom-up BGRA bitmap followed by its one-bit mask.
    for field in [40_u32, 64, 128, 1 | (32 << 16), 0, 0, 0, 0, 0, 0] {
        bytes.extend_from_slice(&field.to_le_bytes());
    }
    for row in image.as_chunks::<256>().0.iter().rev() {
        for &[r, g, b, a] in row.as_chunks::<4>().0 {
            bytes.extend_from_slice(&[b, g, r, a]);
        }
    }
    bytes.resize(bytes.len() + mask, 0);
    bytes
}
