//! A review's state and what keys, actions and background events do to
//! it. Handlers are synchronous and return [`Effect`]s for the runtime to
//! carry out, so all of this is testable without a screen or an agent. No
//! front end lives here: keys come in as [`Key`]s or as [`Action`]s with a
//! count, and what a front end needs to remember of its own drawing (the
//! mouse's targets, colours) stays with it.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::path::PathBuf;
use std::time::Instant;

use super::link::Ask;
use super::tree::{RowKind, path_order};
use crate::agent::SessionInfo;
use crate::approve::{Inline, Verdict};
use crate::commit;
use crate::config::{Config, Provider};
use crate::keymap::{Action, Edit, Key, Keymap, Outcome};
use crate::review::ask::Progress;
use crate::review::attention::{Assessment, Level, accepted_for_you, assess_all, settle};
use crate::review::decide;
use crate::review::dive::{DiveEvent, uses_web};
use crate::review::history::Step;
use crate::review::model::{
    AcceptedBy, Answer, Decision, DiveKind, PrInfo, Prep, Question, Review, SessionRef, Unit,
    UnitKind,
};
use crate::review::prepare::PrepareEvent;
use crate::severity::Severity;

#[derive(Debug, Clone, PartialEq)]
pub enum Overlay {
    None,
    Help,
    /// Asks before clearing every decision.
    ConfirmReset,
    /// Single-line editor for the note on unit `id`.
    Note {
        id: String,
        text: String,
    },
    /// Asks before deleting the note on unit `id`.
    ConfirmDeleteNote {
        id: String,
    },
    /// Asks once per session before the first question of the ask tile
    /// may use the web.
    ConfirmWeb,
    /// Asks before proposed hunks `hunks` of unit `id` are written to the
    /// working tree (`p`, `P`; see [`super::fix`]).
    ConfirmApply {
        id: String,
        hunks: Vec<usize>,
    },
    /// The `:w` sheet (Phase 6, see [`super::finish`]): one default next
    /// step for the decisions made, its alternatives, the notes.
    Finish {
        sel: usize,
    },
    /// The agent sessions running in this repository, to send `text` (the
    /// result of `what`: "the advice") to; `sel` is the one chosen (see
    /// [`super::send`]).
    SendTo {
        targets: Vec<crate::send::Target>,
        sel: usize,
        text: String,
        what: String,
    },
    /// Units to jump to (see [`super::jump`]): found by file or name as
    /// `query` is typed (`/`); `sel` indexes [`App::jump_items`].
    Jump {
        query: String,
        sel: usize,
    },
}

/// The pane's ask tile: the question being typed, the link in focus
/// while the keys move between links instead, the questions on their way,
/// and the scroll.
#[derive(Debug, Default)]
pub struct AskState {
    /// Index into [`App::ask_links`]; `None` while typing.
    pub link: Option<usize>,
    /// Questions, by index, the agent is answering.
    pub pending: BTreeSet<usize>,
    /// What came of those so far, by index.
    pub live: BTreeMap<usize, LiveAnswer>,
    /// The question being typed.
    pub draft: String,
    /// The conversation's first line shown; `None` follows its end.
    pub chat_scroll: Cell<Option<usize>>,
    /// The conversation's last line that can be first, as last drawn.
    pub chat_max: Cell<usize>,
}

/// A question on its way: the agent's latest step, how many it took, and
/// the answer's text as far as it has come.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct LiveAnswer {
    pub step: Option<String>,
    pub steps: usize,
    pub text: String,
}

/// Where a link in an answer goes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AskLink {
    /// A unit of this change: the cursor goes to it.
    Unit(String),
    /// Shown code, in the editor.
    Code { file: PathBuf, line: u32 },
}

/// Longest question, in characters.
pub const QUESTION_MAX: usize = 500;

/// Edit `text` with `e`, a key of a line being typed ([`Keymap::edit`]): a
/// character goes in while it is shorter than `max`, backspace takes the
/// last off, [`Edit::ClearLine`] clears it. False for any other key.
pub(crate) fn typed(text: &mut String, e: Edit, max: usize) -> bool {
    match e {
        Edit::Backspace => {
            text.pop();
        }
        Edit::ClearLine => text.clear(),
        Edit::Char(c) => {
            if text.chars().count() < max {
                text.push(c);
            }
        }
        _ => return false,
    }
    true
}

/// Where the commit message came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DraftState {
    /// The agent is drafting; the template is shown meanwhile.
    Pending,
    /// The agent's message is shown.
    Drafted,
    /// The template stays (no agent, or the draft failed).
    Template,
    /// The user has taken over the text; a late draft is dropped.
    Edited,
}

/// Longest note, in characters.
pub const NOTE_MAX: usize = 1000;

/// "1 unit", "3 units".
pub(crate) fn units(n: usize) -> String {
    if n == 1 {
        "1 unit".into()
    } else {
        format!("{n} units")
    }
}

/// What deciding `n` units at once says: "Accepted 3 units."
fn decided_status(d: Decision, n: usize) -> String {
    let verb = match d {
        Decision::Investigate => "Flagged",
        _ => "Accepted",
    };
    format!("{verb} {}.", units(n))
}

/// "5 s", "0.5 s".
fn seconds(d: std::time::Duration) -> String {
    let s = d.as_secs_f64();
    if s.fract() == 0.0 {
        format!("{} s", d.as_secs())
    } else {
        format!("{s:.1} s")
    }
}

/// What the queue still does while it waits for the changes to sent
/// notes: it is read-only, so it moves and scrolls, shows the help and its
/// other views, and re-runs (`q` stops waiting).
fn waiting_allows(a: Action) -> bool {
    let id = a.id();
    id.starts_with("move.")
        || id.starts_with("scroll.")
        || matches!(
            a,
            Action::HelpOpen
                | Action::ReviewRerun
                | Action::ReviewReset
                | Action::ToggleAutoAccepted
                | Action::ToggleSeverity
                | Action::ToggleFlagged
                | Action::ToggleProposed
        )
}

/// Lines the scroll keys and the mouse wheel move the detail area by.
pub const SCROLL_STEP: isize = 3;

#[derive(Debug, Clone, PartialEq)]
pub enum Effect {
    Prepare(Vec<String>),
    Rerun,
    /// Open `file` (relative to the repo root) in the editor at `line`.
    Edit {
        file: PathBuf,
        line: u32,
    },
    Save,
    /// Save only `Review.cursor` (see `store::save_cursor`).
    SaveCursor,
    Quit,
    /// Ask the agent a question about a unit: its recommendation, or a
    /// tool's answer.
    // Named for the question (`DiveKind`), not the screen that asks it.
    Dive {
        unit_id: String,
        kind: DiveKind,
        /// Whether the agent may search the web for this question.
        web: bool,
    },
    /// Find the agent sessions running in this repository, to send `text`
    /// (the result of `what`) to one (`s`, see [`super::send`]).
    ListSessions {
        text: String,
        what: String,
    },
    /// Write teer's pi extension where pi finds it (`send::pi::install`).
    InstallPiExtension,
    /// Send `text` to agent session `target`.
    SendToSession {
        target: Box<crate::send::Target>,
        text: String,
    },
    /// Write proposed hunks `hunks` (indexes into the unit's proposal) to
    /// the working tree: each found again on disk first (`fix::apply`).
    ApplyHunks {
        unit_id: String,
        hunks: Vec<usize>,
    },
    /// Post the review (see `approve::post`). `body` and `inline` are what
    /// the user confirmed; `flat_body` is the summary with every note listed,
    /// used if GitHub rejects the inline comments.
    PostReview {
        pr: Box<PrInfo>,
        verdict: Verdict,
        body: String,
        inline: Vec<Inline>,
        flat_body: String,
    },
    /// Edit the approval summary in the external editor (the runtime hands
    /// the result to [`App::comment_edited`]).
    EditComment {
        text: String,
    },
    /// Put `text` on the clipboard; `what` names it for the status line.
    Copy {
        text: String,
        what: String,
    },
    /// Hand the terminal to the agent CLI (Claude Code or Codex) in `cwd`
    /// with `prompt` as its first message, resuming a fork of Claude Code
    /// session `resume` when there is one.
    OpenAgent {
        cli: Provider,
        cwd: PathBuf,
        prompt: String,
        resume: Option<String>,
    },
    /// Ask the agent to draft a commit message (see `commit::draft_message`);
    /// the answer comes back as [`AppEvent::CommitDrafted`].
    DraftCommitMessage(Box<commit::DraftInput>),
    /// Stage `paths` and commit them with `message` (see `commit::run_commit`).
    /// The runtime hands the terminal to git while it runs and passes the
    /// outcome to [`App::commit_finished`].
    Commit {
        repo: PathBuf,
        paths: Vec<PathBuf>,
        message: String,
    },
    /// Ask for one or two sentences about the whole change; the answer comes
    /// back as [`AppEvent::Summary`].
    Summarize,
    /// Ask the agent question `index` of `review.questions`; the answer comes
    /// back as [`AppEvent::Answer`].
    Ask {
        index: usize,
    },
    /// Suspend the review, run the settings screen (`teer setup`) and load
    /// the config and keys again (`<space>s`).
    Settings,
}

#[derive(Debug)]
pub enum AppEvent {
    /// An agent answer to a question about a unit (see `DiveKind`).
    Dive(DiveEvent),
    Prep(PrepareEvent),
    Rerun(Result<Box<Review>, String>),
    /// Posting the review finished: the status line to show, or why it failed.
    PrReviewed {
        verdict: Verdict,
        result: Result<String, String>,
    },
    /// The agent's commit message, or why there is none.
    CommitDrafted(Result<String, String>),
    /// The summary of the whole change, or why there is none.
    Summary(Result<String, String>),
    /// The answer to question `index`, or why there is none.
    Answer {
        index: usize,
        result: Result<Answer, String>,
    },
    /// What the agent is doing on question `index` while it answers.
    Asking {
        index: usize,
        progress: Progress,
    },
    /// The working tree as teer looked at it at `at`, while waiting for the
    /// changes to sent notes (see [`App::watch_due`]), or why it couldn't.
    Tree {
        seen: Result<crate::watch::Snapshot, String>,
        at: Instant,
    },
    /// The agent sessions running in this repository, for `text` (the
    /// result of `what`), and whether pi sessions can be reached.
    Sessions {
        targets: Vec<crate::send::Target>,
        pi: crate::send::PiState,
        text: String,
        what: String,
    },
    /// teer's pi extension was written there, or why it wasn't.
    PiExtension(Result<PathBuf, String>),
    /// `text` went to `target`, or why it didn't.
    Sent {
        target: Box<crate::send::Target>,
        text: String,
        result: Result<(), String>,
    },
    /// Proposed hunks `hunks` of unit `unit_id` were written: the files
    /// written, or why nothing was.
    FixApplied {
        unit_id: String,
        hunks: Vec<usize>,
        result: Result<Vec<PathBuf>, String>,
    },
    /// The teer server said something (see [`super::link`]).
    Server(super::link::ServerEvent),
}

/// Who changed the code since the notes went out, as the status line says
/// it after the re-run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChangedBy {
    /// The agent CLI the notes were handed to: its exit is the signal.
    Agent(Provider),
    /// A running agent session they were sent to: the files going quiet
    /// is the signal.
    Sent,
    /// Proposed hunks the reviewer put in (`p`, `P`).
    Proposal,
}

impl ChangedBy {
    /// "by Claude Code", "since the flagged units were sent".
    fn words(self) -> String {
        match self {
            ChangedBy::Agent(p) => format!("by {}", p.title()),
            ChangedBy::Sent => "since the flagged units were sent".into(),
            ChangedBy::Proposal => "by the proposed change".into(),
        }
    }
}

/// Waiting for the changes to flagged units sent to an agent session: the
/// queue stays on show and takes no decisions, and teer looks at the
/// working tree until it has changed and settled (see [`crate::watch`]).
#[derive(Debug, Clone)]
pub struct Waiting {
    /// How many flagged units went out.
    pub notes: usize,
    /// Whether the tree changed and has been quiet for long enough.
    pub quiet: crate::watch::Quiet,
    /// When to look at the tree next; `None` while a look is on its way.
    pub next: Option<Instant>,
}

/// One review as the reviewer goes through it: the review itself, the
/// screen and overlay on show, the queue's tree and cursor, each view's
/// state, and what is on its way back from the agent.
pub struct App {
    pub review: Review,
    pub cfg: Config,
    pub keys: Keymap,
    pub overlay: Overlay,
    /// The panel the help (`?`) was opened over: what it lists the keys of,
    /// and what comes back when it closes.
    pub help_over: Option<Overlay>,
    /// The help also lists the keys that do nothing right now: `?` was
    /// pressed again while it was open.
    pub help_all: bool,

    pub has_agent: bool,
    pub agent_note: Option<String>,
    pub sessions: Vec<SessionInfo>,

    /// The listed units, by index into `review.units`: file by file in the
    /// tree's order (see [`super::tree`]), inside a file by line. Units
    /// accepted for you are left out unless `show_auto`.
    pub order: Vec<usize>,
    /// The directories of the tree that are folded, by path.
    pub folded: BTreeSet<PathBuf>,
    /// The directory the queue's cursor is on; `None` on a file.
    pub dir: Option<PathBuf>,
    /// The units accepted for you are listed (`za`).
    pub show_auto: bool,
    /// The severity listed (`zp`): what is below it is not in the queue
    /// (see [`crate::severity`]).
    pub severity: Severity,
    /// Only the flagged units are listed (`zf`). Not saved.
    pub flagged_only: bool,
    /// Only the units with a proposed change that waits for the reviewer
    /// are listed (`zc`); not together with `flagged_only`.
    pub proposed_only: bool,
    /// Visual mode (`V`): the row the selection started on, by its id
    /// ([`super::tree::TreeRow::id`]); it runs from there to the cursor
    /// (see [`App::visual_rows`]).
    pub visual: Option<String>,
    /// Attention level per unit, by index into `review.units`.
    pub levels: Vec<Assessment>,
    /// The selected unit, by position in `order`. The tree's cursor is on
    /// that unit's file (while `dir` is `None`): a move over the tree's
    /// rows selects a file's lead unit ([`App::lead_pos`]), a jump to a
    /// unit that unit, `]]`/`[[` the next (previous) one, a scroll of the
    /// pane the unit at its top; `a`/`f` decide it.
    pub sel: usize,
    pub large: bool,

    /// The code pane: whether it has the focus, and its ask tile (see
    /// [`super::pane`]).
    pub pane: super::pane::PaneView,
    /// The user agreed to web use for questions this session.
    pub dive_web_ok: bool,
    pub status: String,
    pub tick: u64,
    /// An approval is being sent.
    pub approving: bool,
    /// What a long question is doing now, by unit and kind (Behavior).
    pub progress: std::collections::HashMap<(String, DiveKind), String>,

    /// How far the pane's text is scrolled, in lines, and the file it
    /// showed then: another file starts at the top.
    pub detail_scroll: RefCell<(String, usize)>,
    /// The queue's cursor went to a unit, not to a row: the pane scrolls to
    /// that unit's head when it is drawn next.
    pub pane_reveal: Cell<bool>,
    /// Furthest the detail area can scroll, and its rows (written while drawing).
    pub detail_max_scroll: Cell<usize>,
    pub detail_rows: Cell<usize>,
    /// The short id of the commit made from this review in this session.
    pub committed: Option<String>,
    /// The `:w` sheet's message, summary and result (see [`super::finish`]).
    pub finish: super::finish::FinishState,
    /// The summary of the whole change was asked for this session.
    pub summary_asked: bool,
    pub ask: AskState,
    /// Waiting for the changes to sent notes.
    pub waiting: Option<Waiting>,
    /// Who the notes that went out last are with, until the re-run that
    /// brings their changes says so.
    pub fix_by: Option<ChangedBy>,
    /// The findings of a fix round on their way to the agent (see
    /// [`super::flow`]). Not saved.
    pub flow_out: Option<super::flow::Outgoing>,
    /// The units a proposed change was asked for this session, by id, with
    /// the code (fingerprint) it was asked on: teer doesn't ask by itself
    /// twice (see [`App::propose_reached`]). Not saved.
    pub fix_asked: std::collections::HashMap<String, String>,
    /// The units whose proposed change teer asked for by itself and that
    /// is on its way: it fails without a word. Not saved.
    pub fix_quiet: HashSet<String>,
    /// The units the last re-run found changed or new, by id, until the
    /// next one.
    pub changed: HashSet<String>,
    /// The last action a key, a click or a menu ran, and its count, until a
    /// front end takes it: one that scrolls natively scrolls for the
    /// scroll actions.
    pub ran: Option<(Action, Option<u32>)>,
    /// The action a click pressed ([`App::press`]), for the open panel to
    /// take instead of a key's.
    pressed: Option<Action>,
    /// `s`: the session a result went to last, and the picker's pi row
    /// (see [`super::send`]).
    pub send: super::send::SendState,
    /// The teer server this session is a client of (see [`super::link`]);
    /// `None` when it works alone and saves the review itself.
    pub link: Option<super::link::Link>,
}

