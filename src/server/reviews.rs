//! An item's review, built with the engine the terminal uses: the change
//! is split into units and the levels are set at once. No model is asked
//! here (`server::prepare` decides when that runs). Also what a client
//! gets of a review: the wire types of [`crate::proto`].

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

use crate::approve::{self, Inline, Verdict};
use crate::config::Config;
use crate::fix::model as fix;
use crate::git::{self, Target};
use crate::pr::{self, PrWorktree};
use crate::proto::{self, Counts, ItemKey, PrRef, ReviewState, UnitState};
use crate::review::attention::{Level, assess_all};
use crate::review::model::{
    BranchNames, Decision, DiveKind, Marker, PrInfo, Prep, Review, Risk, Side, Unit, UnitKind,
};
use crate::review::{BuildOptions, build_review, store};

/// What an item's review is built from. Saved with the item.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Source {
    /// The worktree `dir` is in: its changes, or its branch since `base`
    /// (found when not given), as plain `teer` works it out.
    Repo { dir: PathBuf, base: Option<String> },
    /// The pull request at `url`, fetched into the clone `repo`.
    Pr { url: String, repo: Option<PathBuf> },
}

/// A review as built, and what the inbox shows of it.
pub struct Built {
    /// With the decisions and answers of the review before it.
    pub review: Review,
    /// The units whose code is not what the review before had.
    pub changed: Vec<String>,
    /// teer's checkout of the pull request, made by this build.
    pub checkout: Option<PrWorktree>,
    pub title: String,
    /// Where the code is read.
    pub root: PathBuf,
    pub branch: Option<String>,
    pub pr: Option<PrRef>,
}

/// The repository's main worktree, for a worktree of it.
fn main_repo(worktree: &Path) -> PathBuf {
    let out = git::command(worktree)
        .args(["rev-parse", "--path-format=absolute", "--git-common-dir"])
        .output();
    out.ok()
        .filter(|o| o.status.success())
        .map(|o| PathBuf::from(String::from_utf8_lossy(&o.stdout).trim()))
        .filter(|common| common.file_name().is_some_and(|n| n == ".git"))
        .and_then(|common| common.parent().map(Path::to_path_buf))
        .unwrap_or_else(|| worktree.to_path_buf())
}

/// The key of the item `source` is: its repository, worktree and branch,
/// or its pull request.
pub fn key(source: &Source) -> Result<ItemKey> {
    match source {
        Source::Repo { dir, .. } => {
            let worktree = git::repo_root(dir)?;
            Ok(ItemKey::Change {
                repo: main_repo(&worktree),
                branch: git::current_branch(&worktree),
                worktree,
            })
        }
        Source::Pr { url, .. } => {
            let info = pr::parse_url(url)?;
            Ok(ItemKey::Pr {
                host: info.host,
                owner: info.owner,
                repo: info.repo,
                number: info.number,
            })
        }
    }
}

/// `owner/repo#7`: what a pull request is called before its title is known.
pub fn pr_name(url: &str) -> String {
    match pr::parse_url(url) {
        Ok(i) => format!("{}/{}#{}", i.owner, i.repo, i.number),
        Err(_) => crate::util::sanitize(url),
    }
}

fn pr_ref(url: &str, info: &PrInfo) -> PrRef {
    PrRef {
        url: url.to_string(),
        owner: info.owner.clone(),
        repo: info.repo.clone(),
        number: info.number,
    }
}

/// Build the review of `source`. `old` is the review the server holds of
/// it, `held` teer's checkout of the pull request when it has one; with
/// no `old`, the saved review of the same change is the one before.
/// `None`: there is nothing to review (a clean tree on the default
/// branch). `clones` are repositories a pull request may belong to.
pub fn build(
    source: &Source,
    cfg: &Config,
    old: Option<&Review>,
    held: Option<&Path>,
    clones: &[PathBuf],
) -> Result<Option<Built>> {
    match source {
        Source::Repo { dir, base } => build_repo(dir, base.as_deref(), cfg, old),
        Source::Pr { url, repo } => {
            build_pr(url, repo.as_deref(), cfg, old, held, clones).map(Some)
        }
    }
}

