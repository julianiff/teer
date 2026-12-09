//! When the model part of prepare runs for an item. The split into units
//! and the levels are there when the item arrives
//! (`server::reviews`); the model's statements cost money, so they wait:
//! with `[prepare] when = "quiet"` until the change stayed the same for
//! `fix_loop.quiet_seconds`, with `"open"` until a client opens the item
//! ([`super::Change::Opened`]). An item a client opens is prepared at
//! once in both.
//!
//! It runs `review::prepare` on the item's review, as the terminal screen
//! does: the same prompts and batches, the units that need a close look
//! first, and only the units no answer is kept for (an answer stays with
//! a unit while its code is the same: `review::store::merge_previous`).
//! Each answer goes into the review as it comes
//! ([`ServerHandle::change`]), and [`ServerHandle::set_prepared`] says
//! how far the item is: `Running`, then `Ready` or `Failed`.
//!
//! What keeps the cost down: no model without `provider` in the config
//! (`teer setup`), one run per item, `concurrency` model calls at a time
//! over all items, no run for an item whose units are all routine until
//! a client opens it, and a run for code that changed since is stopped.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use anyhow::Result;
use async_trait::async_trait;
use serde_json::Value;
use tokio::sync::{Semaphore, broadcast, mpsc};

use super::{Change, ServerHandle};
use crate::agent::{AgentAdapter, SessionInfo};
use crate::config::{Config, PrepareWhen};
use crate::git::ChangedFile;
use crate::proto::{Prepared, Turn};
use crate::review::attention::{Level, assess_all};
use crate::review::intent::Brief;
use crate::review::model::{Prep, Review, SessionRef, Unit};
use crate::review::prepare::{PrepareEvent, prepare};
use crate::util::hash_hex;

/// Start preparing items as the config says. Called once when the server
/// starts; the task ends with [`ServerHandle::stopped`].
pub fn spawn(handle: ServerHandle) {
    // The model costs money: only the agent the user set up is asked.
    if handle.config().provider.is_none() {
        handle.log("prepare: no agent is set up (teer setup), no model describes the items");
        return;
    }
    // From here on, so no change before the task runs is missed.
    let changes = handle.subscribe();
    tokio::spawn(async move {
        let mut all = Prepare::new(handle.clone());
        tokio::select! {
            () = handle.stopped() => {}
            () = all.follow(changes) => {}
        }
        // `all` goes here, and each run with it.
    });
}

/// An agent whose calls wait for one of `calls`: the limit over all items.
struct Limited {
    inner: Arc<dyn AgentAdapter>,
    calls: Arc<Semaphore>,
}

#[async_trait]
impl AgentAdapter for Limited {
    fn list_sessions(&self, repo: &Path) -> Result<Vec<SessionInfo>> {
        self.inner.list_sessions(repo)
    }

    async fn ask_structured(&self, s: &SessionRef, prompt: &str, schema: &Value) -> Result<Value> {
        let _call = self.calls.acquire().await?;
        self.inner.ask_structured(s, prompt, schema).await
    }

    async fn ask_prepare(&self, s: &SessionRef, prompt: &str, schema: &Value) -> Result<Value> {
        let _call = self.calls.acquire().await?;
        self.inner.ask_prepare(s, prompt, schema).await
    }
}

/// The code of a review's units as one word: the same word, the same code.
fn code_of(review: &Review) -> String {
    let parts: Vec<&[u8]> = (review.units.iter())
        .flat_map(|u| [u.id.as_bytes(), u.fingerprint.as_bytes()])
        .collect();
    hash_hex(&parts)
}

/// What one run asks.
struct Plan {
    /// The units to ask, the most critical level first.
    stages: Vec<Vec<(Unit, ChangedFile)>>,
    /// The units an answer is kept for: their code did not change.
    kept: usize,
    /// A unit to ask is above routine.
    above_routine: bool,
    brief: Arc<Brief>,
    session: SessionRef,
    root: PathBuf,
    /// The code is a pull request's.
    untrusted: bool,
}

impl Plan {
    fn asked(&self) -> usize {
        self.stages.iter().map(Vec::len).sum()
    }
}

/// What to ask about `review`: each unit with no answer for its code, by
/// level. Of a large review (`large_review`) only the units that need a
/// close look, as the terminal screen asks when it opens one.
fn plan(review: &Review, cfg: &Config) -> Plan {
    let levels: HashMap<&str, Level> = (review.units.iter())
        .zip(assess_all(review))
        .map(|(u, a)| (u.id.as_str(), a.level))
        .collect();
    let large = review.units.len() > cfg.large_review;
    let mut stages: Vec<Vec<(Unit, ChangedFile)>> = vec![Vec::new(), Vec::new(), Vec::new()];
    for (u, f) in review.to_prepare(None) {
        let stage = match levels.get(u.id.as_str()) {
            Some(Level::Attention) => 0,
            Some(Level::Look) => 1,
            _ => 2,
        };
        if stage == 0 || !large {
            stages[stage].push((u, f));
        }
    }
    let above_routine = !(stages[0].is_empty() && stages[1].is_empty());
    stages.retain(|s| !s.is_empty());
    let root = review.repo_root.clone();
    Plan {
        stages,
        kept: (review.units.iter())
            .filter(|u| u.needs_agent() && matches!(u.prep, Prep::Ready | Prep::Unavailable))
            .count(),
        above_routine,
        brief: Arc::new(review.brief()),
        session: (review.agent_session.clone())
            .unwrap_or_else(|| SessionRef::fresh(cfg.provider().name(), root.clone())),
        root,
        untrusted: review.pr.is_some(),
    }
}

