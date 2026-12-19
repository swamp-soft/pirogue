"""Build the browser demo: pirogue.js, pirogue_bg.wasm and licenses.txt.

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
sys.path.insert(0, str(WEB.parent / "tools"))
import crate_notices
import notices

TARGET = "wasm32-unknown-unknown"
MANIFEST = WEB / "Cargo.toml"
# Reviewed with fonts/LICENSE.txt, which names both projects.
FONTS = {"sans.ttf": "Inter", "sans-semibold.ttf": "Inter", "mono.ttf": "Cascadia Mono", "mono-bold.ttf": "Cascadia Mono"}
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


def cargo(*args):
    """Ask Cargo about the locked graph of the browser build."""
    command = ["cargo", *args, "--locked", "--manifest-path", MANIFEST]
    return run(*command, capture_output=True, text=True, encoding="utf8").stdout


def licenses():
    """Notices for what the wasm contains. An unreviewed gap fails the build."""
    meta = json.loads(cargo("metadata", "--format-version", "1", "--filter-platform", TARGET))
    known = {(p["name"], p["version"]): p for p in meta["packages"] if p["id"] != meta["resolve"]["root"]}
    # Metadata also lists build tools and features that this build leaves out. The tree doesn't.
    tree = cargo("tree", "--target", TARGET, "--edges", "normal", "--prefix", "none", "--format", "{p}")
    used = set(re.findall(r"^(\S+) v(\S+)", tree, re.M)) - {("pirogue", version(MANIFEST))}
    packages = [known[key] for key in used]
    # These crates carry fonts or other files under their own terms. See tools/notices.py.
    if extra := {p["name"] for p in packages} & {*notices.ASSETS, "epaint_default_fonts"}:
        sys.exit(f"Review the resources inside {', '.join(sorted(extra))}")
    if local := [p["name"] for p in packages if not p["source"] and p["name"] != "alacritty_terminal"]:
        sys.exit(f"Review the local packages {', '.join(local)}")
    fonts = WEB / "fonts"
    if {p.name for p in fonts.glob("*.ttf")} != FONTS.keys():
        sys.exit("Review the font inventory and its license")
    sections = [
        "Third-party notices for the Pirogue browser demo",
        "Pirogue itself is licensed under MIT or Apache-2.0, at your option.",
        f"Fonts: subsets of {' and '.join(dict.fromkeys(FONTS.values()))}",
        crate_notices.read(fonts / "LICENSE.txt"),
        "Rust packages. alacritty_terminal is a modified copy: the PTY, the event loop and the\n"
        "threads are removed, because a browser has none of them.",
        *crate_notices.sections(packages),
    ]
    return "\n\n".join(sections) + "\n"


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

    text = licenses()
    private = private_paths()
    flags = "\x1f".join(f"--remap-path-prefix={path}={name}" for path, name in private)
    run(
        "cargo", "build", "--locked", "--manifest-path", MANIFEST, "--profile", "web", "--target", TARGET, "--bin", "pirogue",
        env={**os.environ, "CARGO_ENCODED_RUSTFLAGS": flags},
    )
    target = json.loads(cargo("metadata", "--no-deps", "--format-version", "1"))["target_directory"]
    built = pathlib.Path(target) / TARGET / "web" / "pirogue.wasm"
    out.mkdir(parents=True, exist_ok=True)
    run(bindgen, "--target", "web", "--no-typescript", "--out-name", "pirogue", "--out-dir", out, built)
    wasm = out / "pirogue_bg.wasm"
    features = [f"--enable-{name}" for name in FEATURES]
    run(optimizer, "-Oz", "--strip-debug", "--strip-producers", *features, "-o", wasm, wasm)
    (out / "licenses.txt").write_text(text, "utf8", newline="\n")
    files = [out / "pirogue.js", wasm, out / "licenses.txt"]
    for path in files:
        data = path.read_bytes().replace(b"\\", b"/").lower()
        if any(folder.as_posix().lower().encode() in data for folder, _ in private):
            path.unlink()
            sys.exit(f"{path.name} names a folder on this computer, so it was deleted. Check --remap-path-prefix.")
    for path in files:
        print(f"{path.name}  {path.stat().st_size / 1048576:.2f} MiB")


main()
