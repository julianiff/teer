//! `teer lsp`: a language server over stdio, so an editor shows a review
//! with what it has already. A finding is a diagnostic on its lines, a
//! unit's reasons and statements are its hover, accept / flag / note are
//! code actions, a proposed change is a code action with an edit, and a
//! code lens above a unit says its level and state.
//!
//! It is one more client of the teer server ([`crate::client::Blocking`]
//! with [`crate::proto::ClientKind::Lsp`]): it translates the review of
//! the item the workspace folder belongs to, and opens that item when the
//! inbox does not have it. Outside a git repository it says nothing. One
//! thread answers the editor; a second one follows the server and
//! publishes the diagnostics again when the review changes in any client.
//!
//! How an editor starts it: run `teer lsp` with the repository as the
//! workspace folder (the first one counts), for every file type. In
//! Neovim: `vim.lsp.config('teer', { cmd = { 'teer', 'lsp' }, root_markers
//! = { '.git' } })`, then `vim.lsp.enable('teer')`. The initialization
//! option `pendingUnits = false` leaves out the hint on a unit that has no
//! finding. The option `editor` is where the editor listens (Neovim's
//! `v:servername`): the server then names it on the item
//! ([`Action::Editor`]), so another client can send it to a file and line.
//!
//! The server may leave while the editor runs. What the editor has then
//! stays as it is; the next file opened or saved, or the next command,
//! starts the server and follows it again.
//!
//! `workspace/executeCommand`. The first argument names the unit:
//! `{"unit": "<id>"}`, or `{"uri": "file://…", "line": 12}` (from 0) for
//! the unit at a place.
//! - `teer.accept`, `teer.flag`, `teer.unflag` (pending again).
//! - `teer.note`: the text is `text` of the first argument or a string as
//!   the second one; an empty text deletes the note.
//! - `teer.useful`: `finding` (its index in the unit) and `useful` (`true`,
//!   `false`, or left out for no mark).
//! - `teer.applied`: the editor put proposed hunk `hunk` (its index in the
//!   unit's proposed change) into the file. The code action of a proposed
//!   change runs it after its edit. The server is told once the file is
//!   saved with the hunk in it ([`Action::Applied`]).
//! - `teer.next`: the location of the next pending unit, the most critical
//!   first, after the unit of the first argument when there is one; `null`
//!   when none waits.
//! - `teer.units`: each unit in the review's order as `{id, file, uri,
//!   symbol, kind, status, level, state, label, text, range, findingLine,
//!   findings}`. `file` is absolute, `level` is `close`, `look`, `routine`
//!   or `same`, `state` is `pending`, `accepted` or `flagged`, `label` is
//!   the code lens (`close look`, `close look · flagged`), `range` is a range of the
//!   protocol (`null` for removed code), `findingLine` (from 0) is the
//!   first line a finding cites, and `findings` counts them.

mod paths;
mod view;

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use anyhow::{Context, Result, anyhow, bail};
use lsp_server::{Connection, ErrorCode, Message, Notification, Request, Response};
use lsp_types::{
    CodeActionParams, CodeLensOptions, CodeLensParams, Diagnostic, ExecuteCommandOptions,
    ExecuteCommandParams, HoverParams, HoverProviderCapability, InitializeParams, Range,
    SaveOptions, ServerCapabilities, TextDocumentSyncCapability, TextDocumentSyncKind,
    TextDocumentSyncOptions, Uri,
};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::client::{Blocking, Endpoint};
use crate::proto::{
    self, Action, ClientKind, Decision, HunkState, Item, ItemKey, ReviewState, Target, Turn,
    UnitState, Update,
};
use paths::Workspace;

const ACCEPT: &str = "teer.accept";
const FLAG: &str = "teer.flag";
const UNFLAG: &str = "teer.unflag";
const NOTE: &str = "teer.note";
const USEFUL: &str = "teer.useful";
const APPLIED: &str = "teer.applied";
const NEXT: &str = "teer.next";
const UNITS: &str = "teer.units";

/// Serve the editor on stdin and stdout until it says exit.
pub fn run() -> Result<()> {
    let ep = Endpoint::user()?;
    let (conn, io) = Connection::stdio();
    serve(conn, &ep)?;
    io.join()?;
    Ok(())
}

