# The teer server

One background process per user holds the inbox (the changes that wait for
a judgment) and their reviews. Everything else is a client: the terminal
screen, `teer lsp`, the Neovim plugin, `teer mcp`, the command line. This
file is the contract between the server and the code around it. The code
is `src/proto.rs` (messages), `src/server/` (server), `src/client.rs`
(client library).

## Lifecycle

- The first client starts the server when none runs: it runs
  `teer server --detach` (own process group, no stdio) and connects when
  the socket is there. It waits at most 15 seconds. `Blocking::connect`
  and `Client::connect` do this; `Blocking::attach` never starts one.
- These start the server: plain `teer` in a terminal, `teer ls`,
  `teer notify` (inside a repository), `teer lsp`, `teer mcp`, the Neovim
  plugin. `teer status` does not.
- The server gets the environment of the client that starts it.
- The server stays up when its clients leave. `teer kill-server`, SIGTERM
  or SIGINT stops it. With `--detach` it ignores SIGHUP.
- One server per data dir: `server.pid` is taken with create-new. A pid
  file of a process that is gone is taken over.
- A connection begins with `hello`. When the client's `version`
  (`PROTOCOL_VERSION`, now 1) or `build` (the crate version) is not the
  server's, the server answers `bye` with reason `restart` and stops. The
  client waits until the socket is gone, starts the server of its own
  build, and connects again. State is on disk, so nothing is lost.
- A client that sends no `hello` in 5 seconds is dropped.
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
| `server.log` | Start, stop, each event, each failure, each round of the loop, each notification |
| `inbox.json` | The items, what each review is built from, the agents' answers. Written on each change |
| `github.json` | What the GitHub poll told the server already, so a restart tells nothing twice |
| `reviews/…` | The reviews, saved by `review::store` (decisions, notes, undo history, fix rounds) |
| `reviews/…/<review>.screen.json` | What only the terminal screen has of a review (`session::own`): the questions and their answers, the advice, the severity listed. Beside it: `<review>.screen.cursor` (the unit the cursor is on) and `latest.screen` (the copy saved last) |
| `useful.jsonl` | One line per useful / not useful mark (`src/useful.rs`) |

A review is built again from git when the server needs it after a restart;
its decisions come back from `reviews/`.

### The terminal screen and the review's file

The terminal screen (plain `teer`) is a client of the server
(`session::link`). The server owns the review's file. The screen saves
only its own parts, as `<review>.screen.json`.

A terminal screen works alone, with no server, in three cases:
`TEER_NO_SERVER` is set, stdout is no terminal, or the server went away.
It then saves the review's file itself. There is no lock on a review.
The rule that keeps the two apart:

- Before each change, each read (`review`, `read`, `subscribe`) and each
  build, the server compares the review's file with the one it saved
  last (time and length). When another teer saved since, the server
  takes that state in first (decisions, notes, undo history, fix
  rounds), then makes its change.

## Protocol

JSON lines over the Unix socket: one message per line. Field names are as
below; an optional field that is not set is left out.

### Client to server

Every connection starts with one `hello`:

```json
{"type":"hello","version":1,"build":"0.6.0","client":"nvim"}
```

`client` is `tui`, `lsp`, `nvim`, `mcp` or `cli`.

An action. `id` is the client's own number; the answer names it. `item` is
an item id, `unit` a unit id:

```json
{"type":"action","id":2,"action":{"name":"flag","item":"dce9fe6ee4a9","unit":"pay.py::pay"}}
```

