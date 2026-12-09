//! The review data model. Everything here is plain data so `teer --json`
//! and the persistence layer can serialize it directly.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::git::{ChangedFile, SkippedFile};
use crate::graph::GraphData;
use crate::util::hash_hex;

/// Inclusive, 1-based line range.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Range {
    pub start: u32,
    pub end: u32,
}

impl Range {
    pub fn new(start: u32, end: u32) -> Self {
        Range { start, end }
    }
    pub fn contains(&self, line: u32) -> bool {
        line >= self.start && line <= self.end
    }
    pub fn len(&self) -> u32 {
        self.end + 1 - self.start
    }
    pub fn is_empty(&self) -> bool {
        self.end < self.start
    }
}

/// A symbol inside a unit (a class's method, a module's class or
/// function). Its lines belong to its own unit, so the outer unit shows
/// and sends them as one folded line.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Nested {
    /// Its symbol path, e.g. `PaymentService::charge`.
    pub symbol: String,
    pub old: Option<Range>,
    pub new: Option<Range>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionRef {
    pub agent: String,
    pub id: String,
    /// Working directory the session was started in. Claude Code looks
    /// sessions up relative to it, so resumes must run from here.
    pub cwd: PathBuf,
}

impl SessionRef {
    /// No session context: a plain headless agent run in `cwd`.
    pub fn fresh(agent: &str, cwd: PathBuf) -> SessionRef {
        SessionRef {
            agent: agent.into(),
            id: String::new(),
            cwd,
        }
    }

    pub fn is_fresh(&self) -> bool {
        self.id.is_empty()
    }
}

/// A branch review's names: the branch and the base it is compared with.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BranchNames {
    pub head: String,
    pub base: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Review {
    pub id: String,
    pub repo_root: PathBuf,
    /// Commit the changes are compared against.
    pub base: String,
    /// Commit being reviewed, or "WORKTREE" for uncommitted changes.
    pub head: String,
    /// The commit HEAD pointed at when the review was built. Used as the
    /// persistence key together with `base`.
    pub head_commit: String,
    pub agent_session: Option<SessionRef>,
    pub created_at: chrono::DateTime<chrono::Utc>,
    pub files: Vec<ChangedFile>,
    pub units: Vec<Unit>,
    /// Changed files teer can't show (binary, not UTF-8, too large), so
    /// the review can say they were left out.
    #[serde(default)]
    pub skipped: Vec<SkippedFile>,
    #[serde(default)]
    pub graph: GraphData,
    /// Set when this reviews a pull request (`teer <url>`): the review is then
    /// stored under the PR, not under the repository.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pr: Option<PrInfo>,
    /// The commits between base and head and, for a pull request, its title
    /// and description. Empty for uncommitted changes.
    #[serde(default, skip_serializing_if = "Intent::is_empty")]
    pub intent: Intent,
    /// What the reviewer asked about the code (Ask), oldest first.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub questions: Vec<Question>,
    /// The saved format's version it was read as ([`super::store::CURRENT`]),
    /// 0 for files from before it was kept. Always written as the current
    /// one: this teer writes no other.
    #[serde(default, serialize_with = "super::store::current_version")]
    pub version: u32,
    /// Undo of decisions.
    #[serde(default, skip_serializing_if = "super::history::History::is_empty")]
    pub history: super::history::History,
    /// The branch and base names of a branch review, as its header says
    /// them ("feature since main"); `None` for other reviews.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<BranchNames>,
    /// The unit the queue's cursor was on, by id, so a review resumes
    /// where it was left (Phase 4).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cursor: Option<String>,
    /// The severity the reviewer set (`zp`), so the review resumes with
    /// it; `None` lists everything (see [`crate::severity`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub severity: Option<crate::severity::Severity>,
    /// Where the review is in its flow (`M`): the stage, the fix round,
    /// what went to the agent last (see [`crate::flow`]).
    #[serde(default, skip_serializing_if = "crate::flow::Flow::is_fresh")]
    pub flow: crate::flow::Flow,
}

