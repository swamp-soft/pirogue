"""Exercise Windows GUI console output and inherited Ctrl+C in a private console.

Usage: py -3 tools/check_console.py target/debug
No keyboard injection, console reattachment or events on the invoking console.
"""

import ctypes as ct
import os
from pathlib import Path
import subprocess as sp
import sys
import tempfile
import time
import traceback


def check(ok, message):
    if not ok:
        raise RuntimeError(message)


def isolated(bins):
    kernel = ct.WinDLL("kernel32", use_last_error=True)
    kernel.GetStdHandle.restype = ct.c_void_p
    handle = ct.c_void_p(kernel.GetStdHandle(-11))  # STD_OUTPUT_HANDLE

    def owners():
        pids = (ct.c_uint32 * 8)()
        n = kernel.GetConsoleProcessList(pids, len(pids))
        check(0 < n <= len(pids), "Cannot verify private console ownership")
        return set(pids[:n])

    runner = os.getpid()
    check(owners() == {runner}, "Expected a newly allocated console")

    def screen():
        # CONSOLE_SCREEN_BUFFER_INFO begins with a COORD for buffer size.
        info = (ct.c_short * 11)()
        check(kernel.GetConsoleScreenBufferInfo(handle, info), ct.WinError())
        n = info[0] * min(info[1], 100)
        text = ct.create_unicode_buffer(n + 1)
        copied = ct.c_uint32()
        check(kernel.ReadConsoleOutputCharacterW(handle, text, n, 0, ct.byref(copied)),
              ct.WinError())
        return text[:copied.value]

    desktop = bins / "pirogue.exe"
    for arg, rc, expected in [
        ("--version", 0, "pirogue "),
        ("--help", 0, "--profile"),
        ("--bogus", 2, "pirogue: Unknown option: --bogus"),
    ]:
        proc = sp.run([desktop, arg], timeout=10)
        check(proc.returncode == rc, f"{arg} status {proc.returncode}")
        check(expected in screen(), f"No {expected!r} in the calling console")
    # A stream redirected independently of its sibling must remain a pipe.
    out = sp.run([desktop, "-V"], stdout=sp.PIPE, timeout=10, check=True)
    check(out.stdout.startswith(b"pirogue "), "Lost stdout pipe")
    err = sp.run([desktop, "--bad"], stderr=sp.PIPE, timeout=10)
    check(err.returncode == 2 and b"Unknown option: --bad" in err.stderr,
          "Lost stderr pipe")

    # Reproduce launchers that set the inheritable ignore-Ctrl+C flag. The
    # child is bounded even on a failed test and writes its PID when ready.
    check(kernel.SetConsoleCtrlHandler(None, True), ct.WinError())
    child = (
        "import os, signal, sys, time, pathlib; "
        "signal.signal(signal.SIGINT, lambda *_: sys.exit(130)); "
        "pathlib.Path('ready').write_text(str(os.getpid())); time.sleep(6)"
    )
    quoted = lambda s: "'" + s.replace("'", "''") + "'"
    script = f"{quoted(sys.executable)} -I -S -c {quoted(child)} && echo CONTINUED"
    with sp.Popen([bins / "piro.exe", "shell", "-c", script],
                  stdout=sp.PIPE, stderr=sp.PIPE) as proc:
        limit = time.monotonic() + 5
        while time.monotonic() < limit and proc.poll() is None:
            if Path("ready").exists() and Path("ready").stat().st_size:
                break
            time.sleep(0.02)
        child_pid = int(Path("ready").read_text())
        # CTRL_C_EVENT with group 0 reaches this console only. Verify the
        # entire membership immediately before sending, even in optimized mode.
        check(owners() == {runner, proc.pid, child_pid}, "Unexpected console member")
        check(kernel.GenerateConsoleCtrlEvent(0, 0), ct.WinError())
        stdout, stderr = proc.communicate(timeout=4)
        check(proc.returncode == 130 and not stdout and not stderr,
              f"Interrupt status {proc.returncode}, {stdout!r}, {stderr!r}")


def main():
    if sys.platform != "win32":
        raise SystemExit("Requires Windows")
    if len(sys.argv) == 3 and sys.argv[2] == "--private":
        # Only the parent creates this fresh directory and passes its path.
        check(os.environ.pop("PIROGUE_CONSOLE_CHECK", "") == str(Path.cwd()),
              "Run the public entry point")
        try:
            isolated(Path(sys.argv[1]))
        except Exception:
            Path("error").write_text(traceback.format_exc(), encoding="utf8")
            raise
        return
    if len(sys.argv) != 2:
        raise SystemExit(__doc__)
    bins = Path(sys.argv[1]).resolve(strict=True)
    start = sp.STARTUPINFO()
    start.dwFlags = sp.STARTF_USESHOWWINDOW
    start.wShowWindow = sp.SW_HIDE
    with tempfile.TemporaryDirectory() as temp:
        path = Path(temp).resolve()
        proc = sp.run([sys.executable, "-I", str(Path(__file__).resolve()), bins, "--private"],
                      cwd=path, startupinfo=start, creationflags=sp.CREATE_NEW_CONSOLE,
                      env={**os.environ, "PIROGUE_CONSOLE_CHECK": str(path)}, timeout=60)
        if proc.returncode:
            error = path / "error"
            raise SystemExit(error.read_text(encoding="utf8") if error.exists()
                             else f"Private console failed ({proc.returncode})")
    print("Passed parent console, redirection and inherited Ctrl+C tests")


if __name__ == "__main__":
    main()
