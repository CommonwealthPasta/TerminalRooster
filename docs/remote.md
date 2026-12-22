# Projects on other computers

A project can live on another computer that you reach with SSH, such as a server or a cloud machine. Its terminals, coding agents, files, search, and Git all run there, and the project shows in the list like any other.

## Adding one

In **New project**, type the host in **Computer** the way `ssh` takes it: a name from `~/.ssh/config` (such as `droplet`) or `user@address`. The list beside the field offers the hosts in your `~/.ssh/config`. Then type the folder on that computer: `~/app`, `/srv/app` (on Windows `C:\Users\me\app`), or a path relative to the home folder there. Terminal Rooster connects to check that the folder exists, and says why if it can't.

- **In the projects list:** The folder shows after the host, as `scp` writes it (`droplet:~/app`). **Copy path** copies it in that form too.
- **In the terminal UI:** Type `droplet:~/app` when it asks for a folder (**p**), or start it with that: `terminalrooster-tui droplet:~/app`.
- **Moving:** A project stays on the computer it was made on. To move it, make a new one.

## What it needs

- **SSH to that computer.** Terminal Rooster runs your own `ssh` with your `~/.ssh/config`, so the users, ports, keys, and jump hosts set there apply.
- **A Linux, Windows, or macOS computer**, with an Intel, AMD, or 64-bit ARM processor. It needn't be like yours: any of them reaches any other. Terminal Rooster copies a small helper program to `~/.terminalrooster/bin` there the first time; the sidebar says *copying Terminal Rooster's helper there…* while it does. Nothing needs installing, and no port needs opening: everything goes through the one SSH connection, encrypted as SSH does it.
- **SSH turned on there**, which Linux servers have as they come, and Macs and Windows don't (see [below](#turning-on-ssh)).
- **On Windows,** the shell SSH starts there may be cmd (as it comes), PowerShell, or Git Bash. Terminals there start PowerShell unless the project names another shell.

### Turning on SSH

Once per computer, on that computer:

- **macOS:** **System Settings → General → Sharing → Remote Login**.
- **Windows** (10 1809 or newer), in PowerShell as administrator:

  ```powershell
  Add-WindowsCapability -Online -Name OpenSSH.Server~~~~0.0.1.0
  Set-Service sshd -StartupType Automatic
  Start-Service sshd
  ```

- **Linux**, where it is missing (a desktop, say): `sudo apt install openssh-server`, or `sudo dnf install openssh-server && sudo systemctl enable --now sshd`.

If `ssh <host>` works in a terminal, so does Terminal Rooster.

### Logging in

