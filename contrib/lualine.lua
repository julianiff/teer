-- teer in lualine: `3 · 1 close` when items wait for you, nothing when
-- none waits.
--
-- Copy this file to ~/.config/nvim/lua/teer_status.lua, then:
--   require('lualine').setup({ sections = { lualine_x = { require('teer_status') } } })
--
-- With the teer plugin, the line comes from the plugin. Without it, this
-- runs `teer status` every 5 seconds in the background and shows the last
-- answer, so a redraw never waits for a process.

local line = ''
local timer

local function refresh()
  if vim.fn.executable('teer') == 0 then
    return
  end
  vim.system({ 'teer', 'status' }, { text = true }, function(out)
    line = out.code == 0 and vim.trim(out.stdout or '') or ''
  end)
end

local function from_command()
  if not timer then
    timer = vim.uv.new_timer()
    timer:start(0, 5000, vim.schedule_wrap(refresh))
  end
  return line
end

return function()
  local ok, teer = pcall(require, 'teer')
  if ok and type(teer.status) == 'function' then
    return teer.status() or ''
  end
  return from_command()
end
