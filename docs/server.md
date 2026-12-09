# The teer server

One background process per user holds the inbox (the changes that wait for
a judgment) and their reviews. Everything else is a client: the Neovim
plugin (the review screen), `teer lsp`, the command line. This
file is the contract between the server and the code around it. The code
is `src/proto.rs` (messages), `src/server/` (server), `src/client.rs`
(client library).

## Lifecycle

- The first client starts the server when none runs: it runs
  `teer server --detach` (own process group, no stdio) and connects when
  the socket is there. It waits at most 15 seconds. `Blocking::connect`
  and `Client::connect` do this; `Blocking::attach` never starts one.
- These start the server: plain `teer`, `teer ls`, `teer lsp`, the Neovim
  plugin.
- The server gets the environment of the client that starts it.
- The server stays up when its clients leave. `teer kill-server`, SIGTERM
  or SIGINT stops it. With `--detach` it ignores SIGHUP.
- One server per data dir: the server makes `server.pid` with
  create-new. It replaces a pid file of a process that stopped.
- A connection begins with `hello`. When the client's `version`
  (`PROTOCOL_VERSION`, now 1) or `build` (the crate version) is not the
  server's, the server answers `bye` with reason `restart` and stops. The
  client waits until the socket is gone, starts the server of its own
  build, and connects again. The state is on disk, so the user loses no
  data.
- The server disconnects a client that sends no `hello` in 5 seconds.
- `teer server` without `--detach` runs in the foreground and also writes
  its log lines to stderr.

## State on disk

All in the teer data dir (`$TEER_DATA_DIR`, else `$XDG_DATA_HOME/teer`,
else `~/.local/share/teer`); `server::store::Paths` names the first four. The
server makes the data dir the user's alone (mode 0700) when it starts.

| File | What |
| --- | --- |
| `server.sock` | The Unix socket, mode 0600. When the path is longer than 88 bytes: `<temp dir>/teer-<hash of the data dir>/sock`; that folder is the user's alone (mode 0700), and a client refuses a folder that is not |
| `server.pid` | The pid of the server that runs |
| `server.log` | Start, stop, each event, each failure |
| `inbox.json` | The items, the source of each review, and the user's comments. The server writes it on each change |
| `reviews/…` | The reviews, saved by `review::store` (decisions, notes, undo history, fix rounds) |
| `useful.jsonl` | One line per useful / not useful mark (`src/useful.rs`) |

After a restart, the server builds a review again from git when it needs
the review. The decisions come back from `reviews/`.

### Another teer and the review's file

`teer --json` builds a review by itself and saves the review's file, with
no server. There is no lock on a review. The rule that keeps the two
apart:

- Before each change, each read (`review`, `read`, `subscribe`) and each
  build, the server compares the review's file with the one it saved
  last (time and length). When another teer saved since, the server
  takes that state in first (decisions, notes, undo history, fix
  rounds), then makes its change.

## Protocol

JSON lines over the Unix socket: one message per line. Field names are as
below. A message does not include an optional field that has no value.

### Client to server

Every connection starts with one `hello`:

```json
{"type":"hello","version":1,"build":"0.8.0","client":"nvim"}
```

`client` is `lsp`, `nvim` or `cli`.

An action. `id` is the client's own number; the answer names it. `item` is
an item id, `unit` a unit id:

```json
{"type":"action","id":2,"action":{"name":"comment","item":"dce9fe6ee4a9","file":"pay.py","line":4,"text":"round it to cents","code":"return amount * 2"}}
```

