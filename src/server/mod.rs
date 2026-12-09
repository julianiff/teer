//! The teer server: one background process per user that holds the inbox
//! and the reviews. Clients attach over a Unix socket ([`crate::proto`]),
//! send actions and get every change; adapters send events. It stays up
//! when its clients leave, like tmux: the first client starts it
//! ([`crate::client`]), `teer kill-server` stops it.
//!
//! The parts around the inbox (the tree watch, the GitHub poll, the model
//! part of prepare, the loop without a human, the notification) each live
//! in a module of their own and reach the server only through
//! [`ServerHandle`]. `docs/server.md` is the contract.

pub mod inbox;
pub mod prepare;
pub mod reviews;
pub mod store;
pub mod watch;

use std::collections::{HashMap, HashSet};
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::unix::OwnedWriteHalf;
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::{broadcast, mpsc, watch as signal};

use crate::approve::{Tools, Verdict};
use crate::config::Config;
use crate::fix::model::HunkState;
use crate::pr::PrWorktree;
use crate::proto::{
    Action, AgentRef, Bye, Comment, Event, Finish, Item, ItemKey, Message, PROTOCOL_VERSION,
    Prepared, Request, ReviewState, State, Target, Update,
};
use crate::review::attention::assess_all;
use crate::review::decide;
use crate::review::model::{DiveKind, DiveResult, Review, SessionRef};
use inbox::{Arrival, Cause, Entry, Inbox};
use reviews::{Source, Stamp};
use store::Paths;

/// How a server is started.
pub struct Options {
    pub paths: Paths,
    pub config: Config,
    /// The build clients must have ([`crate::proto::BUILD`]).
    pub build: String,
    /// Also write the log lines to stderr (`teer server` in the foreground).
    pub echo: bool,
}

impl Options {
    /// The user's server: the teer data dir, this build.
    pub fn user(config: Config) -> Options {
        Options {
            paths: Paths::user(),
            config,
            build: crate::proto::BUILD.to_string(),
            echo: false,
        }
    }
}

/// What changed in the server, for the modules around it
/// ([`ServerHandle::subscribe`]). Each names an item by id.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Change {
    /// The item is new or changed (also when its review changed its counts).
    Item(String),
    /// The item's review changed.
    Review(String),
    /// The item left the inbox.
    Removed(String),
    /// A client opened the item's review.
    Opened(String),
    /// The model part of prepare is done for the item
    /// ([`ServerHandle::set_prepared`] with [`Prepared::Ready`]).
    Prepared(String),
    /// A client stopped following the item's review: it follows another,
    /// none, or it left.
    Closed(String),
}

/// A review the server holds in memory.
struct Open {
    review: Review,
    /// teer's checkout of the pull request, let go when the item closes.
    checkout: Option<PrWorktree>,
    /// The number of the review's last change (`ReviewState::revision`).
    /// A build that began at another number takes the changes since in
    /// when it ends.
    rev: u64,
    /// The review's file as the server saved it last. Another file there
    /// is a plain `teer`'s: it is read before the next change.
    stamp: Option<Stamp>,
}

/// An editor that has an item open ([`Action::Editor`]).
struct Editor {
    /// The connection it is on.
    conn: u64,
    item: String,
    address: String,
}

#[derive(Default)]
struct Core {
    inbox: Inbox,
    open: HashMap<String, Open>,
    /// In the order they registered.
    editors: Vec<Editor>,
    /// The title and description of each pull request GitHub named
    /// ([`ServerHandle::name_prs`]), by item id: what an item without a
    /// review is called, and what the item says the change is for.
    named: HashMap<String, (String, String)>,
}

impl Core {
    /// `item` as clients get it: with the editor that has it open.
    fn shown(&self, mut item: Item) -> Item {
        let editor = self.editors.iter().rev().find(|e| e.item == item.id);
        item.editor = editor.map(|e| e.address.clone());
        item
    }
}

/// What an action answers with: the item it made or changed, and what the
/// server says about it.
#[derive(Debug, Default)]
struct Reply {
    item: Option<String>,
    message: Option<String>,
    /// Text for the user to keep (`Message::Done::text`).
    text: Option<String>,
}

impl Reply {
    fn item(item: String) -> Reply {
        Reply {
            item: Some(item),
            ..Reply::default()
        }
    }

    fn said(item: &str, message: String) -> Reply {
        Reply {
            item: Some(item.to_string()),
            message: Some(message),
            text: None,
        }
    }
}

struct Shared {
    paths: Paths,
    config: Config,
    build: String,
    echo: bool,
    core: Mutex<Core>,
    changes: broadcast::Sender<Change>,
    stop: signal::Sender<Option<Bye>>,
    /// One build per item at a time, by item id, so two events on a
    /// change can't both find it new. Different items build beside each
    /// other.
    building: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
    /// The programs a posted review runs (`gh`, the page opener).
    tools: Mutex<Tools>,
    /// The user's config file, for the tables of single repositories.
    config_file: OnceLock<PathBuf>,
    /// The number of the next connection.
    next_conn: AtomicU64,
    /// The number of the last change of any review.
    revision: AtomicU64,
    /// Items a `send` is on its way for ([`Sending`]).
    sending: Mutex<HashSet<String>>,
}

/// A `send` of an item that is on its way: from its check that nothing is
/// out to the round it begins, with the message to the agent in between.
/// While it lives no second `send` of the item starts, so what goes out
/// goes once.
struct Sending<'a> {
    handle: &'a ServerHandle,
    item: &'a str,
}

impl Drop for Sending<'_> {
    fn drop(&mut self) {
        let mut sending = (self.handle.0.sending.lock()).unwrap_or_else(|e| e.into_inner());
        sending.remove(self.item);
    }
}

/// The server, for the code that runs inside it. Cheap to clone.
#[derive(Clone)]
pub struct ServerHandle(Arc<Shared>);

/// Run `f` on a thread that may block (git, files).
async fn blocking<T: Send + 'static>(f: impl FnOnce() -> Result<T> + Send + 'static) -> Result<T> {
    tokio::task::spawn_blocking(f)
        .await
        .context("the server's worker stopped")?
}

