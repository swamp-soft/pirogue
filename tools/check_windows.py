"""Test repeat launches, live tab moves and closing on an isolated Windows desktop.

Run py -3 tools/check_windows.py DIRECTORY with a trusted pair of binaries.
Requires an interactive 64-bit Windows session. The test never switches the
input desktop, sends global input, reads terminal content or uses the clipboard.
"""

import argparse
import ctypes as c
import ctypes.wintypes as w
import hashlib
import os
import subprocess
import sys
import tempfile
import time
import uuid
from pathlib import Path


# Seconds to wait for what must happen. A busy machine can take long.
PATIENCE = 120


def require(condition, reason):
    if not condition:
        raise RuntimeError(reason)


def checked(value):
    if not value:
        raise c.WinError(c.get_last_error())
    return value


def function(dll, name, result, *args):
    f = getattr(dll, name)
    f.restype = result
    f.argtypes = args
    return f


class Startup(c.Structure):
    _fields_ = [
        ("cb", w.DWORD),
        ("reserved", w.LPWSTR),
        ("desktop", w.LPWSTR),
        ("title", w.LPWSTR),
        *[
            (s, w.DWORD)
            for s in ("x", "y", "width", "height", "cols", "rows", "attr", "flags")
        ],
        ("show", w.WORD),
        ("reserved_size", w.WORD),
        ("data", c.c_void_p),
        ("stdin", w.HANDLE),
        ("stdout", w.HANDLE),
        ("stderr", w.HANDLE),
    ]


class Process(c.Structure):
    _fields_ = [
        ("handle", w.HANDLE),
        ("thread", w.HANDLE),
        ("pid", w.DWORD),
        ("tid", w.DWORD),
    ]


class Entry(c.Structure):
    _fields_ = [
        ("size", w.DWORD),
        ("usage", w.DWORD),
        ("pid", w.DWORD),
        ("heap", c.c_size_t),
        ("module", w.DWORD),
        ("threads", w.DWORD),
        ("parent", w.DWORD),
        ("priority", w.LONG),
        ("flags", w.DWORD),
        ("name", c.c_wchar * 260),
    ]


