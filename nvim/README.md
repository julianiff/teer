# teer.nvim

Neovim as the review screen of teer. The teer server holds the inbox and
the reviews; this plugin lists the units of a review in the quickfix list,
goes to the next unit that waits, and sends your decisions. The code comes
first: a finding is one line that points at it.

Needs Neovim 0.10 or newer and `teer` on your `PATH`
(`brew install julianiff/tap/teer`). No other plugin is needed.
[gitsigns.nvim] and [diffview.nvim] are used when they are there.

## Install

The plugin is the `nvim` directory of the teer repository.

lazy.nvim, from a checkout of teer. It loads on the first command or key:

```lua
{
  dir = '~/src/teer/nvim',
  name = 'teer.nvim',
  cmd = 'Teer',
  keys = {
    { '<leader>tt', '<cmd>Teer<cr>', desc = 'teer: the review of this repository' },
    { '<leader>tn', '<cmd>TeerNext<cr>', desc = 'teer: next unit that waits' },
    { '<leader>ta', '<cmd>TeerAccept<cr>', desc = 'teer: accept the unit' },
    { '<leader>tf', '<cmd>TeerFlag<cr>', desc = 'teer: flag the unit' },
  },
  opts = {},
}
```

For the status line the plugin must load at the start: use `lazy = false`
in place of `cmd` and `keys`.

Without a plugin manager:

```lua
vim.opt.runtimepath:append('~/src/teer/nvim')
```

`setup()` is only needed to change an option: the commands work without
it. `:checkhealth teer` says whether the plugin finds teer and its server.

## Commands

| Command | What |
| --- | --- |
| `:Teer` | Read the change of this repository again and put its units into the quickfix list, most critical first: `level · symbol — first finding [note]` (a decided unit says its state after the level). Each entry is at the first line the change touched. Outside a repository: the inbox |
| `:Teer inbox` | Open the inbox: a pop-up that lists the items of the server. See "The inbox" |
| `:TeerNextItem` | Open the next item that waits for you, at its most critical unit that waits. The directory of the tab becomes its checkout (`:tcd`) |
| `:TeerNext`, `:TeerPrev` | Go to the next or previous unit that waits |
| `:TeerAccept` | Accept the unit under the cursor |
| `:TeerFlag` | Flag the unit under the cursor; on a flagged unit, take the flag back |
| `:TeerNote [text]` | Set the note of the unit. Without text it asks; an empty answer deletes the note |
| `:TeerUseful`, `:TeerNotUseful` | Mark the finding on the cursor line (else the only one, else one you pick). The same mark again takes it back |
| `:TeerDiff` | This file against the base of the review: diffview.nvim when installed, else a diff split. The same command again closes the split |
| `:TeerPanel` | Open or close the panel of the unit under the cursor |
| `:TeerMore` | All about the unit under the cursor, in a small window at the cursor. It closes when the cursor moves |
| `:TeerPropose` | Ask the agent for a proposed change on the unit under the cursor. The answer takes a while; the editor stays free |
| `:TeerPut` | Put the proposed change under the cursor into the buffer, as one edit. `u` takes it back |
| `:TeerDrop` | Take the preview of the proposed change under the cursor away. The file never had it |
| `:TeerClose` | Stop following the review. `:TeerClose!` also takes the item out of the inbox |

The unit under the cursor is the smallest unit of the file whose lines
hold the cursor line. In the quickfix window it is the unit of the entry;
decide there on a unit whose file was removed.

The quickfix list updates in place when a decision changes, also when
another client (the terminal screen, an agent) made it. `]q`, `[q` and
`:copen` work as always.

## The inbox

`:Teer inbox` opens the inbox as a pop-up in the middle of the screen.
While it is open it follows the server: an item that an agent or another
client changes shows at once. A line that is longer than the pop-up goes
on in the next row. It closes when you open an item, and when
the cursor leaves it.

```
teer inbox · 2 wait for you

Waits for you
  teer  your changes  [feat/flow]  5 min · open here
    1 close · 2 look · 2/5 accepted · teer describes the units now
    the agent: Fixed the retry loop.

With the agent or the author
  api  your changes  [feat/x]  2 h
    none waits · 2/3 accepted · 1 flagged · fix round 2
    sent to claude 1a2b3c4d
```

The inbox shows only the items whose code is there to open: the item has
a review, its directory exists, and its branch is the one checked out in
the worktree. A last line says how many items it left out.

In a repository, the pull requests of that repository that ask for your
review come first, under "Review requested in <repository>". The plugin
knows them by the remotes of the repository. The rest comes under them.