/// A fix round ends: of the units that went out, the ones in `changed`
/// are fixed, the others not (as `session::App::flow_reran` has it).
fn end_round(review: &mut Review, changed: &[String]) {
    let there: Vec<String> = (review.flow.sent.iter())
        .filter(|id| review.unit(id).is_some())
        .cloned()
        .collect();
    let (fixed, not_fixed) = there.into_iter().partition(|id| changed.contains(id));
    review.flow.fixing = false;
    review.flow.fixed = fixed;
    review.flow.not_fixed = not_fixed;
}

/// Send `text` to the agent session that runs in `root` (the one that
/// was active last, when there are several), as a message it reads like
/// one typed to it. The session in words, or why it did not go.
fn deliver_in(root: &std::path::Path, text: &str) -> std::result::Result<String, String> {
    let sessions = crate::pick::sessions_in(root);
    let target = (sessions.first()).ok_or("no agent session runs in this repository")?;
    crate::send::deliver(&crate::send::Dirs::from_env(), target, text)?;
    Ok(format!("{} session {}", target.agent.title(), target.name))
}

/// `3 comments`.
fn count_comments(n: usize) -> String {
    format!("{n} comment{}", if n == 1 { "" } else { "s" })
}

impl ServerHandle {
    fn core(&self) -> MutexGuard<'_, Core> {
        self.0.core.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The number of a review's change that happens now.
    fn revision(&self) -> u64 {
        self.0.revision.fetch_add(1, Ordering::Relaxed) + 1
    }

    fn tell(&self, change: Change) {
        // No receiver is no error: nobody listens yet.
        let _ = self.0.changes.send(change);
    }

    fn save_inbox(&self, core: &Core) {
        if let Err(e) = store::save(&self.0.paths.inbox(), core.inbox.entries()) {
            self.log(&format!("{e:#}"));
        }
    }

    /// Save `review`; its file as it is then.
    fn save_review(&self, review: &Review) -> Option<Stamp> {
        if let Err(e) = crate::review::store::save(review) {
            self.log(&format!("couldn't save a review: {e:#}"));
        }
        reviews::stamp(review)
    }

    /// Where the server keeps its files (the data dir).
    pub fn paths(&self) -> &Paths {
        &self.0.paths
    }

    /// The config the server started with.
    pub fn config(&self) -> &Config {
        &self.0.config
    }

    /// The config for `item`: [`Self::config`], or, when the user's
    /// config file has a `[repo."<name>"]` table for the item's
    /// repository, the file as it is now with that table laid over it.
    /// `<name>` is the worktree or the repository's main worktree (a
    /// path), or `owner/repo` for a pull request.
    pub fn config_for(&self, item: &str) -> Config {
        self.config_of(self.item(item).map(|i| i.key).as_ref())
    }

    /// [`Self::config_for`] the item with `key`, for code that holds the
    /// server's state or has no item yet.
    fn config_of(&self, key: Option<&ItemKey>) -> Config {
        let names: Vec<String> = match key {
            Some(ItemKey::Change { repo, worktree, .. }) => {
                vec![worktree.display().to_string(), repo.display().to_string()]
            }
            Some(ItemKey::Pr { owner, repo, .. }) => vec![format!("{owner}/{repo}")],
            None => Vec::new(),
        };
        let found = match self.0.config_file.get() {
            Some(path) => store::repo_config(path, &names),
            None => Ok(None),
        };
        match found {
            Ok(Some(config)) => config,
            Ok(None) => self.0.config.clone(),
            Err(e) => {
                self.log(&format!("{e:#}"));
                self.0.config.clone()
            }
        }
    }

    /// Name the user's config file: [`Self::config_for`] reads the tables
    /// of single repositories from it. Once, when the server starts.
    pub fn set_config_file(&self, path: PathBuf) {
        let _ = self.0.config_file.set(path);
    }

    /// The programs a review is posted to GitHub with, in place of `gh`
    /// and the system's page opener (tests give stand-ins).
    pub fn set_tools(&self, tools: Tools) {
        *self.0.tools.lock().unwrap_or_else(|e| e.into_inner()) = tools;
    }

    /// Append a line to the server's log (`server.log` in the data dir).
    pub fn log(&self, msg: &str) {
        store::log(&self.0.paths.log(), msg);
        if self.0.echo {
            eprintln!("teer server: {msg}");
        }
    }

    /// Every change from now on. A receiver that falls behind gets
    /// `Lagged` and reads [`Self::items`] again.
    pub fn subscribe(&self) -> broadcast::Receiver<Change> {
        self.0.changes.subscribe()
    }

    /// Ends when the server stops: what a module's task waits on beside
    /// its work.
    pub async fn stopped(&self) {
        let mut stop = self.0.stop.subscribe();
        let _ = stop.wait_for(|s| s.is_some()).await;
    }

    /// Stop the server: clients get `Bye`, the socket goes.
    pub fn shutdown(&self) {
        self.stop(Bye::Shutdown);
    }

    fn stop(&self, why: Bye) {
        self.0.stop.send_if_modified(|s| {
            let first = s.is_none();
            if first {
                *s = Some(why);
            }
            first
        });
    }

    /// The inbox now: the user's turn first, then the newest first.
    /// Pull requests as GitHub has them, each as `(url, title,
    /// description)`: an item of one says its description, and is called
    /// by its title while it has no review, now and when it arrives.
    pub fn name_prs(&self, named: &[(String, String, String)]) {
        let mut core = self.core();
        let mut changed = Vec::new();
        for (url, title, body) in named {
            let source = Source::Pr {
                url: url.clone(),
                repo: None,
            };
            let Ok(key) = reviews::key(&source) else {
                continue;
            };
            let title = crate::review::intent::clean_line(title, 200);
            let body = crate::review::intent::clean_text(body, crate::review::intent::MAX_PR_BODY);
            let id = inbox::id_of(&key);
            core.named.insert(id.clone(), (title.clone(), body.clone()));
            let Some(e) = core.inbox.get_mut(&id) else {
                continue;
            };
            let before = (e.item.title.clone(), e.item.description.clone());
            if e.item.problem.is_some() && !title.trim().is_empty() {
                e.item.title = title;
            }
            if !body.trim().is_empty() {
                e.item.description = Some(body);
            }
            if before != (e.item.title.clone(), e.item.description.clone()) {
                changed.push(id);
            }
        }
        if changed.is_empty() {
            return;
        }
        self.save_inbox(&core);
        drop(core);
        for id in changed {
            self.tell(Change::Item(id));
        }
    }

