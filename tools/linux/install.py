#!/usr/bin/env -S python3 -I
"""Install, check, or remove the current user's Pirogue and Hogwatch suite."""

import argparse
import errno
import fcntl
import hashlib
import os
import platform
import re
import shutil
import stat
import sys
import tempfile
from pathlib import Path

PROGRAMS = ("pirogue", "piro", "hogwatch", "hogwatch-tui")
HOG_LOGO = "payload/Hogwatch/hogwatch.png"
DOCUMENTS = (
    "README.md", "SECURITY.md", "LICENSE-MIT", "LICENSE-APACHE",
    "THIRD-PARTY-NOTICES.txt", "Hogwatch/README.md", "Hogwatch/CHANGELOG.md",
    "Hogwatch/LICENSE-MIT", "Hogwatch/LICENSE-APACHE",
    "Hogwatch/THIRD-PARTY-NOTICES.txt", "Hogwatch/agents/AGENTS.md",
    "Hogwatch/themes/README.md", "Hogwatch/themes/template.ini",
)
PACKAGE = ("install.py", HOG_LOGO, *("payload/bin/" + name for name in PROGRAMS),
           *("payload/" + name for name in DOCUMENTS))
SHORTCUTS = {
    "pirogue": ("Pirogue", "pirogue", "", False),
    "piro-shell": ("Piro shell", "piro", "shell", True),
    "hogwatch": ("Hogwatch", "hogwatch", "", False),
    "hogwatch-tui": ("Hogwatch TUI", "hogwatch-tui", "", True),
    "pirogue-room": ("Situation Room", "pirogue", "--room", False),
    "pirogue-agent-view": ("Agent queue", "pirogue", "--agent-view", False),
}
LAUNCHERS = tuple("desktop/" + name + ".desktop" for name in SHORTCUTS)
MANAGED = (*PACKAGE, *LAUNCHERS, "SHA256SUMS")
SUBDIRS = sorted({parent for name in MANAGED for parent in Path(name).parents
                  if parent != Path(".")}, key=lambda p: len(p.parts))


def require(condition, message):
    if not condition:
        raise ValueError(message)


def directory(folder, create=False):
    if create:
        folder.mkdir(parents=True, exist_ok=True, mode=0o700)
    info = folder.lstat()
    require(stat.S_ISDIR(info.st_mode) and info.st_uid == os.geteuid()
            and not info.st_mode & stat.S_IWOTH, f"Expected a private directory: {folder}")


def exists(path):
    return os.path.lexists(path)


def read(folder, name):
    path = folder / name
    for parent in reversed(Path(name).parents):
        if parent != Path("."):
            require(stat.S_ISDIR((folder / parent).lstat().st_mode), "Invalid package folder")
    limit = 64 << 20 if name.startswith("payload/bin/") else 8 << 20
    with os.fdopen(os.open(path, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK), "rb") as src:
        info = os.fstat(src.fileno())
        require(stat.S_ISREG(info.st_mode) and 0 < info.st_size <= limit,
                f"Expected a regular file: {path}")
        content = src.read(info.st_size + 1)
    require(len(content) == info.st_size, f"File changed during read: {path}")
    return content


def manifest(items):
    return "".join(f"{hashlib.sha256(body).hexdigest()}  {name}\n"
                   for name, body in sorted(items.items())).encode("ascii")


def launcher(program, title, arguments, terminal):
    # Desktop Entry Exec has its own quoting rules. Escape the argument first,
    # then the key value. Never pass a command line through a shell.
    path = str(program)
    require(path.isprintable(), "Unsupported control character in install directory")
    quoted = re.sub(r'(["\x60$\\])', r'\\\1', path).replace("\\", "\\\\").replace("%", "%%")
    command = f'"{quoted}"' + (f" {arguments}" if arguments else "")
    if "%" in path:
        # GLib probes argv[0] before expanding %% in desktop entries. A fixed
        # argv[0] lets it find the executable. A zero adjustment keeps priority
        # and also works when the absolute path contains an equals sign.
        require(os.access("/usr/bin/nice", os.X_OK), "Paths containing % need /usr/bin/nice")
        command = "/usr/bin/nice -n 0 -- " + command
    icon = "utilities-terminal"
    if program.name.startswith("hogwatch"):
        # Icon is an ordinary desktop-entry string, not an Exec argument.
        icon = str(program.parents[2] / HOG_LOGO).replace("\\", "\\\\")
    return (f"[Desktop Entry]\nType=Application\nName={title}\nExec={command}\n"
            f"Terminal={str(terminal).lower()}\nIcon={icon}\nCategories=System;Utility;\n").encode()


def payload(source, current):
    items = {name: read(source, name) for name in PACKAGE}
    hashes = read(source, "SHA256SUMS")
    require(hashes == manifest(items), "Package checksum or inventory mismatch")
    items["SHA256SUMS"] = hashes
    for name, (title, program, args, terminal) in SHORTCUTS.items():
        exe = current / "payload/bin" / program
        items[f"desktop/{name}.desktop"] = launcher(exe, title, args, terminal)
    return items


def release_name(items):
    return "release-" + hashlib.sha256(manifest(items)).hexdigest()


def executable(name):
    return name.startswith("payload/bin/") or name == "install.py"


