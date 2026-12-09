//! Persistence: reviews as JSON in the XDG data dir, keyed by repo, base
//! and head, so reopening teer restores decisions.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

use super::model::{PrInfo, Prep, Review};
use crate::util::hash_hex;

/// The version of the saved format. 1 added the version itself and the
/// undo history (`Review.history`). A file without one is 0 and loads as it
/// is; a file from a newer teer doesn't load. Fields that may be missing
/// (`Review.cursor`, a step's `notes`) need no new version.
pub const CURRENT: u32 = 1;

/// Writes `Review.version`: always [`CURRENT`], the format this teer writes.
pub(crate) fn current_version<S: serde::Serializer>(
    _: &u32,
    s: S,
) -> std::result::Result<S::Ok, S::Error> {
    s.serialize_u32(CURRENT)
}

fn home() -> PathBuf {
    directories::BaseDirs::new()
        .map(|b| b.home_dir().to_path_buf())
        .unwrap_or_else(|| PathBuf::from("."))
}

/// `$TEER_DATA_DIR`, else `$XDG_DATA_HOME/teer`, else `~/.local/share/teer`.
/// Unit tests get a temp dir of their own instead.
pub fn data_dir() -> PathBuf {
    #[cfg(test)]
    {
        static DIR: std::sync::OnceLock<tempfile::TempDir> = std::sync::OnceLock::new();
        if std::env::var_os("TEER_DATA_DIR").is_none() {
            return DIR
                .get_or_init(|| tempfile::tempdir().unwrap())
                .path()
                .into();
        }
    }
    if let Some(d) = std::env::var_os("TEER_DATA_DIR") {
        return PathBuf::from(d);
    }
    if let Some(d) = std::env::var_os("XDG_DATA_HOME").filter(|d| !d.is_empty()) {
        return PathBuf::from(d).join("teer");
    }
    if cfg!(windows) {
        return directories::BaseDirs::new()
            .map(|b| b.data_dir().join("teer"))
            .unwrap_or_else(|| PathBuf::from("teer"));
    }
    home().join(".local").join("share").join("teer")
}

/// `$TEER_CONFIG`, else `$XDG_CONFIG_HOME/teer/config.toml`, else `~/.config/teer/config.toml`.
pub fn config_path() -> PathBuf {
    if let Some(p) = std::env::var_os("TEER_CONFIG") {
        return PathBuf::from(p);
    }
    if let Some(d) = std::env::var_os("XDG_CONFIG_HOME").filter(|d| !d.is_empty()) {
        return PathBuf::from(d).join("teer").join("config.toml");
    }
    home().join(".config").join("teer").join("config.toml")
}

fn repo_dir(repo: &Path) -> PathBuf {
    data_dir()
        .join("reviews")
        .join(hash_hex(&[repo.to_string_lossy().as_bytes()]))
}

/// Where reviews live: under the repository, or, for a pull request, under
/// the PR itself. The two never share a directory, so a PR review can't
/// fall back to the repo's latest review or the other way round.
fn scope_dir(repo: &Path, pr: Option<&PrInfo>) -> PathBuf {
    match pr {
        Some(pr) => data_dir()
            .join("reviews")
            .join(format!("pr-{}", pr.store_key())),
        None => repo_dir(repo),
    }
}

/// Where the review of `base..head` at `head_commit` is saved, in the PR's
/// namespace when `pr` is given.
pub fn review_path(
    repo: &Path,
    pr: Option<&PrInfo>,
    base: &str,
    head: &str,
    head_commit: &str,
) -> PathBuf {
    let key = hash_hex(&[base.as_bytes(), head.as_bytes()]);
    let short: String = head_commit.chars().take(12).collect();
    scope_dir(repo, pr).join(format!("{short}-{key}.json"))
}