When SSH needs something from you to log in, Terminal Rooster asks in the same small prompt it uses for [Git's logins](features.md#git): a key's passphrase, a password, or whether to trust a computer whose key it hasn't seen before.

- **When it asks:** On the first connection after Terminal Rooster starts, when a connection that worked has dropped, and when you ask for one (below). A passphrase is asked for once per connection, also when the helper has to be copied first.
- **When it doesn't:** Attempts it makes again by itself after one failed don't ask: you may not be there. The project then says **can't connect** in the sidebar. Hover it for why, and click it to try again and be asked.
- **Never asked:** Keys in `ssh-agent`, and keys without a passphrase.
- **In the terminal UI:** `terminalrooster-tui` shows no prompts, so it needs a login that asks nothing: a key in `ssh-agent` or one without a passphrase, and a host whose key SSH already knows (connect once with `ssh <host>`).

### The helper

The helper Terminal Rooster copies comes with it: one for each of Linux, Windows, and macOS, on Intel/AMD and on ARM. The computer says what it is when Terminal Rooster connects, and gets the one built for it.

- **The packages and the Windows installer** of a release bring all six.
- **A build of your own** has them after `cargo xtask remote` (see [Development](development.md#the-helpers-for-remote-hosts)). Without it, it reaches only computers like the one it was built on.

On a computer of another kind (a 32-bit Raspberry Pi, say), put a `terminalrooster-remote` built there (`cargo build --release -p termroost-remote`) on its `PATH`, and it is started from there. If a computer can't run what it gets, the sidebar says so.

## While you work

- **Terminals keep running when the connection drops**, such as when the laptop sleeps or changes networks. Each runs under a helper of its own on that computer. The terminal says *lost the connection; reconnecting*, connects again by itself, and shows the program as it is now. What you typed meanwhile is sent once it is back.
- **Quitting Terminal Rooster** ends the remote terminals too, unless they are set to **Keep running when Terminal Rooster quits** (⚙ in the terminal's title bar). Such terminals are shown again, as they are, the next time; agents in the others resume their conversation, as for [terminals on this computer](restoring.md).
- **Agents** are found on that computer the same way as here. Their status marks, notifications, and exact resume work as for local ones. **Start agent** looks on that computer for the agent, and offers to install it there if it is missing.
- **Files:** The **Files** tab lists that computer's folders with their [marks for uncommitted changes](features.md#files), and reads them again every few seconds rather than watching them. New files and folders, renaming, and moving by dragging happen there. Files dropped from another app are sent over the connection, a folder with everything in it; a file larger than 24 MB is left out and named (send it with `scp`).
- **Deleting:** There is no Trash for another computer's files: **Delete…** says so and deletes for good once you confirm.
- **Search and replace** run on that computer, and list matches as they are found.
- **The editor:** Files open in the built-in editor with their changed lines marked, pictures in the viewer. With **Edit files with: Neovim or Vim**, files open in Neovim (or Vim) on that computer, over SSH, at the line asked for.
- **Git:** The **Git** tab, **Branches**, and **Worktrees** work as for a local project: the log, staging and committing, pull and push, the stash, checking out branches and commits, reverting, ignored changes, and the marks beside each session. When git there needs a login (an HTTPS password for a push, say), the prompt says which computer asked.
- **CPU and memory use:** With [the setting on](features.md#projects-and-sessions), the bar above the terminals shows that computer's, not this one's.
- **The sidebar** says when a host is connecting, can't be reached (hover for why, click to try again), or has lost its connection.

### Not there yet

- **Language servers:** The built-in editor's go to definition, docs, rename, formatting, and problems only work for files on this computer. For a file on another one, asking says so, and clicking a name shades the same word rather than the same symbol.
- **Terminal Rooster's Neovim setup:** Neovim on the other computer runs with the configuration it has there.
- **Opening outside Terminal Rooster:** A remote file can't be opened in an editor app, and a remote file or a terminal's folder can't be shown in your file manager.
- **A terminal in a window of its own** (Windows).

## Agents and the MCP server

Agents running on the other computer can use [Terminal Rooster's tools](mcp.md) too, once the MCP server is on in **Settings → Integrations**. Add it to the agent there once, with the script Terminal Rooster keeps on that computer:

- **Claude Code:** `claude mcp add --scope user terminalrooster -- ~/.terminalrooster/terminalrooster-mcp`
- **Codex:** `codex mcp add terminalrooster -- ~/.terminalrooster/terminalrooster-mcp`

On a Windows computer it is a program rather than a script, started with `mcp`:

- **Claude Code:** `claude mcp add --scope user terminalrooster -- "%USERPROFILE%\.terminalrooster\mcp\terminalrooster-mcp.exe" mcp`
- **Codex:** `codex mcp add terminalrooster -- "%USERPROFILE%\.terminalrooster\mcp\terminalrooster-mcp.exe" mcp`

(In PowerShell, write `$env:USERPROFILE` for `%USERPROFILE%`.)

It works for agents started in one of Terminal Rooster's terminals on that computer, while Terminal Rooster is connected. Paths the agent gives are that computer's: `remove_worktree` removes a worktree there, and `open_file` shows a file in a session of that computer.

## On the remote computer

Terminal Rooster keeps everything under `~/.terminalrooster` (on Windows, `.terminalrooster` in your user folder):

| Folder or file | What it holds |
|---|---|
| `bin/` | The helper, one file per build. The four used last are kept. |
| `clients/<id>/<host>/` | The terminals of one Terminal Rooster, for one host name: how to reach their helpers, shell integration, each terminal's command history. |
| `terminalrooster-mcp` | The script agents there start as their MCP server. It runs the helper in use now. |
| `mcp/` | On Windows, in place of that script: `terminalrooster-mcp.exe`, a copy of the helper in use now. |

Deleting the folder removes it all; the next connection copies the helper again.

## Troubleshooting

- **Logs:** What the helper says ends up in Terminal Rooster's own log (see [Logs](installing.md#logs)), marked with the host.
- **"Permission denied (publickey)"**, **"Could not resolve hostname"**, and other SSH errors show as SSH reported them. Click **can't connect** to try again, or check with `ssh <host>` in a terminal.
- **"Connection refused":** SSH isn't on there. See [Turning on SSH](#turning-on-ssh).
- **"came without a helper for it":** A build of your own needs `cargo xtask remote` once, then a restart.
- **"a different version of Terminal Rooster's helper":** In a build of your own, the helpers are older than the app: run `cargo xtask remote` again.
- **"built for a newer Linux":** The helper copied there needs a newer C library than that computer has. Build the static one with `cargo xtask remote`, or use a release package.
- **A different SSH program:** Set `TERMINALROOSTER_SSH` to its path.
