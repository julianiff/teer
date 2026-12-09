--- The picker of teer.nvim: a pop-up that lists what there is to review
--- in this repository, in two tabs. The first has the pull requests that
--- ask for your review, the second the local changes: each worktree with
--- uncommitted files or a branch its base does not have. Both are asked
--- when the pop-up opens (`teer prs`, `teer changes`); nothing waits in
--- the background.

local M = {}

local ns = vim.api.nvim_create_namespace('teer.picker')
local NAME = 'teer://pick'
local KEYS = ' <cr> open · <tab> other tab · R read again · q close '
local TABS = { 'Pull requests', 'Local changes' }

--- The buffer and window, what the keys call (`M.open`), the tab shown,
--- what each tab has (`rows`, or `err`, or `loading`), and the row of each
--- line of the buffer.
local state = { buf = nil, win = nil, handlers = nil, tab = 1, lists = { {}, {} }, rows = {} }

--- The seconds since 1970 of a time of GitHub (`2026-12-07T10:00:00Z`).
local function epoch(stamp)
  local y, mo, d, h, mi, s = tostring(stamp):match('^(%d+)-(%d+)-(%d+)T(%d+):(%d+):(%d+)')
  if not y then
    return nil
  end
  y, mo, d = tonumber(y), tonumber(mo), tonumber(d)
  if mo <= 2 then
    y = y - 1
  end
  local era = math.floor(y / 400)
  local yoe = y - era * 400
  local doy = math.floor((153 * (mo + (mo > 2 and -3 or 9)) + 2) / 5) + d - 1
  local doe = yoe * 365 + math.floor(yoe / 4) - math.floor(yoe / 100) + doy
  return (era * 146097 + doe - 719468) * 86400 + h * 3600 + mi * 60 + s
end

--- How long ago `stamp` was at `now`, in words; '' when it can't be read.
function M.age(stamp, now)
  local at = epoch(stamp)
  if not at then
    return ''
  end
  local s = math.max(now - at, 0)
  if s < 60 then
    return 'now'
  elseif s < 3600 then
    return ('%d min'):format(s / 60)
  elseif s < 86400 then
    return ('%d h'):format(s / 3600)
  end
  return ('%d d'):format(s / 86400)
end

local function files(n)
  return ('%d file%s'):format(n, n == 1 and '' or 's')
end

