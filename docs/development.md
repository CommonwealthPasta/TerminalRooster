# Development

## Running tests and demo data

```sh
cargo test --workspace                                   # unit + real-PTY/real-DB integration tests (including abort() crash recovery)
cargo run -p termroost-core --example seed -- /some/dir  # populate demo data (combine with TERMINALROOSTER_DATA_DIR)
```

## Architecture

The Cargo workspace contains three application crates (plus `xtask` for setup and packaging):

- **`termroost-core`** — Headless core with zero GUI dependencies. Owns application state, SQLite persistence (on a dedicated writer thread), terminals (`alacritty_terminal` over PTY / ConPTY), persistent terminal host processes (`host`), autosave, and agent detection. Front ends interact strictly through a GUI-neutral API (no `iced`, `alacritty`, or `rusqlite` types leak out):
  - `Core::open(Config)` — open or initialize the store
  - `core.state()` — read projects, tabs, panes, and tasks
  - `core.dispatch(Command)` — apply state mutations
  - `core.terminal(pane)` — get a `TerminalHandle` for input, paste, mouse, selection, resize, and `with_content` (resolved RGB cell grid)
  - `core.events()` — `async_channel` event stream passed into `core.apply_event`
  - `mcp` — the MCP server agents start (`terminalrooster mcp`, stdio) and the app's loopback `Listener`, which hands tool calls to the front end as `mcp::Call`s
- **`termroost-iced`** — Desktop GUI built on `iced` 0.14 (`terminalrooster`). Implements the terminal widget, pane grid, sidebars, file/Git views, dialogs, settings, and themes (passing terminal palettes to core via `core.set_palette`). Bundles **JetBrains Mono** and **Noto Sans Symbols 2** (SIL OFL 1.1; licenses in `crates/termroost-iced/fonts/`).
- **`termroost-tui`** — Terminal front end built on `ratatui` (`terminalrooster-tui`). Renders each terminal grid into the `ratatui` buffer and maps default/ANSI colors back to the outer terminal's palette.

## Packaging (Linux)

`.deb` and `.rpm` packages install the `terminalrooster` binary, desktop entry, icons, and AppStream metadata.

**Local builds:**

```sh
cargo install --locked cargo-deb cargo-generate-rpm   # first time only
cargo xtask package                                   # or: cargo xtask package deb / rpm
```

Packages are written to `dist/`. Locally built binaries require a glibc version at least as new as the build host—use CI builds for distribution.

**GitHub Releases:** Push a version tag matching `Cargo.toml` (e.g., `git tag v0.2.0 && git push origin v0.2.0`). The *Release packages* workflow builds on Ubuntu 22.04 for broad compatibility and attaches packages to the release (also runnable manually from the Actions tab).

**Cutting a new release:**

1. Bump `version` in `Cargo.toml`.
2. Add a `<release>` entry to `packaging/linux/io.github.Davenport_Physics.TerminalRooster.metainfo.xml` (verified during packaging).

**Icons:** Stored in `packaging/icons/`. `terminalrooster-<size>.png` are hicolor package icons (`terminalrooster-64.png` is also the window icon), and `terminalrooster.ico` is embedded in the Windows executable.

## Packaging (Windows)

The Windows installer is built with [NSIS](https://nsis.sourceforge.io) from `packaging/windows/terminalrooster.nsi`. It installs `terminalrooster.exe`, license files, Start menu and desktop shortcuts, and an **Apps** uninstaller entry.

```powershell
winget install NSIS.NSIS    # first time only (or point MAKENSIS to makensis.exe)
cargo xtask package windows
```

Output lands at `dist/TerminalRooster-<version>-x64-setup.exe`. Running `cargo xtask package` without arguments builds the Windows installer on Windows and `.deb`/`.rpm` packages on Linux. Because the installer is unsigned, Windows SmartScreen will show a warning on first run.
