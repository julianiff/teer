//! The session as a client of the teer server ([`crate::client`]): the
//! server owns the review that every client shares, and this is the one
//! place the session talks to it.
//!
//! With a [`Link`], what the reviewer changes in the shared review (a
//! decision, a note, a mark on a finding, undo, a fix round, a proposed
//! change) is made here at once, as without a server, and sent to the
//! server as an [`Ask`]. The server answers every client with the review as
//! it is then ([`ServerEvent::Review`]), and [`App::server_event`] makes the
//! session's review say the same: so a unit accepted in another client is
//! accepted here. The connection has a task of its own; the session only
//! sends on a channel and takes events, and never waits for the socket.
//!
//! Without a link (`TEER_NO_SERVER=1`, no terminal, or the server went
//! away) the session works alone and saves the review itself.
//!
//! What only the screen has (the cursor, the questions and their answers,
//! what its own agent wrote) the server has no place for: [`super::own`]
//! keeps it.

use std::collections::{BTreeSet, HashMap};
use std::hash::{Hash, Hasher};
use std::path::PathBuf;
use std::time::Duration;

use anyhow::{Context, Result};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};

use super::app::{App, AppEvent, Effect};
use crate::client::{Client, Endpoint};
use crate::fix::{HunkState, Proposal, ProposedHunk};
use crate::proto::{self, Action, ClientKind, Event, Message, ReviewState, Target, Update};
use crate::review::comments::{Comment, comments};
use crate::review::dive::DiveEvent;
use crate::review::history::{Change, Step};
use crate::review::model::{AcceptedBy, Decision, DiveKind, PrInfo, Prep, Range, Review, Unit};
use crate::review::store;

/// Who runs the model part of prepare while the screen is a client. False:
/// the screen asks its own agent, as it does alone. True: the server does
/// (`server::prepare`), and the screen takes what the server saved
/// ([`ServerEvent::Described`]). The one place this is decided.
pub const SERVER_PREPARES: bool = true;

/// The user's server, for a screen to attach to: none with
/// `TEER_NO_SERVER` set (to anything but `0`), and none without a
/// terminal to show a screen on.
pub fn endpoint() -> Option<Endpoint> {
    use std::io::IsTerminal;
    let alone = std::env::var_os("TEER_NO_SERVER").is_some_and(|v| !v.is_empty() && v != "0");
    if alone || !std::io::stdout().is_terminal() {
        return None;
    }
    Endpoint::user().ok()
}

/// What the session asks of the server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ask {
    Accept(String),
    Flag(String),
    Unflag(String),
    /// Set the note on a unit; `None` deletes it.
    Note {
        unit: String,
        text: Option<String>,
    },
    /// Mark finding `finding` (the server's index) of a unit.
    Useful {
        unit: String,
        finding: usize,
        useful: Option<bool>,
    },
    /// Take back the last step of the review.
    Undo,
    /// A fix round began: what is flagged is with the agent.
    Send,
    /// Put proposed hunks in. `files` are the files they change.
    Apply {
        unit: String,
        hunks: Vec<usize>,
        files: Vec<PathBuf>,
    },
    /// On a pull request: keep proposed hunks as suggestions.
    Suggest {
        unit: String,
        hunks: Vec<usize>,
    },
    /// Ask the agent for a proposed change to a unit, on the code with
    /// `fingerprint`.
    Propose {
        unit: String,
        fingerprint: String,
    },
    /// The code changed: read the change again. With `settled`, the files
    /// went quiet after a fix round: the round ends.
    Reread {
        settled: bool,
    },
}

impl Ask {
    /// The ask for setting `unit` to `d`.
    pub fn decide(unit: &str, d: Decision) -> Ask {
        match d {
            Decision::Accepted => Ask::Accept(unit.to_string()),
            Decision::Investigate => Ask::Flag(unit.to_string()),
            Decision::Pending => Ask::Unflag(unit.to_string()),
        }
    }

    /// Is it answered at once, on the connection the review comes on? The
    /// others take the server a while (git, an agent) and get a
    /// connection of their own, so the review stays current meanwhile.
    fn quick(&self) -> bool {
        !matches!(
            self,
            Ask::Apply { .. } | Ask::Propose { .. } | Ask::Reread { .. }
        )
    }
}

/// What the server tells the session.
#[derive(Debug)]
pub enum ServerEvent {
    /// The review as the server has it now, with the item's fix rounds and
    /// whether the turn is the agent's.
    Review {
        review: Box<ReviewState>,
        rounds: u32,
        theirs: bool,
    },
    /// A quick [`Ask`] is answered, or why the server did not take it.
    Answered(Result<(), String>),
    /// The proposed change asked for on `unit` is with the review.
    Proposed { unit: String },
    /// The review as the server saved it has units described that the
    /// server's review now says are ready.
    Described(Box<Review>),
    /// The server is not there (any more), and why.
    Lost(String),
}

