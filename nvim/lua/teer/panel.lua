--- The panel of teer.nvim: a window beside the code that says what teer
--- knows about the unit under the cursor, so nothing of it has to be
--- written into the code. It follows the cursor; a finding that points at
--- the cursor line comes first and is marked.

local M = {}

local ns = vim.api.nvim_create_namespace('teer.panel')
local NAME = 'teer://panel'

--- The window and the buffer of the panel, while it is open.
local state = { win = nil, buf = nil }

local level_hl = {
  close = 'DiagnosticError',
  look = 'DiagnosticWarn',
  routine = 'DiagnosticHint',
  same = 'Comment',
}
--- In front of a line: its colour says the level or the risk.
local BAR = '▌'
local decision_text = { pending = 'waits', accepted = 'accepted', flagged = 'flagged' }
local decision_hl = { pending = 'DiagnosticHint', accepted = 'DiagnosticOk', flagged = 'DiagnosticWarn' }
local risk_hl = { high = 'DiagnosticError', medium = 'DiagnosticWarn', low = 'DiagnosticHint' }
local fix_text = {
  sent = 'with the agent now',
  fixed = 'the agent changed it: check the fix',
  not_fixed = 'the agent did not fix it',
}

--- Whether `finding` points at line `line` of the new file.
function M.cites(finding, line)
  for _, ref in ipairs(finding.lines or {}) do
    if ref.side == 'new' and ref.line == line then
      return true
    end
  end
  return false
end

