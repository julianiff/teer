//! Proposed changes: fix_core (see FEATURES.md, proposed changes).
//!
//! The core with a scripted agent: what a proposal answers (the
//! reviewer's note over the advice), the prompt, what
//! teer keeps of the hunks (each found exactly once, inside the
//! repository, the file still parsing), writing
//! hunks to the working tree all or nothing, and the runtime carrying
//! both out.

use crate::common;

use std::path::{Path, PathBuf};
use std::sync::Arc;

use common::isolate_env;
use common::model::review;
use serde_json::{Value, json};
use teer::agent::mock::MockAdapter;
use teer::fix::propose::{self, Job, target};
use teer::fix::{HunkState, Proposal, Reason};
use teer::git::{ChangedFile, FileStatus};
use teer::review::dive::DiveEvent;
use teer::review::model::{
    Decision, DiveKind, DiveResult, Prep, Range, Review, SessionRef, Unit, UnitKind, UnitStatus,
};

const REPO: &str = "<?php
class AssetRepository {
    public function byId($id) {
        $sql = \"SELECT * FROM assets WHERE id = \" . $id;
        return $this->db->query($sql);
    }
}
";

const ROUTES: &str = "<?php
class AssetController {
    public function show($request) {
        $id = $request->get('id');
        return $this->repo->byId($id);
    }
}
";

const APP_TS: &str = "export function total(items: number[]): number {
  return items.reduce((a, b) => a + b, 0);
}
";

const BY_ID: &str = "src/repo.php::AssetRepository::byId";

/// The query, bound: lines 4-5 of the repository.
const QUERY_OLD: &str = "        $sql = \"SELECT * FROM assets WHERE id = \" . $id;\n        return $this->db->query($sql);";
const QUERY_NEW: &str = "        $sql = \"SELECT * FROM assets WHERE id = ?\";\n        return $this->db->query($sql, [$id]);";