def installed(current):
    if not exists(current):
        return None
    require(current.is_symlink(), "Unexpected installation pointer")
    target = os.readlink(current)
    require(re.fullmatch(r"release-[0-9a-f]{64}", target), "Invalid installation pointer")
    folder = current.parent / target
    directory(folder)
    # Pre-logo installations have a smaller fixed inventory. The old
    # release digest must still verify before we can upgrade or uninstall.
    contents = {name: read(folder, name) for name in MANAGED
                if name != HOG_LOGO or exists(folder / name)}
    require(release_name(contents) == target, "Installed files changed. Review them before proceeding.")
    return folder


def remove_release(folder):
    # Never walk a user-controlled directory tree or follow a path from a manifest.
    for name in MANAGED:
        (folder / name).unlink(missing_ok=name == HOG_LOGO)
    for path in [*(folder / subdir for subdir in reversed(SUBDIRS)), folder]:
        remove_empty(path)


def remove_empty(path):
    try:
        path.rmdir()
    except OSError as exc:
        if exc.errno != errno.ENOTEMPTY:
            raise


def unlink_owned(link, target):
    if exists(link):
        require(link.is_symlink() and os.readlink(link) == str(target),
                f"Link changed during installation: {link}")
        link.unlink()


def deploy(current, old, items, missing):
    root = current.parent
    destination = root / release_name(items)
    created = []
    staged = False
    with tempfile.TemporaryDirectory(prefix=".stage-", dir=root) as scratch:
        stage = Path(scratch)
        pointer = stage / "next"
        if destination != old:
            require(not exists(destination), "Unexpected contents at the new release location")
            release = stage / "release"
            release.mkdir(mode=0o700)
            for name, data in items.items():
                path = release / name
                path.parent.mkdir(parents=True, exist_ok=True)
                with path.open("xb") as output:
                    output.write(data)
                path.chmod(0o755 if executable(name) else 0o644)
            require(all(os.access(release / "payload/bin" / name, os.X_OK) for name in PROGRAMS),
                    "Programs cannot execute on this filesystem")
            pointer.symlink_to(destination.name)
        try:
            if destination != old:
                release.rename(destination)
                staged = True
            for link, target in missing:
                link.symlink_to(target)
                created.append((link, target))
            if staged:
                # Switch both apps, both CLIs, launchers and notices together.
                if old:
                    pointer.replace(current)
                else:
                    current.symlink_to(destination.name)
        except BaseException:
            for link, target in reversed(created):
                unlink_owned(link, target)
            if staged and not (current.is_symlink() and os.readlink(current) == destination.name):
                remove_release(destination)
            raise
    if old and old != destination:
        remove_release(old)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    actions = parser.add_mutually_exclusive_group()
    actions.add_argument("--uninstall", action="store_true", help="Remove verified suite files")
    actions.add_argument("--check", action="store_true", help="Verify the installed suite")
    args = parser.parse_args()
    require(sys.platform == "linux" and platform.machine() == "x86_64", "Requires x86-64 Linux")
    home = Path.home()
    bindir = home / ".local/bin"
    data = Path(os.environ.get("XDG_DATA_HOME") or home / ".local/share")
    require(home.is_absolute() and data.is_absolute() and ":" not in str(bindir),
            "Use an absolute home and data directory with a valid command path")
    root = data / "pirogue-suite"
    current = root / "current"
    apps = data / "applications"
    links = {bindir / name: current / "payload/bin" / name for name in PROGRAMS}
    links.update({apps / Path(item).name: current / item for item in LAUNCHERS})
    installing = not (args.check or args.uninstall)
    files = payload(Path(__file__).resolve().parent, current) if installing else None
    if not exists(root) and args.uninstall:
        print("Pirogue and Hogwatch are already uninstalled.")
        return
    directory(root, create=installing)
    lock = os.open(root, os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW)
    try:
        fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        old = installed(current)
        require(old or installing, "No installation found")
        for folder in (bindir, apps):
            if installing or exists(folder):
                directory(folder, create=installing)
        missing = []
        for link, target in links.items():
            if not exists(link):
                missing.append((link, target))
            else:
                require(old and link.is_symlink() and os.readlink(link) == str(target),
                        f"Existing entry needs review: {link}")
        if args.uninstall:
            for link, target in links.items():
                unlink_owned(link, target)
            unlink_owned(current, old.name)
            remove_release(old)
            remove_empty(root)
            print("Uninstalled Pirogue and Hogwatch. Settings and recovery data were retained.")
            return
        if args.check:
            require(not missing, "Missing links. Run the installer again to repair them.")
        else:
            deploy(current, old, files, missing)
        for program in PROGRAMS:
            require(os.access(bindir / program, os.X_OK), f"Cannot execute {program}")
    finally:
        os.close(lock)
    print("Verified Pirogue, Piro, Hogwatch and Hogwatch TUI." if args.check
          else f"Installed Pirogue and Hogwatch in {root}")
    if any(shutil.which(name) != str(bindir / name) for name in PROGRAMS):
        print('To use these commands first in this shell, run export PATH="$HOME/.local/bin:$PATH"')


if __name__ == "__main__":
    try:
        main()
    except (OSError, ValueError) as exc:
        sys.exit(f"pirogue installer: {exc}")
