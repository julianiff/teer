--- `:checkhealth teer`: what the plugin needs, and what it found.

local M = {}

function M.check()
  local health = vim.health
  local teer = require('teer')
  local Client = require('teer.client')
  local bin = teer.opts.bin

  health.start('teer.nvim')
  if vim.fn.has('nvim-0.10') == 1 then
    health.ok('Neovim ' .. tostring(vim.version()))
  else
    health.error('Neovim 0.10 or newer is needed')
  end
  if vim.fn.executable('git') == 1 then
    health.ok('git is on PATH')
  else
    health.error('git is not on PATH', { ':TeerDiff and the reviews need git' })
  end

  if vim.fn.executable('gh') == 1 then
    health.ok('gh is on PATH: :Teer lists the pull requests that ask for your review')
  else
    health.info('gh is not on PATH: :Teer lists no pull request')
  end

  -- `teer setup` writes the plugin with the build that wrote it beside it.
  -- Read before the binary is asked: the binary writes a newer plugin then,
  -- and this Neovim still runs the one it loaded.
  local root = vim.fs.dirname(vim.fs.dirname(vim.fs.dirname(debug.getinfo(1, 'S').source:sub(2))))
  local version = io.open(root .. '/VERSION')
  local build = version and vim.trim(version:read('*a'))
  if version then
    version:close()
  end

  local about, err = Client.endpoint(bin)
  if not about then
    health.error(err, {
      'Install teer: brew install julianiff/tap/teer',
      "Or set the binary: require('teer').setup({ bin = '/path/to/teer' })",
    })
    return
  end
  health.ok(("'%s' is build %s, protocol %d"):format(bin, about.build, about.protocol))
  if not build then
    health.info('The plugin is from a checkout (' .. root .. '): keep it at the build of the binary yourself')
  else
    if build == about.build then
      health.ok('The plugin is build ' .. build .. ', as the binary')
    else
      health.warn(('The plugin is build %s, the binary is build %s'):format(build, about.build), {
        'Start Neovim again: teer wrote the new plugin when this Neovim asked for the server',
        'Or run: teer setup',
      })
    end
  end
  health.info('The server socket: ' .. about.socket)
  if vim.uv.fs_stat(about.socket) then
    health.ok('A teer server runs')
  else
    health.info('No teer server runs: the first teer command starts it')
  end

  health.start('teer.nvim: optional')
  for _, plugin in ipairs({
    { 'gitsigns', 'the signs show the change of the review' },
    { 'diffview', ':TeerDiff opens diffview' },
  }) do
    if pcall(require, plugin[1]) then
      health.ok(('%s.nvim: %s'):format(plugin[1], plugin[2]))
    else
      health.info(('%s.nvim is not installed (%s)'):format(plugin[1], plugin[2]))
    end
  end
  if teer.opts.lsp then
    health.info("teer lsp starts in the files of a repository with an open review (option 'lsp')")
  else
    health.info("teer lsp is switched off (option 'lsp')")
  end
end

return M
