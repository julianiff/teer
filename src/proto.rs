//! The protocol between the teer server and what attaches to it: JSON
//! lines over a Unix socket, one message per line.
//!
//! A connection begins with [`Request::Hello`]. The server answers with
//! the full [`State`] (or [`Message::Bye`] when the versions differ), then
//! sends an [`Update`] for each change. A client sends [`Action`]s, an
//! adapter sends [`Event`]s; each carries an `id` and is answered with
//! [`Message::Done`] or [`Message::Error`] naming it.
//!
//! These types are the wire format and know no screen: the server makes
//! them from `review::model` (`server::reviews`). `docs/server.md` shows
//! each message as JSON.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

/// The version of the messages below. A client and a server that differ
/// don't talk: the server leaves and the client starts its own.
pub const PROTOCOL_VERSION: u32 = 1;

/// The build of this teer; a server of another build restarts, too.
pub const BUILD: &str = env!("CARGO_PKG_VERSION");

/// What attaches.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ClientKind {
    Tui,
    Lsp,
    Nvim,
    Mcp,
    Cli,
}

/// What a client or an adapter sends.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Request {
    /// The first line of every connection.
    Hello {
        version: u32,
        build: String,
        client: ClientKind,
    },
    Action {
        id: u64,
        action: Action,
    },
    Event {
        id: u64,
        event: Event,
    },
}

/// What a client asks the server to do. `item` is an [`Item::id`], `unit`
/// a [`UnitState::id`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "name", rename_all = "snake_case")]
pub enum Action {
    /// Add the change at `target` to the inbox, or read it again when it
    /// is there. Answered with the item's id.
    Open {
        target: Target,
    },
    /// Take the item out of the inbox. Its saved review stays.
    Close {
        item: String,
    },
    Accept {
        item: String,
        unit: String,
    },
    Flag {
        item: String,
        unit: String,
    },
    /// Take a decision back: the unit is pending again.
    Unflag {
        item: String,
        unit: String,
    },
    /// Set the note on a unit; without `text`, delete it.
    Note {
        item: String,
        unit: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        text: Option<String>,
    },
    /// Mark finding `finding` (its index in [`UnitState::findings`]) as
    /// useful or not; without `useful`, take the mark back.
    Useful {
        item: String,
        unit: String,
        finding: usize,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        useful: Option<bool>,
    },
    /// Put proposed hunks (indexes into [`ProposalState::hunks`]) into the
    /// working tree; none named means every open one. On a pull request
    /// they become suggestions instead.
    Apply {
        item: String,
        unit: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        hunks: Vec<usize>,
    },
    /// Ask the agent for a proposed change on a unit.
    Propose {
        item: String,
        unit: String,
    },
    /// Send what is flagged: the turn goes to the agent or the author.
    Send {
        item: String,
    },
    /// The client gave what is flagged to the agent itself (the terminal
    /// screen starts or resumes the agent): the turn goes to the agent, and
    /// the server delivers nothing.
    Sent {
        item: String,
    },
    /// Take the turn back without waiting for a fix.
    TakeBack {
        item: String,
    },
    /// An agent says what it did about a flagged unit.
    Answer {
        item: String,
        unit: String,
        text: String,
    },
    /// Take back the last decision step of the item's review.
    Undo {
        item: String,
    },
    /// Follow one item's review (answered with a [`State`] that holds it);
    /// without `item`, the inbox alone again.
    Subscribe {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        item: Option<String>,
    },
    /// An editor says where it listens (Neovim's `v:servername`) for the
    /// item it has open, so another client can send it to a file and
    /// line ([`Item::editor`]). Without `address`, it takes that back.
    /// Kept for this connection only: it goes when the connection ends.
    Editor {
        item: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        address: Option<String>,
    },
    /// An agent says it is done with the item and gives the turn to the
    /// user: the change is read again, as when the agent stops. Works for
    /// a pull request too. `summary` is what the agent says it did
    /// ([`Item::summary`]).
    RequestReview {
        item: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        summary: Option<String>,
    },
    /// The client put proposed hunks into the files itself (an editor's
    /// own edit): mark them as put in and read the change again, as
    /// [`Action::Apply`] does after it wrote them. None named means every
    /// open one.
    Applied {
        item: String,
        unit: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        hunks: Vec<usize>,
    },
    /// Stop the server (`teer kill-server`).
    Shutdown,
}

/// The change an [`Action::Open`] names.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Target {
    /// The worktree `path` is in, on the branch it has checked out:
    /// its uncommitted changes, else the branch since `base` (found when
    /// not given), as plain `teer` works it out.
    Repo {
        path: PathBuf,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        base: Option<String>,
    },
    /// The pull request at `url`, fetched into a clone of its repository:
    /// `repo`, else one the inbox knows.
    Pr {
        url: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        repo: Option<PathBuf>,
    },
}

