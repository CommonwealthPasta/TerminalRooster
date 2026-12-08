# Installing and running

## Linux

Run from source:

```sh
cargo xtask setup                        # first time only
cargo run --release -p termroost-iced
```

`cargo xtask setup` gets what [dictation](features.md#dictation) needs to build (whisper.cpp and the microphone): CMake, a C++ compiler, libclang, pkg-config, and the ALSA headers. It installs only what's missing, with apt, dnf, or pacman, and asks for your password through sudo. `cargo xtask setup --check` only reports.

To build `.deb` and `.rpm` packages, see [Packaging (Linux)](development.md#packaging-linux).

When launched directly from `target/`, Terminal Rooster installs a hidden desktop entry and icons under `~/.local/share` so KDE and GNOME display the window icon on Wayland. It uses a separate app ID (`io.github.Davenport_Physics.TerminalRooster.Devel`) so dev builds never shadow an installed package. Set `TERMINALROOSTER_NO_DESKTOP_ENTRY=1` to skip this.

## Windows

Requires Windows 10 1809 or newer (for ConPTY).

### Installer

Run `TerminalRooster-<version>-x64-setup.exe` (see [Packaging (Windows)](development.md#packaging-windows) to build it):

- Installs per-user to `%LOCALAPPDATA%\Programs\TerminalRooster` (no admin rights needed).
- Adds a Start menu shortcut and an optional desktop shortcut.
- Uninstall via **Settings → Apps**. Your saved data is preserved.

### Building from source

1. Install Rust via [rustup](https://rustup.rs) (default MSVC toolchain).
2. Install Visual Studio Build Tools with the **Desktop development with C++** workload (required to compile SQLite and whisper.cpp).
3. Build and run from the repository root:

   ```powershell
   cargo xtask setup    # first time only
   cargo build --release
   .\target\release\terminalrooster.exe
   ```

`cargo xtask setup` gets the CMake and LLVM that build whisper.cpp for [dictation](features.md#dictation). It uses copies you already have (including the CMake that comes with Visual Studio) and installs only what's missing with winget, which may ask for permission. If the build wouldn't find the right CMake by itself, setup sets `CMAKE` in `~/.cargo/config.toml`, which works without opening a new terminal. `cargo xtask setup --check` only reports.

Terminals default to `pwsh` if installed, falling back to Windows PowerShell, then `cmd`. Release builds do not open an extra console window.

### Bash on Windows

**Settings → Terminal** lists all detected shells (Git Bash, MSYS2, WSL distributions, PowerShell, and `cmd`) for both the global default and per-project overrides.

If no Bash is installed, click **Terminal Rooster bash → Install and use** to download a pinned Git for Windows bundle (Bash, coreutils, vim, less, ssh, and git):

- Verified by SHA-256 and extracted using Windows' built-in `curl.exe` and `tar.exe` into `%LOCALAPPDATA%\TerminalRooster\data\bash`.
- Leaves the rest of the system untouched—delete that folder to uninstall it.

## Data directory

| Platform | Database path |
| --- | --- |
| Linux | `~/.local/share/terminalrooster/terminalrooster.db` |
| Windows | `%APPDATA%\TerminalRooster\data\terminalrooster.db` |

Override the directory with `TERMINALROOSTER_DATA_DIR`. Only one instance can run per data directory at a time.

## Logs

Logs are written to `stderr` and to daily rotating files (kept for 7 days) using `tracing`:

| Platform | Log directory |
| --- | --- |
| Linux | `~/.local/share/terminalrooster/logs/` |
| Windows | `%APPDATA%\TerminalRooster\data\logs\` |

- Panics include a full backtrace.
- Set verbosity via `TERMINALROOSTER_LOG` (falling back to `RUST_LOG`; default is `info`). For example, `TERMINALROOSTER_LOG=debug` logs every command and `TERMINALROOSTER_LOG=terminalrooster=trace` logs every UI message.
- Keystrokes are never logged.