impl App {
    pub fn new(review: Review, cfg: Config, keys: Keymap) -> App {
        let severity = review.severity.unwrap_or_default();
        let mut app = App {
            review,
            keys,
            overlay: Overlay::None,
            help_over: None,
            help_all: false,
            has_agent: false,
            agent_note: None,
            sessions: Vec::new(),
            order: Vec::new(),
            folded: BTreeSet::new(),
            dir: None,
            show_auto: false,
            severity,
            flagged_only: false,
            proposed_only: false,
            visual: None,
            levels: Vec::new(),
            sel: 0,
            // Set by `rebuild_order`, as the rest of the order.
            large: false,
            pane: Default::default(),
            dive_web_ok: false,
            status: String::new(),
            tick: 0,
            approving: false,
            progress: Default::default(),
            detail_scroll: RefCell::new((String::new(), 0)),
            pane_reveal: Cell::new(false),
            detail_max_scroll: Cell::new(0),
            detail_rows: Cell::new(0),
            committed: None,
            finish: Default::default(),
            summary_asked: false,
            ask: AskState::default(),
            waiting: None,
            flow_out: None,
            fix_by: None,
            fix_asked: Default::default(),
            fix_quiet: HashSet::new(),
            changed: HashSet::new(),
            ran: None,
            pressed: None,
            send: Default::default(),
            link: None,
            cfg,
        };
        app.rebuild_order();
        app.sel = app.resume_at();
        app.review.cursor = app.selected_id();
        app
    }

    /// Where the review starts: on the unit it was left on
    /// (`Review.cursor`) while it is listed, else on the first pending unit
    /// that needs a close look, else on the first file's lead unit.
    fn resume_at(&self) -> usize {
        let left_on = self.review.cursor.as_deref();
        left_on
            .and_then(|id| self.position_of(id))
            .or_else(|| {
                (0..self.order.len()).find(|&p| {
                    self.pending_at(p) && self.levels[self.order[p]].level == Level::Attention
                })
            })
            .or_else(|| self.lead_pos(self.order.first().map(|_| self.file_at(0))?))
            .unwrap_or(0)
    }

    /// Assess every unit again, then [`App::reorder`]. The selection stays
    /// on the same unit as levels change; on its file's lead unit, it goes
    /// with the lead.
    pub fn rebuild_order(&mut self) {
        let on_lead = self.levels.len() == self.review.units.len() && self.on_lead();
        self.levels = assess_all(&self.review);
        self.large = self.review.units.len() > self.cfg.large_review;
        self.reorder();
        if on_lead && let Some(pos) = self.order.get(self.sel).map(|_| self.file_at(self.sel)) {
            self.sel = self.lead_pos(&pos.clone()).unwrap_or(self.sel);
        }
    }

    /// The level unit `i` (index into `review.units`) is shown at (see
    /// [`Level::shown`]): units accepted for you at a level of their own.
    pub fn shown_level(&self, i: usize) -> Level {
        self.levels[i]
            .level
            .shown(self.review.units[i].auto_accepted())
    }

    /// Settle what the levels decide (reasons, units accepted for you: see
    /// [`settle`]) and list the units file by file in the tree's order,
    /// inside a file by line. Units accepted for you are listed only with
    /// `show_auto`, and with `flagged_only` only the flagged ones. The
    /// cursor stays on its unit, or on its directory
    /// while that is listed.
    fn reorder(&mut self) {
        let keep = self.cursor_id();
        let file = self
            .order
            .get(self.sel)
            .map(|_| self.file_at(self.sel).clone());
        settle(&mut self.review, &self.levels, self.cfg.auto_accept);
        let units = &self.review.units;
        let mut order: Vec<usize> = (0..units.len())
            .filter(|&i| self.show_auto || !units[i].auto_accepted())
            .filter(|&i| self.severity.lists(self.severity_of(i)))
            .filter(|&i| !self.flagged_only || units[i].decision == Decision::Investigate)
            .filter(|&i| !self.proposed_only || super::fix::awaits_answer(&units[i]))
            .collect();
        order.sort_by(|&a, &b| {
            path_order(&units[a].file, &units[b].file)
                .then_with(|| units[a].display_line().cmp(&units[b].display_line()))
        });
        self.order = order;
        self.sel = self.sel.min(self.order.len().saturating_sub(1));
        if let Some(pos) = keep.and_then(|id| self.position_of(&id)) {
            self.sel = pos;
        } else if let Some(now) = self.order.get(self.sel).map(|_| self.file_at(self.sel))
            && file.is_some_and(|f| &f != now)
        {
            // Its file is listed no more: the one now there, as a move over
            // the rows comes to it.
            self.sel = self.lead_pos(&now.clone()).unwrap_or(self.sel);
        }
        let rows = self.rows();
        if let Some(dir) = &self.dir
            && !rows
                .iter()
                .any(|r| r.kind == RowKind::Dir && &r.path == dir)
        {
            self.dir = None;
        }
        // A file that is under a folded directory: the cursor is on that.
        if self.dir.is_none()
            && let Some(row) = self.cursor_row().map(|i| &rows[i])
            && row.kind == RowKind::Dir
        {
            self.dir = Some(row.path.clone());
        }
        // The selection runs from its row: no longer listed, it ends.
        if let Some(id) = &self.visual
            && !rows.iter().any(|r| &r.id() == id)
        {
            self.visual = None;
        }
    }

    /// `za`: list the units accepted for you, or hide them again; the
    /// cursor stays on its unit while it is listed.
    fn toggle_auto(&mut self) {
        let n = self.auto_accepted();
        if n == 0 && !self.show_auto {
            self.status = "No units are accepted for you.".into();
            return;
        }
        self.show_auto = !self.show_auto;
        self.reorder();
        self.status = if self.show_auto {
            format!("Showing {} accepted for you.", units(n))
        } else {
            format!("Hiding {} accepted for you.", units(n))
        };
    }

    /// `zc`: list only the units with a proposed change that waits for
    /// the reviewer, or every unit again; the cursor stays on its unit
    /// while it is listed. It ends `zf`: one list at a time.
    fn toggle_proposed(&mut self) {
        self.proposed_only = !self.proposed_only;
        self.flagged_only = false;
        self.reorder();
        self.status = if self.proposed_only {
            let n = self.order.len();
            format!(
                "Listing only the {n} unit{} with a proposed change.",
                if n == 1 { "" } else { "s" }
            )
        } else {
            "Listing every unit again.".into()
        };
    }

    /// `zf`: list only the flagged units, or every unit again; the cursor
    /// stays on its unit while it is listed. It ends `zc`.
    fn toggle_flagged(&mut self) {
        self.flagged_only = !self.flagged_only;
        self.proposed_only = false;
        self.reorder();
        self.status = if self.flagged_only {
            format!(
                "Listing only the {}.",
                super::flow::flagged(self.order.len())
            )
        } else {
            "Listing every unit again.".into()
        };
    }

    /// The severity of unit `i` (index into `review.units`): its level as
    /// shown, on the scale of [`Severity`].
    pub fn severity_of(&self, i: usize) -> Severity {
        self.shown_level(i).into()
    }

    /// How many units the severity keeps out of the queue, the units
    /// accepted for you not counted.
    pub fn below_severity(&self) -> usize {
        (0..self.review.units.len())
            .filter(|&i| !self.review.units[i].auto_accepted())
            .filter(|&i| !self.severity.lists(self.severity_of(i)))
            .count()
    }

    /// List `severity` and up, and keep that with the review. The caller
    /// saves.
    pub fn set_severity(&mut self, severity: Severity) {
        self.severity = severity;
        self.review.severity = Some(severity);
        self.reorder();
        let n = self.below_severity();
        self.status = match severity {
            Severity::Low => "Severity: all.".into(),
            s => format!(
                "Severity: {}. {} below it not listed.",
                s.setting(),
                units(n)
            ),
        };
    }

    /// `zp`: the next setting; with a count, the one it names.
    fn toggle_severity(&mut self, count: Option<u32>) -> Vec<Effect> {
        let to = match count {
            None => self.severity.next(),
            Some(n) => match Severity::from_number(n) {
                Some(s) => s,
                None => {
                    self.status = "Severity: 1 high, 2 medium+, 3 all.".into();
                    return Vec::new();
                }
            },
        };
        self.set_severity(to);
        vec![Effect::Save]
    }

    /// Position of a unit in the review by id, for looking up its level.
    pub fn assessment(&self, id: &str) -> Option<&Assessment> {
        self.review
            .units
            .iter()
            .position(|u| u.id == id)
            .map(|i| &self.levels[i])
    }

    // ---- Startup ---------------------------------------------------------

    /// Start on the review, in the queue. `session` is the agent to ask: a
    /// fresh headless run, or the session given with `--session`. `note`
    /// explains why there is no agent, if there isn't one.
    pub fn start(
        &mut self,
        has_agent: bool,
        note: Option<String>,
        sessions: Vec<SessionInfo>,
        session: Option<SessionRef>,
    ) -> Vec<Effect> {
        self.has_agent = has_agent;
        self.sessions = sessions;
        self.agent_note = note;
        let mut effects = Vec::new();
        self.review.set_session(session.filter(|_| self.has_agent));
        self.leave_pane();
        effects.extend(self.prepare_start());
        effects.extend(self.propose_reached());
        // A review described in an earlier run that has no summary yet.
        if self.can_ask() && crate::review::intent::wants_summary(&self.review) {
            self.summary_asked = true;
            effects.push(Effect::Summarize);
        }
        effects
    }

    pub fn can_ask(&self) -> bool {
        self.has_agent && self.review.agent_session.is_some()
    }

    fn prepare_effect(&mut self, ids: Option<Vec<String>>) -> Vec<Effect> {
        if !self.can_ask() || self.server_prepares() {
            return Vec::new();
        }
        let todo: Vec<String> = self
            .review
            .to_prepare(ids.as_deref())
            .into_iter()
            .map(|(u, _)| u.id)
            .collect();
        if todo.is_empty() {
            return Vec::new();
        }
        for id in &todo {
            if let Some(u) = self.review.unit_mut(id) {
                u.prep = Prep::Pending;
            }
        }
        vec![Effect::Prepare(todo)]
    }

    /// What to prepare when the review opens: everything, or for a large
    /// review the units that need a close look and the selected unit's file.
    fn prepare_start(&mut self) -> Vec<Effect> {
        if !self.can_ask() {
            return Vec::new();
        }
        if !self.large {
            return self.prepare_effect(None);
        }
        let close: Vec<String> = self
            .order
            .iter()
            .filter(|&&i| self.levels[i].level == Level::Attention)
            .map(|&i| self.review.units[i].id.clone())
            .collect();
        let mut effects = self.prepare_effect(Some(close));
        effects.extend(self.ensure_prepared());
        effects
    }

    /// Large reviews prepare a file's units when the user gets to them.
    pub(crate) fn ensure_prepared(&mut self) -> Vec<Effect> {
        if !self.large {
            return Vec::new();
        }
        let Some(u) = self.selected() else {
            return Vec::new();
        };
        let file = u.file.clone();
        // Units asked about already (the close looks) aren't asked twice.
        let ids: Vec<String> = self
            .review
            .units
            .iter()
            .filter(|u| u.file == file && u.prep == Prep::NotRequested)
            .map(|u| u.id.clone())
            .collect();
        if ids.is_empty() {
            return Vec::new();
        }
        self.prepare_effect(Some(ids))
    }

    // ---- Queries ---------------------------------------------------------

    /// The selected unit, in the file the queue's cursor is on: what `l`
    /// opens and a decision, a note, a question or a tool is about. Come to over the
    /// tree's rows, the file's lead unit (see [`App::lead_pos`]); after a
    /// jump to a unit, that unit. `None` on a directory, or when nothing
    /// is listed.
    pub fn selected(&self) -> Option<&Unit> {
        if self.dir.is_some() {
            return None;
        }
        self.order.get(self.sel).map(|&i| &self.review.units[i])
    }

    /// The unit the cursor is at ([`App::sel`]), by id.
    pub(crate) fn cursor_id(&self) -> Option<String> {
        let i = *self.order.get(self.sel)?;
        Some(self.review.units[i].id.clone())
    }

    pub fn selected_id(&self) -> Option<String> {
        self.selected().map(|u| u.id.clone())
    }

    pub fn prep_progress(&self) -> (usize, usize) {
        let asked: Vec<&Unit> = self
            .review
            .units
            .iter()
            .filter(|u| matches!(u.prep, Prep::Pending | Prep::Ready | Prep::Unavailable))
            .collect();
        let done = asked.iter().filter(|u| u.prep != Prep::Pending).count();
        (done, asked.len())
    }

    /// (accepted, flagged, pending); units accepted for you count as accepted.
    pub fn decision_counts(&self) -> (usize, usize, usize) {
        let mut c = (0, 0, 0);
        for u in &self.review.units {
            match u.decision {
                Decision::Accepted => c.0 += 1,
                Decision::Investigate => c.1 += 1,
                Decision::Pending => c.2 += 1,
            }
        }
        c
    }

    /// How many units teer accepted for you.
    pub fn auto_accepted(&self) -> usize {
        self.review
            .units
            .iter()
            .filter(|u| u.auto_accepted())
            .count()
    }

    /// Every unit is accepted, by you or for you (and there is one).
    pub fn all_reviewed(&self) -> bool {
        let (accepted, flagged, pending) = self.decision_counts();
        accepted > 0 && flagged == 0 && pending == 0
    }

    /// What the pane shows: the file under the cursor. Its text stays where
    /// it is scrolled to while the selected unit changes inside the file.
    fn detail_key(&self) -> String {
        match self.selected() {
            Some(u) => u.file.display().to_string(),
            None => String::new(),
        }
    }

    /// Lines the pane is scrolled down: 0 once it shows another file.
    pub fn detail_offset(&self) -> usize {
        let key = self.detail_key();
        let mut s = self.detail_scroll.borrow_mut();
        if s.0 != key {
            *s = (key, 0);
        }
        s.1
    }

    // ---- Input -----------------------------------------------------------

    /// A key pressed: the overlay or panel on show takes it, else the
    /// keymap turns it into an action.
    pub fn on_key(&mut self, k: Key) -> Vec<Effect> {
        if self.keys.is_interrupt(k) {
            return vec![Effect::Save, Effect::Quit];
        }
        self.settle_focus();
        // A status message answers the last action; the next key dismisses it.
        // Actions that report something set it again after this.
        self.status.clear();
        let effects = match self.overlay_key(k) {
            Some(effects) => effects,
            None => self.normal_key(k),
        };
        // While waiting, the status line says so unless a key said more.
        if self.waiting.is_some() && self.status.is_empty() {
            self.status = self.waiting_line();
        }
        self.save_cursor(effects)
    }

    /// Keep the queue's selected unit in the review (`Review.cursor`) and
    /// save it when it changed, so `q` and a crash both resume on it. A
    /// full save writes it too.
    pub fn save_cursor(&mut self, mut effects: Vec<Effect>) -> Vec<Effect> {
        let at = self.selected_id();
        if self.review.cursor != at {
            self.ask_follows();
            self.review.cursor = at;
            if !effects.contains(&Effect::Save) {
                effects.push(Effect::SaveCursor);
            }
        }
        effects
    }

    /// Keys of the overlay on show, or of the pane's ask tile: its
    /// text input, prompt or sheet. `None` passes the key on to the screen.
    fn overlay_key(&mut self, k: Key) -> Option<Vec<Effect>> {
        match self.overlay.clone() {
            Overlay::Jump { .. } => return Some(self.jump_key(k)),
            Overlay::SendTo { .. } => return Some(self.send_key(k)),
            Overlay::Finish { .. } => return Some(self.finish_key(k)),
            Overlay::Note { .. } => return Some(self.note_key(k)),
            Overlay::ConfirmDeleteNote { id } => {
                self.overlay = Overlay::None;
                if self.keys.confirm(k) && self.write_note(&id, "") {
                    self.status = "Note deleted.".into();
                    return Some(vec![Effect::Save]);
                }
                return Some(Vec::new());
            }
            Overlay::ConfirmWeb => {
                self.overlay = Overlay::None;
                let yes = self.keys.confirm(k);
                return Some(self.answer_web(yes).unwrap_or_default());
            }
            Overlay::ConfirmApply { id, hunks } => {
                self.overlay = Overlay::None;
                return Some(self.apply_answer(id, hunks, self.keys.confirm(k)));
            }
            Overlay::ConfirmReset => {
                self.overlay = Overlay::None;
                if self.keys.confirm(k) {
                    return Some(self.reset_and_rerun());
                }
                return Some(Vec::new());
            }
            Overlay::Help => {
                let fed = self.keys.feed(k, Instant::now());
                self.keys.reset();
                let again = matches!(
                    fed,
                    Outcome::Run {
                        action: Action::HelpOpen,
                        ..
                    }
                );
                if !(again && self.help_more()) {
                    self.overlay = self.help_over.take().unwrap_or(Overlay::None);
                }
                return Some(Vec::new());
            }
            Overlay::None => {}
        }
        if self.ask_has_keys() {
            return Some(self.ask_key(k));
        }
        None
    }

    /// Normal mode: the keymap turns keys into actions for the screen.
    fn normal_key(&mut self, k: Key) -> Vec<Effect> {
        match self.keys.feed(k, std::time::Instant::now()) {
            Outcome::Run { action, count } => self.run_action(action, count),
            Outcome::Error(e) => {
                self.status = e;
                Vec::new()
            }
            Outcome::None | Outcome::Pending | Outcome::Command => Vec::new(),
        }
    }

