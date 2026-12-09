# teer.nvim

This plugin makes Neovim the review screen of teer. `:Teer` shows the
changes that you can review in this repository: the pull requests that
request your review, and the local changes. The change that you select
goes into the quickfix list. The list shows only the units that you must
examine, the most critical first. `:TeerComment` writes a comment on a
line. `:TeerFinish` completes the review: it posts your review of the pull
request with your comments on their lines, or it sends your comments to
the agent, or it commits.

The plugin needs Neovim 0.10 or newer and `teer` on your `PATH`
(`brew install julianiff/tap/teer`). It needs no other plugin. It uses
[gitsigns.nvim] and [diffview.nvim] if you have them.

## Install

Run `teer setup`. The binary contains the plugin. Setup writes the plugin
to `~/.local/share/teer/nvim`, and it asks before it adds the plugin to
Neovim.

- lazy.nvim that reads `lua/plugins/`: setup adds one new file there,
  `teer.lua`. After that, the file is yours. It sets no key maps.
- No lazy.nvim: setup adds a link in the package folder of Neovim
  (`~/.local/share/nvim/site/pack/teer/start/teer.nvim`).
- All other configurations: setup prints the line that you must add. It
  changes no file of Neovim.

Setup does not replace a file that exists. When you install a newer
`teer`, the binary writes the newer plugin automatically. Thus the plugin
and the binary always have the same build. `:checkhealth teer` tells you
when an open Neovim session still uses the older plugin.

### Manual installation

The plugin is also the `nvim` directory of the teer repository.

With lazy.nvim, from GitHub. The plugin loads on the first command or key:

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

To use a checkout of teer, write `dir = '~/src/teer'` in place of
`'julianiff/teer'`.

Without a plugin manager, from a checkout:

```lua
vim.opt.runtimepath:append('~/src/teer/nvim')
```

With a manual installation, you must keep the plugin and the binary at
the same version. Update the two at the same time.

Call `setup()` only to change an option. The commands operate without
it. `:checkhealth teer` tells you if the plugin finds teer and its server.

## Commands

| Command | Function |
| --- | --- |
| `:Teer` | Open the picker of this repository. Refer to "The picker" |
| `:Teer prs`, `:Teer local` | Open the picker on that tab |
| `:Teer all` | Show all units of the open review, with the routine units and the test code. The same command again hides them |
| `:Teer again` | Read the open change again immediately |
| `:TeerNext`, `:TeerPrev` | Go to the next or the previous unit of the list. After the last unit, the first unit follows |
| `:TeerComment [text]` | Write a comment on the cursor line. Without text, the command asks for it. An empty answer deletes the comment |
| `:TeerFinish [how]` | Complete the review. Refer to "Finish" |
| `:TeerDiff` | Compare this file with the base of the review. It uses diffview.nvim if you have it. If not, it opens a diff split. The same command again closes the split |
| `:TeerMore` | Show all data about the unit below the cursor, in a small window at the cursor. The window closes when the cursor moves |
| `:TeerPanel` | Open or close the panel for the unit below the cursor |
| `:TeerUseful`, `:TeerNotUseful` | Mark the finding on the cursor line. If the line has no finding, the command uses the only finding of the unit, or asks you to select one. The same mark again removes it |
| `:TeerPropose` | Ask the agent for a proposed change on the unit below the cursor. The answer takes some time, and you can continue to work |
| `:TeerPut` | Write the proposed change below the cursor into the buffer, as one edit. `u` reverses it |
| `:TeerDrop` | Hide the preview of the proposed change below the cursor. The file does not change |
| `:TeerClose` | Stop the review in this Neovim. The server keeps the review and its comments for the next `:Teer`. With `:TeerClose!`, the server deletes them |

The unit below the cursor is the smallest unit of the file that contains
the cursor line. In the quickfix window, it is the unit of the entry.

## The picker

`:Teer` opens a pop-up window in the middle of the screen, with two tabs.
teer reads the two lists when the picker opens. It does no work in the
background.

