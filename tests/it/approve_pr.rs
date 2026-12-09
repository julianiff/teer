//! Approving a reviewed PR on GitHub: an approval belongs to one head,
//! and the edit of the review text goes through a temp file. The editor
//! is a script in a temp dir.

use crate::common;

use std::path::{Path, PathBuf};

use common::*;
use teer::approve::{self, EditOutcome};
use teer::git::{ChangedFile, FileStatus};
use teer::review::model::{Decision, PrInfo, Prep, Range, Review, Unit, UnitKind, UnitStatus};

const OLD: &str = "def f():\n    return 1\n\n\ndef g():\n    return 2\n";
const NEW: &str = "def f():\n    return 10\n\n\ndef g():\n    return 20\n";
const SHA: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

// ------------------------------------------------------------- fixtures

fn unit(symbol: &str, file: &str, old: (u32, u32), new: (u32, u32), note: &str) -> Unit {
    Unit {
        id: format!("{file}::{symbol}"),
        file: PathBuf::from(file),
        symbol: symbol.into(),
        kind: UnitKind::Function,
        status: UnitStatus::Changed,
        old_range: Some(Range::new(old.0, old.1)),
        new_range: Some(Range::new(new.0, new.1)),
        nested: Vec::new(),
        renamed_from: None,
        fingerprint: String::new(),
        changes: Vec::new(),
        prep: Prep::Skipped,
        callers: Vec::new(),
        callees: Vec::new(),
        decision: Decision::Accepted,
        summary: None,
        explain: None,
        nbc_reason: None,
        dive: teer::review::model::Dive {
            note: note.into(),
            ..Default::default()
        },
        accepted_by: None,
        reasons: Vec::new(),
        dive_pending: Default::default(),
        checks: Default::default(),
        security: Vec::new(),
        signature: None,
    }
}

fn pr_info() -> PrInfo {
    PrInfo {
        host: "github.com".into(),
        owner: "acme".into(),
        repo: "shop".into(),
        number: 7,
        remote: Some("origin".into()),
        head_sha: Some(SHA.into()),
        repo_dir: Some(PathBuf::from("/r")),
        ..Default::default()
    }
}

fn review(units: Vec<Unit>, pr: Option<PrInfo>) -> Review {
    Review {
        id: "t".into(),
        repo_root: PathBuf::from("/wt"),
        base: "b".into(),
        head: SHA.into(),
        head_commit: SHA.into(),
        agent_session: None,
        pr,
        created_at: chrono::Utc::now(),
        files: vec![ChangedFile {
            path: PathBuf::from("a.py"),
            old_path: None,
            status: FileStatus::Modified,
            old_content: Some(OLD.into()),
            new_content: Some(NEW.into()),
        }],
        units,
        skipped: Vec::new(),
        graph: Default::default(),
        intent: Default::default(),
        questions: Vec::new(),
        version: 0,
        history: Default::default(),
        branch: None,
        cursor: None,
        severity: None,
        flow: Default::default(),
    }
}

fn notes_units() -> Vec<Unit> {
    vec![
        unit("f", "a.py", (1, 2), (1, 2), "check the \"limit\""),
        unit("g", "a.py", (5, 6), (5, 6), ""),
        // File not in the review: no inline target.
        unit("h", "b.py", (1, 2), (1, 2), "why this?"),
    ]
}

// ------------------------------------------------------ approval outcome

#[test]
fn approval_belongs_to_one_head() {
    isolate_env();
    let mut old = review(notes_units(), Some(pr_info()));
    old.pr.as_mut().unwrap().approved_head = Some(SHA.into());
    // Same head: carried over.
    let mut same = review(notes_units(), Some(pr_info()));
    teer::review::store::merge_previous(&mut same, &old);
    assert!(same.pr.as_ref().unwrap().is_approved());
    // New head: starts unapproved.
    let mut p = pr_info();
    p.head_sha = Some("b".repeat(40));
    let mut newer = review(notes_units(), Some(p));
    teer::review::store::merge_previous(&mut newer, &old);
    assert!(!newer.pr.as_ref().unwrap().is_approved());
    assert!(newer.pr.as_ref().unwrap().approved_head.is_none());
    // It survives save and load; the local checkout path does not.
    let json = serde_json::to_string(&old).unwrap();
    let back: Review = serde_json::from_str(&json).unwrap();
    assert_eq!(
        back.pr.as_ref().unwrap().approved_head.as_deref(),
        Some(SHA)
    );
    assert!(back.pr.as_ref().unwrap().repo_dir.is_none());
    // Old files without the new fields load.
    let mut v: serde_json::Value = serde_json::from_str(&json).unwrap();
    for k in ["remote", "head_sha", "approved_head"] {
        v["pr"].as_object_mut().unwrap().remove(k);
    }
    let old_style: Review = serde_json::from_value(v).unwrap();
    assert!(!old_style.pr.unwrap().is_approved());
}

