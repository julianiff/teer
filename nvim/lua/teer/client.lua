--- A client of the teer server: JSON lines over its Unix socket.
---
--- It says hello, keeps a copy of the inbox and of the review it follows
--- current from what the server sends, and sends actions. The server is
--- started (`teer server --detach`) when none answers. See docs/server.md.

local uv = vim.uv

local M = {}

--- The version of the messages this plugin speaks (`PROTOCOL_VERSION` in
--- src/proto.rs).
local PROTOCOL = 1
--- How long a server may take to come up, or to leave.
local PATIENCE = 15000
--- How long an action may take: `open` builds a review from git.
local ACT_TIMEOUT = 60000

--- Why no client may connect to `socket` when it is in a folder of the
--- temp dir, as `server::store::Paths::socket_reachable`: the folder must
--- be the user's alone, else whoever made it could answer in the server's
--- place. Nil when it may, or when there is no such folder.
function M.folder_trouble(socket)
  local folder = socket and socket:match('^(.*/teer%-%x+)/sock$')
  local st = folder and uv.fs_lstat(folder)
  if not st then
    return nil
  end
  if st.type ~= 'directory' or st.uid ~= uv.getuid() or st.mode % 64 ~= 0 then
    return ("'%s' is not a private folder of yours: teer does not connect to a socket in it"):format(folder)
  end
  return nil
end

--- What a client of the server of teer binary `bin` must know, from
--- `teer server --print-socket --json`: `socket` (the path it listens
--- on), `build` and `protocol` (what the hello says). nil, and why, when
--- the binary is missing, too old, or speaks another protocol.
function M.endpoint(bin)
  local ok, job = pcall(vim.system, { bin, 'server', '--print-socket', '--json' }, { text = true })
  if not ok then
    return nil, ("can't run '%s': install teer, or set the bin option"):format(bin)
  end
  local out = job:wait(10000)
  local read, about = pcall(vim.json.decode, out.stdout or '')
  if out.code ~= 0 or not read or type(about) ~= 'table' or type(about.socket) ~= 'string' then
    local said = vim.trim(out.stderr or '')
    if out.code ~= 0 and said ~= '' and not said:find('unexpected argument', 1, true) then
      return nil, ("'%s server --print-socket' failed: %s"):format(bin, vim.split(said, '\n')[1])
    end
    return nil, ("'%s' is too old for this plugin: it has no 'server --print-socket --json'. Update teer"):format(bin)
  end
  if about.protocol ~= PROTOCOL then
    return nil,
      ("'%s' speaks protocol %s and this plugin protocol %d: update the older one"):format(
        bin,
        tostring(about.protocol),
        PROTOCOL
      )
  end
  return about
end

local Client = {}
Client.__index = Client

--- `opts.bin`: the teer binary. `opts.kind`: the client name of the hello.
--- `opts.on_change(what, data)`: called for `state`, `item`, `review`,
--- `removed`, `lost` (the item this client follows is not in the inbox of
--- the server it found again) and `closed`, after the copy took the
--- change in.
function M.new(opts)
  return setmetatable({
    bin = opts.bin,
    kind = opts.kind or 'nvim',
    on_change = opts.on_change or function() end,
    --- `M.endpoint` of the binary, asked once.
    about = nil,
    items = {},
    review = nil,
    --- The revision of `review` on this connection.
    revision = nil,
    --- What each new connection asks for again: `{ item, address }`.
    following = nil,
    pipe = nil,
    trying = false,
    --- A server of another build left for our hello, or the binary can't
    --- be asked: `attach` stays away until a command connects.
    gave_up = false,
    next_id = 1,
    --- By id: true while `act` waits for the answer, or who gets it.
    pending = {},
    answers = {},
  }, Client)
end

function Client:connected()
  return self.pipe ~= nil
end

--- Ask the binary where its server listens, once. True, or nil and why.
function Client:resolve()
  if not self.about then
    local about, err = M.endpoint(self.bin)
    if not about then
      return nil, err
    end
    self.about = about
  end
  return true
end

--- The inbox order: the user's turn first, then the newest first.
local function sort_items(items)
  table.sort(items, function(a, b)
    if (a.turn == 'yours') ~= (b.turn == 'yours') then
      return a.turn == 'yours'
    end
    return a.updated_at > b.updated_at
  end)
end

--- True when `review` is older than the one this client has: the same
--- item with a lower `revision`.
function Client:stale(review)
  local had = self.review
  return had ~= nil and self.revision ~= nil and had.item == review.item and (review.revision or 0) < self.revision
end