/// Serve the editor at the other end of `conn`, as a client of the server
/// at `ep`.
fn serve(conn: Connection, ep: &Endpoint) -> Result<()> {
    let (id, params) = conn.initialize_start()?;
    let params: InitializeParams = serde_json::from_value(params)?;
    let out = Outbox::new(&conn);
    let mut server = Server::new(ep.clone(), &params, out.clone());
    conn.initialize_finish(
        id,
        json!({
            "capabilities": capabilities(),
            "serverInfo": { "name": "teer", "version": proto::BUILD },
        }),
    )?;
    server.follow();
    for message in &conn.receiver {
        match message {
            Message::Request(request) => {
                if conn.handle_shutdown(&request)? {
                    break;
                }
                let Request { id, method, params } = request;
                let response = match server.request(&method, params) {
                    Some(Ok(result)) => Response::new_ok(id, result),
                    Some(Err(e)) => {
                        Response::new_err(id, ErrorCode::RequestFailed as i32, format!("{e:#}"))
                    }
                    None => Response::new_err(
                        id,
                        ErrorCode::MethodNotFound as i32,
                        format!("teer has no {method}"),
                    ),
                };
                let sent = conn.sender.send(response.into());
                sent.map_err(|_| anyhow!("the editor is gone"))?;
            }
            Message::Notification(n) => server.notification(&n.method, n.params),
            Message::Response(_) => {}
        }
    }
    // The thread that follows the server holds the way to the editor
    // too: closed, the writer ends.
    out.close();
    Ok(())
}

fn capabilities() -> ServerCapabilities {
    let commands = [ACCEPT, FLAG, UNFLAG, NOTE, USEFUL, APPLIED, NEXT, UNITS];
    ServerCapabilities {
        // The text of an open file: where a proposed hunk goes into it.
        text_document_sync: Some(TextDocumentSyncCapability::Options(
            TextDocumentSyncOptions {
                open_close: Some(true),
                change: Some(TextDocumentSyncKind::FULL),
                save: Some(SaveOptions::default().into()),
                ..Default::default()
            },
        )),
        hover_provider: Some(HoverProviderCapability::Simple(true)),
        code_action_provider: Some(lsp_types::CodeActionProviderCapability::Simple(true)),
        code_lens_provider: Some(CodeLensOptions {
            resolve_provider: Some(false),
        }),
        execute_command_provider: Some(ExecuteCommandOptions {
            commands: commands.map(String::from).to_vec(),
            ..Default::default()
        }),
        ..Default::default()
    }
}

fn locked<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

type Send = Box<dyn Fn(Message) + std::marker::Send>;

/// The way to the editor, for both threads.
#[derive(Clone)]
struct Outbox {
    send: Arc<Mutex<Option<Send>>>,
    /// The number of the next request to the editor.
    next: Arc<AtomicU64>,
}

impl Outbox {
    fn new(conn: &Connection) -> Outbox {
        let sender = conn.sender.clone();
        let send: Send = Box::new(move |m| {
            let _ = sender.send(m);
        });
        Outbox {
            send: Arc::new(Mutex::new(Some(send))),
            next: Arc::default(),
        }
    }

    fn send(&self, message: Message) {
        if let Some(send) = &*locked(&self.send) {
            send(message);
        }
    }

    fn notify(&self, method: &str, params: Value) {
        self.send(Notification::new(method.to_string(), params).into());
    }

    /// Ask the editor for something; its answer is not read.
    fn request(&self, method: &str) {
        let id = format!("teer-{}", self.next.fetch_add(1, Ordering::Relaxed));
        self.send(Request::new(id.into(), method.to_string(), Value::Null).into());
    }

    /// A line for the editor's log of this server: nothing the user is
    /// shown.
    fn log(&self, text: &str) {
        let kind = lsp_types::MessageType::LOG;
        let params = json!({ "type": kind, "message": format!("teer: {text}") });
        self.notify("window/logMessage", params);
    }

    fn close(&self) {
        *locked(&self.send) = None;
    }
}

/// What the editor has of the review now.
#[derive(Default)]
struct Shown {
    review: Option<Arc<ReviewState>>,
    /// The diagnostics published, by file of the review: a file that
    /// loses its last one is told so.
    published: BTreeMap<PathBuf, Vec<Diagnostic>>,
    /// The server that sent `review` left: the next one counts its
    /// revisions from the start again.
    left: bool,
}

