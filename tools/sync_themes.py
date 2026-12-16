"""Verify the shared desktop and theme files against a trusted Hogwatch checkout."""

import argparse
from pathlib import Path

# Pin plain sources so neither app needs its sibling present at build time.
# Copy direction is always Hogwatch -> Pirogue.
FILES = [
    ("engine/src/theme/suite.rs", "src/themes/suite.rs"),
    ("app/src/ui/chrome.rs", "src/ui/chrome.rs"),
    ("themes/template.ini", "themes/template.ini"),
    ("themes/README.md", "themes/README.md"),
    ("packaging/suite.py", "tools/suite.py"),
    ("packaging/check_docs.py", "tools/check_docs.py"),
    ("packaging/crate_notices.py", "tools/crate_notices.py"),
    ("packaging/licenses/objc2-MIT.txt", "tools/licenses/objc2-MIT.txt"),
    ("packaging/licenses/CC0-1.0.txt", "tools/licenses/CC0-1.0.txt"),
]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("hogwatch", type=Path, help="Path to the trusted Hogwatch tree")
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument(
        "--check", action="store_true", help="Only compare files (default)"
    )
    mode.add_argument(
        "--sync", action="store_true", help="Replace local copies after review"
    )
    args = parser.parse_args()
    source = args.hogwatch.resolve(strict=True)
    local = Path(__file__).resolve().parents[1]
    changes = {}
    for upstream, destination in FILES:
        original = source / upstream
        target = local / destination
        if (
            not original.resolve(strict=True).is_relative_to(source)
            or original.is_symlink()
        ):
            raise SystemExit(f"Unexpected source path for {upstream}")
        if target.is_symlink() or not target.resolve().is_relative_to(local):
            raise SystemExit(f"Unexpected destination for {destination}")
        body = original.read_text(encoding="utf8")
        if not target.exists() or target.read_text(encoding="utf8") != body:
            changes[target] = body
    if changes and not args.sync:
        files = ", ".join(str(p.relative_to(local)) for p in changes)
        raise SystemExit(
            f"Shared files differ: {files}. Review the diff before using --sync."
        )
    for target, body in changes.items():
        target.parent.mkdir(parents=True, exist_ok=True)
        target.write_bytes(body.encode("utf8"))
    print(f"All {len(FILES)} shared files match Hogwatch.")


if __name__ == "__main__":
    main()
