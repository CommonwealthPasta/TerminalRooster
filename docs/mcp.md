# Agents (MCP)

Terminal Rooster has an MCP server, so coding agents can act on it. For example, an agent that has merged a worktree's branch can remove the worktree, and the sessions working in it close with it. An agent asked where a change is can open the file at that line for you to look at. An agent told to note something for later can add it to a project's tasks.

The server is **off by default**. While it is off, agents can't reach the app.

## Turning it on

1. Open **Settings → Integrations** and switch on **MCP server**.
2. Add it to your agent once. Settings shows both commands with this computer's path to `terminalrooster` filled in, each with a copy button:
   - **Claude Code:** `claude mcp add --scope user terminalrooster -- "<path to terminalrooster>" mcp`
   - **Codex:** `codex mcp add terminalrooster -- "<path to terminalrooster>" mcp`

   Any other agent that runs stdio MCP servers can start `terminalrooster mcp` the same way.

   On Windows the commands point at a copy, `terminalrooster-mcp.exe` in the data folder's `mcp` folder, which Terminal Rooster refreshes after it is updated or rebuilt. Agents keep their MCP server running while they run, and Windows can't replace a running program, so a server started from `terminalrooster.exe` itself would block updating it.

## Tools

| Tool | What it does |
| --- | --- |
| `list_sessions` | Lists the sessions: id, title, project, folder, the agents running in them, and whether the folder was deleted. The session the calling agent runs in is marked `"yours": true`. |
| `close_session` | Closes a session by id. Its terminals stop, along with the programs and agents running in them. |
| `remove_worktree` | Removes a linked git worktree the way **Worktrees → Remove** does (see [Worktrees](features.md#worktrees)). |
| `open_file` | Shows you a file, at a line if the agent gives one, in the editor files open in (see [Files](features.md#files)). |
| `list_projects` | Lists the projects: id, name, folder, and group. The project of the session the calling agent runs in is marked `"yours": true`. Archived projects aren't listed. |
| `add_task` | Adds a task to a project's list (see [Tasks](features.md#tasks)). |

`remove_worktree` takes the worktree's top folder as an absolute `path`. It closes every session working in that folder and waits for their processes to exit. Then git deletes the folder in the background. The tool answers once git is done.

- **Branch:** `branch` is `delete_if_merged` (the default), `delete`, or `keep`. Branches marked **Main** or **Keep** are never deleted.
- **Refusals:** It refuses the repository's main working tree. It refuses a worktree with uncommitted changes, unless `discard_changes` is `true`. It also refuses while programs outside Terminal Rooster's terminals are working in the folder; they are named so they can be stopped.
- **Your own session:** If the agent's own session is in the worktree, the agent stops along with that session, before the answer can reach it. A banner in Terminal Rooster says what the agent removed and which sessions closed.

`open_file` takes the file as an absolute `path` and, optionally, a `line` counted from 1. It opens the file the way a click in the **Files** tab does: in the built-in editor, or in Neovim or Vim, whichever **Settings → Editor → Edit files with** is set to, and pictures in the image viewer. The file is not changed.

- **Where:** The file opens in the session the agent runs in, in place of its terminals; click **Terminals** in the tab strip to go back to the agent. If that session is not the one on screen, you are left where you are, and the file is showing when you select the session. An agent that doesn't run in one of Terminal Rooster's terminals opens the file in the session on screen.
- **Keyboard:** The file does not take the keyboard, so what you are typing as it opens doesn't land in it. Click in the file to edit it.
- **Line:** The built-in editor, Neovim, and Vim go to the line, also when the file is open already. A custom editor command opens the file at its top, and pictures have no lines; the agent is told when the line was not gone to.
- **Same file, one tab:** A file in the session's folder is the same open file as when you click it in **Files**, also when the agent reaches the folder through a link or writes the path another way.
- **Refusals:** It refuses a path with no file at it, and a folder. A file the editor can't show (binary, not UTF-8, or over 5 MB in the built-in editor) is not opened, the agent is told why, and the session shows what it showed before.

`add_task` takes the task's text as `title`: up to 2000 characters, on one line or several. The task is added at the end of the project's list, to do, as one typed into the **Tasks** tab is.

- **Session:** The task is linked to no session. While **This session only** is checked in the **Tasks** tab, a task for the agent's own project is linked to the agent's session, as one typed there is linked to the session on screen: the tab then lists it with that session's tasks.
- **Project:** Without `project`, the task goes to the project of the session the agent runs in, whichever project is on screen. With `project`, an id from `list_projects`, it goes to that project.
- **Notification:** You are told as of other things agents do, as loudly as **Settings → Notifications** has it for agents (see [Notifications](notifications.md#tasks-added-by-agents)): the task goes in the list under the bell, and pops up in the window, or as a desktop notification while Terminal Rooster is in the background. **Show** on the pop-up, its entry under the bell, or a click on the desktop notification goes to the project and opens its **Tasks** tab.
- **Refusals:** It refuses an archived project, and an id no project has. An agent that doesn't run in one of Terminal Rooster's terminals has to give `project`: the task doesn't go to the project on screen in its place.

## Agents on another computer

Agents in the terminals of a [project on another computer](remote.md#agents-and-the-mcp-server) reach the same tools. They are added to the agent there, with a script Terminal Rooster keeps on that computer (`~/.terminalrooster/terminalrooster-mcp`; on Windows a program, `mcp\terminalrooster-mcp.exe` in that folder), and their calls come over the project's SSH connection. `list_sessions` gives a `host` for sessions on other computers, and `list_projects` for projects there. The paths such an agent gives are its own computer's.

## How it works

`terminalrooster mcp` is a small MCP server that speaks protocol revision 2025-11-25 over standard input and output. Clients that also speak the newer 2026-07-28 revision fall back to it.

It passes each tool call to the running app over a loopback connection. While the server is on, the app writes the connection's port and a token to `mcp.json` in its [data folder](installing.md), and it deletes the file when the server is switched off or the app quits. Without that file, tool calls answer that Terminal Rooster isn't running or its MCP server is off.

The app tells which session called by walking up from the MCP server's process to a terminal's shell. Its own log file is `terminalrooster-mcp.<date>.log` in the logs folder.
