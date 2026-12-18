"""Make an offline, per-user installation package from two trusted release archives.

This tool checks inventory and checksums before staging files. A checksum
does not establish publisher identity. Review both inputs before using them.
"""
import argparse
import gzip
import hashlib
import io
import os
import re
import shutil
import stat
import struct
import subprocess
import tarfile
import tempfile
import time
import uuid
import zipfile
from pathlib import Path

TOOLS = Path(__file__).resolve().parent
DOCS = ("README.md", "LICENSE-MIT", "LICENSE-APACHE", "THIRD-PARTY-NOTICES.txt")
PIROGUE = (*DOCS, "SECURITY.md", "pirogue", "piro")
HOGWATCH = (*DOCS, "CHANGELOG.md", "agents/AGENTS.md", "themes/README.md",
            "themes/template.ini", "hogwatch.png", "hogwatch", "hogwatch-tui")
PROGRAMS = ("pirogue", "piro", "hogwatch", "hogwatch-tui")
HELPER = "sensor-helper/hogwatch-sensors.exe"
MAX_FILE = 64 << 20
MAX_TOTAL = 128 << 20


def require(condition, message):
    if not condition:
        raise ValueError(message)


def read_file(file, limit=MAX_FILE):
    require(file.is_file() and 0 < file.stat().st_size <= limit, f"Bad file: {file.name}")
    with file.open("rb") as src:
        data = src.read(limit + 1)
    require(0 < len(data) <= limit, f"Unexpected size: {file.name}")
    return data


def checksum(data):
    return hashlib.sha256(data).hexdigest()


def inventory(program, windows):
    names = PIROGUE if program == "pirogue" else HOGWATCH
    return {n + ".exe" if windows and n in PROGRAMS else n for n in names}


def check_binary(name, data, version, windows):
    """Reject mixed targets and stale Windows resources, including local overrides."""
    if windows:
        offset = int.from_bytes(data[60:64], "little")
        require(data[:2] == b"MZ" and data[offset:offset + 6] == b"PE\0\0\x64\x86",
                f"Expected an x64 Windows executable: {name}")
        for field in (name, version):
            require((field + "\0").encode("utf-16-le") in data,
                    f"Unexpected Windows metadata in {name}")
    else:
        require(data[:6] == b"\x7fELF\x02\x01" and data[18:20] == b"\x3e\x00",
                f"Expected an x86-64 Linux executable: {name}")


def read_package(archive, program, windows):
    suffix = "pc-windows-msvc.zip" if windows else "unknown-linux-gnu.tar.gz"
    match = re.fullmatch(program + r"-v(\d+\.\d+\.\d+)-x86_64-" + re.escape(suffix),
                         archive.name, flags=re.ASCII)
    require(match, f"Unexpected release filename: {archive.name}")
    version = match.group(1)
    major, minor, patch = map(int, version.split("."))
    require(major <= 255 and minor <= 255 and patch <= 65535, "Invalid installer version")
    data = read_file(archive, MAX_TOTAL)
    manifest = read_file(archive.with_name(archive.name + ".sha256"), 512).decode("ascii")
    require(manifest.split() == [checksum(data), archive.name], f"Checksum failed: {archive.name}")
    names = inventory(program, windows)
    files = {}
    total = 0
    raw = io.BytesIO(data)
    with (zipfile.ZipFile(raw) if windows else tarfile.open(fileobj=raw, mode="r|gz")) as src:
        for item in (src.infolist() if windows else src):
            if windows:
                name, size = item.filename, item.file_size
                mode = stat.S_IFMT(item.external_attr >> 16)
                require(mode in (0, stat.S_IFREG) and not item.is_dir()
                        and item.orig_filename == name, "Invalid ZIP member")
                stream = src.open
            else:
                name, size = item.name, item.size
                require(item.isfile() and not item.issparse(), "Unexpected tar member")
                stream = src.extractfile
            total += size
            require(name in names and name not in files, f"Unexpected or repeated {program} file")
            require(0 < size <= MAX_FILE and total <= MAX_TOTAL, "Unexpected package size")
            # Never use archive paths as extraction targets.
            with stream(item) as handle:
                content = handle.read(size + 1)
            require(len(content) == size, f"Short read: {name}")
            if name.removesuffix(".exe") in PROGRAMS:
                check_binary(name, content, version, windows)
            files[name] = content
    require(set(files) == names, f"Missing {program} files")
    return version, files


