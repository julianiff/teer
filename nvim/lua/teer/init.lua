--- teer.nvim: Neovim as the review screen of teer.
---
--- `:Teer` lists what there is to review in this repository: the pull
--- requests that ask for your review, and the local changes. The one you
--- pick goes into the quickfix list: only the units that need you, most
--- critical first. `:TeerComment` writes a comment on a line, and
--- `:TeerFinish` ends the review: the pull request is approved (or not)
--- with your comments on their lines; a local change goes to the agent
--- with your comments, or is committed.
---
--- The teer server builds the reviews and asks the model; this plugin is
--- one of its clients. Findings on the code come from `teer lsp`, which
--- this plugin starts.

local Client = require('teer.client')
local Picker = require('teer.picker')
local Panel = require('teer.panel')
local Proposal = require('teer.proposal')

local uv = vim.uv
local M = {}

local defaults = {
  --- The teer binary.
  bin = 'teer',
  --- Start `teer lsp` in the files of a repository with an open review.
  lsp = true,
  --- Open the quickfix window when a review fills the list.
  open_list = true,
  --- true: the quickfix list also has the routine units, the units with no
  --- behavior change and the test code. `:Teer all` shows them for the
  --- review that is open.
  list_routine = false,
  --- A sign beside each line the change touched, in the units of the list.
  --- Its colour is the level of the unit.
  change_signs = true,
  --- Set the gitsigns base to the base of the review while it is open, so
  --- its signs show the change of the review.
  gitsigns = true,
  --- The level beside a unit's first line, while `teer lsp` is not attached
  --- to the buffer.
  marks = true,
  --- A window beside the code that says what teer knows about the unit
  --- under the cursor, and first what points at the cursor line. It opens
  --- with the review and follows the cursor. false: it opens only with
  --- `:TeerPanel`.
  panel = false,
  --- One line under the cursor line, while a review is open: the finding
  --- that points at the line, else the unit in a glance. `:TeerMore` shows
  --- the rest of the unit in a small window at the cursor.
  line = true,
  --- Where the panel is: 'right', 'left' or 'bottom'.
  panel_position = 'right',
  --- Its width in columns ('right', 'left') or its height in rows ('bottom').
  panel_size = 48,
  --- Show a proposed change in the code as a preview: the lines it
  --- replaces are marked and the new lines show below them. It is in the
  --- file only after `:TeerPut`.
  proposals = true,
  --- What `teer lsp` puts into the code. By default nothing: the line
  --- under the cursor line says it.
  --- true: a sign beside the line of each finding.
  signs = false,
  --- true: the text of each finding beside its line.
  virtual_text = false,
  --- true: the lines of each finding are underlined.
  underline = false,
  --- true: the level above each unit, as a code lens.
  lens = false,
  --- true: define the key maps of the README under `prefix`.
  mappings = false,
  --- The prefix of the key maps.
  prefix = '<leader>t',
}

M.opts = vim.deepcopy(defaults)

local ns = vim.api.nvim_create_namespace('teer')
local ns_line = vim.api.nvim_create_namespace('teer.line')
local ns_comment = vim.api.nvim_create_namespace('teer.comment')
local group = vim.api.nvim_create_augroup('teer', { clear = true })

--- What is open here: the item whose review this Neovim follows, the
--- quickfix list that shows it, whether the list has every unit
--- (`:Teer all`), whether the gitsigns base is ours, and the directory
--- the tab had before a pull request's checkout took its place.
local open = { item = nil, qf_id = nil, qf_item = nil, all = false, gitsigns = false, back = nil }
local client
local started = false
--- Looks for the server again after it stopped.
local again
--- Show the unit under the cursor in the panel (defined with the units).
local panel_update
--- Show the one line under the cursor line (defined with the units).
local line_update

local function say(msg, level)
  vim.notify('teer: ' .. msg, level or vim.log.levels.INFO)
end

local function fail(msg)
  say(msg, vim.log.levels.ERROR)
end

local function real(path)
  return uv.fs_realpath(path) or path
end

--- The root of the git worktree `path` is in.
local function git_root(path)
  local root = vim.fs.root(path, '.git')
  return root and real(root)
end

--- The review that is open here.
local function review()
  local r = client and client.review
  return (r and r.item == open.item) and r or nil
end