/// A question about the code, asked during the review, and the agent's
/// answer once it came.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Question {
    pub text: String,
    /// The unit on show when it was asked: what "this" means.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unit: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answer: Option<Answer>,
    /// Why the agent couldn't answer. Not saved: a reloaded question
    /// without an answer can simply be asked again.
    #[serde(skip)]
    pub error: Option<String>,
}

/// The agent's answer to a [`Question`]: its text, the code it points at
/// (read by teer, never pasted by the agent), and the units of this change
/// it has to do with.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Answer {
    pub text: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub shown: Vec<Shown>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub related: Vec<Related>,
    /// The questions worth asking next, as the agent sees it: what the ask
    /// tile offers after this answer.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub next: Vec<String>,
}

/// Lines of a file an answer shows, as teer read them when the answer came:
/// the reviewed version for a file of this change.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Shown {
    pub cite: Cite,
    /// What the lines are, in a few words.
    pub why: String,
    pub code: Vec<String>,
    /// The file is part of this change.
    #[serde(default)]
    pub in_change: bool,
    /// Lines of `cite` the change adds or edits.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub changed: Vec<u32>,
}

/// A unit of this change an answer has to do with: named by the agent, or
/// holding code the answer shows.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Related {
    pub id: String,
    pub why: String,
}

/// What the author says the change is for: the commits between base and head
/// (oldest first) and, for a pull request, how GitHub describes it. All of
/// it is untrusted text, sanitised when it is read.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Intent {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub commits: Vec<Commit>,
    /// The pull request's title, author, description and size (`gh pr view`),
    /// when gh answered.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pr: Option<PrMeta>,
    /// Lines added and removed and files changed between base and head
    /// (`git diff --numstat`), for when gh didn't say.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<DiffSize>,
    /// One or two sentences about the whole change, from the agent, once
    /// every unit is described.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
}

impl Intent {
    pub fn is_empty(&self) -> bool {
        self.commits.is_empty()
            && self.pr.is_none()
            && self.size.is_none()
            && self.summary.is_none()
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiffSize {
    pub additions: u32,
    pub deletions: u32,
    pub files: u32,
}

/// A pull request as GitHub describes it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PrMeta {
    pub title: String,
    /// The author's login.
    pub author: String,
    /// The description, capped.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub body: String,
    pub size: DiffSize,
}

/// One commit between base and head.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Commit {
    pub sha: String,
    pub short: String,
    pub author: String,
    /// `YYYY-MM-DD`.
    pub date: String,
    pub subject: String,
    /// The rest of the message, capped.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub body: String,
    /// It has more than one parent.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub merge: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<CommitFile>,
}

/// What one commit changed in one file, in line numbers of the reviewed
/// sides, so units can be matched to the commits that touched them.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommitFile {
    /// The path as the commit names it.
    pub path: PathBuf,
    /// The lines it added or changed, as lines of the reviewed head (later
    /// commits' shifts and renames followed). `None` when a later commit
    /// deleted the file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub head: Option<Lines>,
    /// The lines it removed or replaced, as lines of the base. `None` when
    /// the file did not exist at the base.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base: Option<Lines>,
}

/// Line ranges of one file.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Lines {
    pub path: PathBuf,
    pub ranges: Vec<Range>,
}

/// A pull request under review, as named by its URL.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PrInfo {
    /// Lowercase host, without port.
    pub host: String,
    /// Port written in the URL, if any: another instance on the same host is another PR.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub port: Option<u16>,
    /// The PR had no merge ref (conflicts?), so the base is the remote's
    /// default branch, named here. Shown in the header; not part of the identity.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_assumed: Option<String>,
    pub owner: String,
    pub repo: String,
    pub number: u32,
    /// The git remote the PR was fetched from (set by `teer <url>`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote: Option<String>,
    /// The PR head (full commit id) that is being reviewed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub head_sha: Option<String>,
    /// The head the user approved on GitHub from teer. A new head starts unapproved.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approved_head: Option<String>,
    /// The user's own checkout (not the PR worktree). Never persisted.
    #[serde(skip)]
    pub repo_dir: Option<PathBuf>,
}

