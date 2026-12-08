-- Terminal Rooster's colorscheme: code in the colors of the theme chosen in
-- Terminal Rooster's settings (Editor), which it writes to colors.json.
-- Terminal Rooster writes this file too, so changes made here are lost.

local here = vim.fs.dirname(vim.fs.dirname(vim.fs.normalize(debug.getinfo(1, 'S').source:sub(2))))

local function read()
  local file = io.open(vim.fs.joinpath(here, 'colors.json'), 'r')
  if not file then
    return nil
  end
  local ok, colors = pcall(vim.json.decode, file:read('*a'))
  file:close()
  return ok and type(colors) == 'table' and colors or nil
end

local c = read()
if not c then
  return
end

-- `a` with `t` of `b` mixed in; both are '#rrggbb'.
local function mix(a, b, t)
  local out = '#'
  for i = 2, 6, 2 do
    local x, y = tonumber(a:sub(i, i + 1), 16), tonumber(b:sub(i, i + 1), 16)
    out = out .. string.format('%02x', math.floor(x + (y - x) * t + 0.5))
  end
  return out
end

vim.cmd('highlight clear')
vim.g.colors_name = nil
vim.o.termguicolors = true
vim.o.background = c.dark and 'dark' or 'light'
vim.g.colors_name = 'terminalrooster'
-- The theme the colors are from, for a status line or a look.
vim.g.terminalrooster_theme = c.name

local function hi(group, spec)
  vim.api.nvim_set_hl(0, group, spec)
end

-- A kind of code as the theme writes it, with `more` set as well.
local function ink(kind, more)
  local spec = { fg = kind.color, bold = kind.bold or nil, italic = kind.italic or nil }
  return more and vim.tbl_extend('force', spec, more) or spec
end

-- The terminal's own background shows unless the theme has a page.
local base, fg = c.background, c.foreground
local page = c.page and base or 'NONE'
local raised = mix(base, fg, 0.07)
local faint = mix(base, fg, 0.28)

-- The window.
hi('Normal', { fg = fg, bg = page })
hi('NormalFloat', { fg = fg, bg = raised })
hi('FloatBorder', { fg = faint, bg = raised })
hi('FloatTitle', { fg = fg, bg = raised, bold = true })
hi('Pmenu', { fg = fg, bg = raised })
hi('PmenuSel', { bg = c.selection, bold = true })
hi('PmenuSbar', { bg = raised })
hi('PmenuThumb', { bg = faint })
hi('PmenuMatch', { fg = c['function'].color, bold = true })
hi('PmenuMatchSel', { fg = c['function'].color, bg = c.selection, bold = true })
hi('CursorLine', { bg = c.line })
hi('CursorColumn', { bg = c.line })
hi('ColorColumn', { bg = c.line })
hi('LineNr', { fg = c.numbers })
hi('CursorLineNr', { fg = fg, bold = true })
hi('SignColumn', { bg = page })
hi('FoldColumn', { fg = c.numbers, bg = page })
hi('Folded', { fg = c.comment.color, bg = c.line })
hi('Visual', { bg = c.selection })
hi('Search', { bg = mix(base, c.number.color, 0.35) })
hi('CurSearch', { fg = base, bg = c.number.color })
hi('IncSearch', { fg = base, bg = c.number.color })
hi('Substitute', { fg = base, bg = c.removed })
hi('MatchParen', { bg = mix(base, fg, 0.22), bold = true })
hi('StatusLine', { fg = fg, bg = mix(base, fg, 0.14) })
hi('StatusLineNC', { fg = c.numbers, bg = raised })
hi('TabLine', { fg = c.numbers, bg = raised })
hi('TabLineSel', { fg = fg, bg = page, bold = true })
hi('TabLineFill', { bg = raised })
hi('WinBar', { fg = fg, bg = page, bold = true })
hi('WinBarNC', { fg = c.numbers, bg = page })
hi('WinSeparator', { fg = mix(base, fg, 0.2) })
hi('NonText', { fg = faint })
hi('Whitespace', { fg = mix(base, fg, 0.16) })
hi('EndOfBuffer', { fg = mix(base, fg, 0.16) })
hi('SpecialKey', { fg = faint })
hi('Conceal', { fg = faint })
hi('Directory', { fg = c['function'].color })
hi('Title', ink(c.heading, { bold = true }))
hi('ErrorMsg', { fg = c.error })
hi('WarningMsg', { fg = c.warning })
hi('MoreMsg', { fg = c.string.color })
hi('Question', { fg = c.string.color })
hi('ModeMsg', { fg = fg, bold = true })
hi('QuickFixLine', { bg = c.line, bold = true })
hi('SpellBad', { undercurl = true, sp = c.error })
hi('SpellCap', { undercurl = true, sp = c.warning })
hi('SpellRare', { undercurl = true, sp = c.changed })
hi('SpellLocal', { undercurl = true, sp = c.added })

