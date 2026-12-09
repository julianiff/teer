# teer.nvim

Neovim as the review screen of teer. `:Teer` lists what there is to review
in this repository: the pull requests that ask for your review, and the
local changes. The change you pick goes into the quickfix list: only the
units that need you, most critical first. `:TeerComment` writes a comment
on a line. `:TeerFinish` ends the review: it approves the pull request (or
not) with your comments on their lines, or it sends your comments to the
agent, or it commits.

Needs Neovim 0.10 or newer and `teer` on your `PATH`
(`brew install julianiff/tap/teer`). No other plugin is needed.
[gitsigns.nvim] and [diffview.nvim] are used when they are there.

## Install

`teer setup` does it: the binary carries the plugin, writes it to
`~/.local/share/teer/nvim`, and asks before it adds it to Neovim.

- lazy.nvim that reads `lua/plugins/`: one new file there, `teer.lua`. It
  is yours after that. It sets no key map.
- No lazy.nvim: a link in Neovim's package folder
  (`~/.local/share/nvim/site/pack/teer/start/teer.nvim`).
- Anything else: setup prints the line to add and changes no file of
  Neovim.

A file that is there is never written over. A newer `teer` writes the
newer plugin by itself, so both are the same build; `:checkhealth teer`
says when a running Neovim still has the older one.

By hand, the plugin is the `nvim` directory of the teer repository.

lazy.nvim, from GitHub. It loads on the first command or key:

```lua
{
  'julianiff/teer',
  cmd = { 'Teer', 'TeerComment', 'TeerFinish' },
  keys = {
    { '<leader>tt', '<cmd>Teer<cr>', desc = 'teer: pick a pull request or a local change' },
    { '<leader>tc', '<cmd>TeerComment<cr>', desc = 'teer: comment on this line' },
    { '<leader>td', '<cmd>TeerDiff<cr>', desc = 'teer: the diff of this file' },
    { '<leader>tf', '<cmd>TeerFinish<cr>', desc = 'teer: finish the review' },
  },
  opts = {},
  -- The plugin is in the `nvim` directory of the repository.
  config = function(plugin, opts)
    vim.opt.rtp:append(plugin.dir .. '/nvim')
    vim.cmd.runtime('plugin/teer.lua')
    require('teer').setup(opts)
  end,
}
```

From a checkout of teer, use `dir = '~/src/teer'` in place of
`'julianiff/teer'`.

Without a plugin manager, from a checkout:

```lua
vim.opt.runtimepath:append('~/src/teer/nvim')
```

Keep the plugin and the binary at the same version: update both together.

`setup()` is only needed to change an option: the commands work without
it. `:checkhealth teer` says whether the plugin finds teer and its server.

## Commands

| Command | What |
| --- | --- |
| `:Teer` | Open the picker of this repository. See "The picker" |
| `:Teer prs`, `:Teer local` | Open the picker on that tab |
| `:Teer all` | List every unit of the open review: the routine ones and the test code too. The same command again hides them |
| `:Teer again` | Read the open change again, now |
| `:TeerNext`, `:TeerPrev` | Go to the next or previous unit of the list. It wraps |
| `:TeerComment [text]` | Write a comment on the cursor line. Without text it asks; an empty answer deletes the comment |
| `:TeerFinish [how]` | End the review. See "Finish" |
| `:TeerDiff` | This file against the base of the review: diffview.nvim when installed, else a diff split. The same command again closes the split |
| `:TeerMore` | All about the unit under the cursor, in a small window at the cursor. It closes when the cursor moves |
| `:TeerPanel` | Open or close the panel of the unit under the cursor |
| `:TeerUseful`, `:TeerNotUseful` | Mark the finding on the cursor line (else the only one, else one you pick). The same mark again takes it back |
| `:TeerPropose` | Ask the agent for a proposed change on the unit under the cursor. The answer takes a while; the editor stays free |
| `:TeerPut` | Put the proposed change under the cursor into the buffer, as one edit. `u` takes it back |
| `:TeerDrop` | Take the preview of the proposed change under the cursor away. The file never had it |
| `:TeerClose` | Stop following the review. The server keeps it and its comments for the next `:Teer`. `:TeerClose!`: the server forgets them |

The unit under the cursor is the smallest unit of the file whose lines
hold the cursor line. In the quickfix window it is the unit of the entry.