/// How often one run asks. An event on the same code builds the review
/// again while the run goes on, and an answer that comes in just then is
/// not in the review the server keeps: the second round asks for those.
const ROUNDS: usize = 2;

/// Ask the model about the units of `item` that have no answer and put
/// each answer into the review as it comes. `open`: a client looks at the
/// item, so it is described though all of it is routine.
async fn run(handle: &ServerHandle, item: &str, open: bool, calls: Arc<Semaphore>) -> Result<()> {
    let Some(now) = handle.item(item) else {
        return Ok(());
    };
    // No review to describe, or the agent works on it now.
    if now.problem.is_some() || now.turn == Turn::Theirs {
        return Ok(());
    }
    // The item's own: its repository can have a table in the config.
    let cfg = handle.config_for(item);
    let plan = handle.read(item, |r| plan(r, &cfg)).await?;
    let asked = plan.asked();
    if asked == 0 {
        // Described before (a saved review, a server that stopped).
        if plan.kept > 0 && matches!(now.prepared, Prepared::Levels | Prepared::Running) {
            handle.set_prepared(item, Prepared::Ready)?;
        }
        return Ok(());
    }
    if !plan.above_routine && !open {
        handle.log(&format!(
            "prepare {item}: not asked, routine units only ({asked})"
        ));
        return Ok(());
    }
    let agent = {
        let (root, untrusted, cfg) = (plan.root.clone(), plan.untrusted, cfg.clone());
        tokio::task::spawn_blocking(move || crate::start::discover_agent(&root, untrusted, &cfg))
            .await?
    };
    let agent = match agent {
        Ok(a) => a,
        Err(why) => {
            handle.log(&format!("prepare {item}: not asked: {why}"));
            return Ok(());
        }
    };
    let adapter: Arc<dyn AgentAdapter> = Arc::new(Limited {
        inner: agent.adapter,
        calls,
    });
    let begun = Instant::now();
    let kept = plan.kept;
    handle.set_prepared(item, Prepared::Running)?;
    let described = async {
        let (mut asked, mut failed, mut plan) = (0, 0, plan);
        for _ in 0..ROUNDS {
            asked += plan.asked();
            failed += describe(handle, item, &plan, adapter.clone(), cfg.concurrency).await?;
            plan = handle.read(item, |r| self::plan(r, &cfg)).await?;
            if plan.asked() == 0 {
                break;
            }
        }
        anyhow::Ok((asked, failed))
    };
    let (asked, failed) = match described.await {
        Ok(counts) => counts,
        Err(e) => {
            // The item may be gone: then there is nothing to mark.
            let _ = handle.set_prepared(item, Prepared::Failed);
            return Err(e);
        }
    };
    handle.log(&format!(
        "prepare {item}: units asked {asked}, without an answer {failed}, kept by fingerprint {kept}, {:.1} s",
        begun.elapsed().as_secs_f64()
    ));
    let state = if failed == asked {
        Prepared::Failed
    } else {
        Prepared::Ready
    };
    handle.set_prepared(item, state)
}

/// Run the plan's stages one after the other. How many units got no
/// answer.
async fn describe(
    handle: &ServerHandle,
    item: &str,
    plan: &Plan,
    adapter: Arc<dyn AgentAdapter>,
    concurrency: usize,
) -> Result<usize> {
    // Clients count from this how far the run is.
    handle
        .change(item, |review| {
            for (u, _) in plan.stages.iter().flatten() {
                if let Some(u) = review.unit_as_asked(&u.id, &u.fingerprint) {
                    u.prep = Prep::Pending;
                }
            }
        })
        .await?;
    let mut failed = 0;
    for units in &plan.stages {
        let (tx, mut rx) = mpsc::unbounded_channel();
        // Not a task of its own: when this run is stopped, so are its calls.
        let ask = prepare(
            adapter.clone(),
            plan.session.clone(),
            units.clone(),
            concurrency,
            plan.brief.clone(),
            tx,
        );
        let take = async {
            let mut failed = 0;
            while let Some(first) = rx.recv().await {
                // What a request answered goes to the clients as one change.
                let mut answers = vec![first];
                while let Ok(more) = rx.try_recv() {
                    answers.push(more);
                }
                failed += (answers.iter())
                    .filter(|a| matches!(a, PrepareEvent::Failed { .. }))
                    .count();
                handle
                    .change(item, |review| {
                        for answer in answers {
                            review.apply(answer);
                        }
                    })
                    .await?;
            }
            anyhow::Ok(failed)
        };
        let ((), taken) = tokio::join!(ask, take);
        failed += taken?;
    }
    Ok(failed)
}

