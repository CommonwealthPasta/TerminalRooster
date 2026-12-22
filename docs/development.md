# Development

## Running tests and demo data

```sh
cargo test --workspace                                   # unit + real-PTY/real-DB integration tests (including abort() crash recovery)
cargo run -p termroost-core --example seed -- /some/dir  # populate demo data (combine with TERMINALROOSTER_DATA_DIR)
cargo run -p termroost-core --example remote -- host:~/app   # connects to an SSH host as the app does, and says what happens
```

**Scrolling in the built-in editor:** a benchmark scrolls a 30,000-line Rust file (the app's own sources, over and over) at several speeds and times each stage of a frame, as the app runs them: the wheel, the update, the view, layout, coloring, drawing, and putting the frame on screen (offscreen, read back, which a window doesn't do). It runs only when asked, and only a release build tells anything:

```sh
TR_SCROLL_BENCH=wgpu TR_SCROLL_PRESENT=1 cargo test --release -p termroost-iced --bin terminalrooster -- editor::scroll_bench --nocapture
```

`TR_SCROLL_BENCH=tiny-skia` draws in software instead (no graphics card; leave out `TR_SCROLL_PRESENT`, which is then the software drawing); `TR_SCROLL_CASES` picks among `rs-mini` (minimap on), `rs`, `txt` and `small`; `TR_SCROLL_OUT=<file>` also writes the table there.

## Architecture

The Cargo workspace contains four application crates (plus `xtask` for setup and packaging):

- **`termroost-core`** — Headless core with zero GUI dependencies. Owns application state, SQLite persistence (on a dedicated writer thread), terminals (`alacritty_terminal` over PTY / ConPTY), persistent terminal host processes (`host`), autosave, and agent detection. Front ends interact strictly through a GUI-neutral API (no `iced`, `alacritty`, or `rusqlite` types leak out):
  - `Core::open(Config)` — open or initialize the store
  - `core.state()` — read projects, tabs, panes, and tasks
  - `core.dispatch(Command)` — apply state mutations
  - `core.terminal(pane)` — get a `TerminalHandle` for input, paste, mouse, selection, resize, and `with_content` (resolved RGB cell grid)
  - `core.events()` — `async_channel` event stream passed into `core.apply_event`
  - `mcp` — the MCP server agents start (`terminalrooster mcp`, stdio) and the app's loopback `Listener`, which hands tool calls to the front end as `mcp::Call`s
- **`termroost-iced`** — Desktop GUI built on `iced` 0.14 (`terminalrooster`). Implements the terminal widget, pane grid, sidebars, file/Git views, dialogs, settings, and themes (passing terminal palettes to core via `core.set_palette`). Bundles **JetBrains Mono** and **Noto Sans Symbols 2** (SIL OFL 1.1; licenses in `crates/termroost-iced/fonts/`), and the Tokyo Night and Catppuccin code themes as their projects' `.tmTheme` files (Apache 2.0 and MIT; licenses in `crates/termroost-iced/src/editor/themes/`). The other code themes come with the `two-face` crate, as do the languages code is colored in, but for C# and Java: the crate's grammars for them are from 2019, so newer ones from Sublime Text's packages are in `crates/termroost-iced/src/editor/syntaxes/` (licenses beside them), changed where they say "Changed": C#'s for what `syntect` doesn't have, Java's for what the language has gained since. `build.rs` reads them into the form the app loads.
- **`termroost-tui`** — Terminal front end built on `ratatui` (`terminalrooster-tui`). Renders each terminal grid into the `ratatui` buffer and maps default/ANSI colors back to the outer terminal's palette.
- **`termroost-remote`** — `terminalrooster-remote`, the helper copied to [remote hosts](remote.md). It is a thin `main` around the core's `remote::serve` (and `host::serve` for each terminal there). The app programs can be the helper too (`terminalrooster remote`), which is what gets copied when there is no static build at hand.