/// The review on the editor's side: both threads show through it.
#[derive(Clone)]
struct Screen {
    ws: Arc<Workspace>,
    out: Outbox,
    shown: Arc<Mutex<Shown>>,
    /// The initialization option `pendingUnits`.
    pending_units: bool,
    /// The editor reads the code lenses again when asked to.
    lens_refresh: bool,
    /// The initialization option `editor`: where the editor listens.
    editor: Option<String>,
}

impl Screen {
    /// Show `review` (`None`: no review): publish the diagnostics of each
    /// file whose diagnostics changed, and have the code lenses read again.
    /// A review older than the one shown is left out: two connections
    /// bring the reviews, and the slower one may be behind.
    fn show(&self, review: Option<&ReviewState>) {
        let mut shown = locked(&self.shown);
        if shown.review.as_deref() == review {
            return;
        }
        if let (Some(new), Some(had)) = (review, shown.review.as_deref())
            && !shown.left
            && new.item == had.item
            && new.revision < had.revision
        {
            return;
        }
        shown.left = false;
        let mut now = review
            .map(|r| view::diagnostics(r, self.pending_units))
            .unwrap_or_default();
        let cleared: Vec<PathBuf> = (shown.published.keys())
            .filter(|file| !now.contains_key(*file))
            .cloned()
            .collect();
        for file in cleared {
            now.insert(file, Vec::new());
        }
        for (file, list) in &now {
            if shown.published.get(file) != Some(list) {
                self.out.notify(
                    "textDocument/publishDiagnostics",
                    json!({ "uri": self.ws.uri(file), "diagnostics": list }),
                );
            }
        }
        now.retain(|_, list| !list.is_empty());
        shown.published = now;
        shown.review = review.cloned().map(Arc::new);
        if self.lens_refresh {
            self.out.request("workspace/codeLens/refresh");
        }
    }

    fn review(&self) -> Option<Arc<ReviewState>> {
        locked(&self.shown).review.clone()
    }

    /// The server left. What is shown stays; the review of the next
    /// server is shown whatever its revision.
    fn server_left(&self) {
        locked(&self.shown).left = true;
    }
}

/// Whether `item` is the change in the workspace: the branch its worktree
/// is on now, or the pull request teer checked out there.
fn ours(item: &Item, ws: &Workspace) -> bool {
    match &item.key {
        ItemKey::Change {
            worktree, branch, ..
        } => *worktree == ws.root && *branch == crate::git::current_branch(&ws.root),
        ItemKey::Pr { .. } => item.repo == ws.root && item.problem.is_none(),
    }
}

/// Have the server read the workspace's change again, or add it to the
/// inbox; the item's id. An item whose fix is out is left as it is (the
/// server compares the agent's work with what it holds), and so is a pull
/// request.
fn refresh(client: &mut Blocking, ws: &Workspace) -> Result<String> {
    let held = (client.state().items.iter()).find(|i| ours(i, ws));
    if let Some(item) = held
        && (item.turn == Turn::Theirs || matches!(item.key, ItemKey::Pr { .. }))
    {
        return Ok(item.id.clone());
    }
    let target = Target::Repo {
        path: ws.root.clone(),
        base: None,
    };
    let id = client.act(Action::Open { target })?;
    id.context("the server named no item")
}

fn subscribe(client: &mut Blocking, item: String) -> Result<String> {
    let action = Action::Subscribe {
        item: Some(item.clone()),
    };
    client.act(action)?;
    Ok(item)
}

/// [`subscribe`] on the connection that stays, which also says where the
/// editor listens: the server keeps that while the connection lives.
fn attach(client: &mut Blocking, item: String, screen: &Screen) -> Result<String> {
    let item = subscribe(client, item)?;
    if let Some(address) = &screen.editor {
        let action = Action::Editor {
            item: item.clone(),
            address: Some(address.clone()),
        };
        // The review is shown without it too.
        if let Err(e) = client.act(action) {
            screen.out.log(&format!("{e:#}"));
        }
    }
    Ok(item)
}

