# Tabs, windows and screenshots

[Home](../README.md) · [First run](START.md) · [Agent lanes](LANES.md) · [All shortcuts](REFERENCE.md#working-in-the-desktop)

## A second tab in one command

Run `pirogue` from a Pirogue terminal. The new tab appears just after the one that launched it, even if you moved that tab to another window. The launch uses the caller's working directory. Pass `--cwd` to pick a different folder.

```sh
pirogue --title "Tests" --tab-color 74B0E4
pirogue --new-window --title "Logs"
```

The second command asks for another window in the same workbench. If you run `pirogue` outside Pirogue, an ordinary launch targets the most recently active window. With no workbench running, it creates one.

| Goal | Action |
| --- | --- |
| Open a tab | **+** or **Ctrl+Shift+T**. On Mac, **⌘T** also works. |
| Open a window | **Ctrl+Shift+N**, **⌘N** on Mac, or **New window** in the profile menu |
| Change the title or accent | Right-click a tab or use **Ctrl+Shift+R**. Pick a swatch or enter six hexadecimal digits, then **Apply**. |
| Reorder | Drag the tab body along its strip. The insertion mark shows where it will land. |
| Move a running session | Drag it onto a different workbench window. You can also right-click, choose **Move tab**, then choose a window by name. |
| Tear off a tab | Drag it outside the workbench and release on the desktop, or use **Move tab → New window**. |
| Split or stack | **Ctrl+Shift+D** places panes side by side. **Ctrl+Shift+E** stacks them. Drag the divider to change the ratio. |
| Cancel a move | Press **Esc** before releasing. |

The tab keeps its running process, scrollback, working shell, color and lane. The number on a tab identifies it within that window. Its number can change after a move. The source window stays open if you move its last tab. Click **+** there or close the empty window.

### What can move together

Use the **same installation and version** at the same privilege level in the same desktop session. Open the second window with `--new-window`. An older running build, a separately launched `--standalone` instance and a different installation each own their own terminals. They cannot exchange a running process.

- `pirogue --lanes` and `pirogue --files` open the requested page. `--lane KEY` opens a review.
- `pirogue -e PROGRAM ARG...` runs in an independent instance to preserve the caller's arguments and environment. Put `-e` last. Use a normal tab and start the program there if you want to move it later.
- `--native-frame` requests system window controls. It opens a new window when the current one uses integrated controls.
- A forwarded tab uses the host's environment. If you changed PATH or environment variables for a specific build, start it from that shell or use `--standalone`.
- There is a limit of 16 tabs per window and 16 windows per workbench. Finish an open review before moving a tab. If the desktop cannot supply window positions, use **Move tab**.

**Keep important work alive.** Pirogue lists live terminals before disconnecting them. Choose **Keep open** if you are unsure. Terminal sessions cannot survive forced termination of their host. Use a separate job supervisor for work that must continue when you close the desktop.

## Restart without closing tabs

On Windows, open the command palette with **Ctrl+Shift+P** and choose **Restart Pirogue / keep sessions**. Pirogue starts a fresh copy of its program file, hands it every live terminal and then closes. The programs in your tabs keep running with the same process IDs. They do not see a disconnect, and output written during the handover appears in the new window.

Each window returns at the same position and size with its tabs, names, colors, split, text size, lanes and unsent composer drafts, and on the same page with the same Files folder, sorts and views. Screen contents, scrollback and terminal modes come along, so a full-screen program such as an editor or an agent keeps its display. Each tab keeps its clipboard setting, so `--no-osc52` still applies. Tabs whose program already ended close instead of moving. A restart is refused while one of them holds an unsent draft, so copy the draft and close the tab first.

To run a different build, choose **Restart Pirogue / another build…** and enter the full path of a folder that has `pirogue.exe` and `piro.exe` from the same build, for example a fresh `target\release`. Pirogue copies both into `%LOCALAPPDATA%\Pirogue\builds`, so the original folder stays free for the next build. It runs the copy and keeps the three most recent copies plus any build that is still in use.

- Finish open work first. If a dialog, a paste review, the composer, a program's clipboard request, a tab move or a Files cleanup is open in any window, Pirogue cancels the restart and names what to finish.
- If the new Pirogue fails to start or does not confirm within a minute, the restart is canceled and every session keeps running in the current windows. Until the current Pirogue has exited, the new one only shows the captured screens: it reads no output and sends no input, so nothing is lost if the current one resumes.
- The new Pirogue starts the sessions only once the current one has closed. If that takes a while it says so, and if the old one stays stuck it names its process. Ending that process in Task Manager is safe, because the new Pirogue already holds every session.
- The handover goes only to the process Pirogue started, over that process's own standard input and output. The launch socket never carries terminals. The new Pirogue takes over `pirogue` launches once the previous one has exited.
- While you run a copied build, a `pirogue` command from your installed copy starts a separate workbench, as with any other installation. Restart into your installed folder to return. The copy keeps using the Hogwatch that the current Pirogue found.
- A tab returns with its screen, scrollback, cursor, colors and modes. A program that draws its own screen redraws anything else, such as its scrolling region, on its next update.

## Paste a screenshot

1. Copy a screenshot to the system clipboard. On Windows, press **Win+Shift+S** and select the region.
2. Focus the receiving terminal. Use **Ctrl+V**, **⌘V** on Mac or the **Paste** tool. Use **Ctrl+Shift+I** to prefer the image on a mixed clipboard.
3. Review what appeared before pressing Enter. The paste action does not submit a message.

| Focused program | Result |
| --- | --- |
| Plain Piro shell | A quoted path to a temporary PNG. Keep this tab open while a tool reads it. |
| Recognized Claude Code, Codex or agy | The terminal forwards the client's image shortcut. The client handles the clipboard and attachment. |
| Dedicated Hogwatch tab | Paste stays disabled because the monitor treats keystrokes as actions. |

For a durable file, run `piro paste-image capture.png` with an unused filename. To troubleshoot an unknown client, inspect [clipboard behavior](REFERENCE.md#pasting-a-screenshot). An attachment still depends on client support and the session's access to the local clipboard.

## If a new window appeared unexpectedly

Run `pirogue --version` and `piro --version` inside the tab. Check that both commands point at the same installed build. On PowerShell, `Get-Command pirogue -All` lists competing copies. On a Unix shell, use `type -a pirogue`. Finish live work before replacing an older instance.

If a request times out, check the existing windows before retrying. A busy window may still be completing its previous action.