    /// The action `k` completes in a panel that moves through a list (the
    /// ask panel's links, the find list), if
    /// any. Sequences and the command line work as in normal mode; counts
    /// are dropped, and an unknown command is reported.
    pub(crate) fn panel_action(&mut self, k: Key) -> Option<Action> {
        if let Some(a) = self.pressed.take() {
            self.ran = Some((a, None));
            return Some(a);
        }
        match self.keys.feed(k, std::time::Instant::now()) {
            Outcome::Run { action, count } => {
                self.ran = Some((action, count));
                Some(action)
            }
            Outcome::Error(e) => {
                self.status = e;
                None
            }
            Outcome::None | Outcome::Pending | Outcome::Command => None,
        }
    }

    /// A click on `a` where a front end names it (a button, a key in the
    /// help, the palette): what pressing its key does there. The help
    /// closes first, back to what it was opened over, and keys waiting for
    /// more are dropped. On a screen the action runs (a question being
    /// typed in the ask tile keeps its letters); an open panel takes it as
    /// the action of its own keys, and the find list as its ⏎ or esc. A
    /// question or a note being typed waits for its answer.
    pub fn press(&mut self, a: Action, count: Option<u32>) -> Vec<Effect> {
        self.keys.reset();
        if self.overlay == Overlay::Help {
            if a == Action::HelpOpen && self.help_more() {
                return Vec::new();
            }
            self.overlay = self.help_over.take().unwrap_or(Overlay::None);
            if a == Action::HelpOpen {
                return Vec::new();
            }
        }
        match &self.overlay {
            Overlay::None => self.run_action(a, count),
            Overlay::Jump { .. } => match a {
                Action::ViewOpen => self.on_key(Key::ENTER),
                Action::ViewBack | Action::ViewClose => self.on_key(Key::ESC),
                _ => Vec::new(),
            },
            Overlay::Finish { .. }
                if self.finish.editing.is_none() && self.finish.confirm.is_none() =>
            {
                self.pressed = Some(a);
                let effects = self.on_key(Key::NONE);
                // A panel that didn't ask for an action leaves it.
                self.pressed = None;
                effects
            }
            _ => Vec::new(),
        }
    }

    /// Run `a` with the count typed before it, if any. In visual mode moves
    /// extend the selection, a decision applies to all of it, and anything
    /// else leaves visual mode first.
    pub fn run_action(&mut self, a: Action, count: Option<u32>) -> Vec<Effect> {
        self.settle_focus();
        self.ran = Some((a, count));
        let effects = self.action(a, count);
        self.save_cursor(effects)
    }

    /// [`App::run_action`], before the cursor is saved.
    fn action(&mut self, a: Action, count: Option<u32>) -> Vec<Effect> {
        if self.waiting.is_some() {
            if a == Action::ViewClose {
                self.stop_waiting();
                return Vec::new();
            }
            if !waiting_allows(a) {
                return Vec::new();
            }
        }
        if self.visual.is_some() {
            match a {
                _ if a.id().starts_with("move.") => {}
                Action::DecideAccept | Action::DecideFlag => return self.decide_visual(a),
                // `V` again leaves it, as in Neovim.
                Action::ViewBack | Action::VisualStart => {
                    self.visual = None;
                    return Vec::new();
                }
                _ => self.visual = None,
            }
        }
        self.act(a, count)
    }

    /// A click on item `i` of the list the overlay shows (the sheet's
    /// steps, a jump list, the commits, the sessions to send
    /// to): it is selected, as the keys that move there would select it.
    pub fn pick(&mut self, i: usize) -> Vec<Effect> {
        if matches!(self.overlay, Overlay::SendTo { .. }) {
            self.send_select(i);
            return Vec::new();
        }
        let steps = self.finish_steps().len();
        match &mut self.overlay {
            Overlay::Finish { sel } => {
                let to = i.min(steps.saturating_sub(1));
                if *sel == to {
                    return Vec::new();
                }
                *sel = to;
                self.finish.scroll = 0;
                return self.on_step();
            }
            Overlay::Jump { sel, .. } => *sel = i,
            _ => {}
        }
        Vec::new()
    }

    /// The help (`?`) for the screen, or for the panel open on it.
    pub fn open_help(&mut self) {
        let over = std::mem::replace(&mut self.overlay, Overlay::Help);
        self.help_over = (over != Overlay::None).then_some(over);
        self.help_all = false;
    }

    /// `?` again while the help is open: it lists the keys that do nothing
    /// right now too. `false` when it has none hidden: then the key
    /// closes the help, as any other.
    fn help_more(&mut self) -> bool {
        let groups = super::help::help_groups(self, super::help::screen_actions(self));
        let hidden = super::help::help_shown(self, groups).1 > 0;
        self.help_all |= hidden;
        hidden
    }

    /// Run `a` once, without a count.
    pub fn on_action(&mut self, a: Action) -> Vec<Effect> {
        self.run_action(a, None)
    }

    /// Actions that work the same on every screen, then the screen's own.
    fn act(&mut self, a: Action, count: Option<u32>) -> Vec<Effect> {
        match a {
            Action::HelpOpen => {
                self.open_help();
                return Vec::new();
            }
            Action::ReviewReset => {
                self.overlay = Overlay::ConfirmReset;
                return Vec::new();
            }
            Action::ReviewRerun => return self.rerun_now(),
            Action::AskOpen => {
                self.open_ask();
                return Vec::new();
            }
            Action::FindUnit => return self.open_jump(),
            Action::GotoEditor => return self.edit(),
            // On the ask tile, `i` types the question.
            Action::NoteEdit if self.ask_focused() => {
                self.open_ask();
                return Vec::new();
            }
            Action::NoteEdit => {
                match self.selected().map(|u| u.id.clone()) {
                    Some(id) => self.edit_note(id),
                    None => self.status = "Select a file to write a note on it.".into(),
                }
                return Vec::new();
            }
            Action::NoteDelete => {
                self.delete_note();
                return Vec::new();
            }
            Action::ToolSettings => return vec![Effect::Settings],
            Action::SendFlagged => return self.send_flagged(),
            Action::FinishOpen => return self.open_finish(),
            Action::ToggleAutoAccepted => {
                self.toggle_auto();
                return Vec::new();
            }
            Action::ToggleSeverity => return self.toggle_severity(count),
            Action::ToggleFlagged => {
                self.toggle_flagged();
                return Vec::new();
            }
            Action::ToggleProposed => {
                self.toggle_proposed();
                return Vec::new();
            }
            Action::HistoryUndo => return self.undo(),
            Action::MarkUseful => return self.mark_finding(true, count),
            Action::MarkNotUseful => return self.mark_finding(false, count),
            Action::MoveNextHunk | Action::MovePrevHunk => {
                let times = count.unwrap_or(1) as usize;
                return self.jump_hunk(a == Action::MoveNextHunk, times);
            }
            Action::ScrollHalfDown | Action::ScrollHalfUp => {
                let half = (self.detail_rows.get() / 2).max(1) as isize;
                let by = if a == Action::ScrollHalfDown {
                    half
                } else {
                    -half
                };
                return self.scroll_detail(by);
            }
            Action::ScrollPageDown | Action::ScrollPageUp => {
                let page = self.detail_rows.get().saturating_sub(2).max(1) as isize;
                let by = if a == Action::ScrollPageDown {
                    page
                } else {
                    -page
                };
                return self.scroll_detail(by);
            }
            Action::ToolFix => return self.propose_fix(),
            Action::FixApply => return self.apply_hunks(false),
            Action::FixApplyAll => return self.apply_hunks(true),
            Action::SendSession => return self.send_to_session(),
            _ => {}
        }
        if self.in_pane()
            && let Some(effects) = self.pane_action(a, count)
        {
            return effects;
        }
        self.queue_action(a, count)
    }

    /// Ask `kind` about unit `id` unless it is answered or in flight. It
    /// never stops to ask: the web is used once allowed (see
    /// [`App::web_allowed`]).
    pub(crate) fn dive_on(&mut self, id: &str, kind: DiveKind) -> Vec<Effect> {
        let web_ok = self.web_allowed();
        let Some(u) = self.review.unit_mut(id) else {
            return Vec::new();
        };
        if u.dive.results.contains_key(&kind) || u.dive_pending.contains(&kind) {
            return Vec::new();
        }
        u.dive_pending.insert(kind);
        vec![Effect::Dive {
            unit_id: id.to_string(),
            kind,
            web: web_ok && uses_web(kind),
        }]
    }

    /// Keys while the note line is open, a text input ([`Keymap::edit`]):
    /// every letter is text, `enter` saves, `esc` closes it and keeps the
    /// note as it was. Saving marks the note as written on the code as it
    /// is now; an empty note is no note.
    fn note_key(&mut self, k: Key) -> Vec<Effect> {
        let Overlay::Note { id, mut text } = self.overlay.clone() else {
            return Vec::new();
        };
        match self.keys.edit(k) {
            Edit::Cancel => self.overlay = Overlay::None,
            Edit::Submit => {
                self.overlay = Overlay::None;
                let note: String = text.chars().filter(|c| !c.is_control()).collect();
                let note: String = note.trim().chars().take(NOTE_MAX).collect();
                if !self.write_note(&id, &note) {
                    return Vec::new();
                }
                return vec![Effect::Save];
            }
            e => {
                if typed(&mut text, e, NOTE_MAX)
                    && let Overlay::Note { text: line, .. } = &mut self.overlay
                {
                    *line = text;
                }
            }
        }
        Vec::new()
    }

    /// Put `text` as the note on unit `id`, written on its code as it is
    /// now ([`decide::write_note`]); an empty text deletes the note. The
    /// server is told. Whether the unit is there.
    fn write_note(&mut self, id: &str, text: &str) -> bool {
        if !decide::write_note(&mut self.review, id, text) {
            return false;
        }
        self.ask_server(Ask::Note {
            unit: id.to_string(),
            text: (!text.is_empty()).then(|| text.to_string()),
        });
        true
    }

    // ---- Notes ------------------------------------------------------------

    /// Open the note editor on unit `id`, with its note.
    pub(crate) fn edit_note(&mut self, id: String) {
        let text = self
            .review
            .unit(&id)
            .map(|u| u.dive.note.clone())
            .unwrap_or_default();
        self.overlay = Overlay::Note { id, text };
    }

    /// `d`: ask before the note on the unit on show is deleted.
    fn delete_note(&mut self) {
        match self.selected() {
            Some(u) if !u.dive.note.trim().is_empty() => {
                self.overlay = Overlay::ConfirmDeleteNote { id: u.id.clone() };
            }
            _ => self.status = "No note here to delete.".into(),
        }
    }

    /// Go to unit `id`, closing any overlay: the cursor goes to its file,
    /// on that unit. `None` when the queue doesn't list it.
    pub(crate) fn go_to_unit(&mut self, id: &str) -> Option<Vec<Effect>> {
        let pos = self.position_of(id)?;
        self.overlay = Overlay::None;
        Some(self.move_sel(pos))
    }

    /// Put the queue's cursor on the unit at `to`: on its file's row, its
    /// folded directories opened, that unit selected.
    pub fn move_sel(&mut self, to: usize) -> Vec<Effect> {
        self.cursor_to(to);
        self.landed()
    }

    /// The cursor is on another row: what follows it.
    pub(crate) fn landed(&mut self) -> Vec<Effect> {
        let mut effects = self.ensure_prepared();
        effects.extend(self.propose_reached());
        effects
    }

    /// The queue's actions: moves over the tree's rows, `]]`/`[[` over the
    /// units, `a`/`f` on the unit the pane's cursor is on (then on to the
    /// next pending one), `V`, `l` to move the focus into the pane or to
    /// fold a directory, `h` to fold one or go to it, and `q` to quit (the
    /// review is saved, cursor and all). With the focus in the pane, see
    /// [`App::pane_action`] for the keys that do something else there.
    pub(crate) fn queue_action(&mut self, a: Action, count: Option<u32>) -> Vec<Effect> {
        let times = count.unwrap_or(1) as usize;
        match a {
            Action::MoveDown => return self.move_row(times as isize),
            Action::MoveUp => return self.move_row(-(times as isize)),
            Action::MoveFirst | Action::MoveLast if count.is_some() => {
                return self.go_to_row(times);
            }
            Action::MoveFirst => return self.move_row(isize::MIN / 2),
            Action::MoveLast => return self.move_row(isize::MAX / 2),
            Action::MoveNextUnit => return self.step_listed(true, times),
            Action::MovePrevUnit => return self.step_listed(false, times),
            Action::DecideAccept => return self.decide_in_queue(Decision::Accepted, count),
            Action::DecideFlag => return self.decide_in_queue(Decision::Investigate, count),
            Action::VisualStart => {
                let rows = self.rows();
                self.visual = self.cursor_row().map(|i| rows[i].id());
            }
            Action::ViewOpen => {
                if self.toggle_dir_at_cursor() {
                    return Vec::new();
                }
                // What its findings want proposed, as the cursor reaching
                // it asks.
                self.enter_pane();
                return self.propose_reached();
            }
            Action::ViewBack => return self.fold_or_parent(),
            Action::MoveNextPending => return self.jump_pending_file(true, times),
            Action::MovePrevPending => return self.jump_pending_file(false, times),
            Action::MoveNextFile => return self.jump_file(true, times),
            Action::MovePrevFile => return self.jump_file(false, times),
            Action::ViewClose => return vec![Effect::Save, Effect::Quit],
            _ => {}
        }
        Vec::new()
    }

    // ---- Ask --------------------------------------------------------------

    /// The questions about unit `id`, by index, oldest first: its chat.
    pub fn chat_of(&self, id: &str) -> Vec<usize> {
        let questions = self.review.questions.iter().enumerate();
        questions
            .filter(|(_, q)| q.unit.as_deref() == Some(id))
            .map(|(n, _)| n)
            .collect()
    }

    /// The links of the ask tile's conversation in the order they are
    /// drawn, with the question each belongs to: per answer, the related
    /// units that are in the list, then the code it shows.
    pub fn ask_links(&self) -> Vec<(usize, AskLink)> {
        let mut out = Vec::new();
        for n in self.selected_id().iter().flat_map(|id| self.chat_of(id)) {
            // An answer being written takes the old one's place.
            if self.live_text(n).is_some() {
                continue;
            }
            let Some(a) = &self.review.questions[n].answer else {
                continue;
            };
            for r in a.related.iter().filter(|r| self.listed(&r.id)) {
                out.push((n, AskLink::Unit(r.id.clone())));
            }
            for s in &a.shown {
                out.push((
                    n,
                    AskLink::Code {
                        file: s.cite.file.clone(),
                        line: s.cite.start,
                    },
                ));
            }
        }
        out
    }

    /// The answer's text so far while question `n` is on its way, once
    /// some came.
    pub fn live_text(&self, n: usize) -> Option<&str> {
        let live = self.ask.live.get(&n)?;
        (!live.text.is_empty()).then_some(live.text.as_str())
    }

    /// Whether unit `id` has a row in the list.
    pub fn listed(&self, id: &str) -> bool {
        self.order.iter().any(|&i| self.review.units[i].id == id)
    }

    /// Answered questions whose answer belongs with unit `id`, newest first.
    pub fn answers_for(&self, id: &str) -> Vec<&Question> {
        self.review
            .questions
            .iter()
            .rev()
            .filter(|q| q.answer.is_some() && q.unit.as_deref() == Some(id))
            .collect()
    }

    /// Note `text` as a question about `unit`, not asked yet; its index.
    /// `None` when it is blank.
    pub(crate) fn add_question(&mut self, text: &str, unit: Option<String>) -> Option<usize> {
        let text: String = text.chars().filter(|c| !c.is_control()).collect();
        let text = text.trim().to_string();
        if text.is_empty() {
            return None;
        }
        self.review.questions.push(Question {
            text,
            unit,
            ..Default::default()
        });
        Some(self.review.questions.len() - 1)
    }

    /// Have the agent answer question `index` (again), unless it is on its
    /// way. An earlier answer stays until the new one comes.
    pub(crate) fn ask_question(&mut self, index: usize) -> Vec<Effect> {
        let has_agent = self.has_agent;
        let Some(q) = self.review.questions.get_mut(index) else {
            return Vec::new();
        };
        if !has_agent {
            q.error = Some("no agent: asking needs one (`teer setup` picks it)".into());
            return vec![Effect::Save];
        }
        if !self.ask.pending.insert(index) {
            return Vec::new();
        }
        self.ask.live.remove(&index);
        q.error = None;
        vec![Effect::Save, Effect::Ask { index }]
    }

    /// What the agent does on question `index` while it answers, for as
    /// long as it is on its way.
    fn asking(&mut self, index: usize, progress: Progress) {
        if !self.ask.pending.contains(&index) {
            return;
        }
        let live = self.ask.live.entry(index).or_default();
        match progress {
            Progress::Step(s) => {
                live.step = Some(s);
                live.steps += 1;
            }
            Progress::Text(t) => live.text = t,
        }
    }

