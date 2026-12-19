//! The same logo artwork the native build draws.
#[path = "../src/logo.rs"]
mod logo;
use std::{env, fs, path::PathBuf};

fn main() {
    for file in ["build.rs", "../src/logo.rs"] {
        println!("cargo:rerun-if-changed={file}");
    }
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    fs::write(out.join("piro.rgba"), logo::rgba(64, &logo::DEFAULT)).unwrap();
    fs::write(out.join("piro-airceo.rgba"), logo::rgba(64, &logo::AIRCEO)).unwrap();
}
