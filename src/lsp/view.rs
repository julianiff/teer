//! A review in the editor's words: diagnostics, hover text, code lens
//! titles and edits, made from the wire types of [`crate::proto`]. Nothing
//! here talks to the server or the editor.
//!
//! Lines: a unit and a finding carry 1-based lines of the new side; the
//! editor counts from 0, with columns in UTF-16 units. A range here covers
//! whole lines, but for the edit of a proposed hunk.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use lsp_types::{Diagnostic, DiagnosticSeverity, NumberOrString, Position, Range, TextEdit};
use serde_json::json;

use crate::proto::{
    Decision, Finding, Fix, Hunk, HunkState, Level, Lines, ReviewState, Risk, Side, UnitState,
};

/// What a diagnostic's `source` says.
pub const SOURCE: &str = "teer";

/// The longest message of a diagnostic: the rest is on hover.
const MESSAGE_CHARS: usize = 140;

pub fn level_words(level: Level) -> &'static str {
    match level {
        Level::Close => "close look",
        Level::Look => "worth a look",
        Level::Routine => "routine",
        Level::Same => "no behavior change",
    }
}

/// The decision after `sep`, for a line that names the state. A unit that
/// waits says nothing: it is what each unit is until the user decides, and
/// the word on each unit is noise.
fn decided(sep: &str, decision: Decision) -> String {
    match decision {
        Decision::Pending => String::new(),
        d => format!("{sep}{}", decision_word(d)),
    }
}

pub fn decision_word(decision: Decision) -> &'static str {
    match decision {
        Decision::Pending => "pending",
        Decision::Accepted => "accepted",
        Decision::Flagged => "flagged",
    }
}

fn risk_word(risk: Risk) -> &'static str {
    match risk {
        Risk::High => "high",
        Risk::Medium => "medium",
        Risk::Low => "low",
    }
}

fn fix_words(fix: Fix) -> &'static str {
    match fix {
        Fix::Sent => "with the agent",
        Fix::Fixed => "check the fix",
        Fix::NotFixed => "not fixed",
    }
}

/// Never an error: a finding points at code, it is no compiler's word.
fn severity(risk: Risk) -> DiagnosticSeverity {
    match risk {
        Risk::High => DiagnosticSeverity::WARNING,
        Risk::Medium => DiagnosticSeverity::INFORMATION,
        Risk::Low => DiagnosticSeverity::HINT,
    }
}

/// The whole lines `lines`, as the editor counts them.
pub fn span(lines: Lines) -> Range {
    Range {
        start: Position::new(lines.start.saturating_sub(1), 0),
        end: Position::new(lines.end.max(lines.start), 0),
    }
}

/// The start of a unit's first line: where its code lens sits.
pub fn head(lines: Lines) -> Range {
    let at = Position::new(lines.start.saturating_sub(1), 0);
    Range { start: at, end: at }
}

/// The unit that has line `line` (from 0) of `file`: the innermost one,
/// since a class holds its methods' lines too.
pub fn unit_at<'a>(review: &'a ReviewState, file: &Path, line: u32) -> Option<&'a UnitState> {
    let line = line + 1;
    (review.units.iter())
        .filter(|u| u.file == file)
        .filter_map(|u| Some((u, u.new_range?)))
        .filter(|(_, r)| r.start <= line && line <= r.end)
        .min_by_key(|(_, r)| r.end - r.start)
        .map(|(u, _)| u)
}

/// The unit the editor's `range` is on: the one at its start, else the
/// first one it reaches into.
pub fn unit_in<'a>(review: &'a ReviewState, file: &Path, range: Range) -> Option<&'a UnitState> {
    unit_at(review, file, range.start.line).or_else(|| {
        (review.units.iter()).filter(|u| u.file == file).find(|u| {
            u.new_range
                .is_some_and(|r| r.start <= range.end.line + 1 && range.start.line < r.end)
        })
    })
}