## The picker

`:Teer` opens a pop-up in the middle of the screen with two tabs. Both
are read when it opens: nothing waits in the background.

```
 Pull requests (2)   Local changes (1)

 #482  Pay once · ana · 2 h
 #479  Refunds for a part of an order (draft) · ben · 3 d
```

- **Pull requests**: the open pull requests of this repository that ask
  for your review, as `gh` lists them. Without `gh`, the tab says so.
- **Local changes**: each worktree of this repository with uncommitted
  files, or on a branch that its base does not have. A line says the
  folder, the branch, what changed, and the agent that runs there:
  `shop  feat/pay · uncommitted, 3 files · Claude Code runs here · here`.

| Key | What |
| --- | --- |
| `<tab>`, `h`, `l`, `1`, `2` | The other tab |
| `j`, `k` | Next or previous line |
| `<cr>`, `o`, double click | Open the change |
| `R` | Read both lists again |
| `q`, `<esc>` | Close the picker |

A local change opens where it is. A pull request is fetched into a
checkout that teer keeps for itself, which takes a moment; the editor
stays free. The directory of the tab becomes the checkout (`:tcd`), and
`:TeerFinish` or `:TeerClose` puts it back.

## The list

The quickfix list has the units that need you, most critical first:
`level · symbol — first finding`. Each entry is at the first line the
change touched. `]q`, `[q` and `:copen` work as always.

Not in the list: routine units, units with no behavior change, and test
code. teer finds test code from the path (`tests/`, `pay_test.go`,
`pay.spec.ts`) and from a Rust `mod tests`. The last line says what is
hidden:

```
23 units hidden (14 tests, 9 routine): `:Teer all` lists them
```

Your comments are in the list too, under the units. The list updates in
place while the model describes the units, and when the files change.

Beside the code:

- a sign on each line that the change touched, in the units of the list.
  Its colour is the level of the unit. `change_signs = false` shows none.
- the level at the end of the first line of each unit (`marks`).
- one line under the cursor line: the finding that points at the line,
  else the unit in short (`line`).
- your comment under its line, and a sign beside it.

## Comments

`:TeerComment` writes a comment on the cursor line of a file of the
repository. A line has one comment: the command on the same line changes
it. The server keeps the comments until you finish the review, also when
you close Neovim.

The comment has the text of its line with it, so the reader knows the
line when the numbers moved.

## Finish

`:TeerFinish` asks what to do. What it offers:

| The review | Choices |
| --- | --- |
| A pull request | Approve · Request changes · Comment (with one comment or more) |
| A local change | Send the comments to the agent (with one comment or more) · Commit (for uncommitted changes) |

- **A pull request.** teer posts the review on GitHub with your comments
  on their lines. A comment on a line that the diff of the pull request
  does not show goes into the summary. Then the review is closed.
- **Send.** The comments go to the agent session that runs in the
  worktree: Claude Code, Codex or pi. When no session runs, the message is
  in the clipboard. The review stays open, and the list changes when the
  agent changed the files.
- **Commit.** The agent writes a message, and a small window shows it.
  `:w` commits the reviewed files with your own `git`; `q` does not
  commit.

`:TeerFinish approve`, `request`, `comment`, `send` or `commit` does it
without the question, for a key map.

## Proposed changes

A proposed change shows in the code as a preview: the lines it replaces
are marked, and the lines it puts there show below them. The preview is
no text of the file.

- `:TeerPut` puts the hunk in, as one edit. It works on the line of the
  preview and on each line of its unit. `u` takes the edit back, and the
  preview is there again.
- When you save the file with the hunk in it, teer learns that it is in
  and reads the change again.
- `:TeerDrop` takes the preview away until you restart Neovim.
- `:TeerPropose` asks the agent for a proposed change on the unit under
  the cursor.

A preview shows only while the text it replaces is in the buffer exactly
once. `proposals = false` shows none.

## The line and the panel

While a review is open, one line under the cursor line says what teer
knows there: the finding that points at the line, else the unit in short
(what it does now, and what to check). It follows the cursor and uses one
row. `line = false` shows none. `:TeerMore` shows all about the unit in a
small window at the cursor.