impl PrInfo {
    /// This PR's reviewed head has been approved from teer.
    pub fn is_approved(&self) -> bool {
        self.head_sha.is_some() && self.head_sha == self.approved_head
    }

    /// Persistence key: the PR's repository and number, never a local path.
    pub fn store_key(&self) -> String {
        let repo = format!("{}/{}", self.owner, self.repo).to_ascii_lowercase();
        // Without a port the key is what earlier versions produced.
        let host = match self.port {
            Some(p) => format!("{}:{p}", self.host),
            None => self.host.clone(),
        };
        hash_hex(&[
            host.as_bytes(),
            repo.as_bytes(),
            format!("pr-{}", self.number).as_bytes(),
        ])
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum UnitKind {
    Function,
    Method,
    Class,
    Module,
    /// A whole file teer can't split into symbols (Markdown, JSON, a
    /// language it doesn't parse); see `units::whole`.
    File,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum UnitStatus {
    Added,
    Removed,
    Changed,
    NoBehaviorChange,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum Decision {
    #[default]
    Pending,
    Accepted,
    /// Needs a closer look.
    Investigate,
}

/// Who accepted a unit.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AcceptedBy {
    /// teer, because the unit has no behavior change (`auto_accept`).
    Auto,
    /// The reviewer.
    Reviewer,
}

/// The kinds of question about a unit teer asks the agent. "Dive"
/// names the agent side.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum DiveKind {
    /// What should be done about the change, ranked.
    Recommend,
    /// A change the agent proposes, shown as hunks in the unit's text
    /// (`fix::propose`).
    Fix,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiveResult {
    pub text: String,
    pub sources: Vec<String>,
    /// The hunks of a Fix answer (`text` holds its summary).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proposal: Option<crate::fix::Proposal>,
}

/// Lines `start..=end` of `file` (relative to the repo root), cited by the agent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Cite {
    pub file: PathBuf,
    pub start: u32,
    pub end: u32,
}

/// Why undoing a unit after it ships would be costly. Only set when it is.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Cost {
    /// One sentence: "Rollback deletes the customers' workflows."
    pub why: String,
    /// The lines that show it.
    pub evidence: Vec<LineRef>,
}

/// A behavior change the commit messages and the PR description don't
/// mention. Only set when there is one.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Unmentioned {
    /// One sentence: "Also stops sending the receipt email."
    pub text: String,
    /// The lines that show it.
    pub evidence: Vec<LineRef>,
}

/// A signature with this many parameters or more is long.
pub const LONG_SIGNATURE: u32 = 7;

/// A function's parameter list, measured from the code (no agent). The
/// receiver (`self`, `this`) is not counted.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Signature {
    pub params: u32,
    /// With a default value or a type that takes "nothing".
    pub optional: u32,
    /// The size of the largest group of parameters of one type: those a
    /// caller can swap with no error from the compiler.
    pub alike: u32,
    /// That type, without what makes it nullable; empty when the group
    /// has no type written.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub alike_type: String,
    /// How many parameters it had before the change; `None` when the
    /// function is new.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before: Option<u32>,
}

impl Signature {
    /// How many parameters the change added.
    pub fn added(&self) -> u32 {
        self.before.map_or(0, |b| self.params.saturating_sub(b))
    }

    /// The change made a long parameter list, or made one longer: worth
    /// a look, and a question.
    pub fn grew_long(&self) -> bool {
        self.params >= LONG_SIGNATURE && self.before.is_none_or(|b| self.params > b)
    }

    /// `11 parameters, 3 new, 9 optional, 9 of type string`.
    pub fn words(&self) -> String {
        let mut out = vec![format!("{} parameters", self.params)];
        if self.added() > 0 {
            out.push(format!("{} new", self.added()));
        }
        if self.optional > 0 {
            out.push(format!("{} optional", self.optional));
        }
        if self.alike > 1 {
            out.push(if self.alike_type.is_empty() {
                format!("{} with no type", self.alike)
            } else {
                format!("{} of type {}", self.alike, self.alike_type)
            });
        }
        out.join(", ")
    }
}

