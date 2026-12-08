-- Terminal Rooster's setup for Neovim: the language servers Terminal
-- Rooster installed, with completion and diagnostics, and code in the
-- colors Terminal Rooster's settings choose; Neovim's own defaults
-- otherwise. Terminal Rooster writes this folder, so changes made here are
-- lost. To run your own init.lua instead, turn the setup off in Terminal
-- Rooster's settings (Editor).

local here = vim.fs.dirname(vim.fs.normalize(debug.getinfo(1, 'S').source:sub(2)))

vim.o.number = true
vim.o.signcolumn = 'yes'
vim.o.ignorecase = true
vim.o.smartcase = true
vim.o.updatetime = 250
vim.o.completeopt = 'menuone,noselect,popup,fuzzy'
if vim.fn.has('clipboard') == 1 then
  vim.o.clipboard = 'unnamedplus'
end

-- No plugins written in other languages run here. Left on, Neovim looks
-- for a Python to run such plugins with when a Python file opens, and one
-- it can't start (pyenv's `python3` on Windows) stops the file's setup
-- with an error, before its language server starts.
for _, language in ipairs({ 'python3', 'ruby', 'node', 'perl' }) do
  vim.g['loaded_' .. language .. '_provider'] = 0
end

vim.diagnostic.config({ virtual_text = true, severity_sort = true })

-- The colors, as colors.json says: the setup's own colorscheme
-- (colors/terminalrooster.lua here, which reads its colors from that
-- file), or one of a theme plugin Terminal Rooster downloaded with its own
-- Neovim (a folder each in nvim-themes, beside this folder).
vim.opt.runtimepath:prepend(here)
local themes = vim.fs.joinpath(vim.fs.dirname(here), 'nvim-themes')
local found = {}
local function color()
  -- Looked for each time: themes can come while Neovim runs. Only a
  -- folder with colorschemes is one, not what a download leaves meanwhile.
  for name, kind in vim.fs.dir(themes) do
    local plugin = vim.fs.joinpath(themes, name)
    if kind == 'directory' and not found[name] and vim.uv.fs_stat(vim.fs.joinpath(plugin, 'colors')) then
      found[name] = true
      vim.opt.runtimepath:prepend(plugin)
    end
  end
  local chosen
  local file = io.open(vim.fs.joinpath(here, 'colors.json'), 'r')
  if file then
    local ok, colors = pcall(vim.json.decode, file:read('*a'))
    file:close()
    chosen = ok and type(colors) == 'table' and type(colors.plugin) == 'table' and colors.plugin or nil
  end
  if chosen then
    if chosen.background == 'dark' or chosen.background == 'light' then
      vim.o.background = chosen.background
    end
    if pcall(vim.cmd.colorscheme, chosen.colorscheme) then
      return
    end
  end
  pcall(vim.cmd.colorscheme, 'terminalrooster')
end
color()

local servers, commands = dofile(vim.fs.joinpath(here, 'servers.lua'))

-- What each server was last started with, to start it again only when
-- that changes.
local enabled = {}

-- An environment with `dirs` first on PATH. Under the name PATH already
-- has (Path on Windows, often): Neovim would pass on both names.
local function path_first(dirs)
  local name = 'PATH'
  for key in pairs(vim.fn.environ()) do
    if key:upper() == 'PATH' then
      name = key
    end
  end
  local sep = vim.fn.has('win32') == 1 and ';' or ':'
  return { [name] = table.concat(dirs, sep) .. sep .. (vim.env.PATH or '') }
end

-- Starts the servers installed.json lists. It says how to run each one
-- Terminal Rooster installed:
-- `{ "<name>": { "cmd": [...], "path": [...], "env": {...}, "settings": {...} } }`.
local function enable_installed()
  local file = io.open(vim.fs.joinpath(here, 'installed.json'), 'r')
  if not file then
    return
  end
  local ok, installed = pcall(vim.json.decode, file:read('*a'))
  file:close()
  if not ok or type(installed) ~= 'table' then
    return
  end
  for name, how in pairs(installed) do
    local key = vim.json.encode(how)
    if servers[name] and enabled[name] ~= key then
      enabled[name] = key
      commands[name] = how.cmd
      local config = vim.tbl_deep_extend('force', servers[name], { cmd = how.cmd })
      if how.path then
        config.cmd_env = vim.tbl_extend('force', config.cmd_env or {}, path_first(how.path))
      end
      if how.env then
        config.cmd_env = vim.tbl_extend('force', config.cmd_env or {}, how.env)
      end
      -- A server that goes by the folder it starts in starts in its
      -- project's, not in Neovim's. servers.lua says which do, and may
      -- choose the command by the folder.
      local in_root = config.in_root
      config.in_root = nil
      if in_root then
        local env, detached = config.cmd_env, config.detached
        config.cmd = function(dispatchers, started)
          -- Without being told what it starts, it starts in Neovim's.
          local root = started and started.root_dir
          local cmd = type(in_root) == 'function' and in_root(how.cmd, root) or how.cmd
          return vim.lsp.rpc.start(cmd, dispatchers, { cwd = root, env = env, detached = detached })
        end
      end
      if how.settings then
        config.settings = vim.tbl_deep_extend('force', config.settings or {}, how.settings)
      end
      -- In place of what it was given before: joined to it, a path or a
      -- variable the server no longer gets would stay.
      vim.lsp.config[name] = config
      vim.lsp.enable(name)
    end
  end
end

enable_installed()

-- Languages Terminal Rooster installs while Neovim runs start right away,
-- also in the files already open. And a theme chosen meanwhile shows.
local watcher = vim.uv.new_fs_event()
if watcher then
  watcher:start(here, {}, vim.schedule_wrap(function(err, name)
    if not err and name == 'installed.json' then
      enable_installed()
    elseif not err and name == 'colors.json' then
      color()
    end
  end))
end

vim.api.nvim_create_autocmd('LspAttach', {
  group = vim.api.nvim_create_augroup('terminalrooster.lsp', {}),
  callback = function(ev)
    local client = vim.lsp.get_client_by_id(ev.data.client_id)
    if client and client:supports_method('textDocument/completion') then
      vim.lsp.completion.enable(true, client.id, ev.buf, { autotrigger = true })
    end
    vim.keymap.set('n', 'gd', vim.lsp.buf.definition, { buffer = ev.buf, desc = 'vim.lsp.buf.definition()' })
  end,
})

dofile(vim.fs.joinpath(here, 'usages.lua'))