/// The session's end of the connection.
#[derive(Debug)]
pub struct Link {
    tx: UnboundedSender<Ask>,
    task: tokio::task::JoinHandle<()>,
    /// The review as the server sent it last.
    pub server: Option<ReviewState>,
    rounds: u32,
    theirs: bool,
    /// Quick asks not answered yet. What the server sends meanwhile is of
    /// before them: it waits in `held`.
    waiting: usize,
    held: Option<(ReviewState, u32, bool)>,
    /// The units of the server's review as compared last ([`signature`]).
    seen: Option<u64>,
    /// A re-run is on its way.
    pub rerunning: bool,
    /// The re-run on its way follows the server's review: the server is
    /// not asked to read the change again.
    following: bool,
    /// Units a proposed change was asked for, with the one the server had
    /// then: that one is not the answer.
    asked: HashMap<String, Option<proto::ProposalState>>,
}

/// The change `review` is of, as the server opens it.
fn target(review: &Review) -> Target {
    match &review.pr {
        Some(pr) => Target::Pr {
            url: pr_url(pr),
            repo: pr.repo_dir.clone(),
        },
        None => Target::Repo {
            path: review.repo_root.clone(),
            base: (review.head != crate::git::WORKTREE).then(|| review.base.clone()),
        },
    }
}

fn pr_url(pr: &PrInfo) -> String {
    let port = pr.port.map(|p| format!(":{p}")).unwrap_or_default();
    format!(
        "https://{}{port}/{}/{}/pull/{}",
        pr.host, pr.owner, pr.repo, pr.number
    )
}

impl Link {
    /// Attach to the server at `ep` (it is started when none runs) for the
    /// change `review` is of. The connection is made on a task of its own:
    /// what it finds comes on `events` as [`AppEvent::Server`], and what is
    /// asked before it stands is sent once it does.
    pub fn attach(ep: Endpoint, review: &Review, events: UnboundedSender<AppEvent>) -> Link {
        let (tx, asks) = unbounded_channel();
        let task = tokio::spawn(run(ep, target(review), review.pr.clone(), asks, events));
        Link {
            tx,
            task,
            server: None,
            rounds: 0,
            theirs: false,
            waiting: 0,
            held: None,
            seen: None,
            rerunning: false,
            following: false,
            asked: HashMap::new(),
        }
    }

    /// Send `ask`. It never waits: the task sends it on.
    pub fn ask(&mut self, ask: Ask) {
        let quick = ask.quick();
        if let Ask::Propose { unit, .. } = &ask {
            let had = (self.server.as_ref())
                .and_then(|r| r.units.iter().find(|u| &u.id == unit))
                .and_then(|u| u.proposal.clone());
            self.asked.insert(unit.clone(), had);
        }
        if self.tx.send(ask).is_ok() && quick {
            self.waiting += 1;
        }
    }

    /// The index the server has for finding `c` of `u`: `None` for one the
    /// server does not know (the screen's own agent wrote it).
    pub fn finding(&self, u: &Unit, c: &Comment) -> Option<usize> {
        let theirs = self.server.as_ref()?.units.iter().find(|w| w.id == u.id)?;
        theirs.findings.iter().position(|f| same_finding(f, c))
    }

    /// Does the server's review have a step to take back?
    pub fn can_undo(&self) -> bool {
        self.server.as_ref().is_some_and(|r| r.can_undo)
    }

    /// The screen closes: send what is still asked, then let the
    /// connection go. The server keeps the review.
    pub async fn close(self) {
        let Link { tx, task, .. } = self;
        drop(tx);
        let _ = tokio::time::timeout(Duration::from_secs(3), task).await;
    }
}

fn same_finding(f: &proto::Finding, c: &Comment) -> bool {
    f.source == c.source.word() && f.statement == c.text.join("\n")
}

/// The units a review has and where each is: two reviews of the same code
/// have the same.
fn signature<'a>(units: impl Iterator<Item = (&'a str, Option<Range>, Option<Range>)>) -> u64 {
    let mut all: Vec<_> = units
        .map(|(id, old, new)| {
            let ends = |r: Option<Range>| r.map(|r| (r.start, r.end));
            (id, ends(old), ends(new))
        })
        .collect();
    all.sort();
    let mut h = std::collections::hash_map::DefaultHasher::new();
    all.hash(&mut h);
    h.finish()
}