/// Follow the server until it leaves: keep `screen` at the review of the
/// workspace's item.
fn follow(ep: &Endpoint, screen: &Screen) -> Result<()> {
    let mut client = Blocking::connect(ep, ClientKind::Lsp)?;
    let found = refresh(&mut client, &screen.ws).and_then(|id| attach(&mut client, id, screen));
    // Nothing to review there is one of these: no item, and no word.
    let mut item = found.map_err(|e| screen.out.log(&format!("{e:#}"))).ok();
    // Only a message that brings a review is shown: the state between
    // two of them is older than what an action of the editor showed.
    let mut fresh = true;
    loop {
        if fresh {
            let review = client.state().review.as_ref();
            screen.show(review.filter(|r| Some(&r.item) == item.as_ref()));
        }
        fresh = match client.recv()? {
            proto::Message::Bye { .. } => return Ok(()),
            proto::Message::Update {
                update: Update::Item { item: changed },
            } if Some(&changed.id) != item.as_ref() && ours(&changed, &screen.ws) => {
                let found = attach(&mut client, changed.id.clone(), screen);
                item = found.map_err(|e| screen.out.log(&format!("{e:#}"))).ok();
                true
            }
            proto::Message::Update {
                update: Update::Removed { item: gone },
            } if Some(&gone) == item.as_ref() => {
                item = None;
                true
            }
            proto::Message::Update {
                update: Update::Review { .. },
            }
            | proto::Message::State(_) => true,
            _ => false,
        };
    }
}

/// The unit a command is about.
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct Args {
    unit: Option<String>,
    uri: Option<Uri>,
    /// From 0.
    line: Option<u32>,
    text: Option<String>,
    finding: Option<usize>,
    useful: Option<bool>,
    hunk: Option<usize>,
}

/// A proposed hunk the editor put into a file ([`APPLIED`]): the server
/// is told when the file is saved with it.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct Put {
    item: String,
    unit: String,
    hunk: usize,
    file: PathBuf,
    /// The hunk's new text: in the saved file, or the edit was taken back.
    new: String,
}

/// Tell the server each hunk of `puts`, one action per unit. Whether all
/// of it went well: the server read the change again.
fn tell_applied(client: &mut Blocking, puts: &[Put], out: &Outbox) -> bool {
    let mut units: BTreeMap<(&str, &str), Vec<usize>> = BTreeMap::new();
    for p in puts {
        units.entry((&p.item, &p.unit)).or_default().push(p.hunk);
    }
    let mut well = !units.is_empty();
    for ((item, unit), hunks) in units {
        let action = Action::Applied {
            item: item.to_string(),
            unit: unit.to_string(),
            hunks,
        };
        if let Err(e) = client.act(action) {
            out.log(&format!("{e:#}"));
            well = false;
        }
    }
    well
}

struct Server {
    ep: Endpoint,
    /// `None`: the workspace folder is in no git repository.
    screen: Option<Screen>,
    /// The text of each open file of the review, with the URI the editor
    /// has for it.
    open: HashMap<PathBuf, (Uri, String)>,
    /// The hunks put in that wait for their file to be saved.
    put: BTreeSet<Put>,
    /// A thread follows the server.
    following: Arc<AtomicBool>,
}

impl Server {
    fn new(ep: Endpoint, params: &InitializeParams, out: Outbox) -> Server {
        #[allow(deprecated)]
        let folder = (params.workspace_folders.iter().flatten().next())
            .map(|f| &f.uri)
            .or(params.root_uri.as_ref())
            .and_then(paths::path_of)
            .or_else(|| params.root_path.as_ref().map(PathBuf::from));
        let option = |name: &str| {
            let options = params.initialization_options.as_ref();
            options.and_then(|o| o.get(name)).and_then(Value::as_bool)
        };
        let editor = (params.initialization_options.as_ref())
            .and_then(|o| o.get("editor"))
            .and_then(Value::as_str)
            .filter(|a| !a.trim().is_empty())
            .map(String::from);
        let workspace = params.capabilities.workspace.as_ref();
        let lens_refresh = workspace
            .and_then(|w| w.code_lens.as_ref())
            .and_then(|l| l.refresh_support)
            .unwrap_or(false);
        let screen = folder
            .and_then(|dir| Workspace::find(&dir))
            .map(|ws| Screen {
                ws: Arc::new(ws),
                out,
                shown: Arc::default(),
                pending_units: option("pendingUnits").unwrap_or(true),
                lens_refresh,
                editor,
            });
        Server {
            ep,
            screen,
            open: HashMap::new(),
            put: BTreeSet::new(),
            following: Arc::default(),
        }
    }

