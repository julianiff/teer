//! What there is to review in one repository, for a picker (`:Teer` in
//! Neovim): the pull requests that ask for the user's review (`teer prs`)
//! and the local changes (`teer changes`): each worktree of the
//! repository with uncommitted files, or on a branch its base does not
//! have. Nothing here talks to the teer server, and nothing is kept: each
//! call asks `gh` and `git` again.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde::Serialize;

use crate::git::{self, Target};
use crate::review::intent::clean_line;
use crate::util::sanitize;

/// A pull request that asks for the user's review.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Pr {
    pub number: u32,
    pub title: String,
    pub url: String,
    pub author: String,
    pub branch: String,
    /// As GitHub says it (`2026-12-07T10:00:00Z`).
    pub updated_at: String,
    pub draft: bool,
}

/// The rows of `gh pr list --json …`. `Err` says what is wrong with the
/// output.
pub fn parse_prs(out: &str) -> Result<Vec<Pr>> {
    let rows: Vec<serde_json::Value> =
        serde_json::from_str(out).context("gh printed no list of pull requests")?;
    let text = |v: &serde_json::Value| clean_line(v.as_str().unwrap_or(""), 200);
    Ok(rows
        .iter()
        .filter_map(|r| {
            let number = u32::try_from(r["number"].as_u64()?).ok()?;
            let url = text(&r["url"]);
            // The URL is opened later: only one teer can read.
            crate::pr::parse_url(&url).ok()?;
            Some(Pr {
                number,
                title: text(&r["title"]),
                url,
                author: text(&r["author"]["login"]),
                branch: text(&r["headRefName"]),
                updated_at: text(&r["updatedAt"]),
                draft: r["isDraft"].as_bool().unwrap_or(false),
            })
        })
        .collect())
}

/// The open pull requests of the repository `dir` is in that ask for the
/// user's review, as `gh` lists them (the newest first).
pub async fn prs(dir: &Path) -> Result<Vec<Pr>> {
    let repo = git::repo_root(dir)?;
    let args = [
        "pr",
        "list",
        "--state",
        "open",
        "--search",
        "review-requested:@me",
        "--limit",
        "50",
        "--json",
        "number,title,url,author,headRefName,updatedAt,isDraft",
    ];
    let out = (crate::gh::run(&crate::gh::program(), &repo, &args, None).await)
        .map_err(|e| anyhow::anyhow!("{e}"))?;
    if !out.ok {
        let why = crate::approve::tidy_output(&out.stderr);
        bail!("gh could not list the pull requests: {why}");
    }
    parse_prs(&out.stdout)
}

/// A local change: a worktree of the repository with something to review.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Change {
    /// The worktree.
    pub path: PathBuf,
    /// Its folder's name.
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    /// `uncommitted` (the files against HEAD) or `branch` (the branch
    /// since `base`).
    pub kind: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub base: Option<String>,
    /// The files that changed.
    pub files: u32,
    /// The picker was opened in this worktree.
    pub current: bool,
    /// The agent session that runs in it (`Claude Code`), when one does.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
}

/// The worktrees of the repository `repo` is in, as `git worktree list`
/// names them; a bare one is left out.
fn worktrees(repo: &Path) -> Vec<PathBuf> {
    let out = git::command(repo)
        .args(["worktree", "list", "--porcelain", "-z"])
        .output();
    let Ok(out) = out else {
        return Vec::new();
    };
    let text = String::from_utf8_lossy(&out.stdout);
    let mut found = Vec::new();
    // Each worktree: its fields, then an empty one.
    let mut path: Option<PathBuf> = None;
    for field in text.split('\0') {
        if let Some(p) = field.strip_prefix("worktree ") {
            path = Some(PathBuf::from(p));
        } else if field == "bare" || field.starts_with("prunable") {
            path = None;
        } else if field.is_empty()
            && let Some(p) = path.take()
        {
            found.push(p);
        }
    }
    found
}

/// The files `git status` names in `worktree`.
fn uncommitted(worktree: &Path) -> u32 {
    let out = git::command(worktree)
        .args(["status", "--porcelain", "-z", "--untracked-files=normal"])
        .output();
    out.map_or(0, |o| {
        // A rename has a second path with no state before it.
        (o.stdout.split(|b| *b == 0))
            .filter(|e| e.len() > 3 && e[2] == b' ')
            .count() as u32
    })
}

