-- The test of teer.nvim, run by headless Neovim (tests/it/nvim.rs):
--
--   nvim --headless -u NONE -i NONE --cmd 'set rtp+=<repo>/nvim' -l nvim/tests/run.lua <git repository> <scenario>
--
-- $TEER_TEST_BIN is the teer binary, $TEER_DATA_DIR the data dir of the
-- server. The repository has three changed functions: `pay` (lines 1-2)
-- and `refund` (5-6) of `pay.py`, `tax` (4-5) of `tax.py`; each change is
-- the last line of its unit.
--
-- Scenario `review`: the data dir is empty and no server runs. The plugin
-- starts one, and it stays up: the caller stops it.
-- Scenario `findings`: the server runs, the item is in its inbox, and
-- `pay` has one finding on line 2.

local repo = assert(arg[1], 'usage: run.lua <git repository> <scenario>')
local scenario = arg[2] or 'review'
local bin = assert(vim.env.TEER_TEST_BIN, '$TEER_TEST_BIN is not set')
local plugin_dir = vim.fn.fnamemodify(arg[0], ':p:h:h')

local PATIENCE = 20000

local function check(ok, what)
  if not ok then
    error(what, 2)
  end
end

--- Wait until `done()` is true.
local function wait(done, what)
  if not vim.wait(PATIENCE, done, 20) then
    error('not in time: ' .. what, 2)
  end
end

