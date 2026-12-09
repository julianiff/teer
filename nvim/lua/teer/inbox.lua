--- The inbox of teer.nvim: a pop-up that lists the items of the server.
--- What waits for you comes first, then what is with the agent or the
--- author, then what has a problem. While it is open it follows the
--- server; `j` and `k` go from item to item, and its keys (or a double
--- click) work on the item under the cursor.

local M = {}

local ns = vim.api.nvim_create_namespace('teer.inbox')
local NAME = 'teer://inbox'

--- The buffer, what its keys call (`M.open`), the items shown with more
--- of what teer knows (by id), and what the buffer shows now: the item of
--- each line and the first line of each item.
local state = { buf = nil, win = nil, handlers = nil, more = {}, rows = {}, heads = {} }

local level_hl = { close = 'DiagnosticError', look = 'DiagnosticWarn', routine = 'DiagnosticHint' }
local groups = {
  { 'Waits for you', 'Title' },
  { 'With the agent or the author', 'Title' },
  { 'Has a problem', 'DiagnosticError' },
}
--- How many lines of a pull request's description show before `p`.
local DESCRIPTION_LINES = 3
local KEYS = ' <cr> open · t new tab · p more · s send · dd remove · q close '

--- 1: it waits for the user, 2: what was flagged is out, 3: it has no review.
local function group_of(item)
  if item.problem then
    return 3
  end
  return item.turn == 'yours' and 1 or 2
end

--- The seconds since 1970 of a time of the server (`2026-12-07T10:00:00.5Z`).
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
local function age(stamp, now)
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

--- `owner/repo` of a git remote URL, in lower case (`git@host:Owner/Repo.git`,
--- `https://host/owner/repo`); nil when it has no such end.
function M.slug(url)
  local path = vim.trim(url):gsub('/+$', ''):gsub('%.git$', '')
  local owner, repo = path:match('[:/]([^/:]+)/([^/]+)$')
  return owner and (owner .. '/' .. repo):lower() or nil
end

--- The units of `item` that wait for a decision.
function M.waits(item)
  local c = item.counts
  return c.close + c.look + c.routine
end

