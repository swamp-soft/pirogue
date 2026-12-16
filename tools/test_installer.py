"""Offline installer checks. No real home directories or Windows Installer writes."""

import gzip
import io
import os
import stat
import subprocess
import sys
import tarfile
import tempfile
import unittest
import warnings
import xml.etree.ElementTree as ET
import zipfile
from pathlib import Path
from unittest.mock import patch

import installer as builder


def mock_files(program, windows):
    items = {}
    for name in builder.inventory(program, windows):
        if name.endswith(".exe"):
            data = bytearray(64)
            data[:2] = b"MZ"
            data[60:64] = (64).to_bytes(4, "little")
            data.extend(b"PE\0\0\x64\x86")
            data.extend((name + "\0" + "1.2.3\0").encode("utf-16-le"))
            items[name] = bytes(data)
        elif name in builder.PROGRAMS:
            items[name] = b"\x7fELF\x02\x01" + bytes(12) + b"\x3e\x00"
        else:
            items[name] = b"example"
    return items


class ArchiveTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.base = Path(self.temp.name) / "input"
        self.base.mkdir()

    def package(self, program, windows, extra=None):
        suffix = "pc-windows-msvc.zip" if windows else "unknown-linux-gnu.tar.gz"
        file = self.base / f"{program}-v1.2.3-x86_64-{suffix}"
        entries = list(mock_files(program, windows).items())
        if extra:
            entries = extra(entries)
        if windows:
            with zipfile.ZipFile(file, "w") as dest:
                for name, data in entries:
                    dest.writestr(name, data)
        else:
            with tarfile.open(file, "w:gz") as dest:
                for name, data in entries:
                    member = name if isinstance(name, tarfile.TarInfo) else tarfile.TarInfo(name)
                    member.size = len(data)
                    dest.addfile(member, io.BytesIO(data))
        digest = builder.checksum(file.read_bytes())
        file.with_name(file.name + ".sha256").write_text(f"{digest}  {file.name}\n", encoding="ascii")
        return file

    def suite(self, windows):
        programs = []
        for product in ("pirogue", "hogwatch"):
            version, files = builder.read_package(self.package(product, windows), product, windows)
            self.assertEqual(version, "1.2.3")
            programs.append(files)
        return builder.assemble(*programs)

    def test_target_layout_and_msi_scope(self):
        files = self.suite(True)
        xml = ET.parse(builder.TOOLS / "windows/Pirogue.wxs")
        package = xml.find("{*}Package")
        self.assertEqual(package.get("Scope"), "perUser")
        declared = {node.get("Source").replace("\\", "/").removeprefix("payload/")
                    for node in package.findall(".//{*}File")}
        self.assertEqual(declared, set(files) | {"bin/" + builder.HELPER})
        self.assertFalse(any("sensor-helper" in name for name in files))
        self.assertFalse(package.findall(".//{*}CustomAction"))
        self.assertEqual(len(package.findall(".//{*}Shortcut")), 6)
        env, = package.findall(".//{*}Environment")
        self.assertEqual([env.get(k) for k in ("Name", "System", "Part", "Value", "Permanent")],
                         ["Path", "no", "first", "[AppBin]", "no"])
        for entry in package.findall(".//{*}RegistryValue"):
            self.assertEqual(entry.get("Root"), "HKCU")

    def test_manifest_and_target(self):
        archive = self.package("pirogue", True)
        with self.assertRaisesRegex(ValueError, "filename"):
            builder.read_package(archive, "pirogue", False)
        archive.write_bytes(archive.read_bytes() + b"tampered")
        with self.assertRaisesRegex(ValueError, "Checksum"):
            builder.read_package(archive, "pirogue", True)

    def test_inventory_rejects_unknown_duplicate_missing_and_wrong_cpu(self):
        for windows in (True, False):
            for transform in (lambda entries: entries + [("../elsewhere", b"x")],
                              lambda entries: entries + entries[:1],
                              lambda entries: entries[1:],
                              lambda entries: [(n, b"bad" if n.startswith("piro") else d)
                                               for n, d in entries]):
                with self.subTest(windows=windows), warnings.catch_warnings():
                    warnings.filterwarnings("ignore", "Duplicate name")
                    archive = self.package("pirogue", windows, transform)
                    with self.assertRaises(ValueError):
                        builder.read_package(archive, "pirogue", windows)
                    self.assertFalse((self.base.parent / "elsewhere").exists())

    def test_unsafe_members(self):
        link = tarfile.TarInfo("README.md")
        link.type = tarfile.SYMTYPE
        link.linkname = "elsewhere"
        zipped = zipfile.ZipInfo("README.md")
        zipped.external_attr = (stat.S_IFLNK | 0o777) << 16
        for windows, member in ((True, zipped), (False, link)):
            def replace_readme(entries, member=member):
                return [(member, b"x") if n == "README.md" else (n, d) for n, d in entries]

            archive = self.package("pirogue", windows, replace_readme)
            with self.assertRaisesRegex(ValueError, "member"):
                builder.read_package(archive, "pirogue", windows)

    def test_helper_requires_matching_pin_in_both_windows_programs(self):
        helper = self.base / builder.HELPER
        helper.parent.mkdir()
        helper.write_bytes(b"test helper")
        files = mock_files("hogwatch", True)
        pin = builder.checksum(helper.read_bytes()).encode()
        for name in ("hogwatch.exe", "hogwatch-tui.exe"):
            (self.base / name).write_bytes(files[name] + pin)
        destination = files.copy()
        builder.apply_pair(destination, self.base, "1.2.3")
        self.assertEqual(destination[builder.HELPER], b"test helper")
        (self.base / "hogwatch-tui.exe").write_bytes(files["hogwatch-tui.exe"])
        with self.assertRaisesRegex(ValueError, "pin"):
            builder.apply_pair(destination, self.base, "1.2.3")
        with self.assertRaisesRegex(ValueError, "metadata"):
            builder.apply_pair(destination, self.base, "1.2.4")

    def test_tar_is_portable_and_repeatable(self):
        files = self.suite(False)
        paths = [self.base / "first.tar.gz", self.base / "second.tar.gz"]
        with patch.dict(os.environ, SOURCE_DATE_EPOCH="1700000000"):
            for file in paths:
                builder.build_tar(file, files)
        self.assertEqual(paths[0].read_bytes(), paths[1].read_bytes())
        self.assertNotIn(b"\r\n", gzip.decompress(paths[0].read_bytes()))
        with tarfile.open(paths[0]) as src:
            self.assertEqual(len(src.getnames()), len(files) + 2)
            self.assertEqual(src.getmember("pirogue-install/install.py").mode, 0o755)
            self.assertTrue(all(member.isfile() and not member.uname for member in src))


