# Working on Pirogue

Pirogue is an independent native Rust workbench. The `pirogue` desktop and the
`piro` console share a library. Hogwatch is a separate optional program. Do not
add copies of either program, personal settings, host inventories, captures or
test documents to source control.

## Orientation

- `src/main.rs` and `src/ui/` own desktop startup, layout, commands and rendering.
- `src/launch/` authenticates local peers and routes bounded launch requests.
  The host in `src/ui/desktop.rs` owns native viewports. Move the original tab
  and PTY together. Never replay a terminal to simulate a live move.
- `src/lanes/` owns local definitions, leases, signals and the Hogwatch reader.
  Keep the supported clients explicit and secrets out of status messages.
- `src/themes/` adapts the shared palette format to Bayou. Run
  `python3 tools/sync_themes.py ../hogwatch --check` when both trees are present.
  The check covers the theme engine, native title bar, guide, template and
  common packaging helpers. Both repositories build independently.
- `src/ui/restart.rs` and `src/ui/desktop/restart.rs` restart Pirogue on
  Windows. The old process stops each tab, captures its screen with
  `src/terminal/snapshot.rs` and duplicates the ConPTY handles of
  `src/terminal/pty/` into a process it started. The old process exits only
  after that process confirms. Until then it can resume every session. Never
  send handles through the launch socket, and keep each tab's OSC 52 policy.
- `src/bin/piro.rs` and `src/cli.rs` own synchronous CLI parsing and output.
- `src/shell/` passes argument tokens to native programs. Keep the system shell
  opt-in. `src/terminal/` owns PTYs, grid state, mouse and key encoding.
  `src/terminal/clipboard.rs` reads clipboard images only after a user gesture.
  `src/ui/shortcuts.rs` reports a clipboard shortcut as its key press and then
  the clipboard event. Terminals act on the key, text fields on the event.
  Off Windows a paste is the event alone.
  `recipient.rs` follows the child process of the selected PTY. Never infer
  paste destinations from titles or terminal text. Keep image files local
  to their originating tab and send only the key to a recognized client.
  Keep tab and window close confirmation for every live PTY. Use process
  names only to inform the user. Exercise `--qa-overlay close` together
  with `--qa-shot` and `--split vertical` for a two-session preview.
- `src/ui/turns.rs` lets every Windows window draw in turn. Windows alone would
  let a busy front window keep the ones behind it from drawing at all.
- `src/ui/desktop/surface.rs` detaches OpenGL before eframe closes a window.
  Intel's driver can end the process otherwise. `tools/check_windows.py`
  covers it on a PC with that driver.
- `src/ui/chrome.rs` handles window controls and native hit tests. Hogwatch
  builds independently with a matching copy under `app/src/ui/`.
- `src/search.rs` scans with bounded threads and reusable buffers. `src/files.rs`
  is the shared path, text sanitation and regular-file boundary.
- `src/preview/` decodes local text, documents, images, meshes and silent video.
  Keep the PDF process budget, restricted media protocols and input limits.
- `src/disk/` implements the compact index, duplicate detection, reviewed cleanup
  and platform recovery. `src/apps/` handles application inventory and handoffs.
- `tools/package.py` and `tools/notices.py` build and check standalone archives.
  `tools/crate_notices.py` is synced from Hogwatch (`packaging/crate_notices.py`);
  when a dependency update triggers a missing-license error during packaging,
  update `packaging/crate_notices.py` in Hogwatch first and pull it here with
  `python3 tools/sync_themes.py ../hogwatch --sync`.
  `tools/installer.py` builds an optional suite from both release archives.
  `tools/bench.py` generates a disposable workload and checks the totals.
- `web/` builds the same sources for a browser, with invented data from `src/web/`.
  It has its own manifest and lock file. Read files through `crate::fs` and clocks
  through `crate::clock`, which both builds provide. See [web/README.md](web/README.md).

## Review requirements

Keep terminal output, package records and filenames untrusted. Never allow
ungated OSC 52: keep program writes gated to 3 s after program-received input
and capped at 1 MiB, keep dedicated Hogwatch tabs blocking both OSC 52 writes
and reads, keep clipboard reads prompted (answering empty on deny or expiry),
and preserve the `--no-osc52` opt-out. Do not evaluate paths as shell
fragments, execute registry uninstall strings, or allow a monitor to interpret
paste or drag input as management shortcuts.
Keep CLI diagnostics on stderr, handle broken pipes and bound all new output.
UI work belongs on a background worker when it can block the event loop.
Avoid holding the terminal lock while rendering or decoding. Document every
unsafe operation and its lifetime, alignment, bounds and ownership arguments.

