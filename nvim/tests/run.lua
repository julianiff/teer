-- The test of teer.nvim, run by headless Neovim (tests/it/nvim.rs):
--
--   nvim --headless -u NONE -i NONE --cmd 'set rtp+=<repo>/nvim' -l nvim/tests/run.lua <git repository>
--
-- $TEER_TEST_BIN is the teer binary, $TEER_DATA_DIR the data dir of the
-- server; no server runs, and the plugin starts one (the caller stops
-- it). The repository has three changed files, not committed: `pay` of
-- `pay.py` (the change is line 2), `test_pay` of `tests/test_pay.py` and
-- the text file `notes.txt`. `$TEER_GH` is a stand-in that lists one pull
-- request, #7 "Add refunds". No agent CLI is on the PATH and no agent
-- session runs.

local repo = assert(arg[1], 'usage: run.lua <git repository>')
local bin = assert(vim.env.TEER_TEST_BIN, '$TEER_TEST_BIN is not set')

local PATIENCE = 20000

local function check(ok, what)
  if not ok then
    error(what, 2)
  end
end

--- What the plugin said (`vim.notify`), newest last.
local said = {}
vim.notify = function(msg)
  said[#said + 1] = msg
end

--- Wait until `done()` is true.
local function wait(done, what)
  if not vim.wait(PATIENCE, done, 20) then
    error(('not in time: %s (the plugin said last: %s)'):format(what, said[#said] or 'nothing'), 2)
  end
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

--- Type `keys` in normal mode.
local function type_keys(keys)
  vim.api.nvim_feedkeys(vim.api.nvim_replace_termcodes(keys, true, false, true), 'x', false)
end

--- The text of our quickfix entries, one line each.
local function list_text()
  local lines = {}
  for _, entry in ipairs(vim.fn.getqflist({ items = 0 }).items) do
    lines[#lines + 1] = entry.text
  end
  return table.concat(lines, '\n')
end

local function here()
  return vim.fs.basename(vim.api.nvim_buf_get_name(0))
end

--- The extmarks of namespace `name` in the current buffer, with details.
local function marks(name)
  return vim.api.nvim_buf_get_extmarks(0, vim.api.nvim_get_namespaces()[name], 0, -1, { details = true })
end

vim.cmd.cd(repo)
vim.cmd.edit(repo .. '/pay.py')
vim.cmd('runtime plugin/teer.lua')
local teer = require('teer')
teer.setup({ bin = bin, lsp = false })
local Picker = require('teer.picker')

local function picker_text()
  return table.concat(Picker.text(), '\n')
end

-- The picker --------------------------------------------------------------------

check(Picker.age('2026-12-07T10:00:00Z', 1796637600 + 7200) == '2 h', 'the age of a pull request')
check(teer.status() == '', 'no review is open: the status line is empty')

vim.cmd('Teer')
check(Picker.is_open(), ':Teer opens the picker')
wait(function()
  return picker_text():find('Pull requests (1)', 1, true) and picker_text():find('Local changes (1)', 1, true)
end, 'both tabs are counted: ' .. picker_text())
check(picker_text():find('#7    Add refunds · ana', 1, true), 'the pull request is listed: ' .. picker_text())
check(not picker_text():find('uncommitted', 1, true), 'the first tab has no local change')

type_keys('<tab>')
check(picker_text():find('uncommitted, 3 files', 1, true), 'the local change is listed: ' .. picker_text())
check(picker_text():find('· here', 1, true), 'it is the worktree the picker opened in')
check(not picker_text():find('Add refunds', 1, true), 'the second tab has no pull request')
type_keys('<tab>')
check(picker_text():find('Add refunds', 1, true), '<tab> goes back to the pull requests')
type_keys('q')
check(not Picker.is_open(), 'q closes the picker')

-- Open the local change -----------------------------------------------------------

vim.cmd('Teer local')
wait(function()
  return picker_text():find('uncommitted, 3 files', 1, true)
end, ':Teer local opens the second tab: ' .. picker_text())
local from = #said
type_keys('<cr>')
check(not Picker.is_open(), '<cr> closes the picker')
wait(function()
  return said_since(from, 'to look at')
end, 'the review opened')
check(said_since(from, '2 units to look at, 1 unit hidden (1 test)'), 'what it said: ' .. said[#said])

-- Only what needs the user is in the list.
local list = list_text()
check(list:find('· pay', 1, true), 'pay is in the list: ' .. list)
check(not list:find('test_pay', 1, true), 'the test is not in the list: ' .. list)
check(list:find('1 unit hidden (1 test): `:Teer all` lists them', 1, true), 'the list says what it leaves out: ' .. list)
check(teer.status() == '2 units', 'the status line: ' .. teer.status())

-- The cursor is on the first unit; the next one is the other file, and it wraps.
local first = here()
check(first == 'notes.txt' or first == 'pay.py', 'the cursor is on a unit: ' .. first)
vim.cmd('TeerNext')
check(here() ~= first and (here() == 'notes.txt' or here() == 'pay.py'), ':TeerNext goes to the other unit: ' .. here())
vim.cmd('TeerNext')
check(here() == first, ':TeerNext wraps: ' .. here())
vim.cmd('TeerPrev')
check(here() ~= first, ':TeerPrev goes back: ' .. here())

-- A sign is beside the line the change touched.
vim.cmd.edit(repo .. '/pay.py')
local signs = vim.tbl_filter(function(mark)
  return mark[4].sign_text ~= nil
end, marks('teer'))
check(#signs == 1 and signs[1][2] == 1, 'one sign, on line 2 of pay.py')

-- :Teer all ----------------------------------------------------------------------

vim.cmd('Teer all')
list = list_text()
check(list:find('test_pay', 1, true), ':Teer all lists the test: ' .. list)
check(not list:find('hidden', 1, true), 'nothing is left out: ' .. list)
vim.cmd('Teer all')
check(not list_text():find('test_pay', 1, true), ':Teer all again leaves it out')

-- A comment ----------------------------------------------------------------------

vim.api.nvim_win_set_cursor(0, { 2, 0 })
vim.cmd('TeerComment round it to cents')
wait(function()
  return list_text():find('your comment — round it to cents', 1, true)
end, 'the comment is in the list: ' .. list_text())
local under = marks('teer.comment')
check(#under == 1 and under[1][2] == 1, 'the comment is under line 2')
check(under[1][4].virt_lines[1][1][1]:find('you: round it to cents', 1, true), 'its text shows')
check(teer.status() == '2 units · 1 comment', 'the status line: ' .. teer.status())

-- The same line again: the comment is replaced; no text deletes it.
vim.cmd('TeerComment round it to whole cents')
wait(function()
  return list_text():find('round it to whole cents', 1, true)
end, 'the comment changed')
check(#marks('teer.comment') == 1, 'one comment on the line')

-- :TeerFinish --------------------------------------------------------------------

-- What it offers for a local change with a comment.
local offered
local select = vim.ui.select
vim.ui.select = function(choices, opts)
  offered = vim.tbl_map(opts.format_item, choices)
end
vim.cmd('TeerFinish')
vim.ui.select = select
check(#offered == 2, 'two ways to finish: ' .. vim.inspect(offered))
check(offered[1] == 'Send 1 comment to the agent', offered[1])
check(offered[2]:find('Commit the changes', 1, true), offered[2])

-- A verdict is for a pull request.
from = #said
vim.cmd('TeerFinish approve')
check(said_since(from, 'approve is not possible'), 'approve is refused: ' .. said[#said])

-- No agent session runs: the message goes to the clipboard.
from = #said
vim.cmd('TeerFinish send')
wait(function()
  return said_since(from, 'No agent session took 1 comment')
end, 'the send answered')
check(said_since(from, 'The message is in the clipboard'), 'it says where the message is: ' .. said[#said])
local message = vim.fn.getreg('"')
check(message:find('`pay.py:2` (`return amount * 2`): round it to whole cents', 1, true), 'the message: ' .. message)
wait(function()
  return not list_text():find('your comment', 1, true)
end, 'the comment went out of the list')
check(#marks('teer.comment') == 0, 'and out of the code')

-- Commit: the message is asked in a window; :w commits.
from = #said
vim.cmd('TeerFinish commit')
wait(function()
  return vim.api.nvim_buf_get_name(0):find('teer://commit', 1, true)
end, 'the commit window opened')
check(vim.api.nvim_buf_get_lines(0, 0, 1, false)[1]:find('^Update '), 'a message is proposed')
vim.api.nvim_buf_set_lines(0, 0, -1, false, { 'Double the payment' })
vim.cmd('write')
wait(function()
  return said_since(from, 'Committed')
end, 'the commit was made')
local log = vim.system({ 'git', '-C', repo, 'log', '-1', '--format=%s' }, { text = true }):wait().stdout
check(vim.trim(log) == 'Double the payment', 'the commit: ' .. log)
wait(function()
  return teer.status() == ''
end, 'the review closed')

-- Nothing is left: the picker says so.
vim.cmd('Teer local')
wait(function()
  return picker_text():find('No local change is here.', 1, true)
end, 'no local change is left: ' .. picker_text())
type_keys('q')

print('ok')
