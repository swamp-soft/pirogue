"""Reproducible synthetic CLI workload. Uses a new directory and no personal files."""
import argparse
import hashlib
import json
import platform
import shutil
import statistics
import subprocess
import tempfile
import time
from pathlib import Path


def run(argv, expected=0):
    start = time.perf_counter_ns()
    result = subprocess.run(argv, stdout=subprocess.PIPE, stderr=subprocess.PIPE, timeout=90)
    ms = (time.perf_counter_ns() - start) * 1e-6
    assert result.returncode == expected, (result.returncode, result.stderr[:500])
    return ms, result.stdout


def run_bench(args, root):
    small, large = root / "small", root / "large"
    large.mkdir()
    # Distinct directories and deterministic nonzero contents. No ignore rules.
    payload = b"abc xyz 12345 0000 | the progress event was recorded at 23:17.\n"
    payload = payload[:-1].ljust(63, b".") + b"\n"
    block = payload * 64
    for i in range(6144):
        folder = small / str(i // 64)
        if i % 64 == 0:
            folder.mkdir(parents=True)
        (folder / f"mod_{i:05d}.rs").write_bytes(block)
    chunk = block * 256
    for i in range(16):
        with (large / f"unit_{i}.txt").open("wb") as file:
            for _ in range(8):
                file.write(chunk)
    tool = args.piro.resolve(strict=True)
    probe = json.loads(run([tool, "disk", root, "--json"])[1])["root"]
    assert probe["files"] == 6160 and probe["logical"] == 152 * 1024 * 1024 and not probe["partial"], probe
    print("environment", platform.system(), platform.machine(), "piro", hashlib.sha256(tool.read_bytes()).hexdigest()[:16])
    needle = "test_literal_missing_e3a42"
    for path in (small, large):
        jobs = {"literal": [tool, "grep", needle, path, "--threads", "8"],
                "regex": [tool, "grep", "test_literal_[0-9]+", path, "-r", "--threads", "8"],
                "names": [tool, "find", needle, path, "--threads", "8"],
                "disk": [tool, "disk", path, "--json", "--threads", "8"]}
        if args.compare and shutil.which("rg"):
            jobs["rg -F"] = [shutil.which("rg"), "-F", "-j8", needle, path]
        for name, argv in jobs.items():
            status = 0 if name == "disk" else 1
            run(argv, status)
            timings = [run(argv, status)[0] for _ in range(args.samples)]
            median = statistics.median(timings)
            print(f"{path.name:6} {name:10} {args.samples} samples  {median:7.2f} ms median  "
                  f"{min(timings):7.2f} min  {max(timings):7.2f} max", flush=True)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("piro", type=Path)
    parser.add_argument("--parent", type=Path)
    parser.add_argument("--compare", action="store_true")
    parser.add_argument("--samples", type=int, default=7, choices=range(3, 51))
    opts = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="piro-bench-", dir=opts.parent) as tmp:
        run_bench(opts, Path(tmp).resolve())
