"""Build, check and archive Pirogue for the current host. Python 3.10+."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tarfile
import tempfile
import time
import zipfile

from notices import notices
import suite

ROOT = Path(__file__).resolve().parents[1]
WINDOWS = sys.platform == "win32"
MACOS = sys.platform == "darwin"
TARGET = suite.native_target()
GUIDES = ("docs/START.md", "docs/SESSIONS.md", "docs/LANES.md",
          "themes/README.md", "docs/REFERENCE.md")
SUFFIX = ".exe" if WINDOWS else ""
PROGRAMS = ("piro", "pirogue")
DOCUMENTS = ("README.md", "SECURITY.md", "LICENSE-MIT", "LICENSE-APACHE", "THIRD-PARTY-NOTICES.txt")


def output(*args, env=None):
    return subprocess.check_output(args, cwd=ROOT, timeout=90, env=env)


def build():
    if sys.platform not in ("linux", "win32", "darwin") or f"host: {TARGET}" not in output("rustc", "-vV").decode():
        raise SystemExit(f"Run on the native {TARGET} Rust toolchain")
    # An explicit target keeps a running Windows development build unlocked.
    flags = []
    args = ["cargo", "build", "--locked", "--release", "--bins"]
    if WINDOWS:
        flags += ["-Ctarget-feature=+crt-static", "-Ccontrol-flow-guard=yes"]
        args += ["--target", TARGET]
    for folder, alias in ((Path.home(), "user"), (ROOT, "pirogue")):
        flags.append(f"--remap-path-prefix={folder}=/build/{alias}")
    if os.environ.get("CARGO_HOME"):
        flags.append(f"--remap-path-prefix={Path(os.environ['CARGO_HOME']).resolve()}=/build/cargo")
    env = dict(os.environ, CARGO_ENCODED_RUSTFLAGS="\x1f".join(flags))
    env.pop("RUSTFLAGS", None)
    if MACOS:
        env.setdefault("MACOSX_DEPLOYMENT_TARGET", "12.0")
    subprocess.run(args, check=True, cwd=ROOT, env=env)
    meta = json.loads(output("cargo", "metadata", "--locked", "--format-version", "1",
                             "--filter-platform", TARGET, env=env))
    root, = [p for p in meta["packages"] if p["id"] == meta["resolve"]["root"]]
    directory = Path(meta["target_directory"])
    if WINDOWS:
        directory /= TARGET
    return directory / "release", root["version"], notices(meta, TARGET)


def dumpbin():
    if tool := shutil.which("dumpbin.exe"):
        return Path(tool)
    installer = Path(os.environ["ProgramFiles(x86)"]) / "Microsoft Visual Studio/Installer"
    vs = output(installer / "vswhere.exe", "-latest", "-products", "*", "-requires",
                "Microsoft.VisualStudio.Component.VC.Tools.x86.x64", "-property",
                "installationPath", "-utf8").decode("utf8").strip()
    if not vs:
        raise SystemExit("Visual Studio x64 C++ build tools required")
    return max(Path(vs, "VC/Tools/MSVC").glob("*/bin/Hostx64/x64/dumpbin.exe"))


def verify_program(binary, version):
    data = binary.read_bytes()
    for folder in (Path.home(), ROOT):
        for encoding in ("utf8", "utf-16-le"):
            if str(folder).encode(encoding) in data:
                raise ValueError(f"Local build path found in {binary.name}")
    if WINDOWS:
        report = output(dumpbin(), "/nologo", "/headers", "/loadconfig", "/dependents",
                        binary, env=dict(os.environ, VSLANG="1033")).decode("ascii", "replace")
        required = (r"8664 machine \(x64\)", "Dynamic base", "NX compatible",
                    "Control Flow Guard", "CF instrumented",
                    r"\b0*[1-9a-f][0-9a-f]* Guard CF function count")
        if re.search(r"(?im)^\s*(?:msvcp|vcruntime|concrt|vcomp)\d.*\.dll\s*$", report):
            raise ValueError("The build must use a static MSVC runtime")
        if b'level="asInvoker" uiAccess="false"' not in data or b'PerMonitorV2' not in data:
            raise ValueError("Incorrect execution level or DPI manifest")
        for word in (binary.name, "FileVersion", "ProductVersion", version):
            if (word + "\0").encode("utf-16-le") not in data:
                raise ValueError(f"Missing executable metadata for {word}")
    elif MACOS:
        # Verify deployment target and architecture during app assembly.
        required, report = (), ""
    else:
        report = output("readelf", "-hW", "-lW", "-dW", binary,
                        env=dict(os.environ, LC_ALL="C")).decode("ascii", "replace")
        required = ("X86-64", "GNU_RELRO", "BIND_NOW", r"\bPIE\b", r"GNU_STACK.*\sRW\s")
    for match in required:
        if not re.search(match, report, re.I):
            raise ValueError(f"{binary.name} missing {match}")
    expected = f"{binary.stem} {version}"
    if output(binary, "--version").decode("utf8").strip() != expected:
        raise ValueError(f"Version mismatch in {binary.name}")
    print(f"Checked {expected} ({len(data):,} bytes)")


def verify_tools(folder):
    piro = folder / ("piro" + SUFFIX)
    desktop = folder / ("pirogue" + SUFFIX)
    if b"--profile" not in output(desktop, "--help"):
        raise ValueError("Missing desktop usage")
    error = subprocess.run([desktop, "--invalid-option"], capture_output=True, timeout=15)
    if error.returncode != 2 or error.stdout or b"pirogue: Unknown option" not in error.stderr:
        raise ValueError("Unexpected desktop usage error")
    child, expected = ("cmd /d /c 'exit -1073741819'", 255) if WINDOWS else ("sh -c 'exit 37'", 37)
    chain = subprocess.run([piro, "shell", "-c", child + " && echo CONTINUED"],
                           cwd=folder, capture_output=True, timeout=15)
    if chain.returncode != expected or chain.stdout or chain.stderr:
        raise ValueError("Shell failed to stop a conditional command after a child error")
    with tempfile.TemporaryDirectory(dir=folder) as scratch:
        fixture = Path(scratch) / "local sample.txt"
        fixture.write_bytes(b"one\ntwo needles\n")
        hit, = json.loads(output(piro, "grep", "needle", scratch, "--json"))["hits"]
        if (hit["line"], hit["column"]) != (2, 5):
            raise ValueError("Search offsets were incorrect")
        summary = json.loads(output(piro, "disk", scratch, "--json"))["root"]
        if summary["files"] != 1 or summary["logical"] != fixture.stat().st_size or summary["partial"]:
            raise ValueError("Storage totals were incorrect")
        if output(piro, "shell", "-c", "echo sample | cat -").strip() != b"sample":
            raise ValueError("Piro pipeline failed")
        for exe in (piro, desktop):
            reader, writer = os.pipe()
            os.close(reader)
            with os.fdopen(writer, "wb") as sink:
                subprocess.run([exe, "--help"], stdout=sink, check=True, timeout=15)


def archive(directory, path):
    """Use a flat inventory and check every member against its staged bytes."""
    names = sorted([name + SUFFIX for name in PROGRAMS] + list(DOCUMENTS))
    if sorted(p.name for p in directory.iterdir()) != names:
        raise ValueError("Unexpected staging contents")
    if WINDOWS:
        with zipfile.ZipFile(path, "x", zipfile.ZIP_DEFLATED, compresslevel=9) as out:
            for name in names:
                out.write(directory / name, name)
        with zipfile.ZipFile(path) as data:
            if data.namelist() != names:
                raise ValueError("Unexpected ZIP inventory")
            for name in names:
                if data.read(name) != (directory / name).read_bytes():
                    raise ValueError(f"ZIP mismatch for {name}")
    else:
        # Zero timestamps would make a new install look decades old to
        # storage tools. Honor an explicit build epoch when it is supplied.
        epoch = int(os.environ.get("SOURCE_DATE_EPOCH", int(time.time())))
        with tarfile.open(path, "x:gz") as out:
            for name in names:
                # Keep local user names, permissions and build paths out of the tar.
                src = directory / name
                info = tarfile.TarInfo(name)
                info.mtime = epoch
                info.mode = 0o755 if name in PROGRAMS else 0o644
                info.size = src.stat().st_size
                with src.open("rb") as payload:
                    out.addfile(info, payload)
        with tarfile.open(path, "r:gz") as data:
            if data.getnames() != names:
                raise ValueError("Unexpected tar inventory")
            for name in names:
                member = data.getmember(name)
                if not member.isfile() or bool(member.mode & 0o111) != (name in PROGRAMS):
                    raise ValueError(f"Unexpected mode for {name}")
                with data.extractfile(member) as payload:
                    if payload.read() != (directory / name).read_bytes():
                        raise ValueError(f"Tar mismatch for {name}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--output", type=Path, default=ROOT / "dist")
    destination = parser.parse_args().output.resolve()
    source, version, attribution = build()
    destination.mkdir(exist_ok=True, parents=True)
    ext = ".zip" if WINDOWS or MACOS else ".tar.gz"
    name = f"pirogue-v{version}-{TARGET}{ext}"
    with tempfile.TemporaryDirectory(dir=destination) as temp:
        staging = Path(temp) / "package"
        staging.mkdir()
        for program in PROGRAMS:
            binary = staging / (program + SUFFIX)
            shutil.copy2(source / binary.name, binary)
            verify_program(binary, version)
        verify_tools(staging)
        for doc in DOCUMENTS:
            if doc == "THIRD-PARTY-NOTICES.txt":
                (staging / doc).write_text(attribution, encoding="utf8", newline="\n")
            elif doc == "README.md":
                (staging / doc).write_bytes(suite.offline_readme(ROOT, GUIDES).encode("utf8"))
            else:
                shutil.copyfile(ROOT / doc, staging / doc)
        candidate = Path(temp) / name
        if MACOS:
            suite.mac_archive(staging, candidate, "Pirogue", version, "pirogue", "piro",
                              ROOT / "resources/pirogue.png")
        else:
            archive(staging, candidate)
        checksum = hashlib.sha256(candidate.read_bytes()).hexdigest() + "  " + name + "\n"
        manifest = Path(temp) / (name + ".sha256")
        manifest.write_text(checksum, encoding="ascii", newline="\n")
        candidate.replace(destination / name)
        manifest.replace(destination / manifest.name)
        print(checksum, end="")


if __name__ == "__main__":
    main()