/// What an adapter reports (`teer notify`, the tree watch, the GitHub poll).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "name", rename_all = "snake_case")]
pub enum Event {
    /// An agent (`claude`, `codex`, `pi`) stopped in `cwd`.
    AgentStopped {
        agent: String,
        cwd: PathBuf,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        session_id: Option<String>,
    },
    /// The files of `repo` changed and then stayed the same.
    TreeQuiet { repo: PathBuf },
    /// A review of the pull request at URL `pr` is requested from the user.
    ReviewRequested {
        pr: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        repo: Option<PathBuf>,
    },
    /// Someone reviewed the user's pull request at URL `pr`.
    ReviewReceived {
        pr: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        repo: Option<PathBuf>,
    },
    /// The user ran teer in `cwd`.
    UserOpened { cwd: PathBuf },
    /// [`Event::AgentStopped`], from a hook that waits up to `seconds` for
    /// a finding to give back to its agent (`teer notify --wait`). It is
    /// answered when the check is done or the time is over; a round in
    /// [`Item::auto_fix`] that went out by [`Via::Hook`] is the hook's to
    /// hand over.
    AgentWaits {
        agent: String,
        cwd: PathBuf,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        session_id: Option<String>,
        seconds: u64,
    },
}

/// What the server sends.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Message {
    State(State),
    Update {
        update: Update,
    },
    /// Action or event `for` is done; `item` is the item it made or
    /// changed, `message` what the server says about it to the user
    /// (where what was sent went).
    Done {
        r#for: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        item: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        message: Option<String>,
    },
    /// Action or event `for` failed; without `for`, a line the server
    /// could not read.
    Error {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        r#for: Option<u64>,
        message: String,
    },
    /// The server ends the connection.
    Bye {
        reason: Bye,
        message: String,
    },
}

/// Why the server leaves.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Bye {
    /// Its version or build is not the client's: it stops, and the client
    /// starts the server of its own build.
    Restart,
    /// It was asked to stop.
    Shutdown,
}

/// Everything a client shows: the inbox, and the review it follows.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct State {
    pub protocol: u32,
    pub build: String,
    /// The inbox, the user's turn first, then the newest first.
    pub items: Vec<Item>,
    /// The review of the item this client subscribed to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub review: Option<ReviewState>,
}

impl State {
    /// Take in a message of the server: the state is then what the server
    /// has. What a client keeps its copy current with.
    pub fn take(&mut self, message: &Message) {
        match message {
            Message::State(state) => *self = state.clone(),
            Message::Update { update } => match update {
                Update::Item { item } => {
                    match self.items.iter_mut().find(|i| i.id == item.id) {
                        Some(had) => *had = (**item).clone(),
                        None => self.items.push((**item).clone()),
                    }
                    sort_items(&mut self.items);
                }
                Update::Review { review } => self.review = Some(review.clone()),
                Update::Removed { item } => {
                    self.items.retain(|i| i.id != *item);
                    if self.review.as_ref().is_some_and(|r| r.item == *item) {
                        self.review = None;
                    }
                }
            },
            Message::Done { .. } | Message::Error { .. } | Message::Bye { .. } => {}
        }
    }
}

/// The order of the inbox: the user's turn first, then the newest first.
pub fn sort_items(items: &mut [Item]) {
    items.sort_by(|a, b| {
        (a.turn != Turn::Yours, b.updated_at).cmp(&(b.turn != Turn::Yours, a.updated_at))
    });
}

/// One change to the [`State`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "change", rename_all = "snake_case")]
pub enum Update {
    /// The item is new or changed.
    Item { item: Box<Item> },
    /// The review the client follows changed: all of it again.
    Review { review: ReviewState },
    /// The item left the inbox.
    Removed { item: String },
}

/// One change that waits for a judgment.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Item {
    pub id: String,
    pub kind: ItemKind,
    pub key: ItemKey,
    pub title: String,
    /// Where the code is read: the worktree, or teer's checkout of the
    /// pull request (the clone until that is made).
    pub repo: PathBuf,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pr: Option<PrRef>,
    pub turn: Turn,
    pub counts: Counts,
    pub prepared: Prepared,
    /// Fix rounds so far: how often what was flagged went out.
    pub fix_rounds: u32,
    /// The agent that stopped here last, to send a fix back to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<AgentRef>,
    /// Why the item has no review (no clone of the pull request, git failed).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub problem: Option<String>,
    /// Where what was flagged went with the last [`Action::Send`], in
    /// words: the session that took it, how the agent pulls it when none
    /// did, or what was posted on the pull request. Gone when the turn
    /// comes back.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sent: Option<String>,
    /// Where the editor that has the item open listens
    /// ([`Action::Editor`]): the one that said so last, while it is
    /// connected.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub editor: Option<String>,
    /// What the agent said it did when it gave the turn back
    /// ([`Action::RequestReview`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    /// The description of the pull request, as its author wrote it on
    /// GitHub. Untrusted text, sanitised and capped.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub updated_at: chrono::DateTime<chrono::Utc>,
    /// The rounds teer started by itself (the loop without a human).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auto_fix: Option<AutoFix>,
}

