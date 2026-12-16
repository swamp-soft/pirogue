"""Assemble dependency and embedded asset notices from the locked Cargo graph."""
import hashlib
import re
from collections import defaultdict
from pathlib import Path

FONTS = {
    "emoji-icon-font.ttf": ("emoji-icon-font-mit-license.txt", "Copyright (c) 2014 John Slegers"),
    "Hack-Regular.ttf": ("Hack-Regular.txt", "Source Foundry Authors and Bitstream, Inc."),
    "NotoEmoji-Regular.ttf": ("OFL.txt", "Copyright 2013 Google Inc. All Rights Reserved."),
    "Ubuntu-Light.ttf": ("UFL.txt", "Copyright 2011 Canonical Ltd."),
}
FALLBACK_FONTS = {
    "NanumSquareR.ttf": "5a51deae5237435d9a0bc0cc6cc30619a914b29801f895698cfdacadcad06e94",
    "NotoSansArabic-Regular.ttf": "504d7407d86875acf7d04dfaa0fd7524d0b8797723bc4aa18022f29db25b0b6e",
    "NotoSansHebrew-Regular.ttf": "436900d5ad77d33e4234247f3076eaecd25b92b9bea0519514f684140e3566a7",
}
ASSETS = {
    "hayro-cmap": "assets/LICENSE.txt",
    "hayro-font": "assets/LICENSE_FOXIT",
    "hayro-jpeg2000": "assets/LICENSE.txt",
}
LICENSE = re.compile(r"^(licen[cs]e|notice|copying|copyright|unlicense)", re.I)


def read(path):
    text = path.read_text("utf-8-sig").strip()
    if not text:
        raise ValueError(f"Empty license file {path}")
    return text


def notices(meta, target):
    """Include the complete platform graph, including build and test tools."""
    packages = sorted((p for p in meta["packages"] if p["source"]),
                      key=lambda p: (p["name"], p["version"]))
    folders = {p["name"]: Path(p["manifest_path"]).parent for p in packages}
    sections = [f"Pirogue third-party notices for {target}", "Bundled font and PDF resources"]
    local_fonts = Path(__file__).resolve().parents[1] / "resources/fonts"
    actual = {p.name: hashlib.sha256(p.read_bytes()).hexdigest()
              for p in local_fonts.glob("*.ttf")}
    if actual != FALLBACK_FONTS:
        raise ValueError("Review the fallback font inventory, hashes and notices")
    sections.append(read(local_fonts / "LICENSE.txt"))
    font_dir = folders["epaint_default_fonts"] / "fonts"
    if {path.name for path in font_dir.glob("*.ttf")} != FONTS.keys():
        raise ValueError("Review the embedded font inventory")
    for font, (license_file, attribution) in FONTS.items():
        sections.extend([f"{font} — {attribution}", read(font_dir / license_file)])
    for crate, path in ASSETS.items():
        sections.extend([f"{crate} resources", read(folders[crate] / path)])

    inventory = ["Cargo package inventory including build and test dependencies"]
    owners = defaultdict(list)
    pending = []
    for pkg in packages:
        crate = pkg["name"]
        name = f"{crate} {pkg['version']}"
        folder = Path(pkg["manifest_path"]).parent
        inventory.append(f"{name}    {pkg['license'] or pkg['license_file']}")
        files = [f for f in sorted(folder.iterdir()) if f.is_file() and LICENSE.match(f.name)]
        if pkg.get("license_file"):
            files.append(folder / pkg["license_file"])
        if crate == "alloc-stdlib" and not files:
            # The two crates come from the same repository and use the same BSD license.
            files.append(folders["alloc-no-stdlib"] / "LICENSE")
        if not files:
            pending.append((name, pkg["license"] or ""))
        for text in dict.fromkeys(map(read, files)):
            owners[text].append(name)

    # Some crates ship an SPDX expression without a separate text file.
    defaults = {
        "Apache-2.0": "Apache License",
        "BSL-1.0": "Boost Software License",
        "CC0-1.0": "CC0 1.0 Universal",
    }
    for name, license_id in pending:
        for identifier, prefix in defaults.items():
            if identifier not in license_id:
                continue
            text = next((t for t in owners if t.startswith(prefix)), None)
            if identifier == "CC0-1.0" and text is None:
                text = read(folders["hayro-jpeg2000"] / ASSETS["hayro-jpeg2000"])
            if text:
                owners[text].append(name)
                break
        else:
            raise ValueError(f"Review the missing license for {name} ({license_id})")
    sections.append("\n".join(inventory))
    for text, packages in owners.items():
        sections.extend([", ".join(packages), text])
    return "\n\n".join(sections) + "\n"