-- Code.
hi('Comment', ink(c.comment))
hi('Constant', ink(c.constant))
hi('String', ink(c.string))
hi('Character', ink(c.string))
hi('Number', ink(c.number))
hi('Float', ink(c.number))
hi('Boolean', ink(c.constant))
hi('Identifier', ink(c.variable))
hi('Function', ink(c['function']))
hi('Statement', ink(c.keyword))
hi('Operator', ink(c.operator))
hi('PreProc', ink(c.keyword))
hi('Type', ink(c.type))
hi('StorageClass', ink(c.storage))
hi('Special', ink(c.escape))
hi('SpecialComment', ink(c.comment))
hi('Tag', ink(c.tag))
hi('Delimiter', ink(c.punctuation))
hi('Underlined', ink(c.link, { underline = true }))
hi('Error', { fg = c.error })
hi('Todo', { fg = c.warning, bold = true })
hi('Added', { fg = c.added })
hi('Changed', { fg = c.changed })
hi('Removed', { fg = c.removed })

-- What the parsers and the language servers tell apart beyond that.
-- Every name is one to a parser: plain, as most themes have them.
hi('@variable', { fg = fg })
hi('@variable.builtin', ink(c.constant))
hi('@variable.parameter', ink(c.parameter))
hi('@variable.member', ink(c.property))
hi('@property', ink(c.property))
hi('@constant.builtin', ink(c.constant))
hi('@function.builtin', ink(c['function']))
hi('@constructor', ink(c.type))
hi('@type.builtin', ink(c.type))
hi('@module', ink(c.type))
hi('@keyword.function', ink(c.storage))
hi('@keyword.type', ink(c.storage))
hi('@keyword.modifier', ink(c.storage))
hi('@attribute', ink(c.attribute))
hi('@tag.attribute', ink(c.attribute))
hi('@tag.delimiter', ink(c.punctuation))
hi('@string.escape', ink(c.escape))
hi('@markup.link', ink(c.link))
hi('@markup.raw', ink(c.string))
hi('@lsp.type.parameter', ink(c.parameter))
hi('@lsp.type.property', ink(c.property))

-- Changes and problems.
hi('DiffAdd', { bg = mix(base, c.added, 0.2) })
hi('DiffChange', { bg = mix(base, c.changed, 0.15) })
hi('DiffDelete', { fg = c.removed, bg = mix(base, c.removed, 0.2) })
hi('DiffText', { bg = mix(base, c.changed, 0.35) })
local problems = { Error = c.error, Warn = c.warning, Info = c['function'].color, Hint = c.comment.color, Ok = c.added }
for kind, color in pairs(problems) do
  hi('Diagnostic' .. kind, { fg = color })
  hi('DiagnosticUnderline' .. kind, { undercurl = true, sp = color })
  hi('DiagnosticVirtualText' .. kind, { fg = color, bg = mix(base, color, 0.1) })
end
hi('DiagnosticUnnecessary', { fg = c.comment.color })
hi('DiagnosticDeprecated', { strikethrough = true, sp = c.comment.color })