/// What the loop without a human did on an item: the agent that stopped
/// got a critical finding back before the user saw the item.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AutoFix {
    /// How many rounds teer started by itself.
    pub rounds: u32,
    /// The last of them, as [`Item::fix_rounds`] counted it: while the
    /// two are the same, the round that went out last is teer's own.
    pub round: u32,
    /// How that round reached the agent.
    pub via: Via,
    /// What the agent was told: each finding with its file and lines.
    pub text: String,
}

/// How a round of the loop without a human reaches the agent.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Via {
    /// The hook that reported the stop gives it back (`teer notify --wait`).
    Hook,
    /// teer sends it to the running session (`crate::send`).
    Session,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ItemKind {
    AgentWork,
    ReviewRequested,
    ReviewReceived,
    FixReturned,
}

impl ItemKind {
    pub fn words(self) -> &'static str {
        match self {
            ItemKind::AgentWork => "agent work",
            ItemKind::ReviewRequested => "review requested",
            ItemKind::ReviewReceived => "review received",
            ItemKind::FixReturned => "fix returned",
        }
    }
}

/// What makes two events the same item.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "by", rename_all = "snake_case")]
pub enum ItemKey {
    /// A branch in a worktree of a repository (`repo` is the main
    /// worktree; `branch` is missing on a detached HEAD).
    Change {
        repo: PathBuf,
        worktree: PathBuf,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        branch: Option<String>,
    },
    Pr {
        host: String,
        owner: String,
        repo: String,
        number: u32,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PrRef {
    pub url: String,
    pub owner: String,
    pub repo: String,
    pub number: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentRef {
    pub agent: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    pub cwd: PathBuf,
}

/// Whose move an item is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Turn {
    /// The user's: it waits for a judgment.
    Yours,
    /// The agent's or the author's: what was flagged is out.
    Theirs,
}

/// The units of an item. The three levels count the units that still wait
/// for a decision.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Counts {
    pub units: u32,
    pub close: u32,
    pub look: u32,
    pub routine: u32,
    pub accepted: u32,
    pub flagged: u32,
    /// Units the model described ([`Prep::Ready`]).
    #[serde(default)]
    pub described: u32,
    /// Units the model is not asked about ([`Prep::Skipped`]).
    #[serde(default)]
    pub skipped: u32,
}

/// How far an item is prepared.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Prepared {
    /// Split into units with their levels: what needs no model.
    Levels,
    /// The model describes the units.
    Running,
    /// The model part is done.
    Ready,
    Failed,
}

/// The review of one item.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReviewState {
    pub item: String,
    /// The directory the units' files are in.
    pub root: PathBuf,
    /// The commit the change is compared with: the base of the review.
    pub base: String,
    /// The commit reviewed, or `WORKTREE` for the files as they are.
    pub head: String,
    pub title: String,
    /// Most critical first.
    pub units: Vec<UnitState>,
    pub can_undo: bool,
    /// Grows with each change of the item's review while the server
    /// runs: of two states of one item, the one with the higher number is
    /// the newer.
    #[serde(default)]
    pub revision: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UnitState {
    pub id: String,
    /// Relative to [`ReviewState::root`].
    pub file: PathBuf,
    pub symbol: String,
    /// `function`, `method`, `class`, `module`, `file`.
    pub kind: String,
    /// `added`, `removed`, `changed`, `no behavior change`.
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub old_range: Option<Lines>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub new_range: Option<Lines>,
    pub level: Level,
    /// Why the unit is at its level, most important first.
    pub reasons: Vec<String>,
    pub decision: Decision,
    /// teer accepted it for the user (no behavior change).
    pub auto_accepted: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    /// The unit in a glance: what it does differently now and, when there
    /// is one, what to check next.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub explain: Option<String>,
    pub findings: Vec<Finding>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<Note>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proposal: Option<ProposalState>,
    pub prep: Prep,
    /// How the unit stands with the agent, when it went out in a fix round.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fix: Option<Fix>,
    /// What the agent said it did about the unit ([`Action::Answer`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answer: Option<String>,
    /// The lines of the new file the change added or changed inside the
    /// unit, as runs; where the change only removed lines, the line after
    /// the first removal. Empty when the new file has none.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub changed: Vec<Lines>,
}