    /// Start the thread that follows the server, when none runs: at the
    /// start, and again after the server left.
    fn follow(&self) {
        let Some(screen) = self.screen.clone() else {
            return;
        };
        if self.following.swap(true, Ordering::SeqCst) {
            return;
        }
        let (ep, following) = (self.ep.clone(), self.following.clone());
        std::thread::spawn(move || {
            let end = follow(&ep, &screen);
            screen.server_left();
            following.store(false, Ordering::SeqCst);
            match end {
                Ok(()) => screen.out.log("the teer server left"),
                Err(e) => screen.out.log(&format!("{e:#}")),
            }
        });
    }

    /// Answer a request of the editor; `None` for one teer does not have.
    fn request(&mut self, method: &str, params: Value) -> Option<Result<Value>> {
        fn with<P: serde::de::DeserializeOwned>(
            params: Value,
            f: impl FnOnce(P) -> Result<Value>,
        ) -> Result<Value> {
            f(serde_json::from_value(params)?)
        }
        Some(match method {
            "textDocument/hover" => with(params, |p| self.hover(p)),
            "textDocument/codeAction" => with(params, |p| self.code_actions(p)),
            "textDocument/codeLens" => with(params, |p| self.code_lenses(p)),
            "workspace/executeCommand" => with(params, |p| self.execute(p)),
            _ => return None,
        })
    }

    fn notification(&mut self, method: &str, params: Value) {
        let file = |uri: &Value| {
            let uri: Uri = serde_json::from_value(uri.clone()).ok()?;
            let file = self.screen.as_ref()?.ws.file(&uri)?;
            Some((file, uri))
        };
        let Some((file, uri)) = file(&params["textDocument"]["uri"]) else {
            return;
        };
        let text = |v: &Value| v.as_str().map(String::from);
        match method {
            "textDocument/didOpen" => {
                if let Some(text) = text(&params["textDocument"]["text"]) {
                    self.open.insert(file, (uri, text));
                }
                // The server may have left since: follow the one there now.
                self.follow();
            }
            // Full sync: the last change is the whole text.
            "textDocument/didChange" => {
                let last = params["contentChanges"].as_array().and_then(|c| c.last());
                if let Some(text) = last.and_then(|c| text(&c["text"])) {
                    self.open.insert(file, (uri, text));
                }
            }
            "textDocument/didClose" => {
                self.open.remove(&file);
                // What was put into it is in the saved file, or the
                // editor closed it without a save.
                if self.put.iter().any(|p| p.file == file) {
                    self.read_again(None);
                }
            }
            "textDocument/didSave" => self.read_again(Some(&file)),
            _ => {}
        }
    }

    /// The text of `file` on disk.
    fn saved(&self, file: &Path) -> Option<String> {
        let root = &self.screen.as_ref()?.ws.root;
        std::fs::read_to_string(root.join(file)).ok()
    }

    /// Whether the editor has `file` open with a text that is not the
    /// saved one.
    fn unsaved(&self, file: &Path) -> bool {
        let open = self.open.get(file);
        open.is_some_and(|(_, text)| self.saved(file).as_ref() != Some(text))
    }

    /// A file of the workspace was saved (`saved`, when the editor named
    /// it): the review is of what is there now. The hunks put into a
    /// saved file are told to the server, which reads the change again
    /// then. Beside the editor's requests, since the server splits the
    /// change again.
    fn read_again(&mut self, saved: Option<&Path>) {
        let Some(screen) = self.screen.clone() else {
            return;
        };
        let waits = |p: &Put| Some(p.file.as_path()) != saved && self.unsaved(&p.file);
        let (wait, ready): (BTreeSet<Put>, BTreeSet<Put>) =
            self.put.iter().cloned().partition(waits);
        self.put = wait;
        // Not in the file: the edit was taken back before the save.
        let is_in = |p: &Put| {
            self.saved(&p.file)
                .is_some_and(|text| text.contains(&p.new))
        };
        let ready: Vec<Put> = ready.into_iter().filter(is_in).collect();
        let ep = self.ep.clone();
        std::thread::spawn(move || {
            if let Ok(mut client) = Blocking::connect(&ep, ClientKind::Lsp)
                && !tell_applied(&mut client, &ready, &screen.out)
            {
                // Nothing left to review is no failure: the item leaves.
                let _ = refresh(&mut client, &screen.ws);
            }
        });
        self.follow();
    }

