# Pirogue reference

[Home](../README.md) · [First run](START.md) · [Tabs and windows](SESSIONS.md) · [Agent lanes](LANES.md) · [Themes](../themes/README.md)

[Installer](#install-pirogue-and-hogwatch) · [Shell](#portable-first-run) · [Shortcuts](#working-in-the-desktop) · [Screenshots](#pasting-a-screenshot) · [Viewers](#files-and-previews) · [CLI](#cli-for-scripts) · [Cleanup](#cleanup-and-recovery)

## Install Pirogue and Hogwatch

This section covers the optional Windows and Linux suite installers. For standalone downloads and Mac bundles, see [First run](START.md).

Use trusted packages and compare the SHA-256 digest before running a setup file.
Release installers are currently unsigned. The standard installer includes both desktops and
both console programs. It does not install drivers or an elevated provider.

**Windows x64.** Run the suite MSI as your normal account. Open Pirogue or Hogwatch
from Start, or start a fresh terminal. The installation uses one user PATH entry,
`%LOCALAPPDATA%\Programs\Pirogue\bin`. Existing terminal processes may still have
the previous PATH. The Start menu also includes Piro shell, Hogwatch TUI,
Situation Room and Agent queue. Close the suite before upgrading. Use
**Settings → Apps → Installed apps → Pirogue + Hogwatch** to uninstall.

**Linux x86-64.** Extract the suite tarball. In `pirogue-install`, run
`sha256sum -c SHA256SUMS` and `./install.py` with Python 3.10 or newer.
Use your normal account. The installer adds four links in `~/.local/bin`
and six desktop launchers. If needed, run `export PATH="$HOME/.local/bin:$PATH"`
in the shell. Run `./install.py --check` to verify the installation or
`./install.py --uninstall` to remove it. The installed script is also available
at `${XDG_DATA_HOME:-$HOME/.local/share}/pirogue-suite/current/install.py`.
Reinstall from a newer package to switch the four programs together.

Neither installer edits shell profiles. Removal leaves personal settings,
Hogwatch queue data and Pirogue recovery files in place.

```sh
pirogue                   # Workbench
piro shell                # Interactive shell in the current terminal
hogwatch                  # Desktop dashboard
hogwatch-tui --agents     # Bounded, read-only agent report
```

## Portable first run

On Windows, extract the ZIP, then double-click `pirogue.exe`. In an existing terminal you
can also use the following commands from the extracted directory.

```powershell
.\pirogue.exe --version
.\pirogue.exe --theme bayou
.\piro.exe --help
.\piro.exe shell
```

On Linux, extract the tarball and keep the executable permissions. The GUI needs a
desktop with OpenGL and X11 or Wayland. The CLI and shell also work over SSH.

```sh
./pirogue --theme bayou
./piro --help
./piro shell
```

Run `help` inside the shell. Try `ls`, `pwd`, `grep TODO .` or `disk . --top 10`.
Use Tab for path completion and Ctrl+R to search up to 1,000 commands from
this session. A leading space keeps a command out of Piro's history. Other
programs and terminal scrollback can still retain the input.
`cd -` returns to the previous folder. Ctrl+D or `exit` closes the shell.
Ctrl+Left and Ctrl+Right move by word. Ctrl+W or Alt+Backspace deletes the
word before the cursor, and Alt+D the word after it. Ctrl+Backspace and
Ctrl+Delete also delete a word, except that most macOS and Linux terminals
send Ctrl+Backspace as Ctrl+H, a plain backspace. On Windows a Pirogue tab
sends Ctrl+H as Ctrl+Backspace, so it deletes a word too. Ctrl+U and Ctrl+K delete
to the start or end of the line. To select and rewrite longer text with the
mouse, use the [composer](#composing-input) in the desktop.

The prompt remembers the folders you enter with `cd`. When the words after
`cd` do not name a folder, Piro goes to the remembered folder whose path
contains them in order. Try `cd hog` or `cd work api`. The last word must
end in the folder's own name. Frequent and recent visits rank first. A
real folder always wins, and a path written out, such as `./api`, `../api`,
`~/api` or `/srv/api`, is always taken literally. `piro shell -c` never uses
the list, and a command that starts with a space is not remembered. The list
is a private text file, `shell/folders-v1.tsv`, under `%LOCALAPPDATA%\Pirogue`
on Windows or `~/.local/state/pirogue` elsewhere. Delete it to forget, or set
`PIROGUE_REMEMBER_FOLDERS=0` to turn the feature off. If zoxide is installed,
Piro also reads its folder list and never changes it.

The shell passes arguments directly to programs. It supports quotes, `|` pipelines and
`&&` for success-dependent steps. Backslashes are literal. Double a quote inside a
quoted argument to insert it. For example, `echo 'it''s ready' | cat -` prints one line.
Use `piro shell -c "echo ready"` to run a command noninteractively. The language omits
substitution, redirection, scripting and background job control. Select Command Prompt
on Windows, Bash on Linux or Zsh on macOS with `pirogue --profile system`. Use `-e PROGRAM [ARG...]`
last to launch a specific program. Never pass untrusted input to `-c`.

A pipeline reports its last program's status. A nonzero status stops the
next `&&` step and appears in brackets at the prompt. Ctrl+C in the shell
shows `[130]`. Programs that handle interrupts can return their own status.
Windows maps the Ctrl+C exit status to 130 and other exit values outside
0–255 to 255. On Linux and macOS a terminating signal maps to 128 plus its number.

On Windows, `.\tool.v2` can launch `.\tool.v2.exe`. A batch file needs
an explicit interpreter. For example, use `cmd /d /c npm --version` for a
trusted npm shim. Command Prompt applies its own quoting and expansion rules.
If Windows x64 only has the npm launcher for `codex`, Piro also checks for
the native Codex executable in the adjacent platform package. It runs that
executable directly. A native program already on PATH takes precedence.

## Working in the desktop

Window controls share the navigation bar. Drag the logo, title or empty space
between navigation and Commands to move the window. Double-click there to
maximize or restore. The page icons stay in the same positions when a narrow
window shows the selected page in the title. Use `pirogue --native-frame`
to let the system supply the title bar and borders instead.

On macOS, Finder, the Dock and `open` start apps with a minimal PATH. When
opened that way, Pirogue runs your login shell (`$SHELL`, or `/bin/zsh`) once
as `-l -i -c`, reads its PATH and uses it for every tab. Entries only the
launch PATH had follow it, and relative entries are dropped. If the shell
prints no usable PATH or takes more than four seconds, Pirogue keeps the
launch PATH. Starting `pirogue` from a terminal keeps that terminal's PATH.
A launch that opens its tab in a running Pirogue gets that Pirogue's PATH,
like every forwarded tab. Set `PIROGUE_LOGIN_PATH=0` in the launch
environment to turn the import off.

Use **+** beside the tabs to open a shell. Click **×** on a tab or middle-click
the tab to request closing it. The upper-right **×** and Alt+F4 request
closing the whole window. Pirogue lists live sessions on any page before
disconnecting them. **Keep open** or Esc cancels. Wait for a running
storage operation to finish before closing the app.

Give important work a label, for example `pirogue --title "Nightly build"`
or `pirogue --title "Build tests" -e cargo test`. Put `--title` before `-e`.
The label names the new tab. When you create a window it also names the window in the system switcher.
The close dialog takes a snapshot of program names and process IDs when
it opens. Shells can have work of their own, even if no child appears.
Confirmation covers normal close requests in Pirogue. It cannot keep a job
alive after a forced termination or protect sessions in other applications.

File paths in any program's output, including agent tool lines such as
`Update(src\main.rs)`, are underlined on hover when they exist. Relative paths
are resolved against the folder of the program the tab is running (an agent or
the shell), then the tab's starting folder. On a Mac, they resolve against the
tab's starting folder only. Ctrl+click (Cmd+click on a Mac) opens files in the
Files viewer and folders in Files. Web addresses that start with `http://` or
`https://` are underlined too, and Ctrl+click opens them in your default browser.
Right-click one for **Open link** or **Copy link address**. Links never run
anything; network paths, other URL schemes and links to files are ignored.

| Shortcut | Action |
| --- | --- |
| Ctrl+Shift+P | Search commands, themes and optional Hogwatch views. On Windows it also offers [Restart Pirogue](SESSIONS.md#restart-without-closing-tabs) |
| Ctrl+Shift+1 through 6 | Terminal, Files, Search, Storage, Apps, Lanes |
| Ctrl+Shift+N | Open a window in the same workbench |
| Ctrl+Shift+R | Name, color or move the active tab |
| Ctrl+Shift+L | Open Lanes |
| Ctrl+Shift+T / Ctrl+Shift+W | Open a tab or request to close the current tab |
| Ctrl+Tab / Ctrl+Shift+Tab | Next or previous tab |
| Ctrl+Shift+D / Ctrl+Shift+E | Toggle side-by-side or stacked panes. Drag the divider to resize |
| Ctrl+Shift+C / Ctrl+Insert | Copy the terminal selection, even after a program redrew the screen under it. Never interrupts |
| Ctrl+C | Copy while text is highlighted, otherwise interrupt the program. Copying clears the highlight |
| Ctrl+V / Ctrl+Shift+V / Shift+Insert | Paste text, a screenshot or (on Windows) copied files and folders. Multiline input opens a review |
| Ctrl+Shift+I | Use the image when the clipboard offers both text and an image |
| Ctrl+Shift+A | Select terminal contents including scrollback |
| Ctrl+Shift+Enter | [Compose](#composing-input) input in a text editor, starting from the highlighted text |
| Shift+Enter | Start a new line in programs with multiline input, such as Claude Code, Codex and PowerShell on Windows |
| Shift+drag | Select text while a terminal application captures the mouse |
| Ctrl+click a path (Cmd+click on a Mac) | Open the file or folder in Files, at its line when the text ends in `:LINE` |
| Ctrl+click a web address (Cmd+click on a Mac) | Open an `http` or `https` address in your default browser |
| Shift+Page Up / Page Down | Scroll one page |
| Ctrl+plus / minus / 0 | Increase, decrease or reset terminal text size |
| Ctrl+L / Ctrl+R in Files | Edit the folder path or refresh |
| Click / double-click or Enter in Files | Select an entry / open it. A folder's chevron also opens it |
| Ctrl+click / Shift+click / Ctrl+A in Files (Cmd on a Mac) | Add or remove one entry, select a range, select every shown entry. Shift+arrows extend; Home, End and Page Up / Down move |
| Delete in Files (Cmd+Delete on a Mac) | Review moving the selected files to the Recycle Bin or Trash. Folders and links are listed as skipped |
| F11 in a preview | Toggle the file list |

The desktop uses native PTYs with up to 16 tabs and 6,000 lines of scrollback per tab.
Files keeps a selection by name, so sorting, filtering or showing hidden entries keeps the
same files selected; entries a filter hides are dropped from it. Delete or **Move to Recycle
Bin…** opens the same review as Storage: each file's identity is checked again, the list and
destination are shown, and nothing moves until **Move files**. Folders cannot be moved from
Files yet. Drag a file to a shell to insert its path without pressing Enter. Drop a file on another
workspace to inspect it. You can also drag a file from the browser to the Terminal tab.

An app that captures the mouse can select text itself. Claude Code's full-screen view
copies its selection when you finish a drag, also over SSH, and `/copy` works there too.
Pirogue accepts a program's clipboard write (up to 1 MiB) only within three seconds of input the program
received: a click or drag it captured, or a key press while it fills the screen. A program
that asks to read the clipboard waits for you to choose **Allow once** or **Deny** in its
tab; an unanswered read expires with an empty reply. Dedicated Hogwatch tabs block both
clipboard writes and reads. Pass `--no-osc52` (or set `terminal.osc52` to `0` in
`desktop\state-v1.txt`) to disable OSC 52 clipboard writes and reads completely. On Windows,
the console host passes clipboard writes through but not reads, so programs there can copy
but can't ask to read. The status bar reports each write and read.
Otherwise, hold Shift to select with Pirogue. Manual pastes and allowed clipboard reads are
limited to 64 MiB each, and OSC 52 program writes are limited to 1 MiB. The paste review
shows the first 200 lines.
Pirogue starts with bayou. The list goes bayou, airceo, then the seven presets shared with Hogwatch. The logo and window icon take airceo's colors only in that theme. For OLED shift settings and custom palettes, see the [theme guide](../themes/README.md).

Themes recolor the 16 standard terminal colors. Programs such as Claude Code
also pick exact 24-bit colors of their own. To show those in the theme too,
open **Ctrl+Shift+P** and choose **Terminal / Use theme colours in every app**.
Grays then follow the theme's range from background to text, and other colors
take the hue of the closest theme color. It is off by default, and some
programs' highlights may lose contrast with it on.

### What Pirogue remembers

A new window reopens with the theme, size, position, maximized state and page
it had when Pirogue last closed. It also restores the Files folder, sort and
**Hidden** setting, the preview width, the Storage sort and view, the terminal
text size and where a new split divides the window. A remembered position is
used on Windows, and only while it is on a connected monitor. Storage reopens on its list of
volumes rather than scanning again. `--theme`, `--size`, `--cwd`, `--open`, `--no-osc52` and
any page or command option take precedence. Preferences live in
`desktop\state-v1.txt` in the Pirogue state folder (`%LOCALAPPDATA%\Pirogue` on
Windows, `~/.local/state/pirogue` on Linux and macOS). Delete the file to start
fresh. `--qa-shot` runs never read or write it.

### Pasting a screenshot

Copy a snip with **Win+Shift+S** on Windows or use the screenshot tool on
your Linux desktop or Mac. Focus the intended terminal pane and press **Ctrl+V** or **⌘V** on a Mac.
The toolbar and right-click **Paste** action work too. Pirogue leaves the
clipboard alone and never submits a prompt.

| Active program | What to expect |
| --- | --- |
| Piro, Command Prompt or Bash | A quoted temporary PNG path at the cursor. Click **Preview** to see the image in Files |
| [Claude Code](https://code.claude.com/docs/en/interactive-mode) | The app receives Alt+V on Windows or Ctrl+V on Linux and macOS |
| [Codex](https://learn.chatgpt.com/docs/image-inputs?surface=cli) or [agy](https://antigravity.google/docs/cheatsheet/) | The app receives Ctrl+V |
| A Hogwatch monitoring tab | Paste is blocked to protect management shortcuts |

Check for an attachment in the agent before submitting. It reads the original
clipboard and controls image support. For a wrapper, a remote session or a
custom keymap, hold Shift if the app captures the mouse, then right-click
and choose **Send image shortcut** or **Paste image as PNG path**. A remote
program may lack access to the local clipboard or local files.

A shell tab keeps its temporary images until it closes normally, even after
you dismiss the preview. A crash can leave `piro-clip-*.png` files in the
system temporary directory. Limits are 36 megapixels, 16,384 pixels on either
side and 32 temporary PNGs or 512 MiB per tab. Switching tabs or typing during
a pending paste cancels it.

To keep a copy, run `piro paste-image capture.png` or `paste-image capture.png`
inside Piro. The destination must be new. This also works when a different
terminal hosting `piro shell` intercepts Ctrl+V. On Linux, clipboard support
requires X11 or a compatible Wayland data-control session.

### Composing input

Programs own the line you are typing, so a terminal cannot let you select
and rewrite it with the mouse. The composer can. Press **Ctrl+Shift+Enter**
(⌘⇧Enter on a Mac) or right-click and choose **Compose…** to open a text
editor with selection, undo and several lines. On a terminal page that
shortcut opens the composer instead of reaching the program. Highlighted
terminal text starts the draft, so you can quote an error or earlier output.
Press **Ctrl+Enter** (⌘Enter) or the **Insert** button to type the text into
the program. Inserting never presses Enter, even while you hold the keys
down. Review it there, then press Enter yourself.

Esc closes the composer and keeps the draft for that tab, and a restart
carries it to the new Pirogue. If the program ends first, the draft stays
in the composer to copy, and nothing more can be inserted. Programs that
turn on bracketed paste receive several lines as one paste. Others, such
as the Piro prompt and Command Prompt, read each line break as Enter. The
composer checks the program's current mode and warns before you insert
several lines into those. The editor holds 65,536 characters. Paste larger
text into the terminal instead.

### Terminal text

The desktop includes Hangul, Hebrew and Arabic fallback fonts. The primary
terminal renders Hebrew and Arabic one word at a time, keeping arguments,
punctuation and numbers in their original columns. Alternate screens and
mouse-reporting programs control their own cell layout. Full paragraph
bidirectional layout and joined color emoji are outside this preview.
Selection and copying use the original terminal text. Chinese and Japanese
coverage depends on system fonts. On minimal Ubuntu desktops, the
`fonts-noto-cjk` package provides the Noto Sans CJK face Pirogue looks for
at startup.

Shift+Enter sends a line break instead of Enter. On Windows the program
receives a Shift+Enter key carrying a line feed. On Linux and macOS it
receives a line feed, the same as Ctrl+J. Claude Code and Codex start a new
line, and so does PowerShell on Windows. The Piro prompt and Command Prompt take one line and
ignore the key on Windows. Bash, Zsh and the Piro prompt on Linux and macOS
run the line, as Enter does.

```text
pirogue --split vertical --cwd .
pirogue --files --cwd .
pirogue --open README.md
pirogue --search --cwd . --query TODO
pirogue --storage --cwd .
pirogue --apps
```

### Files and previews

- Read Markdown, source text, hex and text extracted from DOCX, DOCM, ODT, RTF and supported
  Word 97 files. Office previews omit macros, embedded objects and page formatting.
- View PDF pages with the built-in Rust renderer. A separate local process has memory
  and time limits. Some fonts, encrypted documents or complex pages may be unavailable.
- Inspect PNG, JPEG, WebP, GIF and BMP stills. Orbit OBJ, STL and supported embedded GLB
  geometry by dragging. Shift+drag pans. The mesh viewer limits scenes to one million
  triangles and does not fetch external assets.
- Right-click an item for **Open in default app**, **Open with…** (Windows) or **Show in
  Explorer** (Finder on a Mac, the containing folder on Linux). The preview toolbar has
  **Open in default app** and **Show** buttons. Pirogue refuses programs, scripts and
  other types known to run code when opened, and it does not follow links. The check is
  a safeguard, not a sandbox: an ordinary document opens in its app, whose own
  protections apply. On Linux and macOS any file with an executable bit is refused,
  so a drive that marks every file executable, such as some exFAT or network mounts,
  cannot open files this way. There the desktop has five seconds to report a failure.
  Files does not show one that comes later.
- Local video previews are silent. Decoding requires trusted FFmpeg 7+ and ffprobe
  builds with the `fd` protocol. Put both tools in one folder and set
  `PIROGUE_MEDIA_DIR` to its absolute path if necessary. Pirogue checks the Scoop
  FFmpeg location and `C:\Program Files\ffmpeg\bin` on Windows or `/usr/bin` on Linux.
  The preview scales for the viewport, up to 60 fps for HD and 30 fps for larger
  frames. Actual throughput depends on codec, CPU, display and graphics driver.

### Hogwatch integration

The suite installer sets this up automatically. On macOS, install both app bundles together under `/Applications` or `~/Applications`. For a portable setup, extract
a trusted Hogwatch build into
`hogwatch/` beside Pirogue, put `hogwatch-tui` beside Pirogue, or set
`PIROGUE_HOGWATCH_TUI` to its absolute executable path. Include the `.exe` suffix on
Windows. Keep any paired Windows helper in the Hogwatch distribution layout.
Pirogue deliberately avoids searching the folder being inspected for a monitor.

Use the command palette or `pirogue --agent-view`, `--room`, `--hardware-view` or
`--display-view`. These tabs run the real Hogwatch TUI. The queue is shared with other
Hogwatch sessions using the same local configuration. Use F5 for agent tasks and
Tab to focus the task list. F7 opens the Situation Room. F4 reviews sensor sources.
Pasting and dropping files into dedicated monitor tabs is disabled because individual
keys can trigger actions. Open a shell tab to run `hogwatch-tui --agent-guide`.

## CLI for scripts

Examples assume the binary is on PATH. Use its trusted absolute path in automation.
Outputs can include private file names, snippets, package names and usage dates.

```text
piro grep "TODO" . -i --json
piro grep 'error|warning' . -r --jsonl --threads 4
piro find "README" . --limit 50
piro disk . --logical --top 20 --json
piro disk . --duplicates --min-kib 1024 --json
piro apps --sort size --desc --top 30 --json
piro apps editor --measure --sort gap --desc --json
piro clean --json
```

**Search.** Literal matching is the default. The desktop Search page starts with
**Match case** off; `piro grep` and `piro find` match case unless you add `-i`. Add `-r` for a regular expression, `-i`
for case folding, `--hidden` to include hidden paths, or `--no-ignore` to bypass ignore
rules. `--` ends option parsing. Each matching line produces a single hit with
one-based line and byte column. The default cap is 1,000 hits and 128 MiB per file.
`--limit` allows up to 50,000 hits and `--max-mib` changes the size cap. Lines over
2 MiB may be skipped. Worker count is adjustable with `--threads 1` through
`--threads 32`. A bounded result set can vary with parallel traversal order.

Use `--json` to inspect hits and diagnostics together. `--jsonl` writes one object
per hit after the scan. Search exit 0 indicates matches, 1 indicates no matches or
a command failure, 2 indicates invalid input and 3 indicates scan errors. Capture
stderr and check the error count, truncation and long-line totals before assuming
a complete search.

**Storage.** Use the treemap to drill into folders. Compare allocated and logical
sizes, largest files, types and old files. Hard-link aliases are counted once.
The default budget is four million entries. `--max-entries` adjusts it. Check
`root.partial` and skipped counts in `piro.disk.v1`. Permissions, sparse files,
shared blocks and live changes can make the totals differ from free-space deltas.
Duplicate detection groups sizes, samples content and hashes candidates with BLAKE3
before comparing bytes. A match never schedules removal. The desktop review lists
every file and its destination; **Move files** confirms a move to the Recycle Bin,
Trash or Pirogue Recovery, which can be undone there. Permanent removal from
Pirogue Recovery still asks for the displayed code. After a move, Storage keeps
the folder, view and filter and removes the moved files from the totals.
Sizes are approximate until you choose **Rescan**, which reads the folder again
and returns to the same folder and view.

**Apps.** Search by display name, package, version or publisher. Use `--sort` with
`name`, `publisher`, `size`, `disk`, `gap`, `first`, `updated` or `used`. Use
`--measure` for a filesystem check where supported. Measuring many results can take
time. `piro.apps.v1` keeps the reported size, measured data and difference separate.
Shared files and packages with incomplete ownership records need individual review.
The desktop identifies data sources. A dash means a date or size has no reliable
local evidence. Pirogue displays timestamps in local time and explicitly marks
any UTC fallback. Installer and package log dates keep the recorded calendar
day. In JSON, date-only evidence carries `date_only: true` and encodes that
day as midnight UTC. An update can change a registration date.

Windows uses uninstall registrations, packaged apps, available installer events,
UserAssist launch evidence and Steam records. Removal goes through a reviewed
Windows Settings, Windows Installer or Steam action. Adding an app opens a Store
search after confirmation. On Linux the inventory covers dpkg and Flatpak, with
available usage history. The supported install and removal actions stage a command
for review in the terminal. Check the package, scope and proposed changes before
pressing Enter. No arbitrary uninstall string from package metadata is executed.

## Cleanup and recovery

1. Run `piro clean` to list recognized cache and temporary locations. Check the
   actual path before choosing a folder number.
2. `piro clean 1 --days 14 --json` is an example preview. The default minimum age is
   14 days. A plan lists at most 512 individual files. Close applications that own
   the files first. Old cache files can still be valuable.
3. Only use `--review` interactively after inspecting the list and destination.
   Recheck the paths and type the displayed confirmation code. A changed or
   unsupported item can be skipped. Check the per-file outcome.
4. macOS requests Finder Trash for eligible files. Linux uses home Trash for owned files on the same filesystem. Windows requests
   the Recycle Bin and can refuse locations without recycling support. Select
   `--review --recovery` explicitly for same-volume Pirogue Recovery on Windows.
   A failed recycle does not automatically switch destinations.

On Windows the review checks for a disabled Recycle Bin on the selected drive.
If disabled, the CLI explains the available alternative before asking for a
code. In Storage choose **Pirogue Recovery** to review a separate move. A
different drive from local app data cannot use that destination. The JSON
plan includes `recycle_blocked` or `recovery_blocked` when a reason is known.
Windows can still decline a move during the final checks.

Moving files does not immediately free their space. Check the desktop Trash or
Recycle Bin to restore them. For the separate Windows recovery area, run
`piro recovery` and use `piro recovery --restore KEY` to restore one item.
`piro recovery --purge KEY` is permanent and requires confirmation. The recovery
area is under `%LOCALAPPDATA%\Pirogue\Recovery`. Keep backups and read
[SECURITY.md](../SECURITY.md) before trying cleanup on important data.

## Build and test

Use Rust 1.95 or newer and the locked dependency graph. Windows needs the x64 MSVC
build tools and Windows SDK. Linux needs a C toolchain, pkg-config, OpenGL and the
X11 or Wayland runtime libraries. On a Mac, use Xcode Command Line Tools. Build the two tools together.

```sh
cargo fmt --all -- --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked --all-targets
cargo build --locked --release --bins
python3 tools/package.py
```

The last command needs Python 3.10+ and Visual Studio tools, GNU readelf or the Mac command-line tools.
Use `py -3 tools/package.py` on Windows. It builds and checks the binaries and
writes an archive and SHA-256 file to `dist/`. Only the two Pirogue programs,
documentation and notices are included. Use `tools/bench.py PATH_TO_PIRO --compare`
for a repeatable warm-cache synthetic benchmark with optional ripgrep comparison.
Contributor checks are in `AGENTS.md` at the source repository root.
