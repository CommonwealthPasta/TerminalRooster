# In a terminal (`terminalrooster-tui`)

`terminalrooster-tui` runs Terminal Rooster inside an existing terminal—including over SSH. It shares the same projects, sessions, and database as the desktop app, so only one of the two can run per data directory at a time.

```sh
cargo run --release -p termroost-tui
# or
terminalrooster-tui [FOLDER | HOST:FOLDER]
```

Passing a folder opens its project (creating one if needed). On first launch with no projects, it offers the current directory. A folder of another computer is typed as `scp` takes it, `droplet:~/app`, there and in **p** (Tab completes its folder names once connected): see [Projects on other computers](remote.md).

## Navigation and keys

Projects and sessions appear on the left; the active session's terminals appear on the right. Below 72 columns, the sidebar hides automatically until focused.

- Press `Alt+Arrows` from anywhere to move between terminals and the sidebar (moving left from the leftmost terminal enters the list; moving past the top or bottom switches to the previous or next session).
- Terminals receive all other keystrokes.

| Key (in sidebar) | Action |
| --- | --- |
| `↑` / `↓` or `j` / `k` | Select a session (opens immediately) |
| `Enter`, `→`, `Esc` | Focus the session's terminals |
| `n` | New session |
| `p` | New project (`Tab` completes folder paths) |
| `v` / `s` | Split terminal right / down |
| `x` | Close terminal |
| `r` | Rename |
| `d` | Delete (asks for confirmation) |
| `Shift+↑` / `↓` or `J` / `K` | Reorder up / down |
| `q`, `Ctrl+C` | Quit (confirms if programs are running) |

Inside a terminal:

- `Shift+PgUp` / `Shift+PgDn` scrolls history.
- `Enter` restarts an exited shell. Exiting a shell with `exit` closes its pane if the session has other terminals.

## Mouse, themes, and status indicators

- **Mouse:** Click to focus, scroll with the wheel, and drag dividers to resize. Dragging selects text and copies on release via `OSC 52`. Hold `Shift` to select text inside mouse-aware programs.
- **Colors:** Uses your outer terminal's light or dark theme automatically.
- **Status marks:** Matches the desktop app—spinning `◐` (agent working), `✓` (agent done), `!` (needs input), `✗` (command failed), and `•` (program running). The outer terminal title shows `●` while any terminal is waiting on you.

Logs are written to `<data dir>/logs/terminalrooster-tui.*.log`.
