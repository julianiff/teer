# teer features

[how it works](#how-it-works) · [commands](#commands) · [agents](#agents) · [security](#security) · [proposed changes](#proposed-changes) · [comments and finish](#comments-and-finish) · [the server](#the-server) · [editors](#editors) · [config](#config) · [safety](#safety) · [limits](#limits)

## how it works

1. **select.** in neovim, `:Teer` shows the changes that you can review in this repository: the pull requests that request your review, and the local changes. refer to [editors](#editors).
2. **divide.** teer parses the old and the new version of each changed file. it lists the units that changed: functions, methods, classes and top-level code. a class or the top level has only its own lines. a unit inside it (a method, a function) is a separate unit. teer divides rust, python, typescript, javascript, php and go. each other text file is one unit. teer lists binary files, very large files and files that are not utf-8 as "not shown".
3. **rate.** each unit gets a level from the facts in the code. the agent can increase the level, but it cannot decrease it.
4. **explain.** a fast model writes a summary of one line and a maximum of three statements for each unit. teer removes a statement that does not cite lines of its unit.
5. **review.** the quickfix list shows the units that you must examine, the most critical first. it hides routine units, units with no behavior change, and test code. one line gives the number of hidden units, and `:Teer all` shows them. you write a comment on a line when you have a remark.
6. **propose.** you can ask the agent for the smallest change that corrects a unit. teer examines the change and shows it in the code. refer to [proposed changes](#proposed-changes).
7. **finish.** for a pull request, you approve, request changes or comment, and teer posts your comments on their lines. for a local change, you send your comments to your agent, or you commit. refer to [comments and finish](#comments-and-finish).

a background server does steps 2 to 4 when you open a change. refer to [the server](#the-server).

the server keeps your comments until you complete the review. when teer reads a change again, it keeps the model's text for the units that have the same code.

### levels

| level | conditions |
| --- | --- |
| needs a close look | the change removed the unit, but other code calls it · the agent rates the risk as high · a [security](#security) fact of this level (a removed authorization check, a secret, `pull_request_target`) |
| worth a look | the signature changed and the unit has callers · the change made the parameter list long (7 or more, and more than before) · 40 or more changed lines · medium risk · expensive to undo · the model could not describe the unit · a security fact (a new route, a sink that a route can reach) |
| routine | all other changes of behavior · a removed unit with no callers · lock files, snapshots |
| no behavior change | format or comments only · renamed local variables · a renamed unit with the same body |

the list shows the first two levels. the list hides **test code** at all levels. a rule finds test code, not the model. the rule uses these facts:

- a test folder (`tests`, `__tests__`, `spec`, `fixtures`, `e2e` and others)
- a test file name (`pay_test.go`, `test_pay.py`, `pay.test.ts`, `pay.spec.ts`, `PayTest.java`)
- a unit in a rust `mod tests`

### reasons

a unit has the rule that set its level. it can also have these reasons, each as one sentence:

- **expensive to undo.** the unit deletes or rewrites data, changes a schema, sends, charges or publishes, or changes a public api. files in `migrations/` always get this reason.
- **not mentioned in the commits or the pull request description.** a behavior change that the author did not write down.
- **security.** each security fact that teer found in the change, with the prefix `security:`. refer to [security](#security).

## commands

| command | function |
| --- | --- |
| `teer setup` | set the agent and the model, show the installed tools, and add teer to neovim |
| `teer prs` | print the pull requests of this repository that request your review. `--json` is for scripts |
| `teer changes` | print the local changes of this repository: each worktree that has uncommitted files, or a branch with commits that its base does not have. `--json` is for scripts |
| `teer --json` | prepare the review of your changes, print it as json, and stop. the changes are your uncommitted files (staged, unstaged and untracked). if there are none, the changes are those of this branch against its base |
| `teer --json <url>` · `teer --json 482` | the same for a github pull request of this repository |
| `teer ls` | print the reviews that the server holds: each change that you opened and did not complete |
| `teer useful` | print the totals of your useful marks for each kind of finding |
| `teer kill-server` | stop the server |
| `teer lsp` | the language server that an editor starts. refer to [editors](#editors) |

| flag, with `--json` | function |
| --- | --- |
| `--base <ref>` | review this branch against `<ref>`, not against the base that teer finds |
| `--no-agent` | use no agent: teer sets the levels and writes no statements |

**the base.** teer uses `--base` if you give it. if not, it uses the base of the pull request of this branch, if `gh` knows it. if not, it uses `origin/HEAD`, then `main` or `master`.

**pull requests.** teer fetches a pull request with git into a checkout that teer owns. your working tree does not change. `gh` lists the pull requests and gives the title, the author and the description.

## agents

`teer setup` sets the agent that explains the changes. it asks one line at a time. an empty answer selects the default in brackets.

| agent | command |
| --- | --- |
| claude code | `claude -p`, headless |
| codex | `codex exec`, in its read-only sandbox |

then setup asks for the model:

- **fast model.** it describes each unit. it must be quick and cheap. the default is `haiku`. answer with a number from the list, or with a model name.

proposed changes use the default model of the agent.

setup first shows the status of `git` and `gh`, and tells you if `gh` is logged in. before setup saves, the fast model gives a test answer. if no answer comes, setup asks before it saves.

as its last step, setup asks to add teer to neovim. refer to the [readme](README.md#neovim).

## security

teer is not a scanner of the full repository. it finds security facts in the change, without an agent. each fact is one more reason for the level of a unit. a change with no facts is not necessarily safe.

teer reads each change for security facts when it builds the review. in php, typescript, javascript and go, it finds:

- a removed authorization check (`denyAccessUnlessGranted`, `#[IsGranted]`, `@UseGuards`, `requireAuth` middleware and others): close look, when a route can reach the code
- a new action or route without the check that all its siblings have: worth a look
- new routes, handlers, commands and server actions: worth a look
- raw sql, shell, eval, file paths, outgoing requests or unescaped html with a value that is not a literal: worth a look when an entry point can reach it (a maximum of four calls up). if not, it is a note

tests, fixtures and mocks are not entry points, and they reach no sinks. in these files, only real keys count.

in all files, it finds:

- hard-coded secrets: close look. teer does not show the value
- passwords or tokens in log output
- packages that the change added or updated, install scripts (close look), a lock file that changed without its manifest
- `pull_request_target` and `${{ github.event… }}` in `run:` (close look), wider permissions, actions that are not pinned to a commit
- open ingress and public buckets in terraform
- cors `*`, disabled cookie flags, disabled tls verification, debug mode on
- weak cryptography: a note

**your own names.** put them in `security.toml`, in the same folder as the config (`~/.config/teer/security.toml`), for each language. teer does not read this file from the repository that you review.

```toml
include = ["open_redirect"]       # redirects count as sinks
[php]
checks = ["MyVoter::vote"]        # your voters and guards
entry = ["AsWebhook"]             # attributes or decorators that make an entry point
sinks.sql = ["Db::raw"]           # also: shell, eval, file, http, template, redirect, log, llm
```

`enabled = false` disables the facts.

## proposed changes

you can ask the agent for the smallest change that corrects a unit, with `:TeerPropose` in neovim. teer examines the answer and shows it in the code.

**the problem that the change corrects.** the agent gets the statements of the unit that have medium or high risk. if there are none, the agent looks for the smallest change that improves the unit. teer tells the agent to correct only the problem in the statements. teer also tells it to propose nothing when a statement describes intended behavior. teer asks each model to answer in Simplified Technical English (ASD-STE100).

**the checks.** the agent only reads. it answers with exact text to replace: a maximum of 8 hunks, each with one line that gives the reason. teer keeps a hunk only when:

- its old text is in the reviewed file exactly one time
- the file is in the repository, and not in `.git`
- it has no control characters, and it adds no bidi overrides
- it does not overlap a different hunk

teer counts the hunks that it removes and writes them to `teer.log`. if a hunk causes a new syntax error in its file, teer marks it "doesn't parse". this check applies to the languages that teer divides.

**how to apply a hunk.** the hunk shows in the code as a preview. `:TeerPut` writes the hunk into the buffer as one edit, and `u` reverses it. when you save the file, teer reads the change again. `:TeerDrop` hides the preview.

**on a pull request.** the code is in the checkout that teer owns, so `:TeerPut` changes only that checkout. teer does not post a proposed change with your review. to tell the author about it, write a comment on the line.

## comments and finish

`:TeerComment` writes a comment on the cursor line. each line can have one comment. the comment shows below the line and in the quickfix list. `:TeerComment` on the same line changes the comment, and an empty answer deletes it. the server keeps the comments until you complete the review.

`:TeerFinish` asks you what to do with the review.

**a pull request.** teer first makes sure that the pull request still has the head commit that you read. then it posts the review to github:

| selection | result |
| --- | --- |
| approve | an approval with your comments. one approval for each head commit |
| request changes | a request for changes with your comments |
| comment | your comments with no verdict. this needs one comment or more |

if the diff of the pull request shows the line of a comment, the comment is an inline comment on that line. if not, the comment is a line in the summary. github accepts a maximum of 50 inline comments, and the remaining comments go into the summary. if github refuses the inline comments, teer posts the summary with all comments in it. if the post fails, teer opens the page of the pull request. after the post, teer closes the review, and neovim goes back to its initial directory.

**a local change.**

| selection | result |
| --- | --- |
| send the comments to the agent | each comment with its file, its line and the code of the line. this needs one comment or more |
| commit | a commit of the reviewed files, with a message that you can change. only for uncommitted changes |

teer sends the message to the agent session that runs in the worktree. if there are two or more sessions, teer uses the session that was active last. if no session runs, teer puts the message in the clipboard, and you paste it. teer then removes the comments from the review.

while the review is open, teer reads the change again when the files did not change for `quiet_seconds`. thus the list shows the changes of the agent. `:Teer again` reads the change immediately.

the commit uses your own `git`: `git add` and `git commit` for the reviewed files only. your hooks, your signature and your identity apply. other staged or changed files stay as they are. the agent writes the message from the units and from the last commit subjects of the repository. without an agent, teer writes `Update <files>`. teer does not commit if a file changed after you read it. in that condition, run `:Teer again` first.

**how a message gets to a session.**

- **claude code.** teer reads the session registry in `~/.claude/sessions`. it writes the message to the messaging socket of the session, with the key of the session. the session sees "another claude session sent a message" and acts on it with its own permissions. this interface is not documented (protocol 1, claude code 2.1.x).
- **codex.** teer sends the message to the thread with `codex queue`.
- **pi.** teer uses its small pi extension, `~/.pi/agent/extensions/teer-inbox.ts`. `teer setup` asks to add it. the extension opens a private socket for each session, with a random key. the message arrives as typed input after the agent completes its work.

teer obeys `CLAUDE_CONFIG_DIR`, `CODEX_HOME` and `PI_CODING_AGENT_DIR`. the maximum size of a message is 32 kb.

## the server

one background process builds the reviews and asks the model. it holds each change that you opened until you complete it. your editor and the command line are clients of the server, and they show the same state.

**start and stop.** the first client starts the server if no server runs. the clients are the neovim plugin, `teer ls` and `teer lsp`. the server continues when its clients stop. `teer kill-server` stops it. its state is on disk, and the next client starts it again. after an update of teer, the first client of the new version starts the server again. `server.log` in the data folder records the work of the server.

**no automatic input.** the server has only the changes that you opened. it has no agent hook, it does not poll github, and it sends no notification. `teer prs` and `teer changes` ask `gh` and `git` each time, and they keep no data.

**when the model runs.** teer needs no model to divide a change and to set the levels, so a change has them immediately. the fast model describes the units when you open the change, with the agent from setup. with `when = "quiet"` in `[prepare]`, the model also describes a change that is not open in an editor, after its files did not change for `quiet_seconds`.

**an open change.** for a local change, teer monitors the files of the worktree. it reads the change again after the files did not change for `quiet_seconds`. when a change has no more units to review, the server removes it.

## editors

**neovim.** the plugin makes neovim the review screen. `teer setup` adds it; refer to the [readme](README.md#neovim). `:Teer` opens the picker. the first tab shows the pull requests that request your review, and the second tab shows the local changes. the change that you select goes into the quickfix list. `:TeerComment` writes a comment on a line, and `:TeerFinish` completes the review. [`nvim/README.md`](nvim/README.md) lists each command and option.

**other editors.** `teer lsp` is a language server on stdio. start it with the repository as the workspace folder, for each file type.

| in teer | in the editor |
| --- | --- |
| a finding | a diagnostic on its lines |
| the reasons for the level of a unit, and the text of the agent | hover |
| a useful mark | code actions |
| a proposed hunk | a code action with an edit |
| the level of a unit | a code lens: `close look` |

in neovim without the plugin: `vim.lsp.config('teer', { cmd = { 'teer', 'lsp' }, root_markers = { '.git' } })`, then `vim.lsp.enable('teer')`.

## config

the file is `~/.config/teer/config.toml`. if a value is incorrect, teer stops at startup and gives the reason.

| key | default | function |
| --- | --- | --- |
| `provider` | set by setup | `claude` or `codex` |
| `prepare_model` | set for each agent | the fast model. `default` is the default model of the agent |
| `prepare_effort` | `low` | the effort of the model |
| `languages` | all six | the languages that teer divides into functions |
| `concurrency` | `4` | the number of agent requests at the same time |
| `large_review` | `150` | above this number of units, the model first describes only the units that need a close look |
| `[fix_loop]` | | `quiet_seconds` (`5`): the time without file changes before the server reads an open change again |
| `[prepare]` | | `when` (`open`): the model describes a change when you open it. `quiet`: the model also describes a change that is not open in an editor |

**other locations.** `TEER_CONFIG` sets the config file. `TEER_DATA_DIR` sets the data folder (default `~/.local/share/teer`). `TEER_GH` sets a different `gh`. the server reads the config when it starts. after a change of the config, run `teer kill-server`.

## safety

- **the agent only reads.** claude code runs without shell tools or write tools. codex runs in its read-only sandbox.
- **messages go only to the session that you select.** teer sends your comments to the agent session that runs in that worktree, on this machine, and to no other location. the message names its session, so a different session that took the same process ignores it. teer sends nothing automatically.
- **the server is only for you.** its socket is in your data folder, and only your user can access it. it listens on no network port.
- **the server works only on the changes that you opened.** it reads the files of an open change, and it lets your agent describe that change. it does not write into the config of an agent.
- **a commit is your decision.** teer commits only when you select commit in `:TeerFinish`. it commits only the reviewed files, with the message that you saw, and with your own `git`.
- **a proposed change is a preview.** teer writes no proposed change to a file. the plugin writes a hunk into the buffer only when you run `:TeerPut`, and you save the file.
- **setup asks before it writes.** `teer setup` writes the plugin and the pi extension only after you answer yes. it does not replace a file that exists.
- **pull requests are untrusted.** each pull request has its own checkout. the agent has no web access, and teer does not load the agent instructions of the repository (`CLAUDE.md`, `AGENTS.md`, skills, settings).
- **git runs no code of the repository.** teer disables hooks, fsmonitor and lfs filters for each git command that it runs.
- **the security rules are yours.** teer reads `security.toml` from its own config folder, and not from the repository that you review. thus a pull request cannot disable its own checks. facts can only increase a level.
- **teer posts nothing without you.** github gets a review only when you complete it with a verdict. the list of pull requests only reads.
- **the data that leaves your machine** is the changed code, and the files that the agent reads in the repository to answer. the reviews and `teer.log` stay in `~/.local/share/teer`.

## limits

- the read-only sandbox of codex can read the full disk, not only the repository. for untrusted pull requests, claude code is the better selection.
- the small default model can miss a change. `prepare_model = "sonnet"` is slower, but it examines the change more fully.
- teer puts inline comments on a pull request with its own diff. if github rejects a line, teer posts only the summary.
- security facts come from a catalog of names for each language (php, typescript, javascript, go). rust and python get only the facts for secrets, packages, ci and config. teer can report a check as removed when a different location does the check (middleware, a voter in a different file).
- the server reads its config and its environment variables only when it starts.
- the list hides test code by rule and routine units by level. it also hides a unit that the model rates too low. `:Teer all` shows all units.
- the list of pull requests shows those that request your review, as `gh` finds them (`review-requested:@me`), with a maximum of 50. to review a different pull request, use `teer --json <url>`.
- a commit from `:TeerFinish` has no terminal. a signing program that asks on the terminal cannot ask.
- teer sends to claude code through its local messaging socket. this socket is not documented and can change with an update. codex reads a queued message when the thread next takes input. it is not confirmed that an open codex screen does this automatically.
- teer does not post a proposed change as a github suggestion.