    pub fn items(&self) -> Vec<Item> {
        let core = self.core();
        let items = core.inbox.items();
        items.into_iter().map(|i| core.shown(i)).collect()
    }

    pub fn item(&self, id: &str) -> Option<Item> {
        let core = self.core();
        core.inbox.get(id).map(|e| core.shown(e.item.clone()))
    }

    /// The item's review as clients get it, built first when the server
    /// doesn't hold it yet.
    pub async fn review(&self, item: &str) -> Result<ReviewState> {
        self.load(item).await?;
        self.sync(item);
        self.review_now(item)
            .with_context(|| format!("no item {item}"))
    }

    /// The item's review, when the server holds it.
    fn review_now(&self, item: &str) -> Option<ReviewState> {
        let core = self.core();
        let entry = core.inbox.get(item)?;
        let open = core.open.get(item)?;
        Some(reviews::wire(item, &open.review, &entry.comments, open.rev))
    }

    /// Read the item's review as the engine has it (`review::model`).
    pub async fn read<R>(&self, item: &str, f: impl FnOnce(&Review) -> R) -> Result<R> {
        self.load(item).await?;
        self.sync(item);
        let core = self.core();
        let open = core.open.get(item);
        Ok(f(&open.with_context(|| format!("no item {item}"))?.review))
    }

    /// Change the item's review (what prepare found, a proposed change).
    /// The levels are set again, the review is saved, and every client
    /// that follows it gets it.
    pub async fn change<R>(&self, item: &str, f: impl FnOnce(&mut Review) -> R) -> Result<R> {
        self.with(item, |review, _| Ok(f(review))).await
    }

    /// Take in what a plain `teer` saved of the item's review since the
    /// server did, so a read shows it.
    fn sync(&self, item: &str) {
        let mut core = self.core();
        let Core { inbox, open, .. } = &mut *core;
        let (Some(o), Some(e)) = (open.get_mut(item), inbox.get_mut(item)) else {
            return;
        };
        if !reviews::reload(&mut o.review, &mut o.stamp) {
            return;
        }
        o.review.settle(self.0.config.auto_accept);
        o.rev = self.revision();
        e.item.counts = reviews::counts(&o.review);
        e.item.fix_rounds = o.review.flow.round;
        self.save_inbox(&core);
        drop(core);
        self.tell(Change::Item(item.to_string()));
        self.tell(Change::Review(item.to_string()));
    }

    /// [`Self::change`], with the inbox entry too; an `Err` changes
    /// nothing that is saved or told.
    ///
    /// A plain `teer` that runs alone (`TEER_NO_SERVER`) saves the same
    /// review file. What one saved before is read first, so the change is
    /// made to the newest state.
    async fn with<R>(
        &self,
        item: &str,
        f: impl FnOnce(&mut Review, &mut Entry) -> Result<R>,
    ) -> Result<R> {
        self.load(item).await?;
        let mut core = self.core();
        let Core { inbox, open, .. } = &mut *core;
        let (Some(o), Some(e)) = (open.get_mut(item), inbox.get_mut(item)) else {
            bail!("no item {item}");
        };
        if reviews::reload(&mut o.review, &mut o.stamp) {
            o.rev = self.revision();
        }
        let r = f(&mut o.review, e)?;
        o.review.settle(self.0.config.auto_accept);
        o.rev = self.revision();
        e.item.counts = reviews::counts(&o.review);
        e.item.fix_rounds = o.review.flow.round;
        o.stamp = self.save_review(&o.review);
        self.save_inbox(&core);
        drop(core);
        self.tell(Change::Item(item.to_string()));
        self.tell(Change::Review(item.to_string()));
        Ok(r)
    }

    /// Say how far the item is prepared. [`Prepared::Ready`] also tells
    /// [`Change::Prepared`].
    pub fn set_prepared(&self, item: &str, prepared: Prepared) -> Result<()> {
        let mut core = self.core();
        let entry = core.inbox.get_mut(item);
        entry
            .with_context(|| format!("no item {item}"))?
            .item
            .prepared = prepared;
        self.save_inbox(&core);
        drop(core);
        self.tell(Change::Item(item.to_string()));
        if prepared == Prepared::Ready {
            self.tell(Change::Prepared(item.to_string()));
        }
        Ok(())
    }

    /// Hold the item's review: build it when the server doesn't have it
    /// (after a restart). No turn changes.
    async fn load(&self, item: &str) -> Result<()> {
        let source = {
            let core = self.core();
            if core.open.contains_key(item) {
                return Ok(());
            }
            let entry = core.inbox.get(item);
            entry
                .with_context(|| format!("no item {item}"))?
                .source
                .clone()
        };
        self.arrive(source, Cause::User, None).await?;
        let core = self.core();
        if core.open.contains_key(item) {
            return Ok(());
        }
        match core.inbox.get(item).and_then(|e| e.item.problem.clone()) {
            Some(problem) => bail!("{problem}"),
            None => bail!("nothing is left to review in this item"),
        }
    }