fn build_repo(
    dir: &Path,
    base: Option<&str>,
    cfg: &Config,
    old: Option<&Review>,
) -> Result<Option<Built>> {
    let worktree = git::repo_root(dir)?;
    let target = git::detect(&worktree, base, || crate::start::pr_base_ref(&worktree))?;
    if matches!(target, Target::Nothing { .. }) {
        return Ok(None);
    }
    let opts = BuildOptions {
        base: target.base().map(String::from),
        languages: cfg.languages.clone(),
    };
    let mut review = build_review(&worktree, &opts)?;
    if review.files.is_empty() && review.skipped.is_empty() {
        return Ok(None);
    }
    if let Target::Branch { head, base } = &target {
        review.branch = Some(BranchNames {
            head: head.clone(),
            base: base.clone(),
        });
    }
    let saved;
    let old = match old {
        Some(o) => Some(o),
        None => {
            saved = store::load(
                &review.repo_root,
                None,
                &review.base,
                &review.head,
                &review.head_commit,
            )
            .or_else(|| store::load_latest(&review.repo_root, None));
            saved.as_ref()
        }
    };
    let changed = carry(&mut review, old);
    Ok(Some(Built {
        title: review.title(),
        root: worktree.clone(),
        branch: git::current_branch(&worktree),
        pr: None,
        changed,
        checkout: None,
        review,
    }))
}

/// Bring the decisions, notes and answers of `old` into `new` where the
/// code is the same. The units whose code is not what `old` had: all of
/// them without an `old`.
fn carry(new: &mut Review, old: Option<&Review>) -> Vec<String> {
    match old {
        Some(old) => {
            store::merge_previous(new, old);
            store::changed_units(new, old)
        }
        None => new.units.iter().map(|u| u.id.clone()).collect(),
    }
}

fn build_pr(
    url: &str,
    repo: Option<&Path>,
    cfg: &Config,
    old: Option<&Review>,
    held: Option<&Path>,
    clones: &[PathBuf],
) -> Result<Built> {
    let opts = BuildOptions {
        languages: cfg.languages.clone(),
        ..Default::default()
    };
    // The checkout is there: move it to the head the pull request has now.
    if let (Some(dir), Some(old)) = (held, old)
        && let Some(info) = &old.pr
    {
        let mut review = pr::refresh(dir, info, &opts)?;
        let changed = carry(&mut review, Some(old));
        return Ok(Built {
            title: review.title(),
            root: dir.to_path_buf(),
            branch: None,
            pr: review.pr.as_ref().map(|i| pr_ref(url, i)),
            changed,
            checkout: None,
            review,
        });
    }
    let info = pr::parse_url(url)?;
    let clone = match repo {
        Some(r) => r.to_path_buf(),
        None => clones
            .iter()
            .find(|c| pr::find_remote(c, &info).is_ok())
            .cloned()
            .with_context(|| {
                format!(
                    "teer knows no clone of {}/{}: open the pull request from inside one",
                    info.owner, info.repo
                )
            })?,
    };
    let before = store::load_latest(&clone, Some(&info));
    // Restores the saved review of the same pull request.
    let session = pr::prepare_with(&clone, url, &opts)?;
    let changed = match old.or(before.as_ref()) {
        Some(old) => store::changed_units(&session.review, old),
        None => session.review.units.iter().map(|u| u.id.clone()).collect(),
    };
    Ok(Built {
        title: session.review.title(),
        root: session.worktree.path().to_path_buf(),
        branch: None,
        pr: session.review.pr.as_ref().map(|i| pr_ref(url, i)),
        changed,
        review: session.review,
        checkout: Some(session.worktree),
    })
}

/// The saved file of a review as the server left it: when it was written,
/// and how long it is.
pub type Stamp = (std::time::SystemTime, u64);

/// The saved file of `review` as it is now; `None` when there is none.
pub fn stamp(review: &Review) -> Option<Stamp> {
    let path = store::review_path(
        &review.repo_root,
        review.pr.as_ref(),
        &review.base,
        &review.head,
        &review.head_commit,
    );
    let meta = std::fs::metadata(path).ok()?;
    Some((meta.modified().ok()?, meta.len()))
}

/// Take in what another teer (a plain `teer` in a terminal) saved of
/// `review` since the server left its file as `seen`: its decisions, notes,
/// undo history and fix rounds, where the code is the same. Whether it
/// saved anything.
pub fn reload(review: &mut Review, seen: &mut Option<Stamp>) -> bool {
    let now = stamp(review);
    if now.is_none() || now == *seen {
        return false;
    }
    let saved = store::load(
        &review.repo_root,
        review.pr.as_ref(),
        &review.base,
        &review.head,
        &review.head_commit,
    );
    let Some(saved) = saved else {
        return false;
    };
    take_newer(review, &saved);
    *seen = now;
    true
}