--- What the plugin said (`vim.notify`), newest last.
local said = {}
vim.notify = function(msg)
  said[#said + 1] = msg
end

local function last_said()
  return said[#said] or ''
end

--- True when the plugin said something that holds `text` since `from`.
local function said_since(from, text)
  for i = from + 1, #said do
    if said[i]:find(text, 1, true) then
      return true
    end
  end
  return false
end

--- Our quickfix entries, by unit id (`pay.py::pay`).
local function entries()
  local by_unit = {}
  for _, entry in ipairs(vim.fn.getqflist({ items = 0 }).items) do
    by_unit[entry.user_data] = entry
  end
  return by_unit
end

local function entry_of(unit)
  return entries()[unit] or { text = '(no entry)' }
end

local function here()
  return vim.fs.basename(vim.api.nvim_buf_get_name(0))
end

local function line()
  return vim.api.nvim_win_get_cursor(0)[1]
end

--- Go to `file` of the repository, line `lnum`.
local function at(file, lnum)
  vim.cmd.edit(vim.fn.fnameescape(repo .. '/' .. file))
  vim.api.nvim_win_set_cursor(0, { lnum, 0 })
end

--- The teer marks of the buffer of `file`: the text by line (1-based).
local function marks(file)
  local buf = vim.fn.bufnr(repo .. '/' .. file)
  local ns = vim.api.nvim_get_namespaces().teer
  local by_line = {}
  for _, mark in ipairs(vim.api.nvim_buf_get_extmarks(buf, ns, 0, -1, { details = true })) do
    by_line[mark[2] + 1] = mark[4].virt_text[1][1]
  end
  return by_line
end

local function teer_cli(...)
  return vim.system({ bin, ... }, { text = true }):wait()
end

--- The first item of the inbox, as `teer ls --json` prints it.
local function server_item()
  local out = teer_cli('ls', '--json')
  check(out.code == 0, 'teer ls --json failed: ' .. out.stderr)
  return vim.json.decode(out.stdout)[1]
end

local PAY, REFUND, TAX = 'pay.py::pay', 'pay.py::refund', 'tax.py::tax'
--- Where each unit begins, and the line its change is on.
local first_line = { [PAY] = 1, [REFUND] = 5, [TAX] = 4 }
local changed_line = { [PAY] = 2, [REFUND] = 6, [TAX] = 5 }

--- The unit of `review` with id `id`.
local function unit_of(review, id)
  for _, unit in ipairs(review and review.units or {}) do
    if unit.id == id then
      return unit
    end
  end
end

-- The binary ---------------------------------------------------------------

--- A binary that is not there, and one from before `--print-socket`.
local function binaries()
  local Client = require('teer.client')
  local about, err = Client.endpoint(repo .. '/no-teer')
  check(not about and err:find("can't run", 1, true), 'a missing binary: ' .. tostring(err))
  check(err:find('set the bin option', 1, true), 'a missing binary says what to do: ' .. err)

  local old = vim.fn.tempname()
  vim.fn.writefile({
    '#!/bin/sh',
    [[echo "error: unexpected argument '--print-socket' found" >&2]],
    'exit 2',
  }, old)
  vim.fn.setfperm(old, 'rwx------')
  about, err = Client.endpoint(old)
  check(not about and err:find('too old', 1, true), 'an old binary: ' .. tostring(err))
  check(err:find('Update teer', 1, true), 'an old binary says what to do: ' .. err)

  local other = vim.fn.tempname()
  vim.fn.writefile({ '#!/bin/sh', [[echo '{"socket":"/tmp/x.sock","build":"9.0.0","protocol":99}']] }, other)
  vim.fn.setfperm(other, 'rwx------')
  about, err = Client.endpoint(other)
  check(not about and err:find('protocol 99', 1, true), 'another protocol: ' .. tostring(err))

  about = assert(Client.endpoint(bin))
  check(about.socket:find('%.sock$'), 'the socket of the binary: ' .. about.socket)
  check(about.protocol == 1 and type(about.build) == 'string', 'the build and the protocol')

  -- A socket in a folder of the temp dir: the folder must be the user's alone.
  local folder = vim.fn.tempname() .. '/teer-0123456789abcdef'
  check(Client.folder_trouble(folder .. '/sock') == nil, 'no folder: no server, no trouble')
  vim.fn.mkdir(folder, 'p', 448)
  check(Client.folder_trouble(folder .. '/sock') == nil, 'a private folder')
  vim.uv.fs_chmod(folder, 493)
  check(Client.folder_trouble(folder .. '/sock'):find('not a private folder', 1, true), 'a folder others can enter')
  vim.fn.delete(folder, 'd')
  check(Client.folder_trouble('/x/server.sock') == nil, 'a socket in the data dir')

  -- A command with a binary that is not there says so, and does not hang.
  local teer = require('teer')
  teer.setup({ bin = repo .. '/no-teer', lsp = false })
  vim.cmd('Teer')
  check(last_said():find("can't run", 1, true), ':Teer with no binary: ' .. last_said())
  check(teer.status() == '', 'the status with no binary')
  check(vim.fn.maparg('<leader>tt', 'n') == '', 'setup() defines no key map unless asked')
  teer.setup({ bin = bin, lsp = false, mappings = true, prefix = '<leader>T' })
  check(vim.fn.maparg('<leader>Ta', 'n'):find('TeerAccept'), 'mappings = true defines the key maps')
  for _, lhs in ipairs({ 't', 'i', 'n', 'p', 'a', 'f', 'm', 'u', 'U', 'd', 'q' }) do
    vim.keymap.del('n', '<leader>T' .. lhs)
  end
end

-- A copy of the review must never go back ----------------------------------

local function revisions()
  local Client = require('teer.client')
  local seen = {}
  local c = Client.new({
    bin = bin,
    on_change = function(what)
      seen[#seen + 1] = what
    end,
  })
  local function review(item, revision, title)
    return { item = item, revision = revision, title = title, units = {} }
  end
  c:take({ type = 'state', items = {}, review = review('a', 5, 'five') })
  c:take({ type = 'update', update = { change = 'review', review = review('a', 4, 'four') } })
  check(c.review.title == 'five', 'an older review is dropped')
  check(#seen == 1, 'and nobody is told: ' .. table.concat(seen, ' '))
  c:take({ type = 'state', items = {}, review = review('a', 3, 'three') })
  check(c.review.title == 'five', 'an older state keeps the newer review')
  c:take({ type = 'update', update = { change = 'review', review = review('a', 5, 'five again') } })
  check(c.review.title == 'five again', 'the same revision is taken')
  c:take({ type = 'update', update = { change = 'review', review = review('a', 6, 'six') } })
  check(c.review.title == 'six', 'a newer review is taken')
  c:take({ type = 'state', items = {}, review = review('b', 1, 'other') })
  check(c.review.title == 'other', 'another item starts its own count')
  c:take({ type = 'state', items = {} })
  c:take({ type = 'update', update = { change = 'review', review = review('b', 0, 'zero') } })
  check(c.review.title == 'zero', 'after no review, any revision is taken')

  -- A line the server could not read fails what waits, at once.
  c.pending[7] = true
  c:take({ type = 'error', message = "can't read the line" })
  check(c.answers[7] and not c.answers[7].ok, 'an error with no id answers what waits')
end

-- A second Neovim ----------------------------------------------------------

--- Start another headless Neovim with the plugin, in the repository.
--- Returns `run(lua code, ...)` and `stop()`.
local function second_nvim()
  local chan = vim.fn.jobstart({
    vim.v.progpath,
    '--embed',
    '--headless',
    '-u',
    'NONE',
    '-i',
    'NONE',
    '--cmd',
    'set rtp+=' .. plugin_dir,
  }, { rpc = true })
  check(chan > 0, 'a second Neovim starts')
  local function run(code, ...)
    return vim.rpcrequest(chan, 'nvim_exec_lua', code, { ... })
  end
  run(
    [[
      local bin, repo = ...
      vim.notify = function() end
      vim.cmd('runtime plugin/teer.lua')
      require('teer').setup({ bin = bin, lsp = false, open_list = false })
      vim.cmd.cd(vim.fn.fnameescape(repo))
    ]],
    bin,
    repo
  )
  return run, function()
    vim.fn.jobstop(chan)
  end
end

--- The text of the quickfix entry of `unit` in the second Neovim.
local ENTRY = [[
  for _, entry in ipairs(vim.fn.getqflist({ items = 0 }).items) do
    if entry.user_data == ... then
      return entry.text
    end
  end
  return ''
]]

-- Scenario: review ---------------------------------------------------------

--- What the inbox says about items in three states, with no server.
local function inbox_render()
  local Inbox = require('teer.inbox')
  local function item(id, more)
    return vim.tbl_extend('force', {
      id = id,
      repo = '/src/' .. id,
      title = 'your changes',
      branch = 'feat',
      turn = 'yours',
      counts = { units = 5, close = 1, look = 2, routine = 0, accepted = 2, flagged = 0 },
      prepared = 'ready',
      fix_rounds = 0,
      updated_at = '2026-12-07T10:00:00.5Z',
    }, more or {})
  end
  local none = { units = 0, close = 0, look = 0, routine = 0, accepted = 0, flagged = 0 }
  local items = {
    item('broken', { problem = 'no clone of the pull request', counts = none }),
    item('out', { turn = 'theirs', sent = 'sent to claude 1a2b', fix_rounds = 2 }),
    item('shop', { summary = 'Fixed it.\nAdded a test.', pr = { number = 42, url = 'https://example.com/42' } }),
  }
  -- 2026-12-07T10:05:00Z
  local lines, _, rows, heads = Inbox.render(items, { open = 'shop', now = 1796637900 })
  local text = table.concat(lines, '\n')
  local yours, theirs, problem =
    text:find('\nWaits for you\n', 1, true),
    text:find('\nWith the agent or the author\n', 1, true),
    text:find('\nHas a problem\n', 1, true)
  check(yours and theirs and problem and yours < theirs and theirs < problem, 'the groups in their order: ' .. text)
  check(text:find('teer inbox · 1 waits for you', 1, true), 'the head counts what waits: ' .. text)
  check(lines[heads.shop] == '  shop  your changes  [#42]  5 min · open here', 'the head of an item: ' .. lines[heads.shop])
  check(lines[heads.shop + 1] == '    1 close · 2 look · 2/5 accepted', 'its counts: ' .. lines[heads.shop + 1])
  check(lines[heads.shop + 2] == '    the agent: Fixed it.', 'the first line of the summary: ' .. lines[heads.shop + 2])
  check(rows[heads.shop + 2] == 'shop' and rows[heads.shop + 3] == nil, 'each line of an item is its item')
  check(lines[heads.out + 1]:find('fix round 2', 1, true), 'the fix rounds: ' .. lines[heads.out + 1])
  check(lines[heads.out + 2] == '    sent to claude 1a2b', 'where what was flagged went: ' .. lines[heads.out + 2])
  check(lines[heads.broken + 2] == '    no clone of the pull request', 'the problem: ' .. lines[heads.broken + 2])
  lines = Inbox.render(items, { now = 1796637900 + 3 * 86400, more = { shop = true } })
  text = table.concat(lines, '\n')
  check(text:find('    Added a test.\n    https://example.com/42\n    code: /src/shop', 1, true), 'more of an item: ' .. text)
  check(text:find('[#42]  3 d', 1, true), 'the age in days: ' .. text)
  check(not text:find('not shown', 1, true), 'no item is left out: ' .. text)

  -- What comes first has its own title, above the groups, and is not in them.
  items[4] = item('other')
  lines, _, _, heads = Inbox.render(items, { first = { title = 'Review requested in shop', ids = { shop = true } } })
  text = table.concat(lines, '\n')
  local top = text:find('\nReview requested in shop\n', 1, true)
  yours = text:find('\nWaits for you\n', 1, true)
  check(top and yours and top < yours, 'what comes first is above the groups: ' .. text)
  check(lines[heads.shop - 1] == 'Review requested in shop' and heads.shop < heads.other, 'its item is under it: ' .. text)
  check(select(2, text:gsub('  shop  ', '')) == 1, 'and shows once: ' .. text)
  text = table.concat(Inbox.render(items, { first = { title = 'Review requested in x', ids = {} } }), '\n')
  check(not text:find('Review requested', 1, true), 'no title with no such item: ' .. text)
  check(Inbox.slug('git@github.com:Acme/Shop.git') == 'acme/shop', 'the slug of an ssh remote')
  check(Inbox.slug('https://github.com/acme/shop/') == 'acme/shop', 'the slug of an https remote')
  check(Inbox.slug('/srv/git') == nil or Inbox.slug('/srv/git') == 'srv/git', 'a path is no trouble')
  -- A pull request that is not fetched yet says how to get it.
  local body = 'Why.\n\nHow.\nThird.\nFourth.'
  lines, _, _, heads =
    Inbox.render({ item('far', { fetch = { url = 'https://example.com/7' }, counts = none, description = body }) })
  check(
    lines[heads.far + 2] == '    Why.' and lines[heads.far + 4] == '    Third.' and lines[heads.far + 5] == nil,
    'the start of the description: ' .. table.concat(lines, '\n')
  )
  text = table.concat(Inbox.render({ item('far', { description = body }) }, { more = { far = true } }), '\n')
  check(text:find('    Third.\n    Fourth.', 1, true), 'p shows all of it: ' .. text)
  check(lines[heads.far + 1] == '    not fetched yet: <cr> fetches it', 'a pull request to fetch: ' .. lines[heads.far + 1])
  text = table.concat(Inbox.render({ items[3] }, { hidden = 2 }), '\n')
  check(text:find('\n2 items are not shown: ', 1, true), 'the items left out: ' .. text)
  text = table.concat(Inbox.render({}, { hidden = 1 }), '\n')
  check(text:find('No item can be opened.', 1, true) and text:find('1 item is not shown', 1, true), 'none can open: ' .. text)
end

local function review_scenario()
  local Client = require('teer.client')
  vim.cmd('runtime plugin/teer.lua')
  binaries()
  revisions()
  inbox_render()

  local teer = require('teer')
  teer.setup({ bin = bin, lsp = false })
  check(teer.status() == '', 'the status with no server')
  check(not vim.uv.fs_stat(Client.endpoint(bin).socket), 'no server runs yet')

  -- With no review open the commands say so.
  local outside = vim.fn.getcwd()
  vim.cmd.cd(vim.fn.fnameescape(repo))
  for _, command in ipairs({ 'TeerNext', 'TeerAccept', 'TeerFlag', 'TeerNote x', 'TeerUseful', 'TeerDiff', 'TeerClose' }) do
    vim.cmd(command)
    check(last_said():find('no review is open', 1, true), command .. ' with no review: ' .. last_said())
  end
  check(not vim.uv.fs_stat(Client.endpoint(bin).socket), 'they start no server')

  -- :Teer starts the server and lists the units, each at its change.
  vim.cmd('Teer')
  local list = vim.fn.getqflist({ title = 0, items = 0, id = 0, winid = 0 })
  check(#list.items == 3, 'three units in the quickfix list, got ' .. #list.items .. ' (' .. last_said() .. ')')
  check(list.title:find('^teer: '), 'the title of the list: ' .. list.title)
  check(list.winid ~= 0, ':Teer opens the quickfix window')
  check(last_said():find('3 units, 3 wait', 1, true), ':Teer says what waits: ' .. last_said())
  local order = {}
  for i, entry in ipairs(list.items) do
    local id = entry.user_data
    order[i] = id
    check(changed_line[id], 'an entry of a unit of the change: ' .. tostring(id))
    check(entry.lnum == changed_line[id], id .. ' is at line ' .. entry.lnum)
    check(vim.api.nvim_buf_get_name(entry.bufnr) == repo .. '/' .. id:match('^[^:]+'), 'the file of ' .. id)
    check(entry.text:find('^%a+ · ' .. id:match('::(.+)$')), 'the text of ' .. id .. ': ' .. entry.text)
  end
  check(teer.status() == '1', 'the status with one item: ' .. teer.status())

  -- The server knows where this Neovim listens.
  check(vim.v.servername ~= '', 'this Neovim listens')
  check(server_item().editor == vim.v.servername, 'the editor of the item: ' .. tostring(server_item().editor))

  -- :TeerNext and :TeerPrev go through the units that wait, in the order
  -- of the list, to the line of the change; they wrap.
  local function on_unit(id, what)
    check(here() == id:match('^[^:]+'), what .. ': the file is ' .. here())
    check(line() == changed_line[id], what .. ': the line is ' .. line())
    local qf = vim.fn.getqflist({ idx = 0, items = 0 })
    check(qf.items[qf.idx].user_data == id, what .. ': the list is on ' .. qf.items[qf.idx].user_data)
  end
  for round = 1, 4 do
    vim.cmd('TeerNext')
    on_unit(order[(round - 1) % 3 + 1], 'TeerNext ' .. round)
  end
  vim.cmd('TeerPrev')
  on_unit(order[3], 'TeerPrev wraps')
  vim.cmd('TeerPrev')
  on_unit(order[2], 'TeerPrev')

  -- The marks sit on the first line of each unit of a loaded file.
  at('pay.py', 1)
  at('tax.py', 1)
  local pay_marks, tax_marks = marks('pay.py'), marks('tax.py')
  check(vim.tbl_count(pay_marks) == 2 and vim.tbl_count(tax_marks) == 1, 'one mark for each unit')
  for id, lnum in pairs(first_line) do
    local text = (id == TAX and tax_marks or pay_marks)[lnum]
    check(text and text:find('^teer: %a+$'), 'the mark of ' .. id .. ': ' .. tostring(text))
  end

  -- :TeerAccept takes the unit whose lines hold the cursor, changes the
  -- server, the entry and the mark, and goes on. The list is the same list.
  at('pay.py', first_line[REFUND])
  vim.cmd('TeerAccept')
  check(server_item().counts.accepted == 1, 'the server has one accepted unit')
  check(vim.fn.getqflist({ id = 0 }).id == list.id, 'the list was updated in place')
  check(entry_of(REFUND).text:find('· accepted ·'), 'the accepted entry: ' .. entry_of(REFUND).text)
  check(entry_of(PAY).text:find('^%a+ · pay'), 'another entry: ' .. entry_of(PAY).text)
  check(marks('pay.py')[first_line[REFUND]]:find('· accepted$'), 'the mark of the accepted unit')
  check(marks('pay.py')[first_line[PAY]]:find('^teer: %a+$'), 'the mark of the other unit of the file')
  local after = { [PAY] = true, [TAX] = true }
  local qf = vim.fn.getqflist({ idx = 0, items = 0 })
  local went_to = qf.items[qf.idx].user_data
  check(after[went_to], 'after accept the list is on a unit that waits: ' .. went_to)
  on_unit(went_to, 'after accept')

  -- A line of no unit.
  at('pay.py', 3)
  local before = #said
  vim.cmd('TeerAccept')
  check(said_since(before, 'no unit of the review is here'), 'accept between two units: ' .. last_said())
  check(server_item().counts.accepted == 1, 'nothing was accepted there')

  -- A second Neovim opens the same review and flags a unit: this one
  -- follows. The server names the editor that came last.
  local run, stop = second_nvim()
  local theirs = run([[
    vim.cmd('Teer')
    return { units = #vim.fn.getqflist(), servername = vim.v.servername }
  ]])
  check(theirs.units == 3, 'the second Neovim lists the units: ' .. theirs.units)
  check(run(ENTRY, REFUND):find('· accepted ·'), 'the second Neovim has the decision made here')
  check(server_item().editor == theirs.servername, 'the editor that came last has the item')
  run(
    [[
      local file, lnum = ...
      vim.cmd.edit(file)
      vim.api.nvim_win_set_cursor(0, { lnum, 0 })
      vim.cmd('TeerFlag')
    ]],
    repo .. '/tax.py',
    changed_line[TAX]
  )
  wait(function()
    return entry_of(TAX).text:find('· flagged ·') ~= nil
  end, 'the entry follows the second Neovim: ' .. entry_of(TAX).text)
  check(marks('tax.py')[first_line[TAX]]:find('· flagged$'), 'the mark follows the second Neovim')
  check(server_item().counts.flagged == 1, 'the server has the flag')

  -- A decision made here reaches the second Neovim.
  at('pay.py', changed_line[PAY])
  vim.cmd('TeerNote check the rate')
  wait(function()
    return run(ENTRY, PAY):find('[note: check the rate]', 1, true) ~= nil
  end, 'the second Neovim follows the note: ' .. run(ENTRY, PAY))
  check(entry_of(PAY).text:find('[note: check the rate]', 1, true), 'the entry has the note: ' .. entry_of(PAY).text)
  check(marks('pay.py')[first_line[PAY]]:find('· note: check the rate$'), 'the mark has the note')
  check(here() == 'pay.py' and line() == changed_line[PAY], 'a note does not move the cursor')

  -- The second Neovim leaves: the item is this editor's again.
  stop()
  wait(function()
    return server_item().editor == vim.v.servername
  end, 'the editor that is left has the item')

  -- :TeerNote without text asks; an empty answer deletes the note.
  local asked
  vim.ui.input = function(opts, on_answer)
    asked = opts
    on_answer('')
  end
  vim.cmd('TeerNote')
  check(asked and asked.default == 'check the rate', 'TeerNote asks, with the note there is')
  check(not entry_of(PAY).text:find('note', 1, true), 'the note is deleted: ' .. entry_of(PAY).text)
  check(marks('pay.py')[first_line[PAY]]:find('^teer: %a+$'), 'the mark has no note')

  -- :TeerFlag on a flagged unit takes the flag back and stays.
  at('tax.py', first_line[TAX])
  vim.cmd('TeerFlag')
  check(entry_of(TAX).text:find('^%a+ · tax'), 'the flag is taken back: ' .. entry_of(TAX).text)
  check(server_item().counts.flagged == 0, 'the server has no flagged unit')
  check(here() == 'tax.py' and line() == first_line[TAX], 'the cursor stays')

  -- A unit with no finding.
  before = #said
  vim.cmd('TeerUseful')
  check(said_since(before, 'this unit has no finding'), 'TeerUseful with no finding: ' .. last_said())

  -- The unit under the cursor in the quickfix window.
  vim.cmd('copen')
  vim.fn.search('· tax', 'w')
  vim.cmd('TeerFlag')
  check(entry_of(TAX).text:find('· flagged ·'), 'flagged from the quickfix window')
  check(here() == 'pay.py' and line() == changed_line[PAY], 'then the unit that waits: ' .. here() .. ':' .. line())
  vim.cmd('copen')
  vim.fn.search('· pay', 'w')
  vim.cmd('TeerAccept')
  check(entry_of(PAY).text:find('· accepted ·'), 'accepted from the quickfix window')
  check(vim.bo.buftype == 'quickfix', 'with no unit that waits, the cursor stays in the list')
  check(last_said():find('no unit waits', 1, true), 'and the plugin says so: ' .. last_said())
  vim.cmd('cclose')
  vim.cmd('TeerNext')
  check(last_said():find('no unit waits', 1, true), 'TeerNext with no unit that waits')

  -- :TeerDiff shows the base beside the file; again, it closes it.
  at('pay.py', 1)
  local wins = #vim.api.nvim_tabpage_list_wins(0)
  vim.cmd('TeerDiff')
  check(#vim.api.nvim_tabpage_list_wins(0) == wins + 1, 'TeerDiff opens one window')
  check(vim.wo.diff and here() == 'pay.py', 'the file is in diff mode, and the cursor in it')
  vim.cmd.wincmd('h')
  check(vim.api.nvim_buf_get_name(0):find('^teer://%x+/pay.py$'), 'the name of the old side')
  check(vim.wo.diff and not vim.bo.modifiable, 'the old side is in diff mode and read-only')
  local old = table.concat(vim.api.nvim_buf_get_lines(0, 0, -1, false), '\n')
  check(old == 'def pay(amount):\n    return amount\n\n\ndef refund(amount):\n    return -amount', 'the base: ' .. old)
  vim.cmd.wincmd('l')
  vim.cmd('TeerDiff')
  check(#vim.api.nvim_tabpage_list_wins(0) == wins, 'TeerDiff again closes the old side')
  check(not vim.wo.diff and here() == 'pay.py', 'the diff ends with its window')
  vim.cmd('TeerDiff')
  vim.cmd('TeerDiff')
  check(#vim.api.nvim_tabpage_list_wins(0) == wins, 'and it opens and closes again')
  vim.cmd('enew')
  before = #said
  vim.cmd('TeerDiff')
  check(said_since(before, 'this file is not in the review'), 'TeerDiff outside the review: ' .. last_said())

  -- The server stops while the review is open: the plugin says so, the
  -- list stays, and the next command starts the server and lands.
  before = #said
  check(teer_cli('kill-server').code == 0, 'teer kill-server')
  wait(function()
    return said_since(before, 'the teer server stopped')
  end, 'the plugin says that the server stopped')
  check(teer.status() == '', 'the status with no server')
  check(#vim.fn.getqflist() == 3, 'the list stays')
  at('tax.py', changed_line[TAX])
  vim.cmd('TeerFlag')
  check(entry_of(TAX).text:find('^%a+ · tax'), 'after a restart the flag is taken back: ' .. entry_of(TAX).text)
  local item = server_item()
  check(item.counts.flagged == 0 and item.counts.accepted == 2, 'the new server has the decisions')
  wait(function()
    return server_item().editor == vim.v.servername
  end, 'the new server knows the editor again')

  -- A client of another build makes the server leave. It does not try
  -- by itself again: two builds would stop each other's server for ever.
  before = #said
  local odd = Client.new({ bin = bin, kind = 'cli' })
  check(odd:resolve(), 'the binary answers')
  odd.about = vim.tbl_extend('force', odd.about, { build = 'another-build' })
  odd:attach()
  wait(function()
    return said_since(before, 'the teer server stopped')
  end, 'the plugin says that the server stopped')
  wait(function()
    return odd.gave_up
  end, 'the client of another build gives up')
  odd:attach()
  check(not odd.trying and not odd:connected(), 'and stays away')

  -- Another client starts the server: the plugin finds it by itself and
  -- follows the review again.
  local other = Client.new({ bin = bin, kind = 'cli' })
  check(other:connect(true), 'another client starts the server')
  wait(function()
    return server_item().editor == vim.v.servername
  end, 'the plugin found the server again')
  check(other:act({ name = 'flag', item = item.id, unit = TAX }))
  wait(function()
    return entry_of(TAX).text:find('· flagged ·') ~= nil
  end, 'the list follows again: ' .. entry_of(TAX).text)
  check(marks('tax.py')[first_line[TAX]]:find('· flagged$'), 'the mark follows again')
  check(teer.status() == '1', 'the status is back: ' .. teer.status())

  -- :TeerClose stops following: no marks, no editor, and no decision.
  vim.cmd('TeerClose')
  check(vim.tbl_count(marks('tax.py')) == 0 and vim.tbl_count(marks('pay.py')) == 0, 'TeerClose takes the marks away')
  check(not require('teer.panel').is_open(), 'and the panel')
  check(server_item().editor == nil, 'no editor has the item open')
  vim.cmd('TeerFlag')
  check(last_said():find('no review is open', 1, true), 'a decision after TeerClose: ' .. last_said())
  check(other:act({ name = 'unflag', item = item.id, unit = TAX }))
  vim.wait(200)
  check(entry_of(TAX).text:find('· flagged ·'), 'the list of a closed review does not follow')
  check(server_item().counts.flagged == 0, 'the server has no flag')

  -- The item leaves the inbox while its review is open here.
  vim.cmd('Teer')
  check(vim.tbl_count(marks('tax.py')) == 1, 'the review is open again')
  check(other:act({ name = 'close', item = item.id }))
  wait(function()
    return vim.tbl_count(marks('tax.py')) == 0
  end, 'the marks go with the item')
  vim.cmd('TeerNext')
  check(last_said():find('no review is open', 1, true), 'after the item left: ' .. last_said())
  other:close()

  -- Outside a repository :Teer is the inbox, a buffer: it lists the item
  -- under what waits for you, and <cr> opens it at the unit that waits.
  vim.cmd('Teer')
  check(server_item() ~= nil, 'the item is in the inbox again')
  vim.cmd('TeerClose')
  vim.cmd('enew')
  vim.cmd.cd(vim.fn.fnameescape(outside))
  local Inbox = require('teer.inbox')
  local function inbox_text()
    return table.concat(Inbox.text(), '\n')
  end
  local function press(keys)
    vim.cmd.normal({ args = { vim.keycode(keys) } })
  end
  local numbered = vim.wo.number
  vim.cmd('Teer')
  check(vim.bo.filetype == 'teer-inbox', ':Teer outside a repository is the inbox: ' .. vim.bo.filetype)
  check(inbox_text():find('teer inbox · 1 waits for you', 1, true), 'the head of the inbox: ' .. inbox_text())
  check(inbox_text():find('\nWaits for you\n', 1, true), 'the item waits for you: ' .. inbox_text())
  check(inbox_text():find('2/3 accepted', 1, true), 'the counts of the item: ' .. inbox_text())
  check(not inbox_text():find('open here', 1, true), 'no item is open yet')
  check(Inbox.item_here() ~= nil, 'the cursor is on the item')
  check(vim.api.nvim_win_get_config(0).relative == 'editor' and vim.wo.cursorline, 'the inbox is a pop-up')
  press('<cr>')
  check(vim.fn.getcwd() == repo, 'the directory is the checkout: ' .. vim.fn.getcwd())
  check(vim.tbl_count(marks('tax.py')) == 1, 'the review of the item is open')
  check(not Inbox.is_open(), '<cr> closes the pop-up')
  check(vim.bo.buftype == '' and here():find('%.py$'), '<cr> goes to the unit that waits: ' .. here())
  check(vim.wo.number == numbered, 'the file has its own window options')

  -- Inside a repository :Teer inbox shows it too, with the open item
  -- marked. It follows the server.
  vim.cmd('Teer inbox')
  check(vim.bo.filetype == 'teer-inbox', ':Teer inbox inside a repository')
  check(inbox_text():find(' · open here', 1, true), 'the open item is marked: ' .. inbox_text())
  other = Client.new({ bin = bin, kind = 'cli' })
  check(other:connect(false), 'another client connects')
  item = server_item()
  check(other:act({ name = 'subscribe', item = item.id }))
  local waiting
  for _, unit in ipairs(other.review.units) do
    if unit.decision == 'pending' then
      waiting = unit.id
    end
  end
  check(waiting, 'one unit waits')
  check(other:act({ name = 'flag', item = item.id, unit = waiting }))
  wait(function()
    return inbox_text():find('1 flagged', 1, true) ~= nil
  end, 'the inbox follows a decision of another client: ' .. inbox_text())
  check(inbox_text():find('none waits', 1, true), 'no unit waits now: ' .. inbox_text())

  -- Only what can be checked out shows: with another branch in the
  -- worktree the item is left out, and it is back with its own.
  vim.system({ 'git', '-C', repo, 'checkout', '-q', '-b', 'other' }):wait()
  press('R')
  check(inbox_text():find('No item can be opened.', 1, true), 'another branch is checked out: ' .. inbox_text())
  check(inbox_text():find('1 item is not shown', 1, true), 'and the inbox says so: ' .. inbox_text())
  vim.system({ 'git', '-C', repo, 'checkout', '-q', 'feat' }):wait()
  vim.system({ 'git', '-C', repo, 'branch', '-q', '-D', 'other' }):wait()
  press('R')
  check(inbox_text():find('1 flagged', 1, true), 'the item is back: ' .. inbox_text())

  vim.cmd('TeerNextItem')
  check(last_said():find('no item waits for you', 1, true), ':TeerNextItem with none: ' .. last_said())

  -- A line longer than the pop-up goes on in the next row: no text is cut.
  check(vim.wo.wrap and vim.wo.linebreak and vim.wo.breakindent, 'the pop-up breaks long lines')
  local shown = vim.api.nvim_win_get_config(0)
  check(shown.width <= vim.o.columns - 4, 'the pop-up is inside the screen: ' .. shown.width)
  check(
    shown.height == math.min(vim.api.nvim_win_text_height(0, {}).all, vim.o.lines - 6),
    'the pop-up is as high as its rows: ' .. shown.height
  )

  -- p shows more about the item, and less again.
  check(not inbox_text():find('code: ', 1, true), 'the short form has no path')
  press('p')
  check(inbox_text():find('code: ' .. repo, 1, true), 'p shows more: ' .. inbox_text())
  press('p')
  check(not inbox_text():find('code: ', 1, true), 'p again shows less')

  -- s asks, then sends what is flagged: the item is with the agent.
  local asked
  vim.fn.confirm = function(question)
    asked = question
    return 2
  end
  press('s')
  check(asked and asked:find('Send 1 flagged unit of', 1, true), 's asks first: ' .. tostring(asked))
  vim.wait(200)
  check(server_item().turn == 'yours', 'no answer sends nothing')
  vim.fn.confirm = function()
    return 1
  end
  press('s')
  wait(function()
    return inbox_text():find('\nWith the agent or the author\n', 1, true) ~= nil
  end, 'the item is with the agent: ' .. inbox_text())
  check(inbox_text():find('teer inbox · none waits for you', 1, true), 'none waits for you: ' .. inbox_text())
  check(Inbox.item_here() ~= nil, 'the cursor stays on the item')
  local before = #said
  press('s')
  check(said_since(before, 'out already'), 's on an item that is out: ' .. last_said())

  -- dd takes the item out of the inbox; the pop-up stays and says so.
  press('dd')
  check(server_item() == nil, 'dd takes the item out')
  check(inbox_text():find('The inbox is empty.', 1, true), 'an empty inbox: ' .. inbox_text())
  check(teer.status() == '', 'the status of an empty inbox')
  press('<cr>')
  check(last_said():find('no item is on this line', 1, true), '<cr> on no item: ' .. last_said())
  other:close()

  -- q closes the pop-up.
  press('q')
  check(vim.bo.filetype ~= 'teer-inbox' and not Inbox.is_open(), 'q closes the inbox')

  -- :TeerClose! takes the item out of the inbox.
  vim.cmd('Teer')
  check(server_item() ~= nil, 'the item is in the inbox again')
  vim.cmd('TeerClose!')
  check(server_item() == nil, 'TeerClose! takes the item out')

  -- :checkhealth teer finds the binary and the server.
  vim.cmd('checkhealth teer')
  local report = table.concat(vim.api.nvim_buf_get_lines(0, 0, -1, false), '\n')
  check(report:find('protocol 1', 1, true), 'the health report names the binary: ' .. report)
  check(report:find('A teer server runs', 1, true), 'the health report sees the server: ' .. report)
  check(not report:find('ERROR', 1, true), 'the health report has no error: ' .. report)
end

-- Scenario: findings -------------------------------------------------------

local function findings_scenario()
  local Client = require('teer.client')
  vim.cmd('runtime plugin/teer.lua')
  local teer = require('teer')
  teer.setup({ bin = bin, lsp = true, panel = true })
  vim.cmd.cd(vim.fn.fnameescape(repo))

  -- The status follows a server that runs, without a command.
  teer.status()
  wait(function()
    return teer.status() == '1 · 1 close'
  end, 'the status finds the server that runs')

  vim.cmd('Teer')
  check(#vim.fn.getqflist() == 3, 'three units, got ' .. #vim.fn.getqflist() .. ' (' .. last_said() .. ')')
  check(entry_of(PAY).text:find('· pay — Doubles the amount$'), 'the entry has the finding: ' .. entry_of(PAY).text)

  -- `teer lsp` attaches to a file of the repository: its diagnostics sit
  -- on the lines the server names, and the plugin's own marks stay away.
  at('pay.py', 1)
  local buf = vim.api.nvim_get_current_buf()
  wait(function()
    return #vim.lsp.get_clients({ bufnr = buf, name = 'teer' }) == 1
  end, 'teer lsp attaches')
  local function diagnostics()
    local by_line = {}
    for _, d in ipairs(vim.diagnostic.get(buf)) do
      by_line[d.lnum + 1] = d
    end
    return by_line
  end
  wait(function()
    return vim.tbl_count(diagnostics()) == 2
  end, 'two diagnostics in pay.py, got ' .. vim.inspect(vim.diagnostic.get(buf)))
  local found = diagnostics()
  local finding, hint = found[changed_line[PAY]], found[first_line[REFUND]]
  check(finding and finding.message == 'Doubles the amount', 'the finding is on its line: ' .. vim.inspect(found))
  check(finding.severity == vim.diagnostic.severity.WARN, 'a finding of high risk is a warning')
  check(hint and hint.severity == vim.diagnostic.severity.HINT, 'a unit with no finding has a hint on its first line')
  check(hint.message:find('^refund: '), 'the hint of refund: ' .. hint.message)
  check(vim.tbl_count(marks('pay.py')) == 0, 'no marks beside the diagnostics')

  -- The panel is open beside the code and follows the cursor: what points
  -- at the cursor line comes first, and the cursor never goes into it.
  local Panel = require('teer.panel')
  local function panel_at(lnum)
    at('pay.py', lnum)
    vim.cmd('doautocmd CursorMoved')
    return table.concat(Panel.text(), '\n')
  end
  check(Panel.is_open(), ':Teer opens the panel')
  check(vim.api.nvim_get_current_win() ~= Panel.win(), 'the cursor stays in the code')
  local shown = panel_at(changed_line[PAY])
  check(shown:find('^pay\n'), 'the panel names the unit: ' .. shown)
  check(shown:find('\n▌ waits\n', 1, true), 'its state behind the bar of its level: ' .. shown)
  check(shown:find('On this line\n▌ 1.', 1, true) and not shown:find('high', 1, true), 'the finding of the cursor line is first: ' .. shown)
  check(shown:find('   Doubles the amount\n   for every caller.', 1, true), 'with its whole text: ' .. shown)
  check(not shown:find('\nFindings\n', 1, true), 'and it is listed once: ' .. shown)
  shown = panel_at(first_line[PAY])
  check(not shown:find('On this line', 1, true), 'another line of the unit: nothing is on it: ' .. shown)
  check(shown:find('\nFindings\n▌ 1%. %a* ?·? ?line 2'), 'the finding says its line: ' .. shown)
  shown = panel_at(3)
  check(shown == 'No unit of the review is on this line.', 'between two units: ' .. shown)
  shown = panel_at(first_line[REFUND])
  check(shown:find('^refund\n'), 'the panel follows to the next unit: ' .. shown)
  -- One line under the cursor line: the finding that points at it, else
  -- the unit in a glance; none outside a unit.
  local function line_under()
    local ns_line = vim.api.nvim_get_namespaces()['teer.line']
    local text = {}
    for _, m in ipairs(vim.api.nvim_buf_get_extmarks(0, ns_line, 0, -1, { details = true })) do
      for _, chunk in ipairs((m[4].virt_lines or {})[1] or {}) do
        text[#text + 1] = chunk[1]
      end
      text[#text + 1] = '@' .. (m[2] + 1)
    end
    return table.concat(text)
  end
  panel_at(changed_line[PAY])
  check(
    line_under():find('▌ Doubles the amount', 1, true) and line_under():find('@' .. changed_line[PAY], 1, true),
    'the finding of the cursor line is under it: ' .. line_under()
  )
  panel_at(3)
  check(line_under() == '', 'no line between two units: ' .. line_under())
  panel_at(changed_line[PAY])
  vim.cmd('TeerMore')
  local float
  for _, win in ipairs(vim.api.nvim_list_wins()) do
    if vim.api.nvim_win_get_config(win).relative ~= '' then
      float = table.concat(vim.api.nvim_buf_get_lines(vim.api.nvim_win_get_buf(win), 0, -1, false), '\n')
      vim.api.nvim_win_close(win, true)
    end
  end
  check(float and float:find('^pay\n') and float:find('On this line', 1, true), ':TeerMore shows the unit: ' .. tostring(float))
  -- :TeerPanel closes it and opens it again, on the unit under the cursor.
  vim.cmd('TeerPanel')
  check(not Panel.is_open(), ':TeerPanel closes the panel')
  at('pay.py', changed_line[PAY])
  vim.cmd('TeerPanel')
  check(Panel.is_open() and Panel.text()[1] == 'pay', ':TeerPanel opens it on the unit under the cursor')
  check(vim.api.nvim_get_current_win() ~= Panel.win(), 'and the cursor stays in the code')

  -- :TeerUseful marks the finding on the cursor line; again takes it back.
  local other = Client.new({ bin = bin, kind = 'cli' })
  check(other:connect(false), 'a second client connects')
  check(other:act({ name = 'subscribe', item = other.items[1].id }))
  local function useful()
    return unit_of(other.review, PAY).findings[1].useful
  end
  local function useful_is(value, what)
    wait(function()
      return useful() == value
    end, what .. ': ' .. tostring(useful()))
  end
  at('pay.py', changed_line[PAY])
  vim.cmd('TeerUseful')
  useful_is(true, 'the finding is useful')
  wait(function()
    return table.concat(Panel.text(), '\n'):find('you marked it useful', 1, true) ~= nil
  end, 'the panel says the mark')
  vim.cmd('TeerUseful')
  useful_is(nil, 'the mark is taken back')
  at('pay.py', first_line[PAY])
  vim.cmd('TeerNotUseful')
  useful_is(false, 'the only finding of the unit, from another line')
  check(here() == 'pay.py' and line() == first_line[PAY], 'a mark does not move the cursor')

  -- A decision here reaches the diagnostics of `teer lsp`.
  at('pay.py', first_line[REFUND])
  vim.cmd('TeerAccept')
  wait(function()
    return diagnostics()[first_line[REFUND]] == nil
  end, 'the hint of an accepted unit goes')

  -- A proposed change shows in the code as a preview: the old line is
  -- marked, the new line shows below it, and the file is as it was.
  local Proposal = require('teer.proposal')
  local function preview(of)
    local lines, below = 0, nil
    for _, m in ipairs(Proposal.marks(of)) do
      if m[4].virt_lines then
        below = { row = m[2], text = m[4].virt_lines[1][1][1] }
      elseif m[4].line_hl_group then
        lines = lines + 1
      end
    end
    return lines, below
  end
  local function refund_line()
    return vim.api.nvim_buf_get_lines(buf, changed_line[REFUND] - 1, changed_line[REFUND], false)[1]
  end
  at('pay.py', changed_line[REFUND])
  local marked, below = preview(buf)
  check(marked == 1, 'the line the hunk replaces is marked: ' .. marked)
  check(below and below.row == changed_line[REFUND] - 1, 'the new line is below it')
  check(below.text == '    return -amount', 'the new line as it will stand: ' .. tostring(below.text))
  check(refund_line() == '    return -amount * 2', 'the file has nothing of it')
  check(not vim.bo[buf].modified, 'and the buffer is not changed')
  vim.cmd('doautocmd CursorMoved')
  check(table.concat(Panel.text(), '\n'):find('Proposed change\n   Change refund.', 1, true), 'the panel names the proposed change')

  -- :TeerPut puts it in as an edit; the preview goes; `u` brings both back.
  vim.cmd('TeerPut')
  check(refund_line() == '    return -amount', ':TeerPut changes the line: ' .. refund_line())
  check(preview(buf) == 0, 'the preview is gone with its old text')
  vim.cmd('silent undo')
  vim.cmd('doautocmd TextChanged')
  check(refund_line() == '    return -amount * 2', 'u takes the hunk back')
  check(preview(buf) == 1, 'and the preview is there again')
  -- Saved without the hunk: the server is told nothing.
  vim.cmd('silent write')
  check(unit_of(other.review, REFUND).proposal.hunks[1].state == 'proposed', 'a hunk taken back is not told')

  -- Put in and saved: the server knows, and reads the change again.
  at('pay.py', first_line[REFUND])
  vim.cmd('TeerPut')
  check(refund_line() == '    return -amount', ':TeerPut from another line of the unit')
  vim.cmd('silent write')
  wait(function()
    local unit = unit_of(other.review, REFUND)
    return unit == nil or unit.proposal == nil or unit.proposal.hunks[1].state == 'applied'
  end, 'the server learns that the hunk is in')

  -- :TeerDrop takes a preview away; the file never had it.
  at('tax.py', changed_line[TAX])
  local tax = vim.api.nvim_get_current_buf()
  check(preview(tax) == 1, 'the preview in tax.py')
  vim.cmd('TeerDrop')
  check(preview(tax) == 0, ':TeerDrop takes the preview away')
  check(not vim.bo[tax].modified, 'and changes no text')
  vim.cmd('TeerPut')
  check(last_said():find('no proposed change is here', 1, true), 'nothing is left to put in: ' .. last_said())

  other:close()
  for _, lsp in ipairs(vim.lsp.get_clients({ name = 'teer' })) do
    lsp:stop(true)
  end
end

local ok, err = xpcall(scenario == 'findings' and findings_scenario or review_scenario, debug.traceback)
if not ok then
  io.stderr:write('teer.nvim test failed: ' .. tostring(err) .. '\n')
  if #said > 0 then
    io.stderr:write('the plugin said:\n  ' .. table.concat(said, '\n  ') .. '\n')
  end
  os.exit(1)
end
io.stdout:write('teer.nvim: ok\n')
os.exit(0)