pub(crate) fn write_atomic(path: &Path, bytes: &[u8]) -> Result<()> {
    let dir = path.parent().context("no parent dir")?;
    std::fs::create_dir_all(dir)?;
    let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
    std::io::Write::write_all(&mut tmp, bytes)?;
    tmp.persist(path)?;
    Ok(())
}

pub fn save(review: &Review) -> Result<PathBuf> {
    let pr = review.pr.as_ref();
    let path = review_path(
        &review.repo_root,
        pr,
        &review.base,
        &review.head,
        &review.head_commit,
    );
    write_atomic(&path, &serde_json::to_vec_pretty(review)?)?;
    write_atomic(&cursor_path(&path), cursor_bytes(review))?;
    write_atomic(
        &scope_dir(&review.repo_root, pr).join("latest"),
        path.to_string_lossy().as_bytes(),
    )?;
    Ok(path)
}

/// Save only where the queue's cursor is (`Review.cursor`), next to the
/// review: a review can be tens of megabytes, and the cursor moves on every
/// key.
pub fn save_cursor(review: &Review) -> Result<()> {
    let path = review_path(
        &review.repo_root,
        review.pr.as_ref(),
        &review.base,
        &review.head,
        &review.head_commit,
    );
    write_atomic(&cursor_path(&path), cursor_bytes(review))
}

/// Where the cursor of the review saved at `path` is kept.
fn cursor_path(path: &Path) -> PathBuf {
    path.with_extension("cursor")
}

fn cursor_bytes(review: &Review) -> &[u8] {
    review.cursor.as_deref().unwrap_or_default().as_bytes()
}

/// The saved review of `base..head` at `head_commit`, in the PR's namespace
/// when `pr` is given.
pub fn load(
    repo: &Path,
    pr: Option<&PrInfo>,
    base: &str,
    head: &str,
    head_commit: &str,
) -> Option<Review> {
    read(&review_path(repo, pr, base, head, head_commit))
}

/// The most recently saved review of the repo, or of the PR when `pr` is given.
pub fn load_latest(repo: &Path, pr: Option<&PrInfo>) -> Option<Review> {
    let path = std::fs::read_to_string(scope_dir(repo, pr).join("latest")).ok()?;
    read(Path::new(path.trim()))
}

/// The review saved at `path`, unless it doesn't parse or a newer teer
/// saved it in a format this one doesn't know.
fn read(path: &Path) -> Option<Review> {
    let mut review: Review = serde_json::from_slice(&std::fs::read(path).ok()?).ok()?;
    // The cursor moves more often than the review is saved.
    if let Ok(id) = std::fs::read_to_string(cursor_path(path)) {
        review.cursor = (!id.is_empty()).then_some(id);
    }
    (review.version <= CURRENT).then_some(review)
}