```
 Pull requests (2)   Local changes (1)

 #482  Pay once · ana · 2 h
 #479  Refunds for a part of an order (draft) · ben · 3 d
```

- **Pull requests**: the open pull requests of this repository that
  request your review, as `gh` lists them. If `gh` is not installed, the
  tab tells you.
- **Local changes**: each worktree of this repository that has
  uncommitted files, or a branch with commits that its base does not
  have. A line shows the folder, the branch, the changes, and the agent
  that runs there:
  `shop  feat/pay · uncommitted, 3 files · Claude Code runs here · here`.

| Key | Function |
| --- | --- |
| `<tab>`, `h`, `l`, `1`, `2` | Change the tab |
| `j`, `k` | Go to the next or the previous line |
| `<cr>`, `o`, double click | Open the change |
| `R` | Read the two lists again |
| `q`, `<esc>` | Close the picker |

A local change opens in its worktree. For a pull request, teer fetches the
code into a checkout that teer owns. This takes some seconds, and you can
continue to work. The directory of the tab becomes the checkout (`:tcd`).
`:TeerFinish` or `:TeerClose` sets the initial directory again.

## The list

The quickfix list shows the units that you must examine, the most critical
first: `level · symbol — first finding`. Each entry is at the first line
that the change touched. `]q`, `[q` and `:copen` operate as usual.

The list does not show routine units, units with no behavior change, or
test code. teer finds test code from the path (`tests/`, `pay_test.go`,
`pay.spec.ts`) and from a Rust `mod tests`. The last line gives the hidden
units:

```
23 units hidden (14 tests, 9 routine): `:Teer all` lists them
```

The list also shows your comments, below the units. The list updates
while the model describes the units, and when the files change.

Next to the code, the plugin shows:

- A sign on each line that the change touched, in the units of the list.
  The color of the sign is the level of the unit. `change_signs = false`
  disables the signs.
- The level at the end of the first line of each unit (`marks`).
- One line below the cursor line: the finding that points to the line. If
  there is none, it shows a summary of the unit (`line`).
- Your comment below its line, with a sign.

## Comments

`:TeerComment` writes a comment on the cursor line of a file of the
repository. A line has one comment. The command on the same line changes
the comment. The server keeps the comments until you complete the review,
also after you close Neovim.

The comment includes the text of its line. Thus the reader can find the
line after the line numbers change.

## Finish

`:TeerFinish` asks you what to do. It gives these selections:

| Review | Selections |
| --- | --- |
| A pull request | Approve · Request changes · Comment (needs one comment or more) |
| A local change | Send the comments to the agent (needs one comment or more) · Commit (for uncommitted changes) |

- **A pull request.** teer posts the review on GitHub with your comments
  on their lines. If the diff of the pull request does not show the line
  of a comment, the comment goes into the summary. Then teer closes the
  review.
- **Send.** teer sends the comments to the agent session that runs in the
  worktree: Claude Code, Codex or pi. If no session runs, teer puts the
  message in the clipboard. The review stays open, and the list updates
  after the agent changes the files.
- **Commit.** The agent writes a message, and a small window shows it.
  `:w` commits the reviewed files with your own `git`. `q` cancels the
  commit.

`:TeerFinish approve`, `request`, `comment`, `send` or `commit` does the
action without the question. Use this for a key map.

## Proposed changes

A proposed change shows in the code as a preview. The plugin marks the
lines that the change replaces, and it shows the new lines below them.
The preview is not text of the file.

- `:TeerPut` writes the hunk into the buffer, as one edit. It operates on
  the line of the preview and on each line of its unit. `u` reverses the
  edit, and the preview shows again.
- When you save the file with the hunk in it, teer records the hunk as
  applied and reads the change again.
- `:TeerDrop` hides the preview until you start Neovim again.
- `:TeerPropose` asks the agent for a proposed change on the unit below
  the cursor.

