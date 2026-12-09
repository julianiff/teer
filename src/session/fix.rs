//! Proposed changes: asking for one (`<space>e`, or by itself when the
//! cursor reaches a file with a finding: [`App::propose_reached`]), and
//! applying its hunks (`p` one, `P` all) to the working tree, or, on a pull
//! request, keeping them as suggestions.
//!
//! The pane shows a unit's open hunks under its code; `p` takes the first
//! open hunk of the unit its cursor is on ([`App::hunks_to_put`]).

use std::collections::BTreeSet;
use std::path::PathBuf;

use super::app::{App, Effect, Overlay};
use super::tools;
use crate::fix::{HunkState, Proposal, ProposedHunk, Reason};
use crate::keymap::Action;
use crate::review::diff::{Kind, Row, expand_tabs};
use crate::review::model::{Decision, DiveKind, Prep, Unit};
use crate::syntax::Cache;

/// The change the agent proposed for `u`, when it has one.
pub fn proposal(u: &Unit) -> Option<&Proposal> {
    u.dive.results.get(&DiveKind::Fix)?.proposal.as_ref()
}

/// What a proposed change for `u` would answer (`fix::propose::target`):
/// the reviewer's note, else its statements that weigh medium or high,
/// else the advice. `None` when there is nothing to fix yet.
pub fn target(u: &Unit) -> Option<Reason> {
    crate::fix::propose::target(u).map(|(reason, _)| reason)
}

/// What a proposal answers, in a few words: `your note`, `what teer
/// found`, `the advice`.
pub fn answers(r: &Reason) -> String {
    match r {
        Reason::Note => "your note".into(),
        Reason::Statements => "what teer found".into(),
        Reason::Advice => "the advice".into(),
        Reason::Flagged => "your flag".into(),
    }
}

/// Lines hunk `h` adds and removes.
pub fn counts(h: &ProposedHunk) -> (usize, usize) {
    let lines = h.diff_lines();
    let added = lines.iter().filter(|l| l.starts_with('+')).count();
    let removed = lines.iter().filter(|l| l.starts_with('-')).count();
    (added, removed)
}

/// `src/x.php:3-5`: where hunk `h` is.
pub fn place(h: &ProposedHunk) -> String {
    let file = crate::util::sanitize(&h.file.display().to_string());
    if h.lines.end > h.lines.start {
        format!("{file}:{}-{}", h.lines.start, h.lines.end)
    } else {
        format!("{file}:{}", h.lines.start)
    }
}

/// What a hunk says when its file doesn't parse with it put in.
pub const NO_PARSE: &str = "doesn't parse";

/// How hunk `h` stands, in a word: `proposed`, `put in`, `suggested`.
pub fn state_word(s: HunkState) -> &'static str {
    match s {
        HunkState::Proposed => "proposed",
        HunkState::Applied => "put in",
        HunkState::Suggested => "suggested",
    }
}

/// Hunk `h` as diff rows, as the code change has its own: the lines `old`
/// and `new` share as context, the rest removed and added. Removed and
/// context rows carry their line in the code reviewed (from
/// `h.lines.start`), added and context rows theirs in the code with the
/// hunk put in. Tabs are expanded and the indentation every line shares is
/// dropped; with `syntax`, each row has its colours (each side parsed on
/// its own).
pub fn hunk_rows(h: &ProposedHunk, syntax: Option<&Cache>) -> Vec<Row> {
    let paint = |text: &str| syntax.map(|c| c.piece(&h.file, text));
    let (old_classes, new_classes) = (paint(&h.old), paint(&h.new));
    let class_of = |lines: &Option<std::sync::Arc<crate::syntax::Lines>>, k: usize| {
        lines
            .as_ref()
            .and_then(|l| l.get(k).cloned())
            .unwrap_or_default()
    };
    let start = h.lines.start;
    let (mut o, mut n) = (0usize, 0usize);
    let mut rows: Vec<Row> = h
        .diff_lines()
        .iter()
        .map(|l| {
            let text = l.get(1..).unwrap_or_default();
            let (kind, line, old, classes) = match l.as_bytes().first() {
                Some(b'-') => {
                    o += 1;
                    let c = class_of(&old_classes, o - 1);
                    (Kind::Removed, None, Some(start + o as u32 - 1), c)
                }
                Some(b'+') => {
                    n += 1;
                    let c = class_of(&new_classes, n - 1);
                    (Kind::Added, Some(start + n as u32 - 1), None, c)
                }
                _ => {
                    o += 1;
                    n += 1;
                    let c = class_of(&old_classes, o - 1);
                    let (line, old) = (start + n as u32 - 1, start + o as u32 - 1);
                    (Kind::Context, Some(line), Some(old), c)
                }
            };
            let (text, classes) = expand_tabs(text, &classes);
            Row {
                kind,
                line,
                old,
                text,
                classes,
            }
        })
        .collect();
    // The indentation every non-blank line shares.
    let lead = |t: &str| t.len() - t.trim_start_matches(' ').len();
    let common = rows
        .iter()
        .filter(|r| !r.text.trim().is_empty())
        .map(|r| lead(&r.text))
        .min()
        .unwrap_or(0);
    for r in &mut rows {
        let cut = common.min(lead(&r.text));
        r.text.drain(..cut);
        r.classes.drain(..cut.min(r.classes.len()));
    }
    rows
}