Keep inspection independent from mutation. Preview by default. Require explicit
confirmation and recheck identities when moving or purging files. Never fall back
to a permanent delete or silently change recovery destinations. Test destructive
paths only with newly created disposable files. Preserve confirmation and review
when handing off app management to platform tools.

## Validation

Run on Windows x64, Linux x86-64 and macOS on Apple Silicon and Intel. Rust 1.95 or newer is required.

```sh
cargo fmt --all -- --check
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo test --locked --all-targets
cargo build --locked --release --bins
python3 tools/check_docs.py
cargo check --locked --manifest-path web/Cargo.toml --target wasm32-unknown-unknown
python3 tools/package.py --output target/candidate
python3 tools/test_installer.py
```

Use `py -3` for Python on Windows. Review native output at desktop and narrow
sizes in an isolated graphical session. `pirogue --qa-shot target/check.png
--size 1280x800` writes one new PNG. Combine it with `--open`, `--split`,
`--apps` or `--room` as appropriate. Use a distinct name for each capture.
The terminal launches real programs. Use a disposable working directory and
isolated configuration. Add `--qa-overlay commands` or `--qa-overlay themes`
to capture an open palette. Verify actual output, interactions and focus behavior.
Keep private evidence under `target/`.

For a suite, keep each release's `.sha256` next to its archive. Review both
archives independently. Run `python3 tools/installer.py PIROGUE_ARCHIVE HOGWATCH_ARCHIVE
--output target/setup`. On Windows use `py -3` and WiX Toolset 5, optionally
with `--wix PATH_TO_WIX_EXE`. No builder dependencies are installed on user machines.
Only use `--local-pair` with trusted local Windows binaries and their matching
sensor helper. That private MSI must stay out of distribution. Test upgrades,
uninstall, stale command registrations and PATH preservation in a disposable
account or an isolated package namespace before installing on a working host.

Opt-in tests require extra resources. Select each explicitly.

- With ripgrep and fd on PATH, `python3 tools/check_search.py target/release/piro`
  compares file names and line positions in disposable fixtures. On Windows,
  run `py -3 tools/check_search.py target/release/piro.exe`. Pass the extracted
  CLI path to check a release archive.
- `cargo test --locked --bin pirogue hidden_frame_routes_native_hits -- --ignored`
  verifies Windows hit targets using a private hidden window.
- `py -3 tools/check_restart.py target/debug` restarts a two-window
  workbench on an isolated desktop. It checks that every shell keeps its
  process ID, that windows return to their places, that the launch lock is
  never free and that routing moves to the new process.
  `--qa-overlay restart` captures the build prompt.
- `py -3 tools/check_windows.py target/debug` exercises native Windows tab
  routing, transfers in both directions and closing minimized windows. It
  creates an isolated desktop, verifies all window handles and never switches
  the input desktop.
- On Windows, `py -3 tools/check_console.py target/debug` verifies the desktop
  CLI in an isolated hidden console and sends Ctrl+C only after checking that
  every attached process belongs to that test.
- `cargo test --locked --bin pirogue desktop_pty_moves -- --ignored` uses
  `PIROGUE_TEST_CLI` to verify continuity of a real shell, its saved output
  and its process ID after a move. Also try dragging between two windows
  launched from one installation, then starting `pirogue` in the moved tab.
- `cargo test --locked --bin pirogue desktop_pty_interactions -- --ignored`
  uses a trusted absolute `PIROGUE_TEST_CLI` path to exercise paste, drag-and-drop,
  selection, copy, scrolling and resizing in a private egui context.
  Run `cargo test --locked --bin pirogue desktop_pty_image -- --ignored`
  with the same CLI for a quoted PNG, preview, cleanup and focus checks.
  `desktop_pty_compose` checks that the composer keeps keys from the program,
  inserts without pressing Enter and returns focus. Capture it with
  `--qa-overlay compose`.
  These tests use an owned fixture. Never overwrite a user's clipboard for
  QA. Use a private display server or an isolated Windows window station
  when exercising OS clipboard providers. A second Windows desktop alone
  shares its window station's clipboard.
- `cargo test --locked --test pty real_dashboard -- --ignored` needs
  `HOGWATCH_TEST_BIN` set to a trusted local Hogwatch TUI executable and
  an isolated local app-data or XDG configuration directory.
- `cargo test --locked --lib preview:: -- --ignored` needs a disposable
  two-page PDF in `PIROGUE_TEST_PDF` and a three-second 1920×1080, 30 fps
  test video in `PIROGUE_TEST_VIDEO`, plus compatible FFmpeg and ffprobe.
- The optional Windows recycling test moves and restores one newly created
  test file using the real Recycle Bin. Only run it on a local volume that
  supports recycling. Never empty the Recycle Bin as part of a test.