--- `path` relative to the root of `r`; nil when it is outside.
local function relative(r, path)
  local root = real(r.root)
  path = real(path)
  if path:sub(1, #root + 1) == root .. '/' then
    return path:sub(#root + 2)
  end
end

-- The quickfix list ------------------------------------------------------

--- The line to go to for a unit, and its last line: the first line the
--- change touched in the new file, else where the unit begins, else
--- where it was.
local function unit_line(unit)
  local range = unit.new_range or unit.old_range
  local touched = unit.new_range and unit.changed and unit.changed[1]
  local line = touched and touched.start or (range and range.start) or 1
  return line, unit.new_range and unit.new_range['end'] or nil
end

--- `level · symbol — first finding line`.
local function unit_text(unit)
  local text = ('%s · %s'):format(unit.level, unit.symbol)
  local first = unit.findings[1] and unit.findings[1].statement or unit.summary
  if first and first ~= '' then
    text = text .. ' — ' .. vim.split(first, '\n')[1]
  end
  return text
end

--- Why `unit` is not in the list: `tests` (test code, found from its
--- path) or `routine` (routine, or no behavior change). nil: it is in.
local function hidden(unit)
  if open.all or M.opts.list_routine then
    return nil
  end
  if unit.test then
    return 'tests'
  end
  return (unit.level == 'routine' or unit.level == 'same') and 'routine' or nil
end

local function listed(unit)
  return hidden(unit) == nil
end

--- The units of `r` that are in the list, in its order.
local function listed_units(r)
  return vim.tbl_filter(listed, r.units)
end

--- `23 units hidden (14 tests, 9 routine)`; nil when none is.
local function hidden_text(r)
  local n = { tests = 0, routine = 0 }
  for _, unit in ipairs(r.units) do
    local why = hidden(unit)
    if why then
      n[why] = n[why] + 1
    end
  end
  local total = n.tests + n.routine
  if total == 0 then
    return nil
  end
  local parts = {}
  if n.tests > 0 then
    parts[#parts + 1] = ('%d test%s'):format(n.tests, n.tests == 1 and '' or 's')
  end
  if n.routine > 0 then
    parts[#parts + 1] = ('%d routine'):format(n.routine)
  end
  return ('%d unit%s hidden (%s)'):format(total, total == 1 and '' or 's', table.concat(parts, ', '))
end

--- The entries of the list: the units that need the user, then each
--- comment, then one line that says what is left out.
local function qf_entries(r)
  local entries = {}
  for _, unit in ipairs(listed_units(r)) do
    local lnum, end_lnum = unit_line(unit)
    entries[#entries + 1] = {
      filename = r.root .. '/' .. unit.file,
      lnum = lnum,
      end_lnum = end_lnum,
      text = unit_text(unit),
      user_data = unit.id,
    }
  end
  for _, comment in ipairs(r.comments or {}) do
    entries[#entries + 1] = {
      filename = r.root .. '/' .. comment.file,
      lnum = comment.line,
      text = 'your comment — ' .. vim.split(comment.text, '\n')[1],
      type = 'I',
    }
  end
  local left_out = hidden_text(r)
  if left_out then
    entries[#entries + 1] = { text = left_out .. ': `:Teer all` lists them', valid = 0 }
  end
  return entries
end

--- Our quickfix list when it still exists: its id, index and entries.
local function qf_list()
  if not open.qf_id then
    return nil
  end
  local list = vim.fn.getqflist({ id = open.qf_id, idx = 0, items = 0, nr = 0, winid = 0 })
  return list.id == open.qf_id and list or nil
end

--- Put the units of `r` into the quickfix list. The list of the same item
--- is updated in place: the entry it is on stays the same unit.
local function fill(r)
  local what = { title = 'teer: ' .. r.title, items = qf_entries(r) }
  local list = open.qf_item == r.item and qf_list() or nil
  if not list then
    vim.fn.setqflist({}, ' ', what)
    open.qf_id = vim.fn.getqflist({ id = 0 }).id
    open.qf_item = r.item
    return
  end
  local on = list.items[list.idx] and list.items[list.idx].user_data
  what.id, what.idx = list.id, math.min(list.idx, math.max(#what.items, 1))
  for i, entry in ipairs(what.items) do
    if entry.user_data == on then
      what.idx = i
    end
  end
  local shown = list.winid ~= 0 and vim.fn.getqflist({ id = 0 }).id == list.id
  local view = shown and vim.api.nvim_win_call(list.winid, vim.fn.winsaveview)
  vim.fn.setqflist({}, 'r', what)
  if view then
    vim.api.nvim_win_call(list.winid, function()
      vim.fn.winrestview(view)
    end)
  end
end

--- Make our list the current one, and show it.
local function show_list()
  local list = qf_list()
  if not list then
    return
  end
  if vim.fn.getqflist({ id = 0 }).id ~= list.id then
    vim.cmd(('silent %dchistory'):format(list.nr))
  end
  if M.opts.open_list and list.winid == 0 then
    local win = vim.api.nvim_get_current_win()
    vim.cmd('botright copen')
    vim.api.nvim_set_current_win(win)
  end
end

-- Marks without the language server -----------------------------------------

local level_hl = { close = 'DiagnosticError', look = 'DiagnosticWarn', routine = 'DiagnosticHint', same = 'Comment' }

--- What teer shows in `buf` beside the code: a sign on each line the
--- change touched in the units of the list (its colour is the level),
--- the level at the end of each unit's first line (left out when `teer
--- lsp` is attached: its diagnostics say more), and each comment under
--- its line.
local function mark(buf)
  if not vim.api.nvim_buf_is_loaded(buf) then
    return
  end
  vim.api.nvim_buf_clear_namespace(buf, ns, 0, -1)
  vim.api.nvim_buf_clear_namespace(buf, ns_comment, 0, -1)
  local r = review()
  local name = vim.api.nvim_buf_get_name(buf)
  if not r or name == '' or vim.bo[buf].buftype ~= '' then
    return
  end
  local file = relative(r, name)
  local last = vim.api.nvim_buf_line_count(buf)
  local lsp = #vim.lsp.get_clients({ bufnr = buf, name = 'teer' }) > 0
  for _, unit in ipairs(r.units) do
    if unit.file == file and listed(unit) then
      local hl = level_hl[unit.level]
      if M.opts.marks and not lsp and unit.new_range and unit.new_range.start <= last then
        vim.api.nvim_buf_set_extmark(buf, ns, unit.new_range.start - 1, 0, {
          virt_text = { { 'teer: ' .. unit.level, hl } },
          virt_text_pos = 'eol',
        })
      end
      for _, run in ipairs(M.opts.change_signs and unit.changed or {}) do
        for line = run.start, math.min(run['end'], last) do
          vim.api.nvim_buf_set_extmark(buf, ns, line - 1, 0, { sign_text = '▎', sign_hl_group = hl, priority = 20 })
        end
      end
    end
  end
  for _, comment in ipairs(r.comments or {}) do
    if comment.file == file and comment.line <= last then
      local rows = {}
      for i, part in ipairs(vim.split(comment.text, '\n')) do
        rows[i] = { { (i == 1 and '  ▍ you: ' or '  ▍      ') .. part, 'DiagnosticInfo' } }
      end
      vim.api.nvim_buf_set_extmark(buf, ns_comment, comment.line - 1, 0, {
        virt_lines = rows,
        sign_text = '●',
        sign_hl_group = 'DiagnosticInfo',
        priority = 30,
      })
    end
  end
end

local function mark_all()
  for _, buf in ipairs(vim.api.nvim_list_bufs()) do
    mark(buf)
  end
end

-- Proposed changes ----------------------------------------------------------

--- The previews the user dropped (`item unit index`), for this session.
local dropped = {}
--- By buffer: the previews it shows now ([`Proposal.render`]).
local shown_in = {}
--- By buffer: the hunks put in that the server does not know of yet.
local put_in = {}

local function drop_key(r, unit, index)
  return ('%s\n%s\n%d'):format(r.item, unit.id, index)
end

--- Show the proposed hunks of the review in `buf`, where their old text
--- still is; none without a review.
local function proposal_show(buf)
  if not vim.api.nvim_buf_is_loaded(buf) then
    return
  end
  local r = review()
  local name = vim.api.nvim_buf_get_name(buf)
  if not (r and M.opts.proposals) or name == '' or vim.bo[buf].buftype ~= '' then
    Proposal.clear(buf)
    shown_in[buf] = nil
    return
  end
  shown_in[buf] = Proposal.render(buf, r.units, relative(r, name), function(unit, index)
    return dropped[drop_key(r, unit, index)]
  end)
end

local function proposal_all()
  for _, buf in ipairs(vim.api.nvim_list_bufs()) do
    proposal_show(buf)
  end
end

-- The language server -----------------------------------------------------

--- Start `teer lsp` for `buf` when its repository has an item.
local function lsp_start(buf)
  if not (M.opts.lsp and client and client:connected()) then
    return
  end
  local name = vim.api.nvim_buf_get_name(buf)
  if name == '' or vim.bo[buf].buftype ~= '' or not vim.api.nvim_buf_is_loaded(buf) then
    return
  end
  local root = git_root(name)
  if not root then
    return
  end
  for _, item in ipairs(client.items) do
    if real(item.repo) == root then
      vim.lsp.start({ name = 'teer', cmd = { M.opts.bin, 'lsp' }, root_dir = root }, { bufnr = buf })
      return
    end
  end
end

local function lsp_start_all()
  for _, buf in ipairs(vim.api.nvim_list_bufs()) do
    lsp_start(buf)
  end
end

-- gitsigns ------------------------------------------------------------------

local function gitsigns_base(base)
  if not M.opts.gitsigns then
    return
  end
  local ok, gitsigns = pcall(require, 'gitsigns')
  if not ok then
    return
  end
  if base then
    gitsigns.change_base(base, true)
    open.gitsigns = true
  elseif open.gitsigns then
    gitsigns.reset_base(true)
    open.gitsigns = false
  end
end

-- The connection ------------------------------------------------------------

local function redraw_status()
  pcall(vim.cmd.redrawstatus, { bang = true })
end

--- No review is open here any more: the marks and the gitsigns base go.
--- The server is told by who calls this, when it does not know yet.
local function forget()
  open.item, open.all = nil, false
  if client then
    client.following = nil
  end
  gitsigns_base(nil)
  mark_all()
  proposal_all()
  Panel.close()
  line_update()
  -- A pull request's checkout was the directory of the tab: back to the
  -- one before it.
  local back = open.back
  open.back = nil
  if back and vim.uv.fs_stat(back) then
    vim.cmd.tcd(vim.fn.fnameescape(back))
  end
end

--- The server stopped: look for one every two seconds, without starting
--- it, so a review that is open follows again when another client (or
--- the next command here) brings the server back.
local function look_again()
  if again then
    return
  end
  again = uv.new_timer()
  again:start(
    2000,
    2000,
    vim.schedule_wrap(function()
      if client and not client:connected() and not client.gave_up then
        return client:attach()
      end
      if again then
        again:stop()
        again:close()
        again = nil
      end
    end)
  )
end

local function on_change(what, data)
  if what == 'review' or what == 'state' then
    local r = review()
    if r then
      fill(r)
      mark_all()
      proposal_all()
      panel_update()
      line_update()
    end
  end
  if what == 'removed' and data == open.item then
    forget()
  elseif what == 'lost' and data == open.item then
    forget()
    say('the server has the open review no more: run :Teer')
  elseif what == 'closed' then
    say('the teer server stopped. The next teer command starts it again')
    look_again()
  end
  if what == 'item' or what == 'state' then
    lsp_start_all()
  end
  redraw_status()
end

--- Autocommands, once: the language server and the marks follow the buffers.
local function start()
  if started then
    return
  end
  started = true
  vim.api.nvim_create_autocmd({ 'BufReadPost', 'BufNewFile' }, {
    group = group,
    callback = function(args)
      lsp_start(args.buf)
      mark(args.buf)
      proposal_show(args.buf)
    end,
  })
  -- A preview is where its old text is: it goes when the text changes,
  -- and comes back with `u`.
  vim.api.nvim_create_autocmd({ 'TextChanged', 'TextChangedI' }, {
    group = group,
    callback = function(args)
      if review() then
        proposal_show(args.buf)
      end
    end,
  })
  vim.api.nvim_create_autocmd('BufWritePost', {
    group = group,
    callback = function(args)
      M.saved(args.buf)
    end,
  })
  vim.api.nvim_create_autocmd('BufWipeout', {
    group = group,
    callback = function(args)
      shown_in[args.buf], put_in[args.buf] = nil, nil
    end,
  })
  vim.api.nvim_create_autocmd('LspAttach', {
    group = group,
    callback = function(args)
      mark(args.buf)
      local lsp = vim.lsp.get_client_by_id(args.data.client_id)
      if lsp and lsp.name == 'teer' then
        vim.diagnostic.config({
          virtual_text = M.opts.virtual_text,
          virtual_lines = false,
          underline = M.opts.underline,
          signs = M.opts.signs,
        }, vim.lsp.diagnostic.get_namespace(lsp.id))
        if not M.opts.lens then
          lsp.server_capabilities.codeLensProvider = nil
        end
      end
    end,
  })
  vim.api.nvim_create_autocmd({ 'CursorMoved', 'BufEnter', 'WinEnter' }, {
    group = group,
    callback = function()
      panel_update()
      line_update()
    end,
  })
end

--- The connected client; the server is started when none runs. nil, with
--- a message, when that fails.
local function connect()
  start()
  if not client then
    client = Client.new({ bin = M.opts.bin, on_change = on_change })
  end
  if client:connected() then
    return client
  end
  -- A new connection follows the open review again by itself.
  local ok, err = client:connect(true)
  if not ok then
    fail(err)
    return nil
  end
  return client
end

--- Send `action`; false, with the server's message shown, when it fails.
local function act(action)
  local c = connect()
  if not c then
    return false
  end
  local ok, answer = c:act(action)
  if not ok then
    fail(answer)
    return false
  end
  return true, answer
end

-- Open ------------------------------------------------------------------------

--- Follow the review of item `id` and list its units.
local function open_item(id)
  local c = connect()
  if not c then
    return
  end
  if open.item and open.item ~= id then
    gitsigns_base(nil)
  end
  open.item, open.all = id, false
  -- The server learns where this Neovim listens: another client can send
  -- it to a file and line of the item.
  local ok, err = c:follow(id, vim.v.servername)
  local r = review()
  if not ok or not r then
    local problem = err
    for _, item in ipairs(c.items) do
      if item.id == id then
        problem = item.problem or problem
      end
    end
    forget()
    return fail(problem or 'this change has no review')
  end
  show_list()
  gitsigns_base(r.base)
  if M.opts.panel then
    Panel.open(M.opts.panel_position, M.opts.panel_size)
    panel_update()
  end
  mark_all()
  line_update()
  local n = #listed_units(r)
  local left_out = hidden_text(r)
  say(('%s: %d unit%s to look at%s'):format(r.title, n, n == 1 and '' or 's', left_out and (', ' .. left_out) or ''))
  return true
end

--- The item of the review that is open here, as the server has it.
local function open_entry()
  for _, item in ipairs(client and client.items or {}) do
    if item.id == open.item then
      return item
    end
  end
end

--- The root of the repository this window is in.
local function root_here()
  local name = vim.api.nvim_buf_get_name(0)
  return (vim.bo.buftype == '' and name ~= '' and git_root(name)) or git_root(vim.fn.getcwd())
end

--- Open the review of item `id`, whose code is in `dir`, and go to its
--- most critical unit. A checkout that is not the directory of the tab
--- becomes it (`:tcd`); `:TeerFinish` and `:TeerClose` go back.
local function open_in(id, dir)
  local before = vim.fn.getcwd()
  local back = open.back
  -- Another review was open: its directory is not the one to go back to.
  if open.item then
    open.back = nil
    if back and vim.uv.fs_stat(back) then
      before = back
    end
  end
  if real(dir) ~= real(before) then
    vim.cmd.tcd(vim.fn.fnameescape(dir))
  end
  if not open_item(id) then
    if real(vim.fn.getcwd()) ~= real(before) then
      vim.cmd.tcd(vim.fn.fnameescape(before))
    end
    return
  end
  if real(dir) ~= real(before) then
    open.back = before
  end
  if #listed_units(review()) > 0 then
    M.jump(1)
  end
end

--- Open what the picker's cursor was on: a pull request (tab 1) is
--- fetched into teer's checkout first, which takes a while; the editor
--- stays free. A local change (tab 2) is read where it is.
local function open_picked(tab, row, root)
  local c = connect()
  if not c then
    return
  end
  local target, what
  if tab == 1 then
    target, what = { kind = 'pr', url = row.url, repo = root }, ('#%d %s'):format(row.number, row.title)
  else
    target, what = { kind = 'repo', path = row.path }, row.name
  end
  say(('reading %s…'):format(what))
  c:send({ name = 'open', target = target }, function(answer)
    vim.schedule(function()
      if not answer.ok then
        return fail(answer.message or ('%s has no review'):format(what))
      end
      for _, item in ipairs(c.items) do
        if item.id == answer.item then
          if item.problem then
            return fail(item.problem)
          end
          return open_in(item.id, item.repo)
        end
      end
      fail(('%s has nothing to review'):format(what))
    end)
  end)
end

--- Run `teer <args> --json` in `root` and give `done` what it printed,
--- decoded, or nil and why it failed.
local function ask_cli(root, args, done)
  local cmd = vim.list_extend({ M.opts.bin, '-C', root }, args)
  cmd[#cmd + 1] = '--json'
  local ok, err = pcall(vim.system, cmd, { text = true }, function(out)
    vim.schedule(function()
      if out.code ~= 0 then
        local why = vim.trim(out.stderr or ''):gsub('^teer: ', '')
        return done(nil, why ~= '' and why or ('teer %s failed'):format(args[1]))
      end
      local decoded, rows = pcall(vim.json.decode, out.stdout)
      if not decoded or type(rows) ~= 'table' then
        return done(nil, ('teer %s printed no list'):format(args[1]))
      end
      done(rows)
    end)
  end)
  if not ok then
    done(nil, ("can't run %s: %s"):format(M.opts.bin, tostring(err)))
  end
end

--- `:Teer`: the picker of this repository. Its first tab has the pull
--- requests that ask for your review, its second the local changes.
--- `:Teer prs` and `:Teer local` open it on that tab.
function M.pick(tab)
  local root = root_here()
  if not root then
    return fail('this is no git repository: open a file of one, or :cd into it')
  end
  Picker.open({
    load = function(which, done)
      ask_cli(root, { which == 1 and 'prs' or 'changes' }, done)
    end,
    open = function(which, row)
      open_picked(which, row, root)
    end,
  }, tab)
end

--- `:Teer`: the picker. `:Teer all`: the list of the open review with
--- every unit, the routine ones and the test code too; again, without
--- them. `:Teer again`: read the open change again.
function M.open(arg)
  if arg == 'all' then
    local r = review()
    if not r then
      return say('no review is open: run :Teer')
    end
    open.all = not open.all
    fill(r)
    mark_all()
    return say(open.all and 'the list has every unit' or 'the list has the units that need you')
  elseif arg == 'again' then
    local item = open_entry()
    if not item then
      return say('no review is open: run :Teer')
    end
    local target = item.pr and { kind = 'pr', url = item.pr.url } or { kind = 'repo', path = item.repo }
    if act({ name = 'open', target = target }) then
      say('read again')
    end
    return
  elseif arg == 'prs' then
    return M.pick(1)
  elseif arg == 'local' then
    return M.pick(2)
  end
  M.pick()
end

--- `:TeerClose`: stop following the review; the gitsigns base and the
--- directory of the tab go back. The server keeps the review and its
--- comments for the next `:Teer`. With `remove`, it lets them go.
function M.close(remove)
  local id = open.item
  if not id then
    return say('no review is open')
  end
  if client then
    client:unfollow()
  end
  forget()
  if remove then
    act({ name = 'close', item = id })
  end
end

-- Units -----------------------------------------------------------------------

local function unit_by_id(r, id)
  for i, unit in ipairs(r.units) do
    if unit.id == id then
      return unit, i
    end
  end
end

--- The unit under the cursor: the smallest one of this file whose lines
--- hold the cursor line; in the quickfix window, the unit of the entry.
local function unit_here()
  local r = review()
  if not r then
    return
  end
  if vim.bo.buftype == 'quickfix' then
    local list = qf_list()
    local entry = list and vim.fn.getqflist({ id = 0 }).id == list.id and list.items[vim.fn.line('.')]
    return r, entry and unit_by_id(r, entry.user_data) or nil
  end
  local name = vim.api.nvim_buf_get_name(0)
  local file = name ~= '' and relative(r, name)
  local line = vim.api.nvim_win_get_cursor(0)[1]
  local best
  for _, unit in ipairs(r.units) do
    local range = unit.new_range
    if unit.file == file and range and range.start <= line and line <= range['end'] then
      if not best or range['end'] - range.start < best.new_range['end'] - best.new_range.start then
        best = unit
      end
    end
  end
  return r, best
end

--- The panel says what teer knows about the unit under the cursor, and
--- first what points at the cursor line. In the panel itself, and in a
--- window that is no file and no list, it keeps what it shows.
panel_update = function()
  if not Panel.is_open() then
    return
  end
  local win = vim.api.nvim_get_current_win()
  if win == Panel.win() or vim.api.nvim_win_get_config(win).relative ~= '' then
    return
  end
  local buftype = vim.bo.buftype
  if buftype ~= '' and buftype ~= 'quickfix' then
    return
  end
  local r, unit = unit_here()
  if not r then
    return
  end
  local line = buftype == '' and vim.api.nvim_win_get_cursor(0)[1] or nil
  Panel.show(Panel.render(unit, line))
end

--- Where the one line under the cursor line is: its buffer and its mark.
local line_at = { buf = nil, id = nil }

--- One line under the cursor line says what teer knows there: the finding
--- that points at the line, else the unit in a glance. It follows the
--- cursor; outside a unit of the review there is none.
line_update = function()
  if line_at.buf and vim.api.nvim_buf_is_valid(line_at.buf) then
    pcall(vim.api.nvim_buf_del_extmark, line_at.buf, ns_line, line_at.id)
  end
  line_at.buf, line_at.id = nil, nil
  if not M.opts.line or vim.bo.buftype ~= '' or vim.api.nvim_win_get_config(0).relative ~= '' then
    return
  end
  local r, unit = unit_here()
  if not r or not unit then
    return
  end
  local buf, row = vim.api.nvim_get_current_buf(), vim.api.nvim_win_get_cursor(0)[1]
  local chunks = Panel.line(unit, row)
  if not chunks then
    return
  end
  -- As far in as the code of the line.
  table.insert(chunks, 1, { string.rep(' ', vim.fn.indent(row)) })
  line_at.buf = buf
  line_at.id = vim.api.nvim_buf_set_extmark(buf, ns_line, row - 1, 0, { virt_lines = { chunks } })
end

--- `:TeerMore`: all that teer knows about the unit under the cursor, in a
--- small window at the cursor. It closes when the cursor moves.
function M.more()
  local r, unit = unit_here()
  if not r then
    return say('no review is open: run :Teer')
  end
  local line = vim.bo.buftype == '' and vim.api.nvim_win_get_cursor(0)[1] or nil
  local lines, hls = Panel.render(unit, line)
  local buf = vim.lsp.util.open_floating_preview(lines, '', {
    border = 'rounded',
    focus_id = 'teer.more',
    max_width = 72,
    wrap = true,
  })
  for _, hl in ipairs(hls) do
    vim.api.nvim_buf_set_extmark(buf, ns, hl[1], hl[2], {
      end_row = hl[3] == -1 and hl[1] + 1 or hl[1],
      end_col = hl[3] == -1 and 0 or hl[3],
      hl_group = hl[4],
    })
  end
end

-- Proposed changes: the commands ------------------------------------------------

--- The preview a command works on: the one whose old lines hold the
--- cursor line, else the first one of the unit under the cursor.
local function preview_here()
  if not review() then
    return say('no review is open: run :Teer')
  end
  local buf = vim.api.nvim_get_current_buf()
  local _, unit = unit_here()
  local s = Proposal.pick(shown_in[buf] or {}, vim.api.nvim_win_get_cursor(0)[1], unit and unit.id)
  if not s then
    return say('no proposed change is here')
  end
  return buf, s
end

--- `:TeerPut`: put the proposed hunk under the cursor into the buffer, as
--- one edit (`u` takes it back). The server learns of it when the file is
--- saved with the hunk in it.
function M.put()
  local buf, s = preview_here()
  if not buf then
    return
  end
  local r = review()
  Proposal.put(buf, s)
  put_in[buf] = put_in[buf] or {}
  table.insert(put_in[buf], { item = r.item, unit = s.unit.id, index = s.index, hunk = s.hunk })
  proposal_show(buf)
  vim.api.nvim_win_set_cursor(0, { s.at.row + 1, 0 })
  say('the proposed change is in: save the file to keep it, u takes it back')
end

--- `:TeerDrop`: take the preview under the cursor away, for this session.
--- The file never had it.
function M.drop()
  local buf, s = preview_here()
  if not buf then
    return
  end
  dropped[drop_key(review(), s.unit, s.index)] = true
  proposal_show(buf)
end

--- `buf` was saved: each hunk put in that is still in (its old text is
--- gone) is told to the server; one taken back with `u` is forgotten.
function M.saved(buf)
  local waits = put_in[buf]
  put_in[buf] = nil
  if not waits or not vim.api.nvim_buf_is_loaded(buf) then
    return
  end
  local lines = vim.api.nvim_buf_get_lines(buf, 0, -1, false)
  for _, w in ipairs(waits) do
    if not Proposal.locate(lines, w.hunk) then
      act({ name = 'applied', item = w.item, unit = w.unit, hunks = { w.index - 1 } })
    end
  end
end

--- `:TeerPropose`: ask the agent for a proposed change on the unit under
--- the cursor. The answer takes a while; the preview shows when it is in.
function M.propose()
  local r, unit = unit_here()
  if not r then
    return say('no review is open: run :Teer')
  elseif not unit then
    return say('no unit of the review is here')
  end
  local c = connect()
  if not c then
    return
  end
  say(('asking the agent for a change on %s…'):format(unit.symbol))
  c:send({ name = 'propose', item = r.item, unit = unit.id }, function(answer)
    vim.schedule(function()
      if not answer.ok then
        return fail(answer.message or 'the agent proposed nothing')
      end
      local now = review()
      local u = now and unit_by_id(now, unit.id)
      local n = u and u.proposal and #u.proposal.hunks or 0
      say(n > 0 and ('%s: %d proposed change%s'):format(unit.symbol, n, n == 1 and '' or 's')
        or ('%s: the agent proposed no change'):format(unit.symbol))
    end)
  end)
end

--- `:TeerPanel`: open or close the panel of the unit under the cursor.
function M.panel()
  if Panel.is_open() then
    return Panel.close()
  end
  if not review() then
    return say('no review is open: run :Teer')
  end
  Panel.open(M.opts.panel_position, M.opts.panel_size)
  panel_update()
  line_update()
end

--- The review and the unit a command works on; nil, with a message, when
--- there is none.
local function target()
  local r, unit = unit_here()
  if not r then
    say('no review is open: run :Teer')
  elseif not unit then
    say('no unit of the review is here')
  else
    return r, unit
  end
end

--- Go to unit number `index` of `r`: its file and first line, and the
--- same entry in the quickfix list. A unit whose file is gone is shown in
--- the quickfix window instead.
local function go(r, index)
  local unit = r.units[index]
  local list = qf_list()
  -- The entry of the unit, when the list has it.
  for i, entry in ipairs(list and list.items or {}) do
    if entry.user_data == unit.id then
      vim.fn.setqflist({}, 'a', { id = list.id, idx = i })
    end
  end
  local path = r.root .. '/' .. unit.file
  if not uv.fs_stat(path) then
    if list and vim.fn.getqflist({ id = 0 }).id == list.id then
      vim.cmd('botright copen')
    end
    return say(('%s is gone: %s'):format(unit.file, unit_text(unit)))
  end
  if vim.bo.buftype == 'quickfix' then
    vim.cmd.wincmd('p')
  end
  vim.cmd("normal! m'")
  if real(vim.api.nvim_buf_get_name(0)) ~= real(path) then
    local ok, err = pcall(vim.cmd.edit, vim.fn.fnameescape(vim.fn.fnamemodify(path, ':.')))
    if not ok then
      return fail(tostring(err))
    end
  end
  local line = math.min(unit_line(unit), vim.api.nvim_buf_line_count(0))
  vim.api.nvim_win_set_cursor(0, { line, 0 })
  vim.cmd('normal! zv')
end

--- Go to the next (`step` 1) or previous (`step` -1) unit of the list, in
--- its order, from unit `from` (default: the one under the cursor). It
--- wraps.
function M.jump(step, from)
  local r = review()
  if not r then
    return say('no review is open: run :Teer')
  end
  if not from then
    local _, here = unit_here()
    from = here and here.id
  end
  local n = #r.units
  local _, at = unit_by_id(r, from)
  at = at or (step > 0 and 0 or n + 1)
  for i = 1, n do
    local index = (at - 1 + step * i) % n + 1
    if listed(r.units[index]) then
      return go(r, index)
    end
  end
  say('no unit is in the list: :Teer all shows the routine ones')
end

-- Comments and the end of a review ------------------------------------------------

--- The comment of `r` on line `line` of `file`.
local function comment_at(r, file, line)
  for _, comment in ipairs(r.comments or {}) do
    if comment.file == file and comment.line == line then
      return comment
    end
  end
end

--- `:TeerComment [text]`: write a comment on the cursor line. Without
--- text it asks, with the comment that is there; an empty answer deletes
--- it. On a pull request the comment is posted on that line; on a local
--- change it goes to the agent with the line.
function M.comment(text)
  local r = review()
  if not r then
    return say('no review is open: run :Teer')
  end
  local name = vim.api.nvim_buf_get_name(0)
  local file = vim.bo.buftype == '' and name ~= '' and relative(r, name)
  if not file then
    return say('this file is not in the repository of the review')
  end
  local line = vim.api.nvim_win_get_cursor(0)[1]
  local code = vim.api.nvim_get_current_line()
  local had = comment_at(r, file, line)
  local function set(answer)
    if not answer or (answer == '' and not had) then
      return
    end
    act({
      name = 'comment',
      item = r.item,
      file = file,
      line = line,
      text = answer ~= '' and answer or nil,
      code = code,
    })
  end
  if text and text ~= '' then
    return set(text)
  end
  vim.ui.input({ prompt = 'teer comment: ', default = had and had.text or '' }, set)
end

--- Send `finish` for the open review and say what the server says. A
--- message no agent session took goes to the clipboard.
local function finish(r, how, message)
  local c = connect()
  if not c then
    return
  end
  c:send({ name = 'finish', item = r.item, how = how, message = message }, function(answer)
    vim.schedule(function()
      if not answer.ok then
        return fail(answer.message or 'the review was not finished')
      end
      local said = answer.message or 'done'
      if answer.text then
        vim.fn.setreg('"', answer.text)
        pcall(vim.fn.setreg, '+', answer.text)
        said = said .. ' The message is in the clipboard: paste it into your agent.'
      end
      say(said)
    end)
  end)
end

--- Ask for the commit message in a small window below, with what the
--- agent wrote in it. `:w` commits; `q` (or closing the window) does not.
local function commit_window(r, draft)
  vim.cmd('botright 10new')
  local buf, win = vim.api.nvim_get_current_buf(), vim.api.nvim_get_current_win()
  vim.api.nvim_buf_set_name(buf, 'teer://commit')
  vim.bo[buf].buftype = 'acwrite'
  vim.bo[buf].bufhidden = 'wipe'
  vim.bo[buf].swapfile = false
  vim.bo[buf].filetype = 'gitcommit'
  vim.api.nvim_buf_set_lines(buf, 0, -1, false, vim.split(draft, '\n'))
  vim.bo[buf].modified = false
  vim.wo[win].winbar = ' teer: the commit message · :w commits · q cancels '
  local function leave()
    if vim.api.nvim_win_is_valid(win) then
      vim.api.nvim_win_close(win, true)
    end
  end
  vim.api.nvim_create_autocmd('BufWriteCmd', {
    buffer = buf,
    callback = function()
      local message = vim.trim(table.concat(vim.api.nvim_buf_get_lines(buf, 0, -1, false), '\n'))
      if message == '' then
        return fail('the commit message is empty')
      end
      vim.bo[buf].modified = false
      leave()
      say('committing…')
      finish(r, 'commit', message)
    end,
  })
  vim.keymap.set('n', 'q', leave, { buffer = buf, nowait = true, desc = 'teer: do not commit' })
end

--- Commit the reviewed files: the agent writes a message first, which
--- takes a moment; the editor stays free.
local function commit(r)
  local c = connect()
  if not c then
    return
  end
  say('writing a commit message…')
  c:send({ name = 'draft', item = r.item }, function(answer)
    vim.schedule(function()
      if not answer.ok then
        return fail(answer.message or 'no commit message')
      end
      commit_window(r, answer.text or '')
    end)
  end)
end

--- What `:TeerFinish` offers for review `r` of `item`: `{ label, run }`
--- each. A pull request: approve, request changes, comment. A local
--- change: send the comments to the agent, commit.
local function finish_choices(r, item)
  local n = #(r.comments or {})
  local with = n == 0 and '' or (' with %d comment%s'):format(n, n == 1 and '' or 's')
  local choices = {}
  local function add(label, run)
    choices[#choices + 1] = { label = label, run = run }
  end
  if item.pr then
    local pr = '#' .. item.pr.number
    add(('Approve %s%s'):format(pr, with), function()
      finish(r, 'approve')
    end)
    add(('Request changes on %s%s'):format(pr, with), function()
      finish(r, 'request_changes')
    end)
    if n > 0 then
      add(('Comment on %s: %d comment%s, no verdict'):format(pr, n, n == 1 and '' or 's'), function()
        finish(r, 'comment')
      end)
    end
  else
    if n > 0 then
      add(('Send %d comment%s to the agent'):format(n, n == 1 and '' or 's'), function()
        finish(r, 'send')
      end)
    end
    if r.head == 'WORKTREE' then
      add(n > 0 and 'Commit the changes (the comments are dropped)' or 'Commit the changes', function()
        commit(r)
      end)
    end
  end
  return choices
end

--- `:TeerFinish`: end the review. It asks what to do. `how` (`approve`,
--- `request`, `comment`, `send`, `commit`) answers for a key map.
function M.finish(how)
  local r, item = review(), open_entry()
  if not r or not item then
    return say('no review is open: run :Teer')
  end
  local choices = finish_choices(r, item)
  if #choices == 0 then
    return say('nothing to do here: the branch is committed and has no comment. :TeerComment writes one')
  end
  if how and how ~= '' then
    local words = { approve = 'Approve', request = 'Request', comment = 'Comment', send = 'Send', commit = 'Commit' }
    for _, choice in ipairs(choices) do
      if words[how] and choice.label:find(words[how], 1, true) == 1 then
        return choice.run()
      end
    end
    return fail(('%s is not possible for this review'):format(how))
  end
  vim.ui.select(choices, {
    prompt = 'Finish the review of ' .. r.title,
    format_item = function(choice)
      return choice.label
    end,
  }, function(choice)
    if choice then
      choice.run()
    end
  end)
end

--- Mark a finding of the unit useful (`value` true) or not. The finding
--- on the cursor line, else the only one, else one you pick. The same
--- mark again takes it back.
function M.useful(value)
  local r, unit = target()
  if not unit then
    return
  end
  if #unit.findings == 0 then
    return say('this unit has no finding')
  end
  local function set(index)
    if not index then
      return
    end
    local useful = value
    if unit.findings[index].useful == value then
      useful = nil
    end
    act({ name = 'useful', item = r.item, unit = unit.id, finding = index - 1, useful = useful })
  end
  local line = vim.bo.buftype == '' and vim.api.nvim_win_get_cursor(0)[1]
  local here = {}
  for i, finding in ipairs(unit.findings) do
    for _, ref in ipairs(finding.lines) do
      if ref.side == 'new' and ref.line == line then
        here[#here + 1] = i
        break
      end
    end
  end
  if #here == 1 or #unit.findings == 1 then
    return set(here[1] or 1)
  end
  local indexes = vim.tbl_keys(unit.findings)
  table.sort(indexes)
  vim.ui.select(indexes, {
    prompt = value and 'Useful finding' or 'Not useful finding',
    format_item = function(i)
      return vim.split(unit.findings[i].statement, '\n')[1]
    end,
  }, set)
end

-- Diff --------------------------------------------------------------------------

--- `:TeerDiff`: this file against the base of the review.
function M.diff()
  local r = review()
  if not r then
    return say('no review is open: run :Teer')
  end
  local name = vim.api.nvim_buf_get_name(0)
  local file = vim.bo.buftype == '' and name ~= '' and relative(r, name)
  if not file then
    return say('this file is not in the review')
  end
  if vim.fn.exists(':DiffviewOpen') == 2 then
    return vim.cmd(('DiffviewOpen %s -- %s'):format(r.base, vim.fn.fnameescape(name)))
  end
  -- The old side is open already: the same command again closes it.
  local old_side = ('teer://%s/%s'):format(r.base:sub(1, 8), file)
  for _, shown in ipairs(vim.api.nvim_list_bufs()) do
    if vim.api.nvim_buf_get_name(shown) == old_side then
      return vim.api.nvim_buf_delete(shown, { force = true })
    end
  end
  -- A file the change added has no old side: an empty one.
  local shown = vim.system({ 'git', '-C', r.root, 'show', r.base .. ':' .. file }, { text = true }):wait()
  local old = shown.code == 0 and vim.split(shown.stdout, '\n') or {}
  if old[#old] == '' then
    old[#old] = nil
  end
  local filetype, win = vim.bo.filetype, vim.api.nvim_get_current_win()
  vim.cmd('diffthis')
  vim.cmd('leftabove vnew')
  local buf = vim.api.nvim_get_current_buf()
  vim.api.nvim_buf_set_lines(buf, 0, -1, false, old)
  vim.api.nvim_buf_set_name(buf, old_side)
  vim.bo[buf].buftype = 'nofile'
  vim.bo[buf].bufhidden = 'wipe'
  vim.bo[buf].swapfile = false
  vim.bo[buf].modifiable = false
  vim.bo[buf].filetype = filetype
  vim.cmd('diffthis')
  vim.api.nvim_create_autocmd('BufWipeout', {
    buffer = buf,
    once = true,
    callback = function()
      if vim.api.nvim_win_is_valid(win) then
        vim.api.nvim_win_call(win, function()
          vim.cmd('diffoff')
        end)
      end
    end,
  })
  vim.api.nvim_set_current_win(win)
end

-- Status line and setup ---------------------------------------------------------

--- The open review in one line, for a status line: the units in the list
--- and your comments (`4 units · 2 comments`). Empty when none is open.
function M.status()
  local r = review()
  if not r then
    return ''
  end
  local n, c = #listed_units(r), #(r.comments or {})
  local text = ('%d unit%s'):format(n, n == 1 and '' or 's')
  return c == 0 and text or ('%s · %d comment%s'):format(text, c, c == 1 and '' or 's')
end

local maps = {
  { 't', 'Teer', 'pick a pull request or a local change' },
  { 'n', 'TeerNext', 'next unit' },
  { 'p', 'TeerPrev', 'previous unit' },
  { 'c', 'TeerComment', 'comment on this line' },
  { 'f', 'TeerFinish', 'finish the review' },
  { 'a', 'Teer all', 'list every unit, or only the ones that need you' },
  { 'r', 'Teer again', 'read the change again' },
  { 'u', 'TeerUseful', 'the finding is useful' },
  { 'U', 'TeerNotUseful', 'the finding is not useful' },
  { 'd', 'TeerDiff', 'this file against the base of the review' },
  { 'v', 'TeerPanel', 'open or close the panel of the unit under the cursor' },
  { 'k', 'TeerMore', 'all about the unit under the cursor, at the cursor' },
  { 'e', 'TeerPropose', 'ask the agent for a proposed change on the unit' },
  { 'y', 'TeerPut', 'put the proposed change under the cursor into the file' },
  { 'x', 'TeerDrop', 'take the preview of the proposed change away' },
  { 'q', 'TeerClose', 'close the review' },
}

function M.setup(opts)
  M.opts = vim.tbl_deep_extend('force', vim.deepcopy(defaults), opts or {})
  if client then
    -- Another binary may be another server: the open review ends here.
    client:close()
    client = nil
    forget()
  end
  if M.opts.mappings then
    for _, map in ipairs(maps) do
      vim.keymap.set('n', M.opts.prefix .. map[1], '<cmd>' .. map[2] .. '<cr>', { desc = 'teer: ' .. map[3] })
    end
  end
end

return M
