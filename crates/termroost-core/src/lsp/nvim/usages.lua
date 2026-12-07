-- Usages: what refers to the name under the cursor, as the language server
-- finds it. `grr` and "Show usages" in the right-click menu show them the
-- way Terminal Rooster's settings say (settings.json): in Neovim's list
-- below the file, in a popup at the cursor, or in Terminal Rooster's right
-- panel.

local here = vim.fs.dirname(vim.fs.normalize(debug.getinfo(1, 'S').source:sub(2)))

-- The file Terminal Rooster reads the usages for its panel from; nil when
-- Neovim doesn't run in it.
local report = vim.env.TERMINALROOSTER_USAGES

-- The usages last sent to the panel, which asks for one by its number.
local sent = {}

local marks = vim.api.nvim_create_namespace('terminalrooster.usages')

-- Rows are cut here: no window or panel shows a longer line.
local LONGEST = 200
-- The popup's most rows; the rest scroll.
local TALLEST = 12

-- 'list', 'popup' or 'panel'.
local function view()
  local file = io.open(vim.fs.joinpath(here, 'settings.json'), 'r')
  if not file then
    return 'list'
  end
  local ok, settings = pcall(vim.json.decode, file:read('*a'))
  file:close()
  local how = ok and type(settings) == 'table' and settings.usages
  if how == 'popup' or (how == 'panel' and report) then
    return how
  end
  return 'list'
end

-- A usage's line as a row shows it: without its indent, and cut. Also
-- where the name is in that (bytes, from 0), when it is whole.
local function code(item)
  local text = item.text or ''
  local indent = #text:match('^%s*')
  local shown = vim.fn.strcharpart((text:sub(indent + 1):gsub('%s+$', '')), 0, LONGEST)
  local from, to = (item.col or 0) - 1 - indent, (item.end_col or 0) - 1 - indent
  if item.end_lnum ~= item.lnum or from < 0 or to <= from or to > #shown then
    return shown
  end
  return shown, from, to
end

-- A usage's file as rows name it: from the folder Neovim is in.
local function place(item)
  return (vim.fn.fnamemodify(item.filename, ':~:.'):gsub('\\', '/'))
end

local function same_file(a, b)
  a, b = vim.fs.normalize(a), vim.fs.normalize(b)
  if vim.fn.has('win32') == 1 then
    a, b = a:lower(), b:lower()
  end
  return a == b
end

-- A window that shows a file: `win` if it does, else the first that does.
local function file_window(win)
  local function shows_file(w)
    return vim.api.nvim_win_is_valid(w)
      and vim.api.nvim_win_get_config(w).relative == ''
      and vim.bo[vim.api.nvim_win_get_buf(w)].buftype == ''
  end
  if win and shows_file(win) then
    return win
  end
  for _, w in ipairs(vim.api.nvim_tabpage_list_wins(0)) do
    if shows_file(w) then
      return w
    end
  end
  return vim.api.nvim_get_current_win()
end

-- Names the files from the folder Neovim is in, as its own list of usages
-- does: the language server names them by their whole path. Changing to
-- the folder Neovim is in already does that, and nothing else.
local function short_names()
  local cd = vim.fn.haslocaldir(0) == 1 and 'lcd' or vim.fn.haslocaldir(-1, 0) == 1 and 'tcd' or 'cd'
  pcall(vim.cmd, {
    cmd = cd,
    args = { vim.fn.getcwd() },
    magic = { file = false, bar = false },
    mods = { silent = true },
  })
end

-- Shows a usage in a window, which CTRL-O then leaves again.
local function go(item, win)
  win = file_window(win)
  vim.api.nvim_set_current_win(win)
  vim.cmd("normal! m'")
  local buf = vim.fn.bufadd(item.filename)
  vim.bo[buf].buflisted = true
  vim.api.nvim_win_set_buf(win, buf)
  -- The file may have lost lines since they were listed.
  local line = math.min(item.lnum, vim.api.nvim_buf_line_count(buf))
  vim.api.nvim_win_set_cursor(win, { line, math.max((item.col or 1) - 1, 0) })
  vim.cmd('normal! zvzz')
  local name = vim.fn.bufname(buf)
  if vim.fn.fnamemodify(name, ':.') ~= name then
    short_names()
  end
