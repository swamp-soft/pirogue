"""Restart a live workbench on an isolated Windows desktop.

Run py -3 tools/check_restart.py DIRECTORY with a trusted pair of binaries.
Checks that a restart keeps every shell process, window title, window
position and the split layout's tab count, that the old process exits
cleanly and that the new one takes over launch routing. The isolation is
the same as check_windows.py: a private desktop and private app data. The
test never switches the input desktop, sends global input, reads terminal
content or uses the clipboard.
"""

import argparse
import ctypes as c
import ctypes.wintypes as w
import msvcrt
import os
import sys
import tempfile
import time
from pathlib import Path

from check_windows import Entry, Native, Process, Workbench, checked, function, require

SYNCHRONIZE = 0x00100000
TERMINATE = 0x0001
QUERY_LIMITED = 0x1000


class Restart(Workbench):
    def __init__(self, win, exe, work):
        super().__init__(win, exe, work)
        k = c.WinDLL("kernel32", use_last_error=True)
        self.open = function(k, "OpenProcess", w.HANDLE, w.DWORD, w.BOOL, w.DWORD)
        self.image = function(
            k,
            "QueryFullProcessImageNameW",
            w.BOOL,
            w.HANDLE,
            w.DWORD,
            w.LPWSTR,
            c.POINTER(w.DWORD),
        )
        self.pinned = {}

    def pin(self, host):
        """Hold a handle to each shell the test's own workbench started.

        A handle opened while the workbench runs, then found again among its
        children, names that very process: its ID cannot be reused while the
        handle is open."""
        for pid in self.win.sessions(host) - self.pinned.keys():
            handle = self.open(SYNCHRONIZE | TERMINATE, False, pid)
            if not handle:
                continue
            if pid in self.win.sessions(host):
                self.pinned[pid] = handle
            else:
                checked(self.win.close(handle))

    def close(self):
        # Windows' console host can miss the end of a terminal that is killed
        # while a client is still starting, and then keeps that shell running
        # (a bare ConPTY host killed within 100 ms of a spawn left one in six
        # behind). End any of this test's shells that outlive their terminal.
        try:
            super().close()
        finally:
            for handle in self.pinned.values():
                try:
                    if self.win.wait(handle, 3000) == 258:
                        checked(self.win.terminate(handle, 1))
                        self.win.wait(handle, 5000)
                finally:
                    checked(self.win.close(handle))

    def processes(self):
        win = self.win
        handle = checked(win.snapshot(2, 0))
        require(handle != c.c_void_p(-1).value, "Process snapshot failed")
        try:
            e = Entry()
            e.size = c.sizeof(e)
            ok = win.first(handle, c.byref(e))
            found = []
            while ok:
                found.append((e.pid, e.parent, e.name.lower()))
                ok = win.next(handle, c.byref(e))
            return found
        finally:
            checked(win.close(handle))

    def alive(self, pid):
        handle = self.open(SYNCHRONIZE, False, pid)
        if not handle:
            return False
        try:
            return self.win.wait(handle, 0) == 258
        finally:
            checked(self.win.close(handle))

    def successor(self, old):
        """The new workbench: started by the old one from the same build."""
        found = [
            pid
            for pid, parent, name in self.processes()
            if parent == old.pid and name == "pirogue.exe"
        ]
        require(len(found) == 1, f"Expected one new workbench, found {len(found)}")
        handle = checked(self.open(SYNCHRONIZE | TERMINATE | QUERY_LIMITED, False, found[0]))
        path = c.create_unicode_buffer(32768)
        n = w.DWORD(len(path))
        checked(self.image(handle, 0, path, c.byref(n)))
        if Path(path.value).resolve() != self.exe.resolve():
            checked(self.win.close(handle))
            raise RuntimeError("The new workbench is not the tested executable")
        info = Process()
        info.handle = handle
        info.pid = found[0]
        # Registered for cleanup like a process this test started.
        self.children.append(info)
        return info

    def lock_free(self):
        """Whether a launch could take the namespace lock right now."""
        (lock,) = (Path(os.environ["LOCALAPPDATA"]) / "Pirogue" / "windows").glob("*.lock")
        with open(lock, "rb+") as f:
            try:
                msvcrt.locking(f.fileno(), msvcrt.LK_NBLCK, 1)
            except OSError:
                return False
            msvcrt.locking(f.fileno(), msvcrt.LK_UNLCK, 1)
            return True

    def exercise(self):
        go = self.work / "restart-now"
        self.host = self.launch(
            "--title",
            "First",
            "--size",
            "800x540",
            "--split",
            "vertical",
            "--qa-restart",
            str(go),
        )
        self.expect(2, 1)
        self.route(
            "--new-window", "--title", "Second", "--size", "800x540", "--theme", "oled"
        )
        shells, ws = self.expect(3, 2)
        self.pin(self.host)
        before = {
            "First · Pirogue": self.place(ws["First · Pirogue"], 50),
            "Second · Pirogue": self.place(ws["Second · Pirogue"], 900),
        }
        old = self.host
        go.write_bytes(b"")
        started = time.monotonic()
        require(self.win.wait(old.handle, 30000) == 0, "The old workbench did not exit")
        took = time.monotonic() - started
        # A launch arriving now must find the namespace taken, or it would
        # start a separate workbench.
        until = time.monotonic() + 1
        while time.monotonic() < until:
            require(not self.lock_free(), "The launch lock was free after the restart")
            time.sleep(0.01)
        rc = w.DWORD()
        checked(self.win.code(old.handle, c.byref(rc)))
        require(rc.value == 0, f"The old workbench exited with {rc.value}")
        self.host = self.successor(old)
        lost = [pid for pid in shells if not self.alive(pid)]
        require(not lost, f"Shells ended during the restart: {lost}")
        until = time.monotonic() + 10
        while True:
            ws = self.windows()
            if set(ws) == set(before):
                break
            require(time.monotonic() < until, f"Restored windows: {sorted(ws)}")
            time.sleep(0.1)
        for title, rect in before.items():
            now = self.bounds(ws[title])
            require(
                all(abs(a - b) <= 2 for a, b in zip(now, rect)),
                f"{title} moved from {rect} to {now}",
            )
        # The new workbench takes over routing once the old one is gone.
        until = time.monotonic() + 10
        while True:
            try:
                self.route("--title", "After")
                break
            except RuntimeError:
                require(time.monotonic() < until, "Launches did not reach the new workbench")
                time.sleep(0.25)
        until = time.monotonic() + 10
        while not self.win.sessions(self.host):
            require(time.monotonic() < until, "The routed tab did not open")
            time.sleep(0.1)
        self.pin(self.host)
        require(
            all(self.alive(pid) for pid in shells),
            "A moved shell ended after the restart",
        )
        return took


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("directory", type=Path)
    args = parser.parse_args()
    require(sys.platform == "win32", "Requires 64-bit Windows")
    root = args.directory.resolve(strict=True)
    exe = root / "pirogue.exe"
    require(
        exe.is_file() and (root / "piro.exe").is_file(), "Both executables are required"
    )
    native = Native()
    with tempfile.TemporaryDirectory(ignore_cleanup_errors=True) as tmp:
        # Keep launch tickets, lanes and all test shells off the user's profile.
        os.environ["APPDATA"] = os.environ["LOCALAPPDATA"] = tmp
        os.environ["PIROGUE_HOGWATCH_TUI"] = str(Path(tmp) / "missing.exe")
        for key in ["PIROGUE_TAB", "PIROGUE_RUN", "PIROGUE_LANE"]:
            os.environ.pop(key, None)
        test = Restart(native, exe, Path(tmp))
        try:
            took = test.exercise()
        finally:
            test.close()
    print(
        f"Restart kept 3 shells in 2 windows and handed over routing ({took:.1f} s)"
    )


if __name__ == "__main__":
    main()
