# Browser demo

This package compiles Pirogue's own desktop sources for WebAssembly. The interface, terminal
state machine, search, storage map, previews and Piro's tools are the same code. What an
operating system would provide comes from `src/web/` instead, and all of it is invented: a small
storefront project, a list of programs, four saved lanes and their readings. The demo makes no
requests and can't see the visitor's files, programs or hardware.

It has its own manifest and lock file, so nothing here reaches the desktop build.

## Build

```sh
rustup target add wasm32-unknown-unknown
cargo install wasm-bindgen-cli --version 0.2.130 --locked
python web/build.py OUTPUT_FOLDER
```

The build also needs `wasm-opt` from [Binaryen](https://github.com/WebAssembly/binaryen).
Set `WASM_BINDGEN` or `WASM_OPT` to use a tool that isn't on `PATH`. Build with the script,
not Cargo alone: it keeps the folder names on your computer out of the published files.
The output is `pirogue.js`, `pirogue_bg.wasm` and `licenses.txt`, the third-party notices to
publish with them. A package without a reviewed license fails the build.

```js
import init, { start, show, set_theme } from "./pirogue.js";

await init();
await start(document.querySelector("canvas"), "terminal", "bayou");
show("storage"); // terminal, files, search, storage, apps or lanes
set_theme("daylight");
```

The page needs WebGL 2 and a content security policy that allows `'wasm-unsafe-eval'`.

## What differs from the app

- Every tab runs a demo shell. It has Piro's parser and its `grep`, `find`, `disk`, `apps`,
  `clean` and `lane` tools. `cargo test` and `npm run dev` replay invented output. Any other
  command says that it can't run.
- Lanes for agents open the demo shell and say which program the app would start. Their readings
  are invented.
- Files previews Markdown, source, PNG images, 3D models and binary data. Video, PDF and Office
  previews say that they need the app.
- Cleanup goes through the same review, then only changes the project in memory. Reloading the
  page restores it.
- There is one window. Window buttons, new windows, saved preferences, image paste and
  Pirogue Recovery are left out.
- The browser keeps some shortcuts for itself, such as Ctrl+Shift+T, N and W.

## Layout

| Path | Purpose |
| --- | --- |
| `../src/web/` | Files, programs, project data and the demo shell |
| `../src/ui/web.rs` | `start`, `show` and `set_theme` |
| `alacritty_terminal/` | Alacritty's terminal state machine without its native PTY and event loop, which don't compile for a browser |
| `assets/` | The example photo and 3D model, and the script that makes them |
| `fonts/` | Small subsets of Inter and Cascadia Mono, and the script that cuts them |

Modules with a `web.rs` beside them, such as `src/disk/web.rs`, replace one platform module.
Keep the versions in `Cargo.toml` and `../Cargo.toml` equal. `build.py` checks them.