/// The first line of `text`, cut to `max` characters.
pub fn brief(text: &str, max: usize) -> String {
    let line = text.lines().next().unwrap_or("").trim();
    if line.chars().count() <= max {
        return line.to_string();
    }
    let cut: String = line.chars().take(max - 1).collect();
    format!("{}…", cut.trim_end())
}

/// The first line of `text`, cut to what fits beside the code.
fn one_line(text: &str) -> String {
    brief(text, MESSAGE_CHARS)
}

/// A finding in one line: what it is when it is no statement, then its words.
fn finding_line(f: &Finding) -> String {
    match f.source.as_str() {
        "" | "statement" => one_line(&f.statement),
        source => one_line(&format!("{source}: {}", f.statement)),
    }
}

/// The first lines of the new side that `f` cites and that follow each
/// other. `None`: it cites removed code only, or no line.
fn cited(f: &Finding) -> Option<Lines> {
    let mut lines: Vec<u32> = (f.lines.iter())
        .filter(|l| l.side == Side::New)
        .map(|l| l.line)
        .collect();
    lines.sort_unstable();
    lines.dedup();
    let start = *lines.first()?;
    let mut end = start;
    for &l in &lines[1..] {
        if l != end + 1 {
            break;
        }
        end = l;
    }
    Some(Lines { start, end })
}

/// The first line (from 0) a finding of `u` cites on the new side.
pub fn first_finding_line(u: &UnitState) -> Option<u32> {
    let first = u.findings.iter().filter_map(cited).map(|l| l.start).min();
    first.map(|l| l.saturating_sub(1))
}

/// `pay: worth a look`; `pay: worth a look, flagged`.
fn unit_line(u: &UnitState) -> String {
    format!(
        "{}: {}{}",
        u.symbol,
        level_words(u.level),
        decided(", ", u.decision)
    )
}

/// The diagnostics of each file of the review. A finding is one on the
/// lines it cites; when it cites none of the new side, on the first line
/// the change touched in the unit (on the unit's first line when the
/// server names none). With `pending_units`, a unit with no finding has one hint on
/// its first line, so it is in the editor's list while it waits. An
/// accepted unit has none, and a removed unit has no line to be on.
pub fn diagnostics(
    review: &ReviewState,
    pending_units: bool,
) -> BTreeMap<PathBuf, Vec<Diagnostic>> {
    let mut out: BTreeMap<PathBuf, Vec<Diagnostic>> = BTreeMap::new();
    for u in &review.units {
        let Some(lines) = u.new_range else { continue };
        if u.decision == Decision::Accepted {
            continue;
        }
        let line = |start: u32| Lines { start, end: start };
        let first = line(lines.start);
        let touched = u.changed.first().map_or(first, |c| line(c.start));
        let diagnostic = |at: Lines, severity, message, finding: Option<usize>| Diagnostic {
            range: span(at),
            severity: Some(severity),
            code: Some(NumberOrString::String(level_words(u.level).into())),
            source: Some(SOURCE.into()),
            message,
            data: Some(json!({ "unit": u.id, "finding": finding })),
            ..Diagnostic::default()
        };
        let list = out.entry(u.file.clone()).or_default();
        for (i, f) in u.findings.iter().enumerate() {
            let at = cited(f).unwrap_or(touched);
            list.push(diagnostic(at, severity(f.risk), finding_line(f), Some(i)));
        }
        if u.findings.is_empty() && pending_units {
            list.push(diagnostic(
                first,
                DiagnosticSeverity::HINT,
                unit_line(u),
                None,
            ));
        }
    }
    out.retain(|_, list| !list.is_empty());
    for list in out.values_mut() {
        list.sort_by_key(|d| d.range.start.line);
    }
    out
}

/// `close look`, `close look · flagged`: what the code lens above a unit says.
pub fn lens_title(u: &UnitState) -> String {
    let mut title = format!("{}{}", level_words(u.level), decided(" · ", u.decision));
    if let Some(fix) = u.fix {
        title.push_str(" · ");
        title.push_str(fix_words(fix));
    }
    title
}

