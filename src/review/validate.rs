//! Evidence validation: the most important correctness rule in teer.
//! A change statement is only shown if every line it cites lies inside the
//! unit's old or new range. Anything else is dropped and logged. A Visualize
//! picture follows the same rule, with the unit's callers and callees added
//! to the code it may cite.

use std::path::{Component, Path, PathBuf};

use serde::Deserialize;
use serde_json::Value;

use super::model::{
    Answer, Change, Cite, Cost, LineRef, Marker, Related, Risk, Shown, Side, Unit, Unmentioned,
};
use crate::git::ChangedFile;

const MAX_CHANGES: usize = 3;

#[derive(Debug, Clone, PartialEq)]
pub struct Dropped {
    pub unit_id: String,
    pub statement: String,
    pub reason: String,
}

/// Log what validation dropped, as `dropped <from> <unit>: "…" (why)`, e.g.
/// with `from` = "from the picture of".
pub fn log_dropped(from: &str, dropped: &[Dropped]) {
    for d in dropped {
        crate::log::write(&format!(
            "dropped {from} {}: \"{}\" ({})",
            d.unit_id, d.statement, d.reason
        ));
    }
}

#[derive(Debug, Deserialize)]
struct RawLine {
    side: String,
    line: i64,
}

#[derive(Debug, Deserialize)]
struct RawChange {
    #[serde(default)]
    marker: String,
    #[serde(default)]
    statement: String,
    #[serde(default)]
    risk: String,
    #[serde(default)]
    evidence: Vec<RawLine>,
}

/// Every cited line must lie inside the unit's range on its side.
fn check_evidence(unit: &Unit, lines: &[RawLine]) -> Result<Vec<LineRef>, String> {
    if lines.is_empty() {
        return Err("no evidence".into());
    }
    let mut evidence = Vec::new();
    for e in lines {
        let side = match e.side.trim().to_ascii_lowercase().as_str() {
            "old" => Side::Old,
            "new" => Side::New,
            other => return Err(format!("unknown evidence side '{other}'")),
        };
        let range = if side == Side::Old {
            unit.old_range
        } else {
            unit.new_range
        };
        if !(e.line > 0 && range.is_some_and(|r| r.contains(e.line as u32))) {
            return Err(format!(
                "evidence {} line {} outside unit range {}",
                e.side,
                e.line,
                range
                    .map(|r| format!("{}-{}", r.start, r.end))
                    .unwrap_or_else(|| "none".into())
            ));
        }
        evidence.push(LineRef {
            side,
            line: e.line as u32,
        });
    }
    evidence.sort_by_key(|e| (e.side == Side::New, e.line));
    evidence.dedup();
    Ok(evidence)
}

/// The unit summary: one sentence, trimmed. It makes no claim about
/// specific lines, so it needs no evidence; it is only shown for routine units.
pub fn validate_summary(raw: &Value) -> Option<String> {
    let s = raw
        .as_str()?
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    (!s.is_empty()).then(|| crate::util::truncate(&s, 100))
}

/// The unit in a glance: what it does differently now and, when there is
/// one, what to check. Trimmed to one line.
pub fn validate_explain(raw: &Value) -> Option<String> {
    let s = raw
        .as_str()?
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    (!s.is_empty()).then(|| crate::util::truncate(&s, 130))
}

fn parse_marker(s: &str) -> Option<Marker> {
    match s.trim().to_ascii_lowercase().as_str() {
        "added" | "+" => Some(Marker::Added),
        "changed" | "~" => Some(Marker::Changed),
        "removed" | "-" | "−" => Some(Marker::Removed),
        _ => None,
    }
}

fn parse_risk(s: &str) -> Risk {
    match s.trim().to_ascii_lowercase().as_str() {
        "high" => Risk::High,
        "medium" => Risk::Medium,
        _ => Risk::Low,
    }
}