    /// The review and the file of `uri` in it; `None` when there is no
    /// review, or the file is outside the workspace.
    fn place(&self, uri: &Uri) -> Option<(&Screen, Arc<ReviewState>, PathBuf)> {
        let screen = self.screen.as_ref()?;
        Some((screen, screen.review()?, screen.ws.file(uri)?))
    }

    fn hover(&self, p: HoverParams) -> Result<Value> {
        let at = p.text_document_position_params;
        let Some((_, review, file)) = self.place(&at.text_document.uri) else {
            return Ok(Value::Null);
        };
        let unit = view::unit_at(&review, &file, at.position.line);
        Ok(match unit.and_then(|u| Some((u, u.new_range?))) {
            Some((u, lines)) => json!({
                "contents": { "kind": "markdown", "value": view::hover(u) },
                "range": view::span(lines),
            }),
            None => Value::Null,
        })
    }

    fn code_lenses(&self, p: CodeLensParams) -> Result<Value> {
        let Some((_, review, file)) = self.place(&p.text_document.uri) else {
            return Ok(Value::Null);
        };
        let mut lenses: Vec<(Range, String)> = (review.units.iter())
            .filter(|u| u.file == file)
            .filter_map(|u| Some((view::head(u.new_range?), view::lens_title(u))))
            .collect();
        lenses.sort_by_key(|(range, _)| range.start.line);
        // A lens that only says something: its command has no name.
        let lens = |(range, title)| json!({ "range": range, "command": { "title": title, "command": "" } });
        Ok(lenses.into_iter().map(lens).collect())
    }

    /// The text of `file` as the editor has it, else as it is saved, and
    /// the URI to edit it by.
    fn text(&self, screen: &Screen, file: &PathBuf) -> Option<(Uri, String)> {
        match self.open.get(file) {
            Some(open) => Some(open.clone()),
            None => {
                let text = std::fs::read_to_string(screen.ws.root.join(file)).ok()?;
                Some((screen.ws.uri(file), text))
            }
        }
    }

    fn code_actions(&self, p: CodeActionParams) -> Result<Value> {
        let Some((screen, review, file)) = self.place(&p.text_document.uri) else {
            return Ok(Value::Null);
        };
        let Some(u) = view::unit_in(&review, &file, p.range) else {
            return Ok(Value::Null);
        };
        let wanted = |kind: &str| match &p.context.only {
            Some(only) => only.iter().any(|k| {
                let k = k.as_str();
                kind == k || (kind.strip_prefix(k)).is_some_and(|rest| rest.starts_with('.'))
            }),
            None => true,
        };
        let mut actions = Vec::new();
        if wanted("") {
            let command = |title: &str, command: &str, more: Value| {
                let mut argument = json!({ "unit": u.id });
                if let (Some(a), Some(more)) = (argument.as_object_mut(), more.as_object()) {
                    a.extend(more.clone());
                }
                let title = format!("teer: {title}");
                json!({
                    "title": title,
                    "command": { "title": title, "command": command, "arguments": [argument] },
                })
            };
            let none = Value::Null;
            match u.decision {
                Decision::Pending => {
                    actions.push(command("accept", ACCEPT, none.clone()));
                    actions.push(command("flag", FLAG, none.clone()));
                }
                Decision::Flagged => {
                    actions.push(command("accept", ACCEPT, none.clone()));
                    actions.push(command("remove flag", UNFLAG, none.clone()));
                }
                Decision::Accepted => {
                    actions.push(command("flag", FLAG, none.clone()));
                    actions.push(command("take the flag back", UNFLAG, none.clone()));
                }
            }
            // The editor's plugin asks for the text and gives it as the
            // second argument.
            actions.push(command("note…", NOTE, none));
            // The findings under the cursor, else each one of the unit.
            let under: Vec<usize> = (p.context.diagnostics.iter())
                .filter(|d| d.source.as_deref() == Some(view::SOURCE))
                .filter_map(|d| d.data.as_ref())
                .filter(|data| data["unit"] == u.id.as_str())
                .filter_map(|data| data["finding"].as_u64())
                .map(|i| i as usize)
                .collect();
            for (i, f) in u.findings.iter().enumerate() {
                if !under.is_empty() && !under.contains(&i) {
                    continue;
                }
                let about = view::brief(&f.statement, 60);
                for (mark, words) in [(true, "useful"), (false, "not useful")] {
                    if f.useful != Some(mark) {
                        let title = format!("mark finding {words}: {about}");
                        let more = json!({ "finding": i, "useful": mark });
                        actions.push(command(&title, USEFUL, more));
                    }
                }
            }
        }
        if wanted("quickfix") {
            let hunks = u.proposal.iter().flat_map(|p| p.hunks.iter().enumerate());
            for (i, h) in hunks.filter(|(_, h)| h.state == HunkState::Proposed) {
                let found = self.text(screen, &h.file);
                let Some((uri, edit)) =
                    found.and_then(|(uri, text)| Some((uri, view::hunk_edit(&text, h)?)))
                else {
                    continue;
                };
                let about = if h.why.is_empty() {
                    format!("{} line {}", h.file.display(), h.lines.start)
                } else {
                    view::brief(&h.why, 60)
                };
                // The editor makes the edit, then runs the command: the
                // server learns that the hunk is in.
                let title = format!("teer: put in proposed change: {about}");
                actions.push(json!({
                    "title": title,
                    "kind": "quickfix",
                    "edit": { "changes": { uri.as_str(): [edit] } },
                    "command": {
                        "title": title,
                        "command": APPLIED,
                        "arguments": [{ "unit": u.id, "hunk": i }],
                    },
                }));
            }
        }
        Ok(Value::Array(actions))
    }

