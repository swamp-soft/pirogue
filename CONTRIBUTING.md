# Contributing to Pirogue

Thank you for your interest in contributing to Pirogue. Please read [AGENTS.md](AGENTS.md) for the repository layout, module boundaries, and safety invariants, and follow the [Code of Conduct](CODE_OF_CONDUCT.md).

## Prerequisites

- Rust 1.95 or newer (Edition 2024) with `rustfmt` and `clippy`
- Python 3.10 or newer for documentation, packaging, and installer checks
- Platform build tools:
  - **Windows:** Visual Studio x64 C++ build tools and Windows SDK
  - **Linux:** C compiler, linker, `pkg-config`, and OpenGL/X11/Wayland headers (`libgl-dev`, `libx11-dev`, `libwayland-dev`, `libxkbcommon-dev`)
  - **macOS:** Xcode Command Line Tools

## Local checks

Run these checks before opening a pull request (use `py -3` on Windows):

```sh
cargo fmt --all -- --check
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo test --locked --all-targets
python3 tools/check_docs.py
python3 tools/package.py --output target/candidate
python3 tools/test_installer.py
```

If you change desktop layout or themes, also build in release mode and inspect native captures stored under the ignored `target/` directory. See [AGENTS.md](AGENTS.md) for opt-in PTY and platform tests.

## Shared files and third-party notices

Pirogue shares its theme engine, native window chrome, theme guide, and packaging helpers with Hogwatch. The canonical copies live in Hogwatch and are copied one way from Hogwatch to Pirogue:

```sh
python3 tools/sync_themes.py ../hogwatch --check
```

Do not edit synced files independently in Pirogue. In particular, if a dependency update triggers a missing-license error from `tools/crate_notices.py` during packaging, update `packaging/crate_notices.py` in Hogwatch first and pull the change into Pirogue with `python3 tools/sync_themes.py ../hogwatch --sync`.

## Safety and privacy

- Keep terminal output, filenames, package metadata, and previewed documents untrusted.
- Document every `unsafe` block with a `// SAFETY:` proof covering lifetime, alignment, bounds, and ownership.
- Never commit personal usernames, email addresses, hostnames, real local paths, screenshots of private workspaces, or credentials in code, tests, or docs.
- Report security issues privately via [GitHub Security Advisories](https://github.com/swamp-soft/pirogue/security/advisories/new); see [SECURITY.md](SECURITY.md).

## Licensing

By contributing to Pirogue, you agree that your contributions are dual-licensed under the [MIT License](LICENSE-MIT) or the [Apache License, Version 2.0](LICENSE-APACHE), at the user's option.
