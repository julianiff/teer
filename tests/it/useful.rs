//! Findings marked useful or not (`+`, `-`): the mark on the review, saved
//! and kept across a re-run, the log beside the reviews (`useful.jsonl`),
//! the numbers `teer useful` prints from it, the keys, and the word on the
//! finding's box.
//!
//! Every test's review has a repository folder of its own: the log is one
//! file for the whole test process.

use crate::common;
use crate::common::model::{review, unit};

use std::path::PathBuf;

use teer::git::{ChangedFile, FileStatus};
use teer::review::comments::comments;
use teer::review::model::{Change, Cost, LineRef, Marker, Prep, Range, Review, Risk, Side, Unit};
use teer::review::prepare::PrepareEvent;
use teer::review::store;
use teer::useful::{self, Entry};

const RETRIES: &str = "Retries the charge up to three times.";
const RECEIPT: &str = "No longer sends the receipt email.";

fn cite(line: u32) -> Vec<LineRef> {
    vec![LineRef {
        side: Side::New,
        line,
    }]
}

fn statement(text: &str, risk: Risk, line: u32) -> Change {
    Change {
        marker: Marker::Changed,
        statement: text.into(),
        evidence: cite(line),
        risk,
    }
}

/// Forty lines of `f.py`, changed at lines 3 and 33.
fn file() -> ChangedFile {
    let old: Vec<String> = (1..=40).map(|i| format!("line_{i} = {i}")).collect();
    let mut new = old.clone();
    new[2] = "charge(order, retries=3)".into();
    new[32] = "pass  # no receipt".into();
    ChangedFile {
        path: PathBuf::from("f.py"),
        old_path: None,
        status: FileStatus::Modified,
        old_content: Some(old.join("\n")),
        new_content: Some(new.join("\n")),
    }
}

/// A described unit over the whole of [`file`]: two statements (a high one
/// at line 3, a low one at line 33) and that it is expensive to undo.
fn found() -> Unit {
    let mut u = unit(0, "f.py");
    u.symbol = "charge_order".into();
    u.old_range = Some(Range::new(1, 40));
    u.new_range = Some(Range::new(1, 40));
    u.prep = Prep::Ready;
    u.summary = Some("Charges with retries.".into());
    u.changes = vec![
        statement(RETRIES, Risk::High, 3),
        statement(RECEIPT, Risk::Low, 33),
    ];
    u.checks.cost = Some(Cost {
        why: "A customer can be charged three times.".into(),
        evidence: cite(3),
    });
    u
}

/// A review of [`found`] in a repository named `repo`.
fn found_in(repo: &str) -> Review {
    common::isolate_env();
    let mut r = review(vec![found()]);
    r.repo_root = PathBuf::from(format!("/useful/{repo}"));
    r.files = vec![file()];
    r
}

/// The marks on the findings of `u0`, in their order.
fn marks(r: &Review) -> Vec<Option<bool>> {
    comments(r.unit("u0").unwrap())
        .into_iter()
        .map(|c| c.useful)
        .collect()
}

/// The log's lines about the review in repository `repo`.
fn logged(repo: &str) -> Vec<Entry> {
    let repo = format!("/useful/{repo}");
    useful::read()
        .into_iter()
        .filter(|e| e.repo == repo)
        .collect()
}

// ---- The model ------------------------------------------------------------------

#[test]
fn a_finding_is_marked_marked_otherwise_and_cleared() {
    let mut r = found_in("mark");
    assert_eq!(marks(&r), [None, None, None]);
    assert!(r.mark_useful("u0", 1, Some(true)));
    assert_eq!(marks(&r), [None, Some(true), None]);
    // The same mark again changes nothing.
    assert!(!r.mark_useful("u0", 1, Some(true)));
    assert!(r.mark_useful("u0", 1, Some(false)));
    assert!(r.mark_useful("u0", 2, Some(true)));
    assert_eq!(marks(&r), [None, Some(false), Some(true)]);
    assert!(r.mark_useful("u0", 1, None));
    assert_eq!(marks(&r), [None, None, Some(true)]);
    // No such finding, no such unit, nothing to clear.
    assert!(!r.mark_useful("u0", 3, Some(true)));
    assert!(!r.mark_useful("nope", 0, Some(true)));
    assert!(!r.mark_useful("u0", 0, None));
    assert_eq!(marks(&r), [None, None, Some(true)]);
}