// ---------------------------------------------------------------- editing

fn script(dir: &Path, name: &str, body: &str) -> PathBuf {
    let p = dir.join(name);
    std::fs::write(&p, format!("#!/bin/sh\n{body}\n")).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    p
}

#[test]
fn editing_round_trip_uses_a_temp_file_and_deletes_it() {
    isolate_env();
    let d = tempfile::tempdir().unwrap();
    let seen = d.path().join("seen");
    let editor = script(
        d.path(),
        "ed",
        &format!(
            "echo \"$1\" > {seen}\ncp \"$1\" {copy}\nprintf 'Edited by hand\\n\\033[31mred\\tx\\n' > \"$1\"",
            seen = seen.display(),
            copy = d.path().join("orig").display()
        ),
    );
    let out = approve::edit_in_editor(&editor.into(), "Reviewed with teer.");
    assert_eq!(
        out,
        EditOutcome::Edited("Edited by hand\n [31mred x".into())
    );
    assert_eq!(
        std::fs::read_to_string(d.path().join("orig")).unwrap(),
        "Reviewed with teer."
    );
    let path = PathBuf::from(std::fs::read_to_string(&seen).unwrap().trim());
    assert!(
        path.starts_with(teer::review::store::data_dir()),
        "{path:?}"
    );
    assert!(!path.exists(), "the temp file is deleted");

    // A non-zero exit (:cq) cancels.
    let cq = script(d.path(), "cq", "echo changed > \"$1\"; exit 1");
    assert_eq!(
        approve::edit_in_editor(&cq.into(), "x"),
        EditOutcome::Cancelled
    );
    // No editor: unavailable.
    let none = d.path().join("missing");
    assert!(matches!(
        approve::edit_in_editor(&none.into(), "x"),
        EditOutcome::Unavailable(_)
    ));
}

// ------------------------------------------------- comments on lines

/// `:TeerFinish` on a pull request: a comment on a line the diff shows is
/// an inline comment there, another one is a line of the summary, and
/// the verdict is the one the user picked.
#[test]
fn line_comments_go_inline_where_the_diff_shows_the_line() {
    use teer::approve::Verdict;
    use teer::proto::Comment;
    use teer::server::reviews::post;
    isolate_env();
    let comment = |file: &str, line: u32, text: &str| Comment {
        file: file.into(),
        line,
        text: text.into(),
        code: None,
    };
    let r = review(vec![unit("f", "a.py", (1, 2), (1, 2), "")], Some(pr_info()));
    let comments = [
        comment("a.py", 2, "why ten?"),
        comment("a.py", 99, "no such line"),
        comment("b.py", 1, "not in the pull request"),
    ];

    let p = post(&r, &comments, Verdict::RequestChanges).unwrap();
    assert_eq!(p.verdict, Verdict::RequestChanges);
    let inline: Vec<(&str, u32, &str)> = (p.inline.iter())
        .map(|c| (c.path.as_str(), c.line, c.body.as_str()))
        .collect();
    assert_eq!(inline, [("a.py", 2, "why ten?")]);
    assert!(p.body.contains("- a.py:99: no such line"), "{}", p.body);
    assert!(p.body.contains("- b.py:1: not in the pull request"));
    assert!(!p.body.contains("why ten?"), "{}", p.body);
    // Should GitHub take no inline comment, the summary has each one.
    assert!(
        p.flat_body.contains("- a.py:2: why ten?"),
        "{}",
        p.flat_body
    );
    assert!(p.flat_body.contains("- a.py:99: no such line"));

    // An approval needs no comment; the other verdicts need something to say.
    assert!(post(&r, &[], Verdict::Approve).unwrap().inline.is_empty());
    let why = post(&r, &[], Verdict::Comment).unwrap_err().to_string();
    assert!(why.contains(":TeerComment"), "{why}");

    // One approval for each head.
    let mut approved = r.clone();
    let info = approved.pr.as_mut().unwrap();
    info.approved_head = info.head_sha.clone();
    let why = post(&approved, &comments, Verdict::Approve).unwrap_err();
    assert!(why.to_string().contains("already"), "{why}");
    assert!(post(&approved, &comments, Verdict::Comment).is_ok());

    // A local change has no pull request to post on.
    assert!(post(&review(Vec::new(), None), &comments, Verdict::Approve).is_err());
}
