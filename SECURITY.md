# Security and trust boundaries

Pirogue is an interactive development tool. Run it as a normal user, from a
directory that other users cannot modify. Treat both programs, selected shell,
PATH entries, optional companion tools and their parent folders as trusted code.
Compare the archive checksum with a separately trusted copy. A checksum alone
cannot verify who produced the download.

Release files carry no developer signature. Mac bundles are ad hoc signed only,
without Developer ID or notarization, and the Windows and Linux archives and the
suite installer are unsigned. The `.sha256` digest detects corruption, not
tampering.

## Terminal

- A shell has the privileges, network access, credentials and filesystem access
  of its user. Inspect commands before running them. Use argument arrays when
  invoking `piro` programmatically. Never interpolate search hits, filenames,
  package names or agent tasks into a script.
- On macOS, opening the desktop from Finder, the Dock or `open` runs your
  login shell once, interactively, to read PATH. Its startup files run with
  your privileges. Pirogue discards their other output. Once PATH arrives, or
  after four seconds, it stops the shell and anything the startup files left
  running in its process group. Set `PIROGUE_LOGIN_PATH=0` to skip it.
- The default shell keeps history in process memory for the current session.
  A leading space skips Piro's history. Terminal scrollback, process arguments
  and a program's own history or logs can still contain that command.
- A program can replace the clipboard with OSC 52 (up to 1 MiB) only within
  three seconds of input it received in its own tab: a click or drag it
  captured, or a key press while it fills the screen. That's how a terminal
  app copies its own selection. Output that arrives on its own, such as a file
  printed with `cat` or a background job, can't change the clipboard. Neither
  can the Enter that started it, because a shell prompt doesn't fill the
  screen. Dedicated Hogwatch tabs block OSC 52 clipboard writes.
- A program can read the clipboard only when you allow it, once per request.
  Pirogue asks in the tab and answers a denial or an expired request with
  empty text. Hogwatch tabs refuse reads without asking. The clipboard can
  hold passwords and tokens, and anything in the tab can ask, a remote host
  included.
- Pass `--no-osc52` (or set `terminal.osc52` to `0` in `desktop/state-v1.txt`)
  to disable OSC 52 clipboard writes and reads completely.
- The status bar reports every clipboard write and read, accepted or not.
  Manual pastes and allowed clipboard reads are limited to 64 MiB each; OSC 52
  program writes are limited to 1 MiB. Pasting multiple lines requires review.
  A program can still interpret any individual key, pasted character or mouse
  gesture as an action. Pasting is disabled in dedicated Hogwatch tabs.
- Protect screenshots, clipboard contents, command output and machine-readable
  reports. They can contain real paths, file contents, usage histories and
  machine activity. Terminal output can also present misleading text.

## Web links and other apps

- Ctrl+click (Cmd+click on a Mac) or the context menu opens a link from terminal
  output in your default browser. Pirogue accepts only `http` and `https`
  addresses with a host, and opens none by itself. The text of an OSC 8 link can
  differ from its target. Read the site in the tooltip or menu first.
- **Open** and **Open with…** in Files hand a file to another app, which runs with
  your privileges. Pirogue refuses links, folders and types known to run code.
  That list is a best effort. Older Office files (`.doc`, `.xls`), web pages and
  project files still open and can carry active content, so the app's own
  protections apply. Use **Show in Explorer** for a file you don't trust.

## Restart on Windows

- **Restart Pirogue** hands live terminals, their screens and scrollback to a
  process that Pirogue started, over that process's own input and output. The
  launch socket never carries them.
- **Another build…** runs the `pirogue.exe` and `piro.exe` you name with every live
  session. Pirogue does not check who made them. It copies both to
  `%LOCALAPPDATA%\Pirogue\builds` and runs the copy. Choose only a folder
  you trust, and one that other users cannot modify.

## Local previews

Preview only files you are comfortable processing locally. File size, parser and
rendering limits reduce resource use. A PDF worker runs under a Windows Job
Object or Unix resource limits. Those limits constrain resource consumption
and do not provide a privilege boundary. Other formats may be parsed in the
application process. The application does not need an Office installation or
execute document macros.

Use current builds of FFmpeg and ffprobe from a trusted source. The optional
video decoder gets a local input handle and a restricted protocol selection.
An external decoder is still a native process with the user's permissions.
Do not point `PIROGUE_MEDIA_DIR` or `PIROGUE_HOGWATCH_TUI` into a download,
temporary directory or untrusted checkout.

## File operations and apps

- Scanning and preview do not authorize cleanup. Keep backups. Close programs
  using the selected files. Check every path, size and recovery destination.
  Cache and temporary locations can contain drafts and work in progress.
- Cleanup tracks individual files and rejects links and identity changes.
  Avoid concurrently modified or hostile directory trees. A scan cannot freeze
  a live filesystem or prove that no other process needs a file.
- Windows recycling can be refused. Separate Pirogue Recovery is local,
  same-volume storage and is not a backup. Restore requires an available
  original destination. Purging a saved copy permanently removes it. On
  Linux or macOS use the desktop Trash to manage the moved files.
- Package history is evidence with gaps. Never infer that an application is
  safe to remove solely from an unknown launch date or its reported size.
  Confirm the publisher, package, scope and dependency changes in the platform
  tool. System packages can affect other users.

## Windows and agent lanes

The desktop accepts a bounded set of launch options over a local socket. The
host and launcher check the operating system's peer identity. A terminal's
routing hint cannot authorize a request. User-supplied programs, argument
lists, environment overrides, paste events and worker protocols stay outside
the launch protocol. Use `--standalone` for a separate host. A PTY moves
between windows in one process and its contents never cross the launch socket.

Local lane definitions contain working directories and optional exact resume
IDs. Treat them like shell history. Keep them out of repositories and bug
reports. They are stored in the current user's profile without application-level
encryption. Labels and workspace names still appear in status reports. A local
signal indicates what a cooperating process reported. Never use it as proof
of job completion, ownership or available capacity.

## Reporting a problem

Report security issues privately via
[GitHub Security Advisories](https://github.com/swamp-soft/pirogue/security/advisories/new)
with the platform, version, reproduction steps and a synthetic fixture where
possible. Remove user names, host names, paths, command lines, document data
and credentials. Do not upload a dump or real application inventory to a public
issue.