def apply_pair(hogwatch, directory, version):
    # A private, already built helper is never taken from an arbitrary archive.
    # The Rust apps perform the authoritative digest check again when launched.
    helper = read_file(directory / HELPER, 16 << 20)
    pin = checksum(helper).encode("ascii")
    replacements = {}
    for name in ("hogwatch.exe", "hogwatch-tui.exe"):
        binary = read_file(directory / name)
        check_binary(name, binary, version, True)
        require(pin in binary.lower(), f"{name} does not contain the helper's SHA-256 pin")
        replacements[name] = binary
    hogwatch.update(replacements)
    hogwatch[HELPER] = helper


def assemble(pirogue, hogwatch):
    files = {}
    for docs, package in (("", pirogue), ("Hogwatch/", hogwatch)):
        for name, data in package.items():
            folder = "bin/" if name == HELPER or name.removesuffix(".exe") in PROGRAMS else docs
            dest = folder + name
            require(dest not in files, "Duplicate installation path")
            files[dest] = data
    return files


def application_icon(program):
    """Recreate a small ICO for Installed apps from the desktop's resource group."""
    import ctypes as ct

    api = ct.WinDLL("kernel32", use_last_error=True)
    pointer = ct.c_void_p

    def call(name, result, *argtypes):
        proc = getattr(api, name)
        proc.restype = result
        proc.argtypes = argtypes

        def checked(*args):
            value = proc(*args)
            if not value:
                raise ct.WinError(ct.get_last_error())
            return value

        return checked

    # LOAD_LIBRARY_AS_DATAFILE_EXCLUSIVE | LOAD_LIBRARY_AS_IMAGE_RESOURCE.
    # Map the staged image as data only. Never run a program to extract its icon.
    load = call("LoadLibraryExW", pointer, ct.c_wchar_p, pointer, ct.c_uint32)
    free = call("FreeLibrary", ct.c_int, pointer)
    find = call("FindResourceW", pointer, pointer, pointer, pointer)
    size = call("SizeofResource", ct.c_uint32, pointer, pointer)
    read = call("LoadResource", pointer, pointer, pointer)
    lock = call("LockResource", pointer, pointer)

    def resource(kind, key):
        info = find(module, key, kind)
        length = size(module, info)
        require(length <= 1 << 20, "Oversized icon resource")
        return ct.string_at(lock(read(module, info)), length)

    module = load(os.fspath(program), None, 0x40 | 0x20)
    try:
        group = resource(14, 1)  # RT_GROUP_ICON
        reserved, kind, count = struct.unpack("<HHH", group[:6])
        require((reserved, kind) == (0, 1) and 0 < count <= 32
                and len(group) == 6 + count * 14, "Invalid icon group")
        directory = bytearray(group[:6])
        pixels = bytearray()
        for offset in range(6, len(group), 14):
            length, identifier = struct.unpack_from("<IH", group, offset + 8)
            image = resource(3, identifier)  # RT_ICON
            require(len(image) == length, "Incorrect icon size")
            directory.extend(group[offset:offset + 12])
            directory.extend(struct.pack("<I", 6 + count * 16 + len(pixels)))
            pixels.extend(image)
        return directory + pixels
    finally:
        free(module)


