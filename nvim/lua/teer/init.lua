--- teer.nvim: Neovim as the review screen of teer.
---
--- The teer server holds the inbox and the reviews. This plugin is one of
--- its clients: it puts the units of a review into the quickfix list,
--- jumps to the next unit that waits, and sends the decisions. Findings
--- on the code come from `teer lsp`, which this plugin starts.

local Client = require('teer.client')
local Inbox = require('teer.inbox')
local Panel = require('teer.panel')
local Proposal = require('teer.proposal')

local uv = vim.uv
local M = {}

local defaults = {
  --- The teer binary.
  bin = 'teer',
  --- Start `teer lsp` in the files of a repository the inbox has.
  lsp = true,
  --- After accept or flag, go to the next unit that waits.
  advance = true,
  --- Open the quickfix window when `:Teer` fills the list.
  open_list = true,
  --- true: the quickfix list also has the routine units and the units
  --- with no behavior change. A flagged unit is in the list in any case.
  list_routine = false,
  --- Set the gitsigns base to the base of the review while it is open, so
  --- its signs show the change of the review.
  gitsigns = true,
  --- Level and state beside a unit's first line, while `teer lsp` is not
  --- attached to the buffer.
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
  --- true: accept / flag / note above each unit, as code lenses.
  lens = false,
  --- true: define the key maps of the README under `prefix`.
  mappings = false,
  --- The prefix of the key maps.
  prefix = '<leader>t',
}

M.opts = vim.deepcopy(defaults)

local ns = vim.api.nvim_create_namespace('teer')
local ns_line = vim.api.nvim_create_namespace('teer.line')
local group = vim.api.nvim_create_augroup('teer', { clear = true })

--- What is open here: the item whose review this Neovim follows, the
--- quickfix list that shows it, and whether the gitsigns base is ours.
local open = { item = nil, qf_id = nil, qf_item = nil, gitsigns = false }
local client
local started = false
local last_attach = 0
--- Looks for the server again after it stopped.
local again
--- Show the unit under the cursor in the panel (defined with the units).
local panel_update
--- Show the one line under the cursor line (defined with the units).
local line_update

--- The inbox buffer says what the server says now.
local function inbox_update()
  Inbox.redraw()
end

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

--- The first line of the unit's note, as the list and the marks say it.
local function note_text(unit)
  if unit.note then
    return 'note: ' .. vim.split(unit.note.text, '\n')[1]
  end
end

--- The state of a unit when the user decided: a unit that waits says
--- nothing, because that is what each unit is until then.
local function decided(unit)
  return unit.decision ~= 'pending' and unit.decision or nil
end

--- `level · symbol — first finding line [note: its first line]`; a
--- decided unit says its state after the level: `look · accepted · pay`.
local function unit_text(unit)
  local state = decided(unit)
  local text = state and ('%s · %s · %s'):format(unit.level, state, unit.symbol)
    or ('%s · %s'):format(unit.level, unit.symbol)
  local first = unit.findings[1] and unit.findings[1].statement or unit.summary
  if first and first ~= '' then
    text = text .. ' — ' .. vim.split(first, '\n')[1]
  end
  local note = note_text(unit)
  return note and ('%s [%s]'):format(text, note) or text
end

--- Whether `unit` is in the quickfix list: a routine unit and a unit with
--- no behavior change only with `list_routine`, or when it is flagged.
local function listed(unit)
  local quiet = unit.level == 'routine' or unit.level == 'same'
  return not quiet or M.opts.list_routine or unit.decision == 'flagged'
end

local function qf_entries(r)
  local entries = {}
  for _, unit in ipairs(r.units) do
    if listed(unit) then
      local lnum, end_lnum = unit_line(unit)
      entries[#entries + 1] = {
        filename = r.root .. '/' .. unit.file,
        lnum = lnum,
        end_lnum = end_lnum,
        text = unit_text(unit),
        user_data = unit.id,
      }
    end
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

local mark_hl = { pending = 'DiagnosticHint', accepted = 'DiagnosticOk', flagged = 'DiagnosticWarn' }

