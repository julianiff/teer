//! The tree watch: the net under the agent hooks. For each working tree
//! with an item, see when its files changed and then stayed the same for
//! `fix_loop.quiet_seconds` (`crate::watch::Quiet` has the rule), and
//! emit [`Event::TreeQuiet`] for it. An agent with no hook gets its item
//! brought up to date this way.
//!
//! One task per working tree, however many items it has (one per branch).
//! A look is `crate::watch::snapshot`: `git status`, so ignored files and
//! git's own files don't count. A look starts git, which is too much to
//! do all day for each tree, so while nothing changed the task only asks
//! a [`Glance`] (file stats, no process) every `crate::watch::idle`
//! (5 seconds with the default config) and looks when that says the
//! files may have changed, or after [`NET`]. In a tree so large that the
//! stats take long, the glances come further apart (`SHARE`). Once
//! something changed, the looks come `crate::watch::every` apart
//! (1 second) until the tree is quiet. A pull request's item has no
//! watch: its code is teer's own checkout.

use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use tokio::sync::broadcast::error::RecvError;
use tokio::sync::watch as signal;
use tokio::task::JoinHandle;

use super::{Change, ServerHandle};
use crate::proto::{Event, Item, ItemKey, Turn};
use crate::watch::{Glance, NET, Quiet, every, idle, snapshot};

/// Start the watch. Called once when the server starts; the task ends
/// with [`ServerHandle::stopped`], and each tree's task with it.
pub fn spawn(handle: ServerHandle) {
    // Before the items are read, so no change between the two is lost.
    let mut changes = handle.subscribe();
    tokio::spawn(async move {
        let mut watches = Watches::default();
        watches.follow(&handle);
        loop {
            tokio::select! {
                _ = handle.stopped() => return,
                change = changes.recv() => match change {
                    Ok(Change::Item(_) | Change::Removed(_)) | Err(RecvError::Lagged(_)) => {
                        watches.follow(&handle);
                    }
                    Ok(_) => {}
                    Err(RecvError::Closed) => return,
                },
            }
        }
    });
}

/// A waiting watch spends at most one part in this many of its time on
/// glances: the wait after one is this many times as long as it took.
const SHARE: u32 = 500;

/// The watch of one working tree.
struct Watch {
    /// A send tells the task to measure changes from the tree as it is
    /// now; the drop ends the task.
    from_now: signal::Sender<()>,
    task: JoinHandle<()>,
}

#[derive(Default)]
struct Watches {
    by_tree: HashMap<PathBuf, Watch>,
    /// Whose turn each item was when the inbox was last read, to see a
    /// send.
    turns: HashMap<String, Turn>,
}

/// The working tree `item` is a change in; none for a pull request.
fn tree(item: &Item) -> Option<&PathBuf> {
    match &item.key {
        ItemKey::Change { worktree, .. } => Some(worktree),
        ItemKey::Pr { .. } => None,
    }
}

/// The working trees to watch: each tree with an item, once.
fn trees(items: &[Item]) -> BTreeSet<PathBuf> {
    items.iter().filter_map(tree).cloned().collect()
}

/// A git working tree is at `dir` (a linked worktree has a `.git` file).
fn is_tree(dir: &Path) -> bool {
    dir.join(".git").exists()
}

impl Watches {
    /// Bring the watches in line with the inbox: start one for a tree
    /// that has none, end the ones of trees with no item left.
    fn follow(&mut self, handle: &ServerHandle) {
        let items = handle.items();
        let wanted = trees(&items);
        // What was flagged just went out: the changes before that are
        // not the fix, so the tree's watch starts from now.
        let sent: BTreeSet<&PathBuf> = (items.iter())
            .filter(|i| i.turn == Turn::Theirs && self.turns.get(&i.id) == Some(&Turn::Yours))
            .filter_map(tree)
            .collect();
        self.by_tree.retain(|dir, w| {
            let keep = wanted.contains(dir);
            if !keep && !w.task.is_finished() {
                handle.log(&format!("tree watch of {}: ended", dir.display()));
            }
            keep
        });
        for dir in &wanted {
            match self.by_tree.get(dir) {
                Some(w) if !w.task.is_finished() => {
                    if sent.contains(dir) {
                        let _ = w.from_now.send(());
                    }
                }
                // Its tree went away and is not back.
                Some(_) if !is_tree(dir) => {}
                _ => {
                    let (from_now, rx) = signal::channel(());
                    let task = tokio::spawn(watch(handle.clone(), dir.clone(), rx));
                    self.by_tree.insert(dir.clone(), Watch { from_now, task });
                }
            }
        }
        self.turns = items.into_iter().map(|i| (i.id, i.turn)).collect();
    }
}