    /// Build the review of the change at `source` and put it into the
    /// inbox: a new item, or the item of that change brought up to date.
    /// The item's id; `None` when there is nothing to review (an item of
    /// that change then leaves the inbox).
    async fn arrive(
        &self,
        source: Source,
        cause: Cause,
        agent: Option<AgentRef>,
    ) -> Result<Option<String>> {
        let key = {
            let source = source.clone();
            blocking(move || reviews::key(&source)).await?
        };
        let id = inbox::id_of(&key);
        let gate = {
            let mut building = self.0.building.lock().unwrap_or_else(|e| e.into_inner());
            building.entry(id.clone()).or_default().clone()
        };
        let _one = gate.lock().await;
        let (source, old, held, clones) = {
            let mut core = self.core();
            // What a plain `teer` decided since is carried into the build.
            if let Some(o) = core.open.get_mut(&id)
                && reviews::reload(&mut o.review, &mut o.stamp)
            {
                o.rev = self.revision();
            }
            // What the item was opened with stays: its base, its clone.
            let kept = match (&source, core.inbox.get(&id).map(|e| &e.source)) {
                (Source::Repo { base: None, .. }, Some(s @ Source::Repo { base: Some(_), .. }))
                | (Source::Pr { repo: None, .. }, Some(s @ Source::Pr { repo: Some(_), .. })) => {
                    Some(s.clone())
                }
                _ => None,
            };
            let open = core.open.get(&id);
            let clones: Vec<PathBuf> = (core.inbox.entries().iter())
                .filter_map(|e| match &e.item.key {
                    ItemKey::Change { repo, .. } => Some(repo.clone()),
                    ItemKey::Pr { .. } => None,
                })
                .collect();
            (
                kept.unwrap_or(source),
                open.map(|o| (o.rev, o.review.clone())),
                open.and_then(|o| o.checkout.as_ref().map(|c| c.path().to_path_buf())),
                clones,
            )
        };
        let (rev, old) = old.unzip();
        let built = {
            let (source, cfg) = (source.clone(), self.0.config.clone());
            blocking(move || reviews::build(&source, &cfg, old.as_ref(), held.as_deref(), &clones))
                .await
        };
        let mut core = self.core();
        // A pull request's description, as its review has it.
        let mut described: Option<String> = None;
        let arrival = match built {
            Ok(Some(b)) => {
                let mut review = b.review;
                described = review.intent.pr.as_ref().map(|m| m.body.clone());
                // Decided while the build ran: the build has it too.
                if let Some(o) = core.open.get(&id)
                    && Some(o.rev) != rev
                {
                    reviews::take_newer(&mut review, &o.review);
                }
                // Their work ends the round; on a pull request, new code
                // with any event does.
                let returned = cause == Cause::Work;
                if returned && review.flow.fixing {
                    end_round(&mut review, &b.changed);
                }
                review.settle(self.0.config.auto_accept);
                let arrival = Arrival {
                    key,
                    source,
                    cause,
                    title: b.title,
                    repo: b.root,
                    branch: b.branch,
                    pr: b.pr,
                    counts: reviews::counts(&review),
                    fix_rounds: review.flow.round,
                    changed: !b.changed.is_empty(),
                    agent,
                    problem: None,
                };
                let stamp = self.save_review(&review);
                let held = core.open.remove(&id).and_then(|o| o.checkout);
                let open = Open {
                    review,
                    checkout: b.checkout.or(held),
                    rev: self.revision(),
                    stamp,
                };
                core.open.insert(id.clone(), open);
                arrival
            }
            Ok(None) => {
                let gone = core.inbox.remove(&id).is_some();
                core.open.remove(&id);
                if gone {
                    self.save_inbox(&core);
                    drop(core);
                    self.tell(Change::Removed(id));
                }
                return Ok(None);
            }
            // A pull request that can't be fetched still waits: the item
            // says why it has no review.
            Err(e) => match &source {
                Source::Pr { url, repo } => Arrival {
                    key,
                    cause,
                    title: (core.named.get(&id).map(|n| n.0.clone()))
                        .or_else(|| {
                            let had = core.inbox.get(&id).filter(|e| e.item.problem.is_some());
                            had.map(|e| e.item.title.clone())
                        })
                        .unwrap_or_else(|| reviews::pr_name(url)),
                    repo: repo.clone().unwrap_or_default(),
                    branch: None,
                    pr: None,
                    counts: Default::default(),
                    fix_rounds: 0,
                    changed: false,
                    agent,
                    problem: Some(format!("{e:#}")),
                    source,
                },
                Source::Repo { .. } => return Err(e),
            },
        };
        let id = core.inbox.arrive(arrival);
        let described = described.or_else(|| core.named.get(&id).map(|n| n.1.clone()));
        if let (Some(body), Some(e)) = (described, core.inbox.get_mut(&id))
            && !body.trim().is_empty()
        {
            e.item.description = Some(body);
        }
        self.save_inbox(&core);
        drop(core);
        self.tell(Change::Item(id.clone()));
        self.tell(Change::Review(id.clone()));
        Ok(Some(id))
    }

    /// Take in an adapter's event. The id of the item it made or changed;
    /// `None` when the change it names has nothing to review.
    pub async fn emit(&self, event: Event) -> Result<Option<String>> {
        self.log(&format!("event: {}", serde_json::to_string(&event)?));
        match event {
            Event::TreeQuiet { repo } => {
                let source = Source::Repo {
                    dir: repo,
                    base: None,
                };
                self.arrive(source, Cause::Work, None).await
            }
        }
    }

    /// Carry out a client's action. The id of the item it made or changed.
    pub async fn apply(&self, action: Action) -> Result<Option<String>> {
        Ok(self.act(action, None).await?.item)
    }

