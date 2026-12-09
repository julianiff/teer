//! The server's tree watch: a working tree with an item that changed and
//! then stayed quiet gives one `tree_quiet` event, and the item is of the
//! code as it is now. Changes that go on, git's own files and ignored
//! files give none; a watch ends with its tree's last item.
//!
//! Each test runs a server inside the test process, in a directory of its
//! own, with a short quiet time. What the watch did is read from the
//! server's log.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use teer::config::Config;
use teer::proto::{Action, BUILD, Item, ItemKind, Target, Turn};
use teer::server::store::Paths;
use teer::server::{Options, Running, ServerHandle};

use crate::common::{FixtureRepo, isolate_env};

/// The quiet time of the tests' servers, in seconds. Looks then come
/// 0.1 s apart while the tree changes, 0.4 s apart while it does not.
const QUIET: f64 = 0.4;

/// Long enough for a watch to see a change and call it quiet, were
/// there one.
const NOTHING: Duration = Duration::from_millis(2000);

/// How long a test waits for what must come.
const PATIENCE: Duration = Duration::from_secs(30);

/// A server in this process with a directory of its own.
struct Server {
    dir: tempfile::TempDir,
    running: Running,
}

impl Server {
    async fn start() -> Server {
        isolate_env();
        let dir = tempfile::tempdir().unwrap();
        let mut config = Config::default();
        config.fix_loop.quiet_seconds = QUIET;
        let opts = Options {
            paths: Paths {
                dir: dir.path().join("data"),
            },
            config,
            build: BUILD.to_string(),
            echo: false,
        };
        let running = teer::server::start(opts).await.unwrap();
        Server { dir, running }
    }

    fn handle(&self) -> &ServerHandle {
        &self.running.handle
    }

    /// The lines of the server's log that have `what` in them.
    fn logged(&self, what: &str) -> usize {
        let log = self.dir.path().join("data/server.log");
        let text = std::fs::read_to_string(log).unwrap_or_default();
        text.lines().filter(|l| l.contains(what)).count()
    }

    /// The `tree_quiet` events the server took in.
    fn quiets(&self) -> usize {
        self.logged("\"tree_quiet\"")
    }

