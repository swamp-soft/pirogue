# Start with Pirogue

[Home](../README.md) · [Mac](#mac) · [Windows](#windows) · [Linux](#linux) · [Upgrading](#upgrading) · [Build from source](#build-from-source)

Each build gives you two programs. **`pirogue`** opens the desktop. **`piro`** runs the shell and command-line tools. Keep them together.

## Choose a download

Download the archive for your platform and its matching `.sha256` file from [GitHub Releases](https://github.com/swamp-soft/pirogue/releases), or use the [source build](#build-from-source).

| Machine | Release archive |
| --- | --- |
| Mac with Apple Silicon | `pirogue-v<version>-aarch64-apple-darwin.zip` |
| Intel Mac | `pirogue-v<version>-x86_64-apple-darwin.zip` |
| Windows x64 | `pirogue-v<version>-x86_64-pc-windows-msvc.zip` |
| Linux x86-64 | `pirogue-v<version>-x86_64-unknown-linux-gnu.tar.gz` |

Place the release archive and its `.sha256` file in the same folder. In each command block, change `VERSION` to the release you downloaded, then run the commands there. Compare the digest before extracting. A checksum detects corruption. Use a build from a source you trust.

## Mac

Check **Apple menu → About This Mac** for the chip. In Terminal, choose the matching archive. The example uses Apple Silicon. For Intel replace `aarch64` with `x86_64`.

```sh
VERSION=0.3.1 # Change to the downloaded release.
archive="pirogue-v${VERSION}-aarch64-apple-darwin.zip"
shasum -a 256 -c "$archive.sha256" && ditto -x -k "$archive" pirogue-preview
```

Confirm the checksum printed **OK**. In Finder, drag **Pirogue.app** from the extracted folder into **Applications** or **Applications** under your home folder. Put both apps together there for Pirogue to find Hogwatch. Keep the command-line tool inside its bundle.

Release bundles are **ad hoc signed** without a Developer ID signature or Apple notarization, so macOS blocks the first launch of a downloaded copy. Once the checksum matches:

1. Open **Pirogue** from Finder and dismiss the warning.
2. Go to **System Settings → Privacy & Security** and choose **Open Anyway** beside the message about Pirogue. The button stays for about an hour after the blocked launch.
3. Confirm with your password.

This allows Pirogue only. Leave Gatekeeper on for everything else. To avoid the step, use the [source build](#build-from-source).

To try the bundle in this terminal, set `app` to the location you chose. For a per-user installation start with `app="$HOME/Applications/Pirogue.app"`.

```sh
app="/Applications/Pirogue.app"
codesign --verify --deep --strict "$app"
export PATH="$app/Contents/MacOS:$PATH"
pirogue --version
piro --version
piro shell -c "echo ready"
```

The PATH change lasts for this shell. Launch **Pirogue** from Finder to try the desktop.

### First workflow on a Mac

1. Run `pirogue --cwd . --title "Project"` in a trusted project folder. At the prompt, check `pwd`.
2. Press **⌘T** for another tab, then **⌘N** for a second window. Drag a tab onto the other tab strip and check `pwd` again.
3. Open **Lanes**, save a Piro lane, then launch it from its review. Try `piro lane status --json` inside the lane.
4. For the system shell, run `pirogue --profile system`. This uses interactive Zsh. When you open the desktop from Finder or the Dock, Pirogue reads PATH from your login shell once, so tabs find the programs your shell profile adds.

## Windows

For a portable setup, use PowerShell in the download folder. Extract into an empty directory.

```powershell
$VERSION = '0.3.1' # Change to the downloaded release.
$zip = "pirogue-v${VERSION}-x86_64-pc-windows-msvc.zip"
$expected = (Get-Content -LiteralPath "$zip.sha256" -Raw).Split(' ')[0]
if ((Get-FileHash -Algorithm SHA256 -LiteralPath $zip).Hash -ne $expected) { throw 'Digest mismatch' }
Expand-Archive -LiteralPath $zip -DestinationPath .\pirogue-preview
Set-Location .\pirogue-preview
.\piro.exe --version
.\pirogue.exe
```

If you have the optional suite MSI, close the suite after your jobs finish, then install as your normal user. Open **Pirogue** from Start. A fresh terminal picks up the single user PATH entry. [Installer and removal details](REFERENCE.md#install-pirogue-and-hogwatch).

## Linux

Use a glibc-based x86-64 distribution. The desktop needs OpenGL and X11 or Wayland. Use `piro shell` on a headless machine.

```sh
VERSION=0.3.1 # Change to the downloaded release.
archive="pirogue-v${VERSION}-x86_64-unknown-linux-gnu.tar.gz"
sha256sum -c "$archive.sha256" && mkdir pirogue-preview && tar xzf "$archive" -C pirogue-preview
cd pirogue-preview
./piro --version
./piro shell
```

From a graphical session, run `./pirogue`. The separate [suite installer](REFERENCE.md#install-pirogue-and-hogwatch) can install both apps under your user account.

## Upgrading

Quit every running Pirogue and `piro` before replacing the files, then start the new version. 0.3.0 changed how lane and window locks are held on macOS and Linux, and on Linux the old and new lock kinds do not see each other, so quit every older copy after updating.

If a launch says the open instance is busy, complete its dialog and retry, or pass `--standalone` for a separate host. If a checksum check fails, download the archive and its `.sha256` file again from the same release.

## Build from source

Use a current stable Rust toolchain with Cargo (Rust 1.95 or newer). Start at the repository root with the checked-in lockfile.

| System | Build tools |
| --- | --- |
| macOS | Xcode Command Line Tools and a native Rust toolchain |
| Windows | Visual Studio x64 C++ build tools, Windows SDK and Rust MSVC |
| Linux | C compiler, linker, `pkg-config`, and OpenGL/X11/Wayland headers (`libgl-dev`, `libx11-dev`, `libwayland-dev`, `libxkbcommon-dev`) |

```sh
cargo test --locked --all-targets
cargo build --locked --release --bins
```

Launch `./target/release/pirogue` on Mac or Linux, or `.\target\release\pirogue.exe` on Windows. Replace `pirogue` with `piro` for the command-line program.

To build the native archive locally with Python 3.10 or newer, run `python3 tools/package.py --output dist/candidate`. On Windows use `py -3` in place of `python3`. The packaging check runs both programs and writes the archive with its digest.