--- Level, state and note at the end of each unit's first line in `buf`. Left
--- out when `teer lsp` is attached: its diagnostics and lenses say more.
local function mark(buf)
  if not vim.api.nvim_buf_is_loaded(buf) then
    return
  end
  vim.api.nvim_buf_clear_namespace(buf, ns, 0, -1)
  local r = review()
  local name = vim.api.nvim_buf_get_name(buf)
  if not (r and M.opts.marks) or name == '' or vim.bo[buf].buftype ~= '' then
    return
  end
  if #vim.lsp.get_clients({ bufnr = buf, name = 'teer' }) > 0 then
    return
  end
  local file = relative(r, name)
  local last = vim.api.nvim_buf_line_count(buf)
  for _, unit in ipairs(r.units) do
    if unit.file == file and unit.new_range and unit.new_range.start <= last then
      local state = decided(unit)
      local text = 'teer: ' .. unit.level .. (state and (' · ' .. state) or '')
      local note = note_text(unit)
      vim.api.nvim_buf_set_extmark(buf, ns, unit.new_range.start - 1, 0, {
        virt_text = { { note and (text .. ' · ' .. note) or text, mark_hl[unit.decision] } },
        virt_text_pos = 'eol',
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
  open.item = nil
  if client then
    client.following = nil
  end
  gitsigns_base(nil)
  mark_all()
  proposal_all()
  Panel.close()
  line_update()
  inbox_update()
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
    say('the item of the open review is not in the inbox any more')
  elseif what == 'closed' then
    say('the teer server stopped. The next teer command starts it again')
    look_again()
  end
  if what == 'item' or what == 'state' then
    lsp_start_all()
  end
  inbox_update()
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
  open.item = id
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
    return fail(problem or 'this item has no review')
  end
  show_list()
  gitsigns_base(r.base)
  if M.opts.panel then
    Panel.open(M.opts.panel_position, M.opts.panel_size)
    panel_update()
  end
  line_update()
  local waits = #vim.tbl_filter(function(unit)
    return unit.decision == 'pending'
  end, r.units)
  inbox_update()
  say(('%s: %d units, %d wait'):format(r.title, #r.units, waits))
  return true
end

local open_from_inbox

--- Fetch the pull request of `item` into the clone it names (`item.fetch`),
--- then open it. The fetch takes a while; the editor stays free.
local function fetch_then_open(item, tab)
  local c = connect()
  if not c then
    return
  end
  say(('fetching %s…'):format(item.title))
  c:send({ name = 'open', target = { kind = 'pr', url = item.fetch.url, repo = item.fetch.repo } }, function(answer)
    vim.schedule(function()
      if not answer.ok then
        return fail(answer.message or ('%s was not fetched'):format(item.title))
      end
      for _, now in ipairs(c.items) do
        if now.id == answer.item then
          return open_from_inbox(now, tab)
        end
      end
    end)
  end)
end

--- Make the directory of the tab the checkout of `item`, follow its
--- review, and go to its most critical unit that waits. With `tab`, in a
--- new tab: the directory of this one stays.
function open_from_inbox(item, tab)
  if item.fetch then
    return fetch_then_open(item, tab)
  end
  if item.problem then
    return fail(item.problem)
  end
  if tab then
    vim.cmd.tabnew()
  end
  vim.cmd.tcd(vim.fn.fnameescape(item.repo))
  if not open_item(item.id) then
    return
  end
  local r = review()
  for _, unit in ipairs(r and r.units or {}) do
    if unit.decision == 'pending' then
      return M.jump(1)
    end
  end
end

--- What `send` does with `item`, as a question; nil, with a message,
--- when there is nothing to send.
local function send_question(item)
  local c = item.counts
  if item.turn ~= 'yours' then
    return say('what is flagged is out already: ' .. (item.sent or 'the agent has it'))
  end
  local units = ('%d flagged unit%s'):format(c.flagged, c.flagged == 1 and '' or 's')
  if not item.pr then
    if c.flagged == 0 then
      return say(('nothing is flagged in "%s"'):format(item.title))
    end
    return ('Send %s of "%s" to the agent?'):format(units, item.title)
  end
  local n = item.pr.number
  if c.flagged > 0 then
    return ('Request changes on pull request #%d with %s?'):format(n, units)
  elseif Inbox.waits(item) == 0 then
    return ('Approve pull request #%d?'):format(n)
  end
  return ('Post your notes as a comment on pull request #%d?'):format(n)
end

--- Send what is flagged in `item`, after a question: the turn goes to
--- the agent or the author. The answer takes a while; the editor stays free.
local function send_item(item)
  if item.problem then
    return fail(item.problem)
  end
  local question = send_question(item)
  if not question or vim.fn.confirm(question, '&Send\n&Cancel', 2) ~= 1 then
    return
  end
  local c = connect()
  if not c then
    return
  end
  c:send({ name = 'send', item = item.id }, function(answer)
    vim.schedule(function()
      if not answer.ok then
        return fail(answer.message or 'nothing was sent')
      end
      say(answer.message or ('sent what is flagged in "%s"'):format(item.title))
    end)
  end)
end

--- Take `item` out of the inbox. Its saved review stays.
local function remove_item(item)
  if act({ name = 'close', item = item.id }) then
    say(('"%s" is out of the inbox'):format(item.title))
  end
end

--- The branch that is checked out in worktree `repo`, read from its
--- HEAD file; false when no branch is (a detached HEAD), nil when the
--- file can't be read.
local function head_branch(repo)
  local function first_line(path)
    local file = io.open(path)
    local line = file and file:read('*l')
    if file then
      file:close()
    end
    return line
  end
  local git = repo .. '/.git'
  local st = uv.fs_stat(git)
  if not st then
    return nil
  end
  if st.type == 'file' then
    -- A linked worktree: the file says where its git directory is.
    local dir = (first_line(git) or ''):match('^gitdir: (.+)$')
    if not dir then
      return nil
    end
    git = dir:sub(1, 1) == '/' and dir or (repo .. '/' .. dir)
  end
  local head = first_line(git .. '/HEAD')
  if not head then
    return nil
  end
  return head:match('^ref: refs/heads/(.+)$') or false
end

--- True when the code of `item` is there to open: it has a review, its
--- directory exists, and the branch of a change in a worktree is the one
--- that is checked out there.
local function can_open(item)
  if item.problem or not uv.fs_stat(item.repo) then
    return false
  end
  if not item.pr and item.branch then
    local head = head_branch(item.repo)
    if head ~= nil and head ~= item.branch then
      return false
    end
  end
  return true
end

--- The pull request of `item` when its repository is one of `slugs`
--- (`owner/repo` in lower case, as a set): its URL.
local function pr_here(item, slugs)
  local key = item.key
  if not slugs or not key or key.by ~= 'pr' or not slugs[(key.owner .. '/' .. key.repo):lower()] then
    return nil
  end
  return ('https://%s/%s/%s/pull/%d'):format(key.host, key.owner, key.repo, key.number)
end

--- The items of the inbox that can open, and how many can't. In the
--- repository at `root` (its remotes are `slugs`), a pull request of it
--- that teer did not fetch yet can open too: `fetch` of the item says
--- from where.
local function items_to_open(root, slugs)
  local all = client and client.items or {}
  local items = {}
  for _, item in ipairs(all) do
    local url = item.problem and pr_here(item, slugs)
    if url then
      item = vim.tbl_extend('force', {}, item)
      item.problem, item.fetch = nil, { url = url, repo = root }
      items[#items + 1] = item
    elseif can_open(item) then
      items[#items + 1] = item
    end
  end
  return items, #all - #items
end

--- The `owner/repo` of each remote of the repository at `root`, as a set.
local function remote_slugs(root)
  local slugs = {}
  local ok, job = pcall(vim.system, { 'git', '-C', root, 'config', '--get-regexp', [[^remote\..*\.url$]] }, { text = true })
  local out = ok and job:wait(5000) or {}
  for line in (out.stdout or ''):gmatch('[^\n]+') do
    local slug = Inbox.slug(line:match('^%S+%s+(.+)$') or '')
    if slug then
      slugs[slug] = true
    end
  end
  return slugs
end

--- What comes first in the inbox opened in the repository at `root`: of
--- `items`, the pull requests of that repository that ask for your review.
local function requested_here(items, root, slugs)
  local ids = {}
  for _, item in ipairs(items) do
    if item.kind == 'review_requested' and pr_here(item, slugs) then
      ids[item.id] = true
    end
  end
  return { title = 'Review requested in ' .. vim.fs.basename(root), ids = ids }
end

--- The items that wait for the user and can open, in the order of the inbox.
local function items_that_wait()
  return vim.tbl_filter(function(item)
    return item.turn == 'yours' and Inbox.waits(item) > 0
  end, (items_to_open()))
end

--- `:Teer inbox`: the inbox as a pop-up, with the items that can open.
--- It follows the server; its keys open, send and remove the item under
--- the cursor.
function M.inbox()
  local c = connect()
  if not c then
    return
  end
  -- In a repository, its pull requests that ask for your review come first.
  local name = vim.api.nvim_buf_get_name(0)
  local root = (vim.bo.buftype == '' and name ~= '' and git_root(name)) or git_root(vim.fn.getcwd())
  local slugs = root and remote_slugs(root)
  Inbox.open({
    source = function()
      local items, hidden = items_to_open(root, slugs)
      local first = root and requested_here(items, root, slugs) or nil
      return items, open.item, client ~= nil and client:connected(), hidden, first
    end,
    open = open_from_inbox,
    send = send_item,
    remove = remove_item,
    refresh = connect,
  })
end

--- `:TeerNextItem`: open the next item that waits for you, after the one
--- that is open here, at its most critical unit that waits. It wraps.
function M.next_item()
  if not connect() then
    return
  end
  local items = items_that_wait()
  local at = 0
  for i, item in ipairs(items) do
    if item.id == open.item then
      at = i
    end
  end
  local item = items[at % math.max(#items, 1) + 1]
  if not item or item.id == open.item then
    return say(item and 'no other item waits for you' or 'no item waits for you')
  end
  open_from_inbox(item, false)
end

--- `:Teer`: the item of this repository, read again; outside a
--- repository, or with `inbox`, the inbox.
function M.open(arg)
  if arg == 'inbox' then
    return M.inbox()
  end
  local name = vim.api.nvim_buf_get_name(0)
  local root = (vim.bo.buftype == '' and name ~= '' and git_root(name)) or git_root(vim.fn.getcwd())
  if not root then
    return M.inbox()
  end
  local ok, id = act({ name = 'open', target = { kind = 'repo', path = root } })
  if not ok then
    return
  end
  if not id then
    return say('nothing to review in ' .. root)
  end
  open_item(id)
end

--- `:TeerClose`: stop following the review; the gitsigns base goes back.
--- With `remove`, the item also leaves the inbox.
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

--- Go to the next (`step` 1) or previous (`step` -1) unit that waits, in
--- the order of the review, from unit `from` (default: the one under the
--- cursor). It wraps.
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
    if r.units[index].decision == 'pending' then
      return go(r, index)
    end
  end
  local others = #vim.tbl_filter(function(item)
    return item.id ~= r.item
  end, items_that_wait())
  if others == 0 then
    return say('no unit waits')
  end
  say(('no unit waits here. %d other item%s for you: :TeerNextItem'):format(others, others == 1 and ' waits' or 's wait'))
end

local function decide(name)
  local r, unit = target()
  if not unit then
    return
  end
  if name == 'flag' and unit.decision == 'flagged' then
    name = 'unflag'
  end
  if act({ name = name, item = r.item, unit = unit.id }) and M.opts.advance and name ~= 'unflag' then
    M.jump(1, unit.id)
  end
end

function M.accept()
  decide('accept')
end

--- Flag the unit; a flagged unit waits again.
function M.flag()
  decide('flag')
end

--- Set the note of the unit. Without `text`, ask; an empty answer deletes
--- the note.
function M.note(text)
  local r, unit = target()
  if not unit then
    return
  end
  local function set(answer)
    if answer then
      act({ name = 'note', item = r.item, unit = unit.id, text = answer ~= '' and answer or nil })
    end
  end
  if text and text ~= '' then
    return set(text)
  end
  vim.ui.input({ prompt = 'teer note: ', default = unit.note and unit.note.text or '' }, set)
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

--- The inbox in one line, as `teer status`: the items that wait for you,
--- and how many of those need a close look (`3 · 1 close`). Empty when
--- none waits or no server runs. It never starts the server; it looks
--- for one again every few seconds.
function M.status()
  if not (client and client:connected()) then
    local now = uv.now()
    if now - last_attach > 5000 or last_attach == 0 then
      last_attach = now
      M.attach()
    end
    return ''
  end
  local yours, close = 0, 0
  for _, item in ipairs(client.items) do
    if item.turn == 'yours' then
      yours = yours + 1
      close = close + (item.counts.close > 0 and 1 or 0)
    end
  end
  if yours == 0 then
    return ''
  end
  return close == 0 and tostring(yours) or ('%d · %d close'):format(yours, close)
end

--- Connect when a server runs, without waiting and without starting one.
function M.attach()
  start()
  if not client then
    client = Client.new({ bin = M.opts.bin, on_change = on_change })
  end
  client:attach()
end

local maps = {
  { 't', 'Teer', 'the review of this repository' },
  { 'i', 'Teer inbox', 'the inbox' },
  { 'N', 'TeerNextItem', 'next item that waits for you' },
  { 'n', 'TeerNext', 'next unit that waits' },
  { 'p', 'TeerPrev', 'previous unit that waits' },
  { 'a', 'TeerAccept', 'accept the unit' },
  { 'f', 'TeerFlag', 'flag the unit, or take the flag back' },
  { 'm', 'TeerNote', 'note on the unit' },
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
  vim.schedule(M.attach)
end

return M