    fn execute(&mut self, p: ExecuteCommandParams) -> Result<Value> {
        // A lens that only says something.
        if p.command.is_empty() {
            return Ok(Value::Null);
        }
        let mut args: Args = match p.arguments.first() {
            Some(first) if first.is_object() => serde_json::from_value(first.clone())?,
            _ => Args::default(),
        };
        let said = p.arguments.iter().find_map(Value::as_str);
        if let Some(text) = said {
            args.text = Some(text.to_string());
        }
        let screen = self.screen.clone();
        let review = screen.as_ref().and_then(|s| Some((s, s.review()?)));
        let Some((screen, review)) = review else {
            return match p.command.as_str() {
                NEXT => Ok(Value::Null),
                UNITS => Ok(json!([])),
                _ => bail!("teer has no review of this folder"),
            };
        };
        // The unit the arguments name, by id or by place.
        let unit = || -> Result<&UnitState> {
            let at = match (&args.unit, &args.uri, args.line) {
                (Some(id), ..) => review.units.iter().find(|u| u.id == *id),
                (None, Some(uri), Some(line)) => {
                    (screen.ws.file(uri)).and_then(|file| view::unit_at(&review, &file, line))
                }
                _ => bail!("teer needs the unit: `unit`, or `uri` and `line`"),
            };
            at.context("there is no changed unit of the review")
        };
        let (item, id) = (review.item.clone(), |u: &UnitState| u.id.clone());
        let action = match p.command.as_str() {
            ACCEPT => Action::Accept {
                item,
                unit: id(unit()?),
            },
            FLAG => Action::Flag {
                item,
                unit: id(unit()?),
            },
            UNFLAG => Action::Unflag {
                item,
                unit: id(unit()?),
            },
            NOTE => {
                // No text is no wish to delete the note: an editor
                // without the plugin ran the code action as it is.
                let text = args.text.clone();
                Action::Note {
                    item,
                    unit: id(unit()?),
                    text: Some(text.context("teer needs the text of the note")?),
                }
            }
            USEFUL => {
                let u = unit()?;
                let finding = args.finding.context("teer needs `finding`")?;
                if finding >= u.findings.len() {
                    bail!("the unit has no finding {}", finding + 1);
                }
                Action::Useful {
                    item,
                    unit: id(u),
                    finding,
                    useful: args.useful,
                }
            }
            APPLIED => {
                let u = unit()?;
                let hunk = args.hunk.context("teer needs `hunk`")?;
                let h = (u.proposal.as_ref())
                    .and_then(|p| p.hunks.get(hunk))
                    .context("the unit has no such proposed hunk")?;
                // Put in or suggested: the server knows.
                if h.state == HunkState::Proposed {
                    let (file, new) = (h.file.clone(), h.new.clone());
                    self.put.insert(Put {
                        item,
                        unit: id(u),
                        hunk,
                        file: file.clone(),
                        new,
                    });
                    // An open file waits for its save.
                    if !self.unsaved(&file) {
                        self.read_again(None);
                    }
                }
                return Ok(Value::Null);
            }
            NEXT => {
                let after = unit().ok().map(|u| u.id.as_str());
                let next = view::next_pending(&review, after);
                return Ok(match next.and_then(|u| Some((u, u.new_range?))) {
                    Some((u, lines)) => json!({
                        "uri": screen.ws.uri(&u.file),
                        "range": view::head(lines),
                    }),
                    None => Value::Null,
                });
            }
            UNITS => {
                let row = |u: &UnitState| {
                    json!({
                        "id": u.id,
                        "file": screen.ws.path(&u.file),
                        "uri": screen.ws.uri(&u.file),
                        "symbol": u.symbol,
                        "kind": u.kind,
                        "status": u.status,
                        "level": u.level,
                        "state": u.decision,
                        "label": view::lens_title(u),
                        "text": view::list_text(u),
                        "range": u.new_range.map(view::span),
                        "findingLine": view::first_finding_line(u),
                        "findings": u.findings.len(),
                    })
                };
                return Ok(review.units.iter().map(row).collect());
            }
            other => bail!("teer has no command {other}"),
        };
        // The server may have left since: follow the one this starts,
        // whatever it says to the action.
        self.follow();
        // A connection of its own: the one that follows waits in a read.
        // It follows the review too, so the answer comes after the
        // editor has what the action changed.
        let mut client = Blocking::connect(&self.ep, ClientKind::Lsp)?;
        subscribe(&mut client, review.item.clone())?;
        client.act(action)?;
        screen.show(client.state().review.as_ref());
        Ok(Value::Null)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn review(revision: u64, symbol: &str) -> ReviewState {
        let unit = json!({
            "id": format!("pay.py::{symbol}"), "file": "pay.py", "symbol": symbol,
            "kind": "function", "status": "changed", "new_range": { "start": 1, "end": 2 },
            "level": "look", "reasons": [], "decision": "pending", "auto_accepted": false,
            "findings": [], "prep": "not_requested",
        });
        let review = json!({
            "item": "i", "root": "/r", "base": "b", "head": "WORKTREE", "title": "t",
            "units": [unit], "can_undo": false, "revision": revision,
        });
        serde_json::from_value(review).unwrap()
    }

    /// A screen, and the editor's end: the messages it got so far.
    fn screen() -> (Screen, impl Fn() -> Vec<String>) {
        let (ours, editor) = Connection::memory();
        let screen = Screen {
            ws: Arc::new(Workspace::find(Path::new(env!("CARGO_MANIFEST_DIR"))).unwrap()),
            out: Outbox::new(&ours),
            shown: Arc::default(),
            pending_units: true,
            lens_refresh: false,
            editor: None,
        };
        let got = move || {
            let said = |m: Message| match m {
                Message::Notification(n) => n.params["diagnostics"][0]["message"]
                    .as_str()
                    .map(String::from),
                _ => None,
            };
            editor.receiver.try_iter().filter_map(said).collect()
        };
        (screen, got)
    }

    #[test]
    fn an_older_review_is_not_shown_over_a_newer_one() {
        let (screen, got) = screen();
        screen.show(Some(&review(4, "pay")));
        assert_eq!(got(), ["pay: worth a look"]);
        // The slower connection brings what was before.
        screen.show(Some(&review(3, "old")));
        assert_eq!(got(), [] as [&str; 0]);
        assert_eq!(screen.review().unwrap().revision, 4);
        screen.show(Some(&review(5, "tax")));
        assert_eq!(got(), ["tax: worth a look"]);
        // Another item's review counts for itself.
        let mut other = review(1, "fee");
        other.item = "j".into();
        screen.show(Some(&other));
        assert_eq!(got(), ["fee: worth a look"]);
    }

    #[test]
    fn a_new_server_counts_its_revisions_again() {
        let (screen, got) = screen();
        screen.show(Some(&review(40, "pay")));
        screen.server_left();
        assert_eq!(got(), ["pay: worth a look"]);
        screen.show(Some(&review(2, "tax")));
        assert_eq!(got(), ["tax: worth a look"]);
        // From here on its numbers count.
        screen.show(Some(&review(1, "old")));
        assert_eq!(got(), [] as [&str; 0]);
    }
}