/// What teer checked about a unit beyond its description.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Checks {
    /// Undoing it after it ships would be costly (the agent's word, with lines).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost: Option<Cost>,
    /// A change the author's commit messages and PR description leave out
    /// (the agent's word, with lines).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unmentioned: Option<Unmentioned>,
}

impl Checks {
    pub fn is_empty(&self) -> bool {
        self.cost.is_none() && self.unmentioned.is_none()
    }
}

/// Everything learned about a unit looked at closer: the agent's answers
/// and the reviewer's note.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Dive {
    #[serde(deserialize_with = "known_results")]
    pub results: BTreeMap<DiveKind, DiveResult>,
    /// The reviewer's note on the unit's whole change (`m`): for the agent,
    /// the clipboard, or the PR review.
    pub note: String,
    /// The unit's fingerprint when the note was written. The note stays when
    /// the code changes; this tells that it was about other code
    /// ([`Unit::note_is_stale`]: "the code changed since this note").
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note_on: Option<String>,
    /// Notes put away, oldest first: each was on code that changed since,
    /// and the reviewer accepted the new code (`a`). Kept with the unit, out
    /// of the queue, the notes and what finishing sends.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub archived: Vec<ArchivedNote>,
    /// The findings the reviewer marked (`+` `-`): useful or not, by the
    /// finding's key ([`super::comments::Comment::key`], a hash of what it
    /// says). Kept with the unit while its code is the same; a finding
    /// said in other words has another key, so its mark is gone
    /// ([`Unit::prune_useful`]).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub useful: BTreeMap<String, bool>,
}

/// Reads [`Dive::results`], leaving out an answer this teer has no place
/// for: one of a kind an older teer asked, or in a form it kept.
fn known_results<'de, D: serde::Deserializer<'de>>(
    d: D,
) -> Result<BTreeMap<DiveKind, DiveResult>, D::Error> {
    let saved = BTreeMap::<String, serde_json::Value>::deserialize(d)?;
    Ok(saved
        .into_iter()
        .filter_map(|(kind, result)| {
            let kind = serde_json::from_value(serde_json::Value::String(kind)).ok()?;
            Some((kind, serde_json::from_value(result).ok()?))
        })
        .collect())
}

/// A note put away when the reviewer accepted the code that changed under
/// it (see [`Dive::archived`]).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArchivedNote {
    pub text: String,
    /// The unit's fingerprint when the note was written.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on: Option<String>,
}

/// Where the agent-provided details for a unit stand.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum Prep {
    /// Not requested yet (large reviews prepare lazily).
    #[default]
    NotRequested,
    Pending,
    Ready,
    /// The agent failed, or every claim was dropped for lacking evidence.
    Unavailable,
    /// No agent call needed (no behavior change).
    Skipped,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Unit {
    /// Stable: file path + symbol path.
    pub id: String,
    pub file: PathBuf,
    pub symbol: String,
    pub kind: UnitKind,
    pub status: UnitStatus,
    pub old_range: Option<Range>,
    pub new_range: Option<Range>,
    /// The outermost symbols inside it: a class's methods, a module's
    /// classes and functions. Their lines are their own units' and are
    /// folded to one line wherever this unit's code is shown or sent.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub nested: Vec<Nested>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub renamed_from: Option<String>,
    /// Hash of the old and new source of the unit; decisions carry over
    /// between review runs while this stays the same.
    pub fingerprint: String,
    pub changes: Vec<Change>,
    #[serde(default)]
    pub prep: Prep,
    pub callers: Vec<String>,
    pub callees: Vec<String>,
    pub decision: Decision,
    /// Who accepted it while `decision` is `Accepted`, `None` otherwise.
    /// Kept by `attention::settle`.
    #[serde(default)]
    pub accepted_by: Option<AcceptedBy>,
    /// Why it sits at its level beyond the rule that put it there, one short
    /// sentence each: expensive to undo, not mentioned in the commits or
    /// PR description. Written by
    /// `attention::settle`.
    #[serde(default)]
    pub reasons: Vec<String>,
    /// One broad sentence about the whole unit, from the agent. Shown for
    /// routine units instead of their change statements.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    /// The unit in a glance, from the agent: what it does differently now
    /// and, when there is one, what to check next ("… Check that …").
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub explain: Option<String>,
    /// Why a unit has no behavior change, found from the code (no agent).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nbc_reason: Option<String>,
    /// The agent's answers about the unit and the reviewer's note.
    #[serde(default)]
    pub dive: Dive,
    /// Dive questions currently in flight. Not persisted.
    #[serde(skip)]
    pub dive_pending: BTreeSet<DiveKind>,
    /// Expensive to undo, not mentioned, and possible security risks.
    #[serde(default, skip_serializing_if = "Checks::is_empty")]
    pub checks: Checks,
    /// Security facts teer found in the change (see `security::facts`).
    /// Found again on every build.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub security: Vec<crate::security::Fact>,
    /// Its parameter list measured, for a function or method that is
    /// still there (see `units::signature`). Found again on every build.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signature: Option<Signature>,
}

