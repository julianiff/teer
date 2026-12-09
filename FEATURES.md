# teer features

[how it works](#how-it-works) · [start](#start) · [agents](#agents) · [the queue](#the-queue) · [the code pane](#the-code-pane) · [security](#security) · [proposed changes](#proposed-changes) · [send to your agent](#send-to-your-agent) · [finish](#finish) · [the fix loop](#the-fix-loop) · [the server](#the-server) · [editors and agents](#editors-and-agents) · [notes](#notes) · [keys](#keys) · [config](#config) · [safety](#safety) · [limits](#limits)

## how it works

1. **split** — teer parses the old and new version of every changed file and lists the units that changed: functions, methods, classes, top-level code. a class or the top level shows only its own lines; a unit inside it (a method, a function) is folded to the line that names it, since it is listed on its own. rust, python, typescript, javascript, php and go are split; any other text file is one whole-file unit. binary, huge and non-utf-8 files are listed as not shown.
2. **sort** — every unit gets a level from what the code shows. the agent can raise it, never lower it. a unit with no behavior change is accepted for you.
3. **explain** — a fast model writes a one-line summary and up to three statements per unit. a statement that doesn't cite lines of its unit is dropped.
4. **propose** — when you flag a unit (`f`) or write a note on it, teer asks the agent for the smallest change that answers it, checks it, and shows it under the code. see [proposed changes](#proposed-changes).
5. **review** — down the tree of changed files, read each file's changes beside it. teer finds, teer proposes, you answer with one key: `p` puts the proposed change in, `f` flags the unit for your agent, `a` says it is fine as it is. write a note (`i`) where you have something to say. `l` opens a unit to look closer.
6. **finish** — `:w` reads your decisions and offers one next step: send what is flagged to your agent (as `<space>M` does), commit, request changes or approve.
7. **fix loop** — when the agent is done with what you flagged, teer reviews again on its own and puts only the changed units back.

a server in the background does steps 1 to 3 before you look, for each change in its inbox. see [the server](#the-server).

your place is saved on every change: decisions, notes, undo history and the cursor. quit with `q` (or crash), run `teer` again, and you're on the same unit. a re-run keeps every decision, answer and note for units whose code didn't change.

### levels

| | level | when |
| --- | --- | --- |
| red `┃` | needs a close look | removed but still called · the agent rates it high risk · a [security](#security) fact that needs it (an auth check gone, a secret, `pull_request_target`) |
| yellow `┃` | worth a look | signature changed and it has callers · a parameter list the change made long (7 or more, and more than before; teer counts them) · 40+ changed lines · medium risk · expensive to undo · couldn't be described · a security fact (a new route, a sink reachable from one) |
| grey `┃` | routine | everything else that changes behavior · removed with no callers · lock files, snapshots |
| thin `│` | no behavior change | formatting or comments · renamed locals · renamed with the same body |

units with no behavior change are accepted for you and left out of the queue; `za` shows them, `u` on one makes it pending again. `auto_accept = "none"` turns this off, and they wait as routine.

### reasons

besides the rule that set its level, a unit can have reasons to look, each a sentence under "why this level":

- **expensive to undo** — deletes or rewrites data, changes a schema, sends, charges or publishes, changes a public api. files under `migrations/` always count.
- **not mentioned in the commits or pr description** — a behavior change nobody wrote down.
- **security** — each security fact teer found in the change (see [security](#security)), prefixed `security:`.

## start

| | |
| --- | --- |
| `teer` | your uncommitted changes, staged, unstaged and untracked. with none, this branch since its base. with none on the default branch, there's nothing to review |
| `teer <url>` | a github pull request of this repo |
| `teer 482` | pull request 482 of this repo |
| `teer notes [url]` | print the notes of the last review as markdown |
| `teer useful` | print which kinds of finding you marked useful or not |
| `teer setup` | pick the agent and the model, check what is installed, install the agent hooks |
| `teer ls` | print the inbox; `--json` for a script |
| `teer status` | print the inbox in one line, for a status line |
| `teer kill-server` | stop the server |
| `teer lsp` · `teer mcp` | what an editor and an agent run, see [editors and agents](#editors-and-agents) |

| flag | |
| --- | --- |
| `--base <ref>` | review this branch since `<ref>`, instead of the base teer finds |
| `--no-agent` | no agent: sort the change and review it yourself |
| `--json` | prepare the review, print it as json, exit |

**the base** — `--base` if given, else the base of this branch's pull request if `gh` knows it, else `origin/HEAD`, else `main` or `master`. the queue's header names it: "feature since main, 6 commits".

**pull requests** are fetched with plain git into a checkout teer keeps for itself, so your working tree is never touched. `gh` adds the title, author and description; without it teer reads the commits. new commits on the pr keep your decisions for every unit that didn't change.

**the session that wrote it** — with claude code, teer looks for the session that made the change: the newest one in this repo that edited the changed files in the last 24 hours. `K` asks a fork of it, which knows why the code changed, and what you flag goes to a fork of it too. `--session <id>` names one instead.

**first start** — without a config, teer asks which agent and models to use, then goes straight on into the review. `teer setup`, or `<space>s` in a review, changes them later.

## agents

`teer setup` (also on the first start) picks what explains the changes:

| agent | runs as |
| --- | --- |
| claude code | `claude -p`, headless |
| codex | `codex exec`, in its read-only sandbox |

then the model:

- **fast model** — describes every unit. quick and cheap: `haiku` by default.

the advice, `K`, proposed changes and commit messages use the cli's own default model.

setup also checks what else teer needs: git, gh (and whether it's logged in), your editor and the macos sandbox. before saving, the fast model gives a test answer.

the last step is the agent hooks: what makes an agent tell teer when it stops. setup lists the hook of each agent with its state, its file and the text it writes. a hook that is not installed is marked `add`: `a` takes the mark off or sets it. `d` marks an installed hook `remove`. `enter` does what is marked, and nothing is written before that.

| agent | file | hook |
| --- | --- | --- |
| claude code | `~/.claude/settings.json` | a stop hook: `teer notify --agent claude --wait 20` |
| codex | `~/.codex/config.toml` | `notify = ["teer", "notify", "--agent", "codex"]`. codex runs one notify program: when you have one, teer leaves it and says how to call teer from it |
| pi | `~/.pi/agent/extensions/teer-inbox.ts` | teer's extension, which lets teer send to a pi session. pi has no stop hook: its change gets to the inbox when the files are quiet |

each other setting of the file stays. teer keeps a copy of the file as `<file>.teer-backup` before its first change.

## the queue

what teer opens on: the tree of the changed files on the left, the changes of the file under the cursor on the right. the cursor starts on the file of the first pending unit that needs a close look.

- **header** — what you review ("your changes", "feature since main, 6 commits", "PR #482 by ana") and a line about the whole change.
- **the tree** — directories and files as an editor lists them, directories first. a directory is its name and a `/`. in front of a file, a vertical bar `┃` in the colour of the most attention one of its units needs: red, yellow or grey. after its name only what there is to act on, in words: `flagged`, `changed` (by the last re-run), a spinner while the agent describes it. a file with nothing left to do is muted. a folded directory has that bar too, in the colour of the most attention under it, and ` …` after its name. a file teer can't show is a muted row with why (`binary`), and the cursor skips it.
- **accepted for you** — a line under the tree: "za shows 14 accepted for you". a file that holds nothing else is listed only then, behind a thin `│`.
- **the changes** — beside the tree from 110 columns, else below: every unit of the file in line order. of each, a head line (the level's bar, name, `accepted` or `flagged`), what the agent says it does (not when the unit above it says the same), and its change with each statement written under the lines it cites. under that, the change teer proposes for it, behind an accent bar: `proposed` and what it does, each hunk not put in yet as a diff (at most 12 lines of it); the bottom bar names the keys that answer it. while the agent writes it, one line says so; once every hunk is in, `put in`. your note and the answers to what you asked are under it. `<c-d>` `<c-u>` scroll it. why a unit got its level, and all of a long change, show once the focus is in the pane (`l`). on a directory it is empty.
- **the bar over the tree** — what each severity setting lists: `all`, `medium+`, `high`, and `flagged 2` when units are flagged. see below.
- **bottom bar** — `4 pending · 1 flagged · 37 accepted · 2 proposed` (a count of none is left out; proposed: the units with a proposed change not put in yet), then the keys that matter now, as you bound them: `a accept · f flag · i note · l open · K ask`, with `p put in` first when the unit under the cursor has a proposed change not put in (`K ask` only with an agent). a narrow terminal drops them from the right; the counts and `? keys` stay. a click on one presses it. in their place: a key sequence you started and what can follow it, `-- VISUAL --`, or the `:` line. a status message keeps the right side.

deciding:

- `a` accepts and `f` flags one unit: the one the bar `▌` is on. `j` `k` put it on a file's lead unit (the pending one that needs the most attention), `]]` `[[` on any other. neither key asks for anything. both go to the file's next pending unit (below first, then above) while it has one, then to the next file with a pending unit. when nothing is pending, the bar says "Nothing pending. :w to finish"; with units flagged it says what is open and what sends it: "Nothing pending · 4 flagged: ␣M sends them". on a decided unit, `a` accepts a flagged one and `f` flags an accepted one; `f` on a flagged unit takes the flag back. on a directory they do nothing, and say so.
- a count decides more: `3a` accepts this unit and the next two pending ones.
- `V` starts a selection of rows, `j` `k` grow it, `a` or `f` decide every pending unit of every file in it (under a folded directory, all of its files), `esc` leaves it. this is the one way to decide a whole file at once: `Va`.
- `p` puts in the first proposed hunk of the unit the bar is on, `P` every hunk of that unit, after a y/n question. when the proposed change is on another unit of the file, the status line says so. 
- `i` `d` `<space>e` are on that unit too.
- `u` undoes the last decision. the undo history is saved with the review.
- `i` opens a note line at the bottom for the unit the keys act on (the one with the `▌` bar in the changes), with the note so far, without changing the decision: `enter` saves it (empty is no note), `esc` drops the edit. `d` deletes the note, after a question.

moving: `j` `k` go row by row. `l` or `enter` on a file moves the focus into its changes (see [the code pane](#the-code-pane)), on a directory folds or opens it; `h` folds an open directory, else goes to the directory the row is in. `n` `N` go to the next and previous file with a pending unit, `]f` `[f` to the next and previous file, `/` finds a unit by file or name and puts the changes at it.

**severity** — `zp` goes to the next setting; `1zp` is high, `2zp` medium+, `3zp` all. units below the setting are not listed.

**flagged only** — `zf` lists only the units you flagged, and `zf` again lists every unit. the bar says `flagged 2`, in brackets while the filter is on. a unit you accept leaves the list at once. with nothing flagged, the queue says so and names the key. the filter is not saved with the review.

**proposed only** — `zc` lists only the units with a proposed change that waits for you, and `zc` again lists every unit. the bar says `proposed 2`, in brackets while the filter is on; a click on it does the same. a change proposed while the filter is on joins the list, and a unit you accept or whose change you put in leaves it. `zc` and `zf` are one list at a time: each ends the other.

**mouse** — click to select (a directory also folds or opens), wheel to scroll the changes or move the cursor over the tree. to copy text, use your terminal's own selection.

## the code pane

there is one screen. `l` or `enter` on a file moves the focus into the pane with its changes, on the unit the bar `▌` is on, flagged or not; `h` or `esc` moves it back to the tree. from 110 columns the tree stays beside the pane. under 110 the pane has the whole screen while it has the focus, and its top rule names the file.

what has the focus shows: the pane's edge is thick and in the accent colour while the code has it, the tree's cursor is muted, and the bottom bar names the keys: `a accept · f flag · i note · K ask · h back`, with `p put in` first when a proposed hunk waits; on the ask tile, the key that closes it.

with the focus in the pane you read more of each unit:

1. **why this level** — under the unit's name: the rule that set it and the [reasons](#reasons).
2. **what changed** — the whole summary, then the whole change, every changed line. a unit that repeats the summary of the unit above it leaves it out.
3. **the proposed change** — every open hunk, whole.

**comments in the code** say what the unit now does. each is a small card under the rows it cites, its title on the top border in the colour of what it weighs: each statement under its risk (`╭ medium ─╮`), then a card for what is expensive to undo and one for what the author didn't mention.

**useful or not** — `+` marks a finding (a card) as useful, `-` as not useful; the same key again takes the mark off, and `u` takes it back. the keys act on the first card from the top of the pane; a count names another one of the unit, from its top: `2+` marks its second card. the status line says which finding was marked. the card then says it on its border (`╭ high · useful ─╮`). a mark stays with the review while the unit's code and the finding's words are the same. each mark is also one line in `useful.jsonl` in the data folder (the kind of finding, its risk, the unit's level, a hash of its words; never the words), and `teer useful` prints the numbers by source and risk: marked, useful, not useful, percent useful. `--json` prints them as json.

the keys move in the code: `j` `k` `<c-d>` `<c-u>` `gg` `G` scroll it, `]c` `[c` jump between hunks, `]]` `[[` go to the next and the previous unit, decided or not, `n` `N` to the next and the previous pending unit. the unit you scroll to the top is the current one too: the bar marks it, and the ask tile and your decisions are its.

`K` opens the ask tile for that unit, beside the code where the pane is wide and below it where it is narrow. `h` or `esc` closes the tile first, then leaves the pane:

- **ask about it** — the agent on this unit. nothing is asked until you say so. over the question line it lists what is worth asking next, numbered. the first is the **advice**: what to do about the unit, concrete steps, most important first, each with its reason. for a function whose parameter list the change made long, it also offers two questions with the numbers teer counted: is the signature a design weakness, and do the callers pass the arguments by position. `enter` on the tile or on an empty question asks the first, a number and `enter` another, a click works too; `K` types any other question. every answer says what it leaves open: those questions are offered next. the advice stays on top, with who wrote it; your questions and their answers follow under it. all of it is kept with the unit until its code changes. a unit with advice says so under its code while the tile is closed: `advice · K shows it`.

with `--no-agent` the tile says that asking needs an agent, and the keys that need one are left out.

the scroll keys go to whatever has the focus. `tab` `shift+tab` (`gt` `gT`) move the focus between the code and the tile; `zz` gives what has it the whole screen, and `h` ends that first. these keys work here:

| | |
| --- | --- |
| `K` | ask anything; "this" is the unit (from the tree, `K` moves the focus into the pane first). while the agent works you see each step it takes (the file it reads, what it searches), then the answer as it's written (claude code; codex shows the steps and the answer once done). the answer brings the code it talks about and the units it relates to: `tab` moves to them, `enter` opens one. follow-ups stay in the tile; the conversation is kept with the unit. `esc` stops typing and leaves the tile open; `K` or `i` types again |
| `<space>e` | scrolls to the proposed change under the code, or asks the agent for one; `p` puts the first open hunk in, `P` all. see [proposed changes](#proposed-changes) |
| `gf` | your editor, at the unit's first changed line |

every key of the tree works here too, on the unit the bar is on: `a` `f` `u` `i` `d` `p` `P` `/` `<space>M`. after `a` or `f` the bar goes to the next pending unit and the focus stays in the pane; the tile follows the unit. `V` is the tree's.

like statements, every claim in the advice must cite real lines. what doesn't is dropped and logged to `teer.log`.

## security

not a scanner of the whole repo: teer finds security facts in the change itself, without an agent, and each is one more reason for a unit's level. no fact is never the same as safe.

at prep, teer reads every change for security facts and puts each under "why this level", prefixed `security:`. in php, typescript/javascript and go:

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

the main loop: teer finds, teer proposes, you answer. one unit, one finding, one proposed change, one key: `p` puts it in, `f` flags the unit (`<space>M` then sends it to your agent, with the proposed change), `a` says the code is fine as it is.

**what it answers.** your note; else the unit's statements of medium or high risk; else the advice; else your flag alone (the agent looks for the smallest change that improves the unit). for statements the agent is told to fix what they say is wrong and nothing else, and to propose nothing when a statement describes what the code is meant to do. an answer with no hunk is kept, shows nothing, and is not asked for again.

**when teer asks by itself.** when you flag a unit with `f` (also several with a count or `V`), and for a unit with a note when the cursor gets to its file: for each listed unit that is flagged or has a note, is not accepted, is described, and has no proposed change yet. what teer found is no reason by itself: you say what needs a change. each unit is asked about once for its code: a failed answer is logged to `teer.log`, not said, and not asked for again in this session. at most `concurrency` are asked at once. a re-run that changes a unit drops its proposed change, and teer asks again when you get to it. `auto = false` under `[propose]` turns this off; then only `<space>e` asks.

**`<space>e`** asks for the unit yourself, or scrolls the pane to the change there. a note you wrote after teer proposed for a statement asks again, for the note. with nothing to fix (or no agent) the status line says so, with the keys that give it something. every answer of a model is asked for in Simplified Technical English (ASD-STE100), whatever the provider; a commit message keeps git's conventions.

**what teer checks.** the agent only reads: it answers with exact text to replace, at most 8 hunks, each with one line on why. teer keeps a hunk only when:

- its text is in the file exactly once, as reviewed
- the file is inside the repository, never under `.git`
- it has no control characters and adds no bidi overrides
- it doesn't overlap another hunk

what it drops is counted and logged to `teer.log`. a hunk whose file has a new syntax error with it says "doesn't parse", for the languages teer splits.

**in the unit's text.** under the code change, **proposed change**: what it answers and who wrote it, the summary, then each hunk in a box like the code change: its file and lines, its state (proposed, put in, suggested), why, and the lines it removes and adds. `]c` `[c` stop at each after the code change's hunks. the one you jumped to, else the one nearest the top, has the accent border and `p put · P put all` on its edge. another unit of the file says `▎ a change is proposed: 2 hunks` under its code.

**in the queue.** the changes of a file show each unit's hunks not put in yet under its code, behind an accent bar, and the bottom bar names the keys that answer them (see [the queue](#the-queue)). a hunk in another file says where it is, and one that breaks its file says "doesn't parse".

**putting it in.** `p` puts the current hunk into your working tree (in the queue: the first one not put in), `P` every open one, after a y/n question. each hunk's text is found again on disk first; if a file changed since, nothing is written. files are written whole and atomically, keeping their permissions, and symlinks are never followed. then teer reviews again and says what the change did, e.g. "1 unit left the review by the proposed change: as at the base again".

**on a pull request** nothing is written. `p` and `P` make the hunks suggestions and flag the unit (`u` takes that back). on `:w` a suggested hunk is posted as a github suggestion on its lines when they're in the pr diff, so the author can commit it with one click; it replaces whole lines even when the change starts mid-line, and joins your note when that sits on the same lines. a hunk outside the diff, in another file, or past the 50 inline comments goes into the summary's "proposed changes" as a diff, and so does every suggestion when github refuses inline comments. hunks you never suggested stay out of the post.

**in the notes.** the notes `teer notes` prints and the units you send to your agent carry each proposed change not put in yet: what it answers, what it does, and each hunk as a diff. your agent is asked to put them in, or say why not. the `:w` sheet says `▎ change proposed: 2 hunks` under a unit with a note that has some.

## send to your agent

`s` on the ask tile sends what it says to an agent session running now in this repository: claude code, codex or pi. the agent there changes the code. only text goes this way; proposed hunks are put in with `p` and `P`.

**what is sent.** the ask tile's last answer with its question; with no question yet, the advice and its sources.

the message names the review and the unit (`file:lines`) and ends with "change the code to address this. keep it small and say what you changed, or why not." a tile with nothing yet sends nothing, and with the focus on the code `s` says to open the tile. on a pull request nothing is sent: `:w` posts the review.

**the picker.** the sessions running in this repository, most recently active first: agent, name, idle or busy, how long since active, its folder when not the root. the one that wrote the change is chosen first, else the one you chose last. `enter` sends, `esc` cancels; the bottom shows the start of the message.

**how it gets there.**

- **claude code**: teer reads the session registry in `~/.claude/sessions` and writes the message to the session's own messaging socket, with its key. the session sees "another claude session sent a message" and acts on it within its own permissions. this isn't a documented interface (protocol 1, claude code 2.1.x): when it fails, the message goes to your clipboard.
- **codex**: threads of this repository active in the last two hours get it through `codex queue`.
- **pi**: through teer's small pi extension, `~/.pi/agent/extensions/teer-inbox.ts`. with pi installed and the extension missing, the picker's last row installs it after a question; pi sessions started after that can be reached. it opens a private socket per session, registered with a random key; the message arrives as if typed, once the agent is done.

`CLAUDE_CONFIG_DIR`, `CODEX_HOME` and `PI_CODING_AGENT_DIR` are followed. a message is at most 32 kb. when it can't be sent, it goes to the clipboard with the reason.

## finish

`:w` opens one sheet that reads your decisions and offers one next step. `enter` does it; `j` `k` pick another.

| reviewing | state | `enter` | or |
| --- | --- | --- | --- |
| your changes | something flagged | send the flagged units to your agent | done: teer saves the review and leaves; commit anyway |
| your changes | all accepted | commit, with a message the agent drafts | |
| a branch | something flagged | send the flagged units to your agent | done |
| a branch | all accepted | done | |
| a pull request | something flagged | request changes: notes inline, plus a summary | comment only |
| a pull request | all accepted | approve | approve with a comment |

- with units still pending, the sheet says how many first, the step is "keep reviewing", and `n` goes to the first pending unit. the steps that end the review ask before they run.
- "send 4 flagged units to your agent" closes the sheet and does what `<space>M` does from the queue; the key works on the sheet too. it is not offered while your agent has a round, and after the last round one line says the rounds are done.
- under the steps the sheet lists the units with a note (`Notes · 2`), or nothing when no unit has one. a flagged unit without a note is counted in the first line only (`4 flagged · 12 accepted`).
- `i` edits the commit message or the review summary in your editor.
- `esc` or `q` closes it and does nothing.
- a commit or a post ends teer with one line saying what it did.

**commit** — teer commits exactly the files you reviewed, with your hooks and signing, and refuses when one changed since.

**post** — notes become inline comments where their line is in the pr diff; the rest go in the summary. teer checks the pr still has the head you reviewed, posts with `gh` only after `enter`, and opens the pr page if posting fails.

## the fix loop

flag what's wrong, say in the note what should change, then `<space>M`:

- it sends every flagged unit that is listed, with the focus on the tree or in the pane. in a visual selection: the flagged units of its rows.
- each unit goes with what teer found, your note and the proposed change.

what happens next:

1. a running claude code, codex or pi session in this repository gets them (see [send to your agent](#send-to-your-agent)). teer then waits, with the queue on screen and read-only (no deciding, no `:w`); the status line counts the flagged units it waits for. it reviews again once your files have been quiet for 5 seconds (`quiet_seconds` under `[fix_loop]`). `q` stops waiting.
2. with no session running here, teer opens claude code or codex in your terminal with the flagged units as its first message: with claude code, in a fork of the session that wrote the change when teer found one. when you leave the agent, teer reviews again at once. no key to press.
3. units whose code changed are pending again, on top of their level, with your note kept and marked "code changed since this note". the rest keep your decision.
4. the cursor lands on the first changed unit, and the bar says how many changed: "3 units changed by Claude Code".

on a note marked changed, `a` accepts and archives the note, `f` keeps the flag and edits it, `i` edits it without deciding. on a branch the agent doesn't have to commit: a branch review covers the branch's commits and whatever isn't committed yet.

**rounds** — the row of a unit you sent says `with your agent` while the agent works, then `check the fix` (the agent changed it) or `not fixed` (it left it). the bar shows the round. after `max_rounds` rounds under `[flow]` (default 3) teer sends nothing more.

**`:e`** reviews again now and keeps your decisions; on a pull request it fetches the head first, so a pushed fix shows up. **`:e!`** asks "Reset all 42 decisions? y/n", then reviews again with every unit pending, and decides afresh which ones are accepted for you.

pull requests have no fix loop: `<space>M` sends nothing, and `:w` posts the notes on the pr.

## the server

one process in the background holds the inbox and the reviews. an item is one change that waits for your judgment: the work of an agent in a worktree and branch, or a pull request. each item is your turn or their turn. the terminal screen, your editor, your agent and the command line are clients of the server, and show the same state.

**start and stop** — the first client starts the server when none runs: `teer` in a terminal, `teer ls`, an agent hook, `teer lsp`, `teer mcp`, the neovim plugin. `teer status` starts none. the server stays up when its clients leave. `teer kill-server` stops it; its state is on disk, and the next client starts it again. after an update of teer, the first client of the new version restarts it. `server.log` in the data folder says what it did.

**what puts an item in the inbox**

| | |
| --- | --- |
| an agent stops | its hook runs `teer notify` (see [agents](#agents)) |
| files change with no hook | for a worktree that has an item: teer reads the change again when the files were quiet for `quiet_seconds` |
| a review is requested from you · someone reviews your pull request | teer polls github through `gh`, at most one time per minute. it only reads. it needs a clone of the repository: one that an item of the inbox is in |
| you | `teer` in a repository, `:Teer` in neovim |

a change with nothing left to review leaves the inbox.

**prepared before you look** — the split and the levels need no model, so an item has them at once. the fast model describes the units when the change was quiet for `quiet_seconds`, with the agent you picked in setup. it waits until you open the item when every unit is routine, or with `when = "open"` under `[prepare]`.

**`teer ls`** — one row for each item: the turn, the kind (`agent work`, `review requested`, `review received`, `fix returned`), the place, the title, what waits.

```
yours   agent work        shop  your changes  1 close · 2 look · described 3 of 5 · fixed by the agent: 2
theirs  review requested  acme/shop#7  Pay once  2 flagged
```

**`teer status`** — `3 · 1 close · 1 fixed`: three items wait for you, one has a unit that needs a close look, one is a fix that came back. the first number is always the count of items. a part with 0 is left out. nothing is printed when no item waits. [`contrib/`](contrib/README.md) has it for tmux, starship, zsh and lualine.

**the notification** — one desktop notification when a turn comes to you (`osascript` on macos, `notify-send` on linux). turns that come together make one. an item notifies one time in two minutes. new work where only routine units wait does not notify.

**the fix that teer starts** — when an agent stops and the code shows a critical finding, teer tells that same session to fix it before you get the item.

- critical is: a removed function that is still called, or a security fact that needs a close look. `findings = "all"` under `[loop]` adds the statements the model rates high risk.
- with claude code, the stop hook gives the finding back and the session goes on. with codex, teer sends it to the running session (see [send to your agent](#send-to-your-agent)). when the session cannot be reached, the item comes to you.
- `max_rounds` (default 2) rounds at most. then the item comes to you, fixed or not. the same finding on the same code goes out one time only.
- it is visible: the row in `teer ls` says `fixed by the agent: 2`, and in the terminal screen each unit of the round says `check the fix` or `not fixed`. `teer ls --json` has the text the agent got (`auto_fix`).
- never for a pull request. `auto = "off"` under `[loop]` turns it off.

**turn a part off**

| | |
| --- | --- |
| the fix that teer starts | `auto = "off"` under `[loop]` |
| the model before you open an item | `when = "open"` under `[prepare]` |
| the notification | `TEER_NO_NOTIFY=1` |
| the github poll | `TEER_NO_GITHUB=1` |
| an agent hook | `teer setup`, then `d` on the hook and `enter` |
| the server for one terminal review | `TEER_NO_SERVER=1 teer`: the review works alone and saves itself |

the server reads the config, `TEER_NO_NOTIFY` and `TEER_NO_GITHUB` when it starts. set the two variables where your shell and your agent get them, then run `teer kill-server`.

## editors and agents

**neovim** — the plugin in [`nvim/`](nvim/README.md) makes neovim a review screen: `:Teer` puts the units of the change into the quickfix list, most critical first, and `:TeerAccept` `:TeerFlag` `:TeerNote` send your decisions. a decision in neovim shows in the terminal screen, and the other way. `:Teer inbox` is the inbox as a pop-up: what waits for you first, live, with keys to open, send and remove an item; `:TeerNextItem` opens the next item that waits.

**other editors** — `teer lsp` is a language server over stdio. run it with the repository as the workspace folder, for each file type.

| in teer | in the editor |
| --- | --- |
| a finding | a diagnostic on its lines |
| why a unit has its level, and what the agent says | hover |
| accept, flag, note, useful or not | code actions |
| a proposed hunk | a code action with an edit |
| level and state of a unit | a code lens: `close look`, `close look · flagged` |

in neovim without the plugin: `vim.lsp.config('teer', { cmd = { 'teer', 'lsp' }, root_markers = { '.git' } })`, then `vim.lsp.enable('teer')`.

**agents** — `teer mcp` is an mcp server over stdio. add it to claude code with `claude mcp add teer -- teer mcp`.

| tool | |
| --- | --- |
| `inbox` | the items, and whose turn each is |
| `review` | the findings of one item, by unit, with the lines |
| `flagged` | the units you flagged, with your notes: what the agent fixes |
| `answer` | the agent says what it did about one flagged unit |
| `request_review` | the agent is done: the turn goes to you |

an agent cannot accept or unflag a unit, write a note, or write a file through teer.

## notes

`i` writes or edits the note of a unit any time, and `d` deletes it after a question. a note shows under its unit, and the `:w` sheet lists the units with a note.

`teer notes` prints the same markdown for any agent: each note with its file, lines and diff. a note stays when its code changes, marked as such until you act on it.

## keys

keys follow neovim, and a key does the same on every screen. a prefix (`g`, `]`, `[`, `z`, `<space>`) waits `timeoutlen` milliseconds (default 1000) for the next key and lists what can follow. digits before a key are a count (`3a`, `5j`); `esc` drops one. `:` opens a command line for `:w`, `:e`, `:e!` and `:q`.

| keys | action id | does |
| --- | --- | --- |
| `j` `<down>` | `move.down` | move down |
| `k` `<up>` | `move.up` | move up |
| `gg` `<home>` | `move.first` | first unit (in the queue: first file) |
| `G` `<end>` | `move.last` | last unit (in the queue: last file) |
| `n` | `move.next_pending` | next pending unit |
| `N` | `move.prev_pending` | previous pending unit |
| `]c` | `move.next_hunk` | next hunk |
| `[c` | `move.prev_hunk` | previous hunk |
| `]f` | `move.next_file` | next file |
| `[f` | `move.prev_file` | previous file |
| `]]` | `move.next_unit` | next unit |
| `[[` | `move.prev_unit` | previous unit |
| `<tab>` `gt` | `move.next_tile` | next tile |
| `<s-tab>` `gT` | `move.prev_tile` | previous tile |
| `<c-d>` | `scroll.half_down` | scroll half a page down |
| `<c-u>` | `scroll.half_up` | scroll half a page up |
| `<pagedown>` | `scroll.page_down` | scroll a page down |
| `<pageup>` | `scroll.page_up` | scroll a page up |
| `/` | `find.unit` | find a unit by file or name |
| `a` | `decide.accept` | accept the unit the bar is on |
| `f` | `decide.flag` | flag the unit the bar is on |
| `i` | `note.edit` | edit the note |
| `V` | `visual.start` | select files |
| `u` | `history.undo` | undo the last decision |
| `l` `<cr>` | `view.open` | into the code (on a directory: open or fold it; on the ask tile: ask the first question offered) |
| `h` `<esc>` | `view.back` | back (on the tree: fold a directory, or go up to it) |
| `K` | `ask.open` | ask about the unit |
| `gf` | `goto.editor` | open in the editor |
| `za` | `toggle.auto_accepted` | show units accepted for you |
| `zp` | `toggle.severity` | severity listed: all, medium+, high |
| `zf` | `toggle.flagged` | list only the flagged units |
| `zc` | `toggle.proposed` | list only the units with a proposed change |
| `zz` | `toggle.zoom` | zoom what has the focus |
| `<space>e` | `tool.fix` | propose a change: the agent writes it, teer checks it (teer also asks when you flag a unit, see [proposed changes](#proposed-changes)) |
| `p` | `fix.apply` | put the first open proposed hunk into the code |
| `P` | `fix.apply_all` | put every proposed hunk into the code |
| `s` | `send.session` | send the tile's result to an agent session |
| `<space>s` | `tool.settings` | settings |
| `<space>M` | `send.flagged` | send what is flagged to your agent to fix |
| `:w` | `finish.open` | finish |
| `:e` | `review.rerun` | re-run, decisions kept |
| `:e!` | `review.reset` | re-run and reset every decision |
| `q` `:q` | `view.close` | back to the files; there, quit |
| `?` | `help.open` | keys |
| `d` | `note.delete` | delete the note |
| `+` | `mark.useful` | mark the finding useful (again: take the mark off; `2+`: the unit's second finding) |
| `-` | `mark.not_useful` | mark the finding not useful |

most keys work with the focus on the tree and in the pane alike. the tile keys and `zz` are the pane's, `V` the tree's. `?` shows one list of keys, each with what it does where the focus is, as you bound them, and only the ones that do something right now: no undo with nothing to undo, no `p` without a proposed hunk, no tile keys with no tile open, nothing that needs an agent without one. its last line counts the rest (`? again: 6 keys that do nothing now`): `?` again lists them under "not now", each with why. any other key closes the help. the table above is the whole list.

typing a note, a question or a message, `enter` saves, `esc` cancels and `<c-u>` clears the line. a yes/no question takes `y` or `enter` for yes, any other key for no. `<c-c>` quits from anywhere, saved.

**rebinding** — `[keys]` in the config takes an action id and a key, or a list of keys, in neovim notation: `<cr>` enter, `<esc>`, `<tab>`, `<s-tab>`, `<space>`, `<bs>`, `<up>` `<down>` `<left>` `<right>`, `<home>` `<end>` `<pageup>` `<pagedown>`, `<c-x>` ctrl, `<a-x>` alt, `<lt>` for `<`, and `:cmd` for a command. keys you bind replace the action's own; a key another action had by default is taken from it, with a warning. an unknown action id is warned about and skipped. teer refuses a key bound twice, or one that starts another (`g` can't be bound while `gg` is).

```toml
timeoutlen = 500

[keys]
"goto.editor" = ["gf", "e"]       # a list keeps gf
"history.undo" = "U"              # u no longer undoes
```

## config

`~/.config/teer/config.toml`. a bad value stops teer at start and says why.

```toml
theme = "light"
editor = "code --wait --goto {file}:{line}"
auto_accept = "none"

[keys]
"goto.editor" = ["gf", "e"]
```

| key | default | |
| --- | --- | --- |
| `provider` | set by setup | `claude` or `codex` |
| `prepare_model` | per agent | the fast model; `default` is the cli's own |
| `prepare_effort` | `low` | how hard the model thinks |
| `editor` | `nvim +{line} {file}` | what `gf` runs, and `i` on the `:w` sheet; `{file}` and `{line}` are filled in |
| `theme` | `dark` | `dark`, `light` or `mono` (`NO_COLOR` means mono) |
| `auto_accept` | `no_behavior_change` | accept units with no behavior change for you, or `none` |
| `languages` | all six | which ones are split into functions |
| `concurrency` | `4` | agent requests at once |
| `large_review` | `150` | above this many units, a file is described when you reach it |
| `dive_web` | `true` | the advice and `K` may search the web, after asking once; never for a pr |
| `timeoutlen` | `1000` | milliseconds a prefix waits for the next key |
| `[fix_loop]` | | `quiet_seconds` (`5`): how long the files must be quiet before teer reviews again after `<space>M`, and before the server reads a change again and lets the model describe it |
| `[flow]` | | `max_rounds` (`3`): fix rounds before teer sends the agent nothing more |
| `[propose]` | | `auto` (`true`): teer asks for a proposed change when you flag a unit or write a note on it; `false`: only `<space>e` asks |
| `[prepare]` | | `when` (`quiet`): the server lets the model describe an item when its change is quiet; `open`: when you open the item |
| `[loop]` | | the fix that teer starts, see [the server](#the-server). `auto` (`critical`) or `off` · `max_rounds` (`2`) · `findings` (`facts`): only what the code shows goes back; `all`: the model's high-risk statements too |
| `[keys]` | | `"action.id" = "key"` or a list, see [keys](#keys) |

**editors** — a gui editor needs its wait flag, or commit messages and review text come back unedited; `gf` then waits until you close the tab:

```toml
editor = "code --wait --goto {file}:{line}"   # vs code
editor = "idea --wait --line {line} {file}"   # intellij
editor = "zed --wait {file}:{line}"           # zed
```

**elsewhere** — `TEER_CONFIG` moves the config, `TEER_DATA_DIR` the data (default `~/.local/share/teer`), `TEER_GH` names another `gh`. `TEER_NO_SERVER=1`, `TEER_NO_NOTIFY=1` and `TEER_NO_GITHUB=1` turn a part of [the server](#the-server) off. the server reads the config when it starts: after a change of `[prepare]` or `[loop]`, run `teer kill-server`.

## safety

- **the agent only reads.** claude code runs without shell or write tools, codex in its read-only sandbox. only the advice and `K` may search the web, and only after you allow it.
- **messages go only where you send them.** `s` sends a tile's text to the session you pick, on this machine, and nowhere else; the message names its session, so a session that took over another's process drops it. one message goes without you: a critical finding, to the session that stopped (see [the server](#the-server)). `auto = "off"` under `[loop]` stops it.
- **the server is yours alone.** its socket is in your data folder, with access for your user only. it listens on no network port.
- **the server works without you in three places.** it reads the changes of the worktrees in the inbox, it lets your agent describe them, and it reads your github notifications through `gh`. each has a switch (see [the server](#the-server)).
- **hooks are shown first.** `teer setup` writes a hook into an agent's own config only after it showed the text, and keeps a copy of the file.
- **an agent cannot approve its work.** through `teer mcp` an agent reads the review and what you flagged, and says what it did. it cannot accept a unit.
- **teer writes only what you put in.** a proposed change is text the agent answered with, also when teer asked for it by itself. teer writes it to your working tree only on `p` or `P` and your `y`, only files inside the repository (never `.git`, never through a symlink), all of them or none, and never for a pull request.
- **the fix loop is your agent.** `<space>M` opens claude code or codex in your terminal as if you had started it, with its usual permissions. never for a pull request.
- **pull requests are untrusted.** their own checkout, no web, and the repo's agent instructions (`CLAUDE.md`, `AGENTS.md`, skills, settings) aren't loaded.
- **git runs nothing of the repo's.** hooks, fsmonitor and lfs filters are off for every git command teer runs, except the commit you confirm.
- **security rules are yours.** `security.toml` is read from teer's config folder, never from the repository under review, so a pull request can't switch off its own checks. facts only ever raise a level.
- **nothing is posted without you.** github sees a review only after `enter` on the `:w` sheet. the github poll only reads.
- **what leaves your machine** is the changed code, plus what the agent reads in the repo to answer you. reviews and `teer.log` stay in `~/.local/share/teer`.

## limits

- codex's read-only sandbox can read the whole disk, not only the repo. for untrusted prs, prefer claude code.
- the small default model can miss a change; `prepare_model = "sonnet"` trades a little speed for depth.
- inline pr comments are placed with teer's own diff. when github rejects a line, teer posts the summary only.
- web search is told to send generic queries only; teer doesn't filter them.
- security facts come from a catalog of names per language (php, typescript/javascript, go; rust and python get secrets, packages, ci and config only). a check done somewhere else (middleware, a voter elsewhere) can show as gone.
- the server reads its config and its variables only when it starts.
- pi has no stop hook, and an agent with no hook is seen only in a worktree that has an item already.
- no screen shows the text of the fix that teer starts: it is in `teer ls --json` and in `server.log`.
- sending to claude code uses its local messaging socket, which isn't documented and may change with an update; the clipboard is the fallback. codex picks a queued message up when the thread next takes input; that a running codex tui does so on its own isn't confirmed.