fn lines_words(lines: Lines) -> String {
    if lines.start == lines.end {
        format!("line {}", lines.start)
    } else {
        format!("lines {}-{}", lines.start, lines.end)
    }
}

/// Everything teer has on a unit, as Markdown: what the agent says it
/// does, the level and its reasons, each finding in full, the note, the
/// proposed change and the decision.
pub fn hover(u: &UnitState) -> String {
    let mut out = format!(
        "**{}** ({}, {})\n\n{}{}",
        u.symbol,
        u.kind,
        u.status,
        level_words(u.level),
        decided(" · ", u.decision)
    );
    if u.auto_accepted {
        out.push_str(" by teer");
    }
    if let Some(fix) = u.fix {
        out.push_str(&format!(" · {}", fix_words(fix)));
    }
    out.push('\n');
    if let Some(summary) = &u.summary {
        out.push_str(&format!("\n{}\n", summary.trim()));
    }
    if !u.reasons.is_empty() {
        out.push_str("\nWhy this level:\n");
        for r in &u.reasons {
            out.push_str(&format!("- {r}\n"));
        }
    }
    if !u.findings.is_empty() {
        out.push_str("\nFindings:\n");
    }
    for (i, f) in u.findings.iter().enumerate() {
        let mut head = vec![risk_word(f.risk).to_string()];
        if !f.marker.is_empty() {
            head.push(f.marker.clone());
        }
        if !matches!(f.source.as_str(), "" | "statement") {
            head.push(f.source.clone());
        }
        if let Some(lines) = cited(f) {
            head.push(lines_words(lines));
        }
        match f.useful {
            Some(true) => head.push("marked useful".into()),
            Some(false) => head.push("marked not useful".into()),
            None => {}
        }
        let text = f.statement.trim().replace('\n', "\n   ");
        out.push_str(&format!("{}. *{}*: {text}\n", i + 1, head.join(", ")));
    }
    if let Some(note) = &u.note {
        out.push_str(&format!("\nYour note: {}\n", note.text.trim()));
        if note.stale {
            out.push_str("(the code changed since this note)\n");
        }
    }
    if let Some(p) = &u.proposal {
        out.push_str(&format!("\nProposed change: {}\n", p.summary.trim()));
        for h in &p.hunks {
            let state = match h.state {
                HunkState::Proposed => "proposed",
                HunkState::Applied => "put in",
                HunkState::Suggested => "suggested",
            };
            let lines = lines_words(h.lines);
            let why = if h.why.is_empty() {
                String::new()
            } else {
                format!(": {}", h.why)
            };
            out.push_str(&format!("- {} {lines} ({state}){why}\n", h.file.display()));
        }
    }
    if let Some(answer) = &u.answer {
        out.push_str(&format!("\nThe agent's answer: {}\n", answer.trim()));
    }
    out
}

/// The pending unit to go to next: the first one after unit `after` in
/// the review's order (most critical first), then from the top. Units
/// with no line on the new side are left out.
pub fn next_pending<'a>(review: &'a ReviewState, after: Option<&str>) -> Option<&'a UnitState> {
    let waits = |u: &&UnitState| u.decision == Decision::Pending && u.new_range.is_some();
    let at = after.and_then(|id| review.units.iter().position(|u| u.id == id));
    let Some(at) = at else {
        return review.units.iter().find(waits);
    };
    let (before, rest) = review.units.split_at(at);
    rest.iter().skip(1).chain(before).find(waits)
}

/// One line about a unit for a list: the agent's summary, else its first
/// finding, else its name.
pub fn list_text(u: &UnitState) -> String {
    match (&u.summary, u.findings.first()) {
        (Some(summary), _) => one_line(summary),
        (None, Some(f)) => finding_line(f),
        (None, None) => format!("{} ({})", u.symbol, u.status),
    }
}

