-- The commands of teer.nvim. The plugin itself loads on the first one.

if vim.g.loaded_teer then
  return
end
vim.g.loaded_teer = true

local function command(name, run, opts)
  vim.api.nvim_create_user_command(name, function(args)
    run(require('teer'), args)
  end, opts or {})
end

command('Teer', function(teer, args)
  teer.open(args.args)
end, {
  nargs = '?',
  complete = function()
    return { 'prs', 'local', 'all', 'again' }
  end,
  desc = 'teer: pick a pull request or a local change of this repository to review',
})
command('TeerNext', function(teer)
  teer.jump(1)
end, { desc = 'teer: next unit of the list' })
command('TeerPrev', function(teer)
  teer.jump(-1)
end, { desc = 'teer: previous unit of the list' })
command('TeerComment', function(teer, args)
  teer.comment(args.args)
end, { nargs = '*', desc = 'teer: comment on the cursor line' })
command('TeerFinish', function(teer, args)
  teer.finish(args.args)
end, {
  nargs = '?',
  complete = function()
    return { 'approve', 'request', 'comment', 'send', 'commit' }
  end,
  desc = 'teer: finish the review: approve the pull request, send the comments to the agent, or commit',
})
command('TeerUseful', function(teer)
  teer.useful(true)
end, { desc = 'teer: the finding is useful' })
command('TeerNotUseful', function(teer)
  teer.useful(false)
end, { desc = 'teer: the finding is not useful' })
command('TeerDiff', function(teer)
  teer.diff()
end, { desc = 'teer: this file against the base of the review' })
command('TeerPanel', function(teer)
  teer.panel()
end, { desc = 'teer: open or close the panel of the unit under the cursor' })
command('TeerMore', function(teer)
  teer.more()
end, { desc = 'teer: all about the unit under the cursor, at the cursor' })
command('TeerPropose', function(teer)
  teer.propose()
end, { desc = 'teer: ask the agent for a proposed change on the unit under the cursor' })
command('TeerPut', function(teer)
  teer.put()
end, { desc = 'teer: put the proposed change under the cursor into the file' })
command('TeerDrop', function(teer)
  teer.drop()
end, { desc = 'teer: take the preview of the proposed change away' })
command('TeerClose', function(teer, args)
  teer.close(args.bang)
end, { bang = true, desc = 'teer: close the review; with ! the server forgets it and its comments' })