class Native:
    def __init__(self):
        require(c.sizeof(Startup) == 104 and c.sizeof(Process) == 24, "Use x64 Python")
        u = c.WinDLL("user32", use_last_error=True)
        k = c.WinDLL("kernel32", use_last_error=True)
        self.callback = c.WINFUNCTYPE(w.BOOL, w.HWND, w.LPARAM)
        self.create = function(
            u,
            "CreateDesktopW",
            w.HANDLE,
            w.LPCWSTR,
            c.c_void_p,
            c.c_void_p,
            w.DWORD,
            w.DWORD,
            c.c_void_p,
        )
        self.current = function(
            u, "OpenInputDesktop", w.HANDLE, w.DWORD, w.BOOL, w.DWORD
        )
        self.close_desktop = function(u, "CloseDesktop", w.BOOL, w.HANDLE)
        self.info = function(
            u,
            "GetUserObjectInformationW",
            w.BOOL,
            w.HANDLE,
            c.c_int,
            c.c_void_p,
            w.DWORD,
            c.POINTER(w.DWORD),
        )
        self.spawn = function(
            k,
            "CreateProcessW",
            w.BOOL,
            w.LPCWSTR,
            w.LPWSTR,
            c.c_void_p,
            c.c_void_p,
            w.BOOL,
            w.DWORD,
            c.c_void_p,
            w.LPCWSTR,
            c.POINTER(Startup),
            c.POINTER(Process),
        )
        self.wait = function(k, "WaitForSingleObject", w.DWORD, w.HANDLE, w.DWORD)
        self.code = function(
            k, "GetExitCodeProcess", w.BOOL, w.HANDLE, c.POINTER(w.DWORD)
        )
        self.terminate = function(k, "TerminateProcess", w.BOOL, w.HANDLE, w.UINT)
        self.close = function(k, "CloseHandle", w.BOOL, w.HANDLE)
        self.pid = function(
            u, "GetWindowThreadProcessId", w.DWORD, w.HWND, c.POINTER(w.DWORD)
        )
        self.title = function(u, "GetWindowTextW", c.c_int, w.HWND, w.LPWSTR, c.c_int)
        self.enum = function(
            u, "EnumDesktopWindows", w.BOOL, w.HANDLE, self.callback, w.LPARAM
        )
        self.visible = function(u, "IsWindowVisible", w.BOOL, w.HWND)
        self.iconic = function(u, "IsIconic", w.BOOL, w.HWND)
        self.post = function(
            u, "PostMessageW", w.BOOL, w.HWND, w.UINT, w.WPARAM, w.LPARAM
        )
        self.move = function(
            u,
            "SetWindowPos",
            w.BOOL,
            w.HWND,
            w.HWND,
            c.c_int,
            c.c_int,
            c.c_int,
            c.c_int,
            w.UINT,
        )
        self.rect = function(u, "GetWindowRect", w.BOOL, w.HWND, c.POINTER(w.RECT))
        self.snapshot = function(
            k, "CreateToolhelp32Snapshot", w.HANDLE, w.DWORD, w.DWORD
        )
        self.first = function(k, "Process32FirstW", w.BOOL, w.HANDLE, c.POINTER(Entry))
        self.next = function(k, "Process32NextW", w.BOOL, w.HANDLE, c.POINTER(Entry))

    def name(self, desktop):
        text = c.create_unicode_buffer(256)
        n = w.DWORD()
        checked(self.info(desktop, 2, text, c.sizeof(text), c.byref(n)))
        return text.value

    def sessions(self, host):
        handle = checked(self.snapshot(2, 0))
        require(handle != c.c_void_p(-1).value, "Process snapshot failed")
        try:
            e = Entry()
            e.size = c.sizeof(e)
            ok = self.first(handle, c.byref(e))
            result = set()
            while ok:
                if e.parent == host.pid and e.name.lower() == "piro.exe":
                    result.add(e.pid)
                ok = self.next(handle, c.byref(e))
            return result
        finally:
            checked(self.close(handle))