/// "1 hunk", "3 hunks".
fn plural(n: usize, word: &str) -> String {
    format!("{n} {word}{}", if n == 1 { "" } else { "s" })
}

/// The hunks of `u`'s proposed change not put in or suggested yet, by
/// index; none without a proposal.
pub fn open_hunks(u: &Unit) -> Vec<usize> {
    proposal(u).map(Proposal::open).unwrap_or_default()
}

/// Does `u` have a proposed change that waits for the reviewer: hunks
/// not put in yet, on a unit that isn't accepted?
pub fn awaits_answer(u: &Unit) -> bool {
    u.decision != Decision::Accepted && !open_hunks(u).is_empty()
}

impl App {
    /// May teer ask for a proposed change to `u` by itself: the reviewer
    /// flagged it or wrote a note on it, it is described (its statements
    /// are in), and nothing was proposed, is on its way or was asked on
    /// this code before. What teer found is no reason by itself: the
    /// reviewer says what needs a change.
    pub fn wants_proposal(&self, u: &Unit) -> bool {
        if u.decision == Decision::Accepted || matches!(u.prep, Prep::NotRequested | Prep::Pending)
        {
            return false;
        }
        if u.dive.results.contains_key(&DiveKind::Fix) || tools::pending(u, DiveKind::Fix) {
            return false;
        }
        if self.fix_asked.get(&u.id) == Some(&u.fingerprint) {
            return false;
        }
        u.decision == Decision::Investigate || !u.dive.note.trim().is_empty()
    }

    /// A unit was flagged, the cursor reached a file, or a unit was
    /// described: ask for a proposed change to each listed unit that
    /// wants one ([`App::wants_proposal`]), those of the file under the
    /// cursor first, as `<space>e` does but without a word: no
    /// status. Nothing with `[propose] auto = false`, without an agent, or
    /// while waiting for a fix round. At most `concurrency` are on their
    /// way at once; the rest are asked when one comes back.
    pub(crate) fn propose_reached(&mut self) -> Vec<Effect> {
        if !self.cfg.propose.auto || !self.can_ask() || self.waiting.is_some() {
            return Vec::new();
        }
        let Some(file) = self.selected().map(|u| u.file.clone()) else {
            return Vec::new();
        };
        let units = &self.review.units;
        let on_way = units
            .iter()
            .filter(|u| tools::pending(u, DiveKind::Fix))
            .count();
        let room = self.cfg.concurrency.max(1).saturating_sub(on_way);
        let here = self.file_units(&file);
        let ids: Vec<String> = here
            .clone()
            .chain((0..self.order.len()).filter(|pos| !here.contains(pos)))
            .map(|pos| &units[self.order[pos]])
            .filter(|u| self.wants_proposal(u))
            .map(|u| u.id.clone())
            .take(room)
            .collect();
        let mut effects = Vec::new();
        for id in ids {
            self.fix_quiet.insert(id.clone());
            effects.extend(self.ask_fix(&id));
        }
        effects
    }

    /// Ask the agent for a proposed change to unit `id`, and remember the
    /// code it was asked on: teer doesn't ask by itself twice.
    fn ask_fix(&mut self, id: &str) -> Vec<Effect> {
        if let Some(u) = self.review.unit(id) {
            self.fix_asked.insert(u.id.clone(), u.fingerprint.clone());
        }
        self.dive_on(id, DiveKind::Fix)
    }

    /// The proposed change to unit `id` came back, or failed. Whether teer
    /// asked for it by itself and the reviewer isn't looking at the unit:
    /// then a failure is logged and not said.
    pub(crate) fn fix_came_back(&mut self, id: &str) -> bool {
        let looking = self.in_pane() && self.selected().is_some_and(|u| u.id == id);
        self.fix_quiet.remove(id) && !looking
    }

    /// What `P` takes: the unit under the pane's cursor and its open
    /// hunks, by index (`p` takes the first). `None` with no open hunk
    /// there.
    pub fn hunks_to_put(&self) -> Option<(String, Vec<usize>)> {
        let u = self.selected()?;
        Some((u.id.clone(), open_hunks(u))).filter(|(_, h)| !h.is_empty())
    }