| `name` | Other fields | What it does |
| --- | --- | --- |
| `open` | `target` | Add a change, or read it again. `target` is `{"kind":"repo","path":"/dir","base":"main"}` (`base` optional) or `{"kind":"pr","url":"https://github.com/o/r/pull/7","repo":"/clone"}` (`repo` optional). Answers with the item id. No turn changes |
| `close` | `item` | Take the item out of the inbox. Its saved review stays |
| `note` | `item`, `unit`, `text` | Set the note; without `text`, delete it |
| `useful` | `item`, `unit`, `finding`, `useful` | Mark a finding useful (`true`) or not useful (`false`); without `useful`, take the mark off. `finding` is its index in the unit's `findings` |
| `comment` | `item`, `file`, `line`, `text`, `code` | Write the user's comment on line `line` (1-based, new code) of `file` (relative to the review's `root`); without `text`, delete the one there. One comment for each line. `code` is the text of the line. Kept with the item until `finish` |
| `finish` | `item`, `how`, `message` | End the review: see "Finish" below. `how` is `approve`, `request_changes`, `comment`, `send` or `commit`; `message` is the commit message. Runs beside the connection, as `propose` does |
| `draft` | `item` | Write a commit message for the item's change: the `done` carries it as `text`. Runs beside the connection |
| `applied` | `item`, `unit`, `hunks` | The client put proposed hunks into the files itself (an editor's own edit): the server marks them `applied` and reads the change again. The server writes no file. Without `hunks`: each open one |
| `propose` | `item`, `unit` | Ask the agent for a proposed change. Runs beside the connection; the answer comes when the agent completes its work |
| `subscribe` | `item` | Follow this item's review: the server sends a `state` with `review`, then `review` updates. Without `item`: the inbox alone again. A client that follows the item already gets the `state` again, and `Change::Opened` is not told a second time |
| `editor` | `item`, `address` | An editor says where it listens (Neovim's `v:servername`) for the item it has open: the item's `editor`. Without `address`, or with an empty one, it takes that back. Kept for the connection: it goes when the connection ends, and it is not saved |
| `shutdown` | | Stop the server |

Only the language server sends `note`.

#### Finish

`finish` on a pull request (`how` is `approve`, `request_changes` or
`comment`) posts the review to GitHub with `approve::post`, the head
checked again first:

- The verdict is the one in `how`. A second approval of the same head
  is an error. `request_changes` and `comment` with no content
  (no comment and no note) are an error.
- Each comment is an inline comment on its line when the diff of the pull
  request shows that line (`approve::right_hunks`), and there is room
  (50 inline comments). The others are lines of the summary:
  `- pay.py:99: text`.
- Unit notes go into the review as before (`approve::plan`). No action
  sets a hunk to `suggested` now, so the review has no suggestions.
- When GitHub refuses the inline comments, the summary goes alone, with
  each comment in it.

The `message` of `done` gives the result of the post (`Changes requested on PR #7
on GitHub.`). Then the item leaves the inbox, with its comments. When
`gh` fails, the answer is the error, nothing changes, and the server
opens the page of the pull request.

`finish` with `send`, on a local change:

1. No comment answers `there is no comment to send: write one with
   :TeerComment`.
2. The server writes the message (`notes::comments_prompt`: each comment
   with its file, line and the code of the line) and gives it to the agent
   session that runs in the worktree (`pick::sessions_in`: the one that
   was active last), with `src/send/`.
3. The comments leave the item, whether a session took the message or
   not. When none did, the `done` carries the message as `text`, and its
   `message` says why (`No agent session took 1 comment (no agent session
   runs in this repository).`).

`finish` with `commit`, on a local change: `commit::check_anyway` (HEAD
and each reviewed file are still what the review has), then
`commit::run_commit` with `message`: `git add` and `git commit` for the
files of the review only, with the user's own git. Then the change is
read again; with nothing left, the item leaves the inbox. A failure
answers with what git said.

`send` and `commit` on a pull request, and a verdict on a local change,
are errors.

An event from the tree watch, the only sender of events:

```json
{"type":"event","id":1,"event":{"name":"tree_quiet","repo":"/work/repo"}}
```

| `name` | Other fields | What the server does |
| --- | --- | --- |
| `tree_quiet` | `repo` | Build the review, with no agent |

Rules for events:

- The key of an item is repository + worktree + branch, or the pull
  request.
  An event on a change that has an item updates that item.
- No action sets an item's turn to `theirs` any more: `turn` is `yours`,
  and no fix round begins.
- Events and opens of different items run beside each other; those of
  one item run one at a time. If the user makes a decision while the
  server builds the review, the new review includes the decision.
- When the change has nothing to review (a clean tree on the default
  branch), the answer has no `item`, and an item of that change leaves
  the inbox.
- A pull request needs a clone: `repo`, else the repository of an item
  the inbox has whose remote matches. With none, or when the fetch fails,
  the server still makes the item, and its `problem` gives the reason
  for the missing review.

### Server to client

The full state, after `hello`, after `subscribe`, and when a slow client
fell behind:

```json
{"type":"state","protocol":1,"build":"0.8.0","items":[{"id":"dce9fe6ee4a9","kind":"agent_work","key":{"by":"change","repo":"/work/repo","worktree":"/work/repo","branch":"feat/pay"},"title":"your changes","repo":"/work/repo","branch":"feat/pay","turn":"yours","counts":{"units":2,"close":0,"look":2,"routine":0,"accepted":0,"flagged":0,"described":0,"skipped":0},"prepared":"levels","fix_rounds":0,"agent":{"agent":"claude","session_id":"s1","cwd":"/work/repo"},"updated_at":"2026-12-04T14:58:06.933834Z"}],"review":{"item":"dce9fe6ee4a9","root":"/work/repo","base":"d680ce5d0db3b053ad488f4b423cd230c717062f","head":"WORKTREE","title":"your changes","units":[{"id":"pay.py::pay","file":"pay.py","symbol":"pay","kind":"function","status":"changed","old_range":{"start":1,"end":2},"new_range":{"start":3,"end":5},"level":"look","reasons":[],"decision":"pending","auto_accepted":false,"findings":[],"prep":"not_requested","changed":[{"start":4,"end":5}]}],"revision":3}}
```

Item fields:

| Field | Values |
| --- | --- |
| `kind` | `agent_work` (a local change), `review_requested` (a pull request) |
| `key` | `{"by":"change","repo","worktree","branch"}` or `{"by":"pr","host","owner","repo","number"}` |
| `repo` | The location of the code: the worktree, or teer's checkout of the pull request |
| `pr` | `{"url","owner","repo","number"}`, on a pull request |
| `turn` | `yours`, `theirs` |
| `counts` | `units` (all), `accepted`, `flagged`, and the units that still wait by level: `close`, `look`, `routine`. `described`: units the model described (`prep` is `ready`); `skipped`: units the model is not asked about |
| `prepared` | `levels` (split and levels set, no model yet), `running`, `ready`, `failed` |
| `fix_rounds` | The number of fix rounds. No action starts a fix round now |
| `agent` | `{"agent","session_id","cwd"}`. No event sets it now |
| `problem` | Why the item has no review |
| `sent` | The destination of the last fix round, in words. No action sets it now |
| `editor` | The address of the editor that has the item open (action `editor`): the editor that registered last, while it has a connection |
| `updated_at` | When an event changed the item last |

Items come sorted: your turn first, then the newest first.

Review fields: `item`, `root` (the directory the units' files are in),
`base` (the commit that is the reference for the change), `head` (a commit, or
`WORKTREE`), `title`, `units`, `revision`, `comments` (the
user's comments, by file and line: `{"file","line","text","code"}`; left
out when there is none).

`revision` is a number that grows with each change of the item's review
while the server runs. Of two states of one item, the one with the higher
number is the newer: a client with two connections drops the older one.
It starts again when the server does.

Unit fields (`review.units`, most critical first):

| Field | Values |
| --- | --- |
| `file` | Relative to `review.root` |
| `kind` | `function`, `method`, `class`, `module`, `file` |
| `status` | `added`, `removed`, `changed`, `no behavior change` |
| `old_range`, `new_range` | `{"start","end"}`, 1-based, both included |
| `level` | `close`, `look`, `routine`, `same` |
| `reasons` | Why the unit is at its level |
| `decision` | `pending`, `accepted`, `flagged`; `auto_accepted` says teer accepted it |
| `summary` | One line from the model, when prepared |
| `findings` | `{"source","statement","marker","risk","lines":[{"side":"new","line":4}],"useful"}`. `source` is `statement`, `expensive to undo` or `not mentioned`; `marker` is `added`, `changed`, `removed` (empty when it is no statement); `risk` is `low`, `medium`, `high`; `useful` is the user's mark, left out when there is none |
| `note` | `{"text","stale"}`; `stale`: the code changed since |
| `proposal` | `{"summary","hunks":[{"file","lines","old","new","why","state"}]}`; `state` is `proposed` or `applied`. No action sets `suggested` now |
| `prep` | `not_requested`, `pending`, `ready`, `unavailable`, `skipped` |
| `fix` | `sent`, `fixed`, `not_fixed`, for a unit of the last fix round |
| `test` | `true` when the unit is test code, found from its path or its Rust test module (`units::whole::is_test_unit`). A client leaves it out of the list. Left out when it is not |
| `changed` | `[{"start","end"}]`: the lines of the new file the change added or changed inside the unit, as runs. A change that only removed lines: the line after the first removal. Left out when the new file has none |

One change:

```json
{"type":"update","update":{"change":"item","item":{"id":"dce9fe6ee4a9","kind":"agent_work","…":"…"}}}
{"type":"update","update":{"change":"review","review":{"item":"dce9fe6ee4a9","…":"…"}}}
{"type":"update","update":{"change":"removed","item":"dce9fe6ee4a9"}}
```

`item` carries the whole item, `review` the whole review of the item the
client follows. Each client gets `item` and `removed` updates; `review`
only after `subscribe`.

The order: a change of a review sends the `item` update (new counts)
first and the `review` update after it. A client that reads the item
alone can see the new counts before it has the review they count; both
are there when the `done` of the action comes.

The answer to an action or an event. `item` is the item it made or
changed. The updates the request caused come before its `done`:

```json
{"type":"done","for":2,"item":"dce9fe6ee4a9"}
{"type":"error","for":3,"message":"there is no comment to send: write one with :TeerComment"}
```

`done` can have a `message`: what the server says to the user about the
action. `finish` sets it. `done` can have a `text` too: text for the user
to keep. `draft` sets it (the commit message), and `finish` with `send`
when no agent session took the message:

```json
{"type":"done","for":4,"item":"dce9fe6ee4a9","message":"Sent 2 comments to Codex session 019a1b2c. Run :Teer again when the agent is done."}
```

An `error` without `for` is a line the server could not read.

The server leaves. `reason` is `restart` (the client's build differs) or
`shutdown`:

```json
{"type":"bye","reason":"shutdown","message":"the server stops"}
```

## The parts around the inbox

The server starts two tasks, each a module of `src/server/`. Each
reaches the server only through `ServerHandle`.

### The tree watch (`watch.rs`)

For each working tree that has an item, the watch sees when its files
changed and then stayed the same for `fix_loop.quiet_seconds`. Then it
emits `tree_quiet`. This brings an open review up to date when the agent
changed the files. A tree with no item has no watch: the first item
comes from a client. A pull request's item has no watch.

### The model part of prepare (`prepare.rs`)

The split into units and the levels need no model: they are there when
the item arrives. The model's statements wait:

- `[prepare] when = "open"` (the default): until a client opens the item
  (`subscribe`). The server asks the model nothing for an item that no
  client opened.
- `[prepare] when = "quiet"`: until the change stayed the same for
  `fix_loop.quiet_seconds`, also with no client on it.
- In the two modes, the model describes an item immediately when a
  client opens it.

What keeps the cost down: no model without `provider` in the config
(`teer setup`), one run per item, `concurrency` model calls at a time
over all items, no run for an item whose units are all routine until a
client opens it, and the server stops a run when its code changes.
`Item.prepared` says how far the item is.

## Client library (`src/client.rs`)

```rust
pub struct Endpoint { pub paths: Paths, pub program: PathBuf }
impl Endpoint { pub fn user() -> Result<Endpoint> }

// On the calling thread: the command line, `teer lsp`.
impl Blocking {
    pub fn connect(ep: &Endpoint, kind: ClientKind) -> Result<Blocking>;        // starts the server
    pub fn attach(ep: &Endpoint, kind: ClientKind) -> Result<Option<Blocking>>; // only when one runs
    pub fn state(&self) -> &State;
    pub fn said(&self) -> Option<&str>;
    pub fn act(&mut self, action: Action) -> Result<Option<String>>;
    pub fn emit(&mut self, event: Event) -> Result<Option<String>>;
    pub fn recv(&mut self) -> Result<Message>;
}

// Async: a client that waits on other things too. Only the tests use it now.
impl Client {
    pub async fn connect(ep: &Endpoint, kind: ClientKind) -> Result<Client>;
    pub fn state(&self) -> &State;
    pub fn said(&self) -> Option<&str>;
    pub async fn act(&mut self, action: Action) -> Result<Option<String>>;
    pub async fn emit(&mut self, event: Event) -> Result<Option<String>>;
    pub async fn recv(&mut self) -> Result<Message>; // safe in select!
}

pub fn kill_server(ep: &Endpoint) -> Result<bool>;
```

`state()` is a copy the client keeps current from each message it reads
(`State::take`). After `act` returns, it has what the action changed.
After `act(Action::Subscribe { item })`, `state().review` is that review.
`said()` is the `message` of the answer to the last `act` or `emit`
(`None` when the server said nothing, and after an error).

A client that is not Rust (the Neovim plugin) gets the socket and what to
say in `hello` from `teer server --print-socket --json`.

## `ServerHandle` (`src/server/mod.rs`)

What the modules inside the server get. They never edit `server/mod.rs`.

```rust
#[derive(Clone)]
pub struct ServerHandle(/* … */);

impl ServerHandle {
    pub fn paths(&self) -> &Paths;                    // the data dir
    pub fn config(&self) -> &Config;
    pub fn config_for(&self, item: &str) -> Config;
    pub fn set_config_file(&self, path: PathBuf);
    pub fn set_tools(&self, tools: approve::Tools);
    pub fn log(&self, msg: &str);

    // Read a snapshot.
    pub fn items(&self) -> Vec<proto::Item>;
    pub fn item(&self, id: &str) -> Option<proto::Item>;
    pub async fn review(&self, item: &str) -> Result<proto::ReviewState>;
    pub async fn read<R>(&self, item: &str, f: impl FnOnce(&Review) -> R) -> Result<R>;

    // Change.
    pub async fn emit(&self, event: proto::Event) -> Result<Option<String>>;
    pub async fn apply(&self, action: proto::Action) -> Result<Option<String>>;
    pub async fn change<R>(&self, item: &str, f: impl FnOnce(&mut Review) -> R) -> Result<R>;
    pub fn set_prepared(&self, item: &str, prepared: proto::Prepared) -> Result<()>;

    // Follow.
    pub fn subscribe(&self) -> tokio::sync::broadcast::Receiver<Change>;
    pub async fn stopped(&self);
    pub fn shutdown(&self);
}

pub enum Change {
    Item(String),     // new or changed
    Review(String),   // its review changed
    Removed(String),  // left the inbox
    Opened(String),   // a client subscribed to its review
    Prepared(String), // set_prepared(item, Prepared::Ready)
    Closed(String),   // a client stopped following its review
}
```

- `read` and `change` work on the engine's `review::model::Review`.
  `change` sets the levels again, saves the review, updates the item's
  counts and sends the review to each client that follows it. `review`,
  `read` and `change` build the review first when the server does not
  hold it.
- `Change` carries item ids. A receiver that gets `Lagged` reads
  `items()` again.
- The server tells `Change::Closed(item)` one time each time a client that followed
  the item follows another, follows none, or leaves. Other clients can
  still follow it. A `Change` does not say which client caused it.
- `config_for(item)` is the config for the item's repository (see
  Config).
- `set_tools` names the programs `finish` posts a pull request's review
  with (`gh`, the page opener); tests give stand-ins. `set_config_file`
  names the user's config file; `teer server` calls it once.
- `apply(Action::Editor { .. })` answers an error: an editor registers
  over its own connection. `apply` gives no `message`.
- The server calls `watch::spawn` and `prepare::spawn`
  once at start, each with a clone of the handle. A module's task ends on `handle.stopped()`.

## Config (`src/config.rs`)

What the server reads from `~/.config/teer/config.toml`, with the
defaults:

```toml
provider = "claude"   # set by `teer setup`. Not set: no model describes the items
concurrency = 4       # model calls at a time, over all items
auto_accept = "no_behavior_change"

[prepare]
when = "open"         # open | quiet           -> cfg.prepare.when (PrepareWhen)

[fix_loop]
quiet_seconds = 5     # "quiet" means this     -> cfg.fix_loop.quiet()
```

The server reads the config once, at start: `ServerHandle::config()`.
`teer kill-server` makes the next client start a server with the config
as it is then.

`[fix_loop] quiet_seconds` is one value for two waits: the tree watch and
`[prepare] when = "quiet"`.

### Per repository

The user's config file can hold a table per repository. Its keys lie
over the rest of the file for the items of that repository:

```toml
concurrency = 2

[repo."/work/shop"]           # a change: the worktree, or the main worktree
concurrency = 6

[repo."acme/shop".prepare]    # a pull request: owner/repo
when = "open"
```

`ServerHandle::config_for(item)` gives that config. It reads the file
again on each call. An item whose repository has no table gets
`config()`, the config of the start. Write a path as git reports it
(absolute, symlinks resolved). teer reads only the user's file, and not a
file in the repository: a pull request must not set what teer does with
it.

No module calls `config_for` yet. `prepare.rs` and `watch.rs` read
`config()`, so a `[repo."…"]` table changes nothing
today.

## Environment

| Variable | What |
| --- | --- |
| `TEER_DATA_DIR` | The data dir. One server per data dir |
| `TEER_CONFIG` | The config file |
| `TEER_GH` | The `gh` program that teer runs (the list of pull requests, a posted review), in place of `gh` on `PATH` |

The server reads `TEER_GH` when it starts, from the
environment of the client that started it. Set them where that client runs, then `teer kill-server`.

## Commands (`src/cli.rs`)

`teer --help` lists each command but `help`.

| Command | What |
| --- | --- |
| `teer` | What `teer ls` prints, then one line: the review screen is `:Teer` in Neovim |
| `teer --json [--base REF] [--no-agent] [URL]` | Build the review of the change (or of a pull request), print it as JSON. No server |
| `teer setup` | Ask for the agent and its fast model, line by line. See "`teer setup`" |
| `teer prs [--json]` | The open pull requests of the repository that ask for the user's review, from `gh` (`src/pick.rs`). No server |
| `teer changes [--json]` | The local changes of the repository: each worktree with uncommitted files or a branch its base does not have, and the agent that runs there (`src/pick.rs`). No server |
| `teer notes [URL]` | The notes of the last review as Markdown |
| `teer server [--detach]` | Run the server |
| `teer server --print-socket` | Print the path of the socket the server listens on (the rule in "State on disk") and start nothing. For a plugin or a script. With `--json`: `{"socket":"/…/server.sock","build":"0.8.0","protocol":1}`, what a client that is not Rust puts into its `hello` |
| `teer kill-server` | Stop it; prints `teer: no server runs` when none does |
| `teer ls [--json]` | The inbox as rows, or the items as JSON (each whole item, as in `state`). Starts the server |
| `teer lsp` | The language server over stdio (`src/lsp/`) |
| `teer useful [--json]` | The numbers of the useful / not useful marks |

### `teer setup`

Plain questions on stdin and stdout, each with its default in brackets
(an empty line takes it):

1. What it finds of `git` and of `gh` (installed, logged in).
2. The agent: Claude Code or Codex, by number.
3. The fast model: a number of the list, or a model's name.
4. A test answer from that model. When none comes, it asks before it
   saves.
5. Setup saves the selection to the config (`provider`,
   `prepare_model`). All other settings stay.
6. When pi is installed without teer's extension: whether to add it
   (`send::pi::install`), so teer can send to a pi session.
7. Neovim (`src/nvim.rs`): it says what it would write, and asks. The
   plugin's files are in the binary; they go to `nvim` in the data
   directory, with the build in `VERSION`. Then one of: a new file
   `lua/plugins/teer.lua` in Neovim's config (lazy.nvim that reads
   `plugins`), a link in Neovim's package folder (no lazy.nvim), or only
   the line to add. Setup does not change a file that exists.
   `teer server --print-socket` writes the files again when `VERSION` is
   not this build (`nvim::refresh`).

Input that ends before step 5 saves nothing.

### `teer ls`

A row is one item: the turn, the kind, the place (the worktree's folder,
or `owner/repo#7`), the title, then what waits, parts joined by ` · `:

```
yours   agent work        shop  your changes  1 close · 2 look · described 3 of 5 · fixed by the agent: 2
theirs  review requested  acme/shop#7  Pay once  2 flagged
yours   review requested  acme/other#3  acme/other#3  teer knows no clone of acme/other: open the pull request from inside one
```

- What waits: the pending units by level, else `N flagged`, else `all
  decided`. An item with a `problem` shows the problem in its place, and
  no prepared part.
- The prepare status: `levels only` (`prepared` is `levels`),
  `described 3 of 5` (`running`: `counts.described` of `counts.units`
  less `counts.skipped`), `not described` (`failed`), nothing when
  `ready`.
- `fixed by the agent: N` when `fix_rounds` is not 0.
- With no item: `The inbox is empty.`

## Owners

One task owns one file or directory.

| File | What | Entry point the rest calls |
| --- | --- | --- |
| `src/lsp/` | Language server over stdio | `pub fn run() -> anyhow::Result<()>` |
| `src/setup.rs` | `teer setup` | `pub async fn run(path, nvim, input, out) -> Result<bool>` |
| `src/nvim.rs` | The Neovim plugin in the binary, and how setup adds it | `write`, `refresh`, `way`, `add` |
| `src/server/watch.rs` | Tree watch per working tree, emits `tree_quiet` | `pub fn spawn(handle: ServerHandle)` |
| `src/server/prepare.rs` | When the model part of prepare runs; `set_prepared` | `pub fn spawn(handle: ServerHandle)` |
| `nvim/` | The Neovim plugin (`nvim/README.md`) | |

## Not done

- A `[repo."…"]` table changes nothing: no module calls `config_for`.
- `finish` on a pull request posts the summary teer writes: a client
  can't give the summary text.
- The model still describes the units a client hides (routine units and
  test code), when the review is not large.
- The engine still has decisions, turns and fix rounds
  (`review::model`, `Item.turn`, `counts.accepted`): no action sets them
  any more, and a client shows none of them.
- A comment keeps its line number when the file changes above it. It
  has the text of its line (`code`) for the reader.
- The Neovim plugin sends `editor`, but no client reads `Item.editor`.
- No action sets a proposed hunk to `suggested`. A review that teer posts
  has no GitHub suggestions.
- No event sets `Item.agent`.
- The server does not read `config()` again while it runs.
- `editor` has one address per item: the editor that registered last.
- A `Change` and an update do not say which client caused them.
- A change made while a review is built again is kept as a restart
  keeps it (`store::merge_previous`): decisions, notes, proposed
  changes, undo history, fix rounds, and the model's part of a unit
  whose `prep` is `ready`. A `prep` of `pending` set meanwhile is not.