fn range(l: proto::Lines) -> Range {
    Range::new(l.start, l.end)
}

fn hunk_state(s: proto::HunkState) -> HunkState {
    match s {
        proto::HunkState::Proposed => HunkState::Proposed,
        proto::HunkState::Applied => HunkState::Applied,
        proto::HunkState::Suggested => HunkState::Suggested,
    }
}

/// Is `p` the server's proposal `w`, hunk for hunk (their states aside)?
fn same_hunks(p: &Proposal, w: &proto::ProposalState) -> bool {
    p.hunks.len() == w.hunks.len()
        && p.hunks.iter().zip(&w.hunks).all(|(h, w)| {
            h.file == w.file && h.lines == range(w.lines) && h.old == w.old && h.new == w.new
        })
}

/// The server's proposal `w` for `u` as the session keeps one. The wire
/// does not say what it answers or whether each hunk parses.
fn proposal(u: &Unit, w: &proto::ProposalState) -> Proposal {
    let reason = crate::fix::propose::target(u).map(|(reason, _)| reason);
    Proposal {
        reason: reason.unwrap_or(crate::fix::Reason::Flagged),
        summary: w.summary.clone(),
        hunks: (w.hunks.iter())
            .map(|h| ProposedHunk {
                file: h.file.clone(),
                lines: range(h.lines),
                old: h.old.clone(),
                new: h.new.clone(),
                why: h.why.clone(),
                parses: true,
                state: hunk_state(h.state),
            })
            .collect(),
        dropped: 0,
    }
}

/// Make unit `u` say what the server's `w` says: its decision, its note,
/// the marks on its findings and how its proposed hunks stand. A decision
/// the reviewer made elsewhere is added to `decided`. Whether anything
/// changed.
fn take_unit(u: &mut Unit, w: &proto::UnitState, decided: &mut Vec<Change>) -> bool {
    let mut changed = false;
    let d = match w.decision {
        proto::Decision::Pending => Decision::Pending,
        proto::Decision::Accepted => Decision::Accepted,
        proto::Decision::Flagged => Decision::Investigate,
    };
    if u.decision != d || u.auto_accepted() != w.auto_accepted {
        // What teer accepts for the reviewer is no step of the reviewer's.
        if u.decision != d && !u.auto_accepted() && !w.auto_accepted {
            decided.push(Change {
                id: u.id.clone(),
                before: u.decision,
                after: d,
            });
        }
        u.decision = d;
        u.accepted_by = match (d, w.auto_accepted) {
            (Decision::Accepted, true) => Some(AcceptedBy::Auto),
            (Decision::Accepted, false) => Some(AcceptedBy::Reviewer),
            _ => None,
        };
        changed = true;
    }
    let text = w.note.as_ref().map_or("", |n| n.text.trim());
    if u.dive.note.trim() != text {
        u.dive.note = text.to_string();
        u.dive.note_on = (!text.is_empty()).then(|| u.fingerprint.clone());
        changed = true;
    }
    if let Some(n) = &w.note
        && u.note_is_stale() != n.stale
    {
        // Written on other code: which, the server does not say.
        u.dive.note_on = Some(if n.stale {
            String::new()
        } else {
            u.fingerprint.clone()
        });
        changed = true;
    }
    // The server keeps the log of the marks: here they are only shown.
    let found = comments(u);
    for f in &w.findings {
        let Some(c) = found.iter().find(|c| same_finding(f, c)) else {
            continue;
        };
        if c.useful != f.useful {
            put_mark(u, &c.key, f.useful);
            changed = true;
        }
    }
    let fix = u.dive.results.get_mut(&DiveKind::Fix);
    if let (Some(p), Some(w)) = (fix.and_then(|r| r.proposal.as_mut()), &w.proposal)
        && same_hunks(p, w)
    {
        for (h, w) in p.hunks.iter_mut().zip(&w.hunks) {
            let state = hunk_state(w.state);
            changed |= h.state != state;
            h.state = state;
        }
    }
    changed
}

/// Set the mark on the finding with `key` of `u`, with no line in the log
/// of marks: the server wrote that line.
pub(crate) fn put_mark(u: &mut Unit, key: &str, mark: Option<bool>) {
    match mark {
        Some(m) => u.dive.useful.insert(key.to_string(), m),
        None => u.dive.useful.remove(key),
    };
}

fn described(u: &Unit) -> bool {
    matches!(u.prep, Prep::Ready | Prep::Unavailable)
}

impl App {
    /// Send `ask` to the server, when the session is its client.
    pub(crate) fn ask_server(&mut self, ask: Ask) {
        if let Some(link) = &mut self.link {
            link.ask(ask);
        }
    }