@unittest.skipUnless(sys.platform == "linux", "Linux user environment")
class LinuxTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.base = Path(self.temp.name)
        self.home = self.base / 'User $USER & a="%U"'
        self.home.mkdir()
        self.data = self.home / "share"
        self.root = self.data / "pirogue-suite"
        self.bin = self.home / ".local/bin"
        self.apps = self.data / "applications"
        self.current = self.root / "current"
        self.env = {"PATH": f"{self.bin}:/usr/bin:/bin", "HOME": str(self.home),
                    "XDG_DATA_HOME": str(self.data), "LC_ALL": "C.UTF-8"}
        self.package = self.build("first")

    def build(self, label):
        folder = self.base / label
        folder.mkdir()
        files = builder.assemble(mock_files("pirogue", False), mock_files("hogwatch", False))
        for program in builder.PROGRAMS:
            files["bin/" + program] = f"#!/bin/sh\necho {label}\n".encode()
        tar = folder / "suite.tar.gz"
        builder.build_tar(tar, files)
        with tarfile.open(tar) as src:
            for member in src:
                self.assertTrue(member.isfile())
                path = folder / member.name
                self.assertTrue(path.resolve().is_relative_to(folder))
                path.parent.mkdir(parents=True, exist_ok=True)
                with src.extractfile(member) as file:
                    path.write_bytes(file.read())
                path.chmod(member.mode)
        return folder / "pirogue-install/install.py"

    def invoke(self, *args, script=None, error=None):
        cmd = [script or self.package, *args]
        result = subprocess.run(cmd, cwd=self.home, env=self.env, timeout=10,
                                capture_output=True, text=True, check=False)
        if error:
            self.assertNotEqual(result.returncode, 0)
            self.assertIn(error, result.stderr)
            self.assertNotIn("Traceback", result.stderr)
        else:
            self.assertEqual(result.returncode, 0, result.stderr)
        return result.stdout

    def check_commands(self, label):
        for program in builder.PROGRAMS:
            actual = subprocess.check_output([program], cwd=self.home, env=self.env, timeout=5)
            self.assertEqual(actual.strip(), label.encode())
        self.assertEqual(len(list(self.apps.glob("*.desktop"))), 6)
        for name in ("hogwatch", "hogwatch-tui"):
            entry = (self.apps / f"{name}.desktop").read_text("utf8")
            icon = self.current / "payload/Hogwatch/hogwatch.png"
            self.assertIn(f"Icon={icon}\n", entry)
            self.assertTrue(icon.is_file())

    def test_reinstall_upgrade_and_uninstall(self):
        self.invoke()
        self.invoke("--check")
        self.check_commands("first")
        first = self.current.resolve()
        (self.bin / "piro").unlink()
        self.invoke("--check", error="Missing links")
        self.invoke()
        self.assertEqual(first, self.current.resolve())
        outside = self.root / "my-notes"
        outside.write_bytes(b"keep")
        self.invoke(script=self.build("second"))
        self.assertFalse(first.exists())
        self.check_commands("second")
        self.invoke("--uninstall", script=self.current / "install.py")
        self.assertEqual(outside.read_bytes(), b"keep")
        self.assertFalse(list(self.bin.iterdir()))
        self.assertFalse(list(self.apps.iterdir()))

    def test_conflict_blocks_install_and_uninstall(self):
        self.bin.mkdir(parents=True)
        tool = self.bin / "hogwatch-tui"
        tool.write_bytes(b"existing")
        self.invoke(error="Existing entry")
        self.assertFalse((self.bin / "piro").is_symlink())
        self.assertEqual(tool.read_bytes(), b"existing")
        tool.unlink()
        self.invoke()
        tool.unlink()
        tool.symlink_to(self.home / "unrelated")
        self.invoke("--uninstall", error="Existing entry")
        self.assertTrue((self.bin / "piro").exists())
        self.assertEqual(tool.readlink(), self.home / "unrelated")

    def test_bad_upgrade_and_changed_install_are_preserved(self):
        self.invoke()
        changed = self.build("second")
        (changed.parent / "payload/bin/piro").write_bytes(b"corrupt")
        self.invoke(script=changed, error="checksum")
        self.check_commands("first")
        doc = self.current / "payload/README.md"
        doc.write_bytes(b"local edits")
        for arguments in (["--check"], [], ["--uninstall"]):
            self.invoke(*arguments, error="Installed files changed")
            self.assertEqual(doc.read_bytes(), b"local edits")

    def test_redirected_input_and_installation_pointer(self):
        doc = self.package.parent / "payload/README.md"
        doc.unlink()
        doc.symlink_to(self.package.parent / "payload/SECURITY.md")
        self.invoke(error="pirogue installer")
        self.assertFalse(self.current.exists())
        self.root.mkdir(parents=True)
        self.current.symlink_to(self.home)
        self.invoke("--uninstall", error="Invalid installation pointer")
        self.assertTrue(self.current.is_symlink())

    def test_lock_excludes_competing_installs(self):
        import fcntl

        self.invoke()
        lock = os.open(self.root, os.O_DIRECTORY)
        try:
            fcntl.flock(lock, fcntl.LOCK_EX)
            self.invoke("--uninstall", error="pirogue installer")
            self.check_commands("first")
        finally:
            os.close(lock)
        self.invoke("--uninstall")
        self.invoke("--uninstall")
        self.assertFalse(self.root.exists())

    def test_failed_switch_keeps_old_release(self):
        from linux import install

        self.invoke()
        first = self.current.resolve()
        changed = self.build("second")
        files = install.payload(changed.parent, self.current)
        with (patch.object(Path, "replace", side_effect=OSError("test failure")),
              self.assertRaisesRegex(OSError, "test failure")):
            install.deploy(self.current, first, files, [])
        self.assertEqual(set(self.root.iterdir()), {first, self.current})
        self.check_commands("first")
        self.invoke("--check")


if __name__ == "__main__":
    unittest.main()