### Remote hosts

A project's `host` names the SSH host its folder is on. The core's `remote` module runs `ssh <host>`, which starts the helper there; the module docs say how it is found and copied. One connection per host carries frames both ways (`remote::wire`): numbered requests and their JSON answers, and channels, each a byte stream to one terminal's own helper on the host (the same `host` helper as for terminals that keep running here, reached over loopback TCP there). A terminal's thread connects again whenever the connection breaks, and the helper there shows it as it is. Agent detection runs on the host and reports back through scans.

Front ends reach a project's files and git through `Core::project_machine` / `tab_machine`, a `Machine` that is this computer or the host. `git::Repo` carries its `Machine`, so its methods run git where the repository is. Requests use the connection the terminals made; they don't connect by themselves.

### The code map

`code_map` in the core (feature `code-map`, which only the app turns on) has tree-sitter read what each file defines and every name in it (`outline`, with each language's node kinds in `language`), and asks the language server of the file where each name is defined (`links`, through the editor's `lsp::client::Hub`). `tauri` joins the two sides of a Tauri app by the names of commands and events, which are only text to a server. `graph` is what came of that at one moment, `whole` all of it as a tree of parts with the uses between them, and which of those beside each other belong together, `scene` what is seen of it from one place, `find` what has some words in its name, and `commits` makes the graph of a commit without checking it out. In the app, `code_map::nest` arranges the whole project (a treemap in columns, what uses others to the left, with gaps between what doesn't belong together) and `code_map::whole` draws it; `code_map::layout` and `code_map::canvas` do so for one part at a time. A new language needs a grammar, its node kinds, and a server in `lsp::client::setup`.

Three tests do nothing unless asked: `code_map::links::tests::a_real_project` maps the project in `TR_MAP_ROOT` with its real servers and prints how it went (`TR_MAP_OUT=<file>` lists every name and what it refers to); `code_map::commits::tests::a_real_commit` compares the map made of commit `TR_MAP_REV` with what the servers say of a copy of its files in `TR_MAP_THEN`; and the app's `code_map::tests::pictures_of_a_real_project` draws the map into `TR_SHOT_DIR`.

## The helpers for remote hosts

`cargo xtask remote` builds `terminalrooster-remote` for every system Terminal Rooster can reach (Linux, Windows, and macOS, each for `x86_64` and `aarch64`) and gathers them in `target/helpers/`, where a build of the app finds them. Run it once, and again when the protocol changes. It needs [zig](https://ziglang.org) and [cargo-zigbuild](https://github.com/rust-cross/cargo-zigbuild), which bring each system's C compiler and libraries for the bundled SQLite; Rust targets that are missing it adds by itself.

```sh
brew install zig cargo-zigbuild        # Windows: winget install zig.zig; cargo install --locked cargo-zigbuild
cargo xtask remote
```

Those for macOS need Apple's SDK, so only a Mac builds all six. Elsewhere it builds the other four; copy `target/helpers/` from a Mac to the same place for the rest (`scp -r target/helpers box:TerminalRooster/target/`). On Linux without zig it builds only Linux's own, with `musl-gcc` (`musl-tools`) or clang.

The Linux ones are linked statically with musl, so they run on any 64-bit Linux, whatever its C library. The Windows ones are built with MinGW's libraries and need only what comes with Windows 10. For a host like this computer, the app can also copy the `terminalrooster-remote` next to it, or (not on Windows, where a release build has no console) itself; on Linux that needs a C library on the host at least as new as this computer's, so the static one is used where there is one. On Windows, the one a plain `cargo build` puts next to the app needs the Visual C++ runtime on the host.

A helper for another system is found by its name, `terminalrooster-remote-<linux|windows|macos>-<x86_64|aarch64>` (`.exe` for Windows), next to the app, in `../lib/terminalrooster` (the Linux packages), or in `target/helpers/`; or in that target's folder under `target/`. `TERMINALROOSTER_REMOTE_BINARY` picks the file to copy, whatever the host, and `TERMINALROOSTER_SSH` the `ssh` to run.

**In packages:** `cargo xtask package` builds the helper for its own system with that system's tools (on Windows with the C runtime linked in, into `target/remote-static/`). The others it takes from the folder `TERMINALROOSTER_HELPERS` names, where all of them have to be, or else builds as far as it can. The release workflow builds them on a Mac first.

What `ssh` is given to run on a host is run by the login shell there, whichever it is, so it is asked in one of two ways (`remote::bootstrap`): through `sh`, which every POSIX shell can start, or as `powershell -EncodedCommand …`, which cmd and PowerShell both take as it is. A host is asked the first way, and the second if its shell failed on that; once connected it has said which system it runs, and is asked the way that fits.

What a host does for the app lives in the core, where its helper has it too: `files` (listings, reading and writing, `files::moves`), `search`, and `git`. A request may open a channel for what comes as it happens (a terminal's output, a search's matches). The helper also passes two things the other way: what git and ssh ask there (`askpass`), and the tool calls of agents there (`mcp`). `remote::wire::VERSION` changes with the messages.

`tests/remote.rs` runs the protocol end to end without SSH (the core's `remote::Transport::Command` starts the helper directly). `crates/termroost-remote/tests/ssh.rs` starts the helper program itself the way a host does: it stands in for `ssh`, and runs what it is given with this computer's shells (`sh`; on Windows cmd, PowerShell, and Git's `sh` when there is one), in a home folder of its own. Neither meets a real SSH server. For SSH itself, an `sshd` of your own on a spare port, with a `~/.ssh/config`-style file passed by a small `TERMINALROOSTER_SSH` wrapper (`exec ssh -F that-file "$@"`), works with the `remote` example.

## Packaging (Linux)

`.deb` and `.rpm` packages install the `terminalrooster` binary, the helpers for remote hosts (in `/usr/lib/terminalrooster`), desktop entry, icons, and AppStream metadata.

**Local builds:**

```sh
cargo install --locked cargo-deb cargo-generate-rpm   # first time only
cargo xtask package                                   # or: cargo xtask package deb / rpm
```

Packages are written to `dist/`. Locally built binaries require a glibc version at least as new as the build host—use CI builds for distribution.

**GitHub Releases:** Push a version tag matching `Cargo.toml` (e.g., `git tag v0.2.0 && git push origin v0.2.0`). The *Release packages* workflow builds the helpers for remote hosts on a Mac, then the packages on Ubuntu 22.04 (for broad compatibility) and the Windows installer, and attaches them to the release (also runnable manually from the Actions tab). Its `helpers-start` job starts each helper once on its own system.

**Cutting a new release:**

1. Bump `version` in `Cargo.toml`.
2. Add a `<release>` entry to `packaging/linux/io.github.Davenport_Physics.TerminalRooster.metainfo.xml` (verified during packaging).

**Icons:** Stored in `packaging/icons/`. `terminalrooster-<size>.png` are hicolor package icons (`terminalrooster-64.png` is also the window icon), and `terminalrooster.ico` is embedded in the Windows executable.

## Packaging (Windows)

The Windows installer is built with [NSIS](https://nsis.sourceforge.io) from `packaging/windows/terminalrooster.nsi`. It installs `terminalrooster.exe`, the helpers for remote hosts, license files, Start menu and desktop shortcuts, and an **Apps** uninstaller entry.

```powershell
winget install NSIS.NSIS    # first time only (or point MAKENSIS to makensis.exe)
cargo xtask package windows
```

Output lands at `dist/TerminalRooster-<version>-x64-setup.exe`. Running `cargo xtask package` without arguments builds the Windows installer on Windows and `.deb`/`.rpm` packages on Linux. Because the installer is unsigned, Windows SmartScreen will show a warning on first run.