/// The agent sessions that run in worktree `root` itself, not in a
/// worktree nested in it: the one that was active last comes first.
pub fn sessions_in(root: &Path) -> Vec<crate::send::Target> {
    let dirs = crate::send::Dirs::from_env();
    let root = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
    (crate::send::list(&dirs, &root).into_iter())
        .filter(|s| {
            git::repo_root(&s.cwd)
                .ok()
                .and_then(|r| r.canonicalize().ok())
                .is_none_or(|r| r == root)
        })
        .collect()
}

/// The local changes of the repository `dir` is in: the worktree of `dir`
/// first, then the others by name. teer's own checkouts of pull requests
/// are no local change.
pub fn changes(dir: &Path) -> Result<Vec<Change>> {
    let here = git::repo_root(dir)?;
    let here = here.canonicalize().unwrap_or(here);
    let own = crate::pr::worktrees_root();
    let own = own.canonicalize().unwrap_or(own);
    let mut found = Vec::new();
    for path in worktrees(&here) {
        let path = path.canonicalize().unwrap_or(path);
        if path.starts_with(&own) || !path.is_dir() {
            continue;
        }
        // The base of a pull request is not asked here: one `gh` call for
        // each worktree is too slow for a list.
        let (kind, base, files) = match git::detect(&path, None, || None) {
            Ok(Target::Worktree) => ("uncommitted", None, uncommitted(&path)),
            Ok(Target::Branch { base, .. }) => {
                let files = git::diff_size(&path, &base, "HEAD").map_or(0, |s| s.2);
                ("branch", Some(sanitize(&base)), files)
            }
            Ok(Target::Nothing { .. }) | Err(_) => continue,
        };
        let name = (path.file_name())
            .map(|n| sanitize(&n.to_string_lossy()))
            .unwrap_or_default();
        found.push(Change {
            name,
            branch: git::current_branch(&path).map(|b| sanitize(&b)),
            kind,
            base,
            files,
            current: path == here,
            agent: sessions_in(&path)
                .first()
                .map(|s| s.agent.title().to_string()),
            path,
        });
    }
    found.sort_by(|a, b| (!a.current, &a.name).cmp(&(!b.current, &b.name)));
    Ok(found)
}

/// One row of `teer prs`.
pub fn pr_row(p: &Pr) -> String {
    let draft = if p.draft { " (draft)" } else { "" };
    format!(
        "#{:<5} {}{draft}  {}  {}",
        p.number, p.title, p.author, p.branch
    )
}

/// One row of `teer changes`.
pub fn change_row(c: &Change) -> String {
    let files = format!("{} file{}", c.files, if c.files == 1 { "" } else { "s" });
    let what = match (&c.base, c.kind) {
        (Some(base), _) => format!("branch since {base}, {files}"),
        (None, _) => format!("uncommitted, {files}"),
    };
    let agent = c
        .agent
        .as_ref()
        .map_or(String::new(), |a| format!("  {a} runs here"));
    format!(
        "{}  {}  {what}{agent}",
        c.name,
        c.branch.as_deref().unwrap_or("(no branch)")
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_rows_of_gh_become_pull_requests() {
        let out = r#"[
            {"number": 7, "title": "Add \u001b[31mpay", "url": "https://github.com/o/r/pull/7",
             "author": {"login": "ana"}, "headRefName": "feat/pay",
             "updatedAt": "2026-12-07T10:00:00Z", "isDraft": true},
            {"number": 8, "title": "no url", "url": "not a url"},
            {"title": "no number", "url": "https://github.com/o/r/pull/9"}
        ]"#;
        let prs = parse_prs(out).unwrap();
        assert_eq!(prs.len(), 1);
        let p = &prs[0];
        assert_eq!((p.number, p.title.as_str()), (7, "Add pay"));
        assert_eq!((p.author.as_str(), p.branch.as_str()), ("ana", "feat/pay"));
        assert!(p.draft);
        assert_eq!(pr_row(p), "#7     Add pay (draft)  ana  feat/pay");
        assert!(parse_prs("gh: not logged in").is_err());
    }
}