--- What the inbox says about `items` (in the order of the server). `opts`:
--- `open` (the id of the item this Neovim follows), `now` (seconds since
--- 1970), `connected` (false: no server answers), `more` (ids shown with
--- more), `hidden` (how many items the caller left out), `first` (`{ title,
--- ids }`: the items with these ids come first, under `title`, and the
--- groups hold the rest). Returns the lines, the highlights as `{ row, from, to, group }`
--- (rows and columns from 0), the item id of each line (`rows[lnum]`),
--- and the first line of each item (`heads[id]`).
function M.render(items, opts)
  opts = opts or {}
  local now, more = opts.now or os.time(), opts.more or {}
  local lines, hls, rows, heads = {}, {}, {}, {}

  --- One line of parts `{ text, highlight }`, for item `id`.
  local function add(parts, id)
    local text = ''
    for _, part in ipairs(parts) do
      if part[2] then
        hls[#hls + 1] = { #lines, #text, #text + #part[1], part[2] }
      end
      text = text .. part[1]
    end
    lines[#lines + 1] = text
    rows[#lines] = id
  end
  --- `text` with each of its lines under the item, as one highlight.
  local function block(text, hl, id, lead)
    for i, part in ipairs(vim.split(text, '\n')) do
      add({ { '    ' .. (i == 1 and lead or '') .. part, hl } }, id)
    end
  end

  local yours = 0
  for _, item in ipairs(items) do
    yours = yours + (group_of(item) == 1 and 1 or 0)
  end
  local count = yours == 0 and 'none waits for you'
    or ('%d %s for you'):format(yours, yours == 1 and 'waits' or 'wait')
  add({ { 'teer inbox', 'Title' }, { ' · ' .. count, 'Comment' } })
  if opts.connected == false then
    add({ { 'No teer server answers: this is what it said last. R starts it.', 'DiagnosticWarn' } })
  end
  --- How many items the caller left out, in words.
  local function hidden()
    local n = opts.hidden or 0
    if n > 0 then
      add({})
      add({
        {
          ('%d item%s not shown: the code is not checked out, or teer has no review of it.'):format(
            n,
            n == 1 and ' is' or 's are'
          ),
          'Comment',
        },
      })
    end
  end
  if #items == 0 then
    add({})
    add({ { (opts.hidden or 0) > 0 and 'No item can be opened.' or 'The inbox is empty.', 'Normal' } })
    if (opts.hidden or 0) == 0 then
      add({ { 'An item comes when an agent stops, or with :Teer in a repository.', 'Comment' } })
    end
    hidden()
    return lines, hls, rows, heads
  end

  local function item_lines(item)
    local id, c = item.id, item.counts
    local where = item.pr and ('#' .. item.pr.number) or item.branch
    local head = {
      { '  ' },
      { vim.fs.basename(item.repo), 'Directory' },
      { '  ' .. item.title },
      { where and ('  [' .. where .. ']') or '', 'Identifier' },
      { '  ' .. age(item.updated_at, now), 'Comment' },
    }
    if id == opts.open then
      head[#head + 1] = { ' · open here', 'DiagnosticOk' }
    end
    add(head, id)
    heads[id] = #lines

    local parts = { { '    ' } }
    local function word(text, hl)
      if #parts > 1 then
        parts[#parts + 1] = { ' · ', 'Comment' }
      end
      parts[#parts + 1] = { text, hl }
    end
    for _, level in ipairs({ 'close', 'look', 'routine' }) do
      if c[level] > 0 then
        word(('%d %s'):format(c[level], level), level_hl[level])
      end
    end
    if item.fetch then
      word('not fetched yet: <cr> fetches it', 'Comment')
    elseif M.waits(item) == 0 then
      word(c.units == 0 and 'no units' or 'none waits', 'Comment')
    end
    if c.units > 0 then
      word(('%d/%d accepted'):format(c.accepted, c.units), c.accepted == c.units and 'DiagnosticOk' or nil)
    end
    if c.flagged > 0 then
      word(('%d flagged'):format(c.flagged), 'DiagnosticWarn')
    end
    if (item.fix_rounds or 0) > 0 then
      word(('fix round %d'):format(item.fix_rounds), 'DiagnosticInfo')
    end
    if item.prepared == 'running' then
      word('teer describes the units now', 'Comment')
    elseif item.prepared == 'failed' then
      word('the model did not describe the units', 'DiagnosticWarn')
    end
    add(parts, id)

    local all = more[id]
    if item.problem then
      block(item.problem, 'DiagnosticError', id, '')
    end
    if item.sent then
      block(item.sent, 'DiagnosticInfo', id, '')
    end
    if item.summary and item.summary ~= '' then
      block(all and item.summary or vim.split(item.summary, '\n')[1], nil, id, 'the agent: ')
    end
    if item.description and item.description ~= '' then
      -- The start of it; `p` shows all.
      local text = item.description
      if not all then
        local some = {}
        for _, line in ipairs(vim.split(text, '\n')) do
          if vim.trim(line) ~= '' and #some < DESCRIPTION_LINES then
            some[#some + 1] = line
          end
        end
        text = table.concat(some, '\n')
      end
      block(text, 'Comment', id, '')
    end
    if all then
      local fix = item.auto_fix
      if fix then
        block(
          ('teer started %d fix round%s by itself. It told the agent:'):format(fix.rounds, fix.rounds == 1 and '' or 's'),
          'Comment',
          id,
          ''
        )
        block(fix.text, nil, id, '')
      end
      if item.agent then
        block(('agent: %s in %s'):format(item.agent.agent, item.agent.cwd), 'Comment', id, '')
      end
      if item.pr then
        block(item.pr.url, 'Comment', id, '')
      end
      block('code: ' .. item.repo, 'Comment', id, '')
    end
  end

  local top = opts.first and opts.first.ids or {}
  local titled = false
  for _, item in ipairs(items) do
    if top[item.id] then
      add({})
      if not titled then
        add({ { opts.first.title, 'Title' } })
        titled = true
      end
      item_lines(item)
    end
  end
  for n, group in ipairs(groups) do
    local first = true
    for _, item in ipairs(items) do
      if group_of(item) == n and not top[item.id] then
        add({})
        if first then
          add({ { group[1], group[2] } })
          first = false
        end
        item_lines(item)
      end
    end
  end
  hidden()
  return lines, hls, rows, heads
end

--- The pop-up, while it is open.
local function window()
  return state.win and vim.api.nvim_win_is_valid(state.win) and state.win or nil
end

function M.is_open()
  return window() ~= nil
end

--- The most columns the pop-up takes: a longer line goes on in the next row.
local MAX_WIDTH = 100

--- Where the pop-up is for `lines`: in the middle, as wide as its longest
--- line and its keys, inside the screen and `MAX_WIDTH`, and `rows` high
--- (default: one row for each line).
local function shape(lines, rows)
  local width = vim.fn.strdisplaywidth(KEYS)
  for _, line in ipairs(lines) do
    width = math.max(width, vim.fn.strdisplaywidth(line) + 2)
  end
  width = math.max(math.min(width, vim.o.columns - 4, MAX_WIDTH), 20)
  local height = math.max(math.min(rows or #lines, vim.o.lines - 6), 1)
  return {
    relative = 'editor',
    width = width,
    height = height,
    row = math.max(math.floor((vim.o.lines - height) / 2) - 1, 0),
    col = math.max(math.floor((vim.o.columns - width) / 2), 0),
  }
end

--- Write the inbox again from what the server says now. The cursor
--- stays on its item, and the pop-up takes the size of the text.
function M.redraw()
  local buf, win = state.buf, window()
  if not (win and buf and vim.api.nvim_buf_is_valid(buf) and state.handlers) then
    return
  end
  local line = vim.api.nvim_win_get_cursor(win)[1]
  local id = state.rows[line]
  local items, open, connected, hidden, first = state.handlers.source()
  local lines, hls, rows, heads =
    M.render(items, { open = open, connected = connected, hidden = hidden, first = first, more = state.more })
  vim.bo[buf].modifiable = true
  vim.api.nvim_buf_set_lines(buf, 0, -1, false, lines)
  vim.bo[buf].modifiable = false
  vim.api.nvim_buf_clear_namespace(buf, ns, 0, -1)
  for _, hl in ipairs(hls) do
    vim.api.nvim_buf_set_extmark(buf, ns, hl[1], hl[2], { end_col = hl[3], hl_group = hl[4] })
  end
  -- The width first: it says how many rows the lines take.
  vim.api.nvim_win_set_config(win, shape(lines))
  vim.api.nvim_win_set_config(win, shape(lines, vim.api.nvim_win_text_height(win, {}).all))
  if id and rows[line] ~= id then
    line = heads[id] or line
  end
  pcall(vim.api.nvim_win_set_cursor, win, { math.min(line, #lines), 0 })
  state.rows, state.heads = rows, heads
end

--- The item under the cursor, as the server gave it; nil on no item.
function M.item_here()
  local id = state.rows[vim.api.nvim_win_get_cursor(0)[1]]
  if not id or not state.handlers then
    return nil
  end
  for _, item in ipairs((state.handlers.source())) do
    if item.id == id then
      return item
    end
  end
end

--- Go to the first line of the next (`step` 1) or previous (-1) item.
local function move(step)
  local line = vim.api.nvim_win_get_cursor(0)[1]
  local to
  for _, head in pairs(state.heads) do
    if step > 0 and head > line and (not to or head < to) then
      to = head
    elseif step < 0 and head < line and (not to or head > to) then
      to = head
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
  vim.bo[buf].filetype = 'teer-inbox'
  state.buf, state.rows, state.heads = buf, {}, {}

  local function key(lhs, what, run)
    vim.keymap.set('n', lhs, run, { buffer = buf, nowait = lhs ~= 'dd', silent = true, desc = 'teer: ' .. what })
  end
  --- Call handler `name` with the item under the cursor. With `leave`,
  --- the pop-up closes first: the handler works in the window below it.
  local function on_item(name, leave, ...)
    local rest = { ... }
    return function()
      local item = M.item_here()
      if not item then
        return vim.notify('teer: no item is on this line', vim.log.levels.INFO)
      end
      if leave then
        M.close()
      end
      state.handlers[name](item, unpack(rest))
    end
  end
  for _, lhs in ipairs({ '<cr>', 'o', 'l', '<2-LeftMouse>' }) do
    key(lhs, 'open the item', on_item('open', true, false))
  end
  key('t', 'open the item in a new tab', on_item('open', true, true))
  key('s', 'send what is flagged', on_item('send', false))
  key('dd', 'take the item out of the inbox', on_item('remove', false))
  key('p', 'more or less about the item', function()
    local item = M.item_here()
    if item then
      state.more[item.id] = not state.more[item.id] or nil
      M.redraw()
    end
  end)
  for _, lhs in ipairs({ 'j', '<down>', '<tab>' }) do
    key(lhs, 'next item', function()
      move(1)
    end)
  end
  for _, lhs in ipairs({ 'k', '<up>', '<s-tab>' }) do
    key(lhs, 'previous item', function()
      move(-1)
    end)
  end
  key('R', 'read the inbox again', function()
    state.handlers.refresh()
    M.redraw()
  end)
  key('q', 'close the inbox', M.close)
  key('<esc>', 'close the inbox', M.close)
  -- The pop-up goes when the cursor leaves it.
  vim.api.nvim_create_autocmd('WinLeave', {
    buffer = buf,
    callback = function()
      vim.schedule(M.close)
    end,
  })
  return buf
end

--- Show the inbox as a pop-up and go into it, on the first item.
--- `handlers`: `source()` gives the items, the id of the open item,
--- whether the server answers, how many items it left out, and what
--- comes first (`first` of `M.render`); `open(item, tab)`, `send(item)`,
--- `remove(item)` and `refresh()` are what the keys call.
function M.open(handlers)
  state.handlers = handlers
  local win = window()
  if not win then
    local config = shape({})
    config.style, config.border = 'minimal', 'rounded'
    config.footer, config.footer_pos = KEYS, 'center'
    win = vim.api.nvim_open_win(buffer(), true, config)
    local wo = vim.wo[win]
    -- A long line goes on in the next row, at a word, under its own start.
    wo.wrap, wo.linebreak, wo.breakindent = true, true, true
    wo.cursorline, wo.winfixbuf = true, true
    state.win, state.rows, state.heads = win, {}, {}
  end
  vim.api.nvim_set_current_win(win)
  M.redraw()
  if not state.rows[vim.api.nvim_win_get_cursor(win)[1]] then
    local first
    for _, head in pairs(state.heads) do
      first = math.min(first or head, head)
    end
    if first then
      vim.api.nvim_win_set_cursor(win, { first, 0 })
    end
  end
end

function M.close()
  local win = window()
  state.win = nil
  if win then
    pcall(vim.api.nvim_win_close, win, true)
  end
end

--- The text of the inbox, as it is shown.
function M.text()
  if not (state.buf and vim.api.nvim_buf_is_valid(state.buf)) then
    return {}
  end
  return vim.api.nvim_buf_get_lines(state.buf, 0, -1, false)
end

return M