    /// [`Self::apply`] for the client on connection `conn`, with what the
    /// server says about it.
    async fn act(&self, action: Action, conn: Option<u64>) -> Result<Reply> {
        let done = |item: String| Ok(Reply::item(item));
        match action {
            Action::Open { target } => {
                let source = match target {
                    Target::Repo { path, base } => Source::Repo { dir: path, base },
                    Target::Pr { url, repo } => Source::Pr { url, repo },
                };
                let id = self.arrive(source, Cause::User, None).await?;
                done(id.context("there is nothing to review there")?)
            }
            Action::Close { item } => {
                self.close(&item)?;
                done(item)
            }
            Action::Comment {
                item,
                file,
                line,
                text,
                code,
            } => {
                let plain = !file.as_os_str().is_empty()
                    && (file.components()).all(|c| matches!(c, std::path::Component::Normal(_)));
                if !plain || line == 0 {
                    bail!("a comment is on a line of a file of the repository");
                }
                self.with(&item, |_, entry| {
                    entry
                        .comments
                        .retain(|c| !(c.file == file && c.line == line));
                    if let Some(text) = text.map(|t| t.trim().to_string()).filter(|t| !t.is_empty())
                    {
                        let code = code.map(|c| crate::util::sanitize(c.trim()));
                        entry.comments.push(Comment {
                            file,
                            line,
                            text,
                            code: code.filter(|c| !c.is_empty()),
                        });
                        (entry.comments).sort_by(|a, b| (&a.file, a.line).cmp(&(&b.file, b.line)));
                    }
                    Ok(())
                })
                .await?;
                done(item)
            }
            Action::Finish { item, how, message } => self.finish(&item, how, message).await,
            Action::Draft { item } => {
                let text = Some(self.draft(&item).await?);
                Ok(Reply {
                    item: Some(item),
                    message: None,
                    text,
                })
            }
            Action::Note { item, unit, text } => {
                self.with(&item, |review, _| {
                    if !decide::write_note(review, &unit, text.as_deref().unwrap_or("").trim()) {
                        bail!("no unit {unit}");
                    }
                    Ok(())
                })
                .await?;
                done(item)
            }
            Action::Useful {
                item,
                unit,
                finding,
                useful,
            } => {
                self.with(&item, |review, _| {
                    let Some(u) = review.unit(&unit) else {
                        bail!("no unit {unit}");
                    };
                    if finding >= crate::review::comments::comments(u).len() {
                        bail!("the unit has no finding {finding}");
                    }
                    // False when the finding has that mark already: no error.
                    review.mark_useful(&unit, finding, useful);
                    Ok(())
                })
                .await?;
                done(item)
            }
            Action::Applied { item, unit, hunks } => {
                self.put_in(&item, &unit, hunks).await?;
                done(item)
            }
            Action::Propose { item, unit } => {
                self.propose(&item, &unit).await?;
                done(item)
            }
            Action::Subscribe { item: Some(item) } => {
                self.load(&item).await?;
                self.tell(Change::Opened(item.clone()));
                done(item)
            }
            Action::Subscribe { item: None } => Ok(Reply::default()),
            Action::Editor { item, address } => {
                let conn = conn.context("an editor registers over its own connection")?;
                let mut core = self.core();
                if core.inbox.get(&item).is_none() {
                    bail!("no item {item}");
                }
                core.editors.retain(|e| e.conn != conn || e.item != item);
                if let Some(address) = address.filter(|a| !a.trim().is_empty()) {
                    let item = item.clone();
                    core.editors.push(Editor {
                        conn,
                        item,
                        address,
                    });
                }
                drop(core);
                self.tell(Change::Item(item.clone()));
                done(item)
            }
            Action::Shutdown => {
                self.shutdown();
                Ok(Reply::default())
            }
        }
    }

    /// Take the item out of the inbox, with its comments. Its saved
    /// review stays.
    fn close(&self, item: &str) -> Result<()> {
        let mut core = self.core();
        let gone = core.inbox.remove(item);
        gone.with_context(|| format!("no item {item}"))?;
        core.open.remove(item);
        core.editors.retain(|e| e.item != item);
        self.save_inbox(&core);
        drop(core);
        self.tell(Change::Removed(item.to_string()));
        Ok(())
    }

    /// End the review of `item` ([`Action::Finish`]). What to tell the
    /// user about it.
    ///
    /// A pull request: the review goes to GitHub with the verdict, the
    /// comments on their lines; then the item leaves the inbox. A local
    /// change: the comments go to the agent session that runs in the
    /// repository (when none takes them, the answer carries the message),
    /// or the reviewed files are committed and the change is read again.
    async fn finish(&self, item: &str, how: Finish, message: Option<String>) -> Result<Reply> {
        let _sending = self.sending(item)?;
        let comments = {
            let core = self.core();
            let entry = core.inbox.get(item);
            entry
                .with_context(|| format!("no item {item}"))?
                .comments
                .clone()
        };
        let forget = |entry: &mut Entry| {
            entry.comments.clear();
            entry.item.updated_at = chrono::Utc::now();
        };
        let verdict = match how {
            Finish::Approve => Some(Verdict::Approve),
            Finish::RequestChanges => Some(Verdict::RequestChanges),
            Finish::Comment => Some(Verdict::Comment),
            Finish::Send | Finish::Commit => None,
        };
        if let Some(verdict) = verdict {
            let post = (self.read(item, |r| reviews::post(r, &comments, verdict))).await??;
            let tools = (self.0.tools.lock())
                .unwrap_or_else(|e| e.into_inner())
                .clone();
            let posted = crate::approve::post(
                &tools,
                &post.pr,
                verdict,
                post.body,
                post.inline,
                post.flat_body,
            );
            let line = posted.await.map_err(|why| anyhow!(why))?;
            // Saved with the review: the next one of this head knows.
            self.with(item, |review, entry| {
                if verdict == Verdict::Approve
                    && let Some(p) = review.pr.as_mut()
                {
                    p.approved_head = p.head_sha.clone();
                }
                forget(entry);
                Ok(())
            })
            .await?;
            self.close(item)?;
            return Ok(Reply::said(item, line));
        }
        let review = self.read(item, Review::clone).await?;
        if review.pr.is_some() {
            bail!("this is a pull request: approve it, request changes or comment");
        }
        let root = review.repo_root.clone();
        if how == Finish::Send {
            if comments.is_empty() {
                bail!("there is no comment to send: write one with :TeerComment");
            }
            let text = crate::notes::comments_prompt(&review, &comments);
            let n = count_comments(comments.len());
            let went = {
                let text = text.clone();
                blocking(move || Ok(deliver_in(&root, &text))).await?
            };
            self.with(item, |_, entry| {
                forget(entry);
                Ok(())
            })
            .await?;
            return Ok(match went {
                Ok(to) => Reply::said(
                    item,
                    format!("Sent {n} to {to}. Run :Teer again when the agent is done."),
                ),
                Err(why) => {
                    self.log(&format!("finish {item}: {why}"));
                    Reply {
                        item: Some(item.to_string()),
                        message: Some(format!("No agent session took {n} ({why}).")),
                        text: Some(text),
                    }
                }
            });
        }
        let message = message.unwrap_or_default();
        let outcome = blocking(move || {
            use crate::commit::{Io, check_anyway, run_commit};
            let paths = check_anyway(&review).map_err(|r| anyhow!(r.text(":Teer")))?;
            Ok(run_commit(&root, &paths, &message, Io::Capture))
        })
        .await?;
        let short = match outcome {
            crate::commit::Outcome::Committed { short } => short,
            crate::commit::Outcome::Failed { code, output } => {
                bail!(crate::commit::failure_status(code, &output))
            }
            crate::commit::Outcome::Refused(why) => bail!(why),
        };
        // The files are committed: what is left of the change, if anything.
        let source = self.with(item, |_, entry| {
            forget(entry);
            Ok(entry.source.clone())
        });
        let left = self.arrive(source.await?, Cause::User, None).await?;
        let rest = match left {
            Some(_) => " The branch has more to review: :Teer lists it.",
            None => "",
        };
        Ok(Reply::said(item, format!("Committed {short}.{rest}")))
    }