    /// The answer to question `index` came (or failed). A question asked
    /// with no unit on show goes with the unit the answer relates to most.
    fn answered(&mut self, index: usize, result: Result<Answer, String>) -> Vec<Effect> {
        self.ask.pending.remove(&index);
        self.ask.live.remove(&index);
        let Some(q) = self.review.questions.get_mut(index) else {
            return Vec::new();
        };
        match result {
            Ok(a) => {
                if q.unit.is_none() {
                    q.unit = a.related.first().map(|r| r.id.clone());
                }
                q.answer = Some(a);
                q.error = None;
            }
            Err(e) => {
                crate::log::write(&format!("question {} failed: {e}", index + 1));
                q.error = Some(e);
            }
        }
        vec![Effect::Save]
    }

    /// Follow link `i` of [`App::ask_links`]: a unit opens in the unit
    /// view, code in the editor.
    pub fn follow_ask_link(&mut self, i: usize) -> Vec<Effect> {
        let Some((_, link)) = self.ask_links().into_iter().nth(i) else {
            return Vec::new();
        };
        match link {
            AskLink::Code { file, line } => vec![Effect::Edit { file, line }],
            // The unit is shown in the code: the focus goes there.
            AskLink::Unit(id) => {
                let effects = self.go_to_unit(&id).unwrap_or_default();
                self.focus_ask(false);
                effects
            }
        }
    }

    /// Scroll the ask panel's conversation `by` lines; at the end it
    /// follows new lines.
    pub(crate) fn chat_scroll(&mut self, by: isize) -> Vec<Effect> {
        let max = self.ask.chat_max.get();
        // With no question yet the tile shows its top (the advice); a
        // conversation follows its end.
        let follows = (self.selected_id()).is_some_and(|id| !self.chat_of(&id).is_empty());
        let to = self
            .ask
            .chat_scroll
            .get()
            .unwrap_or(if follows { max } else { 0 })
            .saturating_add_signed(by)
            .min(max);
        self.ask
            .chat_scroll
            .set((to < max || !follows).then_some(to));
        Vec::new()
    }

    // ---- Triage in the list ---------------------------------------------

    /// Position of the next pending unit after `from` in `order`.
    pub fn next_pending_pos(&self, from: usize) -> Option<usize> {
        (from + 1..self.order.len()).find(|&p| self.pending_at(p))
    }

    /// Position of the previous pending unit before `from` in `order`.
    pub fn prev_pending_pos(&self, from: usize) -> Option<usize> {
        (0..from.min(self.order.len()))
            .rev()
            .find(|&p| self.pending_at(p))
    }

    pub(crate) fn pending_at(&self, pos: usize) -> bool {
        self.review.units[self.order[pos]].decision == Decision::Pending
    }

    /// After a decision: on to the next pending unit after `from` in list
    /// order, else the first pending one from the top; with nothing pending,
    /// the cursor stays where it is (the bottom bar says so). The cursor
    /// stays on the file of `from` while that has a pending unit: the next
    /// one below `from`, else its first.
    fn advance(&mut self, from: usize) -> Vec<Effect> {
        if from < self.order.len() {
            let file = self.file_range(from);
            let mut pending = (from + 1..file.end).chain(file.start..from);
            if let Some(p) = pending.find(|&p| self.pending_at(p)) {
                return self.unit_to(p);
            }
        }
        let next = self
            .next_pending_pos(from)
            .or_else(|| (0..from.min(self.order.len())).find(|&p| self.pending_at(p)));
        if let Some(p) = next {
            self.row_to(p);
        }
        self.landed()
    }

    /// Go to the `times`-th pending unit after (or, not `forward`, before)
    /// the cursor, or as far as there are.
    pub(crate) fn jump_pending(&mut self, forward: bool, times: usize) -> Vec<Effect> {
        let mut at = None;
        for _ in 0..times.max(1) {
            let from = at.unwrap_or(self.sel);
            let next = if forward {
                self.next_pending_pos(from)
            } else {
                self.prev_pending_pos(from)
            };
            match next {
                Some(p) => at = Some(p),
                None => break,
            }
        }
        match at {
            Some(p) => self.move_sel(p),
            None => {
                self.status = "No more pending units that way.".into();
                Vec::new()
            }
        }
    }

    /// The positions the cursor's row stands for: its file's units; on a
    /// directory, none, at the position of its first file.
    fn row_range(&self) -> std::ops::Range<usize> {
        match (&self.dir, self.order.is_empty()) {
            (_, true) => 0..0,
            (Some(_), _) => self.sel..self.sel,
            (None, _) => self.file_range(self.sel),
        }
    }

    /// `n`, `N` in the queue: go to the `times`-th file with a pending
    /// unit below (or, not `forward`, above) the cursor's row, or as far
    /// as there are.
    fn jump_pending_file(&mut self, forward: bool, times: usize) -> Vec<Effect> {
        let mut at = self.row_range();
        let mut found = None;
        for _ in 0..times.max(1) {
            let next = if forward {
                (at.end..self.order.len()).find(|&p| self.pending_at(p))
            } else {
                self.prev_pending_pos(at.start)
            };
            match next {
                Some(p) => {
                    at = self.file_range(p);
                    found = Some(p);
                }
                None => break,
            }
        }
        match found {
            Some(p) => {
                self.row_to(p);
                self.landed()
            }
            None => {
                self.status = "No more pending files that way.".into();
                Vec::new()
            }
        }
    }

    /// Go to the `times`-th file below the cursor's row, or (not
    /// `forward`) above, or as far as there are. No wrapping: from the
    /// last (first) file the cursor stays.
    pub(crate) fn jump_file(&mut self, forward: bool, times: usize) -> Vec<Effect> {
        let mut at = self.row_range();
        let mut found = None;
        for _ in 0..times.max(1) {
            let next = if forward {
                Some(at.end).filter(|&p| p < self.order.len())
            } else {
                at.start.checked_sub(1)
            };
            match next {
                Some(p) => {
                    at = self.file_range(p);
                    found = Some(at.start);
                }
                None => break,
            }
        }
        match found {
            Some(p) => {
                self.row_to(p);
                self.landed()
            }
            None => {
                self.status = if forward { "last file" } else { "first file" }.into();
                Vec::new()
            }
        }
    }

    /// Put the queue's cursor on the unit at `pos`, as a move over the
    /// units does: the pane scrolls to it.
    fn unit_to(&mut self, pos: usize) -> Vec<Effect> {
        let effects = self.move_sel(pos);
        self.pane_reveal.set(true);
        effects
    }

    /// `]]`, `[[` in the queue: the pane's cursor goes to the `times`-th
    /// listed unit below (above) the one it is on, decided or not, on into
    /// the next (previous) file at the end of this one, as far as there
    /// are units. From a directory, the first unit below it is the first.
    fn step_listed(&mut self, forward: bool, times: usize) -> Vec<Effect> {
        let Some(last) = self.order.len().checked_sub(1) else {
            return Vec::new();
        };
        let times = times.max(1);
        let to = match (forward, self.dir.is_some()) {
            (true, true) => self.sel + times - 1,
            (true, false) => self.sel + times,
            (false, _) => self.sel.saturating_sub(times),
        }
        .min(last);
        if to == self.sel && (self.dir.is_none() || !forward) {
            self.status = if forward { "last unit" } else { "first unit" }.into();
            return Vec::new();
        }
        self.unit_to(to)
    }

    /// `a`, `f`: decide the one unit the pane's cursor is on
    /// ([`App::decide_n`]: a count takes the next pending ones too), then
    /// move on to the next pending unit (see [`App::advance`]). On a directory nothing is decided.
    fn decide_in_queue(&mut self, d: Decision, count: Option<u32>) -> Vec<Effect> {
        let Some(u) = self.selected() else {
            if self.dir.is_some() {
                self.status = "Select a file to decide on it.".into();
            }
            return Vec::new();
        };
        if d == Decision::Accepted && count.is_none() && u.decision == d {
            self.status = "This unit is accepted already.".into();
            return Vec::new();
        }
        self.decide_n(d, count)
    }

    /// Apply `d` to the unit the cursor is at and move on to the next
    /// pending one, as one undo step.
    pub fn decide(&mut self, d: Decision) -> Vec<Effect> {
        self.decide_n(d, None)
    }

    /// Apply `d` to the unit the cursor is at and, with a count, the next
    /// `count - 1` pending ones, as one undo step; then move on to the next
    /// pending unit (see [`App::advance`]). A flag is only a mark: `i`
    /// writes a note, and `f` again (with no count) takes the flag back.
    fn decide_n(&mut self, d: Decision, count: Option<u32>) -> Vec<Effect> {
        let Some(id) = self.cursor_id() else {
            return Vec::new();
        };
        let flagged = self
            .review
            .unit(&id)
            .is_some_and(|u| u.decision == Decision::Investigate);
        if d == Decision::Investigate && count.is_none() && flagged {
            return self.unflag(&[id]);
        }
        let mut ids = vec![id];
        let mut at = self.sel;
        for _ in 1..count.unwrap_or(1) {
            let Some(p) = self.next_pending_pos(at) else {
                break;
            };
            ids.push(self.review.units[self.order[p]].id.clone());
            at = p;
        }
        let n = self.decide_ids(&ids, d);
        if count.is_some() {
            self.status = decided_status(d, n);
        }
        let mut effects = vec![Effect::Save];
        effects.extend(self.advance(self.sel));
        // A flag asks for a proposed change to what it marks.
        if d == Decision::Investigate {
            effects.extend(self.propose_reached());
        }
        effects
    }

    /// `f` again on flagged units: they are pending again, as one undo
    /// step, and the cursor stays on them.
    pub(crate) fn unflag(&mut self, ids: &[String]) -> Vec<Effect> {
        let n = self.decide_ids(ids, Decision::Pending);
        self.status = if n == 1 {
            "Flag removed.".into()
        } else {
            format!("Flag removed from {}.", units(n))
        };
        if let Some(p) = ids.first().and_then(|id| self.position_of(id)) {
            self.cursor_to(p);
        }
        vec![Effect::Save]
    }

    /// `a` or `f` in visual mode: decide the pending units of every file
    /// of the selection (a folded directory stands for its files) as one
    /// undo step, leave visual mode and move on to the next pending unit
    /// after it.
    fn decide_visual(&mut self, a: Action) -> Vec<Effect> {
        let rows = self.visual_rows();
        self.visual = None;
        let Some(rows) = rows else {
            return Vec::new();
        };
        let at = self.units_of_rows(rows);
        let ids: Vec<String> = at
            .iter()
            .filter(|&&p| self.pending_at(p))
            .map(|&p| self.review.units[self.order[p]].id.clone())
            .collect();
        let Some(&hi) = at.last().filter(|_| !ids.is_empty()) else {
            self.status = "Nothing pending in the selection.".into();
            return Vec::new();
        };
        let d = if a == Action::DecideFlag {
            Decision::Investigate
        } else {
            Decision::Accepted
        };
        let n = self.decide_ids(&ids, d);
        self.status = decided_status(d, n);
        let mut effects = vec![Effect::Save];
        effects.extend(self.advance(hi));
        if d == Decision::Investigate {
            effects.extend(self.propose_reached());
        }
        effects
    }

    /// Where unit `id` is listed, if it is.
    pub(crate) fn position_of(&self, id: &str) -> Option<usize> {
        self.order
            .iter()
            .position(|&i| self.review.units[i].id == id)
    }

    /// Set each of `ids` to `d` and record that as one undo step. Accepting
    /// a unit whose note was written on code that changed since puts the
    /// note away (Phase 7). How many changed.
    pub(crate) fn decide_ids(&mut self, ids: &[String], d: Decision) -> usize {
        let each: Vec<(String, Decision)> = ids.iter().map(|id| (id.clone(), d)).collect();
        self.decide_each(&each, d == Decision::Accepted)
    }

    /// Set each unit to its decision as one undo step
    /// ([`decide::decide`]), and list the units again (who accepted them;
    /// see [`settle`]). With `archive`, a unit this accepts puts away its
    /// note when the code changed since it was written
    /// ([`Unit::archive_note`]); the step holds that, so `u` brings the
    /// note back. The server is told of each unit that changes. How many
    /// changed.
    pub(crate) fn decide_each(&mut self, each: &[(String, Decision)], archive: bool) -> usize {
        let asks: Vec<Ask> = (each.iter())
            .filter(|(id, d)| self.review.unit(id).is_some_and(|u| u.decision != *d))
            .map(|(id, d)| Ask::decide(id, *d))
            .collect();
        let n = decide::decide(&mut self.review, each, archive);
        for ask in asks {
            self.ask_server(ask);
        }
        self.reorder();
        n
    }

    /// `u`: put back what the last step changed (the decisions and the
    /// notes it put away), and go to its first unit. On a file
    /// whose units are all accepted for you (listed with `za`), take that
    /// back instead: they are pending again, as a step of its own.
    pub fn undo(&mut self) -> Vec<Effect> {
        if let Some(file) = self
            .selected()
            .filter(|u| u.auto_accepted())
            .map(|u| u.file.clone())
        {
            let ids: Vec<String> = self
                .file_units(&file)
                .map(|p| &self.review.units[self.order[p]])
                .filter(|u| u.auto_accepted())
                .map(|u| u.id.clone())
                .collect();
            let n = self.decide_ids(&ids, Decision::Pending);
            self.status = format!("{} pending again, no longer accepted for you.", units(n));
            return vec![Effect::Save];
        }
        let Some(step) = self.undo_step() else {
            // A step another client made: the server takes it back, and
            // its answer shows what it was.
            if self.link.as_ref().is_some_and(|l| l.can_undo()) {
                self.ask_server(Ask::Undo);
                self.status = "Took back the last step of the review.".into();
            } else {
                self.status = "Nothing to undo.".into();
            }
            return Vec::new();
        };
        if let Some(m) = step.marks.first() {
            self.status = match m.before {
                Some(true) => "Marked useful again.",
                Some(false) => "Marked not useful again.",
                None => "Mark taken off.",
            }
            .into();
        }
        self.reorder();
        let mut effects = vec![Effect::Save];
        effects.extend(self.show_step(&step));
        effects
    }

    /// Take the last step of this session back ([`decide::undo`]). With a
    /// server, it takes back as many of its steps as this one was sent as:
    /// one for each unit decided and for each mark it has. A mark the
    /// server has is put back here without a line in the log of marks: the
    /// server writes that line.
    fn undo_step(&mut self) -> Option<Step> {
        let Some(link) = &self.link else {
            return decide::undo(&mut self.review);
        };
        let last = self.review.history.undo.last()?;
        let theirs: Vec<bool> = (last.marks.iter())
            .map(|m| {
                let u = self.review.unit(&m.id);
                let found = u.and_then(|u| {
                    let c = crate::review::comments::comments(u);
                    let c = c.into_iter().find(|c| c.key == m.finding)?;
                    link.finding(u, &c)
                });
                found.is_some()
            })
            .collect();
        let step = if theirs.contains(&true) {
            let step = self.review.history.undo()?;
            for (m, theirs) in step.marks.iter().zip(&theirs).rev() {
                if !theirs {
                    self.review.set_useful(&m.id, &m.finding, m.before);
                } else if let Some(u) = self.review.unit_mut(&m.id) {
                    super::link::put_mark(u, &m.finding, m.before);
                }
            }
            step
        } else {
            decide::undo(&mut self.review)?
        };
        let sent = step.changes.len() + theirs.iter().filter(|t| **t).count();
        for _ in 0..sent {
            self.ask_server(Ask::Undo);
        }
        Some(step)
    }

    /// Put the cursor of the screen on show on the first unit `step` changed.
    fn show_step(&mut self, step: &Step) -> Vec<Effect> {
        let first = (step.changes.first().map(|c| &c.id))
            .or(step.notes.first().map(|n| &n.id))
            .or(step.marks.first().map(|m| &m.id))
            .cloned();
        let Some(first) = first else {
            return Vec::new();
        };
        match self.position_of(&first) {
            Some(pos) => self.unit_to(pos),
            None => Vec::new(),
        }
    }

    // ---- Editor and reset ------------------------------------------------

    /// Open the current unit's file in the editor, at the unit's first line.
    fn edit(&mut self) -> Vec<Effect> {
        match self.selected() {
            Some(u) => {
                // A whole file opens at its first change, not at its top;
                // with the focus in the pane, every unit does.
                let first = (u.kind == UnitKind::File || self.in_pane())
                    .then(|| crate::review::diff::first_change(&self.review, u))
                    .flatten();
                vec![Effect::Edit {
                    file: u.file.clone(),
                    line: first.unwrap_or(u.display_line()).max(1),
                }]
            }
            None => Vec::new(),
        }
    }

    /// Forget every decision, as if nothing had been looked at: units with
    /// no behavior change are accepted for you again, the rest pending. One
    /// undo step, so `u` brings them back.
    fn reset(&mut self) -> Vec<Effect> {
        let auto = self.cfg.auto_accept;
        let mut each = Vec::new();
        for (u, a) in self.review.units.iter_mut().zip(&self.levels) {
            let d = if accepted_for_you(a.level, auto) {
                u.accepted_by = Some(AcceptedBy::Auto);
                Decision::Accepted
            } else {
                Decision::Pending
            };
            each.push((u.id.clone(), d));
        }
        self.visual = None;
        self.decide_each(&each, false);
        self.status = "Reset: nothing is marked as looked at.".into();
        vec![Effect::Save]
    }