--- The lines of the new file `finding` points at, in words; nil for none.
local function places(finding)
  local lines = {}
  for _, ref in ipairs(finding.lines or {}) do
    if ref.side == 'new' then
      lines[#lines + 1] = ref.line
    end
  end
  if #lines == 0 then
    return nil
  end
  table.sort(lines)
  return (#lines == 1 and 'line ' or 'lines ') .. table.concat(lines, ', ')
end

--- `unit` in a glance: what the model says it does now and what to check
--- (`explain`), else its one sentence (`summary`); nil when it has none.
function M.short(unit)
  for _, text in ipairs({ unit.explain or '', unit.summary or '' }) do
    if text ~= '' then
      return text
    end
  end
end

--- The one line under the cursor line `line` of `unit`, as chunks of
--- `{ text, highlight }`: the finding that points at the line, else the
--- unit in a glance. nil when there is nothing to say.
function M.line(unit, line)
  for _, finding in ipairs(unit.findings or {}) do
    if M.cites(finding, line) then
      return { { BAR, risk_hl[finding.risk] or 'Normal' }, { ' ' .. finding.statement, 'Comment' } }
    end
  end
  local short = M.short(unit)
  if short then
    return { { BAR, level_hl[unit.level] or 'Normal' }, { ' ' .. short, 'Comment' } }
  end
end

--- What the panel says about `unit` with the cursor on `line` (nil: no
--- line, as in the quickfix window): its lines, and the highlights as
--- `{ row, from, to, group }` (rows and columns from 0, `to` -1: the end).
--- Without a unit: one line that says so.
function M.render(unit, line)
  local lines, hls = {}, {}
  local function add(text, hl, indent)
    local pad = string.rep(' ', indent or 0)
    for _, part in ipairs(vim.split(text, '\n')) do
      lines[#lines + 1] = pad .. part
      if hl then
        hls[#hls + 1] = { #lines - 1, #pad, -1, hl }
      end
    end
  end
  local function head(text)
    add('')
    add(text, 'Title')
  end

  if not unit then
    add('No unit of the review is on this line.', 'Comment')
    return lines, hls
  end

  add(unit.symbol, 'Function')
  add(('%s · %s'):format(unit.kind, unit.status), 'Comment')
  -- The colour of the bar is the level.
  local decision = decision_text[unit.decision] or unit.decision
  if unit.auto_accepted then
    decision = decision .. ' by teer'
  end
  lines[#lines + 1] = BAR .. ' ' .. decision
  hls[#hls + 1] = { #lines - 1, 0, #BAR, level_hl[unit.level] or 'Normal' }
  hls[#hls + 1] = { #lines - 1, #BAR + 1, -1, decision_hl[unit.decision] or 'Normal' }
  if unit.fix then
    add(fix_text[unit.fix] or unit.fix, 'DiagnosticInfo')
  end

  -- What points at the cursor line comes first.
  local here, rest = {}, {}
  for i, finding in ipairs(unit.findings or {}) do
    local to = (line and M.cites(finding, line)) and here or rest
    to[#to + 1] = { i, finding }
  end
  local function finding_lines(entry, on_line)
    local i, finding = entry[1], entry[2]
    -- The colour of the bar is the risk.
    local words = { ('%d.'):format(i) }
    if finding.marker ~= '' then
      words[#words + 1] = finding.marker
    end
    words[#words + 1] = places(finding)
    lines[#lines + 1] = BAR .. ' ' .. table.concat(words, ' · '):gsub('^(%d+%.) · ', '%1 ')
    hls[#hls + 1] = { #lines - 1, 0, #BAR, risk_hl[finding.risk] or 'Normal' }
    hls[#hls + 1] = { #lines - 1, #BAR, -1, 'Comment' }
    add(finding.statement, on_line and 'Normal' or nil, 3)
    if finding.useful ~= nil then
      add(finding.useful and 'you marked it useful' or 'you marked it not useful', 'Comment', 3)
    end
  end
  if #here > 0 then
    head('On this line')
    for _, entry in ipairs(here) do
      finding_lines(entry, true)
    end
  end
  if #rest > 0 then
    head(#here > 0 and 'Other findings' or 'Findings')
    for _, entry in ipairs(rest) do
      finding_lines(entry, false)
    end
  end

  local short = M.short(unit)
  if short then
    head('In short')
    add(short, nil, 3)
  end
  if unit.reasons and #unit.reasons > 0 then
    head('Why')
    for _, reason in ipairs(unit.reasons) do
      add('- ' .. reason, nil, 3)
    end
  end
  if unit.note then
    head(unit.note.stale and 'Your note (the code changed since)' or 'Your note')
    add(unit.note.text, nil, 3)
  end
  if unit.proposal then
    head('Proposed change')
    add(unit.proposal.summary, nil, 3)
    for _, hunk in ipairs(unit.proposal.hunks or {}) do
      local span = hunk.lines.start == hunk.lines['end'] and tostring(hunk.lines.start)
        or ('%d-%d'):format(hunk.lines.start, hunk.lines['end'])
      add(('- %s:%s (%s) %s'):format(hunk.file, span, hunk.state, hunk.why), nil, 3)
    end
    add(':TeerPut puts it in · :TeerDrop drops it', 'Comment', 3)
  end
  if unit.answer and unit.answer ~= '' then
    head("The agent's answer")
    add(unit.answer, nil, 3)
  end
  if #(unit.findings or {}) == 0 and not short then
    add('')
    add(unit.prep == 'Pending' and 'teer reads it now.' or 'No finding.', 'Comment')
  end
  return lines, hls
end

function M.is_open()
  return state.win ~= nil and vim.api.nvim_win_is_valid(state.win)
end

--- The window of the panel, or nil.
function M.win()
  return M.is_open() and state.win or nil
end

local function buffer()
  if state.buf and vim.api.nvim_buf_is_valid(state.buf) then
    return state.buf
  end
  local buf = vim.api.nvim_create_buf(false, true)
  vim.api.nvim_buf_set_name(buf, NAME)
  vim.bo[buf].buftype = 'nofile'
  vim.bo[buf].bufhidden = 'hide'
  vim.bo[buf].swapfile = false
  vim.bo[buf].modifiable = false
  vim.bo[buf].filetype = 'teer-panel'
  state.buf = buf
  return buf
end

--- Open the panel at `position` (`right`, `left` or `bottom`) with `size` columns
--- or rows. The cursor stays where it is.
function M.open(position, size)
  if M.is_open() then
    return
  end
  local bottom = position == 'bottom'
  local config = { split = bottom and 'below' or (position == 'left' and 'left' or 'right'), win = -1 }
  config[bottom and 'height' or 'width'] = size
  local win = vim.api.nvim_open_win(buffer(), false, config)
  local wo = vim.wo[win]
  wo.number, wo.relativenumber, wo.signcolumn, wo.foldcolumn = false, false, 'no', '0'
  wo.wrap, wo.linebreak, wo.breakindent = true, true, true
  wo.cursorline, wo.list, wo.spell = false, false, false
  wo.winfixwidth, wo.winfixheight = not bottom, bottom
  wo.statusline = 'teer'
  state.win = win
end

function M.close()
  if M.is_open() then
    pcall(vim.api.nvim_win_close, state.win, true)
  end
  state.win = nil
end

--- Show what `M.render` gave. The view goes to the top: what is on the
--- cursor line is there.
function M.show(lines, hls)
  if not M.is_open() then
    return
  end
  local buf = buffer()
  vim.bo[buf].modifiable = true
  vim.api.nvim_buf_set_lines(buf, 0, -1, false, lines)
  vim.bo[buf].modifiable = false
  vim.api.nvim_buf_clear_namespace(buf, ns, 0, -1)
  for _, hl in ipairs(hls) do
    local row, from, to, group = hl[1], hl[2], hl[3], hl[4]
    local text = lines[row + 1] or ''
    vim.api.nvim_buf_set_extmark(buf, ns, row, math.min(from, #text), {
      end_col = to == -1 and #text or math.min(to, #text),
      hl_group = group,
    })
  end
  pcall(vim.api.nvim_win_set_cursor, state.win, { 1, 0 })
end

--- The text of the panel, as it is shown.
function M.text()
  if not (state.buf and vim.api.nvim_buf_is_valid(state.buf)) then
    return {}
  end
  return vim.api.nvim_buf_get_lines(state.buf, 0, -1, false)
end

return M
