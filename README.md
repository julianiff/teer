# teer

<p align="center">
  <a href="#install">install</a> · <a href="#start">start</a> · <a href="#neovim">neovim</a> · <a href="#the-review">the review</a> · <a href="FEATURES.md">docs</a>
</p>

<p align="center">
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-Apache--2.0-666666?labelColor=333333" alt="Apache 2.0 license" /></a>
  <a href="https://github.com/julianiff/teer/releases/latest">

  

  </a>
</p>

---


**review a code change by its function, not line by line.**

teer divides a git change into units. a unit is a function, a method or a class that changed. an agent explains each unit, and each sentence points to the lines that prove it. neovim is the review screen. `:Teer` shows the pull requests that request your review, and your local changes. you select one. the quickfix list then shows only the units that you must examine, the most critical first. you write comments on lines, and `:TeerFinish` completes the review.

- **only the important units.** each unit gets a level: close look, worth a look, or routine. facts from the code set the level. the agent can increase the level, but it cannot decrease it. the list does not show routine units, units that do not change behavior, or test code. one line gives the number of hidden units, and `:Teer all` shows them.
- **no claim without its lines.** a fast model explains each unit. teer removes a sentence that does not point to its lines.
- **comments on lines.** `:TeerComment` writes a comment on the cursor line. on a pull request, teer posts the comment on that line. on a local change, teer sends the comment to your agent.
- **one end for each review.** `:TeerFinish` asks you what to do. for a pull request, you approve, request changes, or comment. for a local change, you send the comments to claude code, codex or pi, or you commit.
- **no background work.** teer asks `gh` and `git` when you open the picker. it asks the model when you open a change. it sends no notifications.
- **proposed changes.** teer asks the agent for the smallest change that corrects a unit. teer examines each hunk and shows it in the code as a preview. you apply the hunk or you ignore it.
- **you rate the findings.** mark a finding as useful or not useful. `teer useful` prints the totals for each kind of finding: marked, useful, not useful, percent useful.
- **a separate checkout for each pull request.** teer reviews a pull request in its own checkout. the agent only reads. teer does not use the agent instructions of the repository. teer posts nothing before you complete the review.
- **your agent.** use [claude code](https://claude.com/claude-code) or [codex](https://developers.openai.com/codex).
- **one command for the setup.** `teer setup` sets the agent and adds teer to neovim. the binary contains the plugin, so the two always have the same version.

## install

```bash
brew install julianiff/tap/teer
```

or `curl --proto '=https' --tlsv1.2 -LsSf https://github.com/julianiff/teer/releases/latest/download/teer-installer.sh | sh` · `cargo install --locked teer` · [binaries](https://github.com/julianiff/teer/releases)

teer operates on macos and linux. it needs `git`, an agent, and neovim 0.10 or newer for the review screen. with `gh`, teer also shows pull requests. the binary contains the neovim plugin, and `teer setup` adds it. a second installation is not necessary.

## start

```bash
teer setup          # set the agent and its model, and add teer to neovim
```

1. run `teer setup`. it asks for the agent and the fast model, one line at a time. it also shows the status of `git` and `gh`.
2. answer yes when setup asks to add teer to neovim. refer to [neovim](#neovim) for the files that it writes, and for the manual installation.
3. open neovim in the repository and run `:Teer`. the first tab shows the pull requests that request your review. the second tab shows the local changes. `<tab>` changes the tab, and `<cr>` opens a change.
4. examine the units in the quickfix list. the most critical unit is first. `]q` and `[q` move to the next and the previous unit. a sign marks each changed line, and `:TeerDiff` shows the diff.
5. run `:TeerComment` to write a comment on the cursor line.
6. run `:TeerFinish` to complete the review.

## neovim

the `teer` binary contains the plugin. `teer setup` writes the plugin to `~/.local/share/teer/nvim`. then it asks before it adds the plugin to neovim:

- **lazy.nvim that reads `lua/plugins/`**: setup adds one new file, `~/.config/nvim/lua/plugins/teer.lua`. the file points to the plugin folder. after that, the file is yours, and teer does not change it again. to remove teer from neovim, delete the file. the file sets no key maps, but it shows how to add them.
- **no lazy.nvim**: setup adds a link in the package folder of neovim (`~/.local/share/nvim/site/pack/teer/start/teer.nvim`). neovim loads the plugin at startup. your config does not change.
- **all other configurations**: setup writes the plugin and prints the one line that you must add. it changes no file of neovim.

setup does not replace a file that exists. when you install a newer `teer`, the binary writes the newer plugin automatically, the next time neovim starts the plugin. thus the plugin and the binary always have the same version. `:checkhealth teer` tells you when an open neovim session still uses the older plugin.

### manual installation

the plugin is also the [`nvim/`](nvim/) directory of this repository. with [lazy.nvim](https://github.com/folke/lazy.nvim), you can install it directly from github. the plugin loads on the first command or key:

```lua
{
  'julianiff/teer',
  cmd = { 'Teer', 'TeerComment', 'TeerFinish' },
  keys = {
    { '<leader>tt', '<cmd>Teer<cr>', desc = 'teer: pick a pull request or a local change' },
    { '<leader>tn', '<cmd>TeerNext<cr>', desc = 'teer: next unit' },
    { '<leader>tp', '<cmd>TeerPrev<cr>', desc = 'teer: previous unit' },
    { '<leader>td', '<cmd>TeerDiff<cr>', desc = 'teer: the diff of this file' },
    { '<leader>tc', '<cmd>TeerComment<cr>', desc = 'teer: comment on this line' },
    { '<leader>tf', '<cmd>TeerFinish<cr>', desc = 'teer: finish the review' },
  },
  opts = {},
  -- the plugin is in the `nvim` directory of the repository
  config = function(plugin, opts)
    vim.opt.rtp:append(plugin.dir .. '/nvim')
    vim.cmd.runtime('plugin/teer.lua')
    require('teer').setup(opts)
  end,
}
```

`:Lazy update` installs a new version of the plugin. update the binary at the same time (`brew upgrade julianiff/tap/teer`). the plugin and the binary must have the same version.

if you do not use a plugin manager, clone the repository. then add its `nvim` directory in `init.lua`:

```lua
vim.opt.runtimepath:append('~/src/teer/nvim')   -- where you cloned teer
vim.keymap.set('n', '<leader>tt', '<cmd>Teer<cr>')
```

put the options into `opts` (lazy.nvim) or into `require('teer').setup({ … })`. without a plugin manager, the commands operate without `setup()`. call `setup()` only to change an option. these are the most important options, with their defaults:

```lua
require('teer').setup({
  bin = 'teer',             -- the teer binary
  open_list = true,         -- open the quickfix window when a review opens
  list_routine = false,     -- true: the list always shows all units, as :Teer all does
  change_signs = true,      -- a sign beside each line the change touched
  line = true,              -- one line below the cursor line: the finding for that line, or a summary of the unit
  panel = false,            -- true: open the panel of the unit with the review
  proposals = true,         -- preview a proposed change in the code
  mappings = false,         -- true: set the default key maps (<leader>tt, tn, tp, tc, tf, td and others)
  prefix = '<leader>t',     -- the prefix of those key maps
})
```

for the status line, `require('teer').status()` gives a summary of the open review, for example `4 units · 2 comments`:

```lua
vim.o.statusline = "%f %{v:lua.require'teer'.status()}"
```

`:checkhealth teer` tells you if the plugin finds teer, its server and `gh`. teer uses [gitsigns.nvim](https://github.com/lewis6991/gitsigns.nvim) and [diffview.nvim](https://github.com/sindrets/diffview.nvim) if you have them. teer does not need them. [`nvim/README.md`](nvim/README.md) lists each command, option and key map.

## the review

| | pull request | local change |
| --- | --- | --- |
| source | `gh`: the open pull requests that request your review | `git`: each worktree that has uncommitted files, or a branch with commits that its base does not have |
| location of the code | a checkout that teer owns | the worktree |
| `:TeerComment` | an inline comment on that line of the pull request | one line of the message to your agent |
| `:TeerFinish` | approve, request changes, or comment | send the comments to the agent, or commit |

- **the list.** the list shows the units at the levels close look and worth a look. it hides routine units, units with no behavior change, and test code. a rule finds test code, not the model. the rule uses the path (`tests/`, `pay_test.go`, `pay.spec.ts`) and a rust `mod tests`. the last line of the list gives the number of hidden units. `:Teer all` shows them.
- **send to the agent.** teer sends the comments to the agent session that runs in the worktree: claude code, codex or pi. if no session runs, teer puts the message in the clipboard. while the review is open, teer reads the change again after the agent changes the files.
- **commit.** the agent writes a commit message. you can change the message in a small window. `:w` commits the reviewed files with your own `git`, so your hooks and your signature apply. teer stages no other files.
- **a pull request.** if the diff of the pull request does not show the line of a comment, the comment goes into the summary of the review. if the pull request has new commits after you read it, teer posts nothing.

teer has a background server that builds the reviews and asks the model. you do not start it. the plugin starts it if no server runs. `teer kill-server` stops it, and you lose no data.

## without neovim

```bash
teer --json                 # print the review of your changes as json
teer --json --base main     # review this branch against main
teer --json 482             # review pull request 482 of this repository
teer --json --no-agent      # set the levels without an agent
teer prs                    # list the pull requests that request your review
teer changes                # list the local changes of this repository
teer useful                 # print the totals of your useful marks
```

## config

`~/.config/teer/config.toml`:

```toml
[prepare]
when = "quiet"                                 # the model also describes a change that is not open in an editor. default: open

[fix_loop]
quiet_seconds = 5                              # the time without file changes before teer reads the change again
```

## docs

[FEATURES.md](FEATURES.md): [how it works](FEATURES.md#how-it-works) · [commands](FEATURES.md#commands) · [agents](FEATURES.md#agents) · [security](FEATURES.md#security) · [proposed changes](FEATURES.md#proposed-changes) · [comments and finish](FEATURES.md#comments-and-finish) · [the server](FEATURES.md#the-server) · [editors](FEATURES.md#editors) · [config](FEATURES.md#config) · [safety](FEATURES.md#safety) · [limits](FEATURES.md#limits)

## development

```bash
git clone https://github.com/julianiff/teer
cd teer
cargo build --release

cargo test                   # unit and fixture-repo tests
cargo nextest run            # the same tests, each in its own process, with times
cargo clippy --all-targets
```

[docs/server.md](docs/server.md) is the contract of the server: the protocol, the files, the config.

the integration tests are one binary. each file in `tests/it/` is a module of `tests/it/main.rs`. to run a part of the tests, give a module path, for example `cargo test --test it pr::`.

by default, cargo ignores the tests that need a real agent. each of these tests tells you how to run it. the `claude` and `codex` command lines are in [`src/agent/commands.rs`](src/agent/commands.rs). the prompts are in [`src/review/prompts.rs`](src/review/prompts.rs).

## license

[Apache 2.0](LICENSE)
