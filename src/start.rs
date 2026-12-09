//! Starting a review, whatever front end shows it: what to review (the
//! repository's changes, its branch, a pull request), the agent that
//! prepares it, and the session it works in.

use std::path::Path;
use std::sync::Arc;

use anyhow::{Context, Result};

use crate::agent::claude::{ClaudeAdapter, is_installed};
use crate::agent::codex::CodexAdapter;
use crate::agent::{AgentAdapter, SessionInfo};
use crate::config::{Config, Provider, Role};
use crate::git;
use crate::review::model::{Review, SessionRef};
use crate::review::prepare;
use crate::util::sanitize;

pub struct Agent {
    pub adapter: Arc<dyn AgentAdapter>,
    pub sessions: Vec<SessionInfo>,
    /// The provider it is: the configured one, or the one found.
    pub provider: Provider,
}

/// Find the agent `cfg` names, and its sessions for this repo (Claude
/// Code's only); with none set up, the first agent CLI on the PATH, as teer
/// did before it asked. `Err` explains why there is no agent, for the user.
/// `untrusted` is for code from a pull request: the agent loads none of the
/// repo's own instructions and every prompt says the code is untrusted data.
pub fn discover_agent(
    repo: &Path,
    untrusted: bool,
    cfg: &Config,
) -> std::result::Result<Agent, String> {
    // A CLI found here is known to be installed.
    let (provider, found) = match cfg.provider {
        Some(p) => (p, false),
        None => detect_provider().map_or((Provider::Claude, false), |p| (p, true)),
    };
    let cfg = &Config {
        provider: Some(provider),
        ..cfg.clone()
    };
    let installed = |bin: &str| found || is_installed(bin);
    let model = |role| cfg.model(role).map_err(|e| format!("{e:#}"));
    let prepare = model(Role::Fast)?;
    let missing = |what: &str, url: &str| {
        format!(
            "{what} isn't on your PATH. Install it ({url}), pick another agent with `teer setup`, \
or run with --no-agent to review without change statements."
        )
    };
    let (adapter, sessions): (Arc<dyn AgentAdapter>, _) = match provider {
        Provider::Claude => {
            let adapter = ClaudeAdapter {
                untrusted,
                prepare,
                ..ClaudeAdapter::default()
            };
            if !installed(&adapter.bin) {
                return Err(missing(
                    "Claude Code ('claude')",
                    "https://claude.com/claude-code",
                ));
            }
            let sessions = adapter
                .list_sessions(repo)
                .map_err(|e| format!("couldn't list Claude Code sessions: {e:#}"))?;
            (Arc::new(adapter), sessions)
        }
        Provider::Codex => {
            let adapter = CodexAdapter {
                untrusted,
                prepare,
                ..CodexAdapter::default()
            };
            if !installed(&adapter.bin) {
                return Err(missing(
                    "Codex ('codex')",
                    "https://developers.openai.com/codex",
                ));
            }
            (Arc::new(adapter), Vec::new())
        }
    };
    // Whatever model answers, in Simplified Technical English.
    let adapter: Arc<dyn AgentAdapter> = Arc::new(crate::agent::ste::Ste(adapter));
    let adapter: Arc<dyn AgentAdapter> = if untrusted {
        Arc::new(crate::pr::UntrustedCode(adapter))
    } else {
        adapter
    };
    Ok(Agent {
        adapter,
        sessions,
        provider,
    })
}

/// The first agent CLI on the PATH: Claude Code, then Codex.
pub fn detect_provider() -> Option<Provider> {
    [Provider::Claude, Provider::Codex]
        .into_iter()
        .find(|p| is_installed(p.program()))
}

/// Resolve `--session <id>` (a prefix is enough) against the known sessions.
pub fn session_by_id(id: &str, sessions: &[SessionInfo], repo: &Path) -> SessionRef {
    sessions
        .iter()
        .find(|s| s.id == id)
        .or_else(|| sessions.iter().find(|s| s.id.starts_with(id)))
        .map(|s| s.to_ref())
        .unwrap_or_else(|| SessionRef {
            agent: Provider::Claude.name().into(),
            id: id.into(),
            cwd: repo.to_path_buf(),
        })
}

/// Prepare every unit that still needs the agent, waiting for all of them.
pub async fn prepare_all(
    review: &mut Review,
    adapter: Arc<dyn AgentAdapter>,
    session: SessionRef,
    concurrency: usize,
) {
    let todo = review.to_prepare(None);
    if todo.is_empty() {
        return;
    }
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let task = tokio::spawn(prepare::prepare(
        adapter,
        session,
        todo,
        concurrency,
        Arc::new(review.brief()),
        tx,
    ));
    let mut dropped = 0;
    while let Some(ev) = rx.recv().await {
        if let prepare::PrepareEvent::Ready { dropped: d, .. } = &ev {
            dropped += d.len();
        }
        review.apply(ev);
    }
    let _ = task.await;
    if dropped > 0 {
        eprintln!(
            "teer: dropped {dropped} claim(s) without valid evidence (see {})",
            crate::log::path().display()
        );
    }
}

/// What plain `teer` prints when there is nothing to review: a clean tree
/// on the default branch (`on`), or on a detached HEAD the base has.
pub fn nothing_to_review(on: &str) -> String {
    format!(
        "Nothing to review: no changes, and you're on {}.",
        sanitize(on)
    )
}

/// The URL of the pull request `input` names: its URL, or its number in the
/// repository behind this clone's GitHub remote.
pub fn pr_url(cwd: &Path, input: &str) -> Result<String> {
    match crate::pr::parse_target(input)? {
        crate::pr::Target::Url(url) => Ok(url),
        crate::pr::Target::Number(n) => {
            let repo = git::repo_root(cwd)
                .with_context(|| format!("teer {n} must run inside a clone of the repository"))?;
            crate::pr::url_of_number(&repo, n)
        }
    }
}

/// The base of the current branch's pull request as a ref of this clone:
/// the branch on the remote gh uses (`origin/main`), else the local branch.
/// `None` when gh doesn't say within [`crate::gh::BASE_TIMEOUT`] or names
/// a branch this clone doesn't have.
pub fn pr_base_ref(repo: &Path) -> Option<String> {
    let name = crate::gh::pr_base(&crate::gh::program(), repo, crate::gh::BASE_TIMEOUT)?;
    if !crate::pr::valid_branch_name(&name) {
        return None;
    }
    let remote = crate::pr::target_repo(repo).ok().map(|r| r.remote);
    remote
        .map(|r| format!("{r}/{name}"))
        .into_iter()
        .chain([name])
        .find(|r| git::commit_of(repo, r).is_some())
}