--- The line of a pull request: `#12  title · author · 2 d`.
local function pr_line(pr, now)
  local parts = { ('#%-4d %s'):format(pr.number, pr.title) }
  if pr.draft then
    parts[1] = parts[1] .. ' (draft)'
  end
  if pr.author ~= '' then
    parts[#parts + 1] = pr.author
  end
  local age = M.age(pr.updated_at, now)
  if age ~= '' then
    parts[#parts + 1] = age
  end
  return table.concat(parts, ' · ')
end

--- The line of a local change: `teer  feat/pay · uncommitted, 3 files`.
local function change_line(change)
  local what = change.base and ('branch since %s, %s'):format(change.base, files(change.files))
    or ('uncommitted, %s'):format(files(change.files))
  local parts = { ('%s  %s'):format(change.name, change.branch or '(no branch)'), what }
  if change.agent then
    parts[#parts + 1] = change.agent .. ' runs here'
  end
  if change.current then
    parts[#parts + 1] = 'here'
  end
  return table.concat(parts, ' · ')
end

--- The text of the pop-up for tab `tab` of `lists`: the lines, their
--- highlights (`{ line, from, to, group }`, 0-based), and the row of each
--- line (1-based) that has one. `now`: the seconds since 1970.
function M.render(lists, tab, now)
  local lines, hls, rows = {}, {}, {}
  local head, col = ' ', 1
  for i, title in ipairs(TABS) do
    local list = lists[i]
    local label = list.rows and ('%s (%d)'):format(title, #list.rows) or title
    hls[#hls + 1] = { 0, col, col + #label, i == tab and 'Title' or 'Comment' }
    head = head .. label .. (i < #TABS and '   ' or '')
    col = col + #label + 3
  end
  lines[1], lines[2] = head, ''
  local list = lists[tab]
  local function quiet(text, group)
    lines[#lines + 1] = ' ' .. text
    hls[#hls + 1] = { #lines - 1, 0, -1, group or 'Comment' }
  end
  if list.loading then
    quiet(tab == 1 and 'asking GitHub…' or 'reading the worktrees…')
  elseif list.err then
    for _, line in ipairs(vim.split(list.err, '\n', { trimempty = true })) do
      quiet(line, 'DiagnosticWarn')
    end
  elseif #(list.rows or {}) == 0 then
    quiet(tab == 1 and 'No pull request asks for your review here.' or 'No local change is here.')
  else
    for _, row in ipairs(list.rows) do
      lines[#lines + 1] = ' ' .. (tab == 1 and pr_line(row, now) or change_line(row))
      rows[#lines] = row
      if tab == 1 then
        local to = lines[#lines]:find(' ', 3, true) or 2
        hls[#hls + 1] = { #lines - 1, 1, to, 'Identifier' }
      end
    end
  end
  return lines, hls, rows
end

--- The pop-up, while it is open.
local function window()
  return state.win and vim.api.nvim_win_is_valid(state.win) and state.win or nil
end

function M.is_open()
  return window() ~= nil
end

local MAX_WIDTH = 100

--- Where the pop-up is for `lines`: in the middle, as wide as its longest
--- line and its keys, inside the screen and `MAX_WIDTH`.
local function shape(lines)
  local width = vim.fn.strdisplaywidth(KEYS)
  for _, line in ipairs(lines) do
    width = math.max(width, vim.fn.strdisplaywidth(line) + 2)
  end
  width = math.max(math.min(width, vim.o.columns - 4, MAX_WIDTH), 20)
  local height = math.max(math.min(#lines, vim.o.lines - 6), 3)
  return {
    relative = 'editor',
    width = width,
    height = height,
    row = math.max(math.floor((vim.o.lines - height) / 2) - 1, 0),
    col = math.max(math.floor((vim.o.columns - width) / 2), 0),
  }
end

--- The first line with a row at or after `line`, else the last one before.
local function row_near(line)
  local best
  for at in pairs(state.rows) do
    if at >= line and (not best or best < line or at < best) then
      best = at
    elseif at < line and (not best or (best < line and at > best)) then
      best = at
    end
  end
  return best
end

--- Write the pop-up again from what the lists have now.
function M.redraw()
  local buf, win = state.buf, window()
  if not (win and buf and vim.api.nvim_buf_is_valid(buf)) then
    return
  end
  local line = vim.api.nvim_win_get_cursor(win)[1]
  local lines, hls, rows = M.render(state.lists, state.tab, os.time())
  vim.bo[buf].modifiable = true
  vim.api.nvim_buf_set_lines(buf, 0, -1, false, lines)
  vim.bo[buf].modifiable = false
  vim.api.nvim_buf_clear_namespace(buf, ns, 0, -1)
  for _, hl in ipairs(hls) do
    vim.api.nvim_buf_set_extmark(buf, ns, hl[1], hl[2], {
      end_row = hl[3] == -1 and hl[1] + 1 or hl[1],
      end_col = hl[3] == -1 and 0 or hl[3],
      hl_group = hl[4],
    })
  end
  vim.api.nvim_win_set_config(win, shape(lines))
  state.rows = rows
  pcall(vim.api.nvim_win_set_cursor, win, { row_near(math.max(line, 3)) or math.min(3, #lines), 0 })
end

--- Ask for the rows of tab `tab` again (`handlers.load(tab, done)`); the
--- tab says so until `done(rows, err)` is called.
local function load(tab)
  local list = { loading = true }
  state.lists[tab] = list
  state.handlers.load(tab, function(rows, err)
    -- A later load of the same tab took this one's place.
    if state.lists[tab] ~= list then
      return
    end
    state.lists[tab] = { rows = rows, err = err }
    M.redraw()
  end)
end

--- The row under the cursor: a pull request or a local change.
function M.row_here()
  return state.rows[vim.api.nvim_win_get_cursor(0)[1]]
end

local function show(tab)
  state.tab = tab
  M.redraw()
end

local function move(step)
  local line = vim.api.nvim_win_get_cursor(0)[1]
  local to
  for at in pairs(state.rows) do
    if step > 0 and at > line and (not to or at < to) then
      to = at
    elseif step < 0 and at < line and (not to or at > to) then
      to = at
    end
  end
  if to then
    vim.api.nvim_win_set_cursor(0, { to, 0 })
  end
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
  vim.bo[buf].filetype = 'teer-pick'
  state.buf, state.rows = buf, {}

  local function key(lhs, what, run)
    vim.keymap.set('n', lhs, run, { buffer = buf, nowait = true, silent = true, desc = 'teer: ' .. what })
  end
  for _, lhs in ipairs({ '<cr>', 'o', '<2-LeftMouse>' }) do
    key(lhs, 'open the change', function()
      local row, tab = M.row_here(), state.tab
      if not row then
        return vim.notify('teer: no change is on this line', vim.log.levels.INFO)
      end
      M.close()
      state.handlers.open(tab, row)
    end)
  end
  for _, lhs in ipairs({ '<tab>', '<s-tab>', 'l', 'h', '<right>', '<left>' }) do
    key(lhs, 'the other tab', function()
      show(state.tab % #TABS + 1)
    end)
  end
  for i in ipairs(TABS) do
    key(tostring(i), 'tab ' .. i, function()
      show(i)
    end)
  end
  for _, lhs in ipairs({ 'j', '<down>' }) do
    key(lhs, 'next change', function()
      move(1)
    end)
  end
  for _, lhs in ipairs({ 'k', '<up>' }) do
    key(lhs, 'previous change', function()
      move(-1)
    end)
  end
  key('R', 'read both lists again', function()
    load(1)
    load(2)
    M.redraw()
  end)
  key('q', 'close', M.close)
  key('<esc>', 'close', M.close)
  -- The pop-up goes when the cursor leaves it. A pop-up opened since is
  -- another one: it stays.
  vim.api.nvim_create_autocmd('WinLeave', {
    buffer = buf,
    callback = function()
      local left = state.win
      vim.schedule(function()
        if left and state.win == left then
          M.close()
        end
      end)
    end,
  })
  return buf
end

--- Show the picker and go into it. `handlers.load(tab, done)` asks for
--- the rows of a tab (1: pull requests, 2: local changes) and calls
--- `done(rows, err)`; `handlers.open(tab, row)` is what `<cr>` calls.
--- `tab`: the tab to show first (default: the one shown last).
function M.open(handlers, tab)
  state.handlers = handlers
  state.tab = tab or state.tab
  local win = window()
  if not win then
    local config = shape({})
    config.style, config.border = 'minimal', 'rounded'
    config.title, config.title_pos = ' teer ', 'center'
    config.footer, config.footer_pos = KEYS, 'center'
    win = vim.api.nvim_open_win(buffer(), true, config)
    local wo = vim.wo[win]
    wo.wrap, wo.cursorline, wo.winfixbuf = false, true, true
    state.win, state.rows = win, {}
  end
  vim.api.nvim_set_current_win(win)
  load(1)
  load(2)
  M.redraw()
end

function M.close()
  local win = window()
  state.win = nil
  if win then
    pcall(vim.api.nvim_win_close, win, true)
  end
end

--- The text of the picker, as it is shown.
function M.text()
  if not (state.buf and vim.api.nvim_buf_is_valid(state.buf)) then
    return {}
  end
  return vim.api.nvim_buf_get_lines(state.buf, 0, -1, false)
end

return M