    /// Does the server run the model part of prepare for this review?
    pub fn server_prepares(&self) -> bool {
        SERVER_PREPARES && self.link.is_some()
    }

    /// Is there a step `u` takes back: one of this session, or with a
    /// server one of any client?
    pub fn can_undo(&self) -> bool {
        self.review.history.can_undo() || self.link.as_ref().is_some_and(Link::can_undo)
    }

    /// The server said something: see [`ServerEvent`].
    pub(crate) fn server_event(&mut self, ev: ServerEvent) -> Vec<Effect> {
        match ev {
            ServerEvent::Review {
                review,
                rounds,
                theirs,
            } => {
                let Some(link) = &mut self.link else {
                    return Vec::new();
                };
                if link.waiting > 0 {
                    link.held = Some((*review, rounds, theirs));
                    return Vec::new();
                }
                self.take_review(*review, rounds, theirs)
            }
            ServerEvent::Answered(result) => {
                let Some(link) = &mut self.link else {
                    return Vec::new();
                };
                link.waiting = link.waiting.saturating_sub(1);
                if let Err(why) = &result {
                    self.status = format!("The teer server did not take that: {why}");
                }
                if link.waiting > 0 {
                    return Vec::new();
                }
                // Not taken: the review is the server's again.
                let last = (link.server.clone())
                    .filter(|_| result.is_err())
                    .map(|r| (r, link.rounds, link.theirs));
                match link.held.take().or(last) {
                    Some((review, rounds, theirs)) => self.take_review(review, rounds, theirs),
                    None => Vec::new(),
                }
            }
            ServerEvent::Proposed { unit } => {
                let Some(link) = &mut self.link else {
                    return Vec::new();
                };
                link.asked.remove(&unit);
                match link.server.clone() {
                    Some(review) if link.waiting == 0 => {
                        let (rounds, theirs) = (link.rounds, link.theirs);
                        self.take_review(review, rounds, theirs)
                    }
                    _ => Vec::new(),
                }
            }
            ServerEvent::Described(saved) => self.take_described(&saved),
            ServerEvent::Lost(why) => {
                if self.link.take().is_none() {
                    return Vec::new();
                }
                self.status = format!(
                    "The teer server is not there ({why}). The review goes on here, alone."
                );
                // Alone, the session saves the review itself.
                vec![Effect::Save]
            }
        }
    }

    /// Make the session's review say what the server's says (see
    /// [`take_unit`]), fix rounds and proposed changes too, and list the
    /// units again: the cursor stays on its unit. When the server's review
    /// is of other code than the session's, the session reads the change
    /// again.
    fn take_review(&mut self, theirs: ReviewState, rounds: u32, with_agent: bool) -> Vec<Effect> {
        let mut changed = false;
        let mut decided = Vec::new();
        let mut proposed = Vec::new();
        let asked = self.link.as_ref().map(|l| l.asked.clone());
        let asked = asked.unwrap_or_default();
        for w in &theirs.units {
            let Some(u) = self.review.unit_mut(&w.id) else {
                continue;
            };
            changed |= take_unit(u, w, &mut decided);
            // A proposed change the session does not have. The one that was
            // there when another was asked for is not the answer.
            let Some(p) = &w.proposal else {
                continue;
            };
            let has = (u.dive.results.get(&DiveKind::Fix))
                .and_then(|r| r.proposal.as_ref())
                .is_some_and(|mine| same_hunks(mine, p));
            let stale = asked.get(&w.id).is_some_and(|had| had.as_ref() == Some(p));
            if !has && !stale {
                proposed.push(DiveEvent::Proposed {
                    id: u.id.clone(),
                    fingerprint: u.fingerprint.clone(),
                    text: p.summary.clone(),
                    proposal: Box::new(proposal(u, p)),
                });
            }
        }
        // Each decision made elsewhere is a step here too: the units
        // accepted for the reviewer are settled by what the steps name.
        for c in decided {
            self.review.history.record(Step {
                changes: vec![c],
                ..Default::default()
            });
        }
        changed |= self.take_rounds(&theirs, rounds, with_agent);
        let ours = signature(
            (self.review.units.iter()).map(|u| (u.id.as_str(), u.old_range, u.new_range)),
        );
        let their_units = signature((theirs.units.iter()).map(|u| {
            (
                u.id.as_str(),
                u.old_range.map(range),
                u.new_range.map(range),
            )
        }));
        let mut effects = Vec::new();
        if let Some(link) = &mut self.link {
            // The first review is of the code the session just read.
            let news = link.seen.is_some_and(|seen| seen != their_units);
            link.seen = Some(their_units);
            link.server = Some(theirs);
            link.rounds = rounds;
            link.theirs = with_agent;
            if news && ours != their_units && !link.rerunning && self.waiting.is_none() {
                link.following = true;
                self.status = "The code changed. Re-running the review…".into();
                effects.push(Effect::Rerun);
            }
        }
        if changed {
            self.rebuild_order();
        }
        for ev in proposed {
            if let DiveEvent::Proposed { id, .. } = &ev
                && let Some(link) = &mut self.link
            {
                link.asked.remove(id);
            }
            effects.extend(self.on_app_event(AppEvent::Dive(ev)));
        }
        effects
    }