`:TeerPanel` opens a window beside the code: the panel. `panel = true`
opens it with the review. It says what teer knows
about the unit under the cursor, and it follows the cursor. A finding that
points at the cursor line comes first, under "On this line"; then the
other findings of the unit, the unit in short, why it has its level, and
a proposed change. Between two units it
says that no unit is there. The cursor never goes into the panel by
itself.

`teer lsp` can show the findings in the code too. By default it shows
none:

```lua
require('teer').setup({
  signs = true,          -- a sign beside the line of each finding
  virtual_text = true,   -- the text of each finding beside its line
  underline = true,      -- the lines of each finding underlined
  lens = true,           -- the level above each unit
})
```

While a review is open, the base of gitsigns is the base of the review, so
the signs show the change of the review. `:TeerClose` puts it back.

## Options

The defaults:

```lua
require('teer').setup({
  bin = 'teer',          -- the teer binary
  lsp = true,            -- start `teer lsp` in repositories with an open review
  open_list = true,      -- open the quickfix window when a review opens
  list_routine = false,  -- true: the list always has every unit, as after :Teer all
  change_signs = true,   -- a sign beside each line the change touched
  gitsigns = true,       -- set the gitsigns base to the base of the review
  marks = true,          -- the level beside a unit, while `teer lsp` is not attached
  line = true,           -- one line under the cursor line: the finding there, else the unit in short
  panel = false,         -- true: open the panel with the review
  panel_position = 'right', -- or 'left', 'bottom'
  panel_size = 48,       -- columns ('right', 'left') or rows ('bottom')
  signs = false,         -- true: `teer lsp` puts a sign beside the line of each finding
  virtual_text = false,  -- true: `teer lsp` puts the text of each finding beside its line
  underline = false,     -- true: `teer lsp` underlines the lines of each finding
  lens = false,          -- true: the level above each unit, as a code lens
  proposals = true,      -- preview a proposed change in the code
  mappings = false,      -- true: the key maps below
  prefix = '<leader>t',  -- the prefix of the key maps
})
```

## Key maps

The plugin sets no key map by itself. Map the commands you use, or let
`setup({ mappings = true })` set these in normal mode:

| Keys | Command |
| --- | --- |
| `<leader>tt` | `:Teer` |
| `<leader>tn` | `:TeerNext` |
| `<leader>tp` | `:TeerPrev` |
| `<leader>tc` | `:TeerComment` |
| `<leader>tf` | `:TeerFinish` |
| `<leader>ta` | `:Teer all` |
| `<leader>tr` | `:Teer again` |
| `<leader>tu` | `:TeerUseful` |
| `<leader>tU` | `:TeerNotUseful` |
| `<leader>td` | `:TeerDiff` |
| `<leader>tv` | `:TeerPanel` |
| `<leader>tk` | `:TeerMore` |
| `<leader>te` | `:TeerPropose` |
| `<leader>ty` | `:TeerPut` |
| `<leader>tx` | `:TeerDrop` |
| `<leader>tq` | `:TeerClose` |

## Status line

`require('teer').status()` is the open review in one line:
`4 units · 2 comments` says four units are in the list and you wrote two
comments. It is empty when no review is open.

```lua
vim.o.statusline = "%f %{v:lua.require'teer'.status()}"
```

## The server

The plugin talks to the teer server itself, over the server's socket, and
starts the server when none runs. It asks the binary where the socket is
and which build it is (`teer server --print-socket --json`), so the
plugin and the binary always agree. A binary that is not there, or one
from before that command, gives one message that says so.

When the server stops while a review is open, the plugin says so and
keeps the list. The next teer command starts the server again, and the
plugin follows the review again.

While a review is open the server knows where this Neovim listens
(`v:servername`), so another client of teer can send it to a file and
line.

## teer lsp

The plugin needs no language server.

`teer lsp` is a second client of the same server. The plugin starts it
(`vim.lsp.start`, name `teer`, root: the git root) for each file of a
repository with an open review. It shows the findings as diagnostics and
the full text on hover.

## Test

`tests/run.lua` is the test for headless Neovim; its head says how to run
it by hand. `cargo test --test it nvim::` runs it, with a server and a
repository of its own.

[gitsigns.nvim]: https://github.com/lewis6991/gitsigns.nvim
[diffview.nvim]: https://github.com/sindrets/diffview.nvim
