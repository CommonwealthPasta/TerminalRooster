# Agents (MCP)

Terminal Rooster has an MCP server, so coding agents can act on it. For example, an agent that has merged a worktree's branch can remove the worktree, and the sessions working in it close with it.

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

`remove_worktree` takes the worktree's top folder as an absolute `path`. It closes every session working in that folder and waits for their processes to exit. Then git deletes the folder in the background. The tool answers once git is done.

- **Branch:** `branch` is `delete_if_merged` (the default), `delete`, or `keep`. Branches marked **Main** or **Keep** are never deleted.
- **Refusals:** It refuses the repository's main working tree. It refuses a worktree with uncommitted changes, unless `discard_changes` is `true`. It also refuses while programs outside Terminal Rooster's terminals are working in the folder; they are named so they can be stopped.
- **Your own session:** If the agent's own session is in the worktree, the agent stops along with that session, before the answer can reach it. A banner in Terminal Rooster says what the agent removed and which sessions closed.

## How it works

`terminalrooster mcp` is a small MCP server that speaks protocol revision 2025-11-25 over standard input and output. Clients that also speak the newer 2026-07-28 revision fall back to it.

It passes each tool call to the running app over a loopback connection. While the server is on, the app writes the connection's port and a token to `mcp.json` in its [data folder](installing.md), and it deletes the file when the server is switched off or the app quits. Without that file, tool calls answer that Terminal Rooster isn't running or its MCP server is off.

The app tells which session called by walking up from the MCP server's process to a terminal's shell. Its own log file is `terminalrooster-mcp.<date>.log` in the logs folder.