    /// The fix rounds as the server has them, when another client began or
    /// ended one: a round of this session keeps its own list of what went
    /// out. Whether anything changed.
    fn take_rounds(&mut self, theirs: &ReviewState, rounds: u32, with_agent: bool) -> bool {
        let flow = &mut self.review.flow;
        if flow.round == rounds && flow.fixing == with_agent {
            return false;
        }
        let ids = |fix: proto::Fix| -> Vec<String> {
            (theirs.units.iter())
                .filter(|u| u.fix == Some(fix))
                .map(|u| u.id.clone())
                .collect()
        };
        flow.round = rounds;
        flow.fixing = with_agent;
        if with_agent {
            flow.sent = ids(proto::Fix::Sent);
            flow.fixed.clear();
            flow.not_fixed.clear();
        } else {
            flow.fixed = ids(proto::Fix::Fixed);
            flow.not_fixed = ids(proto::Fix::NotFixed);
            let all: BTreeSet<&String> = flow.fixed.iter().chain(&flow.not_fixed).collect();
            if !all.is_empty() {
                flow.sent = all.into_iter().cloned().collect();
            }
        }
        true
    }

    /// Take what the server's agent wrote about the units from the review
    /// the server saved: a unit of the same code that is not described
    /// here gets its statements, its summary and its checks.
    fn take_described(&mut self, saved: &Review) -> Vec<Effect> {
        let mut any = false;
        for u in &mut self.review.units {
            let from = saved.unit(&u.id).filter(|s| s.fingerprint == u.fingerprint);
            let Some(s) = from.filter(|s| described(s) && !described(u)) else {
                continue;
            };
            u.changes = s.changes.clone();
            u.summary = s.summary.clone();
            u.explain = s.explain.clone();
            u.prep = s.prep;
            u.checks = s.checks.clone();
            u.reasons = s.reasons.clone();
            any = true;
        }
        let same = (saved.base.as_str(), saved.head.as_str())
            == (self.review.base.as_str(), self.review.head.as_str());
        if same && self.review.intent.summary.is_none() && saved.intent.summary.is_some() {
            self.review.intent.summary = saved.intent.summary.clone();
            any = true;
        }
        if !any {
            return Vec::new();
        }
        self.rebuild_order();
        // The marks on the findings that are known now.
        let last = (self.link.as_ref())
            .filter(|l| l.waiting == 0)
            .and_then(|l| Some((l.server.clone()?, l.rounds, l.theirs)));
        let mut effects = match last {
            Some((review, rounds, theirs)) => self.take_review(review, rounds, theirs),
            None => Vec::new(),
        };
        effects.extend(self.propose_reached());
        effects.push(Effect::Save);
        effects
    }

    /// A re-run begins ([`Effect::Rerun`]): the server reads the change
    /// again too, unless the re-run follows the server's review. With a
    /// fix round out, the round ends there as it does here.
    pub(crate) fn rerun_begins(&mut self) {
        let settled = self.review.flow.fixing && self.review.pr.is_none();
        let Some(link) = &mut self.link else {
            return;
        };
        link.rerunning = true;
        if !std::mem::take(&mut link.following) {
            link.ask(Ask::Reread { settled });
        }
    }

    /// The re-run is in, or failed.
    pub(crate) fn rerun_ended(&mut self) {
        if let Some(link) = &mut self.link {
            link.rerunning = false;
        }
    }
}

// ---- The connection ---------------------------------------------------------

fn tell(events: &UnboundedSender<AppEvent>, ev: ServerEvent) {
    let _ = events.send(AppEvent::Server(ev));
}

/// What the task remembers of what it sent, to send only news.
#[derive(Default)]
struct Sent {
    review: Option<(ReviewState, u32, bool)>,
    /// The units the server's review said were described.
    described: BTreeSet<String>,
}