    /// Does the unit listed at `pos` have a proposed change that waits for
    /// the reviewer?
    fn awaits_at(&self, pos: usize) -> bool {
        awaits_answer(&self.review.units[self.order[pos]])
    }

    /// How many units have a proposed change that waits for the reviewer
    /// ([`awaits_answer`]).
    pub fn proposed_count(&self) -> usize {
        let units = self.review.units.iter();
        units.filter(|u| awaits_answer(u)).count()
    }

    /// Why `<space>e` has nothing to do for `u`, when it has neither a
    /// change nor one on its way: no agent, or nothing to fix yet (and the
    /// keys that give it something). The status says it.
    pub fn fix_idle(&self, u: &Unit) -> Option<String> {
        if proposal(u).is_some() || tools::pending(u, DiveKind::Fix) {
            return None;
        }
        if !self.can_ask() {
            return Some("No agent: proposing a change needs one.".into());
        }
        if target(u).is_some() {
            return None;
        }
        let k = |a: Action| self.keys.label(a);
        Some(format!(
            "Nothing to fix yet: {} asks what to do, {} writes a note.",
            k(Action::AskOpen),
            k(Action::NoteEdit)
        ))
    }

    /// `<space>e`: the agent proposes a change to the unit under the
    /// pane's cursor; with one there, or on its way, the pane scrolls to
    /// it. With nothing to do, the status says why ([`App::fix_idle`]).
    pub(crate) fn propose_fix(&mut self) -> Vec<Effect> {
        let Some(id) = self.selected_id() else {
            return Vec::new();
        };
        let mut effects = Vec::new();
        // The reviewer asks: what comes back is said.
        self.fix_quiet.remove(&id);
        let Some(u) = self.review.unit(&id) else {
            return effects;
        };
        // A note written since teer proposed for what it found: the change
        // the note asks for is another question.
        let renew = proposal(u)
            .is_some_and(|p| p.reason != Reason::Note && p.open().len() == p.hunks.len())
            && target(u) == Some(Reason::Note);
        if renew && let Some(u) = self.review.unit_mut(&id) {
            u.dive.results.remove(&DiveKind::Fix);
        }
        let Some(u) = self.review.unit(&id) else {
            return effects;
        };
        if let Some(p) = proposal(u) {
            if p.hunks.is_empty() {
                self.status = match p.dropped {
                    0 => format!("The agent proposed no change: {}", p.summary),
                    n => format!(
                        "The proposed change has no hunk left: {} dropped.",
                        plural(n, "hunk")
                    ),
                };
            }
            self.pane.reveal_fix.set(true);
            return effects;
        }
        let pending = tools::pending(u, DiveKind::Fix);
        let idle = self.fix_idle(u);
        if let Some(why) = idle {
            self.status = why;
            return effects;
        }
        self.pane.reveal_fix.set(true);
        if pending {
            self.status =
                "A change is on its way: the agent writes it, then teer checks it.".into();
            return effects;
        }
        effects.extend(self.ask_fix(&id));
        self.status = "The agent proposes a change; teer checks it before it shows.".into();
        effects
    }

    /// `p` (`all`: `P`): put the first open hunk (every open one) of the
    /// unit the pane's cursor is on ([`App::hunks_to_put`]) to the working
    /// tree, after asking; on a pull request, keep it as a suggestion for
    /// the review.
    pub(crate) fn apply_hunks(&mut self, all: bool) -> Vec<Effect> {
        let Some((id, mut todo)) = self.hunks_to_put() else {
            let ask = self.keys.label(Action::ToolFix);
            let Some(u) = self.selected() else {
                return Vec::new();
            };
            self.status = match proposal(u) {
                Some(p) if !p.hunks.is_empty() => {
                    let has = |s: HunkState| p.hunks.iter().any(|h| h.state == s);
                    let finish = self.keys.label(Action::FinishOpen);
                    match (has(HunkState::Applied), has(HunkState::Suggested)) {
                        (false, true) => format!(
                            "Every proposed hunk is suggested already: it goes into the review on {finish}."
                        ),
                        (true, false) => "Every proposed hunk is put in already.".into(),
                        _ => "Every proposed hunk is put in or suggested already.".into(),
                    }
                }
                Some(_) => "The agent proposed no change here.".into(),
                None if tools::pending(u, DiveKind::Fix) => {
                    "A change is on its way: the agent writes it, then teer checks it.".into()
                }
                None if self.file_units(&u.file).any(|p| self.awaits_at(p)) => format!(
                    "No proposed change on this unit: {} {} go to the unit that has one.",
                    self.keys.label(Action::MoveNextUnit),
                    self.keys.label(Action::MovePrevUnit)
                ),
                None => format!("No proposed change: {ask} asks for one."),
            };
            return Vec::new();
        };
        if !all {
            todo.truncate(1);
        }
        if self.review.pr.is_some() {
            return self.suggest_hunks(&id, &todo);
        }
        self.overlay = Overlay::ConfirmApply { id, hunks: todo };
        Vec::new()
    }