What waits for you comes first, then what is with the agent or the
author, then what has a problem (with the problem in words). Each item
says its repository, title, branch or pull request and age; then the
units that wait by level, the decisions, and what the agent said it did.

| Key | What |
| --- | --- |
| `j`, `k`, `<tab>`, `<s-tab>` | Next or previous item |
| `<cr>`, `o`, `l`, double click | Open the item: the directory of the tab becomes its checkout (`:tcd`), and the cursor goes to its most critical unit that waits |
| `t` | The same in a new tab: the directory of this tab stays |
| `p` | More about the item, or less: the full summary, what teer told the agent by itself, the agent, the path |
| `s` | Send what is flagged, after a question: to the agent, or as a review on the pull request |
| `dd` | Take the item out of the inbox. Its saved review stays |
| `R` | Read the inbox again; start the server when none runs |
| `q`, `<esc>` | Close the inbox |

After the last unit of a review, teer says how many other items wait:
`:TeerNextItem` opens the next one, without the inbox.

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
other findings of the unit, the unit in short, why it has its level,
your note, a proposed change and the agent's answer. Between two units it
says that no unit is there. The cursor never goes into the panel by
itself.

By default teer puts nothing into the code and no sign of its own into the
sign column. For more:

```lua
require('teer').setup({
  signs = true,          -- a sign beside the line of each finding
  virtual_text = true,   -- the text of each finding beside its line
  underline = true,      -- the lines of each finding underlined
  lens = true,           -- accept / flag / note above each unit
  marks = true,          -- level and state beside a unit, without `teer lsp`
})
```

While a review is open, the base of gitsigns is the base of the review, so
the signs show the change of the review. `:TeerClose` puts it back.

## Options

The defaults:

```lua
require('teer').setup({
  bin = 'teer',          -- the teer binary
  lsp = true,            -- start `teer lsp` in repositories the inbox has
  advance = true,        -- after accept or flag, go to the next unit that waits
  open_list = true,      -- open the quickfix window on :Teer
  list_routine = false,  -- true: the quickfix list also has the routine units
  gitsigns = true,       -- set the gitsigns base to the base of the review
  marks = true,          -- level, state and note beside a unit, while `teer lsp` is not attached
  line = true,           -- one line under the cursor line: the finding there, else the unit in short
  panel = false,         -- true: open the panel with the review
  panel_position = 'right', -- or 'left', 'bottom'
  panel_size = 48,       -- columns ('right', 'left') or rows ('bottom')
  signs = false,         -- true: `teer lsp` puts a sign beside the line of each finding
  virtual_text = false,  -- true: `teer lsp` puts the text of each finding beside its line
  underline = false,     -- true: `teer lsp` underlines the lines of each finding
  lens = false,          -- true: accept / flag / note above each unit, as code lenses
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
| `<leader>ti` | `:Teer inbox` |
| `<leader>tN` | `:TeerNextItem` |
| `<leader>tn` | `:TeerNext` |
| `<leader>tp` | `:TeerPrev` |
| `<leader>ta` | `:TeerAccept` |
| `<leader>tf` | `:TeerFlag` |
| `<leader>tm` | `:TeerNote` |
| `<leader>tu` | `:TeerUseful` |
| `<leader>tU` | `:TeerNotUseful` |
| `<leader>td` | `:TeerDiff` |
| `<leader>tv` | `:TeerPanel` |
| `<leader>te` | `:TeerPropose` |
| `<leader>ty` | `:TeerPut` |
| `<leader>tx` | `:TeerDrop` |
| `<leader>tq` | `:TeerClose` |

## Status line

`require('teer').status()` is the inbox in one line, as `teer status`:
`3 · 1 close` says three items wait for you and one of them needs a close
look. It is empty when none waits. It never starts the server.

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
keeps the list. The next teer command starts the server again. When
another client starts it, the plugin finds it within a few seconds and
follows the review again.

While a review is open the server knows where this Neovim listens
(`v:servername`), so another client of teer can send it to a file and
line.

## teer lsp

The plugin needs no language server.

`teer lsp` is a second client of the same server. The plugin starts it
(`vim.lsp.start`, name `teer`, root: the git root) for each file of a
repository that has an item in the inbox. It shows the findings as
diagnostics, the full text on hover, and the decisions as code actions.
A decision made through either one shows in both.

## Test

`cargo test --test it nvim::` runs `tests/run.lua` in headless Neovim
against a server in a temp data dir: once with a server the plugin starts,
loses and finds again, once with a server that has a finding and with
`teer lsp` attached.

[gitsigns.nvim]: https://github.com/lewis6991/gitsigns.nvim
[diffview.nvim]: https://github.com/sindrets/diffview.nvim
