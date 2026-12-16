"""Compare the packaged search commands to ripgrep and fd on disposable fixtures."""

import argparse
import json
from pathlib import Path
import shutil
import subprocess
import tempfile


GREP = (
    ("needle",),
    ("needle", "-i"),
    ("needle", "--hidden"),
    ("needle", "--no-ignore"),
    ("needle", "--hidden", "--no-ignore"),
    ("needle", "-i", "--hidden", "--no-ignore"),
    ("^12$", "-r"),
    (r"\bneedle\b", "-r"),
    (r"^n[ae]+dle", "-r", "-i"),
    ("[a-z]*",),
    ("الحياة",),
    ("café", "-i"),
    ("-option",),
    ("split-🌽",),
    ("end$", "-r"),
    ("never-present",),
)
FIND = (
    (".txt",),
    (".TXT", "-i"),
    (r"^needle.*\.txt$", "-r", "-i"),
    ("needle", "--hidden"),
    ("needle", "--no-ignore"),
    ("needle", "--hidden", "--no-ignore"),
    ("[a-z]",),
    ("-option",),
    ("café",),
    ("never-present",),
)


def populate(root):
    # The long line straddles a 256 KiB read boundary. Both preview edges
    # are in non-ASCII text. Splitting a character must not synthesize U+FFFD.
    files = {
        ".ignore": "ignored/\n",
        ".private/needle.txt": "needle hidden\n",
        "ignored/needle.txt": "needle ignored\n",
        "logs/needle.txt": "12\r\nneedle & needle\r\nneedlepoint\r\nlast end",
        "logs/NEEDLE.TXT": "NEEDLE\n[a-z]*\n-option\n12\n",
        "café 1.log": "CAFÉ الحياة needle\n\ncafé\n",
        "-option [a-z].txt": "needle\nneedle\n",
        "deep/needle/not-a-hit.md": "The end\n",
        "boundary.txt": "é" * 131070 + "split-🌽 needle" + "湖" * 200 + "\n",
        "binary.bin": "\x00ignored binary data\n",
    }
    for name, text in files.items():
        path = root / name
        path.parent.mkdir(exist_ok=True, parents=True)
        path.write_bytes(text.encode("utf-8"))


def run(argv, root, codes):
    result = subprocess.run(argv, cwd=root, capture_output=True, timeout=20)
    if result.returncode not in codes:
        raise RuntimeError(f"{argv} exited {result.returncode}: {result.stderr[:500]!r}")
    return result.returncode, result.stdout


def compare(piro, reference, root, command, case):
    def relative(path):
        return Path(path).resolve().relative_to(root).as_posix()

    pattern, *options = case
    query = ["--", pattern, str(root)]
    status, output = run([piro, command, "--json", *options, *query], root, (0, 1))
    result = json.loads(output)
    if result["errors"] or result["long_lines"] or result["truncated"]:
        raise AssertionError(f"{command} {case} returned incomplete results")
    actual = []
    for hit in result["hits"]:
        if "\ufffd" in hit["preview"]:
            raise AssertionError(f"Invalid UTF-8 preview for {case} in {hit['path']}")
        actual.append((relative(hit["path"]), hit["line"], hit["column"]))

    flags = [arg for arg in options if arg.startswith("--")]
    if "-r" not in options:
        flags.append("--fixed-strings")
    flags.append("--ignore-case" if "-i" in options else "--case-sensitive")
    expected = []
    if command == "grep":
        # Match piro's CRLF anchoring and one first byte position per line.
        args = [reference, "--no-config", "--json", "--crlf", *flags, *query]
        _, output = run(args, root, (0, 1))
        for entry in map(json.loads, output.splitlines()):
            if entry["type"] == "match":
                hit = entry["data"]
                expected.append((relative(hit["path"]["text"]), hit["line_number"],
                                 hit["submatches"][0]["start"] + 1))
    else:
        args = [reference, "--type", "f", "--color", "never", "--print0", *flags, *query]
        _, output = run(args, root, (0,))
        expected = [(relative(p.decode("utf-8")), None, None) for p in output.split(b"\0") if p]
    if sorted(actual) != sorted(expected) or status != int(not expected):
        raise AssertionError(
            f"{command} {case} returned {status}\n"
            f"expected {sorted(expected)}\nreceived {sorted(actual)}"
        )


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("piro", type=Path, help="Path to the piro CLI")
    args = parser.parse_args()
    piro = args.piro.resolve(strict=True)
    rg = shutil.which("rg")
    fd = shutil.which("fd") or shutil.which("fdfind")
    if not rg or not fd:
        parser.error("Install ripgrep and fd (or fdfind) on PATH")
    with tempfile.TemporaryDirectory(prefix="piro-search-") as temp:
        root = Path(temp).resolve()
        populate(root)
        for command, reference, cases in (("grep", rg, GREP), ("find", fd, FIND)):
            for case in cases:
                compare(piro, reference, root, command, case)
            print(f"{command} passed {len(cases)} comparisons against {Path(reference).name}")


if __name__ == "__main__":
    main()
