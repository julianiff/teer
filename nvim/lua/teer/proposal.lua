--- Proposed changes in the code, as a preview: the lines a hunk replaces
--- are marked, and the lines it puts there show below them. Nothing of it
--- is in the file until the user puts the hunk in.

local M = {}

local ns = vim.api.nvim_create_namespace('teer.proposal')

--- Where `hunk` is in `lines` (the lines of a buffer): its text is found
--- once, as the server and `teer lsp` find it. Returns `{ row, col,
--- end_row, end_col, last }` with rows and columns from 0, the end
--- exclusive, and `last` the last row the old text is on. nil when the
--- text is not there, or more than once: the code changed.
function M.locate(lines, hunk)
  if hunk.old == '' then
    return nil
  end
  local text = table.concat(lines, '\n') .. '\n'
  local from, to = text:find(hunk.old, 1, true)
  if not from or text:find(hunk.old, from + 1, true) then
    return nil
  end
  local function place(offset)
    -- `offset` counts bytes from 0.
    local row = 0
    for i, line in ipairs(lines) do
      if offset <= #line then
        return i - 1, offset
      end
      offset = offset - #line - 1
      row = i
    end
    return row, 0
  end
  local row, col = place(from - 1)
  local end_row, end_col = place(to)
  local last = (end_col == 0 and end_row > row) and end_row - 1 or end_row
  return { row = row, col = col, end_row = end_row, end_col = end_col, last = last }
end

--- The whole lines that stand at `at` once `hunk` is in.
function M.after(lines, hunk, at)
  local before = (lines[at.row + 1] or ''):sub(1, at.col)
  local behind = (lines[at.end_row + 1] or ''):sub(at.end_col + 1)
  local new = vim.split(before .. hunk.new .. behind, '\n', { plain = true })
  -- Old text that ends its line leaves nothing of the next line behind.
  if at.end_col == 0 and at.end_row > at.row and new[#new] == behind then
    new[#new] = nil
  end
  return new
end

--- Show the proposed hunks of `units` that are in `file` in `buf`; the
--- ones `hidden(unit, index)` says are left out. Returns what is shown:
--- `{ unit, index (from 1), hunk, at }`, in the order of the file.
function M.render(buf, units, file, hidden)
  vim.api.nvim_buf_clear_namespace(buf, ns, 0, -1)
  local shown = {}
  if not file then
    return shown
  end
  local lines = vim.api.nvim_buf_get_lines(buf, 0, -1, false)
  for _, unit in ipairs(units) do
    for index, hunk in ipairs(unit.proposal and unit.proposal.hunks or {}) do
      if hunk.state == 'proposed' and hunk.file == file and not hidden(unit, index) then
        local at = M.locate(lines, hunk)
        if at then
          for row = at.row, at.last do
            vim.api.nvim_buf_set_extmark(buf, ns, row, 0, { line_hl_group = 'DiffDelete' })
          end
          local virt = {}
          for _, line in ipairs(M.after(lines, hunk, at)) do
            virt[#virt + 1] = { { line, 'DiffAdd' } }
          end
          if #virt == 0 then
            virt[1] = { { '(these lines go)', 'Comment' } }
          end
          vim.api.nvim_buf_set_extmark(buf, ns, at.last, 0, { virt_lines = virt })
          shown[#shown + 1] = { unit = unit, index = index, hunk = hunk, at = at }
        end
      end
    end
  end
  table.sort(shown, function(a, b)
    return a.at.row < b.at.row
  end)
  return shown
end

--- Take the preview out of `buf`.
function M.clear(buf)
  if vim.api.nvim_buf_is_valid(buf) then
    vim.api.nvim_buf_clear_namespace(buf, ns, 0, -1)
  end
end

--- Of `shown`, the hunk for cursor line `line` (from 1): the one whose
--- old lines hold it, else the first one of unit `unit_id`.
function M.pick(shown, line, unit_id)
  for _, s in ipairs(shown) do
    if s.at.row + 1 <= line and line <= s.at.last + 1 then
      return s
    end
  end
  for _, s in ipairs(shown) do
    if unit_id and s.unit.id == unit_id then
      return s
    end
  end
end

--- Put hunk `s` (of `M.render`) into `buf` as one edit: `u` takes it back.
function M.put(buf, s)
  local at = s.at
  local new = vim.split(s.hunk.new, '\n', { plain = true })
  vim.api.nvim_buf_set_text(buf, at.row, at.col, at.end_row, at.end_col, new)
end

--- How many preview marks `buf` has: for the tests.
function M.marks(buf)
  return vim.api.nvim_buf_get_extmarks(buf, ns, 0, -1, { details = true })
end

return M