    /// The question before hunks `hunks` of unit `id` are written: "Put
    /// this hunk into src/x.php? (+3 −1)", "Put 4 hunks into 2 files?".
    pub fn apply_question(&self, id: &str, hunks: &[usize]) -> String {
        let Some(p) = self.review.unit(id).and_then(proposal) else {
            return String::new();
        };
        let picked: Vec<&ProposedHunk> = hunks.iter().filter_map(|&i| p.hunks.get(i)).collect();
        let files: BTreeSet<&std::path::Path> = picked.iter().map(|h| h.file.as_path()).collect();
        let (added, removed) = picked
            .iter()
            .map(|h| counts(h))
            .fold((0, 0), |(a, r), (x, y)| (a + x, r + y));
        let file = |f: &std::path::Path| crate::util::sanitize(&f.display().to_string());
        let mut q = match (picked.as_slice(), files.iter().next()) {
            ([h], _) => format!(
                "Put this hunk into {}? (+{added} −{removed})",
                file(&h.file)
            ),
            (_, Some(f)) if files.len() == 1 => format!(
                "Put {} into {}? (+{added} −{removed})",
                plural(picked.len(), "hunk"),
                file(f)
            ),
            _ => format!(
                "Put {} into {}?",
                plural(picked.len(), "hunk"),
                plural(files.len(), "file")
            ),
        };
        let broken = picked.iter().filter(|h| !h.parses).count();
        match (broken, picked.len()) {
            (0, _) => {}
            (1, 1) => q.push_str(" It doesn't parse."),
            (n, _) => q.push_str(&format!(" {} of them don't parse.", n)),
        }
        q
    }

    /// The answer to [`Overlay::ConfirmApply`]: yes writes hunks `hunks`
    /// of unit `id` to the working tree.
    pub(crate) fn apply_answer(&mut self, id: String, hunks: Vec<usize>, yes: bool) -> Vec<Effect> {
        if !yes {
            return Vec::new();
        }
        self.status = match hunks.len() {
            1 => "Putting the hunk in…".to_string(),
            n => format!("Putting {n} hunks in…"),
        };
        vec![Effect::ApplyHunks { unit_id: id, hunks }]
    }

    /// On a pull request nothing is written: hunks `hunks` of unit `id`
    /// become suggestions for the review, and the unit is flagged when it
    /// was pending (a step `u` takes back).
    pub(crate) fn suggest_hunks(&mut self, id: &str, hunks: &[usize]) -> Vec<Effect> {
        if let Some(p) = self.review.proposal_mut(id) {
            for &i in hunks {
                if let Some(h) = p.hunks.get_mut(i) {
                    h.state = HunkState::Suggested;
                }
            }
        }
        let pending = self
            .review
            .unit(id)
            .is_some_and(|u| u.decision == Decision::Pending);
        if pending {
            self.decide_ids(&[id.to_string()], Decision::Investigate);
        }
        // The server keeps them as suggestions too.
        self.ask_server(super::link::Ask::Suggest {
            unit: id.to_string(),
            hunks: hunks.to_vec(),
        });
        self.status = format!(
            "Suggested: it goes into the review on {}.",
            self.keys.label(Action::FinishOpen)
        );
        vec![Effect::Save]
    }

    /// Hunks `hunks` of unit `id` were written (or not): say so, mark them
    /// applied, and review again.
    pub(crate) fn fix_applied(
        &mut self,
        id: &str,
        hunks: &[usize],
        result: Result<Vec<PathBuf>, String>,
    ) -> Vec<Effect> {
        match result {
            Ok(files) => {
                if let Some(p) = self.review.proposal_mut(id) {
                    for &i in hunks {
                        if let Some(h) = p.hunks.get_mut(i) {
                            h.state = HunkState::Applied;
                        }
                    }
                }
                self.status = format!("Put into {}; reviewing again.", plural(files.len(), "file"));
                // The re-run's status says what the change did.
                self.fix_by = Some(super::app::ChangedBy::Proposal);
                vec![Effect::Save, Effect::Rerun]
            }
            Err(e) => {
                self.status = format!("Not put in: {e}");
                Vec::new()
            }
        }
    }
}