/// Bring `review` up to `newer`, a later state of the same review.
pub fn take_newer(review: &mut Review, newer: &Review) {
    review.flow = newer.flow.clone();
    store::merge_previous(review, newer);
}

/// A review to post on a pull request (`approve::post`).
#[derive(Debug)]
pub struct Post {
    pub pr: PrInfo,
    pub verdict: Verdict,
    pub body: String,
    pub inline: Vec<Inline>,
    /// The summary that goes when GitHub refuses the inline comments.
    pub flat_body: String,
}

/// The review of a pull request to post with `verdict`
/// ([`proto::Action::Finish`]): the user's comments on their lines, the
/// notes and suggested hunks of the units as [`approve::plan`] places
/// them. A comment whose line the PR diff does not show goes into the
/// summary.
pub fn post(review: &Review, comments: &[proto::Comment], verdict: Verdict) -> Result<Post> {
    let pr = (review.pr.as_ref())
        .context("this change is no pull request: send the comments to the agent, or commit")?;
    let n = pr.number;
    if verdict == Verdict::Approve && pr.is_approved() {
        bail!("You approved PR #{n} at this head already.");
    }
    // As clients list the units: most critical first.
    let levels = assess_all(review);
    let mut order: Vec<usize> = (0..review.units.len()).collect();
    order.sort_by_key(|&i| std::cmp::Reverse(levels[i].level));
    let says = !comments.is_empty()
        || !approve::collect_notes(review, &order).is_empty()
        || !approve::collect_suggestions(review, &order).is_empty();
    if verdict != Verdict::Approve && !says {
        bail!("there is nothing to post: write a comment with :TeerComment first");
    }
    let intro = approve::intro_for(review);
    let mut plan = approve::plan(review, &order, &intro, true);
    let room = approve::INLINE_MAX.saturating_sub(plan.inline.len());
    let (inline, listed) = approve::line_comments(review, comments, room);
    plan.inline.extend(inline);
    let all: Vec<String> = comments.iter().map(approve::comment_line).collect();
    Ok(Post {
        pr: pr.clone(),
        verdict,
        body: approve::with_lines(&plan.body, &listed),
        inline: plan.inline,
        flat_body: approve::with_lines(&approve::plan(review, &order, &intro, false).body, &all),
    })
}

fn level(l: Level) -> proto::Level {
    match l {
        Level::Same => proto::Level::Same,
        Level::Routine => proto::Level::Routine,
        Level::Look => proto::Level::Look,
        Level::Attention => proto::Level::Close,
    }
}

/// Each unit's level as it is shown, in the review's order.
fn levels(review: &Review) -> Vec<proto::Level> {
    assess_all(review)
        .iter()
        .zip(&review.units)
        .map(|(a, u)| level(a.level.shown(u.auto_accepted())))
        .collect()
}

/// What the inbox says of `review`: its units by decision, and the ones
/// that wait by level.
pub fn counts(review: &Review) -> Counts {
    let mut c = Counts {
        units: review.units.len() as u32,
        ..Counts::default()
    };
    for (u, l) in review.units.iter().zip(levels(review)) {
        match u.prep {
            Prep::Ready => c.described += 1,
            Prep::Skipped => c.skipped += 1,
            Prep::NotRequested | Prep::Pending | Prep::Unavailable => {}
        }
        match (u.decision, l) {
            (Decision::Accepted, _) => c.accepted += 1,
            (Decision::Investigate, _) => c.flagged += 1,
            (Decision::Pending, proto::Level::Close) => c.close += 1,
            (Decision::Pending, proto::Level::Look) => c.look += 1,
            (Decision::Pending, _) => c.routine += 1,
        }
    }
    c
}

fn lines(r: crate::review::model::Range) -> proto::Lines {
    proto::Lines {
        start: r.start,
        end: r.end,
    }
}