/// Where byte `at` of `text` is for the editor.
fn position(text: &str, at: usize) -> Position {
    let before = &text[..at];
    let line_start = before.rfind('\n').map_or(0, |i| i + 1);
    Position::new(
        before.matches('\n').count() as u32,
        before[line_start..].encode_utf16().count() as u32,
    )
}

/// The edit that puts `hunk` into `text`, the content of its file.
/// `None` when it is not open, or its old text is not there exactly once
/// (the file changed, or the hunk is in already).
pub fn hunk_edit(text: &str, hunk: &Hunk) -> Option<TextEdit> {
    if hunk.state != HunkState::Proposed || hunk.old.is_empty() {
        return None;
    }
    let mut found = text.match_indices(&hunk.old);
    let (at, _) = found.next()?;
    if found.next().is_some() {
        return None;
    }
    Some(TextEdit {
        range: Range {
            start: position(text, at),
            end: position(text, at + hunk.old.len()),
        },
        new_text: hunk.new.clone(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::proto::{LineRef, Note, Prep, ProposalState};

    fn unit(id: &str, level: Level, start: u32, end: u32) -> UnitState {
        UnitState {
            changed: Vec::new(),
            id: id.into(),
            file: "pay.py".into(),
            symbol: id.rsplit("::").next().unwrap().into(),
            kind: "function".into(),
            status: "changed".into(),
            old_range: None,
            new_range: Some(Lines { start, end }),
            level,
            reasons: Vec::new(),
            decision: Decision::Pending,
            auto_accepted: false,
            summary: None,
            explain: None,
            findings: Vec::new(),
            note: None,
            proposal: None,
            prep: Prep::NotRequested,
            fix: None,
            answer: None,
        }
    }

    fn finding(text: &str, risk: Risk, lines: &[(Side, u32)]) -> Finding {
        Finding {
            source: "statement".into(),
            statement: text.into(),
            marker: "changed".into(),
            risk,
            lines: (lines.iter())
                .map(|&(side, line)| LineRef { side, line })
                .collect(),
            useful: None,
        }
    }

    fn review(units: Vec<UnitState>) -> ReviewState {
        ReviewState {
            revision: 0,
            item: "i".into(),
            root: "/r".into(),
            base: "b".into(),
            head: "WORKTREE".into(),
            title: "t".into(),
            units,
            can_undo: false,
        }
    }

    #[test]
    fn a_finding_is_a_diagnostic_on_the_lines_it_cites() {
        let mut u = unit("pay.py::pay", Level::Close, 3, 9);
        u.findings = vec![
            finding(
                "Doubles the amount\nfor every caller",
                Risk::High,
                &[
                    (Side::Old, 2),
                    (Side::New, 5),
                    (Side::New, 4),
                    (Side::New, 8),
                ],
            ),
            finding("Drops the old check", Risk::Low, &[(Side::Old, 2)]),
        ];
        let all = diagnostics(&review(vec![u]), true);
        let list = &all[Path::new("pay.py")];
        assert_eq!(list.len(), 2, "no hint beside the findings");
        // The unit's first line: the finding cites removed code only.
        assert_eq!(list[0].range, span(Lines { start: 3, end: 3 }));
        assert_eq!(list[0].severity, Some(DiagnosticSeverity::HINT));
        assert_eq!(list[0].message, "Drops the old check");
        // Lines 4 and 5 follow each other; line 8 does not.
        let high = &list[1];
        assert_eq!(high.range.start, Position::new(3, 0));
        assert_eq!(high.range.end, Position::new(5, 0));
        assert_eq!(high.severity, Some(DiagnosticSeverity::WARNING));
        assert_eq!(high.message, "Doubles the amount");
        assert_eq!(high.source.as_deref(), Some("teer"));
        assert_eq!(high.code, Some(NumberOrString::String("close look".into())));
        assert_eq!(
            high.data,
            Some(json!({"unit": "pay.py::pay", "finding": 0}))
        );
    }

    #[test]
    fn a_finding_on_removed_code_is_on_the_first_line_the_change_touched() {
        let mut u = unit("pay.py::pay", Level::Close, 3, 9);
        u.changed = vec![Lines { start: 6, end: 7 }, Lines { start: 9, end: 9 }];
        u.findings = vec![
            finding("Drops the old check", Risk::Low, &[(Side::Old, 2)]),
            finding("Says nothing of the fee", Risk::Low, &[]),
            finding("Doubles the amount", Risk::High, &[(Side::New, 4)]),
        ];
        let all = diagnostics(&review(vec![u]), true);
        let at: Vec<(u32, u32)> = (all[Path::new("pay.py")].iter())
            .map(|d| (d.range.start.line, d.range.end.line))
            .collect();
        assert_eq!(at, [(3, 4), (5, 6), (5, 6)]);
    }

    #[test]
    fn a_unit_with_no_finding_has_one_hint_until_it_is_accepted() {
        let mut gone = unit("pay.py::gone", Level::Look, 1, 1);
        gone.new_range = None;
        let mut done = unit("pay.py::done", Level::Look, 20, 22);
        done.decision = Decision::Accepted;
        let mut flagged = unit("pay.py::tax", Level::Look, 11, 12);
        flagged.decision = Decision::Flagged;
        let r = review(vec![
            unit("pay.py::pay", Level::Close, 3, 9),
            flagged,
            gone,
            done,
        ]);
        let all = diagnostics(&r, true);
        let list = &all[Path::new("pay.py")];
        let said: Vec<(u32, &str)> = (list.iter())
            .map(|d| (d.range.start.line, d.message.as_str()))
            .collect();
        assert_eq!(
            said,
            [(2, "pay: close look"), (10, "tax: worth a look, flagged")]
        );
        assert!(
            list.iter()
                .all(|d| d.severity == Some(DiagnosticSeverity::HINT))
        );
        assert!(diagnostics(&r, false).is_empty(), "pendingUnits is off");
    }

    #[test]
    fn a_long_statement_is_cut_for_the_line() {
        let mut u = unit("pay.py::pay", Level::Look, 1, 2);
        let mut cost = finding(&"word ".repeat(60), Risk::High, &[(Side::New, 1)]);
        cost.source = "expensive to undo".into();
        u.findings = vec![cost];
        let all = diagnostics(&review(vec![u]), true);
        let message = &all[Path::new("pay.py")][0].message;
        assert!(message.starts_with("expensive to undo: word word"));
        assert!(message.ends_with("word…"), "{message}");
        assert!(message.chars().count() <= MESSAGE_CHARS);
    }

    #[test]
    fn the_innermost_unit_has_the_line() {
        let r = review(vec![
            unit("pay.py::Pay", Level::Look, 1, 30),
            unit("pay.py::Pay::run", Level::Close, 10, 14),
        ]);
        let file = Path::new("pay.py");
        assert_eq!(unit_at(&r, file, 9).unwrap().id, "pay.py::Pay::run");
        assert_eq!(unit_at(&r, file, 14).unwrap().id, "pay.py::Pay");
        assert!(unit_at(&r, file, 30).is_none());
        assert!(unit_at(&r, Path::new("tax.py"), 9).is_none());
        // A selection that begins above the unit and reaches into it.
        let r = review(vec![unit("pay.py::run", Level::Close, 10, 14)]);
        let reach = |from, to| Range::new(Position::new(from, 0), Position::new(to, 0));
        assert!(unit_in(&r, file, reach(2, 9)).is_some());
        assert!(unit_in(&r, file, reach(2, 8)).is_none());
        assert!(unit_in(&r, file, reach(14, 20)).is_none());
    }

    #[test]
    fn hover_says_all_of_it() {
        let mut u = unit("pay.py::pay", Level::Close, 3, 9);
        u.summary = Some("Doubles what is paid.".into());
        u.reasons = vec!["It is expensive to undo.".into()];
        let mut f = finding("Doubles the amount", Risk::High, &[(Side::New, 4)]);
        f.useful = Some(false);
        u.findings = vec![f];
        u.decision = Decision::Flagged;
        u.fix = Some(Fix::Fixed);
        u.note = Some(Note {
            text: "why times two?".into(),
            stale: true,
        });
        u.proposal = Some(ProposalState {
            summary: "Pay the amount once.".into(),
            hunks: vec![Hunk {
                file: "pay.py".into(),
                lines: Lines { start: 4, end: 4 },
                old: "amount * 2".into(),
                new: "amount".into(),
                why: "no doubling".into(),
                state: HunkState::Proposed,
            }],
        });
        u.answer = Some("Fixed it.".into());
        assert_eq!(
            hover(&u),
            "**pay** (function, changed)\n\n\
             close look · flagged · check the fix\n\n\
             Doubles what is paid.\n\n\
             Why this level:\n- It is expensive to undo.\n\n\
             Findings:\n1. *high, changed, line 4, marked not useful*: Doubles the amount\n\n\
             Your note: why times two?\n(the code changed since this note)\n\n\
             Proposed change: Pay the amount once.\n- pay.py line 4 (proposed): no doubling\n\n\
             The agent's answer: Fixed it.\n"
        );
        assert_eq!(lens_title(&u), "close look · flagged · check the fix");
        let plain = unit("pay.py::pay", Level::Routine, 3, 9);
        assert_eq!(hover(&plain), "**pay** (function, changed)\n\nroutine\n");
        assert_eq!(lens_title(&plain), "routine");
    }

    #[test]
    fn next_is_the_pending_unit_after_this_one() {
        let mut b = unit("b", Level::Look, 5, 6);
        b.decision = Decision::Accepted;
        let mut d = unit("d", Level::Routine, 9, 9);
        d.new_range = None;
        let r = review(vec![
            unit("a", Level::Close, 1, 2),
            b,
            unit("c", Level::Look, 7, 8),
            d,
        ]);
        let next = |after| next_pending(&r, after).map(|u| u.id.as_str());
        assert_eq!(next(None), Some("a"));
        assert_eq!(next(Some("a")), Some("c"));
        assert_eq!(next(Some("b")), Some("c"));
        assert_eq!(next(Some("c")), Some("a"), "from the top again");
        assert_eq!(next(Some("no such unit")), Some("a"));
        let alone = review(vec![unit("a", Level::Close, 1, 2)]);
        assert!(next_pending(&alone, Some("a")).is_none());
    }

    #[test]
    fn a_hunk_is_an_edit_when_its_old_text_is_there_once() {
        let hunk = |old: &str| Hunk {
            file: "pay.py".into(),
            lines: Lines { start: 2, end: 2 },
            old: old.into(),
            new: "amount".into(),
            why: String::new(),
            state: HunkState::Proposed,
        };
        // Columns count UTF-16 units: `ä` is one, `𝛑` is two.
        let text = "def pay(amount):\n    ä = '𝛑'; return amount * 2\n";
        let edit = hunk_edit(text, &hunk("amount * 2")).unwrap();
        assert_eq!(edit.range.start, Position::new(1, 21));
        assert_eq!(edit.range.end, Position::new(1, 31));
        assert_eq!(edit.new_text, "amount");
        let two_lines = hunk_edit(text, &hunk("(amount):\n    ä")).unwrap();
        assert_eq!(two_lines.range.start, Position::new(0, 7));
        assert_eq!(two_lines.range.end, Position::new(1, 5));
        assert!(hunk_edit(text, &hunk("amount")).is_none(), "there twice");
        assert!(hunk_edit(text, &hunk("amount * 3")).is_none(), "not there");
        let mut put_in = hunk("amount * 2");
        put_in.state = HunkState::Applied;
        assert!(hunk_edit(text, &put_in).is_none());
    }
}