/// Send the review `client` has now, when it is news; and what the server
/// saved of it, when more of its units are described than before.
fn send_review(
    client: &Client,
    item: &str,
    pr: &Option<PrInfo>,
    sent: &mut Sent,
    events: &UnboundedSender<AppEvent>,
) {
    let state = client.state();
    let Some(review) = state.review.as_ref().filter(|r| r.item == item) else {
        return;
    };
    let of = state.items.iter().find(|i| i.id == item);
    let rounds = of.map_or(0, |i| i.fix_rounds);
    let theirs = of.is_some_and(|i| i.turn == proto::Turn::Theirs);
    if (sent.review.as_ref()).is_some_and(|(r, n, t)| r == review && *n == rounds && *t == theirs) {
        return;
    }
    sent.review = Some((review.clone(), rounds, theirs));
    tell(
        events,
        ServerEvent::Review {
            review: Box::new(review.clone()),
            rounds,
            theirs,
        },
    );
    let described: BTreeSet<String> = (review.units.iter())
        .filter(|u| matches!(u.prep, proto::Prep::Ready | proto::Prep::Unavailable))
        .map(|u| u.id.clone())
        .collect();
    if described.is_subset(&sent.described) {
        sent.described = described;
        return;
    }
    sent.described = described;
    let (root, pr, events) = (review.root.clone(), pr.clone(), events.clone());
    let (base, head) = (review.base.clone(), review.head.clone());
    tokio::task::spawn_blocking(move || {
        // The server saves a review before it sends it.
        let saved = store::load_latest(&root, pr.as_ref());
        if let Some(saved) = saved.filter(|s| s.base == base && s.head == head) {
            tell(&events, ServerEvent::Described(Box::new(saved)));
        }
    });
}

/// Connect, open the change and follow its review. The item's id.
async fn open(ep: &Endpoint, target: Target) -> Result<(Client, String)> {
    let mut client = Client::connect(ep, ClientKind::Tui).await?;
    let item = client.act(Action::Open { target }).await?;
    let item = item.context("the server opened no item")?;
    let follow = Action::Subscribe {
        item: Some(item.clone()),
    };
    client.act(follow).await?;
    Ok((client, item))
}

/// The task of a [`Link`]: holds the connection, sends each ask on and
/// tells the session what the server says. Ends when the session lets its
/// end go, or when the server is gone.
async fn run(
    ep: Endpoint,
    target: Target,
    pr: Option<PrInfo>,
    mut asks: UnboundedReceiver<Ask>,
    events: UnboundedSender<AppEvent>,
) {
    let (mut client, item) = match open(&ep, target.clone()).await {
        Ok(opened) => opened,
        Err(e) => return tell(&events, ServerEvent::Lost(format!("{e:#}"))),
    };
    let mut sent = Sent::default();
    send_review(&client, &item, &pr, &mut sent, &events);
    loop {
        tokio::select! {
            ask = asks.recv() => {
                let Some(ask) = ask else {
                    return;
                };
                if !ask.quick() {
                    tokio::spawn(slow(ep.clone(), item.clone(), target.clone(), ask, events.clone()));
                    continue;
                }
                let result = client.act(action(&item, &target, ask)).await;
                send_review(&client, &item, &pr, &mut sent, &events);
                tell(&events, ServerEvent::Answered(result.map(|_| ()).map_err(|e| format!("{e:#}"))));
            }
            message = client.recv() => match message {
                Err(e) => return tell(&events, ServerEvent::Lost(format!("{e:#}"))),
                Ok(Message::Bye { message, .. }) => return tell(&events, ServerEvent::Lost(message)),
                Ok(Message::Update { update: Update::Removed { item: gone } }) if gone == item => {
                    return tell(&events, ServerEvent::Lost("this change left the inbox".into()));
                }
                Ok(_) => send_review(&client, &item, &pr, &mut sent, &events),
            },
        }
    }
}

/// The action `ask` is, on `item` (the change at `target`).
fn action(item: &str, target: &Target, ask: Ask) -> Action {
    let item = item.to_string();
    match ask {
        Ask::Accept(unit) => Action::Accept { item, unit },
        Ask::Flag(unit) => Action::Flag { item, unit },
        Ask::Unflag(unit) => Action::Unflag { item, unit },
        Ask::Note { unit, text } => Action::Note { item, unit, text },
        Ask::Useful {
            unit,
            finding,
            useful,
        } => Action::Useful {
            item,
            unit,
            finding,
            useful,
        },
        Ask::Undo => Action::Undo { item },
        // The screen delivered it already (`App::round_out`).
        Ask::Send => Action::Sent { item },
        Ask::Apply { unit, hunks, .. } | Ask::Suggest { unit, hunks } => {
            Action::Apply { item, unit, hunks }
        }
        Ask::Propose { unit, .. } => Action::Propose { item, unit },
        // Opening a change that is there reads it again.
        Ask::Reread { .. } => Action::Open {
            target: target.clone(),
        },
    }
}