A preview shows only while the buffer contains the old text exactly one
time. `proposals = false` disables the previews.

## The line and the panel

While a review is open, one line below the cursor line shows the data that
teer has for that line. It shows the finding that points to the line. If
there is none, it shows a summary of the unit: its function now, and the
items to examine. The line follows the cursor and uses one row.
`line = false` disables it. `:TeerMore` shows all data about the unit in a
small window at the cursor.

`:TeerPanel` opens the panel, a window next to the code. `panel = true`
opens it together with the review. The panel shows the data that teer has
for the unit below the cursor, and it follows the cursor. A finding that
points to the cursor line comes first, below "On this line". Then the
panel shows the other findings of the unit, a summary of the unit, the
reasons for its level, and a proposed change. Between two units, the panel
tells you that no unit is there. The cursor does not go into the panel
automatically.

`teer lsp` can also show the findings in the code. By default, it shows
none:

```lua
require('teer').setup({
  signs = true,          -- a sign next to the line of each finding
  virtual_text = true,   -- the text of each finding next to its line
  underline = true,      -- an underline on the lines of each finding
  lens = true,           -- the level above each unit
})
```

While a review is open, the plugin sets the base of gitsigns to the base
of the review. Thus the signs of gitsigns show the change of the review.
`:TeerClose` sets the initial base again.

## Options

The defaults:

```lua
require('teer').setup({
  bin = 'teer',          -- the teer binary
  lsp = true,            -- start `teer lsp` in repositories with an open review
  open_list = true,      -- open the quickfix window when a review opens
  list_routine = false,  -- true: the list always shows all units, as :Teer all does
  change_signs = true,   -- a sign next to each line that the change touched
  gitsigns = true,       -- set the gitsigns base to the base of the review
  marks = true,          -- the level next to a unit, while `teer lsp` is not attached
  line = true,           -- one line below the cursor line: the finding for that line, or a summary of the unit
  panel = false,         -- true: open the panel together with the review
  panel_position = 'right', -- or 'left', 'bottom'
  panel_size = 48,       -- columns ('right', 'left') or rows ('bottom')
  signs = false,         -- true: `teer lsp` puts a sign next to the line of each finding
  virtual_text = false,  -- true: `teer lsp` puts the text of each finding next to its line
  underline = false,     -- true: `teer lsp` underlines the lines of each finding
  lens = false,          -- true: the level above each unit, as a code lens
  proposals = true,      -- show a proposed change in the code as a preview
  mappings = false,      -- true: set the key maps below
  prefix = '<leader>t',  -- the prefix of the key maps
})
```

## Key maps

By default, the plugin sets no key maps. Map the commands that you use, or
call `setup({ mappings = true })` to set these key maps in normal mode:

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

`require('teer').status()` gives the open review in one line.
`4 units · 2 comments` tells you that the list has four units and that you
wrote two comments. The text is empty when no review is open.

```lua
vim.o.statusline = "%f %{v:lua.require'teer'.status()}"
```

## The server

The plugin connects to the teer server through the socket of the server.
It starts the server if no server runs. The plugin asks the binary for the
location of the socket and for the build
(`teer server --print-socket --json`). Thus the plugin and the binary
always agree. If the binary is not installed, or if it is too old for
that command, the plugin shows one message that tells you.

If the server stops while a review is open, the plugin tells you and
keeps the list. The next teer command starts the server again, and the
plugin connects to the review again.

## teer lsp

The plugin does not need a language server.

`teer lsp` is a second client of the same server. The plugin starts it
(`vim.lsp.start`, name `teer`, root: the git root) for each file of a
repository that has an open review. It shows the findings as diagnostics
and the full text on hover.

## Test

`tests/run.lua` is the test for headless Neovim. The top of the file tells
you how to run it manually. `cargo test --test it nvim::` runs it, with
its own server and its own repository.

[gitsigns.nvim]: https://github.com/lewis6991/gitsigns.nvim
[diffview.nvim]: https://github.com/sindrets/diffview.nvim