    /// How many decisions `:e!` resets: one per unit, pending ones and
    /// those accepted for you too.
    pub fn reset_count(&self) -> usize {
        self.review.units.len()
    }

    /// `:e!`, confirmed: forget every decision ([`App::reset`], one undo
    /// step), then re-run the review now; the units accepted for you are
    /// weighed again on the new code.
    fn reset_and_rerun(&mut self) -> Vec<Effect> {
        let mut effects = self.reset();
        effects.extend(self.rerun_now());
        self.status = "Reset every decision. Re-running the review…".into();
        effects
    }

    // ---- Fix loop (Phase 7) ----------------------------------------------

    /// `:e`: re-run the review now, decisions kept; on a pull request, on
    /// the head it has now, fetched again. Waiting for sent notes ends.
    fn rerun_now(&mut self) -> Vec<Effect> {
        self.waiting = None;
        self.status = match &self.review.pr {
            Some(pr) => format!("Fetching PR #{} and re-running the review…", pr.number),
            None => "Re-running the review…".into(),
        };
        vec![Effect::Rerun]
    }

    /// The notes went to the agent CLI `cli` (see [`Effect::OpenAgent`])
    /// and it exited: that is the signal its changes are in, so the review
    /// re-runs now, without a key.
    pub fn agent_returned(&mut self, cli: Provider) -> Vec<Effect> {
        self.fix_by = Some(ChangedBy::Agent(cli));
        let effects = self.rerun_now();
        self.status = format!("Back from {}. Re-running the review…", cli.title());
        effects
    }

    /// `notes` flagged units were sent to an agent teer doesn't run: wait for
    /// their changes on the queue, read-only, until the files have changed
    /// and settled (see [`App::watch_due`]), or `q`.
    pub fn start_waiting(&mut self, notes: usize) {
        self.overlay = Overlay::None;
        self.visual = None;
        self.leave_pane();
        self.fix_by = Some(ChangedBy::Sent);
        self.waiting = Some(Waiting {
            notes,
            quiet: crate::watch::Quiet::new(self.cfg.fix_loop.quiet()),
            next: Some(Instant::now()),
        });
        self.status = self.waiting_line();
    }

    /// `q` while waiting: the queue as before; `:e` re-runs later.
    fn stop_waiting(&mut self) {
        self.waiting = None;
        self.status = format!(
            "Stopped waiting. {} re-runs the review once the changes are in.",
            self.keys.label(Action::ReviewRerun)
        );
    }

    /// What the status line says while waiting.
    pub fn waiting_line(&self) -> String {
        let Some(w) = &self.waiting else {
            return String::new();
        };
        let q = self.keys.label(Action::ViewClose);
        if w.quiet.changing() {
            return format!(
                "Files are changing… the review re-runs once they're quiet for {} ({q} to stop waiting)",
                seconds(w.quiet.period())
            );
        }
        let sent = if w.notes == 1 {
            "the flagged unit".to_string()
        } else {
            format!("the {}", super::flow::flagged(w.notes))
        };
        format!("Waiting for the changes to {sent}… ({q} to stop waiting)")
    }

    /// While waiting, whether to look at the working tree at `now`: the
    /// repository to look at. The look is then on its way, and what it saw
    /// comes back as [`AppEvent::Tree`]. The runtime asks on every tick.
    pub fn watch_due(&mut self, now: Instant) -> Option<PathBuf> {
        let w = self.waiting.as_mut()?;
        if w.next.is_none_or(|t| now < t) {
            return None;
        }
        w.next = None;
        Some(self.review.repo_root.clone())
    }

    /// The tree as a look saw it at `at`: once it changed and then stayed
    /// the same for `fix_loop.quiet_seconds`, waiting ends and the review
    /// re-runs. Else the next look is due a little later.
    fn tree_seen(
        &mut self,
        seen: Result<crate::watch::Snapshot, String>,
        at: Instant,
    ) -> Vec<Effect> {
        let Some(w) = self.waiting.as_mut() else {
            return Vec::new();
        };
        w.next = Some(at + crate::watch::every(w.quiet.period()));
        match seen {
            Ok(s) => {
                let was = w.quiet.changing();
                if w.quiet.see(s, at) {
                    self.waiting = None;
                    self.status = "The files are quiet. Re-running the review…".into();
                    return vec![Effect::Rerun];
                }
                if !was && w.quiet.changing() {
                    self.status = self.waiting_line();
                }
            }
            Err(e) => self.status = format!("Couldn't look at the files: {e}"),
        }
        Vec::new()
    }

    /// A re-run's review is in. Decisions carry over by unit and code
    /// (`store::merge_previous`); the cursor goes to the first unit it
    /// changed or added, and the status says how many changed and by whom.
    fn reran(&mut self, mut new: Review) -> Vec<Effect> {
        crate::review::store::merge_previous(&mut new, &self.review);
        new.agent_session = self.review.agent_session.clone();
        let changed = crate::review::store::changed_units(&new, &self.review);
        // Units no longer in the change: as they were at the base again.
        let gone = self
            .review
            .units
            .iter()
            .filter(|u| !u.auto_accepted() && new.unit(&u.id).is_none())
            .count();
        // Positions in the old order mean nothing in the new review:
        // remember ids, drop the positions, restore by id.
        let keep = self.cursor_id();
        self.review = new;
        self.committed = None;
        self.finish = Default::default();
        self.summary_asked = false;
        self.order.clear();
        self.sel = 0;
        self.visual = None;
        self.waiting = None;
        self.changed = changed.into_iter().collect();
        self.rebuild_order();
        // Units accepted for you are no news.
        self.changed
            .retain(|id| self.review.unit(id).is_some_and(|u| !u.auto_accepted()));
        let first_changed = (0..self.order.len())
            .find(|&p| self.changed.contains(&self.review.units[self.order[p]].id));
        if let Some(pos) = first_changed {
            self.cursor_to(pos);
        } else if let Some(pos) = keep.and_then(|id| self.position_of(&id)) {
            self.sel = pos;
        }
        let by = self
            .fix_by
            .take()
            .map_or("since the last run".to_string(), ChangedBy::words);
        self.status = match (self.changed.len(), gone) {
            (0, 0) => format!("Nothing changed {by}."),
            (n, 0) => format!("{} changed {by}.", units(n)),
            (0, g) => format!("{} left the review {by}: as at the base again.", units(g)),
            (n, g) => format!(
                "{} changed {by}; {} left the review, as at the base again.",
                units(n),
                g
            ),
        };
        // A fix round ends with the re-run.
        if let Some(line) = self.flow_reran() {
            self.status = format!("{} {line}", self.status);
        }
        let mut effects = vec![Effect::Save];
        effects.extend(self.prepare_start());
        effects.extend(self.propose_reached());
        effects
    }

    // ---- Background events ----------------------------------------------

    pub fn on_app_event(&mut self, ev: AppEvent) -> Vec<Effect> {
        let effects = self.app_event(ev);
        self.save_cursor(effects)
    }

    /// [`App::on_app_event`], before the cursor is saved.
    fn app_event(&mut self, ev: AppEvent) -> Vec<Effect> {
        match ev {
            AppEvent::Answer { index, result } => return self.answered(index, result),
            AppEvent::Asking { index, progress } => self.asking(index, progress),
            AppEvent::CommitDrafted(r) => self.commit_drafted(r),
            AppEvent::PrReviewed { verdict, result } => return self.posted(verdict, result),
            AppEvent::Prep(p) => {
                self.review.apply(p);
                self.rebuild_order();
                // Its statements are in: what the cursor's file wants now.
                let mut effects = self.propose_reached();
                if !self.review.units.iter().any(|u| u.prep == Prep::Pending) {
                    effects.push(Effect::Save);
                    // Every unit described: one more cheap call sums the change up.
                    if self.can_ask()
                        && !self.summary_asked
                        && crate::review::intent::wants_summary(&self.review)
                    {
                        self.summary_asked = true;
                        effects.push(Effect::Summarize);
                    }
                }
                return effects;
            }
            AppEvent::Summary(r) => match r {
                Ok(s) => {
                    self.review.intent.summary = Some(s);
                    return vec![Effect::Save];
                }
                Err(e) => crate::log::write(&format!("summing up the change failed: {e}")),
            },
            AppEvent::Rerun(Ok(new)) => {
                self.rerun_ended();
                return self.reran(*new);
            }
            AppEvent::Rerun(Err(e)) => {
                self.rerun_ended();
                self.status = format!("Re-run failed: {e}");
            }
            AppEvent::Server(ev) => return self.server_event(ev),
            AppEvent::Tree { seen, at } => return self.tree_seen(seen, at),
            AppEvent::Sessions {
                targets,
                pi,
                text,
                what,
            } => return self.sessions_found(targets, pi, text, what),
            AppEvent::PiExtension(result) => return self.pi_installed(result),
            AppEvent::Sent {
                target,
                text,
                result,
            } => return self.sent(&target, text, result),
            AppEvent::FixApplied {
                unit_id,
                hunks,
                result,
            } => return self.fix_applied(&unit_id, &hunks, result),
            AppEvent::Dive(ev) => {
                // About code a re-run changed since it was asked: dropped
                // without a word (see `Review::apply_dive`).
                let current = self.review.is_current(&ev);
                // A proposed change is back: one teer asked for by itself
                // fails without a word, and the next may be asked.
                let fix_back = match &ev {
                    DiveEvent::Proposed { id, .. } => Some(id.clone()),
                    DiveEvent::Failed { id, kind, .. } if *kind == DiveKind::Fix => {
                        Some(id.clone())
                    }
                    _ => None,
                };
                let quiet = fix_back.as_deref().is_some_and(|id| self.fix_came_back(id));
                match &ev {
                    DiveEvent::Progress { id, kind, text } => {
                        self.progress.insert((id.clone(), *kind), text.clone());
                    }
                    DiveEvent::Ready { id, kind, .. } => {
                        self.progress.remove(&(id.clone(), *kind));
                    }
                    DiveEvent::Proposed { id, .. } => {
                        self.progress.remove(&(id.clone(), DiveKind::Fix));
                    }
                    DiveEvent::Failed {
                        id, kind, error, ..
                    } => {
                        self.progress.remove(&(id.clone(), *kind));
                        if current && !quiet {
                            self.status = format!("Question ({kind:?}) failed: {error}");
                        }
                    }
                }
                if !current {
                    return Vec::new();
                }
                let mut effects = Vec::new();
                if self.review.apply_dive(&ev) {
                    effects.push(Effect::Save);
                }
                if fix_back.is_some() {
                    // A change just proposed joins the list of them.
                    if self.proposed_only {
                        self.reorder();
                    }
                    effects.extend(self.propose_reached());
                }
                return effects;
            }
        }
        Vec::new()
    }
}