end

local function title(name, count)
  return ('%s · %d usage%s'):format(name, count, count == 1 and '' or 's')
end

-- A list at the cursor: Enter or a click goes to a usage, Esc closes it.
local function popup(items, name)
  local origin = vim.api.nvim_get_current_win()
  local file, lnum = vim.api.nvim_buf_get_name(0), vim.api.nvim_win_get_cursor(0)[1]

  local places, widest = {}, 0
  for i, item in ipairs(items) do
    places[i] = ('%s:%d'):format(place(item), item.lnum)
    widest = math.max(widest, vim.fn.strdisplaywidth(places[i]))
  end
  local lines, names, width, at = {}, {}, 0, 1
  for i, item in ipairs(items) do
    local shown, from, to = code(item)
    local lead = places[i] .. (' '):rep(widest - vim.fn.strdisplaywidth(places[i]) + 2)
    lines[i] = lead .. shown
    names[i] = from and { #lead + from, #lead + to }
    width = math.max(width, vim.fn.strdisplaywidth(lines[i]))
    if item.lnum == lnum and same_file(item.filename, file) then
      at = i
    end
  end

  local buf = vim.api.nvim_create_buf(false, true)
  vim.api.nvim_buf_set_lines(buf, 0, -1, false, lines)
  vim.bo[buf].modifiable = false
  vim.bo[buf].bufhidden = 'wipe'
  for i in ipairs(items) do
    vim.api.nvim_buf_set_extmark(buf, marks, i - 1, 0, { end_col = #places[i], hl_group = 'Directory' })
    if names[i] then
      vim.api.nvim_buf_set_extmark(buf, marks, i - 1, names[i][1], { end_col = names[i][2], hl_group = 'Search' })
    end
  end

  local heading = ' ' .. title(name, #items) .. ' '
  width = math.max(math.min(width, vim.o.columns - 6), vim.fn.strdisplaywidth(heading))
  local config = vim.lsp.util.make_floating_popup_options(width, math.min(#lines, TALLEST), {
    border = 'rounded',
    title = heading,
    title_pos = 'left',
    focusable = true,
  })
  local win = vim.api.nvim_open_win(buf, true, config)
  vim.wo[win].cursorline = true
  vim.wo[win].wrap = false
  vim.api.nvim_win_set_cursor(win, { at, 0 })

  local function close()
    if vim.api.nvim_win_is_valid(win) then
      vim.api.nvim_win_close(win, true)
    end
  end
  local function pick(row)
    local item = items[row or vim.api.nvim_win_get_cursor(win)[1]]
    close()
    if item then
      go(item, origin)
    end
  end
  local function map(keys, what)
    vim.keymap.set('n', keys, what, { buffer = buf, nowait = true })
  end
  map('<CR>', function()
    pick()
  end)
  -- A click on a usage goes to it: one that began in the list. The button
  -- that chose "Show usages" in the right-click menu may come up over it.
  local pressed = false
  vim.keymap.set('n', '<LeftMouse>', function()
    pressed = vim.fn.getmousepos().winid == win
    return '<LeftMouse>'
  end, { buffer = buf, expr = true })
  map('<LeftRelease>', function()
    local mouse = vim.fn.getmousepos()
    local began_here = pressed
    pressed = false
    if began_here and mouse.winid == win and mouse.line > 0 then
      pick(mouse.line)
    end
  end)
  map('<Esc>', close)
  map('q', close)
  -- Looking elsewhere closes it; not from inside the event, which Neovim
  -- doesn't allow.
  vim.api.nvim_create_autocmd('WinLeave', { buffer = buf, once = true, callback = vim.schedule_wrap(close) })
end

-- Writes the usages where Terminal Rooster reads them, and tells it to: a
-- user variable (iTerm2's `OSC 1337 ; SetUserVar`), which holds how many.
local function panel(items, name)
  local usages = {}
  for i, item in ipairs(items) do
    local shown, from, to = code(item)
    usages[i] = {
      path = vim.fn.fnamemodify(item.filename, ':p'),
      line = item.lnum,
      text = shown,
      name = from and { from, to },
    }
  end
  local ok, json = pcall(vim.json.encode, { symbol = name, usages = usages })
  -- Whole: Terminal Rooster reads the old file or the new one.
  local part = report .. '.part'
  local file = ok and io.open(part, 'w')
  if not file then
    return vim.notify("Terminal Rooster's panel can't take the usages", vim.log.levels.WARN)
  end
  file:write(json)
  file:close()
  if not vim.uv.fs_rename(part, report) then
    return vim.notify("Terminal Rooster's panel can't take the usages", vim.log.levels.WARN)
  end
  sent = items
  local tell = ('\027]1337;SetUserVar=terminalrooster_usages=%s\027\\'):format(vim.base64.encode(tostring(#items)))
  if vim.api.nvim_ui_send then
    vim.api.nvim_ui_send(tell)
  else
    -- Neovim before 0.12.
    io.stdout:write(tell)
  end
end

-- The name a usage is of: what its line holds where the server points.
local function named(item)
  if item.end_lnum == item.lnum and item.col and item.end_col and item.end_col > item.col then
    return (item.text or ''):sub(item.col, item.end_col - 1)
  end
end

-- Asks the language servers what refers to the name under the cursor, and
-- gives `done` what they list and the name. They may list nothing: Neovim's
-- own function then only says so, and the panel would go on showing the
-- name asked about before.
local function ask(done)
  local win = vim.api.nvim_get_current_win()
  local word = vim.fn.expand('<cword>')
  vim.lsp.buf_request_all(0, 'textDocument/references', function(client)
    local params = vim.lsp.util.make_position_params(win, client.offset_encoding)
    params.context = { includeDeclaration = true }
    return params
  end, function(answers)
    local items = {}
    for id, answer in pairs(answers) do
      local client = vim.lsp.get_client_by_id(id)
      if client then
        vim.list_extend(items, vim.lsp.util.locations_to_items(answer.result or {}, client.offset_encoding))
      end
    end
    -- The word at the cursor, unless the servers took another: on a dot,
    -- the word is the one after it.
    local name = items[1] and named(items[1]) or word
    for _, item in ipairs(items) do
      if named(item) == word then
        name = word
        break
      end
    end
    done(items, name)
  end)
end

local function show()
  local how = view()
  if how == 'list' then
    return vim.lsp.buf.references()
  end
  ask(function(items, name)
    if #items == 0 then
      vim.notify('No usages found')
    end
    if how == 'panel' then
      panel(items, name)
    elseif #items > 0 then
      popup(items, name)
    end
  end)
end

vim.keymap.set('n', 'grr', show, { desc = 'Show usages' })
vim.keymap.set('n', '<Plug>(terminalrooster-usages)', show)

-- Terminal Rooster types this for a usage clicked in its panel, with the
-- usage's number as the count (CTRL-\ and a letter is for extensions).
vim.keymap.set('n', '<C-\\>u', function()
  local item = sent[vim.v.count]
  if item then
    go(item, vim.api.nvim_get_current_win())
  end
end, { desc = "Go to a usage of Terminal Rooster's panel" })

-- The right-click menu: with "Go to definition", first. (Not an error
-- where a Neovim has no such item.)
vim.cmd([[
  silent! aunmenu PopUp.Go\ to\ definition
  anoremenu 500.10 PopUp.Go\ to\ definition <Cmd>lua vim.lsp.buf.definition()<CR>
  amenu     500.20 PopUp.Show\ usages       <Plug>(terminalrooster-usages)
]])
vim.api.nvim_create_autocmd('MenuPopup', {
  group = vim.api.nvim_create_augroup('terminalrooster.usages', {}),
  callback = function()
    local can = vim.lsp.get_clients({ bufnr = 0, method = 'textDocument/references' })[1] ~= nil
    vim.cmd('amenu ' .. (can and 'enable' or 'disable') .. [[ PopUp.Show\ usages]])
  end,
})
