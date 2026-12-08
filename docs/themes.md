# Themes

Open **Settings** via the `⚙` icon in the projects header.

- **Interface theme:** Click **Use** to activate a theme. **Dark** (Tokyo Night) and **Light** (GitHub Light style) are built in.
- **Follow system theme:** Enabled by default. Automatically switches between your last used light and dark themes when your OS appearance changes.
- **Independent terminal colors:** Match the interface theme or lock terminals to a specific theme's palette (for example, dark terminals inside a light UI).
- **Custom themes:** Click **Duplicate** on any theme to customize it:
  - Edit its name, interface colors (background, text, accent, success, warning, danger), and terminal colors (foreground, background, cursor, selection, and 16 ANSI colors).
  - Enter `#rrggbb` hex values directly, or click a color swatch to pick from presets, existing theme colors, or HSL sliders.
  - Changes apply live and save automatically.

The colors of code are chosen apart from these, under **Settings → Editor → Theme**: see [Built-in editor](features.md#built-in-editor) for the file editor and diffs, and [Language support in Neovim](features.md#language-support-in-neovim) for Neovim.

Terminals and their scrollback update immediately, and programs querying terminal colors receive the new palette. Coding agents manage their own light/dark mode separately (for example, via `/theme` in Claude Code).