fn unit(review: &Review, u: &Unit, level: proto::Level) -> UnitState {
    let flow = &review.flow;
    let has = |ids: &[String]| ids.contains(&u.id);
    let fix = if flow.fixing && has(&flow.sent) {
        Some(proto::Fix::Sent)
    } else if has(&flow.not_fixed) {
        Some(proto::Fix::NotFixed)
    } else if has(&flow.fixed) {
        Some(proto::Fix::Fixed)
    } else {
        None
    };
    let proposal = (u.dive.results.get(&DiveKind::Fix))
        .and_then(|r| r.proposal.as_ref())
        .map(|p| proto::ProposalState {
            summary: p.summary.clone(),
            hunks: p
                .hunks
                .iter()
                .map(|h| proto::Hunk {
                    file: h.file.clone(),
                    lines: lines(h.lines),
                    old: h.old.clone(),
                    new: h.new.clone(),
                    why: h.why.clone(),
                    state: match h.state {
                        fix::HunkState::Proposed => proto::HunkState::Proposed,
                        fix::HunkState::Applied => proto::HunkState::Applied,
                        fix::HunkState::Suggested => proto::HunkState::Suggested,
                    },
                })
                .collect(),
        });
    UnitState {
        id: u.id.clone(),
        file: u.file.clone(),
        symbol: u.symbol.clone(),
        kind: match u.kind {
            UnitKind::Function => "function",
            UnitKind::Method => "method",
            UnitKind::Class => "class",
            UnitKind::Module => "module",
            UnitKind::File => "file",
        }
        .into(),
        status: u.status_word().into(),
        old_range: u.old_range.map(lines),
        new_range: u.new_range.map(lines),
        level,
        reasons: u.reasons.clone(),
        decision: match u.decision {
            Decision::Pending => proto::Decision::Pending,
            Decision::Accepted => proto::Decision::Accepted,
            Decision::Investigate => proto::Decision::Flagged,
        },
        auto_accepted: u.auto_accepted(),
        summary: u.summary.clone(),
        explain: u.explain.clone(),
        // Each box the code shows, in the order `Review::mark_useful`
        // counts them.
        findings: crate::review::comments::comments(u)
            .into_iter()
            .map(|c| proto::Finding {
                source: c.source.word().into(),
                statement: c.text.join("\n"),
                marker: match c.marker {
                    Some(Marker::Added) => "added",
                    Some(Marker::Changed) => "changed",
                    Some(Marker::Removed) => "removed",
                    None => "",
                }
                .into(),
                risk: match c.risk {
                    Some(Risk::High) => proto::Risk::High,
                    Some(Risk::Medium) => proto::Risk::Medium,
                    Some(Risk::Low) | None => proto::Risk::Low,
                },
                lines: c
                    .evidence
                    .iter()
                    .map(|e| proto::LineRef {
                        side: match e.side {
                            Side::Old => proto::Side::Old,
                            Side::New => proto::Side::New,
                        },
                        line: e.line,
                    })
                    .collect(),
                useful: c.useful,
            })
            .collect(),
        note: (!u.dive.note.trim().is_empty()).then(|| proto::Note {
            text: u.dive.note.clone(),
            stale: u.note_is_stale(),
        }),
        proposal,
        prep: match u.prep {
            Prep::NotRequested => proto::Prep::NotRequested,
            Prep::Pending => proto::Prep::Pending,
            Prep::Ready => proto::Prep::Ready,
            Prep::Unavailable => proto::Prep::Unavailable,
            Prep::Skipped => proto::Prep::Skipped,
        },
        fix,
        changed: changed_lines(review, u),
        test: crate::units::whole::is_test_unit(&u.file, &u.symbol),
    }
}

/// The new file's lines the change added or changed inside `u`, as runs;
/// for a change that only removed lines, the line after the first removal.
fn changed_lines(review: &Review, u: &Unit) -> Vec<proto::Lines> {
    use crate::review::diff::{self, Kind};
    let rows = diff::rows_around(review, u, &[], true, None).0;
    let mut runs: Vec<proto::Lines> = Vec::new();
    for line in (rows.iter())
        .filter(|r| r.kind == Kind::Added)
        .filter_map(|r| r.line)
    {
        match runs.last_mut() {
            Some(run) if run.end + 1 == line => run.end = line,
            _ => runs.push(proto::Lines {
                start: line,
                end: line,
            }),
        }
    }
    if runs.is_empty()
        && let Some(line) = diff::first_change(review, u)
    {
        runs.push(proto::Lines {
            start: line,
            end: line,
        });
    }
    runs
}

/// `review` as clients get it: its units most critical first. `revision`
/// is the number of its last change.
pub fn wire(
    item: &str,
    review: &Review,
    comments: &[proto::Comment],
    revision: u64,
) -> ReviewState {
    let mut units: Vec<UnitState> = review
        .units
        .iter()
        .zip(levels(review))
        .map(|(u, l)| unit(review, u, l))
        .collect();
    units.sort_by_key(|u| std::cmp::Reverse(u.level));
    ReviewState {
        item: item.to_string(),
        root: review.repo_root.clone(),
        base: review.base.clone(),
        head: review.head.clone(),
        title: review.title(),
        units,
        revision,
        comments: comments.to_vec(),
    }
}
