# teer features

[how it works](#how-it-works) · [commands](#commands) · [agents](#agents) · [security](#security) · [proposed changes](#proposed-changes) · [comments and finish](#comments-and-finish) · [the server](#the-server) · [editors](#editors) · [config](#config) · [safety](#safety) · [limits](#limits)

## how it works

1. **pick** — in neovim, `:Teer` lists what there is to review in this repository: the pull requests that ask for your review, and the local changes. see [editors](#editors).
2. **split** — teer parses the old and new version of every changed file and lists the units that changed: functions, methods, classes, top-level code. a class or the top level has only its own lines; a unit inside it (a method, a function) is listed on its own. rust, python, typescript, javascript, php and go are split; any other text file is one whole-file unit. binary, huge and non-utf-8 files are listed as not shown.
3. **sort** — every unit gets a level from what the code shows. the agent can raise it, never lower it.
4. **explain** — a fast model writes a one-line summary and up to three statements per unit. a statement that doesn't cite lines of its unit is dropped.
5. **review** — the units that need you are in the quickfix list, most critical first. routine units, units with no behavior change and test code are hidden; one line says how many, and `:Teer all` shows them. you write a comment on a line where you have something to say.
6. **propose** — you can ask the agent for the smallest change that answers a unit. teer checks it and shows it in the code. see [proposed changes](#proposed-changes).
7. **finish** — a pull request gets your review: approve, request changes or comment, with your comments on their lines. a local change goes to your agent with your comments, or you commit it. see [comments and finish](#comments-and-finish).

a server in the background does steps 2 to 4 when you open a change. see [the server](#the-server).

your comments are kept until you finish the review. a change that is read again keeps what the model said for units whose code didn't change.

### levels

| level | when |
| --- | --- |
| needs a close look | removed but still called · the agent rates it high risk · a [security](#security) fact that needs it (an auth check gone, a secret, `pull_request_target`) |
| worth a look | signature changed and it has callers · a parameter list the change made long (7 or more, and more than before; teer counts them) · 40+ changed lines · medium risk · expensive to undo · couldn't be described · a security fact (a new route, a sink reachable from one) |
| routine | everything else that changes behavior · removed with no callers · lock files, snapshots |
| no behavior change | formatting or comments · renamed locals · renamed with the same body |

the list has the first two levels. **test code** is hidden at any level, and teer finds it by rule, not with the model: a folder of tests (`tests`, `__tests__`, `spec`, `fixtures`, `e2e`…), a file named as a test (`pay_test.go`, `test_pay.py`, `pay.test.ts`, `pay.spec.ts`, `PayTest.java`), or a unit in a rust `mod tests`.

### reasons

besides the rule that set its level, a unit can have reasons to look, each a sentence:

- **expensive to undo** — deletes or rewrites data, changes a schema, sends, charges or publishes, changes a public api. files under `migrations/` always count.
- **not mentioned in the commits or pr description** — a behavior change nobody wrote down.
- **security** — each security fact teer found in the change (see [security](#security)), prefixed `security:`.

## commands

| | |
| --- | --- |
| `teer prs` | print the pull requests of this repository that ask for your review; `--json` for a script |
| `teer changes` | print the local changes of this repository: each worktree with uncommitted files, or on a branch its base does not have; `--json` for a script |
| `teer setup` | pick the agent and the model, check what is installed |
| `teer --json` | prepare the review of your changes, print it as json, exit. your uncommitted changes, staged, unstaged and untracked; with none, this branch since its base |
| `teer --json <url>` · `teer --json 482` | the same for a github pull request of this repo |
| `teer ls` | print the reviews the server holds: each change you opened and did not finish |
| `teer useful` | print which kinds of finding you marked useful or not |
| `teer kill-server` | stop the server |
| `teer lsp` | what an editor runs, see [editors](#editors) |

| flag, with `--json` | |
| --- | --- |
| `--base <ref>` | review this branch since `<ref>`, instead of the base teer finds |
| `--no-agent` | no agent: sort the change, with no statements |

**the base** — `--base` if given, else the base of this branch's pull request if `gh` knows it, else `origin/HEAD`, else `main` or `master`.

**pull requests** are fetched with plain git into a checkout teer keeps for itself, so your working tree is never touched. `gh` lists them, and adds the title, author and description.

## agents

`teer setup` picks what explains the changes, and it adds teer to neovim when you say yes (see the [readme](README.md#neovim)). it asks line by line, and an empty answer takes the default in brackets:

| agent | runs as |
| --- | --- |
| claude code | `claude -p`, headless |
| codex | `codex exec`, in its read-only sandbox |

then the model:

- **fast model** — describes every unit. quick and cheap: `haiku` by default. answer with a number of the list, or with a model's name.

proposed changes use the cli's own default model.

setup first says what it finds of git and gh (and whether gh is logged in). before it saves, the fast model gives a test answer; when none comes, setup asks before it saves.

## security

not a scanner of the whole repo: teer finds security facts in the change itself, without an agent, and each is one more reason for a unit's level. no fact is never the same as safe.

at prep, teer reads every change for security facts and makes each a reason of its unit, prefixed `security:`. in php, typescript/javascript and go:

- an authorization check gone (`denyAccessUnlessGranted`, `#[IsGranted]`, `@UseGuards`, `requireAuth` middleware…): close look when the code is reachable
- a new action or route without the check all its siblings have: worth a look
- new routes, handlers, commands and server actions: worth a look
- raw sql, shell, eval, file paths, outgoing requests or unescaped html given something that isn't a literal: worth a look when reachable from an entry point (up to four calls up), else a note

tests, fixtures and mocks are no entry points and reach no sinks: only real keys count there.

in every file:

- hard-coded secrets: close look, the value never shown
- passwords or tokens logged
- packages added or bumped, install scripts (close look), a lock changed without its manifest
- `pull_request_target` and `${{ github.event… }}` in `run:` (close look), wider permissions, actions not pinned to a commit
- open ingress and public buckets in terraform
- cors `*`, cookie flags off, tls verification off, debug on
- weak crypto: a note

**your own names** go in `security.toml`, next to the config (`~/.config/teer/security.toml`), per language. teer never reads it from the repository under review.

```toml
include = ["open_redirect"]       # redirects count like other sinks
[php]
checks = ["MyVoter::vote"]        # your voters and guards
entry = ["AsWebhook"]             # attributes or decorators that make an entry point
sinks.sql = ["Db::raw"]           # also: shell, eval, file, http, template, redirect, log, llm
```

`enabled = false` turns the facts off.

## proposed changes

you ask the agent for the smallest change that answers a unit (`:TeerPropose` in neovim, or the code action of `teer lsp`). teer checks the answer and shows it in the code.

**what it answers.** the unit's statements of medium or high risk; with none, the agent looks for the smallest change that improves the unit. for statements the agent is told to fix what they say is wrong and nothing else, and to propose nothing when a statement describes what the code is meant to do. every answer of a model is asked for in Simplified Technical English (ASD-STE100), whatever the provider.

**what teer checks.** the agent only reads: it answers with exact text to replace, at most 8 hunks, each with one line on why. teer keeps a hunk only when:

- its text is in the file exactly once, as reviewed
- the file is inside the repository, never under `.git`
- it has no control characters and adds no bidi overrides
- it doesn't overlap another hunk

what it drops is counted and logged to `teer.log`. a hunk whose file has a new syntax error with it says "doesn't parse", for the languages teer splits.

**putting it in.** in neovim, `:TeerPut` puts the hunk into the buffer as one edit, and teer reads the change again when you save.

**on a pull request** nothing is written. a hunk you put in becomes a suggestion. when the review is posted, a suggested hunk is a github suggestion on its lines when they're in the pr diff, so the author can commit it with one click; it replaces whole lines even when the change starts mid-line. a hunk outside the diff, in another file, or past the 50 inline comments goes into the summary's "proposed changes" as a diff, and so does every suggestion when github refuses inline comments. hunks you never suggested stay out of the post.

## comments and finish

`:TeerComment` writes a comment on the cursor line: one comment for each line. it shows under the line and in the quickfix list. `:TeerComment` on the same line changes it, and an empty answer deletes it. the server keeps the comments until you finish the review.

`:TeerFinish` asks what to do with the review.

**a pull request** — the review is posted to github, after teer checked that the pull request still has the head you read:

| you pick | posted |
| --- | --- |
| approve | an approval, with your comments. one approval for each head |
| request changes | a request for changes, with your comments |
| comment | your comments, with no verdict. it needs one comment or more |

a comment is an inline comment on its line when the pr diff shows that line; else it is a line of the summary. github takes at most 50 inline comments; the rest go into the summary. when github refuses the inline comments, teer posts the summary with each comment in it. when posting fails, teer opens the pr page. after the post, the review is closed and neovim is back in the directory it had before.

**a local change**

| you pick | |
| --- | --- |
| send the comments to the agent | each comment with its file, its line and the code of the line. it needs one comment or more |
| commit | the files of the review, with a message that you can change. only for uncommitted changes |

the message goes to the agent session that runs in the worktree. with more than one session, the one that was active last gets it. when no session runs, the message is in the clipboard and you paste it. the comments are done then: they leave the review.

while the review is open, teer reads the change again when the files were quiet for `quiet_seconds`, so the list shows what the agent changed. `:Teer again` reads it at once.

the commit runs your own `git`: `git add` and `git commit` for the reviewed files only, so your hooks, your signing and your identity apply. other staged or changed files stay as they are. the agent writes the message from the units and the last subjects of the repository; without an agent, teer writes `Update <files>`. teer commits nothing when a file changed since you read it: run `:Teer again` first.

**how a message gets to a session.**

- **claude code**: teer reads the session registry in `~/.claude/sessions` and writes the message to the session's own messaging socket, with its key. the session sees "another claude session sent a message" and acts on it within its own permissions. this isn't a documented interface (protocol 1, claude code 2.1.x).
- **codex**: the thread gets it through `codex queue`.
- **pi**: through teer's small pi extension, `~/.pi/agent/extensions/teer-inbox.ts` (`teer setup` offers to add it). it opens a private socket per session, registered with a random key; the message arrives as if typed, once the agent is done.

`CLAUDE_CONFIG_DIR`, `CODEX_HOME` and `PI_CODING_AGENT_DIR` are followed. a message is at most 32 kb.

## the server

one process in the background builds the reviews and asks the model. it holds each change you opened until you finish it. your editor and the command line are clients of the server, and show the same state.

**start and stop** — the first client starts the server when none runs: the neovim plugin, `teer ls`, `teer lsp`. the server stays up when its clients leave. `teer kill-server` stops it; its state is on disk, and the next client starts it again. after an update of teer, the first client of the new version restarts it. `server.log` in the data folder says what it did.

**nothing comes by itself.** the server has no change that you did not open: no agent hook, no poll of github, no notification. `teer prs` and `teer changes` ask `gh` and `git` each time, and keep nothing.

**when the model runs** — the split and the levels need no model, so a change has them at once. the fast model describes the units when you open the change, with the agent you picked in setup. with `when = "quiet"` under `[prepare]`, it also describes a change that no editor has open, when its files were quiet for `quiet_seconds`.

**a change that you opened** — for a local change, teer looks at the files of its worktree and reads the change again when they were quiet for `quiet_seconds`. a change with nothing left to review leaves the server.

## editors

**neovim** — the plugin in [`nvim/`](nvim/README.md) makes neovim the review screen. `:Teer` opens the picker: its first tab has the pull requests that ask for your review, its second the local changes. the change you pick goes into the quickfix list. `:TeerComment` writes a comment on a line, and `:TeerFinish` ends the review.

**other editors** — `teer lsp` is a language server over stdio. run it with the repository as the workspace folder, for each file type.

| in teer | in the editor |
| --- | --- |
| a finding | a diagnostic on its lines |
| why a unit has its level, and what the agent says | hover |
| useful or not | code actions |
| a proposed hunk | a code action with an edit |
| level of a unit | a code lens: `close look` |

in neovim without the plugin: `vim.lsp.config('teer', { cmd = { 'teer', 'lsp' }, root_markers = { '.git' } })`, then `vim.lsp.enable('teer')`.

## config

`~/.config/teer/config.toml`. a bad value stops teer at start and says why.

| key | default | |
| --- | --- | --- |
| `provider` | set by setup | `claude` or `codex` |
| `prepare_model` | per agent | the fast model; `default` is the cli's own |
| `prepare_effort` | `low` | how hard the model thinks |
| `languages` | all six | which ones are split into functions |
| `concurrency` | `4` | agent requests at once |
| `large_review` | `150` | above this many units, the model first describes only the units that need a close look |
| `[fix_loop]` | | `quiet_seconds` (`5`): how long the files must be quiet before the server reads an open change again |
| `[prepare]` | | `when` (`open`): the model describes a change when you open it; `quiet`: also when its files were quiet, with no editor on it |

**elsewhere** — `TEER_CONFIG` moves the config, `TEER_DATA_DIR` the data (default `~/.local/share/teer`), `TEER_GH` names another `gh`. the server reads the config when it starts: after a change, run `teer kill-server`.

## safety

- **the agent only reads.** claude code runs without shell or write tools, codex in its read-only sandbox.
- **messages go only where you send them.** your comments go to the agent session that runs in that worktree, on this machine, and nowhere else; the message names its session, so a session that took over another's process drops it. teer sends nothing by itself.
- **the server is yours alone.** its socket is in your data folder, with access for your user only. it listens on no network port.
- **the server works only on what you opened.** it reads the files of a change you opened, and it lets your agent describe that change. it writes into no config of an agent.
- **a commit is yours.** teer commits only when you pick it in `:TeerFinish`, only the files of the review, with the message you saw, and with your own `git`.
- **teer writes only what you put in.** a proposed change is text the agent answered with. teer writes it to your working tree only when you put it in, only files inside the repository (never `.git`, never through a symlink), all of them or none, and never for a pull request.
- **pull requests are untrusted.** their own checkout, no web, and the repo's agent instructions (`CLAUDE.md`, `AGENTS.md`, skills, settings) aren't loaded.
- **git runs nothing of the repo's.** hooks, fsmonitor and lfs filters are off for every git command teer runs.
- **security rules are yours.** `security.toml` is read from teer's config folder, never from the repository under review, so a pull request can't switch off its own checks. facts only ever raise a level.
- **nothing is posted without you.** github sees a review only when you finish it with a verdict. the list of pull requests only reads.
- **what leaves your machine** is the changed code, plus what the agent reads in the repo to answer you. reviews and `teer.log` stay in `~/.local/share/teer`.

## limits

- codex's read-only sandbox can read the whole disk, not only the repo. for untrusted prs, prefer claude code.
- the small default model can miss a change; `prepare_model = "sonnet"` trades a little speed for depth.
- inline pr comments are placed with teer's own diff. when github rejects a line, teer posts the summary only.
- security facts come from a catalog of names per language (php, typescript/javascript, go; rust and python get secrets, packages, ci and config only). a check done somewhere else (middleware, a voter elsewhere) can show as gone.
- the server reads its config and its variables only when it starts.
- the list hides test code and routine units by rule and by level. a unit that the model rates too low is hidden too: `:Teer all` shows each one.
- the list of pull requests has those that ask for your review, as `gh` finds them (`review-requested:@me`), at most 50. another pull request opens with `teer --json <url>` only.
- a commit from `:TeerFinish` has no terminal: a signing program that asks on the terminal can't ask.
- sending to claude code uses its local messaging socket, which isn't documented and may change with an update. codex picks a queued message up when the thread next takes input; that a running codex tui does so on its own isn't confirmed.