/// Carry decisions and agent answers over from a previous review for units
/// whose code didn't change. A unit whose code changed starts pending and
/// keeps only the reviewer's note, marked as written on other code
/// ([`super::model::Unit::note_is_stale`]), and the notes put away before.
pub fn merge_previous(new: &mut Review, old: &Review) {
    let by_id: HashMap<&str, &super::model::Unit> =
        old.units.iter().map(|u| (u.id.as_str(), u)).collect();
    for u in new.units.iter_mut() {
        let Some(prev) = by_id.get(u.id.as_str()) else {
            continue;
        };
        // Changed code starts over: no decision, no dive.
        if prev.fingerprint == u.fingerprint {
            u.decision = prev.decision;
            u.accepted_by = prev.accepted_by;
            u.dive = prev.dive.clone();
            if matches!(prev.prep, Prep::Ready | Prep::Unavailable) {
                u.changes = prev.changes.clone();
                u.summary = prev.summary.clone();
                u.explain = prev.explain.clone();
                u.prep = prev.prep;
                u.checks = prev.checks.clone();
                u.reasons = prev.reasons.clone();
            }
        } else {
            // The reviewer's note stays until the reviewer acts on it: it
            // may be what changed the code.
            u.dive.note = prev.dive.note.clone();
            u.dive.note_on = prev.dive.note_on.clone();
            u.dive.archived = prev.dive.archived.clone();
        }
    }
    // Undo goes on for units whose decision came along: their code
    // didn't change.
    let same: HashSet<&str> = new
        .units
        .iter()
        .filter(|u| {
            by_id
                .get(u.id.as_str())
                .is_some_and(|p| p.fingerprint == u.fingerprint)
        })
        .map(|u| u.id.as_str())
        .collect();
    let mut history = old.history.clone();
    history.retain_units(|id| same.contains(id));
    new.history = history;
    // The queue resumes on the unit it was left on, if it is still there
    // (else on the first pending unit that needs a close look: see `App::new`).
    if new.cursor.is_none() {
        new.cursor = old.cursor.clone();
    }
    if new.severity.is_none() {
        new.severity = old.severity;
    }
    if new.flow.is_fresh() {
        new.flow = old.flow.clone();
    }
    if new.agent_session.is_none() {
        new.agent_session = old.agent_session.clone();
    }
    // A re-run knows the commits, not the names the header shows.
    if new.branch.is_none() {
        new.branch = old.branch.clone();
    }
    // gh didn't answer this time (or a re-run doesn't ask): keep what it said before.
    if new.pr.is_some() && new.intent.pr.is_none() {
        new.intent.pr = old.intent.pr.clone();
    }
    // The same commits keep their summary.
    if new.intent.summary.is_none()
        && new.head != crate::git::WORKTREE
        && (new.base.as_str(), new.head.as_str()) == (old.base.as_str(), old.head.as_str())
    {
        new.intent.summary = old.intent.summary.clone();
    }
    // Questions are about the code, not one version of it: they stay, with
    // the code their answers showed then.
    if new.questions.is_empty() {
        new.questions = old.questions.clone();
    }
    // An approval belongs to one head: a new head starts unapproved.
    if let (Some(n), Some(o)) = (new.pr.as_mut(), old.pr.as_ref())
        && n.approved_head.is_none()
        && n.head_sha.is_some()
        && o.approved_head == n.head_sha
    {
        n.approved_head = o.approved_head.clone();
    }
}

/// The units of `new` whose code is not what it was in `old`: changed,
/// or not there before. In `new`'s order.
pub fn changed_units(new: &Review, old: &Review) -> Vec<String> {
    let before: HashMap<&str, &str> = old
        .units
        .iter()
        .map(|u| (u.id.as_str(), u.fingerprint.as_str()))
        .collect();
    new.units
        .iter()
        .filter(|u| before.get(u.id.as_str()) != Some(&u.fingerprint.as_str()))
        .map(|u| u.id.clone())
        .collect()
}