impl Unit {
    pub fn needs_agent(&self) -> bool {
        self.status != UnitStatus::NoBehaviorChange
    }

    /// teer accepted it for the reviewer (no behavior change).
    pub fn auto_accepted(&self) -> bool {
        self.accepted_by == Some(AcceptedBy::Auto)
    }

    pub fn display_line(&self) -> u32 {
        self.new_range
            .or(self.old_range)
            .map(|r| r.start)
            .unwrap_or(0)
    }

    /// The nested units' lines on `side`, each with its symbol: folded to
    /// one line wherever this unit's code is shown or sent.
    pub fn folds(&self, side: Side) -> Vec<(Range, &str)> {
        self.nested
            .iter()
            .filter_map(|n| {
                let r = match side {
                    Side::Old => n.old,
                    Side::New => n.new,
                }?;
                Some((r, n.symbol.as_str()))
            })
            .collect()
    }

    /// How many lines on `side` are the unit's own: its range without the
    /// nested units' lines.
    pub fn own_len(&self, side: Side) -> u32 {
        let r = match side {
            Side::Old => self.old_range,
            Side::New => self.new_range,
        };
        let Some(r) = r else { return 0 };
        let folded: u32 = self.folds(side).iter().map(|(f, _)| f.len()).sum();
        r.len().saturating_sub(folded)
    }

    /// The note was written on code that has changed since.
    pub fn note_is_stale(&self) -> bool {
        !self.dive.note.trim().is_empty()
            && self
                .dive
                .note_on
                .as_ref()
                .is_some_and(|f| *f != self.fingerprint)
    }

    /// Put the note away in [`Dive::archived`] (it was on code that changed
    /// since, and that code is accepted). False, and nothing changes,
    /// without a note.
    pub fn archive_note(&mut self) -> bool {
        if self.dive.note.trim().is_empty() {
            return false;
        }
        let text = std::mem::take(&mut self.dive.note);
        let on = self.dive.note_on.take();
        self.dive.archived.push(ArchivedNote { text, on });
        true
    }

    /// Take back the note [`Unit::archive_note`] put away last, if it is
    /// `text` written on `on`: it is the unit's note again.
    pub fn unarchive_note(&mut self, text: &str, on: Option<&str>) {
        let last = self.dive.archived.last();
        if last.is_some_and(|a| a.text == text && a.on.as_deref() == on) {
            self.dive.archived.pop();
        }
        self.dive.note = text.to_string();
        self.dive.note_on = on.map(String::from);
    }

    /// Forget the marks on findings the unit no longer has: the agent
    /// described it again in other words.
    pub fn prune_useful(&mut self) {
        if self.dive.useful.is_empty() {
            return;
        }
        let keys: BTreeSet<String> = super::comments::comments(self)
            .into_iter()
            .map(|c| c.key)
            .collect();
        self.dive.useful.retain(|k, _| keys.contains(k));
    }

    pub fn short_name(&self) -> &str {
        self.symbol.rsplit("::").next().unwrap_or(&self.symbol)
    }

    pub fn highest_risk(&self) -> Option<Risk> {
        self.changes.iter().map(|c| c.risk).max()
    }