    /// A commit message for the change of `item`: the agent's, written
    /// from the units and the repository's last subjects; the plain
    /// `Update <files>` one when no agent answers in time.
    async fn draft(&self, item: &str) -> Result<String> {
        let (input, plain, session, is_pr) = self
            .read(item, |r| {
                let levels = assess_all(r);
                let mut order: Vec<usize> = (0..r.units.len()).collect();
                order.sort_by_key(|&i| std::cmp::Reverse(levels[i].level));
                let plain = crate::commit::template_message(
                    &crate::commit::file_names(r),
                    &crate::commit::summaries(r, &order),
                );
                let session = r.agent_session.clone().unwrap_or_else(|| {
                    SessionRef::fresh(self.0.config.provider().name(), r.repo_root.clone())
                });
                let input = crate::commit::draft_input(r, &order);
                (input, plain, session, r.pr.is_some())
            })
            .await?;
        let (repo, cfg) = (input.repo.clone(), self.config_for(item));
        let agent =
            blocking(move || Ok(crate::start::discover_agent(&repo, is_pr, &cfg).ok())).await?;
        let Some(agent) = agent else {
            return Ok(plain);
        };
        let wait = crate::commit::DRAFT_TIMEOUT;
        match crate::commit::draft_message(agent.adapter, session, input, wait).await {
            Ok(message) => Ok(message),
            Err(why) => {
                self.log(&format!("draft {item}: {why}"));
                Ok(plain)
            }
        }
    }

    /// Connection `conn` ended: its editors are gone.
    fn left(&self, conn: u64) {
        let mut core = self.core();
        let mut items: Vec<String> = Vec::new();
        core.editors.retain(|e| {
            if e.conn == conn {
                items.push(e.item.clone());
            }
            e.conn != conn
        });
        drop(core);
        for item in items {
            self.tell(Change::Item(item));
        }
    }

    /// Take the one `send` item `item` can have on its way.
    fn sending<'a>(&'a self, item: &'a str) -> Result<Sending<'a>> {
        let mut sending = self.0.sending.lock().unwrap_or_else(|e| e.into_inner());
        if !sending.insert(item.to_string()) {
            bail!("the review is being finished: wait for it");
        }
        Ok(Sending { handle: self, item })
    }

    /// The client wrote proposed hunks of a unit into the working tree
    /// itself: mark them as put in and read the change again.
    async fn put_in(&self, item: &str, unit: &str, hunks: Vec<usize>) -> Result<()> {
        let proposal = self
            .read(item, |r| {
                let fix = r
                    .unit(unit)
                    .and_then(|u| u.dive.results.get(&DiveKind::Fix));
                fix.and_then(|d| d.proposal.clone())
            })
            .await?;
        let proposal = proposal.context("there is no proposed change on this unit")?;
        let hunks = if hunks.is_empty() {
            proposal.open()
        } else {
            hunks
        };
        if hunks.is_empty() {
            bail!("every proposed hunk is put in or suggested already");
        }
        if let Some(&i) = hunks.iter().find(|&&i| i >= proposal.hunks.len()) {
            bail!("not put in: there is no proposed hunk {}", i + 1);
        }
        let source = self
            .with(item, |review, entry| {
                if let Some(p) = review.proposal_mut(unit) {
                    for &i in &hunks {
                        if let Some(h) = p.hunks.get_mut(i) {
                            h.state = HunkState::Applied;
                        }
                    }
                }
                Ok(entry.source.clone())
            })
            .await?;
        // The code changed: the review is of what is there now.
        self.arrive(source, Cause::User, None).await?;
        Ok(())
    }

    /// Ask the agent for a proposed change on a unit and keep its answer
    /// with the unit. Needs an agent CLI (`teer setup`).
    async fn propose(&self, item: &str, unit: &str) -> Result<()> {
        let (job, session, repo, is_pr) = self
            .read(item, |r| {
                let u = r.unit(unit).with_context(|| format!("no unit {unit}"))?;
                let file = r
                    .file_of(u)
                    .context("the unit's file is not in the review")?;
                let root = r.repo_root.clone();
                let session = r.agent_session.clone().unwrap_or_else(|| {
                    SessionRef::fresh(self.0.config.provider().name(), root.clone())
                });
                let job =
                    crate::fix::propose::Job::new(r, u.clone(), file.clone(), session.cwd.clone());
                anyhow::Ok((job, session, root, r.pr.is_some()))
            })
            .await??;
        let cfg = self.0.config.clone();
        let agent = blocking(move || {
            crate::start::discover_agent(&repo, is_pr, &cfg).map_err(|why| anyhow!(why))
        })
        .await?;
        let (tx, mut rx) = mpsc::unbounded_channel();
        crate::fix::propose::run(agent.adapter, session, job, tx).await;
        use crate::review::dive::DiveEvent;
        while let Ok(ev) = rx.try_recv() {
            match ev {
                DiveEvent::Proposed {
                    id,
                    fingerprint,
                    text,
                    proposal,
                } => {
                    return self
                        .with(item, |review, _| {
                            let u = review
                                .unit_as_asked(&id, &fingerprint)
                                .context("the code changed while the agent wrote the change")?;
                            let result = DiveResult {
                                text,
                                sources: Vec::new(),
                                proposal: Some(*proposal),
                            };
                            u.dive.results.insert(DiveKind::Fix, result);
                            Ok(())
                        })
                        .await;
                }
                DiveEvent::Failed { error, .. } => bail!("{error}"),
                DiveEvent::Ready { .. } | DiveEvent::Progress { .. } => {}
            }
        }
        bail!("the agent gave no answer")
    }