#[test]
fn marks_are_saved_with_the_review_and_an_old_review_loads_without_any() {
    let mut r = found_in("saved");
    r.mark_useful("u0", 0, Some(false));
    r.mark_useful("u0", 2, Some(true));
    store::save(&r).unwrap();
    let back = store::load(&r.repo_root, None, &r.base, &r.head, &r.head_commit).expect("saved");
    assert_eq!(marks(&back), [Some(false), None, Some(true)]);
    assert_eq!(back.history, r.history);
    // A review saved before there were marks: no `useful`, no `marks`.
    let mut old = serde_json::to_value(found_in("old")).unwrap();
    old["units"][0]["dive"] = serde_json::json!({"results": {}, "note": "n"});
    old["history"] = serde_json::json!({"undo": [{"changes": [
        {"id": "u0", "before": "Pending", "after": "Accepted"}
    ]}]});
    let old: Review = serde_json::from_value(old).unwrap();
    assert_eq!(marks(&old), [None, None, None]);
    assert!(old.history.undo[0].marks.is_empty());
}

#[test]
fn a_rerun_keeps_the_marks_while_the_code_is_the_same() {
    let mut old = found_in("rerun");
    old.mark_useful("u0", 0, Some(true));
    old.mark_useful("u0", 1, Some(false));
    // The same code, not described yet: what was said comes along, with
    // its marks.
    let mut new = found_in("rerun");
    new.units[0].changes.clear();
    new.units[0].checks = Default::default();
    new.units[0].prep = Prep::NotRequested;
    store::merge_previous(&mut new, &old);
    assert_eq!(marks(&new), [Some(true), Some(false), None]);
    assert_eq!(new.history.undo.len(), 2, "undo goes on");
    // Other code: the unit starts over, the marks are gone.
    let mut changed = found_in("rerun");
    changed.units[0].fingerprint = "other".into();
    store::merge_previous(&mut changed, &old);
    assert_eq!(marks(&changed), [None, None, None]);
    assert!(changed.units[0].dive.useful.is_empty());
    assert!(changed.history.is_empty());
}

#[test]
fn a_finding_said_in_other_words_loses_its_mark() {
    let mut r = found_in("reworded");
    r.mark_useful("u0", 0, Some(true));
    r.mark_useful("u0", 1, Some(false));
    let u = r.unit("u0").unwrap().clone();
    // Described again: the first statement as before, the second in other
    // words, nothing expensive to undo.
    r.apply(PrepareEvent::Ready {
        id: u.id.clone(),
        fingerprint: u.fingerprint.clone(),
        changes: vec![
            statement(RETRIES, Risk::High, 3),
            statement("Sends no receipt.", Risk::Low, 33),
        ],
        summary: u.summary.clone(),
        explain: None,
        cost: None,
        unmentioned: None,
        dropped: Vec::new(),
    });
    assert_eq!(marks(&r), [Some(true), None]);
    assert_eq!(r.unit("u0").unwrap().dive.useful.len(), 1);
}

// ---- The log --------------------------------------------------------------------

#[test]
fn each_mark_is_a_line_of_the_log_without_the_findings_words() {
    let mut r = found_in("log");
    r.mark_useful("u0", 0, Some(true));
    r.mark_useful("u0", 2, Some(false));
    r.mark_useful("u0", 0, None);
    // Nothing changed, nothing logged.
    r.mark_useful("u0", 0, None);
    let log = logged("log");
    assert_eq!(log.len(), 3);
    let found = comments(r.unit("u0").unwrap());
    let first = &log[0];
    assert_eq!(first.unit, "u0");
    assert_eq!(first.unit_kind, "function");
    assert_eq!(first.level, "attention");
    assert_eq!(first.security_facts, 0);
    assert_eq!(first.origin, "model");
    assert_eq!(first.source, "statement");
    assert_eq!(first.marker.as_deref(), Some("changed"));
    assert_eq!(first.risk.as_deref(), Some("high"));
    assert_eq!(first.useful, Some(true));
    assert_eq!(first.finding, found[0].key);
    assert!((chrono::Utc::now() - first.at).num_seconds() < 60);
    let cost = &log[1];
    assert_eq!(cost.source, "expensive to undo");
    assert_eq!(cost.marker, None);
    assert_eq!(cost.useful, Some(false));
    assert_eq!(cost.finding, found[2].key);
    assert_eq!((log[2].useful, &log[2].finding), (None, &found[0].key));
    // The file is in the data dir of the tests, a JSON object per line,
    // and says nothing of what the findings say.
    let path = useful::path();
    assert!(path.starts_with(common::isolate_env().path()), "{path:?}");
    let text = std::fs::read_to_string(path).unwrap();
    for line in text.lines() {
        assert!(
            serde_json::from_str::<serde_json::Value>(line)
                .unwrap()
                .is_object()
        );
    }
    for words in [RETRIES, "charged three times"] {
        assert!(!text.contains(words), "{words}");
    }
    // The numbers of this review: the statement was cleared.
    let stats = useful::stats(&log);
    assert_eq!(stats.groups.len(), 1);
    assert_eq!(stats.groups[0].source, "expensive to undo");
    assert_eq!((stats.total.marked, stats.total.not_useful), (1, 1));
}

// ---- The box --------------------------------------------------------------------