function Client:keep(review)
  self.review, self.revision = review, review.revision or 0
end

--- The answer to request `id` is there.
function Client:answer(id, answer)
  local who = self.pending[id]
  self.pending[id] = nil
  if type(who) == 'function' then
    who(answer)
  elseif who then
    self.answers[id] = answer
  end
end

--- Take in one message of the server (`State::take`), then tell the owner.
--- A review older than the one held is dropped.
function Client:take(msg)
  if msg.type == 'state' then
    self.items = msg.items or {}
    if not msg.review then
      self.review, self.revision = nil, nil
    elseif not self:stale(msg.review) then
      self:keep(msg.review)
    end
    self.on_change('state', msg)
  elseif msg.type == 'update' then
    local u = msg.update
    if u.change == 'item' then
      local at = #self.items + 1
      for i, item in ipairs(self.items) do
        if item.id == u.item.id then
          at = i
        end
      end
      self.items[at] = u.item
      sort_items(self.items)
      self.on_change('item', u.item)
    elseif u.change == 'review' then
      if not self:stale(u.review) then
        self:keep(u.review)
        self.on_change('review', u.review)
      end
    elseif u.change == 'removed' then
      self.items = vim.tbl_filter(function(item)
        return item.id ~= u.item
      end, self.items)
      if self.review and self.review.item == u.item then
        self.review, self.revision = nil, nil
      end
      self.on_change('removed', u.item)
    end
  elseif msg.type == 'done' then
    self:answer(msg['for'], { ok = true, item = msg.item, message = msg.message, text = msg.text })
  elseif msg.type == 'error' then
    if msg['for'] then
      self:answer(msg['for'], { ok = false, message = msg.message })
    else
      -- A line the server could not read: no request names it, so each
      -- one that waits has failed.
      for _, id in ipairs(vim.tbl_keys(self.pending)) do
        self:answer(id, { ok = false, message = msg.message })
      end
    end
  end
end

--- Write `action`. `on_answer(answer)` gets `{ ok, item, message, text }`;
--- without it, the answer waits in `answers` for `act`. Returns the id.
function Client:send(action, on_answer)
  local id = self.next_id
  self.next_id = id + 1
  self.pending[id] = on_answer or true
  self.pipe:write(vim.json.encode({ type = 'action', id = id, action = action }) .. '\n')
  return id
end

--- On a new connection: follow the item again, and say again where this
--- editor listens. The review held stays until the server's comes.
function Client:follow_again()
  local f = self.following
  if not f then
    return
  end
  self:send({ name = 'subscribe', item = f.item }, function(answer)
    if not answer.ok then
      if self.following == f then
        self.following = nil
        self.review, self.revision = nil, nil
        self.on_change('lost', f.item)
      end
    elseif f.address and self.pipe then
      self:send({ name = 'editor', item = f.item, address = f.address }, function() end)
    end
  end)
end