/// Validate the raw `changes` array an agent returned for `unit`.
pub fn validate_changes(unit: &Unit, raw: &Value) -> (Vec<Change>, Vec<Dropped>) {
    let mut kept = Vec::new();
    let mut dropped = Vec::new();
    let items = raw.as_array().cloned().unwrap_or_default();
    for item in items {
        let statement_hint = item
            .get("statement")
            .and_then(|s| s.as_str())
            .unwrap_or("")
            .to_string();
        let drop = |reason: String, dropped: &mut Vec<Dropped>| {
            dropped.push(Dropped {
                unit_id: unit.id.clone(),
                statement: statement_hint.clone(),
                reason,
            });
        };
        let rc: RawChange = match serde_json::from_value(item.clone()) {
            Ok(rc) => rc,
            Err(e) => {
                drop(format!("malformed change: {e}"), &mut dropped);
                continue;
            }
        };
        let statement = rc
            .statement
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        if statement.is_empty() {
            drop("empty statement".into(), &mut dropped);
            continue;
        }
        let Some(marker) = parse_marker(&rc.marker) else {
            drop(format!("unknown marker '{}'", rc.marker), &mut dropped);
            continue;
        };
        let evidence = match check_evidence(unit, &rc.evidence) {
            Ok(ev) => ev,
            Err(reason) => {
                drop(reason, &mut dropped);
                continue;
            }
        };
        if kept.len() >= MAX_CHANGES {
            drop("more than 3 changes".into(), &mut dropped);
            continue;
        }
        kept.push(Change {
            marker,
            statement,
            evidence,
            risk: parse_risk(&rc.risk),
        });
    }
    (kept, dropped)
}

#[derive(Debug, Deserialize)]
struct RawUndo {
    #[serde(default)]
    expensive: bool,
    #[serde(default)]
    why: String,
    #[serde(default)]
    evidence: Vec<RawLine>,
}

/// The agent's `undo` answer for `unit`: a [`Cost`] when it says undoing is
/// expensive and cites lines of the unit that show it. Without valid lines
/// the claim is dropped like any other.
pub fn validate_cost(unit: &Unit, raw: &Value) -> (Option<Cost>, Option<Dropped>) {
    let Ok(u) = serde_json::from_value::<RawUndo>(raw.clone()) else {
        return (None, None);
    };
    if !u.expensive {
        return (None, None);
    }
    let why = one_line(&u.why, 100);
    let drop = |reason: String| Dropped {
        unit_id: unit.id.clone(),
        statement: format!("expensive to undo: {why}"),
        reason,
    };
    if why.is_empty() {
        return (None, Some(drop("no reason given".into())));
    }
    match check_evidence(unit, &u.evidence) {
        Ok(evidence) => (Some(Cost { why, evidence }), None),
        Err(reason) => (None, Some(drop(reason))),
    }
}

/// The questions an answer offers to ask next: one line each, the blank
/// and the repeated left out, at most `max`.
pub(crate) fn questions(raw: &[String], max: usize) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for q in raw {
        let q = one_line(q, super::prompts::MAX_QUESTION);
        if !q.is_empty() && !out.contains(&q) && out.len() < max {
            out.push(q);
        }
    }
    out
}

#[derive(Debug, Deserialize)]
struct RawUnmentioned {
    #[serde(default)]
    text: String,
    #[serde(default)]
    evidence: Vec<RawLine>,
}

/// The agent's `unmentioned` answer for `unit`: a change the commit messages
/// and the PR description leave out, kept only with lines of the unit that
/// show it, like a statement. Absent or empty: nothing to say.
pub fn validate_unmentioned(unit: &Unit, raw: &Value) -> (Option<Unmentioned>, Option<Dropped>) {
    let Ok(u) = serde_json::from_value::<RawUnmentioned>(raw.clone()) else {
        return (None, None);
    };
    let text = one_line(&u.text, 100);
    if text.is_empty() {
        return (None, None);
    }
    match check_evidence(unit, &u.evidence) {
        Ok(evidence) => (Some(Unmentioned { text, evidence }), None),
        Err(reason) => (
            None,
            Some(Dropped {
                unit_id: unit.id.clone(),
                statement: format!("not in the commit messages: {text}"),
                reason,
            }),
        ),
    }
}

/// Agent text on one line: cleaned, whitespace collapsed, capped at `max` columns.
pub(crate) fn one_line(s: &str, max: usize) -> String {
    let s = crate::util::sanitize_agent_text(s);
    crate::util::truncate(&s.split_whitespace().collect::<Vec<_>>().join(" "), max)
}

