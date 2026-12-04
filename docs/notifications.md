# Notifications

Terminal Rooster alerts you when something needs attention in an unfocused terminal:

- **Coding agents:** Claude Code, Codex, Grok, or Antigravity finishes a turn, requests approval, or asks a question.
- **Failed commands:** A command or shell exits with a non-zero status.

## Alert levels

Configure agents and failed commands independently in **Settings → Notifications** (**Off**, **Subtle**, or **Prominent**). By default, agents are **Prominent** and failed commands are **Subtle**.

- **Subtle:** Shows `✓` (agent) or `✗` (failure) beside the session and project, plus a status label in the terminal title bar until you focus that terminal.
- **Prominent:** Includes the same indicators, plus:
  - **App focused (terminal out of view):** A toast with a **Show** button appears at the top center of the window. Pick another spot (top or bottom; left, center or right) under **Pop-up position**.
  - **App in background:** Sends a desktop notification and flashes the taskbar icon; clicking the notification focuses the terminal.

The currently focused terminal never notifies. Use **Send a test notification** in Settings to verify desktop notifications. On Windows, Terminal Rooster registers its app name and icon under `HKCU\Software\Classes\AppUserModelId` (removed on uninstall).

## Notification list

The bell beside **Projects** keeps every alert (Subtle or Prominent), so you can catch up after being away. Its count shows the alerts that arrived since you last opened it, minus any you have already seen—by focusing the terminal or dismissing the toast.

Click the bell to open the list (newest first); seen alerts are dimmed. Click an entry to show its terminal, or **Clear** to empty the list. The list keeps the latest 100 alerts, drops those of closed terminals and of a kind set to **Off**, and is not kept across restarts.

## How detection works

No agent configuration is required.

| Source | Signal read |
| --- | --- |
| Claude Code | Terminal title (`◐`/`◑` while working, `✳` when done or waiting) |
| Codex, Antigravity | Terminal state sequences (`OSC 7501`: working, done, error, waiting for approval/question) |
| Grok & other tools | Desktop notification requests (`OSC 9`, `OSC 777`, `OSC 99`), progress (`OSC 9;4`), and terminal bell during an agent session |
| Failed commands | Command exit status reported by the shell (`OSC 133;D`) |

## Shell integration

Because Bash and PowerShell (`pwsh`, `powershell`) do not emit exit codes or working directories by default, Terminal Rooster injects a lightweight script from `<data dir>/shell-integration/` on startup without modifying your dotfiles:

- **Bash:** Sets `PROMPT_COMMAND` in the environment to source the script at the first prompt after `~/.bashrc`. (If your `~/.bashrc` overwrites `PROMPT_COMMAND` instead of appending to it, integration is skipped.)
- **PowerShell:** Loads the script after your profile via `-NoExit -Command` (skipped if the shell is launched with an explicit command or script file).

Integration also gives each terminal its own command history so `Up` in a restored terminal recalls what you ran there. New terminals seed their history from `~/.bash_history` or PSReadLine's history file without writing new entries back to it.

Other shells (`zsh`, `fish`, `cmd`, WSL) launch unmodified and work automatically if they emit `OSC 133;D;<status>` for exit codes and `OSC 7` or `OSC 9;9` for directories (as `fish` and many prompt themes do). You can disable shell integration in **Settings → Notifications**.

## Quitting with running programs

Closing the window while programs are running (agents, builds, dev servers) prompts for confirmation and lists them. Agents resume their conversation on next launch, though an in-progress reply will be cut off.

- Select **Don't ask again** in the dialog or disable the prompt in **Settings → Notifications**.
- Programs inside WSL cannot be inspected from Windows, so WSL terminals are excluded—as are terminals set to [keep running](restoring.md#terminals-that-keep-running).