    /// The full state a client starts from, with `review` when it follows
    /// one.
    fn state(&self, review: Option<ReviewState>) -> State {
        State {
            protocol: PROTOCOL_VERSION,
            build: self.0.build.clone(),
            items: self.items(),
            review,
        }
    }
}

/// A server that runs: its handle, and the task that ends when it stopped.
pub struct Running {
    pub handle: ServerHandle,
    done: tokio::task::JoinHandle<()>,
}

impl Running {
    /// Until the server stopped and its socket is gone.
    pub async fn wait(self) {
        let _ = self.done.await;
    }
}

/// How long a new server waits for the one before it to let the pid file go.
const TAKE_OVER: Duration = Duration::from_secs(3);

/// Start the server in `opts.paths.dir`: take the pid file, load the
/// inbox, listen on the socket. Fails when a server runs there already.
pub async fn start(opts: Options) -> Result<Running> {
    let paths = opts.paths;
    paths.guard_socket()?;
    // A server asked to restart is still on its way out.
    let begun = std::time::Instant::now();
    while let Err(pid) = store::claim_pid(&paths.pid())? {
        if begun.elapsed() > TAKE_OVER {
            bail!("a teer server runs already (pid {pid})");
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let listener = listen(&paths).inspect_err(|_| store::release_pid(&paths.pid()))?;
    let handle = ServerHandle(Arc::new(Shared {
        core: Mutex::new(Core {
            inbox: Inbox::new(store::load(&paths.inbox())),
            ..Core::default()
        }),
        paths,
        config: opts.config,
        build: opts.build,
        echo: opts.echo,
        changes: broadcast::channel(256).0,
        stop: signal::channel(None).0,
        building: Mutex::new(HashMap::new()),
        tools: Mutex::new(Tools::default()),
        config_file: OnceLock::new(),
        next_conn: AtomicU64::new(1),
        revision: AtomicU64::new(0),
        sending: Mutex::new(HashSet::new()),
    }));
    handle.log(&format!(
        "started: pid {}, build {}, {} in the inbox",
        std::process::id(),
        handle.0.build,
        handle.items().len()
    ));
    watch::spawn(handle.clone());
    prepare::spawn(handle.clone());
    let done = tokio::spawn(accept(handle.clone(), listener));
    Ok(Running { handle, done })
}

/// The socket, for the user alone (mode 0600): bound under another name
/// and moved into place once the mode is set.
fn listen(paths: &Paths) -> Result<UnixListener> {
    let socket = paths.socket();
    let mut name = socket.clone().into_os_string();
    name.push(format!(".{}", std::process::id()));
    let fresh = PathBuf::from(name);
    let _ = std::fs::remove_file(&fresh);
    let listener = UnixListener::bind(&fresh)
        .with_context(|| format!("can't listen on {}", socket.display()))?;
    std::fs::set_permissions(&fresh, std::fs::Permissions::from_mode(0o600))?;
    std::fs::rename(&fresh, &socket)?;
    Ok(listener)
}

/// Take clients until the server is asked to stop, then let them hear
/// `Bye` and remove the socket and the pid file.
async fn accept(handle: ServerHandle, listener: UnixListener) {
    let mut stop = handle.0.stop.subscribe();
    let mut clients = tokio::task::JoinSet::new();
    loop {
        tokio::select! {
            _ = async { stop.wait_for(|s| s.is_some()).await.is_ok() } => break,
            got = listener.accept() => match got {
                Ok((stream, _)) => {
                    clients.spawn(serve(handle.clone(), stream));
                }
                Err(e) => {
                    handle.log(&format!("accept failed: {e}"));
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
            },
            Some(_) = clients.join_next() => {}
        }
    }
    drop(listener);
    let _ = tokio::time::timeout(Duration::from_secs(1), async {
        while clients.join_next().await.is_some() {}
    })
    .await;
    // Lets the pull request checkouts go.
    handle.core().open.clear();
    let _ = std::fs::remove_file(handle.0.paths.socket());
    store::release_pid(&handle.0.paths.pid());
    handle.log("stopped");
}

async fn send(w: &mut OwnedWriteHalf, m: &Message) -> std::io::Result<()> {
    let mut line = serde_json::to_vec(m).map_err(std::io::Error::other)?;
    line.push(b'\n');
    w.write_all(&line).await
}

/// One client's connection.
struct Conn {
    handle: ServerHandle,
    w: OwnedWriteHalf,
    /// The item whose review this client follows.
    following: Option<String>,
    /// Its number, by which the server knows what it registered.
    id: u64,
}

impl Drop for Conn {
    fn drop(&mut self) {
        self.follow(None);
        self.handle.left(self.id);
    }
}

impl Conn {
    /// Follow `item`'s review, or none; the item followed before is told
    /// as closed.
    fn follow(&mut self, item: Option<String>) {
        let before = std::mem::replace(&mut self.following, item);
        if let Some(before) = before.filter(|b| Some(b) != self.following.as_ref()) {
            self.handle.tell(Change::Closed(before));
        }
    }

    /// Send the client what `change` means to it.
    async fn forward(&mut self, change: Change) -> std::io::Result<()> {
        let update = match change {
            Change::Item(id) => self.handle.item(&id).map(|item| Update::Item {
                item: Box::new(item),
            }),
            Change::Removed(id) => {
                if self.following.as_deref() == Some(&id) {
                    self.follow(None);
                }
                Some(Update::Removed { item: id })
            }
            Change::Review(id) if self.following.as_deref() == Some(&id) => (self.handle)
                .review_now(&id)
                .map(|review| Update::Review { review }),
            Change::Review(_) | Change::Opened(_) | Change::Prepared(_) | Change::Closed(_) => None,
        };
        match update {
            Some(update) => send(&mut self.w, &Message::Update { update }).await,
            None => Ok(()),
        }
    }

    /// The whole state again.
    async fn resend(&mut self) -> std::io::Result<()> {
        let review = (self.following.as_deref()).and_then(|id| self.handle.review_now(id));
        let state = self.handle.state(review);
        send(&mut self.w, &Message::State(state)).await
    }

    /// Send every change that waits, so an answer comes after the updates
    /// of what it answers.
    async fn flush(&mut self, changes: &mut broadcast::Receiver<Change>) -> std::io::Result<()> {
        loop {
            match changes.try_recv() {
                Ok(change) => self.forward(change).await?,
                Err(broadcast::error::TryRecvError::Lagged(_)) => self.resend().await?,
                Err(_) => return Ok(()),
            }
        }
    }
}

/// The answer to request `id`.
fn answer(id: u64, result: Result<Reply>) -> Message {
    match result {
        Ok(Reply {
            item,
            message,
            text,
        }) => Message::Done {
            r#for: id,
            item,
            message,
            text,
        },
        Err(e) => Message::Error {
            r#for: Some(id),
            message: format!("{e:#}"),
        },
    }
}

/// Talk to one client until it leaves or the server stops.
async fn serve(handle: ServerHandle, stream: UnixStream) {
    let (r, w) = stream.into_split();
    let mut lines = BufReader::new(r).lines();
    // Before the state is read, so no change between the two is lost.
    let mut changes = handle.subscribe();
    let mut stop = handle.0.stop.subscribe();
    let mut conn = Conn {
        handle: handle.clone(),
        w,
        following: None,
        id: handle.0.next_conn.fetch_add(1, Ordering::Relaxed),
    };
    let hello = tokio::time::timeout(Duration::from_secs(5), lines.next_line()).await;
    let Ok(Ok(Some(hello))) = hello else {
        return;
    };
    match serde_json::from_str(&hello) {
        Ok(Request::Hello { version, build, .. })
            if version == PROTOCOL_VERSION && build == handle.0.build => {}
        Ok(Request::Hello { version, build, .. }) => {
            let message = format!(
                "this server is build {} (protocol {PROTOCOL_VERSION}), the client is build {build} (protocol {version}): it restarts",
                handle.0.build
            );
            handle.log(&message);
            let bye = Message::Bye {
                reason: Bye::Restart,
                message,
            };
            let _ = send(&mut conn.w, &bye).await;
            handle.stop(Bye::Restart);
            return;
        }
        _ => {
            let error = Message::Error {
                r#for: None,
                message: "the first line must be a hello".into(),
            };
            let _ = send(&mut conn.w, &error).await;
            return;
        }
    }
    if conn.resend().await.is_err() {
        return;
    }
    // Answers of actions that run beside the connection (a model call).
    let (tx, mut late) = mpsc::unbounded_channel::<Message>();
    loop {
        let sent = tokio::select! {
            why = async { stop.wait_for(|s| s.is_some()).await.ok().and_then(|s| *s) } => {
                let reason = why.unwrap_or(Bye::Shutdown);
                let message = match reason {
                    Bye::Restart => "the server restarts for a client of another build",
                    Bye::Shutdown => "the server stops",
                };
                let bye = Message::Bye { reason, message: message.into() };
                let _ = send(&mut conn.w, &bye).await;
                return;
            }
            line = lines.next_line() => match line {
                Ok(Some(line)) => request(&mut conn, &mut changes, &tx, &line).await,
                Ok(None) | Err(_) => return,
            },
            Some(message) = late.recv() => {
                match conn.flush(&mut changes).await {
                    Ok(()) => send(&mut conn.w, &message).await,
                    Err(e) => Err(e),
                }
            }
            change = changes.recv() => match change {
                Ok(change) => conn.forward(change).await,
                Err(broadcast::error::RecvError::Lagged(_)) => conn.resend().await,
                Err(broadcast::error::RecvError::Closed) => return,
            },
        };
        if sent.is_err() {
            return;
        }
    }
}

/// Carry out one line of a client and answer it.
async fn request(
    conn: &mut Conn,
    changes: &mut broadcast::Receiver<Change>,
    late: &mpsc::UnboundedSender<Message>,
    line: &str,
) -> std::io::Result<()> {
    let handle = conn.handle.clone();
    let reply = match serde_json::from_str::<Request>(line) {
        Err(e) => Message::Error {
            r#for: None,
            message: format!("can't read the line: {e}"),
        },
        Ok(Request::Hello { .. }) => Message::Error {
            r#for: None,
            message: "hello comes once".into(),
        },
        Ok(Request::Event { id, event }) => {
            let item = handle.emit(event).await;
            answer(
                id,
                item.map(|item| Reply {
                    item,
                    ..Reply::default()
                }),
            )
        }
        // A model call, a message to a session, a post to GitHub: the
        // connection goes on while it runs.
        Ok(Request::Action {
            id,
            action: action @ (Action::Propose { .. } | Action::Finish { .. } | Action::Draft { .. }),
        }) => {
            let (late, conn) = (late.clone(), conn.id);
            tokio::spawn(async move {
                let _ = late.send(answer(id, handle.act(action, Some(conn)).await));
            });
            return Ok(());
        }
        // It follows the item already: its state again, and no client
        // opened anything.
        Ok(Request::Action {
            id,
            action: Action::Subscribe { item: Some(item) },
        }) if conn.following.as_ref() == Some(&item) => {
            let loaded = handle.load(&item).await;
            if loaded.is_ok() {
                conn.flush(changes).await?;
                conn.resend().await?;
            }
            answer(id, loaded.map(|()| Reply::item(item)))
        }
        Ok(Request::Action { id, action }) => {
            let follow = match &action {
                Action::Subscribe { item } => Some(item.clone()),
                _ => None,
            };
            let result = handle.act(action, Some(conn.id)).await;
            if let (Some(item), Ok(_)) = (follow, &result) {
                conn.follow(item);
                conn.flush(changes).await?;
                conn.resend().await?;
            }
            answer(id, result)
        }
    };
    conn.flush(changes).await?;
    send(&mut conn.w, &reply).await
}