/// Why there is no agent when the user asked for none; the review list
/// doesn't repeat it as a banner.
pub const NO_AGENT: &str = "running with --no-agent";

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::review::model::{UnitKind, UnitStatus};

    pub(crate) fn app(n: usize) -> App {
        let units = (0..n)
            .map(|i| Unit {
                id: format!("u{i}"),
                file: PathBuf::from(format!("f{}.rs", i / 3)),
                symbol: format!("s{i}"),
                kind: UnitKind::Function,
                status: UnitStatus::Changed,
                old_range: None,
                new_range: None,
                nested: Vec::new(),
                renamed_from: None,
                fingerprint: String::new(),
                changes: Vec::new(),
                prep: Prep::Skipped,
                callers: Vec::new(),
                callees: Vec::new(),
                decision: Decision::Pending,
                summary: None,
                explain: None,
                nbc_reason: None,
                dive: Default::default(),
                accepted_by: None,
                reasons: Vec::new(),
                dive_pending: Default::default(),
                checks: Default::default(),
                security: Vec::new(),
                signature: None,
            })
            .collect();
        let review = Review {
            id: "t".into(),
            repo_root: PathBuf::new(),
            base: String::new(),
            head: String::new(),
            head_commit: String::new(),
            agent_session: None,
            pr: None,
            intent: Default::default(),
            created_at: chrono::Utc::now(),
            files: Vec::new(),
            units,
            skipped: Vec::new(),
            graph: Default::default(),
            questions: Vec::new(),
            version: 0,
            history: Default::default(),
            branch: None,
            cursor: None,
            severity: None,
            flow: Default::default(),
        };
        let mut a = App::new(review, Config::default(), Keymap::default());
        a.sel = 0;
        a
    }

    fn dec(a: &App, i: usize) -> Decision {
        a.review.units[i].decision
    }

    /// Type `keys` (Neovim notation).
    fn press(a: &mut App, keys: &str) -> Vec<Effect> {
        crate::keymap::parse_keys(keys)
            .unwrap()
            .into_iter()
            .flat_map(|k| a.on_key(k))
            .collect()
    }

    fn decisions(a: &App) -> Vec<Decision> {
        a.review.units.iter().map(|u| u.decision).collect()
    }

    #[test]
    fn decide_selected_advances_and_undoes() {
        let mut a = app(3);
        a.decide(Decision::Accepted);
        assert_eq!(dec(&a, 0), Decision::Accepted);
        assert_eq!(a.sel, 1);
        a.undo();
        assert_eq!(dec(&a, 0), Decision::Pending);
    }

    #[test]
    fn next_pending_skips_decided_and_files_jump() {
        let mut a = app(7);
        a.review.units[1].decision = Decision::Accepted;
        a.review.units[2].decision = Decision::Investigate;
        assert_eq!(a.next_pending_pos(0), Some(3));
        assert_eq!(a.prev_pending_pos(3), Some(0));
        assert_eq!(a.prev_pending_pos(0), None);
        a.on_action(Action::MoveNextFile);
        assert_eq!(a.sel, 3);
        a.on_action(Action::MoveNextFile);
        assert_eq!(a.sel, 6);
        a.on_action(Action::MovePrevFile);
        assert_eq!(a.sel, 3);
    }

    /// The row the cursor is on.
    fn row(a: &App) -> usize {
        a.cursor_row().expect("a row under the cursor")
    }

    /// `ids[k]` in file `files[k]`, each at line `k + 1`.
    fn tree_app(files: &[&str]) -> App {
        let mut a = app(files.len());
        for (k, (u, file)) in a.review.units.iter_mut().zip(files).enumerate() {
            u.file = PathBuf::from(file);
            u.new_range = Some(crate::review::model::Range::new(k as u32 + 1, k as u32 + 1));
        }
        a.rebuild_order();
        a.sel = 0;
        a
    }

    fn skipped(path: &str) -> crate::git::SkippedFile {
        crate::git::SkippedFile {
            path: PathBuf::from(path),
            status: crate::git::FileStatus::Modified,
            why: "binary".into(),
        }
    }

    /// The tree as text: a row's indent, `+` on a folded directory, `!` on
    /// a file teer can't show, and `<` on the cursor's row.
    fn tree(a: &App) -> Vec<String> {
        let at = a.cursor_row();
        a.rows()
            .iter()
            .enumerate()
            .map(|(i, r)| {
                let mark = match r.kind {
                    RowKind::Dir if r.folded => "+",
                    RowKind::Skipped => "!",
                    _ => "",
                };
                let cursor = if at == Some(i) { " <" } else { "" };
                format!("{}{mark}{}{cursor}", "  ".repeat(r.depth), r.name)
            })
            .collect()
    }

    #[test]
    fn the_units_are_listed_by_file_in_tree_order_then_by_line() {
        // In the review's order: a file at the root, a deep one, two units
        // of one file out of line order.
        let mut a = tree_app(&["z.rs", "src/tui/x.rs", "src/a.rs", "src/a.rs", "docs/d.md"]);
        a.review.units[2].new_range = Some(crate::review::model::Range::new(40, 41));
        a.review.units[3].new_range = Some(crate::review::model::Range::new(7, 8));
        a.rebuild_order();
        assert_eq!(listed_ids(&a), ["u4", "u1", "u3", "u2", "u0"]);
        assert_eq!(
            tree(&a),
            [
                "docs", "  d.md <", "src", "  tui", "    x.rs", "  a.rs", "z.rs"
            ]
        );
        assert_eq!(a.file_units(std::path::Path::new("src/a.rs")), 2..4);
    }

    #[test]
    fn the_cursor_moves_over_files_and_directories_and_skips_what_teer_cannot_show() {
        let mut a = tree_app(&["src/a.rs", "src/tui/x.rs", "z.rs"]);
        a.review.skipped = vec![skipped("src/logo.png"), skipped("y.bin")];
        assert_eq!(
            tree(&a),
            [
                "src",
                "  tui",
                "    x.rs <",
                "  a.rs",
                "  !logo.png",
                "!y.bin",
                "z.rs"
            ]
        );
        // A file: its lead unit is selected. A directory: none.
        assert_eq!(a.selected_id().as_deref(), Some("u1"));
        press(&mut a, "gg");
        assert_eq!(
            (row(&a), a.on_dir()),
            (0, Some(std::path::Path::new("src")))
        );
        assert_eq!(a.selected_id(), None);
        press(&mut a, "jjj");
        assert_eq!((row(&a), a.selected_id().as_deref()), (3, Some("u0")));
        // Down from `a.rs`: over the two rows nobody selects.
        press(&mut a, "j");
        assert_eq!(tree(&a)[6], "z.rs <");
        press(&mut a, "j");
        assert_eq!(row(&a), 6, "the last row");
        press(&mut a, "k");
        assert_eq!(tree(&a)[3], "  a.rs <");
        // `5gg` is the fifth row: one the cursor skips, so the next.
        press(&mut a, "5gg");
        assert_eq!(row(&a), 6);
        // Unit actions do nothing on a directory.
        press(&mut a, "ggi");
        assert_eq!(a.overlay, Overlay::None);
        assert_eq!(a.status, "Select a file to write a note on it.");
        press(&mut a, "a");
        assert_eq!(decisions(&a), vec![Pend; 3]);
        assert_eq!(a.status, "Select a file to decide on it.");
        press(&mut a, "K");
        assert!(!a.in_pane());
        assert_eq!(a.status, "Select a file to ask about it.");
        // `l` on a directory folds it: the focus stays on the tree.
        press(&mut a, "l");
        assert!(!a.in_pane() && !a.pane.focus);
    }

    #[test]
    fn l_folds_a_directory_and_h_folds_it_or_goes_to_it() {
        let mut a = tree_app(&["src/a.rs", "src/tui/x.rs", "z.rs"]);
        assert_eq!(tree(&a), ["src", "  tui", "    x.rs <", "  a.rs", "z.rs"]);
        // From a file, `h` goes to its directory; there it folds it.
        press(&mut a, "h");
        assert_eq!(tree(&a), ["src", "  tui <", "    x.rs", "  a.rs", "z.rs"]);
        press(&mut a, "h");
        assert_eq!(tree(&a), ["src", "  +tui <", "  a.rs", "z.rs"]);
        assert!(a.folded.contains(std::path::Path::new("src/tui")));
        // From a folded directory `h` goes to the one it is in.
        press(&mut a, "h");
        assert_eq!(tree(&a), ["src <", "  +tui", "  a.rs", "z.rs"]);
        press(&mut a, "h");
        assert_eq!(tree(&a), ["+src <", "z.rs"]);
        assert!(!a.in_pane());
        // Folded and at the top: `h` has nowhere to go.
        press(&mut a, "h");
        assert_eq!(tree(&a), ["+src <", "z.rs"]);
        // Over a folded directory the cursor goes on to the next row.
        press(&mut a, "j");
        assert_eq!(tree(&a), ["+src", "z.rs <"]);
        press(&mut a, "h");
        assert_eq!(tree(&a), ["+src", "z.rs <"], "a file at the root stays");
        // `l` and `enter` open it again, and fold it.
        press(&mut a, "kl");
        assert_eq!(tree(&a), ["src <", "  +tui", "  a.rs", "z.rs"]);
        press(&mut a, "j<cr>");
        assert_eq!(tree(&a), ["src", "  tui <", "    x.rs", "  a.rs", "z.rs"]);
        press(&mut a, "l");
        assert_eq!(tree(&a), ["src", "  +tui <", "  a.rs", "z.rs"]);
        // A click selects a row; on a directory it folds or opens it too.
        a.click_row("src/tui/");
        assert_eq!(tree(&a), ["src", "  tui <", "    x.rs", "  a.rs", "z.rs"]);
        a.click_row("z.rs");
        assert_eq!(tree(&a)[4], "z.rs <");
        a.click_row("nothing/");
        assert_eq!(tree(&a)[4], "z.rs <");
    }

    #[test]
    fn a_fold_is_kept_when_the_units_are_listed_again_and_after_a_rerun() {
        let mut a = tree_app(&["src/a.rs", "src/tui/x.rs", "z.rs"]);
        press(&mut a, "hh");
        let folded = ["src", "  +tui <", "  a.rs", "z.rs"];
        assert_eq!(tree(&a), folded);
        a.rebuild_order();
        assert_eq!(tree(&a), folded);
        let new = Box::new(a.review.clone());
        a.on_app_event(AppEvent::Rerun(Ok(new)));
        assert_eq!(tree(&a), folded);
        // A directory that is listed no more leaves the cursor on a file.
        let mut new = a.review.clone();
        new.units.retain(|u| u.id == "u2");
        a.on_app_event(AppEvent::Rerun(Ok(Box::new(new))));
        assert_eq!(tree(&a), ["z.rs <"]);
        assert_eq!(a.on_dir(), None);
    }

    #[test]
    fn a_jump_to_a_unit_selects_its_file_and_opens_the_folds_over_it() {
        let mut a = tree_app(&["src/a.rs", "src/tui/x.rs", "src/tui/x.rs", "z.rs"]);
        a.toggle_dir(std::path::Path::new("src/tui"));
        a.toggle_dir(std::path::Path::new("src"));
        press(&mut a, "G");
        assert_eq!(tree(&a), ["+src", "z.rs <"]);
        assert!(a.go_to_unit("u2").is_some());
        assert_eq!(tree(&a), ["src", "  tui", "    x.rs <", "  a.rs", "z.rs"]);
        assert!(a.folded.is_empty());
        assert_eq!(a.selected_id().as_deref(), Some("u2"));
        // The find list does the same.
        a.toggle_dir(std::path::Path::new("src"));
        press(&mut a, "G/s0<cr>");
        assert_eq!(tree(&a)[3], "  a.rs <");
        // The next pending file too.
        a.toggle_dir(std::path::Path::new("src"));
        press(&mut a, "Gk");
        assert_eq!(tree(&a), ["+src <", "z.rs"]);
        press(&mut a, "n");
        assert_eq!(tree(&a)[2], "    x.rs <");
    }

    #[test]
    fn the_lead_unit_is_the_most_critical_pending_one_then_the_most_critical() {
        // u0..u2 in f0.rs, by line.
        let mut a = app(6);
        let f0 = std::path::Path::new("f0.rs");
        assert_eq!(a.lead_pos(f0), Some(0), "the first by line among equals");
        a.levels[2].level = Level::Attention;
        a.levels[1].level = Level::Look;
        // Come to over the rows, the file's lead unit is selected.
        press(&mut a, "jk");
        assert_eq!(a.selected_id().as_deref(), Some("u2"));
        // `l` moves the focus into the pane, on it.
        press(&mut a, "l");
        assert!(a.in_pane());
        assert_eq!(a.selected_id().as_deref(), Some("u2"));
        press(&mut a, "h");
        assert!(!a.in_pane());
        // Decided, it gives way to the pending one that needs the most.
        a.review.units[2].decision = Acc;
        press(&mut a, "jk");
        assert_eq!(a.selected_id().as_deref(), Some("u1"));
        // Nothing pending: the most critical of them all.
        a.review.units[0].decision = Acc;
        a.review.units[1].decision = Flag;
        press(&mut a, "jk");
        assert_eq!(a.selected_id().as_deref(), Some("u2"));
        assert_eq!(a.lead_pos(std::path::Path::new("nope.rs")), None);
        // The note, the tools and the editor act on it.
        press(&mut a, "i");
        assert!(matches!(&a.overlay, Overlay::Note { id, .. } if id == "u2"));
        // A jump to a unit selects that unit, on its file's row.
        press(&mut a, "<esc>");
        assert!(a.go_to_unit("u0").is_some());
        assert_eq!((row(&a), a.selected_id().as_deref()), (0, Some("u0")));
        press(&mut a, "l");
        assert_eq!(a.selected_id().as_deref(), Some("u0"));
        // Back on the tree, the unit it was on stays selected.
        press(&mut a, "h");
        assert!(!a.in_pane());
        assert_eq!(a.selected_id().as_deref(), Some("u0"));
        // After a decision the cursor is on the next file's lead unit.
        a.levels[4].level = Level::Look;
        a.review.units[0].decision = Pend;
        press(&mut a, "a");
        assert_eq!((row(&a), a.selected_id().as_deref()), (1, Some("u4")));
    }

    #[test]
    fn on_its_files_lead_unit_the_selection_goes_with_the_lead_as_levels_change() {
        let needs_a_close_look = |a: &mut App, i: usize| {
            a.review.units[i].status = UnitStatus::Removed;
            a.review.units[i].callers = vec!["caller".into()];
            a.rebuild_order();
        };
        let mut a = app(3);
        press(&mut a, "gg");
        assert_eq!(a.selected_id().as_deref(), Some("u0"));
        needs_a_close_look(&mut a, 1);
        assert_eq!(a.selected_id().as_deref(), Some("u1"));
        // A unit a jump went to stays selected.
        assert!(a.go_to_unit("u0").is_some());
        needs_a_close_look(&mut a, 2);
        assert_eq!(a.selected_id().as_deref(), Some("u0"));
    }

    #[test]
    fn the_severity_lists_its_level_and_up_and_is_kept_with_the_review() {
        let mut a = app(3);
        a.review.units[1].status = UnitStatus::Removed;
        a.review.units[1].callers = vec!["caller".into()];
        a.rebuild_order();
        assert_eq!(a.severity_of(1), Severity::High);
        assert_eq!(a.order.len(), 3);
        // `zp`: medium and up.
        let fx = press(&mut a, "zp");
        assert!(fx.iter().any(|e| matches!(e, Effect::Save)));
        assert_eq!(a.severity, Severity::Medium);
        assert_eq!(a.review.severity, Some(Severity::Medium));
        assert_eq!(a.order, vec![1]);
        assert_eq!(a.below_severity(), 2);
        assert_eq!(a.selected_id().as_deref(), Some("u1"));
        assert_eq!(a.status, "Severity: medium+. 2 units below it not listed.");
        // A count names the setting: 3 is all, 1 is high.
        press(&mut a, "3zp");
        assert_eq!(a.severity, Severity::Low);
        assert_eq!(a.order.len(), 3);
        press(&mut a, "1zp");
        assert_eq!(a.severity, Severity::High);
        assert_eq!(a.order, vec![1]);
        // No such setting: nothing changes.
        press(&mut a, "7zp");
        assert_eq!(a.severity, Severity::High);
        assert_eq!(a.status, "Severity: 1 high, 2 medium+, 3 all.");
        // The review opens with what was set.
        let again = App::new(a.review.clone(), Config::default(), Keymap::default());
        assert_eq!(again.severity, Severity::High);
    }

    #[test]
    fn a_file_says_its_level_and_what_its_units_stand_at() {
        let mut a = tree_app(&["src/a.rs", "src/a.rs", "src/tui/x.rs", "z.rs"]);
        let facts = |a: &App, f: &str| a.file_facts(std::path::Path::new(f)).unwrap();
        let f = facts(&a, "src/a.rs");
        assert_eq!(f.level, Level::Routine);
        assert!(!f.done && !f.flagged && !f.preparing && !f.changed);
        a.levels[1].level = Level::Look;
        a.levels[2].level = Level::Attention;
        a.review.units[0].prep = Prep::Pending;
        a.review.units[0].decision = Flag;
        a.changed.insert("u1".into());
        let f = facts(&a, "src/a.rs");
        assert_eq!(f.level, Level::Look);
        assert!(!f.done && f.flagged && f.preparing && f.changed);
        a.review.units[1].decision = Acc;
        assert!(!facts(&a, "src/a.rs").done, "a flag is not the end of it");
        a.review.units[0].decision = Acc;
        assert!(facts(&a, "src/a.rs").done);
        assert!(!facts(&a, "z.rs").done);
        assert!(!a.dir_done(std::path::Path::new("src")), "x.rs is pending");
        // A directory: the most attention under it.
        assert_eq!(
            a.dir_level(std::path::Path::new("src")),
            Some(Level::Attention)
        );
        assert_eq!(
            a.dir_level(std::path::Path::new("src/tui")),
            Some(Level::Attention)
        );
        assert_eq!(a.dir_level(std::path::Path::new("docs")), None);
        assert!(a.file_facts(std::path::Path::new("docs/x.md")).is_none());
    }

    #[test]
    fn a_file_accepted_for_you_is_listed_only_with_za_and_u_takes_it_back() {
        let mut a = tree_app(&["a.rs", "b.rs", "b.rs"]);
        for i in [1, 2] {
            a.review.units[i].status = UnitStatus::NoBehaviorChange;
        }
        a.rebuild_order();
        assert_eq!(tree(&a), ["a.rs <"]);
        press(&mut a, "za");
        assert_eq!(tree(&a), ["a.rs <", "b.rs"]);
        let b = a.file_facts(std::path::Path::new("b.rs")).unwrap();
        assert_eq!((b.level, b.done), (Level::Same, true));
        press(&mut a, "ju");
        assert_eq!(decisions(&a), vec![Pend; 3]);
        assert_eq!(
            a.status,
            "2 units pending again, no longer accepted for you."
        );
        press(&mut a, "za");
        assert_eq!(tree(&a), ["a.rs", "b.rs <"], "pending, they stay listed");
    }

    #[test]
    fn with_only_files_teer_cannot_show_the_cursor_starts_on_the_first_directory() {
        let mut a = tree_app(&[]);
        a.review.skipped = vec![skipped("assets/logo.png"), skipped("img/a.png")];
        a.rebuild_order();
        assert_eq!(tree(&a), ["assets", "  !logo.png", "img", "  !a.png"]);
        press(&mut a, "j");
        assert_eq!(tree(&a)[0], "assets <");
        press(&mut a, "j");
        assert_eq!(tree(&a)[2], "img <");
        // From no row, up is from the bottom.
        a.dir = None;
        press(&mut a, "k");
        assert_eq!(tree(&a)[2], "img <");
    }

    #[test]
    fn a_click_that_folds_the_selections_first_row_away_ends_the_selection() {
        let mut a = tree_app(&["src/a.rs", "src/b.rs", "z.rs"]);
        press(&mut a, "V");
        assert_eq!(a.visual.as_deref(), Some("src/a.rs"));
        // A click on another row moves the selection's end.
        a.click_row("z.rs");
        assert_eq!(a.visual_rows(), Some(1..=3));
        a.click_row("src/");
        assert_eq!(tree(&a), ["+src <", "z.rs"]);
        assert_eq!(a.visual, None);
    }

    #[test]
    fn hidden_with_za_the_cursors_file_gives_way_to_the_lead_unit_of_the_next() {
        let mut a = tree_app(&["a.rs", "b.rs", "c.rs", "c.rs"]);
        a.review.units[1].status = UnitStatus::NoBehaviorChange;
        a.rebuild_order();
        press(&mut a, "za");
        a.levels[3].level = Level::Attention;
        a.click_row("b.rs");
        assert_eq!(tree(&a), ["a.rs", "b.rs <", "c.rs"]);
        press(&mut a, "za");
        assert_eq!(tree(&a), ["a.rs", "c.rs <"]);
        assert_eq!(a.selected_id().as_deref(), Some("u3"));
    }

    #[test]
    fn a_file_and_a_directory_of_one_name_are_two_rows() {
        // `src/a` was a file and is a directory now.
        let mut a = tree_app(&["src/a", "src/a/b.rs", "z.rs"]);
        a.levels[1].level = Level::Attention;
        let dir = std::path::Path::new("src/a");
        a.click_row("src/a");
        assert_eq!(tree(&a), ["src", "  a", "    b.rs", "  a <", "z.rs"]);
        a.toggle_dir(dir);
        assert_eq!(tree(&a), ["src", "  +a", "  a <", "z.rs"]);
        // A jump to the file leaves the directory folded.
        assert!(a.go_to_unit("u0").is_some());
        assert_eq!(tree(&a), ["src", "  +a", "  a <", "z.rs"]);
        // The directory's level is its files', not its namesake's.
        a.levels[1].level = Level::Routine;
        a.levels[0].level = Level::Attention;
        assert_eq!(a.dir_level(dir), Some(Level::Routine));
    }

    fn review_of(app: &App, n: usize) -> Review {
        let mut r = app.review.clone();
        r.units.truncate(n);
        r
    }

    #[test]
    fn rerun_with_fewer_units_keeps_selection_sane() {
        let mut a = app(10);
        a.sel = 9;
        let new = review_of(&a, 6);
        a.on_app_event(AppEvent::Rerun(Ok(Box::new(new))));
        assert_eq!(a.order.len(), 6);
        assert!(a.sel < 6);
        // A surviving selection is kept by id.
        let mut a = app(10);
        a.sel = 4;
        let new = review_of(&a, 6);
        a.on_app_event(AppEvent::Rerun(Ok(Box::new(new))));
        assert_eq!(a.sel, 4);
    }

    #[test]
    fn the_queue_opens_on_the_tree_and_l_moves_the_focus_into_the_pane() {
        let mut a = app(6);
        assert!(!a.in_pane());
        // `s` was the v1 list's way into swipe.
        press(&mut a, "s");
        assert!(!a.in_pane());
        press(&mut a, "j<cr>");
        assert!(a.in_pane(), "on a pending unit too");
        assert_eq!(a.selected_id().as_deref(), Some("u3"));
        // In the pane the move keys scroll: the tree's cursor stays.
        let at = row(&a);
        press(&mut a, "jjGgg");
        assert_eq!((row(&a), a.in_pane()), (at, true));
        // `h` goes back to the tree, where they move it again.
        press(&mut a, "hk");
        assert_eq!((row(&a), a.in_pane()), (at - 1, false));
        // A focus left in the pane ends when the cursor is on a directory.
        let mut a = tree_app(&["src/a.rs", "z.rs"]);
        press(&mut a, "jl");
        assert!(a.in_pane());
        a.select_row(0);
        assert!(!a.in_pane());
        press(&mut a, "j");
        assert_eq!((row(&a), a.pane.focus), (1, false));
        let mut a = app(3);
        a.pane.focus = true;
        a.start(false, None, Vec::new(), None);
        assert!(!a.in_pane());
    }

    #[test]
    fn the_next_key_dismisses_a_stale_status_message() {
        let mut a = app(2);
        press(&mut a, "za");
        assert!(a.status.contains("No units are accepted for you"));
        press(&mut a, "j");
        assert!(a.status.is_empty(), "status was {:?}", a.status);
        // An action that reports something still shows its message.
        press(&mut a, "za");
        assert!(a.status.contains("No units are accepted for you"));
    }

    /// A large review with an agent and nothing asked yet: `n` units, three
    /// per file.
    fn large(n: usize) -> App {
        let mut a = app(n);
        a.large = true;
        a.has_agent = true;
        a.review.agent_session = Some(SessionRef::default());
        for u in &mut a.review.units {
            u.prep = Prep::NotRequested;
        }
        a.review.files = (0..n.div_ceil(3))
            .map(|i| crate::git::ChangedFile {
                path: PathBuf::from(format!("f{i}.rs")),
                old_path: None,
                status: crate::git::FileStatus::Modified,
                old_content: None,
                new_content: None,
            })
            .collect();
        a
    }

    #[test]
    fn deciding_prepares_the_row_it_advances_to() {
        let mut a = large(40);
        // Decide the first file; the cursor moves on to the next file,
        // which is prepared.
        let effects = press(&mut a, "Va");
        assert!(effects.iter().any(|e| matches!(e, Effect::Prepare(_))));
        assert_eq!(a.sel, 3);
    }

    #[test]
    fn undo_selects_the_undone_unit() {
        let mut a = app(6);
        a.sel = 1;
        a.decide(Decision::Accepted);
        a.sel = 3;
        a.decide(Decision::Accepted);
        a.sel = 5;
        a.undo();
        assert_eq!(a.sel, 3);
        assert_eq!(dec(&a, 3), Decision::Pending);
        assert_eq!(dec(&a, 1), Decision::Accepted);
    }

    use Decision::{Accepted as Acc, Investigate as Flag, Pending as Pend};

    #[test]
    fn counts_move_that_many_rows() {
        // Seven files, a row each.
        let mut a = app(21);
        press(&mut a, "5j");
        assert_eq!(row(&a), 5);
        press(&mut a, "2k");
        assert_eq!(row(&a), 3);
        press(&mut a, "20j");
        assert_eq!(row(&a), 6, "as far as the tree goes");
        // `3gg` and `3G` go to the third row, as in Neovim.
        press(&mut a, "3gg");
        assert_eq!(row(&a), 2);
        assert_eq!(a.selected_id().as_deref(), Some("u6"));
        press(&mut a, "G");
        assert_eq!(row(&a), 6);
        press(&mut a, "1G");
        assert_eq!(row(&a), 0);
        assert_eq!(decisions(&a), vec![Pend; 21], "moves decide nothing");
    }

    #[test]
    fn a_count_jumps_that_many_pending_files_or_files() {
        // Four files; `f1.rs` is decided, `f2.rs` in part.
        let mut a = app(12);
        for i in 3..7 {
            a.review.units[i].decision = Acc;
        }
        press(&mut a, "n");
        assert_eq!(row(&a), 2, "over the file with nothing pending");
        press(&mut a, "N");
        assert_eq!(row(&a), 0);
        press(&mut a, "N");
        assert_eq!(a.status, "No more pending files that way.");
        press(&mut a, "9n");
        assert_eq!(row(&a), 3, "as far as there are");
        press(&mut a, "gg2]f");
        assert_eq!(row(&a), 2, "two files on: f2.rs");
        press(&mut a, "2[f");
        assert_eq!(row(&a), 0);
    }

    #[test]
    fn a_decides_the_unit_under_the_cursor_and_a_count_the_next_pending_ones_too() {
        // Four files; one unit of `f0.rs` and all of `f1.rs` are decided.
        let mut a = app(12);
        a.review.units[1].decision = Flag;
        for i in 3..6 {
            a.review.units[i].decision = Flag;
        }
        let effects = press(&mut a, "2a");
        assert!(effects.contains(&Effect::Save));
        // This unit and the next pending one.
        let after = [vec![Acc, Flag, Acc], vec![Flag; 3], vec![Pend; 6]].concat();
        assert_eq!(decisions(&a), after);
        assert_eq!(row(&a), 2, "on to the next pending file");
        assert_eq!(a.status, "Accepted 2 units.");
        assert_eq!(a.review.history.undo.len(), 1);
        assert_eq!(a.review.history.undo[0].changes.len(), 2);
        press(&mut a, "u");
        assert_eq!(decisions(&a).iter().filter(|d| **d == Pend).count(), 8);
        assert_eq!(
            (row(&a), a.selected_id().as_deref()),
            (0, Some("u0")),
            "undo goes to the step's first unit"
        );
        // Without a count: this unit, then the next pending one of the file.
        press(&mut a, "a");
        assert_eq!(&decisions(&a)[..3], &[Acc, Flag, Pend]);
        assert_eq!((row(&a), a.selected_id().as_deref()), (0, Some("u2")));
        assert_eq!(a.review.history.undo[0].changes.len(), 1);
        // The file's last pending one: on to the next file with one.
        press(&mut a, "a");
        assert_eq!(&decisions(&a)[..3], &[Acc, Flag, Acc]);
        assert_eq!((row(&a), a.selected_id().as_deref()), (2, Some("u6")));
        press(&mut a, "a");
        assert_eq!(&decisions(&a)[6..], &[Acc, Pend, Pend, Pend, Pend, Pend]);
        assert_eq!(a.selected_id().as_deref(), Some("u7"));
        // An accepted unit: nothing to decide, and no step.
        let steps = a.review.history.undo.len();
        press(&mut a, "gga");
        assert_eq!(a.status, "This unit is accepted already.");
        assert_eq!(a.review.history.undo.len(), steps);
    }

    #[test]
    fn f_flags_the_unit_and_moves_on_asking_for_no_note() {
        let mut a = app(6);
        let effects = press(&mut a, "f");
        assert!(effects.contains(&Effect::Save));
        assert_eq!(decisions(&a), [vec![Flag], vec![Pend; 5]].concat());
        assert_eq!((row(&a), a.selected_id().as_deref()), (0, Some("u1")));
        assert_eq!(a.overlay, Overlay::None);
        assert_eq!(a.review.history.undo.len(), 1);
    }

    /// A file of four units, then one of two.
    fn four_and_two() -> App {
        tree_app(&["f0.rs", "f0.rs", "f0.rs", "f0.rs", "f1.rs", "f1.rs"])
    }

    #[test]
    fn one_f_on_a_file_with_four_units_flags_one_unit() {
        let mut a = four_and_two();
        press(&mut a, "f");
        assert_eq!(decisions(&a), [vec![Flag], vec![Pend; 5]].concat());
        // What goes to the agent is that one unit.
        assert_eq!(a.flagged_listed(), [0]);
        assert_eq!(a.severity_bar().flagged, 1);
        assert_eq!(a.review.history.undo[0].changes.len(), 1);
        // `u` takes back that one flag and goes to its unit.
        press(&mut a, "u");
        assert_eq!(decisions(&a), vec![Pend; 6]);
        assert_eq!(a.selected_id().as_deref(), Some("u0"));
        // `f` on a flagged unit takes its flag back, and no other.
        a.review.units[1].decision = Flag;
        a.review.units[2].decision = Flag;
        press(&mut a, "]]f");
        assert_eq!(a.status, "Flag removed.");
        assert_eq!(&decisions(&a)[..4], &[Pend, Pend, Flag, Pend]);
        // Several at once only on purpose: a selection decides the row's
        // pending units.
        press(&mut a, "Vf");
        assert_eq!(decisions(&a), [vec![Flag; 4], vec![Pend; 2]].concat());
        assert_eq!(a.status, "Flagged 3 units.");
        assert_eq!(a.severity_bar().flagged, 4);
        press(&mut a, "u");
        assert_eq!(&decisions(&a)[..4], &[Pend, Pend, Flag, Pend]);
    }

    #[test]
    fn after_a_decision_the_cursor_walks_the_files_pending_units() {
        let mut a = four_and_two();
        let at = |a: &App| (row(a), a.selected_id().unwrap());
        for to in ["u1", "u2", "u3"] {
            press(&mut a, "a");
            assert_eq!(at(&a), (0, to.to_string()));
            assert!(a.pane_reveal.take(), "the pane scrolls to {to}");
        }
        // The file's last one: on to the next file with a pending unit.
        press(&mut a, "a");
        assert_eq!(at(&a), (1, "u4".into()));
        assert_eq!(decisions(&a), [vec![Acc; 4], vec![Pend; 2]].concat());
        // From the middle of a file: the pending ones below, then those
        // above, before the next file.
        let mut a = four_and_two();
        a.review.units[3].decision = Acc;
        press(&mut a, "2]]f");
        assert_eq!(at(&a), (0, "u0".into()));
        press(&mut a, "f");
        assert_eq!(at(&a), (0, "u1".into()));
        press(&mut a, "f");
        assert_eq!(at(&a), (1, "u4".into()));
        assert_eq!(&decisions(&a)[..4], &[Flag, Flag, Flag, Acc]);
        // Nothing pending anywhere: the cursor stays.
        press(&mut a, "aa");
        assert_eq!(at(&a), (1, "u5".into()));
    }

    #[test]
    fn the_unit_keys_move_over_the_units_of_the_file_and_on_to_the_next() {
        let mut a = four_and_two();
        let at = |a: &App| (row(a), a.selected_id().unwrap());
        press(&mut a, "]]");
        assert_eq!(at(&a), (0, "u1".into()));
        assert!(a.pane_reveal.take(), "the pane scrolls to the unit");
        // Decided or not, and across to the next file at the end.
        a.review.units[2].decision = Acc;
        press(&mut a, "]]");
        assert_eq!(at(&a), (0, "u2".into()));
        press(&mut a, "2]]");
        assert_eq!(at(&a), (1, "u4".into()));
        press(&mut a, "[[");
        assert_eq!(at(&a), (0, "u3".into()));
        press(&mut a, "9]]");
        assert_eq!(at(&a), (1, "u5".into()));
        press(&mut a, "]]");
        assert_eq!((at(&a), a.status.as_str()), ((1, "u5".into()), "last unit"));
        press(&mut a, "9[[");
        assert_eq!(at(&a), (0, "u0".into()));
        press(&mut a, "[[");
        assert_eq!(a.status, "first unit");
        assert_eq!(decisions(&a)[..2], [Pend; 2], "moves decide nothing");
        // A move over the rows comes to a file's lead unit, as before.
        press(&mut a, "3]]j");
        assert_eq!(at(&a), (1, "u4".into()));
        assert!(!a.pane_reveal.get());
        // A note is on the unit the cursor is on.
        press(&mut a, "]]ihere<cr>");
        assert_eq!(a.review.units[5].dive.note, "here");
        assert!(a.review.units[..5].iter().all(|u| u.dive.note.is_empty()));
    }

    #[test]
    fn on_a_directory_nothing_is_decided_and_the_unit_keys_go_to_its_units() {
        let mut a = tree_app(&["a.rs", "src/b.rs", "src/b.rs"]);
        press(&mut a, "gg");
        assert_eq!(tree(&a), ["src <", "  b.rs", "a.rs"]);
        for keys in ["a", "f", "2a"] {
            press(&mut a, keys);
            assert_eq!(a.status, "Select a file to decide on it.", "{keys}");
        }
        assert_eq!(decisions(&a), vec![Pend; 3]);
        // `]]`: its first unit; `[[` from the first row: nowhere.
        press(&mut a, "[[");
        assert_eq!(
            (a.status.as_str(), a.on_dir().is_some()),
            ("first unit", true)
        );
        press(&mut a, "]]");
        assert_eq!(tree(&a), ["src", "  b.rs <", "a.rs"]);
        assert_eq!(a.selected_id().as_deref(), Some("u1"));
    }

    #[test]
    fn visual_mode_decides_the_selection_as_one_step() {
        // Six files.
        let mut a = app(18);
        press(&mut a, "Vjj");
        assert_eq!(a.visual.as_deref(), Some("f0.rs"));
        assert_eq!(a.visual_rows(), Some(0..=2));
        assert_eq!(row(&a), 2);
        assert_eq!(decisions(&a), vec![Pend; 18], "moving only selects");
        press(&mut a, "a");
        assert_eq!(a.visual, None, "deciding leaves visual mode");
        assert_eq!(decisions(&a), [vec![Acc; 9], vec![Pend; 9]].concat());
        assert_eq!(a.status, "Accepted 9 units.");
        assert_eq!(row(&a), 3);
        assert_eq!(a.review.history.undo.len(), 1);
        // Upwards works too.
        press(&mut a, "jjVkf");
        assert_eq!(
            decisions(&a),
            [vec![Acc; 9], vec![Pend; 3], vec![Flag; 6]].concat()
        );
        assert_eq!(a.overlay, Overlay::None);
        // esc leaves it, deciding nothing.
        press(&mut a, "ggVj<esc>");
        assert_eq!(a.visual, None);
        assert_eq!(a.review.history.undo.len(), 2);
        // Any other action leaves it first, then runs.
        press(&mut a, "V?");
        assert_eq!(a.visual, None);
        assert_eq!(a.overlay, Overlay::Help);
    }

    #[test]
    fn a_folded_directory_in_the_selection_stands_for_its_files() {
        let mut a = tree_app(&["src/a.rs", "src/tui/x.rs", "y.rs", "z.rs"]);
        a.review.units[1].decision = Flag;
        a.click_row("src/");
        press(&mut a, "Vj");
        assert_eq!(tree(&a), ["+src", "y.rs <", "z.rs"]);
        assert_eq!(a.visual.as_deref(), Some("src/"));
        press(&mut a, "a");
        // The pending units under `src` and `y.rs`; the flagged one stays.
        assert_eq!(decisions(&a), vec![Acc, Flag, Acc, Pend]);
        assert_eq!(tree(&a), ["+src", "y.rs", "z.rs <"]);
        // An open directory is only a row: its files are their own.
        let mut a = tree_app(&["src/a.rs", "z.rs"]);
        press(&mut a, "ggVa");
        assert_eq!(decisions(&a), vec![Pend; 2]);
        assert_eq!(a.status, "Nothing pending in the selection.");
    }

    #[test]
    fn undo_goes_through_the_reviews_history() {
        // Four files.
        let mut a = app(12);
        let files = |a: &App| -> Vec<Decision> { decisions(a).into_iter().step_by(3).collect() };
        press(&mut a, "Va");
        press(&mut a, "Vf");
        assert_eq!(files(&a), vec![Acc, Flag, Pend, Pend]);
        assert_eq!(a.review.history.undo.len(), 2);
        let effects = press(&mut a, "u");
        assert!(effects.contains(&Effect::Save));
        assert_eq!(files(&a), vec![Acc, Pend, Pend, Pend]);
        assert_eq!(row(&a), 1);
        press(&mut a, "u");
        assert_eq!(decisions(&a), vec![Pend; 12]);
        assert_eq!(row(&a), 0);
        press(&mut a, "u");
        assert_eq!(a.status, "Nothing to undo.");
        // The steps are part of the review, so saving and loading keeps them.
        press(&mut a, "a");
        assert_eq!(a.review.history.undo.len(), 1);
        let json = serde_json::to_string(&a.review).unwrap();
        let loaded: Review = serde_json::from_str(&json).unwrap();
        assert_eq!(loaded.history, a.review.history);
    }

    #[test]
    fn zf_lists_only_the_flagged_units_and_again_every_unit() {
        // Three files; a unit of the first and of the last are flagged.
        let mut a = app(9);
        a.review.units[1].decision = Flag;
        a.review.units[7].decision = Flag;
        assert!(press(&mut a, "zf").iter().all(|e| *e == Effect::SaveCursor));
        assert!(a.flagged_only);
        assert_eq!(listed_ids(&a), ["u1", "u7"]);
        assert_eq!(tree(&a), ["f0.rs <", "f2.rs"]);
        assert_eq!(a.status, "Listing only the 2 flagged units.");
        // The filter is the session's: the review doesn't keep it.
        let json = serde_json::to_string(&a.review).unwrap();
        assert!(!json.contains("flagged_only"), "{json}");
        // A flag taken back: its unit leaves the list.
        press(&mut a, "f");
        assert_eq!(a.status, "Flag removed.");
        assert_eq!(listed_ids(&a), ["u7"]);
        // `u` puts the flag back, and the unit in the list.
        press(&mut a, "u");
        assert_eq!(listed_ids(&a), ["u1", "u7"]);
        // Accepted with the focus in the pane, it leaves the list too.
        press(&mut a, "ggla");
        assert_eq!(dec(&a, 1), Acc);
        assert_eq!(listed_ids(&a), ["u7"]);
        press(&mut a, "h");
        // Again: every unit, the cursor still on its unit.
        press(&mut a, "zf");
        assert!(!a.flagged_only);
        assert_eq!(listed_ids(&a).len(), 9);
        assert_eq!(a.status, "Listing every unit again.");
    }

    #[test]
    fn zf_with_nothing_flagged_lists_nothing_and_goes_with_the_severity() {
        let mut a = app(6);
        press(&mut a, "zf");
        assert!(a.flagged_only);
        assert!(a.order.is_empty());
        assert_eq!(a.status, "Listing only the 0 flagged units.");
        // Nothing listed: the keys that act on a unit do nothing.
        for keys in ["a", "f", "l", "j", "n", "i", "d", "<space>M"] {
            press(&mut a, keys);
            assert!(a.order.is_empty(), "{keys}");
        }
        assert_eq!(a.overlay, Overlay::None);
        press(&mut a, "zf");
        assert_eq!(a.order.len(), 6);
        // Both filters at once: flagged, and at the severity listed.
        a.review.units[0].decision = Flag;
        a.set_severity(Severity::High);
        press(&mut a, "zf");
        assert!(a.order.is_empty(), "flagged, but below the severity");
        a.set_severity(Severity::Low);
        assert_eq!(listed_ids(&a), ["u0"]);
        // A re-run keeps the filter on.
        a.rebuild_order();
        assert_eq!(listed_ids(&a), ["u0"]);
    }

    #[test]
    fn d_deletes_the_note_on_the_unit_after_asking() {
        let mut a = app(3);
        press(&mut a, "d");
        assert_eq!(a.status, "No note here to delete.");
        assert_eq!(a.overlay, Overlay::None);
        a.review.units[0].dive.note = "why?".into();
        a.review.units[0].dive.note_on = Some("fp".into());
        press(&mut a, "d");
        assert_eq!(a.overlay, Overlay::ConfirmDeleteNote { id: "u0".into() });
        // Anything but yes keeps it.
        assert!(press(&mut a, "n").is_empty());
        assert_eq!(a.review.units[0].dive.note, "why?");
        assert_eq!(a.overlay, Overlay::None);
        press(&mut a, "d");
        assert_eq!(press(&mut a, "y"), vec![Effect::Save]);
        assert_eq!(a.status, "Note deleted.");
        assert_eq!(a.review.units[0].dive.note, "");
        assert_eq!(a.review.units[0].dive.note_on, None);
        // With the focus in the pane: the unit under its cursor.
        a.review.units[1].dive.note = "and this".into();
        press(&mut a, "l]]dy");
        assert!(a.in_pane());
        assert_eq!(a.review.units[1].dive.note, "");
    }

    #[test]
    fn reset_is_one_step_that_undo_takes_back() {
        // Three files.
        let mut a = app(9);
        press(&mut a, "VaVaVf");
        let before = [vec![Acc; 6], vec![Flag; 3]].concat();
        assert_eq!(decisions(&a), before);
        press(&mut a, ":e!<cr>");
        assert_eq!(a.overlay, Overlay::ConfirmReset);
        press(&mut a, "y");
        assert_eq!(decisions(&a), vec![Pend; 9]);
        press(&mut a, "u");
        assert_eq!(decisions(&a), before);
    }

    #[test]
    fn w_opens_the_finish_sheet_whatever_is_left() {
        // Something left: the sheet, on keeping on reviewing.
        let mut a = app(3);
        a.review.units[0].decision = Acc;
        press(&mut a, ":w<cr>");
        assert_eq!(a.overlay, Overlay::Finish { sel: 0 });
        assert_eq!(
            a.finish_step(),
            Some(crate::session::finish::Step::KeepReviewing)
        );
        // Everything accepted: the same sheet; a branch is done.
        let mut a = app(2);
        a.review.units[0].decision = Acc;
        a.review.units[1].decision = Acc;
        press(&mut a, ":w<cr>");
        assert_eq!(a.finish_step(), Some(crate::session::finish::Step::Done));
    }

    #[test]
    fn q_quits_on_the_tree_but_only_leaves_the_pane() {
        let mut a = app(2);
        assert_eq!(press(&mut a, "q"), vec![Effect::Save, Effect::Quit]);
        press(&mut a, "l");
        assert!(a.in_pane());
        let effects = press(&mut a, "q");
        assert!(!effects.contains(&Effect::Quit));
        assert!(!a.in_pane());
    }

    #[test]
    fn h_ends_a_zoom_then_closes_the_ask_tile_then_leaves_the_pane() {
        let mut a = app(2);
        a.has_agent = true;
        // `K` from the tree: the focus in the pane, the tile open, typing.
        press(&mut a, "K");
        assert!(a.in_pane() && a.pane.ask && a.pane.on_ask && a.pane.typing);
        // Letters are the question's; `esc` stops typing, the tile stays.
        press(&mut a, "ha<esc>");
        assert_eq!(a.ask.draft, "ha");
        assert_eq!(decisions(&a), vec![Pend; 2]);
        assert!(a.pane.ask && a.pane.on_ask && !a.pane.typing);
        // `tab` moves the focus to the code and back; `zz` zooms.
        press(&mut a, "<tab>");
        assert!(a.pane.ask && !a.pane.on_ask);
        press(&mut a, "<s-tab>zz");
        assert!(a.pane.on_ask && a.pane.zoom);
        press(&mut a, "h");
        assert!(a.pane.ask && !a.pane.zoom);
        press(&mut a, "h");
        assert!(a.in_pane() && !a.pane.ask);
        press(&mut a, "<esc>");
        assert!(!a.in_pane());
    }

    #[test]
    fn za_and_hunk_jumps_say_why_they_do_nothing() {
        let mut a = app(2);
        press(&mut a, "za");
        assert_eq!(a.status, "No units are accepted for you.");
        assert!(!a.show_auto);
        press(&mut a, "]c");
        assert_eq!(a.status, "No hunk to jump to here.");
        // On the tree and in the pane: the hunks of the text as last drawn.
        *a.pane.hunks.borrow_mut() = vec![4, 30, 60];
        a.pane.text_max.set(40);
        press(&mut a, "]c");
        assert_eq!(a.detail_offset(), 4);
        press(&mut a, "l2]c");
        assert_eq!(a.detail_offset(), 40, "no further than the text scrolls");
        press(&mut a, "]c");
        assert_eq!(a.status, "No more hunks below.");
        press(&mut a, "[c[c");
        assert_eq!(a.detail_offset(), 4);
        assert_eq!(decisions(&a), vec![Pend; 2]);
    }

    #[test]
    fn half_page_scrolls_go_by_half_the_detail_area() {
        let mut a = app(2);
        a.detail_rows.set(20);
        a.pane.text_max.set(100);
        press(&mut a, "<c-d>");
        assert_eq!(a.detail_offset(), 10);
        press(&mut a, "<c-d><c-u><c-u>");
        assert_eq!(a.detail_offset(), 0);
    }

    #[test]
    fn a_scroll_makes_the_unit_at_the_top_the_selected_one() {
        // u0..u2 in f0.rs, at lines 0, 10 and 20 of its text.
        let mut a = app(6);
        *a.pane.starts.borrow_mut() = vec![(0, 0), (1, 10), (2, 20)];
        a.pane.text_max.set(25);
        a.detail_rows.set(10);
        press(&mut a, "l12j");
        assert_eq!((a.detail_offset(), a.sel), (12, 1));
        assert!(a.pane.followed.take(), "the text stays where it is");
        // Inside a unit the selection stays, also one `]]` went to.
        press(&mut a, "]]");
        assert_eq!(a.sel, 2);
        press(&mut a, "k");
        assert_eq!((a.detail_offset(), a.sel), (11, 2));
        press(&mut a, "gg");
        assert_eq!((a.detail_offset(), a.sel), (0, 0));
        press(&mut a, "G");
        assert_eq!((a.detail_offset(), a.sel), (25, 2));
        // On the tree too, with the scroll keys.
        press(&mut a, "h<c-u><c-u><c-u>");
        assert_eq!((a.detail_offset(), a.sel, a.in_pane()), (10, 1, false));
    }

    #[test]
    fn find_opens_the_jump_list() {
        let mut a = app(2);
        press(&mut a, "/");
        assert!(matches!(&a.overlay, Overlay::Jump { .. }));
        a.overlay = Overlay::None;
        assert_eq!(press(&mut a, "<space>s"), vec![Effect::Settings]);
    }

    #[test]
    fn an_unknown_command_changes_nothing_and_says_so() {
        let mut a = app(3);
        press(&mut a, "ja");
        let before = (decisions(&a), a.sel, a.in_pane(), a.overlay.clone());
        let effects = press(&mut a, ":foo<cr>");
        assert!(effects.is_empty());
        assert_eq!(a.status, "Not a command: :foo");
        assert_eq!(
            (decisions(&a), a.sel, a.in_pane(), a.overlay.clone()),
            before
        );
    }

    // ---- Fix loop (Phase 7) ------------------------------------------------

    /// What a re-run builds after the code of units `ids` changed: their
    /// fingerprints differ, and they come undecided, without a note.
    fn rebuilt(a: &App, ids: &[usize]) -> Box<Review> {
        let mut r = a.review.clone();
        r.history = Default::default();
        for u in &mut r.units {
            u.decision = Pend;
            u.accepted_by = None;
            u.dive = Default::default();
        }
        for &i in ids {
            r.units[i].fingerprint = "new".into();
        }
        Box::new(r)
    }

    fn listed_ids(a: &App) -> Vec<String> {
        a.order
            .iter()
            .map(|&i| a.review.units[i].id.clone())
            .collect()
    }

    #[test]
    fn back_from_the_agent_the_review_reruns_and_lands_on_what_changed() {
        let mut a = app(6);
        press(&mut a, "Va");
        a.review.units[1].dive.note = "rename it".into();
        a.review.units[1].dive.note_on = Some(String::new());
        assert_eq!(a.agent_returned(Provider::Claude), vec![Effect::Rerun]);
        assert_eq!(a.status, "Back from Claude Code. Re-running the review…");
        let new = rebuilt(&a, &[1, 4]);
        let effects = a.on_app_event(AppEvent::Rerun(Ok(new)));
        assert!(effects.contains(&Effect::Save), "{effects:?}");
        assert_eq!(a.status, "2 units changed by Claude Code.");
        // The tree keeps its order; the cursor is on the first changed
        // unit's file, and both files say they changed.
        assert_eq!(listed_ids(&a), ["u0", "u1", "u2", "u3", "u4", "u5"]);
        assert_eq!((row(&a), a.selected_id().as_deref()), (0, Some("u1")));
        for f in ["f0.rs", "f1.rs"] {
            assert!(a.file_facts(std::path::Path::new(f)).unwrap().changed);
        }
        // Changed: pending, the note kept and marked. The rest keep theirs.
        assert_eq!(decisions(&a), vec![Acc, Pend, Acc, Pend, Pend, Pend]);
        assert_eq!(a.review.units[1].dive.note, "rename it");
        assert!(a.review.units[1].note_is_stale());
        // The next re-run, with no notes out, changes nothing.
        let same = Box::new(a.review.clone());
        a.on_app_event(AppEvent::Rerun(Ok(same)));
        assert_eq!(a.status, "Nothing changed since the last run.");
        assert!(a.changed.is_empty());
    }

    #[test]
    fn sent_notes_wait_read_only_until_the_files_settle() {
        use crate::watch::Snapshot;
        use std::time::Duration;
        let mut a = app(9);
        a.cfg.fix_loop.quiet_seconds = 2.0;
        press(&mut a, "f");
        a.start_waiting(1);
        assert_eq!(
            a.status,
            "Waiting for the changes to the flagged unit… (q to stop waiting)"
        );
        // Read-only: no decision, no note line; moves still move.
        let before = decisions(&a);
        press(&mut a, "afiAV");
        assert_eq!(decisions(&a), before);
        assert_eq!((a.overlay.clone(), a.visual.clone()), (Overlay::None, None));
        let at = row(&a);
        press(&mut a, "j");
        assert_eq!(row(&a), at + 1);
        assert!(
            a.status.starts_with("Waiting for the changes"),
            "{}",
            a.status
        );

        // The first look is the baseline; one look at a time.
        let t0 = Instant::now();
        let s = Duration::from_secs;
        let seen = |snap: &str, at| AppEvent::Tree {
            seen: Ok(Snapshot(snap.into())),
            at,
        };
        assert_eq!(a.watch_due(t0), Some(a.review.repo_root.clone()));
        assert_eq!(a.watch_due(t0), None);
        assert!(a.on_app_event(seen("a", t0)).is_empty());
        assert_eq!(a.watch_due(t0), None, "the next look comes later");
        // A change, then two seconds the same.
        assert!(a.watch_due(t0 + s(1)).is_some());
        assert!(a.on_app_event(seen("b", t0 + s(1))).is_empty());
        assert!(a.status.starts_with("Files are changing…"), "{}", a.status);
        assert!(a.status.contains("quiet for 2 s"), "{}", a.status);
        assert!(a.watch_due(t0 + s(2)).is_some());
        assert!(a.on_app_event(seen("b", t0 + s(2))).is_empty());
        assert!(a.watch_due(t0 + s(3)).is_some());
        assert_eq!(a.on_app_event(seen("b", t0 + s(3))), vec![Effect::Rerun]);
        assert!(a.waiting.is_none());
        assert_eq!(a.watch_due(t0 + s(4)), None);
        let new = rebuilt(&a, &[0]);
        a.on_app_event(AppEvent::Rerun(Ok(new)));
        assert_eq!(
            a.status,
            "1 unit changed since the flagged units were sent."
        );
    }

    #[test]
    fn q_stops_waiting_and_colon_e_reruns_instead() {
        let mut a = app(3);
        a.start_waiting(2);
        assert!(a.status.contains("the 2 flagged units"), "{}", a.status);
        let e = press(&mut a, "q");
        assert!(!e.contains(&Effect::Quit), "{e:?}");
        assert!(a.waiting.is_none());
        assert_eq!(
            a.status,
            "Stopped waiting. :e re-runs the review once the changes are in."
        );
        // A look that was on its way changes nothing now.
        let late = AppEvent::Tree {
            seen: Ok(crate::watch::Snapshot("x".into())),
            at: Instant::now(),
        };
        assert!(a.on_app_event(late).is_empty());
        // `q` again quits, as in the queue.
        assert!(press(&mut a, "q").contains(&Effect::Quit));

        let mut b = app(3);
        b.start_waiting(1);
        assert_eq!(press(&mut b, ":e<cr>"), vec![Effect::Rerun]);
        assert!(b.waiting.is_none());
        // Still the notes' changes.
        b.on_app_event(AppEvent::Rerun(Ok(rebuilt(&b, &[2]))));
        assert_eq!(
            b.status,
            "1 unit changed since the flagged units were sent."
        );
    }

    #[test]
    fn a_puts_away_a_note_on_changed_code_and_u_brings_it_back() {
        use crate::review::model::ArchivedNote;
        // A file each.
        let mut a = tree_app(&["a.rs", "b.rs", "c.rs", "d.rs"]);
        let stale = |a: &mut App, i: usize, note: &str| {
            a.review.units[i].dive.note = note.into();
            a.review.units[i].dive.note_on = Some("old".into());
        };
        stale(&mut a, 0, "check the limit");
        press(&mut a, "a");
        let archived = vec![ArchivedNote {
            text: "check the limit".into(),
            on: Some("old".into()),
        }];
        let u = &a.review.units[0];
        assert_eq!((u.decision, u.dive.note.as_str()), (Acc, ""));
        assert_eq!(u.dive.archived, archived);
        assert!(crate::notes::listed(&a.review).is_empty());
        press(&mut a, "u");
        let u = &a.review.units[0];
        assert_eq!(
            (u.decision, u.dive.note.as_str()),
            (Pend, "check the limit")
        );
        assert!(u.dive.archived.is_empty() && u.note_is_stale());

        // A note on code that didn't change stays when its unit is accepted.
        a.review.units[1].dive.note = "fine".into();
        a.review.units[1].dive.note_on = Some(String::new());
        press(&mut a, "2gga");
        assert_eq!(a.review.units[1].dive.note, "fine");

        // `i` edits it without deciding; the edit is on the code as it is.
        stale(&mut a, 2, "old note");
        press(&mut a, "3ggi<c-u>new note<cr>");
        let u = &a.review.units[2];
        assert_eq!((u.decision, u.dive.note.as_str()), (Pend, "new note"));
        assert!(!u.note_is_stale());

        // `f` flags it and leaves the note as it is, stale.
        stale(&mut a, 3, "still wrong");
        press(&mut a, "4ggf");
        assert_eq!(a.overlay, Overlay::None);
        let u = &a.review.units[3];
        assert_eq!((u.decision, u.dive.note.as_str()), (Flag, "still wrong"));
        assert!(u.note_is_stale());
    }

    #[test]
    fn colon_e_bang_resets_every_decision_then_reruns() {
        let mut a = app(4);
        press(&mut a, "aaf<esc>");
        press(&mut a, ":e!<cr>");
        assert_eq!(a.overlay, Overlay::ConfirmReset);
        assert_eq!(a.reset_count(), 4);
        assert_eq!(press(&mut a, "y"), vec![Effect::Save, Effect::Rerun]);
        assert_eq!(decisions(&a), vec![Pend; 4]);
        // No is no: nothing reset, nothing re-run.
        a.sel = 0;
        press(&mut a, "a");
        press(&mut a, ":e!<cr>");
        assert!(press(&mut a, "n").is_empty());
        assert_eq!(dec(&a, 0), Acc);
    }
}
