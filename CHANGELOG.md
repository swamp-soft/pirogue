# Changelog

## Unreleased

- On Windows, copying one or more files or folders in File Explorer and pasting into a terminal inserts their quoted paths on one line, quoted for a recognized foreground shell (or, for agents and leaf programs, the tab's shell profile). Dragging files uses the same recipient check and shell quoting.

## 0.4.1 · Closing windows

- **Closing a window no longer ends the others.** On Windows with Intel graphics, closing one of several windows, for example after dragging its last tab to another one, could crash Pirogue and end every terminal.
- The tooltip of a web link names the site it opens. An address such as `https://bank.example@other.example` could pass for another site.
- Excel binary workbooks (`.xlsb`), Word wizards (`.wiz`) and Visual Studio extensions (`.vsix`) no longer open in their default app, because they can run code. **Show in Explorer** still works.
- On Windows, a tab whose program cannot start no longer freezes the window for up to five seconds.
- Not mentioned for 0.4.0: since that release, Windows terminals run on Pirogue's own ConPTY code instead of Alacritty's, which is what lets a restart keep them. Please report a tab that does not resize, close or exit as it did before.

## 0.4.0 · Restart and copy

- **Restart without closing tabs.** On Windows, **Restart Pirogue** in the command palette starts a fresh Pirogue, hands it every live terminal and closes the old one. Programs keep running with their screen, scrollback, splits and lanes, and windows return to their places and pages. **Another build…** runs a different build the same way. If the new process cannot take over, nothing moves.
- **Copying reaches the system clipboard again.** Since the egui 0.38 update, copies from terminals, Files and text fields stayed inside Pirogue. A selection also survives agent interfaces that redraw the screen, and Ctrl+C copies what you last saw highlighted instead of interrupting. On Windows the clipboard is written off the UI thread with retries, and the status bar reports the copy or names the program holding the clipboard.
- **Copy and paste keys in terminals.** Holding Ctrl+C a little too long copies and no longer goes on to interrupt the program. On Windows, programs now receive Shift+Delete and Ctrl+Shift+Delete, and a screenshot pastes as soon as you press the key in every window, not only the first.
- **Open and show files.** Files can open in their default app, with **Open with…** on Windows, or be shown in Explorer, Finder or the containing folder. Programs, scripts and other types known to run code are refused.
- **Web links.** Ctrl+click (Cmd+click on a Mac) an `http` or `https` address in a terminal to open it in your default browser. Right-click one for **Open link** or **Copy link address**. Trailing punctuation and unmatched brackets are left out. A link a program marks with OSC 8 opens its real target, which the tooltip shows first.
- **Composer.** Ctrl+Shift+Enter opens a text editor for what you are about to send to a shell or agent, with mouse selection, undo and several lines. Highlighted terminal text starts the draft. Inserting never presses Enter, and Esc keeps the draft.
- **Word editing in Piro.** Ctrl+Backspace and Ctrl+Delete delete a whole word at the Piro prompt, as Ctrl+W and Alt+Backspace do. In a Pirogue tab on Windows, Ctrl+H sends the same key as Ctrl+Backspace and deletes a word too. On macOS and Linux most terminals send Ctrl+Backspace as a plain backspace.
- On Windows, `piro lane notify` and saving lanes, folder shortcuts or desktop preferences no longer fail with "Access is denied" while another Pirogue window reads the same file.
- On Windows, a program left over from an earlier process with the same ID is no longer taken for a tab's program. It could keep an image paste from reaching an agent, name the wrong program when you close a tab, or resolve file links in the wrong folder.
- On Windows, windows behind another one keep updating while the front one is busy, for example with a program's output. They could stand still until it stopped.
- Closing a window that is minimized or behind another one, for example from the taskbar, brings it forward to ask about the programs still running in it. A minimized one could end them all without asking.
- With displays at different scales, a window reopens on the display it was closed on, and a tab dropped outside every window opens where you dropped it. They could end up somewhere else, even on another display.
- A tab dropped on a window you have just moved lands in it. It could open a window of its own instead. One dropped where a minimized window used to be no longer disappears into that window.

## 0.3.1 · Tab and Enter

- **Tab in a terminal stays in the terminal.** Pressing Tab, for example to complete a name, also moved the window's focus to the **Terminal** button. Every Enter and Space after that pressed the button and never reached the program.
- Pirogue keeps its theme's colors when the system switches between light and dark while it is open.
- A program that copies text the instant it receives your click is no longer blocked now and then.
- Updated the Windows and 3D preview libraries.
- Updated the interface library (egui 0.38). Text now goes through a maintained font engine, which replaces the unmaintained `ttf-parser`. Building from source needs Rust 1.95.

## 0.3.0 · First public release

- **airceo theme.** Graphite with neon blue and violet joins the built-in themes. bayou stays the default. Built-in theme names are lowercase and both apps list them in one order: the app's own theme, airceo, then the seven shared palettes. The logo and window icon switch to airceo's colors only in that theme.
- **Copying from terminal apps.** Apps that select text themselves, such as Claude Code's full-screen view, now copy it when you finish a drag or use `/copy`, also over SSH. Pirogue accepts a program's clipboard write only within three seconds of input that program received: a click or drag it captured, or a key press while it fills the screen.
- **Clipboard reads.** A program that asks to read the clipboard waits for **Allow once** or **Deny** in its tab. The status bar reports every clipboard write and read.
- **Larger pastes.** Manual pastes and allowed clipboard reads are limited to 64 MiB (up from 1 MiB for pastes), while OSC 52 program clipboard writes are capped at 1 MiB. Dedicated Hogwatch tabs block OSC 52 writes and reads, expired reads receive an empty reply, and `--no-osc52` disables OSC 52 altogether. Paste text is checked in one pass, and the review shows a preview of the first 200 lines, so a large paste no longer slows the window.
- **Lanes reopen reliably.** A lane closed while another tab was starting could still look open, or refuse to reopen, for a moment. On macOS and Linux, lane and window locks are now process-owned record locks, which a starting child process never holds. Quit every older Pirogue and `piro` after updating, because the two lock kinds don't see each other on Linux.
- **Terminal links.** Hover a file path in any program's output, such as Claude Code's `Update(path)` lines, and Ctrl+click it (Cmd+click on a Mac) to open it in the Files viewer: Markdown, images, renders, PDFs and source at its `:LINE`. On Windows and Linux, relative paths resolve against the running program's folder.
- **Storage keeps your place.** After a cleanup, Storage removes the moved files from the current view and totals instead of scanning everything again. Files that failed to move stay listed and selected. **Rescan** reads the folder again and returns to the same folder and view.
- **Remembered layout.** A new window reopens with the last theme, size, position (on Windows), page, Files folder and sort, Storage sort and view, preview width, terminal text size and split position. Command-line options take precedence, and `--qa-shot` captures ignore the saved state.
- **Theme colours in every app.** An opt-in command maps the 24-bit and 256-palette colours that programs choose onto the current theme.
- **Storage review.** **Move files** is a single confirmation for the Recycle Bin, Trash and Pirogue Recovery, which can all be undone. Permanent removal from Recovery still asks for the displayed code.
- **Terminal copy.** Copying dismisses the selection, so the next **Ctrl+C** interrupts the program instead of copying again.
- **Files.** A right-click highlights the row its menu acts on. The highlight stays on the same entry through a sort, a filter or **Hidden**. **Enter** straight after typing a filter opens the highlighted match instead of a row from the unfiltered list. A junction or a link to a folder opens its target.
- **Search.** The desktop page starts with **Match case** off. `piro grep` and `piro find` are unchanged.
- **Files selection.** A click selects and a double-click, **Enter** or a folder's chevron opens. **Ctrl+click**, **Shift+click**, **Shift+arrows** and **Ctrl+A** select several entries, and **Home**, **End**, **Page Up** and **Page Down** move. The selection follows the same entries through a sort, a filter or **Hidden**.
- **Delete in Files.** **Delete** or **Move to Recycle Bin…** (**Cmd+Delete** or **Move to Trash…** on a Mac) sends the selected files to Storage's review, which rechecks each file and moves nothing until confirmed. Only highlighted files are reviewed. Folders, links and special files are listed as skipped. The window stays open until a move ends.
- **Shift+Enter.** The terminal sends a line break, so Claude Code, Codex and, on Windows, PowerShell start a new line without submitting.
- **Folder shortcuts.** The Piro prompt remembers folders you enter. `cd hog` jumps to the best match when no folder has that name. A path written out, such as `./api` or `/srv/api`, is always literal, and a command that starts with a space is not remembered. It also reads an existing zoxide list. Set `PIROGUE_REMEMBER_FOLDERS=0` to turn it off.
- **Finder launches.** On macOS, the desktop opened from Finder, the Dock or `open` adopts the login shell's PATH, so tabs find programs the shell profile installs. Set `PIROGUE_LOGIN_PATH=0` to keep the launch PATH.

## 0.2.0 · Private preview

- **Tabs and windows.** Launching `pirogue` opens a tab in the current workbench. Drag a live tab across windows, tear it off, or use **Move tab**. Use `--new-window` to open another target.
- **Agent lanes.** Save a client, working folder, exact resume ID, color and advisory budget. Review the launch, track signals and read process-tree measurements from a compatible Hogwatch installation.
- **Themes.** Bayou remains the Pirogue default. Seven shared themes, a common template and OLED pixel shifting work across both apps.
- **Mac preview.** Native desktop and CLI builds for Apple Silicon and Intel include Zsh, bundle inventory and system Trash support.
- **Verification.** Private CI builds native archives with checksums. New tests exercise cross-window session continuity, local launch routing, saved lane edits and progress signals.

## 0.1.3

- Added named sessions, screenshot paste and confirmation before disconnecting live terminals.

## 0.1.2

- Integrated window controls with the desktop navigation and terminal tabs.

## 0.1.1

- Improved shell exit codes, Ctrl+C, command palette stability, text rendering and recycling diagnostics.

## 0.1.0

- Introduced the desktop terminal, Piro shell, Files, Search, Storage and Apps.
