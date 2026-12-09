//! What only the screen has of a review, kept while the teer server owns
//! the review's file: where the cursor is, the severity listed, the
//! questions and their answers, the advice, and what the screen's own
//! agent wrote about the units. The server has no place for these
//! ([`crate::proto`]), so the screen saves its review beside the server's,
//! as `<review>.screen.json`, and takes only these parts from it when it
//! starts again ([`restore`]). Decisions, notes and the undo steps always
//! come from the server.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

use crate::review::model::{DiveKind, Prep, Review};
use crate::review::store::{self, write_atomic};

/// Where the screen's copy of `review` is kept: beside the review's file.
fn path(review: &Review) -> PathBuf {
    let saved = store::review_path(
        &review.repo_root,
        review.pr.as_ref(),
        &review.base,
        &review.head,
        &review.head_commit,
    );
    saved.with_extension("screen.json")
}

fn cursor_path(path: &Path) -> PathBuf {
    path.with_extension("cursor")
}

/// Names the copy saved last for a repository or a pull request.
fn latest(path: &Path) -> Result<PathBuf> {
    Ok(path
        .parent()
        .context("no parent dir")?
        .join("latest.screen"))
}

fn cursor_bytes(review: &Review) -> &[u8] {
    review.cursor.as_deref().unwrap_or_default().as_bytes()
}

/// Save the screen's copy of `review`.
pub fn save(review: &Review) -> Result<()> {
    let path = path(review);
    write_atomic(&path, &serde_json::to_vec(review)?)?;
    write_atomic(&cursor_path(&path), cursor_bytes(review))?;
    write_atomic(&latest(&path)?, path.to_string_lossy().as_bytes())
}

/// Save only where the cursor is: it moves on every key.
pub fn save_cursor(review: &Review) -> Result<()> {
    write_atomic(&cursor_path(&path(review)), cursor_bytes(review))
}

fn read(path: &Path) -> Option<Review> {
    let mut review: Review = serde_json::from_slice(&std::fs::read(path).ok()?).ok()?;
    if let Ok(id) = std::fs::read_to_string(cursor_path(path)) {
        review.cursor = (!id.is_empty()).then_some(id);
    }
    (review.version <= store::CURRENT).then_some(review)
}

/// Bring the screen's own parts back into `review` from the copy saved of
/// the same change, else from the one saved last for its repository.
pub fn restore(review: &mut Review) {
    let path = path(review);
    let kept = read(&path).or_else(|| {
        let named = std::fs::read_to_string(latest(&path).ok()?).ok()?;
        read(Path::new(named.trim()))
    });
    if let Some(kept) = kept {
        merge(review, &kept);
    }
}

/// Take from `kept` what the screen alone has, for units whose code is the
/// same: what its agent wrote where `review` has nothing, its answers
/// (never a proposed change: the server has those) and its marks on
/// findings the server does not know. And the cursor, the severity, the
/// questions and the summary.
fn merge(review: &mut Review, kept: &Review) {
    let described = |p: Prep| matches!(p, Prep::Ready | Prep::Unavailable);
    for u in &mut review.units {
        let Some(k) = kept.unit(&u.id).filter(|k| k.fingerprint == u.fingerprint) else {
            continue;
        };
        if described(k.prep) && !described(u.prep) {
            u.changes = k.changes.clone();
            u.summary = k.summary.clone();
            u.prep = k.prep;
            u.checks = k.checks.clone();
            u.reasons = k.reasons.clone();
        }
        for (kind, result) in &k.dive.results {
            if *kind != DiveKind::Fix {
                u.dive
                    .results
                    .entry(*kind)
                    .or_insert_with(|| result.clone());
            }
        }
        for (key, mark) in &k.dive.useful {
            u.dive.useful.entry(key.clone()).or_insert(*mark);
        }
    }
    if kept.cursor.is_some() {
        review.cursor = kept.cursor.clone();
    }
    if kept.severity.is_some() {
        review.severity = kept.severity;
    }
    if kept.questions.len() > review.questions.len() {
        review.questions = kept.questions.clone();
    }
    let same =
        (review.base.as_str(), review.head.as_str()) == (kept.base.as_str(), kept.head.as_str());
    if review.intent.summary.is_none() && same && review.head != crate::git::WORKTREE {
        review.intent.summary = kept.intent.summary.clone();
    }
    if let (Some(n), Some(k)) = (review.pr.as_mut(), kept.pr.as_ref())
        && n.approved_head.is_none()
        && n.head_sha.is_some()
        && k.approved_head == n.head_sha
    {
        n.approved_head = k.approved_head.clone();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::review::model::{Decision, DiveResult};

    fn review(root: &Path) -> Review {
        let mut r = crate::session::app::tests::app(2).review;
        r.repo_root = root.to_path_buf();
        r.base = "b".into();
        r.head = "h".into();
        r.head_commit = "c".into();
        r
    }

    #[test]
    fn the_screens_parts_come_back_and_the_shared_ones_do_not() {
        let dir = tempfile::tempdir().unwrap();
        let mut kept = review(dir.path());
        kept.cursor = Some("u1".into());
        kept.units[0].decision = Decision::Accepted;
        kept.units[0].dive.note = "mine".into();
        kept.units[0].prep = Prep::Ready;
        kept.units[0].summary = Some("sums up".into());
        let answer = |text: &str| DiveResult {
            text: text.into(),
            sources: Vec::new(),
            proposal: None,
        };
        let results = &mut kept.units[0].dive.results;
        results.insert(DiveKind::Recommend, answer("advice"));
        results.insert(DiveKind::Fix, answer("fix"));
        kept.units[1].fingerprint = "other code".into();
        kept.units[1].prep = Prep::Ready;
        save(&kept).unwrap();

        let mut now = review(dir.path());
        now.units[0].prep = Prep::NotRequested;
        restore(&mut now);
        assert_eq!(now.cursor.as_deref(), Some("u1"));
        assert_eq!(now.units[0].summary.as_deref(), Some("sums up"));
        assert_eq!(now.units[0].prep, Prep::Ready);
        let results = &now.units[0].dive.results;
        assert_eq!(results.keys().collect::<Vec<_>>(), [&DiveKind::Recommend]);
        // The server's: never from here.
        assert_eq!(now.units[0].decision, Decision::Pending);
        assert_eq!(now.units[0].dive.note, "");
        assert_eq!(now.units[1].prep, Prep::Skipped);

        // The cursor alone, and the copy of another head of the repository.
        kept.cursor = Some("u0".into());
        save_cursor(&kept).unwrap();
        let mut later = review(dir.path());
        later.head_commit = "d".into();
        restore(&mut later);
        assert_eq!(later.cursor.as_deref(), Some("u0"));
    }
}