/// The run of one item: its wait, then the model. Dropped, it stops.
struct Job {
    /// [`code_of`] the review it is for; empty when not read yet.
    code: String,
    /// The wait is over.
    started: Arc<AtomicBool>,
    task: tokio::task::JoinHandle<()>,
}

impl Job {
    /// The model is asked now.
    fn runs(&self) -> bool {
        self.started.load(Ordering::Relaxed) && !self.task.is_finished()
    }
}

impl Drop for Job {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// Every item's run, and what tells an event from another change.
struct Prepare {
    handle: ServerHandle,
    /// The model calls that may run at a time, over all items.
    calls: Arc<Semaphore>,
    /// Each item's `updated_at` as last seen: an event moves it.
    seen: HashMap<String, chrono::DateTime<chrono::Utc>>,
    /// The items a client opened since the server started.
    opened: HashSet<String>,
    /// At most one per item.
    jobs: HashMap<String, Job>,
}

impl Prepare {
    fn new(handle: ServerHandle) -> Prepare {
        let calls = Arc::new(Semaphore::new(handle.config().concurrency.max(1)));
        Prepare {
            handle,
            calls,
            seen: HashMap::new(),
            opened: HashSet::new(),
            jobs: HashMap::new(),
        }
    }

    /// Item `item` is described when its change is quiet, and how long
    /// that is: `[prepare] when` and `[fix_loop] quiet_seconds` as the
    /// item's repository has them ([`ServerHandle::config_for`]).
    fn quiet(&self, item: &str) -> (bool, Duration) {
        let cfg = self.handle.config_for(item);
        (cfg.prepare.when == PrepareWhen::Quiet, cfg.fix_loop.quiet())
    }

    /// Begin the item's run after `wait`, in place of the one it has.
    fn begin(&mut self, item: &str, code: String, wait: Duration) {
        let started = Arc::new(AtomicBool::new(false));
        let task = {
            let (handle, calls, started) =
                (self.handle.clone(), self.calls.clone(), started.clone());
            let (item, open) = (item.to_string(), self.opened.contains(item));
            tokio::spawn(async move {
                tokio::time::sleep(wait).await;
                started.store(true, Ordering::Relaxed);
                if let Err(e) = run(&handle, &item, open, calls).await {
                    handle.log(&format!("prepare {item}: {e:#}"));
                }
            })
        };
        let job = Job {
            code,
            started,
            task,
        };
        self.jobs.insert(item.to_string(), job);
    }

    /// The item is new or changed. When an event did it (its `updated_at`
    /// moved), the wait for quiet begins again; a run for other code stops.
    async fn changed(&mut self, item: &str) {
        let Some(now) = self.handle.item(item) else {
            return;
        };
        if self.seen.insert(item.to_string(), now.updated_at) == Some(now.updated_at) {
            return;
        }
        let (quiet, wait) = self.quiet(item);
        if !(quiet || self.opened.contains(item)) || now.problem.is_some() {
            return;
        }
        let Ok(code) = self.handle.read(item, code_of).await else {
            return;
        };
        // A run on the same code goes on: its answers still hold.
        if (self.jobs.get(item)).is_some_and(|j| j.code == code && j.runs()) {
            return;
        }
        self.begin(item, code, wait);
    }

    /// A client opened the item: describe it now.
    fn opened(&mut self, item: &str) {
        self.opened.insert(item.to_string());
        if !self.jobs.get(item).is_some_and(Job::runs) {
            self.begin(item, String::new(), Duration::ZERO);
        }
    }

    fn removed(&mut self, item: &str) {
        self.jobs.remove(item);
        self.seen.remove(item);
        self.opened.remove(item);
    }

    /// Every item again, after changes were missed.
    async fn all_changed(&mut self) {
        let items = self.handle.items();
        let gone: Vec<String> = (self.seen.keys())
            .filter(|id| !items.iter().any(|i| &i.id == *id))
            .cloned()
            .collect();
        for id in gone {
            self.removed(&id);
        }
        for i in items {
            self.changed(&i.id).await;
        }
    }

    /// Follow the server's changes until it stops.
    async fn follow(&mut self, mut changes: broadcast::Receiver<Change>) {
        // What a server before this one left not described.
        for i in self.handle.items() {
            self.seen.insert(i.id.clone(), i.updated_at);
            let waits = i.prepared != Prepared::Ready && i.problem.is_none();
            let (quiet, wait) = self.quiet(&i.id);
            if quiet && waits {
                self.begin(&i.id, String::new(), wait);
            }
        }
        loop {
            match changes.recv().await {
                Ok(Change::Item(id)) => self.changed(&id).await,
                Ok(Change::Opened(id)) => self.opened(&id),
                Ok(Change::Removed(id)) => self.removed(&id),
                Ok(
                    Change::Review(_) | Change::Prepared(_) | Change::Turn(_) | Change::Closed(_),
                ) => {}
                Err(broadcast::error::RecvError::Lagged(_)) => self.all_changed().await,
                Err(broadcast::error::RecvError::Closed) => return,
            }
        }
    }
}