--- Connect once and say hello. `done` gets `state` (the server answered:
--- this client is connected), `leaves` (it is of another build, or on its
--- way out), `none` (nothing answers on the socket), or `error` and why
--- (the binary can't be asked for the socket).
function Client:try(done)
  local ok, err = self:resolve()
  if not ok then
    return done('error', err)
  end
  local trouble = M.folder_trouble(self.about and self.about.socket)
  if trouble then
    return done('error', trouble)
  end
  local pipe = uv.new_pipe(false)
  local greeted, over, rest = false, false, ''
  self.trying = true
  local function finish(result)
    if not over then
      over = true
      self.trying = false
      done(result)
    end
  end
  local function drop()
    if not pipe:is_closing() then
      pipe:close()
    end
    if self.pipe == pipe then
      self.pipe = nil
      self.pending = {}
      self.on_change('closed')
    end
    finish(greeted and 'state' or 'leaves')
  end
  local on_read = vim.schedule_wrap(function(read_err, chunk)
    if read_err or not chunk then
      return drop()
    end
    rest = rest .. chunk
    while true do
      local nl = rest:find('\n', 1, true)
      if not nl then
        break
      end
      local line = rest:sub(1, nl - 1)
      rest = rest:sub(nl + 1)
      local read, msg = pcall(vim.json.decode, line, { luanil = { object = true, array = true } })
      if read and type(msg) == 'table' then
        if msg.type == 'bye' then
          return drop()
        end
        if not greeted and msg.type == 'state' then
          -- The first state of a connection holds no review: the one
          -- held stays until the item is followed again. Its revision
          -- does not: the numbers of a new server start again.
          greeted = true
          self.pipe, self.gave_up = pipe, false
          self.items, self.revision = msg.items or {}, nil
          if not self.following then
            self.review = nil
          end
          self.on_change('state', msg)
          self:follow_again()
        elseif greeted then
          self:take(msg)
        end
        if msg.type == 'state' then
          finish('state')
        end
      end
    end
  end)
  pipe:connect(self.about.socket, function(connect_err)
    if connect_err then
      pipe:close()
      return vim.schedule(function()
        finish('none')
      end)
    end
    pipe:read_start(on_read)
    pipe:write(vim.json.encode({
      type = 'hello',
      version = self.about.protocol,
      build = self.about.build,
      client = self.kind,
    }) .. '\n')
  end)
end

--- Start the server in the background: a session of its own, no stdio.
--- It outlives this Neovim.
function Client:start_server()
  local handle, err = uv.spawn(self.bin, {
    args = { 'server', '--detach' },
    detached = true,
    stdio = { nil, nil, nil },
  }, function() end)
  if not handle then
    return nil, ("can't start '%s': %s"):format(self.bin, err)
  end
  handle:unref()
  return true
end

--- Connect and wait for the state. With `start`, a server is started when
--- none runs, and again when the one there leaves because its build is
--- not this one. Returns true, or false and why.
function Client:connect(start)
  if self.pipe then
    return true
  end
  local begun, started = uv.hrtime(), false
  repeat
    -- A try of `attach` is on its way: its answer first.
    vim.wait(10000, function()
      return not self.trying
    end, 5)
    if self.pipe then
      return true
    end
    local result, err
    self:try(function(r, e)
      result, err = r, e
    end)
    vim.wait(10000, function()
      return result ~= nil
    end, 5)
    if result == 'state' and self.pipe then
      return true
    elseif result == 'error' then
      return false, err
    elseif result == nil then
      return false, 'the teer server did not answer'
    elseif not start then
      return false, 'no teer server runs'
    elseif result == 'none' then
      if not started then
        local ok, why = self:start_server()
        if not ok then
          return false, why
        end
        started = true
      end
      vim.wait(20)
    else
      -- It leaves: wait until its socket is gone, then start this build's.
      vim.wait(PATIENCE, function()
        return not uv.fs_stat(self.about.socket)
      end, 20)
      started = false
    end
  until (uv.hrtime() - begun) / 1e6 > PATIENCE
  return false, "the teer server did not start: see server.log in teer's data directory"
end

--- Connect only when a server runs, and do not wait for it. After a
--- server left for this client's hello it is not tried again: two
--- clients of two builds would stop each other's server for ever.
function Client:attach()
  if self.pipe or self.trying or self.gave_up then
    return
  end
  if not self:resolve() then
    self.gave_up = true
    return
  end
  if uv.fs_stat(self.about.socket) then
    self:try(function(result)
      if result == 'leaves' then
        self.gave_up = true
      end
    end)
  end
end

--- Send `action` and wait for its answer. The copy of the state has what
--- the action changed when this returns. Returns true and the item id the
--- answer names, or false and the server's message.
function Client:act(action)
  if not self.pipe then
    return false, 'not connected to the teer server'
  end
  local id = self:send(action)
  vim.wait(ACT_TIMEOUT, function()
    return self.answers[id] ~= nil or self.pipe == nil
  end, 5)
  local answer = self.answers[id]
  self.answers[id] = nil
  self.pending[id] = nil
  if not answer then
    return false, self.pipe and 'the teer server did not answer' or 'the teer server left'
  end
  if not answer.ok then
    return false, answer.message
  end
  return true, answer.item
end

--- Follow the review of `item` (`act` of `subscribe`), and tell the
--- server that the editor at `address` (`v:servername`) has it open. A
--- later connection does both again. Returns as `act`.
function Client:follow(item, address)
  local ok, answer = self:act({ name = 'subscribe', item = item })
  if not ok then
    return false, answer
  end
  if address == '' then
    address = nil
  end
  self.following = { item = item, address = address }
  if address then
    self:act({ name = 'editor', item = item, address = address })
  end
  return true, answer
end

--- Stop following: the inbox alone again, and no editor has the item
--- open. Nothing is sent when the server is gone: it forgot both.
function Client:unfollow()
  local f = self.following
  self.following = nil
  self.review, self.revision = nil, nil
  if f and self.pipe then
    if f.address then
      self:act({ name = 'editor', item = f.item })
    end
    self:act({ name = 'subscribe' })
  end
end

function Client:close()
  if self.pipe and not self.pipe:is_closing() then
    self.pipe:close()
  end
  self.pipe = nil
  self.pending = {}
end

return M