def build_msi(work, result, piro_version, hog_version, payload, wix):
    require(os.name == "nt", "Build the MSI on Windows")
    source = TOOLS / "windows" / "Pirogue.wxs"
    canonical = source.read_text(encoding="utf8").replace("\n", "\r\n").encode("utf8")
    identity = hashlib.sha256(canonical)
    identity.update(f"\0{piro_version}\0{hog_version}\0".encode("ascii"))
    for name, data in sorted(payload.items()):
        file = work / "payload" / name
        file.parent.mkdir(exist_ok=True, parents=True)
        file.write_bytes(data)
        identity.update(name.encode("ascii") + b"\0" + hashlib.sha256(data).digest())
    (work / "Pirogue.ico").write_bytes(application_icon(work / "payload/bin/pirogue.exe"))
    product = uuid.uuid5(uuid.NAMESPACE_OID, "pirogue-msi:" + identity.hexdigest())
    opts = ["-d", f"PiroVersion={piro_version}", "-d", f"HogVersion={hog_version}",
            "-d", f"ProductCode={str(product).upper()}"]
    if "bin/" + HELPER in payload:
        opts.extend(["-d", "Paired=1"])
    tool = shutil.which(wix)
    require(tool, "WiX Toolset is required to build the Windows installer")
    subprocess.run([str(Path(tool).resolve()), "build", str(source), "-arch", "x64", *opts,
                    "-pdbtype", "none", "-intermediatefolder", str(work / "obj"),
                    "-o", str(result)], cwd=work, timeout=180, check=True)
    print(f"Windows Installer product code {str(product).upper()}")


def build_tar(result, payload):
    # The Linux kernel and env -S both treat a CR in the shebang as data.
    script = read_file(TOOLS / "linux" / "install.py").replace(b"\r\n", b"\n")
    epoch = int(os.environ.get("SOURCE_DATE_EPOCH", int(time.time())))
    with (result.open("xb") as file,
          gzip.GzipFile(fileobj=file, filename="", mode="wb", mtime=epoch) as gz,
          tarfile.open(fileobj=gz, mode="w|") as dest):
        items = {"install.py": script}
        for name, content in payload.items():
            items["payload/" + name] = content
        items["SHA256SUMS"] = "".join(
            f"{checksum(data)}  {name}\n" for name, data in sorted(items.items())
        ).encode("ascii")
        for name, data in sorted(items.items()):
            entry = tarfile.TarInfo("pirogue-install/" + name)
            entry.size = len(data)
            entry.mtime = epoch
            entry.mode = 0o755 if name == "install.py" or name.startswith("payload/bin/") else 0o644
            dest.addfile(entry, io.BytesIO(data))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("pirogue", type=Path, help="Verified Pirogue ZIP or tar.gz")
    parser.add_argument("hogwatch", type=Path, help="Matching platform Hogwatch release")
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--wix", default="wix", help="WiX v5 command-line compiler")
    parser.add_argument("--local-pair", type=Path,
                        help="Private Windows only. Override Hogwatch with a trusted paired build")
    args = parser.parse_args()
    windows = args.pirogue.suffix == ".zip"
    pv, pirogue = read_package(args.pirogue, "pirogue", windows)
    hv, hogwatch = read_package(args.hogwatch, "hogwatch", windows)
    if args.local_pair:
        require(windows, "The elevated sensor provider is Windows only")
        apply_pair(hogwatch, args.local_pair, hv)
    payload = assemble(pirogue, hogwatch)
    output = args.output.resolve()
    output.mkdir(parents=True, exist_ok=True)
    variant = "-local-pair" if args.local_pair else ""
    ext = "-windows-x64.msi" if windows else "-linux-x64.tar.gz"
    name = f"pirogue-{pv}-hogwatch-{hv}{variant}{ext}"
    target = output / name
    digest = output / (name + ".sha256")
    require(not target.exists() and not digest.exists(), "Use a new output directory")
    with tempfile.TemporaryDirectory(dir=output) as temp:
        work = Path(temp)
        candidate = work / name
        if windows:
            build_msi(work, candidate, pv, hv, payload, args.wix)
        else:
            build_tar(candidate, payload)
        body = read_file(candidate, MAX_TOTAL)
        message = f"{checksum(body)}  {name}\n"
        with target.open("xb") as dest:
            dest.write(body)
        with digest.open("x", encoding="ascii", newline="\n") as dest:
            dest.write(message)
        print(message, end="")


if __name__ == "__main__":
    try:
        main()
    except (OSError, ValueError, subprocess.SubprocessError, struct.error,
            tarfile.TarError, zipfile.BadZipFile) as error:
        raise SystemExit(f"installer: {error}") from None