| `name` | Other fields | What it does |
| --- | --- | --- |
| `open` | `target` | Add a change, or read it again. `target` is `{"kind":"repo","path":"/dir","base":"main"}` (`base` optional) or `{"kind":"pr","url":"https://github.com/o/r/pull/7","repo":"/clone"}` (`repo` optional). Answers with the item id. No turn changes |
| `close` | `item` | Take the item out of the inbox. Its saved review stays |
| `accept` | `item`, `unit` | Accept the unit (one undo step) |
| `flag` | `item`, `unit` | Flag the unit |
| `unflag` | `item`, `unit` | The unit is pending again |
| `note` | `item`, `unit`, `text` | Set the note; without `text`, delete it |
| `useful` | `item`, `unit`, `finding`, `useful` | Mark a finding useful (`true`) or not useful (`false`); without `useful`, take the mark off. `finding` is its index in the unit's `findings` |
| `apply` | `item`, `unit`, `hunks` | Put proposed hunks (indexes) into the working tree, then read the change again. Without `hunks`: each open one. On a pull request nothing is written: they become suggestions and a pending unit is flagged |
| `applied` | `item`, `unit`, `hunks` | The client put proposed hunks into the files itself (an editor's own edit): they are marked `applied` and the change is read again. The server writes nothing. Without `hunks`: each open one |
| `propose` | `item`, `unit` | Ask the agent for a proposed change. Runs beside the connection; the answer comes when the agent is done |
| `send` | `item` | Give the turn away: see "Send" below. Runs beside the connection, as `propose` does |
| `sent` | `item` | The client gave what is flagged to the agent itself (the terminal screen does): the turn is `theirs`, a fix round begins, and the server delivers nothing |
| `take_back` | `item` | The turn is `yours` again, with no fix; `sent` is gone |
| `answer` | `item`, `unit`, `text` | An agent says what it did about a unit (`UnitState.answer`) |
| `request_review` | `item`, `summary` (optional) | An agent says it is done and gives the turn to the user. The change is read again as their work, for a pull request too: a fix round the user sent ends. `summary` is what the agent says it did: the item's `summary`. A round of the loop without a human does not end here: only `agent_stopped` ends it |
| `undo` | `item` | Take back the last decision step |
| `subscribe` | `item` | Follow this item's review: the server sends a `state` with `review`, then `review` updates. Without `item`: the inbox alone again. A client that follows the item already gets the `state` again, and `Change::Opened` is not told a second time |
| `editor` | `item`, `address` | An editor says where it listens (Neovim's `v:servername`) for the item it has open: the item's `editor`. Without `address`, or with an empty one, it takes that back. Kept for the connection: it goes when the connection ends, and it is not saved |
| `shutdown` | | Stop the server |

No client in this repository sends `applied`, `take_back`, `editor` or
`request_review` yet (the MCP tool `request_review` sends the event
`agent_stopped`).

#### Send

`send` on a change of an agent (no pull request):

1. Nothing flagged answers `nothing is flagged`. While a round is out
   (`turn` is `theirs`) it answers `what is flagged is out already: take
   the turn back to send again`.
2. The server writes the message the terminal's `<space>M` sends
   (`notes::findings_prompt`: each flagged unit with its code, what teer
   found, the note and the proposed change) and gives it to the session
   in the item's `agent` with `src/send/` (`claude`: its socket, `codex`:
   `codex queue`, `pi`: teer's extension).
3. A fix round begins and the turn is `theirs`, whether the message went
   or not. The item's `sent` says which: `sent to Codex session
   019a1b2c`, or `not sent (<why>): the agent gets it with the teer MCP
   tool \`flagged\`` (no agent, no session id, or the session can't be
   reached). The `message` of `done` says the same in a sentence.

So `send` reaches the agent by itself. Code that sent with `src/send/`
and then used `send` to set the state would send twice.

`send` on a pull request posts the review to GitHub with `approve::post`,
as the terminal's finish sheet does: the notes as inline comments,
suggested hunks as suggestions, the head checked again first. The
decisions give the verdict:

| The review | Posted | After it |
| --- | --- | --- |
| A unit is flagged | `REQUEST_CHANGES` | A fix round begins, the turn is `theirs` |
| Every unit is accepted | `APPROVE` (once per head) | The turn is `theirs` |
| Units wait, and there is a note or a suggested hunk | `COMMENT` | The turn is `theirs` |
| Units wait, nothing to say | Nothing: an error | |

The item's `sent` and the `message` of `done` are the line the terminal
shows (`Changes requested on PR #7 on GitHub.`). When `gh` fails, the
answer is the error, nothing changes, and the pull request's page is
opened (as the terminal does). There is no field for another verdict or
a summary text yet.

An event from an adapter:

```json
{"type":"event","id":1,"event":{"name":"agent_stopped","agent":"claude","cwd":"/work/repo","session_id":"s1"}}
```

| `name` | Other fields | What the server does |
| --- | --- | --- |
| `agent_stopped` | `agent`, `cwd`, `session_id` (optional) | Build the review of the change in `cwd`; make or update its item; remember the agent on the item. The loop without a human can take the item first |
| `agent_waits` | `agent`, `cwd`, `session_id` (optional), `seconds` | `agent_stopped`, from a hook that waits (`teer notify --wait`). The loop can give its round back through that hook: see "The loop without a human" |
| `tree_quiet` | `repo` | Build the review, with no agent |
| `review_requested` | `pr` (URL), `repo` (a clone, optional) | Item of kind `review_requested`, your turn |
| `review_received` | `pr` (URL), `repo` (optional) | Item of kind `review_received`, your turn |
| `user_opened` | `cwd` | Make or refresh the item; no turn changes |

Rules for events:

- An item is keyed by repository + worktree + branch, or by pull request.
  An event on a change that has an item updates that item.
- `agent_stopped` or `tree_quiet` on an item whose turn is `theirs` ends
  the fix round: kind `fix_returned`, turn `yours`. Of the units sent,
  those whose code changed are `fixed`, the others `not_fixed`. A round
  of the loop without a human ends only on `agent_stopped` or
  `agent_waits`.
- `review_requested` or `review_received` on a pull request whose turn
  is `theirs` gives the turn back. When its code changed, the fix round
  ends the same way (the kind stays the event's).
- Events and opens of different items run beside each other; those of
  one item run one at a time. A decision made while its review is built
  is in the review that is built.
- When the change has nothing to review (a clean tree on the default
  branch), the answer has no `item`, and an item of that change leaves
  the inbox.
- A pull request needs a clone: `repo`, else the repository of an item
  the inbox has whose remote matches. With none, or when the fetch fails,
  the item is still made and its `problem` says why it has no review.

### Server to client

The full state, after `hello`, after `subscribe`, and when a slow client
fell behind:

```json
{"type":"state","protocol":1,"build":"0.6.0","items":[{"id":"dce9fe6ee4a9","kind":"agent_work","key":{"by":"change","repo":"/work/repo","worktree":"/work/repo","branch":"feat/pay"},"title":"your changes","repo":"/work/repo","branch":"feat/pay","turn":"yours","counts":{"units":2,"close":0,"look":2,"routine":0,"accepted":0,"flagged":0,"described":0,"skipped":0},"prepared":"levels","fix_rounds":0,"agent":{"agent":"claude","session_id":"s1","cwd":"/work/repo"},"updated_at":"2026-12-04T14:58:06.933834Z"}],"review":{"item":"dce9fe6ee4a9","root":"/work/repo","base":"d680ce5d0db3b053ad488f4b423cd230c717062f","head":"WORKTREE","title":"your changes","units":[{"id":"pay.py::pay","file":"pay.py","symbol":"pay","kind":"function","status":"changed","old_range":{"start":1,"end":2},"new_range":{"start":3,"end":5},"level":"look","reasons":[],"decision":"pending","auto_accepted":false,"findings":[],"prep":"not_requested","changed":[{"start":4,"end":5}]}],"can_undo":false,"revision":3}}
```

Item fields:

| Field | Values |
| --- | --- |
| `kind` | `agent_work`, `review_requested`, `review_received`, `fix_returned` |
| `key` | `{"by":"change","repo","worktree","branch"}` or `{"by":"pr","host","owner","repo","number"}` |
| `repo` | Where the code is read: the worktree, or teer's checkout of the pull request |
| `pr` | `{"url","owner","repo","number"}`, on a pull request |
| `turn` | `yours`, `theirs` |
| `counts` | `units` (all), `accepted`, `flagged`, and the units that still wait by level: `close`, `look`, `routine`. `described`: units the model described (`prep` is `ready`); `skipped`: units the model is not asked about |
| `prepared` | `levels` (split and levels set, no model yet), `running`, `ready`, `failed` |
| `fix_rounds` | How often what was flagged went out: the user's rounds and the loop's |
| `agent` | `{"agent","session_id","cwd"}`: the agent that stopped here last |
| `problem` | Why the item has no review |
| `sent` | Where what was flagged went with the last `send`, in words. Not set once the turn is back |
| `summary` | What the agent said it did, with `request_review` |
| `editor` | The address of the editor that has the item open (action `editor`): the one that said so last, while it is connected |
| `auto_fix` | `{"rounds","round","via","text"}`: what the loop without a human did. `rounds`: how many rounds teer started by itself. `round`: the last of them, as `fix_rounds` counted it; while the two are the same, the round that went out last is teer's own. `via`: `hook` or `session`. `text`: what the agent was told |
| `updated_at` | When an event changed the item last |

Items come sorted: your turn first, then the newest first.

Review fields: `item`, `root` (the directory the units' files are in),
`base` (the commit the change is compared with), `head` (a commit, or
`WORKTREE`), `title`, `units`, `can_undo`, `revision`.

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
| `proposal` | `{"summary","hunks":[{"file","lines","old","new","why","state"}]}`; `state` is `proposed`, `applied`, `suggested` |
| `prep` | `not_requested`, `pending`, `ready`, `unavailable`, `skipped` |
| `fix` | `sent`, `fixed`, `not_fixed`, for a unit of the last fix round |
| `answer` | What an agent said it did |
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
{"type":"error","for":3,"message":"nothing is flagged"}
```

`done` can have a `message`: what the server says to the user about the
action. Only `send` sets it:

```json
{"type":"done","for":4,"item":"dce9fe6ee4a9","message":"Sent 1 flagged unit to Codex session 019a1b2c. teer checks the changes when the agent stops."}
```

An `error` without `for` is a line the server could not read.

The server leaves. `reason` is `restart` (the client's build differs) or
`shutdown`:

```json
{"type":"bye","reason":"shutdown","message":"the server stops"}
```

## The parts around the inbox

The server starts five tasks, each a module of `src/server/`. Each
reaches the server only through `ServerHandle`.

### The tree watch (`watch.rs`)

For each working tree that has an item, the watch sees when its files
changed and then stayed the same for `fix_loop.quiet_seconds`. Then it
emits `tree_quiet`. This brings the item of an agent with no hook up to
date. A tree with no item has no watch: the first item comes from a hook
or from a client. A pull request's item has no watch.

### The GitHub poll (`github.rs`)

The poll asks `gh` for the user's notifications, at most once per minute
and no more often than GitHub allows. It also reads the open pull
requests with `gh search prs` at start and each 10 minutes
(`--review-requested=@me`, `--author=@me`). It emits `review_requested`
and `review_received`. It only reads: it marks no notification as read.
A failure is logged once and the poll waits longer. There is no poll
when `TEER_NO_GITHUB` is set or `gh` is not installed.

### The model part of prepare (`prepare.rs`)

The split into units and the levels need no model: they are there when
the item arrives. The model's statements wait:

- `[prepare] when = "quiet"` (the default): until the change stayed the
  same for `fix_loop.quiet_seconds`.
- `[prepare] when = "open"`: until a client opens the item (`subscribe`).
- An item a client opens is described at once in both.

What keeps the cost down: no model without `provider` in the config
(`teer setup`), one run per item, `concurrency` model calls at a time
over all items, no run for an item whose units are all routine until a
client opens it, and a run for code that changed since is stopped.
`Item.prepared` says how far the item is.

### The loop without a human (`fixloop.rs`)

When an agent stops and its change has a critical finding, teer tells
that same session to fix it before the user gets the item.

- Critical: a unit that waits for a decision and has a finding of this
  list. With `[loop] findings = "facts"` (the default): a removed
  function that is still called, or a security fact of the highest
  weight. `"all"` adds the model's high-risk statements that cite lines.
- Only an item with an agent, no pull request, the turn `yours`, and no
  round out.
- `[loop] max_rounds` (2) rounds at most, one after the other. After the
  last one the item comes to the user, fixed or not. The same finding on
  the same code never goes out twice. A stop of the agent that ends no
  round starts the count again.
- A round is a fix round: `fix_rounds` counts it, `auto_fix` says it is
  teer's and what the agent was told, each unit says `sent`, then
  `fixed` or `not_fixed`. The turn is `theirs` while it is out, so no
  notification comes before the loop is done.
- How a round reaches the agent (`auto_fix.via`). `hook`: the hook that
  reported the stop still waits (`agent_waits`, Claude Code only) and
  gives the text back. `session`: teer sends the text to the session the
  stop named, with `src/send/`. When the session can't be reached, the
  round is taken back and the item comes to the user.
- With `findings = "all"`, a round can also start when the model part is
  done (`Change::Prepared`); it goes out by `session`, or by `hook` when
  the hook still waits.
- Only the agent's own stop ends a round of the loop. The tree going
  quiet does not.
- `[loop] auto = "off"` turns it off.

### The notification (`alert.rs`)

One desktop notification when a turn comes to the user (`Change::Turn`):
`osascript` on macOS, `notify-send` elsewhere. With neither, there is
none. The rules against noise:

- An item whose waiting units are all routine never notifies. A fix that
  came back always does, and so does a pull request with no review yet.
- Turns that come within 4 seconds of each other make one notification
  (`3 items wait for you`); the wait is at most 16 seconds.
- An item notifies once per 2 minutes.
- An item a client opened in that window does not notify.
- `TEER_NO_NOTIFY` turns all of it off.

## Client library (`src/client.rs`)

```rust
pub struct Endpoint { pub paths: Paths, pub program: PathBuf }
impl Endpoint { pub fn user() -> Result<Endpoint> }

// On the calling thread: the command line, `teer lsp`, `teer mcp`.
impl Blocking {
    pub fn connect(ep: &Endpoint, kind: ClientKind) -> Result<Blocking>;        // starts the server
    pub fn attach(ep: &Endpoint, kind: ClientKind) -> Result<Option<Blocking>>; // only when one runs
    pub fn state(&self) -> &State;
    pub fn said(&self) -> Option<&str>;
    pub fn act(&mut self, action: Action) -> Result<Option<String>>;
    pub fn emit(&mut self, event: Event) -> Result<Option<String>>;
    pub fn recv(&mut self) -> Result<Message>;
}

// Async: the terminal screen.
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
    Turn(String),     // the turn came to the user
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
- `Change::Closed(item)` is told once each time a client that followed
  the item follows another, follows none, or leaves. Other clients can
  still follow it. A `Change` does not say which client caused it.
- `config_for(item)` is the config for the item's repository (see
  Config).
- `set_tools` names the programs `send` posts a pull request's review
  with (`gh`, the page opener); tests give stand-ins. `set_config_file`
  names the user's config file; `teer server` calls it once.
- `apply(Action::Editor { .. })` answers an error: an editor registers
  over its own connection. `apply` gives no `message`; the item's `sent`
  has the same words.
- The server calls `watch::spawn`, `github::spawn`, `prepare::spawn`,
  `fixloop::spawn` and `alert::spawn` once at start, each with a clone of
  the handle. A module's task ends on `handle.stopped()`.

## Config (`src/config.rs`)

What the server reads from `~/.config/teer/config.toml`, with the
defaults:

```toml
provider = "claude"   # set by `teer setup`. Not set: no model describes the items
concurrency = 4       # model calls at a time, over all items
auto_accept = "no_behavior_change"

[prepare]
when = "quiet"        # quiet | open           -> cfg.prepare.when (PrepareWhen)

[loop]
auto = "critical"     # critical | off         -> cfg.auto_loop.auto (LoopAuto)
max_rounds = 2        #                        -> cfg.auto_loop.max_rounds
findings = "facts"    # facts | all            -> cfg.auto_loop.findings (LoopFindings)

[fix_loop]
quiet_seconds = 5     # "quiet" means this     -> cfg.fix_loop.quiet()
```

The server reads the config once, at start: `ServerHandle::config()`.
`teer kill-server` makes the next client start a server with the config
as it is then.

`[fix_loop] quiet_seconds` is one value for three waits: the tree watch,
`[prepare] when = "quiet"`, and the terminal screen's own wait after
`<space>M`. `[flow] max_rounds` is the terminal screen's alone.

### Per repository

The user's config file can hold a table per repository. Its keys lie
over the rest of the file for the items of that repository:

```toml
[loop]
max_rounds = 3

[repo."/work/shop".loop]      # a change: the worktree, or the main worktree
auto = "off"

[repo."acme/shop".prepare]    # a pull request: owner/repo
when = "open"
```

`ServerHandle::config_for(item)` gives that config. The file is read
again on each call. An item whose repository has no table gets
`config()`, the config of the start. A path is written as git reports it
(absolute, symlinks resolved). Only the user's file is read, never a
file in the repository: a pull request must not set what teer does with
it.

No module calls `config_for` yet. `prepare.rs`, `fixloop.rs` and
`watch.rs` read `config()`, so a `[repo."…"]` table changes nothing
today.

## Environment

| Variable | What |
| --- | --- |
| `TEER_DATA_DIR` | The data dir. One server per data dir |
| `TEER_CONFIG` | The config file |
| `TEER_NO_SERVER` | The terminal screen works alone: it attaches to no server and starts none |
| `TEER_NO_NOTIFY` | The server shows no desktop notification |
| `TEER_NO_GITHUB` | The server does not poll GitHub |
| `TEER_GH` | The `gh` program teer runs (the poll, a posted review), in place of `gh` on `PATH` |
| `TEER_DEBUG` | `teer notify` says on stderr what went wrong |

The three `TEER_NO_…` variables count when set to anything but an empty
value or `0`. The server reads `TEER_NO_NOTIFY`, `TEER_NO_GITHUB` and
`TEER_GH` when it starts, from the environment of the client that
started it. Set them where that client runs, then `teer kill-server`.

## Commands (`src/cli.rs`)

`teer --help` lists each command but `notify`, `setup` and `help`.
`teer help notify` prints the help of a hidden command.

| Command | What |
| --- | --- |
| `teer server [--detach]` | Run the server |
| `teer server --print-socket` | Print the path of the socket the server listens on (the rule in "State on disk") and start nothing. For a plugin or a script. With `--json`: `{"socket":"/…/server.sock","build":"0.6.0","protocol":1}`, what a client that is not Rust puts into its `hello` |
| `teer kill-server` | Stop it; prints `teer: no server runs` when none does |
| `teer ls [--json]` | The inbox as rows, or the items as JSON (each whole item, as in `state`). Starts the server |
| `teer status` | The inbox in one line. Starts no server: without one it reads `inbox.json` |
| `teer lsp` | The language server over stdio (`src/lsp/`) |
| `teer mcp` | The MCP server over stdio (`src/mcp/`): tools `inbox`, `review`, `flagged`, `answer`, `request_review` |
| `teer notify --agent <claude\|codex\|pi> [--cwd DIR] [--session ID] [--wait SECONDS] [JSON]` | An agent stopped. Hidden: a hook runs it |
| `teer useful [--json]` | The numbers of the useful / not useful marks |

### `teer status`

```
3 · 1 close · 1 fixed
```

- `3`: the items whose turn is yours. This number is always first.
- `1 close`: how many of them have a unit that needs a close look.
- `1 fixed`: how many of them are of kind `fix_returned`.

A part with the number 0 is left out. The order of the parts does not
change. Nothing is printed when no item waits
(`server::alert::status_line`).

### `teer ls`

A row is one item: the turn, the kind, the place (the worktree's folder,
or `owner/repo#7`), the title, then what waits, parts joined by ` · `:

```
yours   agent work        shop  your changes  1 close · 2 look · described 3 of 5 · fixed by the agent: 2
theirs  review requested  acme/shop#7  Pay once  2 flagged
yours   review received   acme/other#3  acme/other#3  teer knows no clone of acme/other: open the pull request from inside one
```

- What waits: the pending units by level, else `N flagged`, else `all
  decided`. An item with a `problem` shows the problem in its place, and
  no prepared part.
- How far it is prepared: `levels only` (`prepared` is `levels`),
  `described 3 of 5` (`running`: `counts.described` of `counts.units`
  less `counts.skipped`), `not described` (`failed`), nothing when
  `ready`.
- `fixed by the agent: N` when `fix_rounds` is not 0. `N` is
  `fix_rounds`: it counts the rounds the user sent, too.
- With no item: `The inbox is empty.`

### `teer notify` and the hooks

`teer notify` is what an agent's hook runs when the agent stops. It is a
hook, so it never breaks its agent: it exits 0 whatever happens, and it
prints nothing but the answer below.

Where the stop was, and in which session:

1. The flags `--cwd` and `--session`.
2. Else the JSON the agent hands over. Codex gives its notify program one
   JSON argument, the positional `[JSON]`: `cwd`, `thread-id`. Claude
   Code writes JSON to the hook's stdin: `cwd`, `session_id` (read for
   `--agent claude` only, for at most 300 ms).
3. Else the current directory, and no session.

Outside a git repository it does nothing and starts no server.

Without `--wait`: it starts a detached copy of itself that sends
`agent_stopped`, and stays for that copy at most 600 ms.

With `--wait SECONDS` and `--agent claude`: it sends `agent_waits` and
waits that long, plus 2 seconds, for the answer. When the loop without a
human started a round by `hook`, it prints the Stop hook's answer that
makes the session go on: `{"decision":"block","reason":"<auto_fix.text>"}`.
For another agent `--wait` does nothing.

The hook entries (`src/hooks.rs`); `teer setup` shows each before it
writes it, and removes one that is installed:

| Agent | File | Entry |
| --- | --- | --- |
| Claude Code | `~/.claude/settings.json` | A Stop hook: `teer notify --agent claude --wait 20`, timeout 30 |
| Codex | `~/.codex/config.toml` | `notify = ["teer", "notify", "--agent", "codex"]`. Codex runs one notify program: another one that is set stays, and teer says so |
| pi | `<pi dir>/extensions/teer-inbox.ts` | teer's pi extension. It lets teer send a message to a pi session. It does not run `teer notify`: a stop of pi reaches the server through the tree watch |

Each entry is merged into the agent's own file: each other setting
stays, and a `<file>.teer-backup` copy is made before the first change.

## Owners

One task owns one file or directory.

| File | What | Entry point the rest calls |
| --- | --- | --- |
| `src/lsp/` | Language server over stdio | `pub fn run() -> anyhow::Result<()>` |
| `src/mcp/` | MCP server over stdio | `pub fn run() -> anyhow::Result<()>` |
| `src/notify.rs` | `teer notify` | `pub fn run(ep: &Endpoint, n: Notify) -> Result<()>` |
| `src/hooks.rs` | Hook entries for Claude Code, Codex, pi; called from `teer setup` | `hooks()`, `show(&[Hook])`, `install(&[Hook])`, `remove(&[Hook])` |
| `src/server/watch.rs` | Tree watch per working tree, emits `tree_quiet` | `pub fn spawn(handle: ServerHandle)` |
| `src/server/github.rs` | GitHub poll through `gh` | `pub fn spawn(handle: ServerHandle)` |
| `src/server/prepare.rs` | When the model part of prepare runs; `set_prepared` | `pub fn spawn(handle: ServerHandle)` |
| `src/server/fixloop.rs` | The loop without a human | `pub fn spawn(handle: ServerHandle)`, `pub async fn on_prepared(handle: &ServerHandle, item: &str)` |
| `src/server/alert.rs` | One notification on `Change::Turn`; the status line | `pub fn spawn(handle: ServerHandle)`, `status_line(&[Item]) -> Option<String>` |
| `nvim/` | The Neovim plugin (`nvim/README.md`) | |
| `src/session/link.rs`, `src/session/own.rs` | The terminal screen as a client | `client::Client` |

## Not done

- A `[repo."…"]` table changes nothing: no module calls `config_for`.
- `send` on a pull request picks the verdict from the decisions. A
  client can't ask for another verdict or give the summary text.
- `send` has no limit of rounds (`flow.max_rounds` of the terminal
  screen is not applied).
- No client shows `auto_fix` (what the loop told the agent). It is in
  `teer ls --json` and in `server.log`.
- No client sends `editor`, so `Item.editor` is never set and no client
  jumps into an editor that runs.
- `teer lsp` puts a proposed hunk in as an edit of the editor and does
  not send `applied`: the hunk stays `proposed` until the change is read
  again.
- pi has no stop hook.
- A terminal screen that works alone (`TEER_NO_SERVER`) keeps its own
  copy of the review. The server takes in what that screen saved; the
  screen does not take in what the server saved meanwhile.
- `config()` is not read again while the server runs.
- `editor` has one address per item: the editor that registered last.
- A `Change` and an update do not say which client caused them.
- An item has no "requested by": `review_requested` carries no name.
- A change made while a review is built again is kept as a restart
  keeps it (`store::merge_previous`): decisions, notes, proposed
  changes, undo history, fix rounds, and the model's part of a unit
  whose `prep` is `ready`. A `prep` of `pending` set meanwhile is not.