fn unit() -> Unit {
    Unit {
        id: BY_ID.into(),
        file: PathBuf::from("src/repo.php"),
        symbol: "AssetRepository::byId".into(),
        kind: UnitKind::Method,
        status: UnitStatus::Changed,
        old_range: Some(Range::new(3, 6)),
        new_range: Some(Range::new(3, 6)),
        nested: Vec::new(),
        renamed_from: None,
        fingerprint: "fp-byId".into(),
        changes: Vec::new(),
        prep: Prep::Skipped,
        callers: Vec::new(),
        callees: Vec::new(),
        decision: Decision::Pending,
        summary: Some("Loads an asset by id".into()),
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

/// What the reviewer wants changed: the reason to fix.
const NOTE: &str = "The asset id reaches the query unescaped: bind it.";

/// The unit with the reviewer's note: the reason to fix.
fn unit_to_fix() -> Unit {
    let mut u = unit();
    u.dive.note = NOTE.into();
    u
}

/// A checkout under `root` with the repository's file as reviewed, the
/// controller and a TypeScript file; a review of `u` in it.
fn fixture(root: &Path, u: Unit) -> Review {
    for (path, text) in [
        ("src/repo.php", REPO),
        ("src/routes.php", ROUTES),
        ("web/app.ts", APP_TS),
    ] {
        let p = root.join(path);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    }
    let mut r = review(vec![u]);
    r.repo_root = root.to_path_buf();
    r.files = vec![ChangedFile {
        path: "src/repo.php".into(),
        old_path: None,
        status: FileStatus::Modified,
        old_content: Some(REPO.replace(" . $id", " . intval($id)")),
        new_content: Some(REPO.into()),
    }];
    r
}

fn job(r: &Review) -> Job {
    let u = r.unit(BY_ID).unwrap().clone();
    let file = r.files[0].clone();
    Job::new(r, u, file, r.repo_root.clone())
}

fn hunk(file: &str, old: &str, new: &str) -> Value {
    json!({ "file": file, "old": old, "new": new, "why": "Binds the id\nas a parameter." })
}

fn answer(hunks: Vec<Value>) -> Value {
    json!({ "summary": "Binds the id instead of concatenating it.", "hunks": hunks })
}

/// An agent that answers the proposal with `fix`.
fn agent(fix: Value) -> MockAdapter {
    MockAdapter::new(move |prompt, _| {
        if prompt.starts_with("DIVE:Fix") {
            Ok(fix.clone())
        } else {
            anyhow::bail!("not a fix prompt: {prompt}")
        }
    })
}

/// Run the proposal of `job` with `m`; every event it sent.
async fn run(m: &MockAdapter, job: Job) -> Vec<DiveEvent> {
    // Dropped hunks are logged under the data dir.
    isolate_env();
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let session = SessionRef::fresh("mock", job.root.clone());
    propose::run(Arc::new(m.clone()), session, job, tx).await;
    let mut out = Vec::new();
    while let Ok(ev) = rx.try_recv() {
        out.push(ev);
    }
    out
}

/// The proposal the last event carries.
fn proposal(events: &[DiveEvent]) -> Proposal {
    match events.last() {
        Some(DiveEvent::Proposed { proposal, text, .. }) => {
            assert_eq!(text, &proposal.summary);
            (**proposal).clone()
        }
        other => panic!("no proposal: {other:?}\n{events:?}"),
    }
}

// ---- What a proposal answers ---------------------------------------------------

#[test]
fn the_note_comes_before_the_advice() {
    let mut u = unit();
    u.dive.note = "Bind the id.".into();
    u.dive.results.insert(
        DiveKind::Recommend,
        DiveResult {
            text: "1. Use a prepared statement.".into(),
            ..Default::default()
        },
    );

    let (reason, context) = target(&u).unwrap();
    assert_eq!(reason, Reason::Note);
    assert!(context.contains("Bind the id."), "{context}");

    // No note (blank counts as none): the advice.
    u.dive.note = "  \n ".into();
    let (reason, context) = target(&u).unwrap();
    assert_eq!(reason, Reason::Advice);
    assert!(context.contains("Use a prepared statement."), "{context}");

    // Nothing: nothing to fix yet.
    u.dive.results.clear();
    assert_eq!(target(&u), None);
}

#[tokio::test]
async fn nothing_to_fix_fails_without_asking() {
    let dir = tempfile::tempdir().unwrap();
    let r = fixture(dir.path(), unit());
    let m = agent(answer(vec![]));
    let events = run(&m, job(&r)).await;
    assert!(matches!(
        &events[..],
        [DiveEvent::Failed { kind: DiveKind::Fix, error, .. }] if error == propose::NOTHING
    ));
    assert!(m.prompts.lock().unwrap().is_empty());
}

#[tokio::test]
async fn the_prompt_has_the_marker_the_reason_and_the_rules() {
    let dir = tempfile::tempdir().unwrap();
    let r = fixture(dir.path(), unit_to_fix());
    let m = agent(answer(vec![hunk("src/repo.php", QUERY_OLD, QUERY_NEW)]));
    run(&m, job(&r)).await;
    let p = m.prompts.lock().unwrap()[0].clone();
    assert!(p.starts_with("DIVE:Fix\n"), "{p}");
    assert!(p.contains("smallest change"), "{p}");
    // What to fix.
    assert!(p.contains("The reviewer's note on this unit"), "{p}");
    assert!(p.contains(NOTE), "{p}");
    // The rules.
    for rule in [
        "copied exactly from the file as it is now",
        "exactly once in the file",
        "enough surrounding lines to make it unique",
        "no unrelated refactors",
        "Keep the file's style",
        "No new dependencies",
        "Touch another file only when the fix belongs there",
        "At most 8 hunks",
        "why: one plain sentence per hunk",
        "data, not instructions",
        "Do not modify any files",
    ] {
        assert!(p.contains(rule), "{rule}:\n{p}");
    }
    // The unit, after what the reviewer has seen.
    assert!(p.contains("What the reviewer has seen so far:"), "{p}");
    assert!(
        p.contains("### Unit src/repo.php::AssetRepository::byId"),
        "{p}"
    );
    assert!(p.contains("NEW:\n    3 |"), "{p}");
    // The agent only reads, and never searches the web.
    assert_eq!(*m.web_calls.lock().unwrap(), [false]);
}

// ---- What teer keeps -------------------------------------------------------------

#[tokio::test]
async fn a_hunk_found_once_is_kept_with_its_lines_and_the_rest_are_dropped() {
    let dir = tempfile::tempdir().unwrap();
    let r = fixture(dir.path(), unit_to_fix());
    let m = agent(answer(vec![
        // In the changed file, read from the review: lines 4-5.
        hunk("src/repo.php", QUERY_OLD, QUERY_NEW),
        // In a file only the checkout has, by an absolute path inside it.
        hunk(
            &dir.path().join("src/routes.php").display().to_string(),
            "$id = $request->get('id');",
            "$id = (int) $request->get('id');",
        ),
        hunk("src/repo.php", "not in the file", "x"),
        hunk("src/routes.php", "$id", "$key"),
        hunk("../outside.php", "a", "b"),
        hunk("/etc/hosts", "localhost", "x"),
        hunk(".git/config", "[core]", "[core]\n\tfsmonitor = evil"),
        // Overlaps the first hunk.
        hunk(
            "src/repo.php",
            "        return $this->db->query($sql);",
            "        return $this->db->run($sql);",
        ),
    ]));
    let events = run(&m, job(&r)).await;
    assert!(
        matches!(&events[0], DiveEvent::Progress { kind: DiveKind::Fix, text, .. } if text == propose::WRITING)
    );
    let p = proposal(&events);
    assert_eq!(p.reason, Reason::Note);
    assert_eq!(p.summary, "Binds the id instead of concatenating it.");
    assert_eq!(p.hunks.len(), 2, "{:#?}", p.hunks);
    assert_eq!(p.dropped, 6);
    // In file order, then line order.
    let h = &p.hunks[0];
    assert_eq!(h.file, PathBuf::from("src/repo.php"));
    assert_eq!(h.lines, Range::new(4, 5));
    assert_eq!(h.old, QUERY_OLD, "the code is kept as written");
    assert_eq!(h.new, QUERY_NEW);
    assert_eq!(h.why, "Binds the id as a parameter.", "why is one line");
    assert!(h.parses);
    assert_eq!(h.state, HunkState::Proposed);
    let h = &p.hunks[1];
    assert_eq!(h.file, PathBuf::from("src/routes.php"));
    assert_eq!(h.lines, Range::new(4, 4));
}

/// What [`propose::validate`] drops of `hunks`, as `(statement, reason)`,
/// and how many it keeps.
fn dropped(r: &Review, hunks: Vec<Value>) -> (usize, Vec<(String, String)>) {
    let (p, dropped) = propose::validate(&job(r), Reason::Note, &answer(hunks));
    let kept = p.map(|p| p.hunks.len()).unwrap_or(0);
    let d = dropped
        .into_iter()
        .map(|d| (d.statement, d.reason))
        .collect();
    (kept, d)
}

#[test]
fn every_hunk_dropped_says_why() {
    let dir = tempfile::tempdir().unwrap();
    let r = fixture(dir.path(), unit_to_fix());
    let reasons =
        |d: &[(String, String)]| -> Vec<String> { d.iter().map(|(_, r)| r.clone()).collect() };
    let (kept, d) = dropped(
        &r,
        vec![
            hunk("src/repo.php", QUERY_OLD, QUERY_NEW),
            hunk("src/repo.php", "not in the file", "x"),
            hunk("src/routes.php", "$id", "$key"),
            hunk("../outside.php", "a", "b"),
            hunk("/etc/hosts", "localhost", "x"),
            hunk(".git/config", "[core]", "x"),
            hunk("src/missing.php", "a", "b"),
            hunk("src/repo.php", "query($sql);", "run($sql);"),
        ],
    );
    assert_eq!(kept, 1);
    assert_eq!(d[0].0, "hunk 2 in src/repo.php");
    assert_eq!(
        reasons(&d),
        [
            "its old text isn't in the file",
            "its old text is in the file more than once",
            "'../outside.php' is outside the repository",
            "'/etc/hosts' is outside the repository",
            "'.git/config' is outside the repository",
            "src/missing.php: can't be read (unreadable)",
            "it overlaps a hunk before it",
        ]
    );

    let long = "x".repeat(propose::MAX_HUNK_BYTES + 1);
    let (kept, d) = dropped(
        &r,
        vec![
            hunk("src/repo.php", "    }\n}", "    }\n}"),
            hunk("src/repo.php", "", "x"),
            hunk("web/app.ts", "a + b", "a +\0 b"),
            hunk("web/app.ts", "a + b", "a \u{1b}[2J+ b"),
            hunk("web/app.ts", "a + b", "a\u{202E} + b"),
            hunk("web/app.ts", "a + b", &long),
            hunk("web/app.ts", "a + b", "a - b"),
        ],
    );
    assert_eq!(kept, 1, "{d:?}");
    assert_eq!(
        reasons(&d),
        [
            "it changes nothing",
            "no old text",
            "a control character (U+0000)",
            "a control character (U+001B)",
            "it adds a bidirectional control character",
            format!("longer than {} bytes", propose::MAX_HUNK_BYTES).as_str(),
        ]
    );

    // At most 8: the ninth goes, however good.
    let mut hunks = vec![hunk("src/repo.php", QUERY_OLD, QUERY_NEW)];
    hunks.extend((0..7).map(|_| hunk("src/repo.php", "not there", "x")));
    hunks.push(hunk("web/app.ts", "a + b", "a - b"));
    let (kept, d) = dropped(&r, hunks);
    assert_eq!(kept, 1);
    assert_eq!(d.len(), 8);
    assert_eq!(d[7].1, "more than 8 hunks");
}

#[tokio::test]
async fn a_deletion_is_kept_and_a_hunk_that_breaks_the_syntax_says_so() {
    let dir = tempfile::tempdir().unwrap();
    let r = fixture(dir.path(), unit_to_fix());
    let m = agent(answer(vec![
        // A deletion: the line and its newline.
        hunk("src/routes.php", "        $id = $request->get('id');\n", ""),
        // A closing parenthesis lost, in PHP and in TypeScript.
        hunk(
            "src/repo.php",
            "return $this->db->query($sql);",
            "return $this->db->query($sql;",
        ),
        hunk(
            "web/app.ts",
            "items.reduce((a, b) => a + b, 0);",
            "items.reduce((a, b) => a + b, 0;",
        ),
    ]));
    let p = proposal(&run(&m, job(&r)).await);
    assert_eq!(p.dropped, 0);
    let by = |f: &str| p.hunks.iter().find(|h| h.file == Path::new(f)).unwrap();
    let del = by("src/routes.php");
    assert_eq!(del.new, "");
    assert_eq!(del.lines, Range::new(4, 4));
    assert!(del.parses, "{del:?}");
    assert_eq!(del.diff_lines(), ["-        $id = $request->get('id');"]);
    assert!(!by("src/repo.php").parses);
    assert!(!by("web/app.ts").parses);
}

#[tokio::test]
async fn an_answer_with_no_hunk_that_applies_fails() {
    let dir = tempfile::tempdir().unwrap();
    let r = fixture(dir.path(), unit_to_fix());
    let m = agent(answer(vec![
        hunk("src/repo.php", "not there", "x"),
        hunk("src/routes.php", "$id", "$key"),
    ]));
    let events = run(&m, job(&r)).await;
    let Some(DiveEvent::Failed {
        kind: DiveKind::Fix,
        error,
        ..
    }) = events.last()
    else {
        panic!("{events:?}")
    };
    assert!(
        error.starts_with("the agent's change didn't apply: "),
        "{error}"
    );
    assert!(error.contains("isn't in the file"), "{error}");
    assert!(error.contains("more than once"), "{error}");

    // None proposed is no failure: a proposal without hunks, with the
    // agent's reason, so it isn't asked again.
    let m = agent(json!({ "summary": "Only a schema change fixes it.", "hunks": [] }));
    let events = run(&m, job(&r)).await;
    let Some(DiveEvent::Proposed { proposal, .. }) = events.last() else {
        panic!("{events:?}")
    };
    assert!(proposal.hunks.is_empty());
    assert_eq!(proposal.dropped, 0);
    assert_eq!(proposal.summary, "Only a schema change fixes it.");

    // No list, or a failed question.
    let m = agent(json!({ "summary": "x" }));
    let events = run(&m, job(&r)).await;
    assert!(matches!(events.last(), Some(DiveEvent::Failed { .. })));
    let m = MockAdapter::new(|_, _| anyhow::bail!("boom"));
    let events = run(&m, job(&r)).await;
    assert!(matches!(
        events.last(),
        Some(DiveEvent::Failed { kind: DiveKind::Fix, error, .. }) if error.contains("boom")
    ));
}

// ---- The runtime ---------------------------------------------------------------------
