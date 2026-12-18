<p align="center">
  <img src="resources/pirogue.png" width="88" height="88" alt="">
</p>

<h1 align="center">Pirogue</h1>

<p align="center">
  <strong>A terminal for the work you keep running.</strong><br>
  Native Rust desktop &nbsp; · &nbsp; Piro shell &nbsp; · &nbsp; Local CLI
</p>

<div align="center">

[Install](docs/START.md) · [Tabs](docs/SESSIONS.md) · [Lanes](docs/LANES.md) · [Themes](themes/README.md) · [Reference](docs/REFERENCE.md)

</div>

Name a build, give it a color, and drag its tab to your second monitor while it runs. Open **Lanes** to see which session needs you. Search the worktree, preview a PDF or find what filled the disk without leaving the window.

<p align="center">
  <img src="docs/images/terminal.png" width="900" alt="A terminal tab named Tests showing a finished test run">
</p>

<p align="center"><sub>Screenshots use example data.</sub></p>

## What's inside

| | |
| --- | --- |
| **Terminal** | Tabs, split panes and several windows. A tab keeps running as you move it between them. Ctrl+click a file path in a program's output to open it. |
| **Lanes** | Saved workspaces for agents and shells, with a resume ID, progress signals and live resource use from Hogwatch. |
| **Files** | Previews for Markdown, source, Word, ODT and RTF text, PDF, images, 3D models and silent video. |
| **Search** | Full-text search with regular expressions and ignore rules. |
| **Storage** | A treemap of any folder, with largest files, old files and duplicates. Cleanup shows every file first and moves it to the Recycle Bin, Trash or Pirogue Recovery, where you can restore it. |
| **Apps** | Installed apps by reported and measured size, with install, update and last-use dates where the system records them. |
| **Screenshots** | Paste one into Claude Code, Codex or agy. A plain shell gets a path to the image. |
| **Copy over SSH** | Remote programs can copy to your clipboard with OSC 52, only just after you use them. Reading the clipboard asks first. |
| **Piro shell** | A small shell with history search, pipelines and `cd hog` jumps to folders you've visited. Your own shell works too. |
| **Themes** | Nine built-in palettes, eight of them shared with Hogwatch, plus your own `.ini` files and OLED pixel shifting. |

<p align="center">
  <img src="docs/images/files.png" width="49%" alt="Files with a formatted Markdown preview">
  <img src="docs/images/search.png" width="49%" alt="Search results for cart_total across a project">
</p>

<p align="center">
  <img src="docs/images/storage.png" width="49%" alt="Storage treemap of a project folder">
  <img src="docs/images/lanes.png" width="49%" alt="Lanes with four saved workspaces and their resource budgets">
</p>

## First run

**[Install for Windows, Linux or Mac](docs/START.md)** from [GitHub Releases](https://github.com/swamp-soft/pirogue/releases) or compile the locked source. macOS releases include separate Apple Silicon and Intel builds. Pirogue leaves your default shell alone.

With both commands on your path, try this from a project folder.

```sh
pirogue --title "Build" --tab-color 63B8A5
```

At the Piro prompt, run these one at a time.

```sh
pwd
piro find README . --limit 5
pirogue --title "Review" --tab-color EFA55C
```

**Review** opens next to **Build**. Press **Ctrl+Shift+N** for another window, then drag the tab onto its tab strip. On a Mac, **⌘N** also opens a window. Right-click a tab to rename it, change its color or move it by name.

## Choose a command

| Run | Use it for |
| --- | --- |
| `pirogue` | Open the desktop or add a tab to the current workbench. |
| `piro shell` | Run Piro in a terminal you already use. Type `help` to explore. |
| `piro --help` | Find commands for search, storage, apps and automation. |
| `pirogue --lanes` | Review saved workspaces and live sessions. |
| `piro lane guide` | Print a handoff message for an agent in another terminal. |

## Find your way around

| I want to… | Start here |
| --- | --- |
| Resume an agent and keep its working directory | [Save a lane, verify the session and signal progress](docs/LANES.md) |
| Paste a screenshot into Piro, Claude, Codex or agy | [Clipboard behavior and shortcuts](docs/SESSIONS.md) |
| Split panes or move a shell between monitors | [Tabs, windows and close review](docs/SESSIONS.md) |
| Try OLED pixel shifting or make one palette for both apps | [Theme guide and template](themes/README.md) |
| Search files, preview media or compare app sizes | [Desktop and CLI reference](docs/REFERENCE.md) |
| Review cache cleanup or restore a file | [Cleanup and recovery](docs/REFERENCE.md#cleanup-and-recovery) · [Safety model](SECURITY.md) |

**Running a long job?** Closing a live terminal can stop its processes. Pirogue asks before disconnecting. Keep unattended jobs in a supervisor your workflow trusts. Moving a tab within a workbench keeps the original process running.

## How fast it is

Measured on an Apple M3 Pro.

| Task | Pirogue | Compared with |
| --- | --- | --- |
| Search 6,144 small files | `piro grep` 49 ms | ripgrep 49 ms |
| Search 128 MiB | `piro grep` 10 ms | ripgrep 9 ms |
| Size a folder of 162,306 files | `piro disk` 0.35 s | `du -sk` 0.52 s |

To repeat the search test, run `python3 tools/bench.py PATH_TO_PIRO --compare` from the source folder.

## Build from source

```sh
cargo build --locked --release --bins
```

Both programs land in `target/release`. [Build prerequisites](docs/START.md) cover all three platforms. Read [CONTRIBUTING.md](CONTRIBUTING.md) and the [contributor guide](AGENTS.md) for module boundaries, safety checks and optional live terminal tests, and [SECURITY.md](SECURITY.md) for the security model and vulnerability reporting.

Dual-licensed under [MIT](LICENSE-MIT) or [Apache-2.0](LICENSE-APACHE).
