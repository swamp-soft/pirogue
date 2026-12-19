"""Build the browser demo: pirogue.js and pirogue_bg.wasm.

    python web/build.py OUTPUT_FOLDER

Needs the wasm32-unknown-unknown target, the wasm-bindgen CLI of the version in
web/Cargo.lock and Binaryen's wasm-opt. Name the tools with WASM_BINDGEN and WASM_OPT when they
are not on PATH.
Set CARGO_TARGET_DIR to build somewhere else.
"""
import json
import os
import pathlib
import re
import shutil
import subprocess
import sys

WEB = pathlib.Path(__file__).resolve().parent
TARGET = "wasm32-unknown-unknown"
# What every browser with WebGL 2 accepts. Never --all-features.
FEATURES = ["bulk-memory", "mutable-globals", "nontrapping-float-to-int", "sign-ext", "reference-types", "multivalue"]


def run(*args, **options):
    return subprocess.run([str(a) for a in args], check=True, **options)


def version(path):
    return re.search(r'^version = "([^"]+)"', path.read_text("utf8"), re.M)[1]


def locked(name):
    text = (WEB / "Cargo.lock").read_text("utf8")
    return re.search(rf'name = "{name}"\nversion = "([^"]+)"', text)[1]


def private_paths():
    """Folders on this computer that rustc would otherwise write into panic messages."""
    home = pathlib.Path.home()
    sysroot = run("rustc", "--print", "sysroot", capture_output=True, text=True, encoding="utf8").stdout.strip()
    # rustc uses the last prefix that matches, so the most general comes first.
    return [
        (home, "/home"),
        (pathlib.Path(os.environ.get("CARGO_HOME") or home / ".cargo"), "/cargo"),
        (pathlib.Path(sysroot), "/rust"),
        (WEB.parent, "/pirogue"),
    ]


def main():
    if len(sys.argv) != 2:
        sys.exit(__doc__)
    out = pathlib.Path(sys.argv[1]).resolve()
    if version(WEB / "Cargo.toml") != version(WEB.parent / "Cargo.toml"):
        sys.exit("web/Cargo.toml and Cargo.toml have different versions")
    bindgen = os.environ.get("WASM_BINDGEN") or shutil.which("wasm-bindgen")
    if not bindgen:
        sys.exit("wasm-bindgen is not installed")
    optimizer = os.environ.get("WASM_OPT") or shutil.which("wasm-opt")
    if not optimizer:
        sys.exit("wasm-opt is not installed. It is part of Binaryen.")
    have = run(bindgen, "--version", capture_output=True, text=True).stdout.split()[1]
    if have != locked("wasm-bindgen"):
        sys.exit(f"wasm-bindgen {have} is installed, but web/Cargo.lock needs {locked('wasm-bindgen')}")

    manifest = WEB / "Cargo.toml"
    private = private_paths()
    flags = "\x1f".join(f"--remap-path-prefix={path}={name}" for path, name in private)
    run(
        "cargo", "build", "--locked", "--manifest-path", manifest, "--profile", "web", "--target", TARGET, "--bin", "pirogue",
        env={**os.environ, "CARGO_ENCODED_RUSTFLAGS": flags},
    )
    metadata = run(
        "cargo", "metadata", "--locked", "--no-deps", "--format-version", "1", "--manifest-path", manifest,
        capture_output=True, text=True, encoding="utf8",
    )
    built = pathlib.Path(json.loads(metadata.stdout)["target_directory"]) / TARGET / "web" / "pirogue.wasm"
    out.mkdir(parents=True, exist_ok=True)
    run(bindgen, "--target", "web", "--no-typescript", "--out-name", "pirogue", "--out-dir", out, built)
    wasm = out / "pirogue_bg.wasm"
    features = [f"--enable-{name}" for name in FEATURES]
    run(optimizer, "-Oz", "--strip-debug", "--strip-producers", *features, "-o", wasm, wasm)
    code = wasm.read_bytes().replace(b"\\", b"/").lower()
    for path, _ in private:
        if path.as_posix().lower().encode() in code:
            wasm.unlink()
            sys.exit("The wasm file names a folder on this computer, so it was deleted. Check --remap-path-prefix.")
    for path in (out / "pirogue.js", wasm):
        print(f"{path.name}  {path.stat().st_size / 1048576:.2f} MiB")


main()