    pub fn status_word(&self) -> &'static str {
        match self.status {
            UnitStatus::Added => "added",
            UnitStatus::Removed => "removed",
            UnitStatus::Changed => "changed",
            UnitStatus::NoBehaviorChange => "no behavior change",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Marker {
    Added,
    Changed,
    Removed,
}

impl Marker {
    pub fn symbol(self) -> &'static str {
        match self {
            Marker::Added => "+",
            Marker::Changed => "~",
            Marker::Removed => "−",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Risk {
    Low,
    Medium,
    High,
}

impl Risk {
    /// `low`, `medium`, `high`.
    pub fn word(self) -> &'static str {
        match self {
            Risk::Low => "low",
            Risk::Medium => "medium",
            Risk::High => "high",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Side {
    Old,
    New,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct LineRef {
    pub side: Side,
    pub line: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Change {
    pub marker: Marker,
    pub statement: String,
    pub evidence: Vec<LineRef>,
    pub risk: Risk,
}

impl Review {
    /// Mark finding `finding` of unit `unit_id` (an index into
    /// [`super::comments::comments`], the order its boxes are drawn in) as
    /// useful (`Some(true)`), not useful (`Some(false)`) or neither
    /// (`None`). The mark is one undo step and one line of the log
    /// ([`crate::useful`]). False, and nothing changes, when there is no
    /// such finding or it has that mark already.
    pub fn mark_useful(&mut self, unit_id: &str, finding: usize, mark: Option<bool>) -> bool {
        let found = self
            .unit(unit_id)
            .and_then(|u| super::comments::comments(u).into_iter().nth(finding));
        let Some(c) = found else {
            return false;
        };
        if !self.set_useful(unit_id, &c.key, mark) {
            return false;
        }
        self.history.record(super::history::Step {
            marks: vec![super::history::MarkChange {
                id: unit_id.to_string(),
                finding: c.key,
                before: c.useful,
                after: mark,
            }],
            ..Default::default()
        });
        true
    }

    /// Set the mark of the finding with `key` on unit `unit_id`, and log
    /// it; no undo step (undo itself uses this). False when the unit has
    /// no such finding (any more) or the mark is `mark` already.
    pub fn set_useful(&mut self, unit_id: &str, key: &str, mark: Option<bool>) -> bool {
        let Some(u) = self.unit(unit_id) else {
            return false;
        };
        let found = super::comments::comments(u)
            .into_iter()
            .find(|c| c.key == key);
        let Some(c) = found.filter(|c| c.useful != mark) else {
            return false;
        };
        let entry = crate::useful::Entry::of(self, u, &c, mark);
        if let Some(u) = self.unit_mut(unit_id) {
            match mark {
                Some(m) => u.dive.useful.insert(key.to_string(), m),
                None => u.dive.useful.remove(key),
            };
        }
        crate::useful::append(&entry);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn old_decisions_migrate_to_investigate() {
        for (old, want) in [
            ("\"Investigate\"", Decision::Investigate),
            ("\"Accepted\"", Decision::Accepted),
            ("\"Pending\"", Decision::Pending),
        ] {
            assert_eq!(
                serde_json::from_str::<Decision>(old).unwrap(),
                want,
                "{old}"
            );
        }
        assert_eq!(
            serde_json::to_string(&Decision::Investigate).unwrap(),
            "\"Investigate\""
        );
    }

    #[test]
    fn old_unit_json_loads_without_dive_fields() {
        let u: Unit = serde_json::from_value(serde_json::json!({
            "id": "a::f", "file": "a.rs", "symbol": "f", "kind": "Function",
            "status": "Changed", "old_range": null, "new_range": null,
            "fingerprint": "x", "changes": [], "callers": [], "callees": [],
            "decision": "Investigate"
        }))
        .unwrap();
        assert_eq!(u.dive, Dive::default());
        assert!(u.dive_pending.is_empty());
    }

    #[test]
    fn a_unit_saved_with_a_second_opinion_findings_and_proofs_still_loads() {
        let cite = serde_json::json!({"file": "a.rs", "start": 3, "end": 4});
        let check = serde_json::json!({"agree": false, "why": "it is checked", "evidence": cite});
        let u: Unit = serde_json::from_value(serde_json::json!({
            "id": "a::f", "file": "a.rs", "symbol": "f", "kind": "Function",
            "status": "Changed", "old_range": null, "new_range": null,
            "fingerprint": "x", "changes": [], "callers": [], "callees": [],
            "decision": "Pending",
            "checks": {
                "cost": {"why": "Drops a table.", "evidence": [{"side": "new", "line": 3}]},
                "second": {
                    "risk": "high",
                    "verdicts": [{"statement": "s", "agree": false, "why": "w", "evidence": []}],
                    "missed": []
                },
                "second_failed": "timed out"
            },
            "dive": {
                "results": {
                    "Security": {
                        "text": "one finding", "sources": [],
                        "audit": {
                            "findings": [{
                                "class": "injection", "severity": "high", "confidence": "medium",
                                "title": "the id reaches the query",
                                "source": cite, "path": [], "sink": cite,
                                "missing": "a bound parameter", "exploit": "id = 1 OR 1=1",
                                "path_verified": true,
                                "second": check,
                                "proof": {"state": "proven", "case": "c", "before": "1", "after": "12"}
                            }],
                            "holds": []
                        }
                    },
                    "Fix": {
                        "text": "binds the id", "sources": [],
                        "proposal": {
                            "reason": {"for": "note"}, "summary": "binds the id", "hunks": [],
                            "second": check
                        }
                    }
                },
                "note": ""
            }
        }))
        .unwrap();
        assert_eq!(u.checks.cost.as_ref().unwrap().why, "Drops a table.");
        assert_eq!(u.dive.results.len(), 1, "the security answer is dropped");
        assert!(u.dive.results[&DiveKind::Fix].proposal.is_some());
    }

    #[test]
    fn dive_round_trips_but_pending_is_not_persisted() {
        let mut u: Unit = serde_json::from_value(serde_json::json!({
            "id": "a::f", "file": "a.rs", "symbol": "f", "kind": "Function",
            "status": "Changed", "old_range": null, "new_range": null,
            "fingerprint": "x", "changes": [], "callers": [], "callees": [],
            "decision": "Investigate"
        }))
        .unwrap();
        u.dive.results.insert(
            DiveKind::Recommend,
            DiveResult {
                text: "t".into(),
                sources: vec!["s".into()],
                proposal: None,
            },
        );
        u.dive.note = "n".into();
        u.dive_pending.insert(DiveKind::Recommend);
        let back: Unit = serde_json::from_str(&serde_json::to_string(&u).unwrap()).unwrap();
        assert_eq!(back.dive, u.dive);
        assert!(back.dive_pending.is_empty());
    }

    #[test]
    fn a_unit_saved_with_a_tests_answer_loads_without_it() {
        let u: Unit = serde_json::from_value(serde_json::json!({
            "id": "a::f", "file": "a.rs", "symbol": "f", "kind": "Function",
            "status": "Changed", "old_range": null, "new_range": null,
            "fingerprint": "x", "changes": [], "callers": [], "callees": [],
            "decision": "Investigate",
            "dive": {
                "results": {
                    "Recommend": {"text": "keep it", "sources": ["s"]},
                    "Tests": {
                        "text": "one test",
                        "sources": [],
                        "coverage": {
                            "search": {
                                "tests": [{
                                    "name": "test_f",
                                    "cite": {"file": "t.rs", "start": 1, "end": 2},
                                    "reach": {"how": "calls", "line": 2}
                                }],
                                "total": 1
                            },
                            "judged": true,
                            "covered": [],
                            "gaps": []
                        }
                    }
                },
                "note": "n"
            }
        }))
        .unwrap();
        assert_eq!(
            u.dive.results.keys().collect::<Vec<_>>(),
            [&DiveKind::Recommend]
        );
        assert_eq!(u.dive.results[&DiveKind::Recommend].text, "keep it");
        assert_eq!(u.dive.note, "n");
    }
}
