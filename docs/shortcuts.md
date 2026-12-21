# Keyboard shortcuts

Plain `Ctrl+<letter>` combinations always pass straight through to the active terminal. Default app shortcuts use `Ctrl+Shift`, `Alt`, or `Shift` with navigation keys. On macOS, `Cmd+<letter>` never types into a terminal or text, as in the system's own apps: it only does what a shortcut gives it.

## Customizing shortcuts

Open **Settings → Keyboard shortcuts** to customize any binding below:

- Click **+** next to an action and press your desired key combination.
- Click **✕** to remove a binding, or **Reset** to restore defaults.
- An action can have multiple bindings. Assigning a key already in use moves it from the previous action and notifies you.
- Letters and symbols require `Ctrl`, `Alt`, or `Super`/`Win` so normal typing is never intercepted.

## Default shortcuts

| Shortcut | Action |
| --- | --- |
| `Ctrl+Shift+N` | New project |
| `Ctrl+Shift+T` | New session |
| `Ctrl+Shift+E` / `Ctrl+Shift+O` | Split right / split down |
| `Ctrl+Shift+W` | Close terminal (delete the session to close the last terminal) |
| `Ctrl+Shift+D` | Dictate into the focused terminal; while listening, send what was said |
| `Ctrl+Tab` / `Ctrl+Shift+Tab`, `Ctrl+PgDn` / `Ctrl+PgUp` | Next / previous session |
| `Ctrl+Shift+PgDn` / `Ctrl+Shift+PgUp` | Next / previous project |
| `Ctrl+Shift+P` | Search projects |
| `Ctrl+Alt+PgDn` / `Ctrl+Alt+PgUp` | Move session down / up |
| `Ctrl+Shift+Alt+PgDn` / `Ctrl+Shift+Alt+PgUp` | Move project down / up |
| `Alt+Arrows` | Move focus between terminals |
| `Ctrl+Shift+C` / `Ctrl+Shift+V`, `Ctrl+Insert` / `Shift+Insert` (and `Cmd+C` / `Cmd+V` on macOS) | Copy / paste |
| `Shift+PgUp` / `Shift+PgDn`, `Shift+Home` / `Shift+End` | Scroll back/forward a page, or to top/bottom |
| `Ctrl+Shift+K` | Toggle Tasks panel |
| `Ctrl+Shift+F` | Toggle Files panel |
| `Ctrl+Shift+J` | Toggle Notes panel |
| `Ctrl+Shift+R` | Toggle Run panel |
| `Ctrl+Shift+M` | Show / hide the notes popup |
| `Ctrl+Shift+S` | Search in files (again to close) |
| `Ctrl+Shift+H` | Replace in files |
| `Ctrl+Shift+G` | Show / hide the code map |
| `Ctrl+Shift+=` / `-` / `0` | Increase / decrease / reset font size |

## Built-in editor shortcuts

These apply only while a file open in the built-in editor has the keyboard, where they win over the app's shortcuts above. (`Alt+Left` and `Alt+Right` go back and forward only while there is a place to go to; otherwise they move between terminals, as everywhere else. Find, Find next and Find previous also search the [code map](features.md#code-map) while it is on screen.) Change them under **Settings → Keyboard shortcuts → Editor**, or from **Keyboard shortcuts…** in the editor's right-click menu. On macOS, `Cmd` takes the place of `Ctrl` in the editing shortcuts.

| Shortcut | Action |
| --- | --- |
| `Ctrl+S` | Save |
| `Ctrl+Z` / `Ctrl+Y`, `Ctrl+Shift+Z` | Undo / redo |
| `Ctrl+X` / `Ctrl+C` / `Ctrl+V` | Cut / copy / paste |
| `Ctrl+A` | Select all |
| `Ctrl+F` | Find in the file |
| `F3` / `Shift+F3` | Next / previous match (also from the find box) |
| `Shift+F10`, menu key | Open the menu at the cursor |
| `Ctrl+Space` | Show completions at the cursor |
| `↑` / `↓`, `Enter` or `Tab`, `Esc` | Choose, insert, or dismiss a completion while the list is open |
| `F12` | Go to definition |
| `Shift+F12` | Show usages |
| `Alt+Left` / `Alt+Right` | Go back / forward |
| `Ctrl+I` | Show type and docs |
| `F2` | Rename |
| `Shift+Alt+F` | Format file |
| `F8` / `Shift+F8` | Next / previous problem |
| `Shift+Alt+P` | Show / hide problems |

`Ctrl`+click goes to a definition, the mouse's back and forward buttons go back and forward (wherever the pointer is, while a file is shown), `Shift`+click extends the selection, and `Tab` / `Shift+Tab` indent; these are fixed.

## Fixed shortcuts

These bindings cannot be reassigned:

| Input | Action |
| --- | --- |
| Right-click | Copy selection, or paste if nothing is selected |
| Mouse wheel | Scroll terminal history |
| `Shift+Enter` | Insert newline in Claude Code / Codex (sends `ESC CR`) |