/// Validate an Ask answer. Each region it shows must be lines that exist in a
/// plain file of the repository under `root`; teer reads them itself, from
/// the reviewed version when the file is one of `files` (the change), and
/// marks the lines the change adds or edits. A region longer than
/// [`MAX_SHOWN_LINES`](super::prompts::MAX_SHOWN_LINES) is cut. Related
/// units must be `units` of the change; units holding shown code of the
/// change are added. Fails when the answer has neither text nor code.
pub fn validate_answer(
    raw: &Value,
    root: &Path,
    files: &[ChangedFile],
    units: &[Unit],
) -> (Result<Answer, String>, Vec<Dropped>) {
    use super::prompts::{MAX_RELATED, MAX_SHOWN, MAX_SHOWN_LINES};
    let mut dropped = Vec::new();
    let mut drop = |what: String, reason: &str| {
        dropped.push(Dropped {
            unit_id: "the question".into(),
            statement: what,
            reason: reason.into(),
        });
    };
    let text = crate::util::sanitize_agent_text(raw["text"].as_str().unwrap_or(""))
        .trim()
        .to_string();
    let mut shown: Vec<Shown> = Vec::new();
    for item in raw["show"].as_array().into_iter().flatten().take(MAX_SHOWN) {
        let name = one_line(item["file"].as_str().unwrap_or(""), 200);
        let (start, end) = (item["start"].as_i64(), item["end"].as_i64());
        let what = format!("{name}:{}-{}", start.unwrap_or(0), end.unwrap_or(0));
        let Some(file) = repo_path(&name, root) else {
            drop(what, "outside the repository");
            continue;
        };
        let (Some(start), Some(end)) = (start, end) else {
            drop(what, "no lines");
            continue;
        };
        if start < 1 || end < start || start > u32::MAX as i64 {
            drop(what, "bad lines");
            continue;
        }
        let changed_file = files.iter().find(|f| f.path == file);
        let text = match changed_file {
            Some(f) => f.new_content.clone().or_else(|| f.old_content.clone()),
            None => crate::git::read_text_file(root, &file, 4 * 1024 * 1024),
        };
        let Some(text) = text else {
            drop(what, "can't be read");
            continue;
        };
        let lines: Vec<&str> = text.lines().collect();
        let start = start as u32;
        if start as usize > lines.len() {
            drop(what, "no such lines");
            continue;
        }
        let end = (end.min(u32::MAX as i64) as u32)
            .min(lines.len() as u32)
            .min(start + MAX_SHOWN_LINES - 1);
        let cite = Cite { file, start, end };
        if shown.iter().any(|s| s.cite == cite) {
            continue;
        }
        let changed = changed_file
            .map(added_lines)
            .unwrap_or_default()
            .into_iter()
            .filter(|n| (start..=end).contains(n))
            .collect();
        shown.push(Shown {
            code: lines[start as usize - 1..end as usize]
                .iter()
                .map(|l| l.to_string())
                .collect(),
            why: one_line(item["why"].as_str().unwrap_or(""), 100),
            in_change: changed_file.is_some(),
            changed,
            cite,
        });
    }
    let mut related: Vec<Related> = Vec::new();
    for item in raw["related"]
        .as_array()
        .into_iter()
        .flatten()
        .take(MAX_RELATED)
    {
        let id = item["id"].as_str().unwrap_or("").trim();
        if !units.iter().any(|u| u.id == id) {
            drop(one_line(id, 200), "not a unit of this change");
            continue;
        }
        if !related.iter().any(|r| r.id == id) {
            related.push(Related {
                id: id.to_string(),
                why: one_line(item["why"].as_str().unwrap_or(""), 100),
            });
        }
    }
    // Code of the change on show: its units are related whatever the agent
    // said. Not `(top level)`, whose range is the whole file.
    for s in shown.iter().filter(|s| s.in_change) {
        for u in units
            .iter()
            .filter(|u| u.file == s.cite.file && u.kind != super::model::UnitKind::Module)
        {
            let overlaps = u
                .new_range
                .is_some_and(|r| r.start <= s.cite.end && s.cite.start <= r.end);
            if overlaps && related.len() < MAX_RELATED && !related.iter().any(|r| r.id == u.id) {
                related.push(Related {
                    id: u.id.clone(),
                    why: "its code is shown below".into(),
                });
            }
        }
    }
    if text.is_empty() && shown.is_empty() {
        return (Err("the agent returned no answer".into()), dropped);
    }
    (
        Ok(Answer {
            text,
            shown,
            related,
            next: questions(
                &serde_json::from_value::<Vec<String>>(raw["next"].clone()).unwrap_or_default(),
                super::prompts::MAX_NEXT,
            ),
        }),
        dropped,
    )
}

/// Lines (1-based) of the new version of `f` that the change adds or edits;
/// every line of an added file.
fn added_lines(f: &ChangedFile) -> Vec<u32> {
    let Some(new) = f.new_content.as_deref() else {
        return Vec::new();
    };
    let new: Vec<&str> = new.lines().collect();
    let old: Vec<&str> = f.old_content.as_deref().unwrap_or("").lines().collect();
    crate::util::diff_lines(&old, &new)
        .into_iter()
        .filter(|(op, _, _)| *op == crate::util::DiffOp::Insert)
        .map(|(_, _, j)| j as u32 + 1)
        .collect()
}

