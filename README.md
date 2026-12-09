# teer

<p align="center">
  <a href="#install">install</a> · <a href="#start">start</a> · <a href="#the-inbox">the inbox</a> · <a href="FEATURES.md">docs</a>
</p>

<p align="center">
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-Apache--2.0-666666?labelColor=333333" alt="Apache 2.0 license" /></a>
  <a href="https://github.com/julianiff/teer/releases/latest">

    

https://github.com/user-attachments/assets/e1bdbb5d-a7ab-415f-9aba-e80b056169f1


  </a>
</p>

---


**review a code change by what it does, not line by line.**

teer splits a git change into units: the functions, methods and classes that changed. it shows the changed files as a tree, with a mark in front of each file that has important changes, and the changes of the file beside it. an agent explains each unit, and each sentence points to the lines that prove it. teer finds, teer proposes, you answer: where a sentence says something is wrong, the change that fixes it shows under the code, and one key answers it. `p` puts it in, `f` flags it for your agent, `a` says it is fine as it is. then `␣M` sends what you flagged to your agent, and `:w` commits the change or posts your review on the pull request.

- **risky files stand out.** each unit gets a level, shown as a vertical bar `┃`: red for close look, yellow for worth a look, grey for routine. a file shows the level of its most critical unit, in colour. facts from the code set the level. the agent can raise the level, but it cannot lower it. a unit that does not change behavior is accepted for you.
- **no claim without its lines.** a fast model explains each unit in its code. a sentence that does not point to its lines is removed.
- **one finding, one proposed change.** when the cursor gets to a file, teer asks the agent for the smallest change that fixes what it found there. teer checks each hunk, and shows it under the code. `p` puts it in, `f` flags it, `a` leaves the code as it is. `␣e` asks for a change yourself.
- **one screen, answers before you ask.** `l` moves the focus into the code beside the tree: it shows why each unit got its level and all of what changed. `K` opens a tile with the agent beside the code, which offers what to do about the unit first. `h` goes back. the bottom bar names the keys that matter where you are.
- **an inbox that is always on.** a server in the background has each change ready before you look: when your agent stops, and when a review waits on github. see [the inbox](#the-inbox).
- **a fix loop.** `f` flags a unit, `i` writes a note, and `␣M` sends what is flagged to claude code or codex. when the agent is done, teer reviews the change again, with only the changed units in the queue.
- **you say which findings help.** `+` marks the finding in the code as useful, `-` as not useful. the same key again takes the mark off. `teer useful` prints the numbers by kind of finding: marked, useful, not useful, percent useful.
- **pull requests in their own checkout.** `teer <url>` reviews a pull request in a checkout that teer keeps for itself. the agent only reads. the agent instructions of the repository are not used. nothing is posted before you confirm.
- **one review.** there are no modes. each key works in each review.
- **neovim keys.** a key does the same on each screen. counts, `V` and undo work. you can rebind each key.
- **any agent, or none.** use [claude code](https://claude.com/claude-code) or [codex](https://developers.openai.com/codex). `--no-agent` sorts the change without an agent.

## install

```bash
brew install julianiff/tap/teer
```

or `curl --proto '=https' --tlsv1.2 -LsSf https://github.com/julianiff/teer/releases/latest/download/teer-installer.sh | sh` · `cargo install --locked teer` · [binaries](https://github.com/julianiff/teer/releases)

teer runs on macos and linux. it needs `git` and an agent. `gh` adds pull requests. `teer setup` checks what is installed, and installs the agent hooks after it shows them.

## start

```bash
teer                # your changes, or this branch since its base
teer <url>          # a github pull request
teer 482            # pull request 482 of this repo
```

at the first start, teer asks which agent and models to use. `teer setup` changes them later.

**check what your agent wrote**

1. run `teer`.
2. go down the tree. the changes of each file are beside it.
3. where teer proposes a change (`proposed`, behind an accent bar), answer it: `p` puts it in, `f` flags it for your agent, `a` says the code is fine as it is.
4. where it proposes none, press `a` or `f`: each decides one unit, the one the bar `▌` is on, and goes to the next. `]]` `[[` move the bar. `i` writes a note, and `l` then `K` asks about a unit.
5. press `␣M` to send what is flagged to your agent. teer reviews the change again when the agent is done.
6. press `a` on the changed units.
7. press `:w` `enter` to commit.

**review a pull request of a teammate**

1. run `teer 482`, or `teer <url>`.
2. go down the tree. the changes of each file are beside it. press `a` or `f` on each unit.
3. press `l`, then `K` to ask.
4. press `f` and `i` to write a note about the problem.
5. press `:w` `enter`. teer requests changes, or approves when no unit is flagged.

| | |
| --- | --- |
| `a` · `f` | accept · flag one unit, then go to the next pending unit |
| `]]` · `[[` | go to the next · previous unit |
| `V`, then `a` · `f` | accept · flag every pending unit of the selected files |
| `l` · `h` | move the focus into the code · back to the tree |
| `K` | ask about the unit |
| `p` · `P` | put the proposed hunk into the code · every hunk |
| `␣e` | ask the agent for a proposed change, or scroll to the one there |
| `gf` | open the unit in your editor |
| `i` · `d` | edit the note · delete it |
| `+` · `-` | mark the finding in the code as useful · not useful (`2+`: the unit's second) |
| `u` | undo |
| `/` | find a unit |
| `␣M` | send what is flagged to your agent; teer waits and checks again |
| `zp` | the severity listed: all, medium+, high (`1zp` high) |
| `zf` | list only the flagged units |
| `zc` | list only the units with a proposed change |
| `:w` | finish: send what is flagged, commit, approve, request changes |
| `:e` · `:e!` | review again · review again and reset each decision |
| `?` | the keys that work now; `?` again adds the ones that do not |

teer saves your place at each change. a review can be open in more than one place: a decision in one terminal, or in your editor, shows in each other one.

## the inbox

teer has a server in the background. it holds the inbox: each change that waits for your judgment is one item. you do not start it: `teer`, `teer ls`, an agent hook or your editor starts it when none runs. it stays up when the terminal closes. `teer kill-server` stops it, and nothing is lost.

```bash
teer setup          # install the agent hooks (it shows them first)
teer ls             # the inbox, your turn first
teer status         # one line for a status line: 3 · 1 close
```

- **your agent tells it.** with the hook, a change is in the inbox when claude code or codex stops: split into units, with the levels set. the model describes it when the files were quiet for 5 seconds.
- **github tells it.** with `gh`, a review that someone requests from you, or a review on your pull request, becomes an item. teer needs a clone of that repository in the inbox.
- **it tells you one time.** one desktop notification when a turn comes to you, and none for new work where only routine units wait. [`contrib/`](contrib/README.md) has the status line for tmux, starship, zsh and lualine.
- **a critical finding goes back first.** when the agent stops and the code shows a critical finding (a removed function that is still called, a critical security fact), teer tells that session to fix it. after two rounds at most, the item comes to you. `teer ls` shows `fixed by the agent: 2`.
- **neovim is a review screen.** the plugin in [`nvim/`](nvim/README.md) lists the units in the quickfix list and sends your decisions.
- **other editors.** `teer lsp` is a language server: findings are diagnostics, decisions are code actions. start it with the repository as the workspace folder.
- **your agent reads the inbox.** `teer mcp` is an mcp server: `claude mcp add teer -- teer mcp`. the agent gets what you flagged and says what it did. it cannot accept a unit.

| to turn off | |
| --- | --- |
| the fix that teer starts by itself | `auto = "off"` under `[loop]` |
| the model before you open an item | `when = "open"` under `[prepare]` |
| the notification | `TEER_NO_NOTIFY=1` |
| the github poll | `TEER_NO_GITHUB=1` |
| an agent hook | `teer setup`, then `d` on the hook and `enter` |
| the server for one terminal review | `TEER_NO_SERVER=1 teer` |

the server reads the config and the two variables when it starts. set the variables in your shell profile, then run `teer kill-server`.

## config

`~/.config/teer/config.toml`:

```toml
theme = "light"                                # dark, light, mono
editor = "code --wait --goto {file}:{line}"    # default: nvim +{line} {file}

[propose]
auto = false                                   # only ␣e asks for a proposed change

[prepare]
when = "open"                                  # the model describes an item when you open it. default: quiet

[loop]
auto = "off"                                   # teer sends no finding back by itself. default: critical
max_rounds = 2                                 # rounds before the item comes to you

[keys]
"goto.editor" = ["gf", "e"]                    # action id = keys, in neovim notation
```

## from v1

v2 has one queue in place of the list, the swipe and the flagged screen. `:w` is in place of the finish screens. the keys follow neovim. teer reads no v1 data now. `[keys]` takes action ids and neovim notation only: a v1 name gets a warning and is ignored. a review that v1 saved starts again.

| v1 | v2 |
| --- | --- |
| `l` · `i` accept · flag | `a` · `f`; `i` writes a note |
| `s` swipe | the queue: `a` and `f` go to the next pending unit |
| `d` the flagged screen | `l` moves the focus into the code of any unit; `zf` lists only the flagged units |
| `n` recommend · `x` disagreement | `K`, then `enter`: the advice, the first question the ask tile offers · gone |
| `c` tests · `a` the agent reads them | gone |
| `t` behavior · `v` visualize · `b` browser | gone |
| `o` · `f` resolve | gone: a flag and its note say it |
| `tab` `z` `r` tiles, zoom, ask again | `tab` `zz` with the focus in the code; to ask again, press `<c-r>` while you type |
| `/` ask and chat | `K`; `/` finds a unit |
| `m` note · `N` all notes | `i`; the notes are on their units, `teer notes` prints them |
| `c` `a` `p` hand over, commit, approve, post | `:w` |
| `e` editor | `gf` |
| `r` · `R` re-run · reset | `:e` · `:e!` |
| `J` `K` scroll | `<c-d>` `<c-u>` |
| `g` · `]` `[` top · pending | `gg` · `n` `N` |
| `ctrl+d` `ctrl+u` next file | `]f` `[f` |
| `f` by file | gone: the queue is a tree of the files |
| `C` commits | gone |
| `teer --base main` | `teer` finds the base; `--base` still selects one |
| `teer pr list` · `teer pr <url>` | `teer <url>`; the picker and the old forms are gone |

## docs

[FEATURES.md](FEATURES.md): [how it works](FEATURES.md#how-it-works) · [start](FEATURES.md#start) · [agents](FEATURES.md#agents) · [the queue](FEATURES.md#the-queue) · [the code pane](FEATURES.md#the-code-pane) · [security](FEATURES.md#security) · [proposed changes](FEATURES.md#proposed-changes) · [send to your agent](FEATURES.md#send-to-your-agent) · [finish](FEATURES.md#finish) · [the fix loop](FEATURES.md#the-fix-loop) · [the server](FEATURES.md#the-server) · [editors and agents](FEATURES.md#editors-and-agents) · [notes](FEATURES.md#notes) · [keys](FEATURES.md#keys) · [config](FEATURES.md#config) · [safety](FEATURES.md#safety) · [limits](FEATURES.md#limits)

## development

```bash
git clone https://github.com/julianiff/teer
cd teer
cargo build --release

cargo test                   # unit, fixture-repo and tui snapshot tests
cargo nextest run            # the same, each test in its own process, with timings
cargo clippy --all-targets
```

[docs/server.md](docs/server.md) is the contract of the server: the protocol, the files, the config.

the integration tests are one binary. each file in `tests/it/` is a module of `tests/it/main.rs`. run a part of them by module path, for example `cargo test --test it pr::`.

tests that need a real agent are ignored by default. each one says how to run it. the `claude` and `codex` command lines are in [`src/agent/commands.rs`](src/agent/commands.rs). the prompts are in [`src/review/prompts.rs`](src/review/prompts.rs).

## license

[Apache 2.0](LICENSE)