/// Lines of a file, 1-based, both ends included.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Lines {
    pub start: u32,
    pub end: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Level {
    /// No behavior change.
    Same,
    Routine,
    /// Worth a look.
    Look,
    /// Needs a close look.
    Close,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Decision {
    Pending,
    Accepted,
    Flagged,
}

/// One statement about a unit's change, with the lines it points to.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Finding {
    /// `statement`, `expensive to undo`, `not mentioned`.
    #[serde(default)]
    pub source: String,
    pub statement: String,
    /// `added`, `changed`, `removed`; empty when it is no statement.
    pub marker: String,
    pub risk: Risk,
    pub lines: Vec<LineRef>,
    /// The user's mark: it helped, or it did not.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub useful: Option<bool>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Risk {
    Low,
    Medium,
    High,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct LineRef {
    pub side: Side,
    pub line: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Side {
    Old,
    New,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Note {
    pub text: String,
    /// The code changed since the note was written.
    pub stale: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProposalState {
    pub summary: String,
    pub hunks: Vec<Hunk>,
}

/// One replacement of exact text in a file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Hunk {
    pub file: PathBuf,
    pub lines: Lines,
    pub old: String,
    pub new: String,
    pub why: String,
    pub state: HunkState,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum HunkState {
    Proposed,
    Applied,
    Suggested,
}

/// Where the model's part for a unit stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Prep {
    NotRequested,
    Pending,
    Ready,
    Unavailable,
    Skipped,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Fix {
    /// With the agent now.
    Sent,
    /// The agent changed it: check the fix.
    Fixed,
    NotFixed,
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The shapes `docs/server.md` shows.
    #[test]
    fn messages_are_tagged_lines() {
        let line = |r: &Request| serde_json::to_string(r).unwrap();
        assert_eq!(
            line(&Request::Hello {
                version: 1,
                build: "0.6.0".into(),
                client: ClientKind::Nvim
            }),
            r#"{"type":"hello","version":1,"build":"0.6.0","client":"nvim"}"#
        );
        assert_eq!(
            line(&Request::Action {
                id: 3,
                action: Action::Note {
                    item: "i".into(),
                    unit: "u".into(),
                    text: None
                }
            }),
            r#"{"type":"action","id":3,"action":{"name":"note","item":"i","unit":"u"}}"#
        );
        assert_eq!(
            line(&Request::Event {
                id: 1,
                event: Event::TreeQuiet { repo: "/r".into() }
            }),
            r#"{"type":"event","id":1,"event":{"name":"tree_quiet","repo":"/r"}}"#
        );
        let m = |m: &Message| serde_json::to_string(m).unwrap();
        assert_eq!(
            m(&Message::Error {
                r#for: Some(3),
                message: "no".into()
            }),
            r#"{"type":"error","for":3,"message":"no"}"#
        );
        assert_eq!(
            m(&Message::Update {
                update: Update::Removed { item: "i".into() }
            }),
            r#"{"type":"update","update":{"change":"removed","item":"i"}}"#
        );
        let state = Message::State(State {
            protocol: 1,
            build: "b".into(),
            items: Vec::new(),
            review: None,
        });
        assert_eq!(
            m(&state),
            r#"{"type":"state","protocol":1,"build":"b","items":[]}"#
        );
        assert_eq!(serde_json::from_str::<Message>(&m(&state)).unwrap(), state);
    }

    /// What stage 2 added is optional: a line without it still reads, and
    /// a message that doesn't use it is the line it was.
    #[test]
    fn the_additions_are_optional() {
        let done: Message = serde_json::from_str(r#"{"type":"done","for":2,"item":"i"}"#).unwrap();
        let plain = Message::Done {
            r#for: 2,
            item: Some("i".into()),
            message: None,
        };
        assert_eq!(done, plain);
        assert_eq!(
            serde_json::to_string(&plain).unwrap(),
            r#"{"type":"done","for":2,"item":"i"}"#
        );
        let counts: Counts = serde_json::from_str(
            r#"{"units":2,"close":0,"look":2,"routine":0,"accepted":0,"flagged":0}"#,
        )
        .unwrap();
        assert_eq!((counts.described, counts.skipped), (0, 0));
        let editor = Request::Action {
            id: 4,
            action: Action::Editor {
                item: "i".into(),
                address: Some("/tmp/nvim.sock".into()),
            },
        };
        assert_eq!(
            serde_json::to_string(&editor).unwrap(),
            r#"{"type":"action","id":4,"action":{"name":"editor","item":"i","address":"/tmp/nvim.sock"}}"#
        );
    }
}
