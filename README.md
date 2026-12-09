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


**review a code change by what it does, not line by line.**

teer splits a git change into units: the functions, methods and classes that changed. an agent explains each unit, and each sentence points to the lines that prove it. neovim is the review screen: `:Teer` lists the pull requests that ask for your review and your local changes. you pick one, and only the units that need you are in the quickfix list, most critical first. you write comments on lines, and `:TeerFinish` ends the review.

- **only what needs you.** each unit gets a level: close look, worth a look, or routine. facts from the code set the level. the agent can raise the level, but it cannot lower it. routine units, units that do not change behavior, and test code are not in the list. one line says how many are hidden, and `:Teer all` shows them.
- **no claim without its lines.** a fast model explains each unit in its code. a sentence that does not point to its lines is removed.
- **comments on lines.** `:TeerComment` writes a comment on the cursor line. on a pull request it is posted on that line. on a local change it goes to your agent.
- **one end for each review.** `:TeerFinish` asks what to do. a pull request: approve, request changes, or comment. a local change: send the comments to claude code, codex or pi, or commit.
- **nothing in the background.** teer asks `gh` and `git` when you open the picker, and the model when you open a change. it sends no notifications.
- **proposed changes.** teer asks the agent for the smallest change that fixes a unit, checks each hunk, and shows it in the code as a preview. you put it in or leave it.
- **you say which findings help.** mark a finding as useful or not useful. `teer useful` prints the numbers by kind of finding: marked, useful, not useful, percent useful.
- **pull requests in their own checkout.** teer reviews a pull request in a checkout that it keeps for itself. the agent only reads. the agent instructions of the repository are not used. nothing is posted before you finish.
- **any agent.** use [claude code](https://claude.com/claude-code) or [codex](https://developers.openai.com/codex).
- **one command to set up.** `teer setup` picks the agent and adds teer to neovim. the binary carries the plugin, so both are always the same version.

## install

```bash
brew install julianiff/tap/teer
```

or `curl --proto '=https' --tlsv1.2 -LsSf https://github.com/julianiff/teer/releases/latest/download/teer-installer.sh | sh` · `cargo install --locked teer` · [binaries](https://github.com/julianiff/teer/releases)

teer runs on macos and linux. it needs `git`, an agent, and neovim 0.10 or newer for the review screen. `gh` adds pull requests. the neovim plugin comes with the binary: `teer setup` adds it, so there is no second install.

## start

```bash
teer setup          # pick the agent and its model, and add teer to neovim
```

1. run `teer setup`. it asks line by line: the agent and the fast model. it says what it finds of `git` and `gh`.
2. say yes when setup asks to add teer to neovim. see [neovim](#neovim) for what it writes, and for the way by hand.
3. in neovim, in the repository, run `:Teer`. the first tab has the pull requests that ask for your review. the second tab has the local changes. `<tab>` goes to the other tab, `<cr>` opens a change.
4. the units that need you are in the quickfix list, most critical first. `]q` and `[q` go through them. a sign marks each changed line, and `:TeerDiff` shows the diff.
5. `:TeerComment` writes a comment on the cursor line.
6. `:TeerFinish` ends the review.

## neovim

the `teer` binary carries the plugin. `teer setup` writes it to `~/.local/share/teer/nvim` and asks before it adds it to neovim:

- **lazy.nvim that reads `lua/plugins/`**: setup adds one new file, `~/.config/nvim/lua/plugins/teer.lua`. it names the folder above. the file is yours after that: teer does not change it again, and you remove teer when you delete it. it sets no key map; the file says how to add them.
- **no lazy.nvim**: setup adds a link in neovim's own package folder (`~/.local/share/nvim/site/pack/teer/start/teer.nvim`). neovim loads it at start, with no change to your config.
- **anything else**: setup writes the plugin, prints the one line to add, and changes no file of neovim.

setup never writes over a file that is there. a newer `teer` writes the newer plugin by itself the next time neovim asks for it, so the plugin and the binary are always the same version. `:checkhealth teer` says when a running neovim still has the older one.

### by hand

the plugin is also the [`nvim/`](nvim/) directory of this repository. with [lazy.nvim](https://github.com/folke/lazy.nvim), straight from github. the plugin loads on the first command or key:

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

`:Lazy update` gets a new version of the plugin. update the binary with it (`brew upgrade julianiff/tap/teer`), so the plugin and the binary stay at the same version.

without a plugin manager, clone the repository and add its `nvim` directory in `init.lua`:

```lua
vim.opt.runtimepath:append('~/src/teer/nvim')   -- where you cloned teer
vim.keymap.set('n', '<leader>tt', '<cmd>Teer<cr>')
```

put the options into `opts` (lazy.nvim) or into `require('teer').setup({ … })`. without a manager the commands work without `setup()`: call it only to change an option. the options you are most likely to change, with their defaults:

```lua
require('teer').setup({
  bin = 'teer',             -- the teer binary
  open_list = true,         -- open the quickfix window when a review opens
  list_routine = false,     -- true: the list always has every unit, as after :Teer all
  change_signs = true,      -- a sign beside each line the change touched
  line = true,              -- one line under the cursor line: the finding there, else the unit in short
  panel = false,            -- true: open the panel of the unit with the review
  proposals = true,         -- preview a proposed change in the code
  mappings = false,         -- true: set the key maps <leader>tt, tn, tp, tc, tf, td and more
  prefix = '<leader>t',     -- the prefix of those key maps
})
```

for the status line, `require('teer').status()` gives the open review in short, for example `4 units · 2 comments`:

```lua
vim.o.statusline = "%f %{v:lua.require'teer'.status()}"
```

`:checkhealth teer` says whether the plugin finds teer, its server and `gh`. [gitsigns.nvim](https://github.com/lewis6991/gitsigns.nvim) and [diffview.nvim](https://github.com/sindrets/diffview.nvim) are used when they are installed; none is needed. [`nvim/README.md`](nvim/README.md) has each command, option and key map.

## the review

| | pull request | local change |
| --- | --- | --- |
| where it comes from | `gh`: the open pull requests that ask for your review | `git`: each worktree with uncommitted files, or on a branch its base does not have |
| where the code is | a checkout that teer keeps for itself | the worktree |
| `:TeerComment` | an inline comment on that line of the pull request | a line of the message to your agent |
| `:TeerFinish` | approve, request changes, or comment | send the comments to the agent, or commit |

- **the list.** units at the levels close look and worth a look. routine units, units with no behavior change and test code are hidden. test code is found by rule, from the path (`tests/`, `pay_test.go`, `pay.spec.ts`) and from a rust `mod tests`: the model does not decide it. the last line of the list says how many units are hidden. `:Teer all` shows them.
- **send to the agent.** the comments go to the agent session that runs in the worktree: claude code, codex or pi. when no session runs, the message is in the clipboard. while the review is open, teer reads the change again when the agent changed the files.
- **commit.** the agent writes a commit message. you change it in a small window, and `:w` commits the reviewed files with your own `git`: your hooks and your signing apply. nothing else is staged.
- **a pull request.** a comment on a line that the diff of the pull request does not show goes into the summary of the review. teer posts nothing when the pull request has new commits since you read it.

teer has a server in the background that builds the reviews and asks the model. you do not start it: the plugin starts it when none runs. `teer kill-server` stops it, and nothing is lost.

## without the screen

```bash
teer --json                 # the review of your changes as json
teer --json --base main     # this branch since main
teer --json 482             # pull request 482 of this repo
teer --json --no-agent      # sort the change without an agent
teer prs                    # the pull requests that ask for your review here
teer changes                # the local changes of this repository
teer useful                 # which kinds of finding you marked useful
```

## config

`~/.config/teer/config.toml`:

```toml
[prepare]
when = "quiet"                                 # the model also describes a change that no editor has open. default: open

[fix_loop]
quiet_seconds = 5                              # how long the files must be quiet before teer reads the change again
```

## docs

[FEATURES.md](FEATURES.md): [how it works](FEATURES.md#how-it-works) · [commands](FEATURES.md#commands) · [agents](FEATURES.md#agents) · [security](FEATURES.md#security) · [proposed changes](FEATURES.md#proposed-changes) · [comments and finish](FEATURES.md#comments-and-finish) · [the server](FEATURES.md#the-server) · [editors](FEATURES.md#editors) · [config](FEATURES.md#config) · [safety](FEATURES.md#safety) · [limits](FEATURES.md#limits)

## development

```bash
git clone https://github.com/julianiff/teer
cd teer
cargo build --release

cargo test                   # unit and fixture-repo tests
cargo nextest run            # the same, each test in its own process, with timings
cargo clippy --all-targets
```

[docs/server.md](docs/server.md) is the contract of the server: the protocol, the files, the config.

the integration tests are one binary. each file in `tests/it/` is a module of `tests/it/main.rs`. run a part of them by module path, for example `cargo test --test it pr::`.

tests that need a real agent are ignored by default. each one says how to run it. the `claude` and `codex` command lines are in [`src/agent/commands.rs`](src/agent/commands.rs). the prompts are in [`src/review/prompts.rs`](src/review/prompts.rs).

## license

[Apache 2.0](LICENSE)