/// Load a previous review for the same changes and carry its state over.
pub fn restore(review: &mut Review) {
    // A PR review only ever sees reviews of the same PR, never the repo's own.
    let pr = review.pr.as_ref();
    let prev = load(
        &review.repo_root,
        pr,
        &review.base,
        &review.head,
        &review.head_commit,
    )
    .or_else(|| load_latest(&review.repo_root, pr));
    if let Some(prev) = prev {
        merge_previous(review, &prev);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::review::history::{Change, Step};
    use crate::review::model::{Decision, Dive, DiveKind, DiveResult, Unit};

    fn unit(fingerprint: &str) -> Unit {
        serde_json::from_value(serde_json::json!({
            "id": "a::f", "file": "a.rs", "symbol": "f", "kind": "Function",
            "status": "Changed", "old_range": null, "new_range": null,
            "fingerprint": fingerprint, "changes": [], "callers": [], "callees": [],
            "decision": "Pending"
        }))
        .unwrap()
    }

    fn review(u: Unit) -> Review {
        Review {
            id: "r".into(),
            repo_root: PathBuf::new(),
            base: String::new(),
            head: String::new(),
            head_commit: String::new(),
            agent_session: None,
            pr: None,
            intent: Default::default(),
            created_at: chrono::Utc::now(),
            files: Vec::new(),
            units: vec![u],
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

    fn flagged_with_dive(fp: &str) -> Unit {
        let mut u = unit(fp);
        u.decision = Decision::Investigate;
        let mut dive = Dive::default();
        dive.results.insert(
            DiveKind::Recommend,
            DiveResult {
                text: "why".into(),
                sources: Vec::new(),
                proposal: None,
            },
        );
        dive.note = "check".into();
        u.dive = dive;
        u
    }

    #[test]
    fn dive_and_decision_carry_over_when_fingerprints_match() {
        let old = review(flagged_with_dive("same"));
        let mut new = review(unit("same"));
        merge_previous(&mut new, &old);
        assert_eq!(new.units[0].decision, Decision::Investigate);
        assert_eq!(new.units[0].dive, old.units[0].dive);
    }

    #[test]
    fn who_accepted_carries_over_with_the_decision() {
        use crate::review::model::AcceptedBy;
        let mut accepted = unit("same");
        accepted.decision = Decision::Accepted;
        accepted.accepted_by = Some(AcceptedBy::Auto);
        let old = review(accepted);
        let mut new = review(unit("same"));
        merge_previous(&mut new, &old);
        assert_eq!(new.units[0].accepted_by, Some(AcceptedBy::Auto));
        // Changed code starts over.
        let mut new = review(unit("other"));
        merge_previous(&mut new, &old);
        assert_eq!(
            (new.units[0].decision, new.units[0].accepted_by),
            (Decision::Pending, None)
        );
    }

    #[test]
    fn dive_is_dropped_when_the_code_changed_but_the_note_stays() {
        let mut flagged = flagged_with_dive("before");
        flagged.dive.note_on = Some("before".into());
        let old = review(flagged);
        let mut new = review(unit("after"));
        merge_previous(&mut new, &old);
        let dive = &new.units[0].dive;
        assert!(dive.results.is_empty());
        assert_eq!(dive.note, "check");
        // Written on the old code: it says so.
        assert!(new.units[0].note_is_stale());
        // Same as before this feature: a changed unit starts undecided.
        assert_eq!(new.units[0].decision, Decision::Pending);
    }

    #[test]
    fn a_changed_unit_keeps_its_archived_notes_and_starts_pending() {
        let mut flagged = flagged_with_dive("before");
        flagged.dive.note_on = Some("before".into());
        flagged.archive_note();
        flagged.dive.note = "second".into();
        flagged.dive.note_on = Some("before".into());
        let old = review(flagged);
        let mut new = review(unit("after"));
        merge_previous(&mut new, &old);
        let u = &new.units[0];
        assert_eq!(u.decision, Decision::Pending);
        assert_eq!(u.dive.note, "second");
        assert!(u.note_is_stale());
        assert_eq!(u.dive.archived.len(), 1);
        assert_eq!(u.dive.archived[0].text, "check");
    }

    #[test]
    fn changed_units_are_the_changed_and_the_new_ones() {
        let old = saved_at(
            "/teer-tests/changed",
            vec![named("a", "1"), named("b", "2")],
        );
        let new = saved_at(
            "/teer-tests/changed",
            vec![named("c", "3"), named("a", "1"), named("b", "2b")],
        );
        assert_eq!(changed_units(&new, &old), ["c", "b"]);
        assert!(changed_units(&old, &old).is_empty());
    }

    fn named(id: &str, fingerprint: &str) -> Unit {
        Unit {
            id: id.into(),
            ..unit(fingerprint)
        }
    }

    fn change(id: &str, before: Decision, after: Decision) -> Change {
        Change {
            id: id.into(),
            before,
            after,
        }
    }

    /// A review saved where no other test saves one.
    fn saved_at(repo: &str, units: Vec<Unit>) -> Review {
        let mut r = review(unit("x"));
        r.repo_root = PathBuf::from(repo);
        r.units = units;
        r
    }

    #[test]
    fn a_review_from_a_newer_teer_is_not_loaded() {
        let mut r = saved_at("/teer-tests/newer", vec![unit("x")]);
        r.version = CURRENT;
        let path = save(&r).unwrap();
        let mut json: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        json["version"] = (CURRENT + 1).into();
        write_atomic(&path, &serde_json::to_vec(&json).unwrap()).unwrap();
        assert!(load(&r.repo_root, None, &r.base, &r.head, &r.head_commit).is_none());
        assert!(load_latest(&r.repo_root, None).is_none());
    }

    #[test]
    fn a_review_an_older_teer_saved_with_its_security_lens_loads_without_it() {
        use serde_json::json;
        let r = saved_at("/teer-tests/older-security", vec![flagged_with_dive("x")]);
        let path = save(&r).unwrap();
        let mut saved: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        saved["mode"] = "security".into();
        let cite = json!({ "file": "src/a.php", "start": 4, "end": 4 });
        let u = &mut saved["units"][0];
        u["security"] = json!([{
            "class": "authorization", "weight": "attention", "text": "isGranted is gone",
            "side": "old", "lines": { "start": 3, "end": 3 }, "subject": "isGranted",
            "origin": { "from": "import", "tool": "CodeQL", "rule": "php/missing-check" }
        }]);
        u["checks"] = json!({ "suspects": [{
            "class": "authorization", "severity": "medium", "text": "A caller can pass any id.",
            "evidence": [{ "side": "new", "line": 4 }], "checks": ["Which callers check it?"]
        }] });
        u["dive"]["results"]["Security"] = json!({
            "text": "One way in.", "sources": [],
            "audit": {
                "findings": [{
                    "class": "injection", "severity": "high", "confidence": "high",
                    "title": "The id reaches the query", "source": cite, "path": [],
                    "sink": cite, "missing": "a bound parameter", "exploit": "id=1 OR 1=1",
                    "path_verified": true,
                    "proof": { "state": "unproven", "why": "needs a database" }
                }],
                "holds": [], "checked": ["injection"], "not_checked": [], "dropped": 0
            }
        });
        u["dive"]["results"]["Fix"] = json!({
            "text": "Binds the id.", "sources": [],
            "proposal": {
                "reason": { "for": "finding", "index": 0, "title": "The id reaches the query",
                            "severity": "high" },
                "summary": "Binds the id.", "hunks": [], "dropped": 0
            }
        });
        write_atomic(&path, &serde_json::to_vec(&saved).unwrap()).unwrap();

        let back = load(&r.repo_root, None, &r.base, &r.head, &r.head_commit).expect("it loads");
        // The mode it names is ignored: the review opens as any other.
        let u = &back.units[0];
        // The decision, the note and the answers it still has a place for.
        assert_eq!(u.decision, Decision::Investigate);
        assert_eq!(u.dive.note, "check");
        assert_eq!(
            u.dive.results.keys().collect::<Vec<_>>(),
            [&DiveKind::Recommend]
        );
        // The fact stays, as a reason like any other.
        assert_eq!(u.security.len(), 1);
        assert_eq!(u.security[0].text, "isGranted is gone");
        assert!(u.checks.is_empty());
    }

    #[test]
    fn a_review_saved_in_improve_mode_loads_without_the_mode_and_its_inserts() {
        let r = saved_at("/teer-tests/improve", vec![flagged_with_dive("x")]);
        let path = save(&r).unwrap();
        let mut json: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        json["mode"] = "improve".into();
        json["units"][0]["dive"]["results"]["Improve"] = serde_json::json!({
            "text": "one check", "sources": [],
            "proposal": {
                "reason": { "for": "improve" }, "summary": "one check", "dropped": 0,
                "hunks": [{
                    "file": "a.rs", "lines": { "start": 1, "end": 1 }, "old": "a", "new": "b",
                    "why": "a check", "kind": "gap", "parses": true, "state": "picked"
                }]
            }
        });
        write_atomic(&path, &serde_json::to_vec(&json).unwrap()).unwrap();
        let back = load(&r.repo_root, None, &r.base, &r.head, &r.head_commit).unwrap();
        assert_eq!(back.units[0].dive, r.units[0].dive);
        // Whatever mode it names is ignored.
        json["mode"] = "all".into();
        write_atomic(&path, &serde_json::to_vec(&json).unwrap()).unwrap();
        assert!(load(&r.repo_root, None, &r.base, &r.head, &r.head_commit).is_some());
    }

    #[test]
    fn the_history_is_saved_and_loaded() {
        let mut r = saved_at(
            "/teer-tests/history",
            vec![named("a", "1"), named("b", "2")],
        );
        r.history.record(Step {
            changes: vec![
                change("a", Decision::Pending, Decision::Accepted),
                change("b", Decision::Pending, Decision::Investigate),
            ],
            ..Default::default()
        });
        r.history.record(Step {
            changes: vec![change("a", Decision::Accepted, Decision::Investigate)],
            ..Default::default()
        });
        r.history.undo();
        save(&r).unwrap();
        let back = load(&r.repo_root, None, &r.base, &r.head, &r.head_commit).unwrap();
        assert_eq!(back.history, r.history);
        assert_eq!(back.version, CURRENT);
    }

    #[test]
    fn a_review_saved_with_steps_to_redo_loads_without_them() {
        let mut r = saved_at("/teer-tests/history-redo", vec![named("a", "1")]);
        r.history.record(Step {
            changes: vec![change("a", Decision::Pending, Decision::Accepted)],
            ..Default::default()
        });
        let path = save(&r).unwrap();
        // As an older teer wrote it: a step undone, kept to redo.
        let mut json: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        json["history"]["redo"] = serde_json::json!([{
            "changes": [{"id": "a", "before": "Accepted", "after": "Investigate"}]
        }]);
        std::fs::write(&path, serde_json::to_vec(&json).unwrap()).unwrap();
        let back = load(&r.repo_root, None, &r.base, &r.head, &r.head_commit).unwrap();
        assert_eq!(back.history, r.history);
    }

    #[test]
    fn a_rerun_keeps_the_history_of_units_whose_code_stayed() {
        let mut old = saved_at("/teer-tests/rerun", vec![named("a", "1"), named("b", "2")]);
        old.history.record(Step {
            changes: vec![
                change("a", Decision::Pending, Decision::Accepted),
                change("b", Decision::Pending, Decision::Accepted),
            ],
            ..Default::default()
        });
        old.history.record(Step {
            changes: vec![change("b", Decision::Accepted, Decision::Investigate)],
            ..Default::default()
        });
        // `b` changed; `a` didn't.
        let mut new = saved_at("/teer-tests/rerun", vec![named("a", "1"), named("b", "2b")]);
        merge_previous(&mut new, &old);
        assert_eq!(
            new.history.undo,
            vec![Step {
                changes: vec![change("a", Decision::Pending, Decision::Accepted)],
                ..Default::default()
            }]
        );
    }

    #[test]
    fn the_cursor_is_saved_and_carried_over() {
        let mut r = saved_at("/teer-tests/cursor", vec![named("a", "1"), named("b", "2")]);
        r.cursor = Some("b".into());
        save(&r).unwrap();
        let back = load(&r.repo_root, None, &r.base, &r.head, &r.head_commit).unwrap();
        assert_eq!(back.cursor.as_deref(), Some("b"));
        // A new run of the same changes starts where the last one was left,
        // even when the unit's code changed since.
        let mut new = saved_at(
            "/teer-tests/cursor",
            vec![named("a", "1"), named("b", "2b")],
        );
        merge_previous(&mut new, &back);
        assert_eq!(new.cursor.as_deref(), Some("b"));
    }
}