    /// Wait until the log has `n` lines with `what`.
    async fn wait_logged(&self, what: &str, n: usize) {
        let begun = Instant::now();
        while self.logged(what) < n {
            assert!(
                begun.elapsed() < PATIENCE,
                "the log never had {n} of {what:?}"
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    /// Open the change in `dir` and wait until its tree is watched (the
    /// watch has had its first look): the item.
    async fn open(&self, dir: &Path) -> Item {
        let item = self.open_more(dir).await;
        self.wait_logged(": started", 1).await;
        item
    }

    /// Open the change in `dir`: the item.
    async fn open_more(&self, dir: &Path) -> Item {
        let target = Target::Repo {
            path: dir.to_path_buf(),
            base: None,
        };
        let id = self.handle().apply(Action::Open { target }).await;
        self.handle().item(&id.unwrap().unwrap()).unwrap()
    }

    /// Wait until item `id` is as `wanted`.
    async fn wait_item(&self, id: &str, wanted: impl Fn(&Item) -> bool) -> Item {
        let begun = Instant::now();
        loop {
            match self.handle().item(id) {
                Some(item) if wanted(&item) => return item,
                item => assert!(begun.elapsed() < PATIENCE, "the item stayed {item:?}"),
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    /// Wait for the time in which an event would have come, and tell
    /// that the server took in `n` in all.
    async fn settle(&self, n: usize) {
        tokio::time::sleep(NOTHING).await;
        assert_eq!(self.quiets(), n, "tree_quiet events");
    }

    async fn stop(self) {
        self.running.handle.shutdown();
        self.running.wait().await;
    }
}

/// A repository on branch `feat` with two changed functions, not
/// committed, that ignores `target/`.
fn repo() -> FixtureRepo {
    let r = FixtureRepo::new();
    r.write("pay.py", "def pay(amount):\n    return amount\n")
        .write("tax.py", "def tax(amount):\n    return amount\n")
        .write(".gitignore", "target/\n")
        .commit("init");
    r.git(&["checkout", "-q", "-b", "feat"]);
    r.write("pay.py", "def pay(amount):\n    return amount * 2\n")
        .write("tax.py", "def tax(amount):\n    return amount * 3\n");
    r
}

fn fee(n: usize) -> String {
    format!("def fee(amount):\n    return amount + {n}\n")
}

fn close(item: &Item) -> Action {
    Action::Close {
        item: item.id.clone(),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_change_then_quiet_gives_one_event_and_the_items_new_counts() {
    let (server, r) = (Server::start().await, repo());
    let item = server.open(&r.path()).await;
    assert_eq!(item.counts.units, 2);
    server.settle(0).await;

    r.write("fee.py", &fee(1));
    let now = server.wait_item(&item.id, |i| i.counts.units == 3).await;
    assert_eq!((now.kind, now.turn), (ItemKind::AgentWork, Turn::Yours));
    assert!(now.updated_at > item.updated_at);
    server.settle(1).await;

    // The next burst is the next event.
    r.write("fee.py", &fee(2))
        .write("due.py", "def due():\n    return 1\n");
    server.wait_item(&item.id, |i| i.counts.units == 4).await;
    server.settle(2).await;
    server.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn changes_that_go_on_give_no_event_until_they_stop() {
    let (server, r) = (Server::start().await, repo());
    let item = server.open(&r.path()).await;
    // Five quiet times of changes, each well inside one quiet time.
    let begun = Instant::now();
    let mut n = 0;
    while begun.elapsed() < Duration::from_secs_f64(QUIET * 5.0) {
        n += 1;
        r.write("fee.py", &fee(n));
        tokio::time::sleep(Duration::from_millis(40)).await;
    }
    assert_eq!(server.quiets(), 0, "no event while the files change");
    server.wait_item(&item.id, |i| i.counts.units == 3).await;
    server.settle(1).await;
    server.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn gits_own_files_and_ignored_files_give_no_event() {
    let (server, r) = (Server::start().await, repo());
    let item = server.open(&r.path()).await;
    r.write(".git/teer-test", "x")
        .write("target/debug/out", "x")
        .write("target/fee.py", &fee(1));
    // What git does by itself: the index is written again.
    r.git(&["status"]);
    r.git(&["gc", "-q"]);
    server.settle(0).await;
    assert_eq!(server.handle().item(&item.id).unwrap(), item);

    // The watch was there all the time.
    r.write("fee.py", &fee(1));
    server.wait_item(&item.id, |i| i.counts.units == 3).await;
    server.settle(1).await;
    server.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_watch_ends_when_its_item_leaves() {
    let (server, r) = (Server::start().await, repo());
    let item = server.open(&r.path()).await;
    server.handle().apply(close(&item)).await.unwrap();
    server.wait_logged(": ended", 1).await;

    // An event would bring the item back.
    r.write("fee.py", &fee(1));
    server.settle(0).await;
    assert!(server.handle().items().is_empty());

    // Opened again, it is watched again.
    let item = server.open_more(&r.path()).await;
    server.wait_logged(": started", 2).await;
    r.write("fee.py", &fee(2))
        .write("due.py", "def due():\n    return 1\n");
    server.wait_item(&item.id, |i| i.counts.units == 4).await;
    server.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn two_items_in_one_tree_have_one_watch() {
    let (server, r) = (Server::start().await, repo());
    let feat = server.open(&r.path()).await;
    // Another branch in the same working tree is another item.
    r.git(&["checkout", "-q", "-b", "other"]);
    let other = server.open_more(&r.path()).await;
    assert_ne!(feat.id, other.id);
    assert_eq!(server.handle().items().len(), 2);
    // The checkout itself is a change of the tree: let it pass.
    tokio::time::sleep(NOTHING).await;
    let before = server.quiets();

    r.write("fee.py", &fee(1));
    server.wait_item(&other.id, |i| i.counts.units == 3).await;
    server.settle(before + 1).await;
    assert_eq!(server.logged(": started"), 1);

    // One item leaves: the other still has the watch.
    server.handle().apply(close(&feat)).await.unwrap();
    r.write("due.py", "def due():\n    return 1\n");
    server.wait_item(&other.id, |i| i.counts.units == 4).await;
    server.settle(before + 2).await;
    assert_eq!(server.logged(": ended"), 0);

    server.handle().apply(close(&other)).await.unwrap();
    server.wait_logged(": ended", 1).await;
    assert_eq!(server.logged(": started"), 1);
    server.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_tree_that_is_gone_ends_its_watch_with_one_line() {
    let (server, r) = (Server::start().await, repo());
    let item = server.open(&r.path()).await;
    let dir: PathBuf = r.path();
    std::fs::remove_dir_all(&dir).unwrap();
    server.wait_logged("no working tree is there", 1).await;

    // A change of the item (here: nothing but a look at the inbox again)
    // starts no watch of a tree that is not there.
    server
        .handle()
        .set_prepared(&item.id, item.prepared)
        .unwrap();
    server.settle(0).await;
    assert_eq!(server.logged("tree watch of"), 2, "started, ended");
    server.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_fix_that_comes_with_no_hook_ends_the_round() {
    let (server, r) = (Server::start().await, repo());
    let item = server.open(&r.path()).await;
    let id = item.id.clone();
    let unit = "pay.py::pay".to_string();
    // A change just before the send is not the fix.
    r.write("fee.py", &fee(1));
    let flag = Action::Flag {
        item: id.clone(),
        unit,
    };
    server.handle().apply(flag).await.unwrap();
    let send = Action::Send { item: id.clone() };
    server.handle().apply(send).await.unwrap();
    assert_eq!(server.handle().item(&id).unwrap().turn, Turn::Theirs);
    server.settle(0).await;
    assert_eq!(server.handle().item(&id).unwrap().turn, Turn::Theirs);

    r.write("pay.py", "def pay(amount):\n    return amount * 4\n");
    let now = server.wait_item(&id, |i| i.turn == Turn::Yours).await;
    assert_eq!(now.kind, ItemKind::FixReturned);
    let review = server.handle().review(&id).await.unwrap();
    let pay = review.units.iter().find(|u| u.id == "pay.py::pay").unwrap();
    assert_eq!(pay.fix, Some(teer::proto::Fix::Fixed));
    server.settle(1).await;
    server.stop().await;
}