/// Watch the working tree at `dir` until `from_now` is dropped or the
/// tree is gone: each time it changed and then stayed quiet, tell the
/// server.
async fn watch(handle: ServerHandle, dir: PathBuf, mut from_now: signal::Receiver<()>) {
    let period = handle.config().fix_loop.quiet();
    let mut tree = Tree {
        handle,
        dir,
        quiet: Quiet::new(period),
        glance: None,
        looked: Instant::now(),
        cost: Duration::ZERO,
        started: false,
        failed: false,
    };
    loop {
        if tree.due().await && !tree.look().await {
            return;
        }
        let wait = if tree.quiet.changing() {
            every(period)
        } else {
            idle(period).max(tree.cost * SHARE).min(NET)
        };
        tokio::select! {
            told = from_now.changed() => match told {
                Ok(()) => (tree.quiet, tree.glance) = (Quiet::new(period), None),
                Err(_) => return,
            },
            _ = tokio::time::sleep(wait) => {}
        }
    }
}

/// Run `f` (git, file stats) on a thread of its own; `None` when there
/// is none to have. Not the runtime's blocking threads: a server that
/// stops would wait for a look that is on its way.
async fn off<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> Option<T> {
    let (tx, rx) = tokio::sync::oneshot::channel();
    let run = move || {
        let _ = tx.send(f());
    };
    std::thread::Builder::new().spawn(run).ok()?;
    rx.await.ok()
}

/// One working tree as its watch knows it.
struct Tree {
    handle: ServerHandle,
    dir: PathBuf,
    quiet: Quiet,
    /// Says between two looks whether the next one is due; none before
    /// the first look.
    glance: Option<Glance>,
    /// When the last look was.
    looked: Instant,
    /// How long the last glance took.
    cost: Duration,
    /// The first look is done and logged.
    started: bool,
    /// The last look failed and the log says so.
    failed: bool,
}

impl Tree {
    fn log(&self, msg: &str) {
        (self.handle).log(&format!("tree watch of {}: {msg}", self.dir.display()));
    }

    /// Whether to look now: always while the tree changes; else when
    /// the glance says the files may have changed, or [`NET`] is over.
    async fn due(&mut self) -> bool {
        if self.quiet.changing() || self.looked.elapsed() >= NET {
            return true;
        }
        let Some(glance) = self.glance.take() else {
            return true;
        };
        let ask = move || {
            let begun = Instant::now();
            (glance.same(), begun.elapsed(), glance)
        };
        match off(ask).await {
            Some((true, cost, glance)) => {
                (self.glance, self.cost) = (Some(glance), cost);
                false
            }
            _ => true,
        }
    }

    /// Look at the tree, and tell the server when it changed and is
    /// quiet now. False when the watch is over: the tree is gone.
    async fn look(&mut self) -> bool {
        self.looked = Instant::now();
        let dir = self.dir.clone();
        // The glance first: a change between the two is in the snapshot,
        // and the next glance asks about it again.
        let look = move || (Glance::take(&dir).ok(), snapshot(&dir));
        let Some((glance, seen)) = off(look).await else {
            self.log("ended, no thread to look from");
            return false;
        };
        self.glance = glance;
        match seen {
            Ok(seen) => {
                self.failed = false;
                if !self.started {
                    self.started = true;
                    self.log("started");
                }
                if self.quiet.see(seen, Instant::now()) {
                    // A change during the build is measured from here.
                    self.quiet.rest();
                    let repo = self.dir.clone();
                    if let Err(e) = self.handle.emit(Event::TreeQuiet { repo }).await {
                        self.log(&format!("{e:#}"));
                    }
                }
            }
            Err(_) if !is_tree(&self.dir) => {
                self.log("ended, no working tree is there");
                return false;
            }
            // Say it once, and look again later.
            Err(e) if !self.failed => {
                self.failed = true;
                self.log(&format!("{e:#}"));
            }
            Err(_) => {}
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::proto::{Counts, ItemKind, Prepared};

    fn item(id: &str, key: ItemKey) -> Item {
        Item {
            sent: None,
            auto_fix: None,
            editor: None,
            summary: None,
            description: None,
            id: id.into(),
            kind: ItemKind::AgentWork,
            key,
            title: String::new(),
            repo: PathBuf::new(),
            branch: None,
            pr: None,
            turn: Turn::Yours,
            counts: Counts::default(),
            prepared: Prepared::Levels,
            fix_rounds: 0,
            agent: None,
            problem: None,
            updated_at: chrono::Utc::now(),
        }
    }

    fn change(worktree: &str, branch: &str) -> ItemKey {
        ItemKey::Change {
            repo: "/r".into(),
            worktree: worktree.into(),
            branch: Some(branch.into()),
        }
    }

    #[test]
    fn a_tree_is_watched_once_and_a_pull_request_not() {
        let pr = ItemKey::Pr {
            host: "github.com".into(),
            owner: "o".into(),
            repo: "r".into(),
            number: 7,
        };
        let items = [
            item("a", change("/r", "feat")),
            item("b", change("/r", "other")),
            item("c", change("/r-wt", "wt")),
            item("d", pr),
        ];
        let want: BTreeSet<PathBuf> = ["/r".into(), "/r-wt".into()].into();
        assert_eq!(trees(&items), want);
    }
}