/// A cited path relative to the repository: `./` and the absolute prefix
/// `root` are removed; `..` and other absolute paths are refused.
pub(crate) fn repo_path(raw: &str, root: &Path) -> Option<PathBuf> {
    let p = Path::new(raw.trim());
    let p = if p.is_absolute() {
        p.strip_prefix(root).ok()?
    } else {
        p
    };
    let mut out = PathBuf::new();
    for c in p.components() {
        match c {
            Component::Normal(part) => out.push(part),
            Component::CurDir => {}
            _ => return None,
        }
    }
    (!out.as_os_str().is_empty()).then_some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::review::model::{Decision, Prep, Range, UnitKind, UnitStatus};
    use serde_json::json;

    fn unit() -> Unit {
        Unit {
            id: "a.py::f".into(),
            file: "a.py".into(),
            symbol: "f".into(),
            kind: UnitKind::Function,
            status: UnitStatus::Changed,
            old_range: Some(Range::new(10, 20)),
            new_range: Some(Range::new(12, 25)),
            nested: Vec::new(),
            renamed_from: None,
            fingerprint: String::new(),
            changes: vec![],
            prep: Prep::Pending,
            callers: vec![],
            callees: vec![],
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
        }
    }

    #[test]
    fn an_expensive_undo_needs_a_reason_and_lines_of_the_unit() {
        let u = unit();
        let ok = json!({"expensive": true, "why": "Deletes  the\nworkflows.", "evidence": [{"side": "new", "line": 14}]});
        let (cost, dropped) = validate_cost(&u, &ok);
        assert_eq!(cost.unwrap().why, "Deletes the workflows.");
        assert!(dropped.is_none());
        let far = json!({"expensive": true, "why": "x", "evidence": [{"side": "new", "line": 99}]});
        let (cost, dropped) = validate_cost(&u, &far);
        assert!(cost.is_none() && dropped.is_some());
        let no_why =
            json!({"expensive": true, "why": " ", "evidence": [{"side": "new", "line": 14}]});
        assert!(validate_cost(&u, &no_why).0.is_none());
        let cheap = json!({"expensive": false, "why": "", "evidence": []});
        assert_eq!(validate_cost(&u, &cheap), (None, None));
        assert_eq!(validate_cost(&u, &Value::Null), (None, None));
    }

    #[test]
    fn keeps_valid_and_drops_out_of_range() {
        let raw = json!([
            {"marker": "added", "statement": "Rejects unknown currencies.", "risk": "medium", "evidence": [{"side": "new", "line": 14}]},
            {"marker": "changed", "statement": "Retries up to 3x.", "risk": "high", "evidence": [{"side": "new", "line": 30}]},
            {"marker": "removed", "statement": "No receipt.", "risk": "low", "evidence": [{"side": "old", "line": 11}, {"side": "new", "line": 9}]},
            {"marker": "removed", "statement": "Old side line.", "risk": "low", "evidence": [{"side": "old", "line": 20}]},
            {"marker": "added", "statement": "No proof.", "risk": "low", "evidence": []}
        ]);
        let (kept, dropped) = validate_changes(&unit(), &raw);
        assert_eq!(kept.len(), 2);
        assert_eq!(kept[0].statement, "Rejects unknown currencies.");
        assert_eq!(kept[1].marker, Marker::Removed);
        assert_eq!(dropped.len(), 3);
        assert!(dropped[0].reason.contains("outside"));
    }

    #[test]
    fn added_unit_cannot_cite_old_lines() {
        let mut u = unit();
        u.old_range = None;
        let raw = json!([{"marker": "added", "statement": "x", "risk": "low", "evidence": [{"side": "old", "line": 12}]}]);
        let (kept, dropped) = validate_changes(&u, &raw);
        assert!(kept.is_empty());
        assert_eq!(dropped.len(), 1);
    }

    #[test]
    fn caps_at_three() {
        let one = json!({"marker": "changed", "statement": "s", "risk": "low", "evidence": [{"side": "new", "line": 13}]});
        let raw = json!([one, one, one, one]);
        let (kept, dropped) = validate_changes(&unit(), &raw);
        assert_eq!(kept.len(), 3);
        assert_eq!(dropped.len(), 1);
    }
}
