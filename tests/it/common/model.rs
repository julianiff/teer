//! Synthetic reviews for tests: units and a review around them, with no
//! repo, no agent and no network.

use std::path::PathBuf;

use teer::review::model::{Decision, Prep, Review, Unit, UnitKind, UnitStatus};

/// Unit `u{i}` (symbol `s{i}`), a changed function in `file` with no
/// statements, pending.
pub fn unit(i: usize, file: &str) -> Unit {
    Unit {
        id: format!("u{i}"),
        file: PathBuf::from(file),
        symbol: format!("s{i}"),
        kind: UnitKind::Function,
        status: UnitStatus::Changed,
        old_range: None,
        new_range: None,
        nested: Vec::new(),
        renamed_from: None,
        fingerprint: format!("fp{i}"),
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
    }
}

/// `n` units, three per file (`f0.rs`: u0-u2, `f1.rs`: u3-u5, ...), listed
/// in that order (up to 30 units, so the file names sort as numbers do).
pub fn units(n: usize) -> Vec<Unit> {
    assert!(n <= 30, "f10.rs would sort before f2.rs");
    (0..n).map(|i| unit(i, &format!("f{}.rs", i / 3))).collect()
}

/// A working-tree review of `units`.
pub fn review(units: Vec<Unit>) -> Review {
    Review {
        id: "v2".into(),
        repo_root: PathBuf::from("/v2/repo"),
        base: "base".into(),
        head: teer::git::WORKTREE.into(),
        head_commit: "head".into(),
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
    }
}