class Workbench:
    def __init__(self, win, exe, work):
        self.win = win
        self.exe = exe
        self.work = work
        self.fingerprint = hashlib.sha256(exe.read_bytes()).digest()
        self.name = "PirogueReview" + uuid.uuid4().hex
        self.desktop = checked(win.create(self.name, None, None, 0, 0x000F01FF, None))
        self.children = []

    def isolated(self):
        w = self.win
        active = checked(w.current(0, False, 1))
        try:
            require(
                w.name(active) != self.name and w.name(self.desktop) == self.name,
                "Expected a private desktop",
            )
        finally:
            checked(w.close_desktop(active))

    def launch(self, *args):
        self.isolated()
        require(
            hashlib.sha256(self.exe.read_bytes()).digest() == self.fingerprint,
            "The executable changed",
        )
        si = Startup()
        si.cb = c.sizeof(si)
        si.desktop = "WinSta0\\" + self.name
        info = Process()
        line = c.create_unicode_buffer(subprocess.list2cmdline([str(self.exe), *args]))
        checked(
            self.win.spawn(
                str(self.exe),
                line,
                None,
                None,
                False,
                subprocess.CREATE_NO_WINDOW,
                None,
                str(self.work),
                c.byref(si),
                c.byref(info),
            )
        )
        self.children.append(info)
        checked(self.win.close(info.thread))
        return info

    def route(self, *args):
        client = self.launch(*args)
        require(
            self.win.wait(client.handle, 9000) == 0, "Repeated launch failed to forward"
        )
        rc = w.DWORD()
        checked(self.win.code(client.handle, c.byref(rc)))
        require(rc.value == 0, f"Forwarded launch exited with {rc.value}")

    def windows(self):
        self.isolated()
        win = self.win
        require(
            win.wait(self.host.handle, 0) == 258, "Expected a running test workbench"
        )
        result = {}

        @win.callback
        def visit(hwnd, unused):
            owner = w.DWORD()
            if (
                win.pid(hwnd, c.byref(owner))
                and owner.value == self.host.pid
                and win.visible(hwnd)
            ):
                title = c.create_unicode_buffer(256)
                if win.title(hwnd, title, 256) and "Pirogue" in title.value:
                    result[title.value] = hwnd
            return True

        c.set_last_error(0)
        if not win.enum(self.desktop, visit, 0) and c.get_last_error():
            raise c.WinError(c.get_last_error())
        return result

    def expect(self, shells, windows):
        until = time.monotonic() + PATIENCE
        while time.monotonic() < until:
            ws = self.windows()
            ps = self.win.sessions(self.host)
            if len(ws) == windows and len(ps) == shells:
                return ps, ws
            time.sleep(0.1)
        raise RuntimeError(
            f"Expected {shells} shells in {windows} windows, found {len(ps)} in {len(ws)}"
        )

    def verified(self, hwnd):
        require(
            hwnd in self.windows().values(), "Expected the test host's private window"
        )
        return hwnd

    def place(self, hwnd, x):
        checked(self.win.move(self.verified(hwnd), 0, x, 70, 800, 540, 0x10))
        time.sleep(0.55)
        return self.bounds(hwnd)

    def bounds(self, hwnd):
        r = w.RECT()
        checked(self.win.rect(self.verified(hwnd), c.byref(r)))
        return (r.left, r.top, r.right, r.bottom)

    def send(self, hwnd, kind, state=0, x=0, y=0):
        point = ((y & 65535) << 16) | (x & 65535)
        checked(self.win.post(self.verified(hwnd), kind, state, point))

    def drag(self, source, steps):
        # Activate this HWND only on the private desktop. Exercise both a
        # quick press+motion and a drop with negative client coordinates.
        for msg, state in [(0x86, 1), (6, 1), (7, 0)]:
            self.send(source, msg, state)
        for x in [79, 76, 73, 70]:
            self.send(source, 0x200, 0, x, 72)
            time.sleep(0.2)
        time.sleep(0.3)
        # Queue motion and button together. A desktop enumeration in
        # between can cause WM_MOUSELEAVE on an inactive desktop, where
        # the real pointer can never enter our synthetic target.
        self.verified(source)
        checked(self.win.post(source, 0x200, 0, (73 << 16) | 70))
        checked(self.win.post(source, 0x201, 1, (72 << 16) | 70))
        time.sleep(0.012)
        for x in steps:
            self.send(source, 0x200, 1, x, 74)
            time.sleep(0.02)
        self.send(source, 0x202, 0, steps[-1], 74)
        time.sleep(0.65)

    def exercise(self, reverse, hidden=False):
        self.host = self.launch("--title", "First", "--size", "800x540")
        original, first = self.expect(1, 1)
        if not reverse:
            self.route("--title", "Second", "--tab-color", "EA7055")
            tabs, ws = self.expect(2, 1)
            require(
                original < tabs and ws == first,
                "New tab replaced a process or created a window",
            )
            original = tabs
        self.route(
            "--new-window",
            "--title",
            "Separate",
            "--size",
            "800x540",
            "--theme",
            "oled",
        )
        ids, ws = self.expect(len(original) + 1, 2)
        require(original < ids, "Creating a window disconnected a session")
        a = ws["First · Pirogue"]
        b = ws["Separate · Pirogue"]
        self.place(a, 50)
        position = self.place(b, 940)
        if reverse:
            self.drag(a, [90, 106, 175, 360, 670, 850, 1030])
        else:
            self.drag(b, [55, 45, 25, -45, -255, -450, -665, -700])
        require(self.win.sessions(self.host) == ids, "Drag changed live shells")
        # If the move failed this close triggers a confirmation and the test
        # times out. Never dismiss that confirmation or send global input.
        if hidden:
            self.minimize(a)
        self.send(a if reverse else b, 0x10)
        time.sleep(0.8)
        kept, ws = self.expect(len(ids), 1)
        require(ids == kept, "Shell IDs changed after transfer")
        if reverse:
            promoted = ws["Separate · Pirogue"]
            require(not self.win.iconic(promoted), "Remaining window was minimized")
            require(self.bounds(promoted) == position, "Remaining window was displaced")
            self.route("--title", "After")
            new, other = self.expect(3, 1)
            require(ids < new and other == ws, "Tab did not reach the remaining window")
            self.route("--new-window", "--title", "Another")
            final, other = self.expect(4, 2)
            require(
                new < final and promoted in other.values(),
                "New window after promotion failed",
            )
        else:
            require(ws == first, "The wrong window closed")

    def minimize(self, hwnd):
        checked(self.win.post(self.verified(hwnd), 0x112, 0xF020, 0))
        self.until(lambda: self.win.iconic(hwnd), "The window did not minimize")
        # Let the workbench go quiet: it draws nothing from here on.
        time.sleep(0.6)

    def until(self, done, reason):
        limit = time.monotonic() + PATIENCE
        while not done():
            require(time.monotonic() < limit, reason)
            time.sleep(0.05)

    def close_minimized(self):
        """The taskbar can close a window that is minimized, and nothing is
        drawn for one. It must come back and ask, whichever window it is."""
        self.host = self.launch("--title", "First", "--size", "800x540")
        shells, ws = self.expect(1, 1)
        hwnds = [ws["First · Pirogue"]]
        for title in ("Second", None):
            for hwnd in hwnds:
                self.minimize(hwnd)
            for hwnd in hwnds:
                self.send(hwnd, 0x10)
                self.until(
                    lambda: not self.win.iconic(self.verified(hwnd)),
                    "A minimized window did not come back to ask",
                )
            time.sleep(0.8)
            kept, now = self.expect(len(shells), len(hwnds))
            require(kept == shells and now == ws, "Closing a minimized window ended a shell")
            if title:
                # The first window still asks, so it takes no more tabs.
                self.route("--new-window", "--title", title, "--size", "800x540")
                shells, ws = self.expect(2, 2)
                hwnds = list(ws.values())

    def close(self):
        # Only handles returned by our own CreateProcessW calls are eligible.
        for child in reversed(self.children):
            try:
                if self.win.wait(child.handle, 0) == 258:
                    self.isolated()
                    checked(self.win.terminate(child.handle, 1))
                    require(
                        self.win.wait(child.handle, 5000) == 0,
                        "QA process did not exit",
                    )
            finally:
                checked(self.win.close(child.handle))
        checked(self.win.close_desktop(self.desktop))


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
    checks = [
        lambda test: test.exercise(False),
        lambda test: test.exercise(True),
        lambda test: test.exercise(True, hidden=True),
        Workbench.close_minimized,
    ]
    for check in checks:
        with tempfile.TemporaryDirectory(ignore_cleanup_errors=True) as tmp:
            # Keep launch tickets, lanes and all test shells off the user's profile.
            os.environ["APPDATA"] = os.environ["LOCALAPPDATA"] = tmp
            os.environ["PIROGUE_HOGWATCH_TUI"] = str(Path(tmp) / "missing.exe")
            for key in ["PIROGUE_TAB", "PIROGUE_RUN", "PIROGUE_LANE"]:
                os.environ.pop(key, None)
            test = Workbench(native, exe, Path(tmp))
            try:
                check(test)
            finally:
                test.close()
    print(
        "Native tab routing, both drag directions, window promotion and "
        "closing minimized windows passed"
    )


if __name__ == "__main__":
    main()