/// Carry out an ask that takes the server a while, on a connection of its
/// own, and tell the session how it went.
async fn slow(
    ep: Endpoint,
    item: String,
    target: Target,
    ask: Ask,
    events: UnboundedSender<AppEvent>,
) {
    let done = async {
        let mut client = Client::connect(&ep, ClientKind::Tui).await?;
        match (&ask, &target) {
            // The files went quiet after a fix round: the round ends.
            (Ask::Reread { settled: true }, Target::Repo { path, .. }) => {
                let repo = path.clone();
                client.emit(Event::TreeQuiet { repo }).await
            }
            _ => client.act(action(&item, &target, ask.clone())).await,
        }
    };
    let result: Result<Option<String>> = done.await;
    let result = result.map_err(|e| format!("{e:#}"));
    match ask {
        Ask::Apply { unit, hunks, files } => {
            let _ = events.send(AppEvent::FixApplied {
                unit_id: unit,
                hunks,
                result: result.map(|_| files),
            });
        }
        Ask::Propose { unit, fingerprint } => match result {
            Ok(_) => tell(&events, ServerEvent::Proposed { unit }),
            Err(error) => {
                let _ = events.send(AppEvent::Dive(DiveEvent::Failed {
                    id: unit,
                    fingerprint,
                    kind: DiveKind::Fix,
                    error,
                }));
            }
        },
        // Nothing left to review there ends the item: the server says so
        // on the review's connection.
        _ => {
            if let Err(e) = result {
                crate::log::write(&format!(
                    "the teer server did not read the change again: {e}"
                ));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::review::model::Marker;

    fn app() -> App {
        linked().0
    }

    /// A session with a link, and what it asks of the server.
    fn linked() -> (App, UnboundedReceiver<Ask>) {
        let mut a = crate::session::app::tests::app(3);
        let (tx, asks) = unbounded_channel();
        a.link = Some(Link {
            tx,
            task: tokio::spawn(async {}),
            server: None,
            rounds: 0,
            theirs: false,
            waiting: 0,
            held: None,
            seen: None,
            rerunning: false,
            following: false,
            asked: HashMap::new(),
        });
        (a, asks)
    }

    /// The server's review of `a`'s review, as it is now.
    fn wire(a: &App) -> ReviewState {
        crate::server::reviews::wire("item", &a.review, &Default::default(), 0)
    }

    fn review(r: ReviewState) -> ServerEvent {
        ServerEvent::Review {
            review: Box::new(r),
            rounds: 0,
            theirs: false,
        }
    }

    fn unit<'a>(r: &'a mut ReviewState, id: &str) -> &'a mut proto::UnitState {
        r.units.iter_mut().find(|u| u.id == id).unwrap()
    }

    #[tokio::test]
    async fn a_decision_and_a_note_of_another_client_show_and_the_cursor_stays() {
        let mut a = app();
        let mut theirs = wire(&a);
        a.server_event(review(theirs.clone()));
        let at = a.selected_id();
        unit(&mut theirs, "u2").decision = proto::Decision::Accepted;
        unit(&mut theirs, "u1").decision = proto::Decision::Flagged;
        unit(&mut theirs, "u1").note = Some(proto::Note {
            text: "why?".into(),
            stale: false,
        });
        let effects = a.server_event(review(theirs));
        assert!(effects.is_empty(), "{effects:?}");
        assert_eq!(a.review.unit("u2").unwrap().decision, Decision::Accepted);
        assert_eq!(a.review.unit("u1").unwrap().decision, Decision::Investigate);
        assert_eq!(a.review.unit("u1").unwrap().dive.note, "why?");
        assert!(!a.review.unit("u1").unwrap().note_is_stale());
        assert_eq!(a.selected_id(), at);
        assert_eq!(a.decision_counts(), (1, 1, 1));
    }

    #[tokio::test]
    async fn what_the_server_sends_waits_until_the_sessions_asks_are_answered() {
        let (mut a, mut asks) = linked();
        let before = wire(&a);
        a.server_event(review(before.clone()));
        a.decide_ids(&["u0".to_string()], Decision::Accepted);
        assert_eq!(asks.try_recv(), Ok(Ask::Accept("u0".into())));
        // Of before the ask: it does not take the decision back.
        a.server_event(review(before.clone()));
        assert_eq!(a.review.unit("u0").unwrap().decision, Decision::Accepted);
        // The server did not take it: the review is the server's again.
        a.server_event(ServerEvent::Answered(Err("no unit u0".into())));
        assert_eq!(a.review.unit("u0").unwrap().decision, Decision::Pending);
        assert!(a.status.contains("no unit u0"), "{}", a.status);
    }

    #[tokio::test]
    async fn other_code_at_the_server_reruns_the_review_once() {
        let mut a = app();
        let mut theirs = wire(&a);
        // The first review is of the code just read, whatever it lists.
        theirs.units.pop();
        assert!(a.server_event(review(theirs.clone())).is_empty());
        unit(&mut theirs, "u0").new_range = Some(proto::Lines { start: 40, end: 50 });
        assert_eq!(a.server_event(review(theirs.clone())), [Effect::Rerun]);
        a.rerun_begins();
        // The same again, and news while the re-run is on its way.
        assert!(a.server_event(review(theirs.clone())).is_empty());
        unit(&mut theirs, "u0").new_range = Some(proto::Lines { start: 41, end: 51 });
        assert!(a.server_event(review(theirs)).is_empty());
    }

    #[tokio::test]
    async fn a_proposed_change_at_the_server_comes_in_as_the_agents_own() {
        let mut a = app();
        let mut theirs = wire(&a);
        a.server_event(review(theirs.clone()));
        let hunk = |state| proto::Hunk {
            file: "f0.rs".into(),
            lines: proto::Lines { start: 1, end: 1 },
            old: "a".into(),
            new: "b".into(),
            why: "safer".into(),
            state,
        };
        unit(&mut theirs, "u1").proposal = Some(proto::ProposalState {
            summary: "use b".into(),
            hunks: vec![hunk(proto::HunkState::Proposed)],
        });
        let effects = a.server_event(review(theirs.clone()));
        assert!(effects.contains(&Effect::Save), "{effects:?}");
        let has = |a: &App| super::super::fix::proposal(a.review.unit("u1").unwrap()).cloned();
        assert_eq!(has(&a).unwrap().summary, "use b");
        assert_eq!(has(&a).unwrap().open(), [0]);
        // Put in elsewhere: the hunk says so here.
        unit(&mut theirs, "u1").proposal.as_mut().unwrap().hunks[0].state =
            proto::HunkState::Applied;
        a.server_event(review(theirs));
        assert!(has(&a).unwrap().open().is_empty());
    }

    #[tokio::test]
    async fn a_fix_round_of_another_client_shows_on_its_units() {
        let mut a = app();
        let mut theirs = wire(&a);
        a.server_event(review(theirs.clone()));
        unit(&mut theirs, "u1").decision = proto::Decision::Flagged;
        unit(&mut theirs, "u1").fix = Some(proto::Fix::Sent);
        a.server_event(ServerEvent::Review {
            review: Box::new(theirs.clone()),
            rounds: 1,
            theirs: true,
        });
        assert!(a.review.flow.fixing);
        assert_eq!(a.review.flow.sent, ["u1"]);
        unit(&mut theirs, "u1").fix = Some(proto::Fix::Fixed);
        a.server_event(ServerEvent::Review {
            review: Box::new(theirs),
            rounds: 1,
            theirs: false,
        });
        assert!(!a.review.flow.fixing);
        assert_eq!(a.review.flow.fixed, ["u1"]);
    }

    #[tokio::test]
    async fn what_the_servers_agent_wrote_is_taken_for_units_of_the_same_code() {
        let mut a = app();
        let mut saved = a.review.clone();
        for u in &mut saved.units {
            u.prep = Prep::Ready;
            u.summary = Some("sums up".into());
            u.changes = vec![crate::review::model::Change {
                marker: Marker::Changed,
                statement: "Doubles it".into(),
                evidence: Vec::new(),
                risk: crate::review::model::Risk::Medium,
            }];
        }
        saved.units[2].fingerprint = "other code".into();
        a.review.units[0].prep = Prep::NotRequested;
        a.review.units[2].prep = Prep::NotRequested;
        let effects = a.server_event(ServerEvent::Described(Box::new(saved)));
        assert!(effects.contains(&Effect::Save), "{effects:?}");
        assert_eq!(a.review.units[0].summary.as_deref(), Some("sums up"));
        assert_eq!(a.review.units[0].changes.len(), 1);
        assert_eq!(a.review.units[2].prep, Prep::NotRequested);
    }

    #[tokio::test]
    async fn without_the_server_the_session_goes_on_alone_and_saves() {
        let mut a = app();
        let effects = a.server_event(ServerEvent::Lost("it stopped".into()));
        assert_eq!(effects, [Effect::Save]);
        assert!(a.link.is_none());
        assert!(a.status.contains("it stopped"), "{}", a.status);
        assert!(a.server_event(ServerEvent::Lost("again".into())).is_empty());
    }
}
