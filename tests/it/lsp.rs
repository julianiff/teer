//! `teer lsp`: the real program, driven as an editor drives it (JSON-RPC
//! over its stdin and stdout), against a server in a directory of its own
//! and a repository with a change. The review reaches the editor as
//! diagnostics, hover, code actions and code lenses; a decision made in
//! the editor reaches the server's other clients, and theirs the editor.

use std::io::BufReader;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use lsp_server::{Message, Notification, Request, RequestId};
use serde_json::{Value, json};
use teer::client::{Blocking, Client, Endpoint};
use teer::config::Config;
use teer::fix::model::{HunkState, ProposedHunk};
use teer::fix::{Proposal, Reason};
use teer::proto::{Action, BUILD, ClientKind, Decision};
use teer::review::model::{Change, DiveKind, DiveResult, LineRef, Marker, Prep, Range, Risk, Side};
use teer::server::store::{Paths, read_pid};
use teer::server::{Options, Running};

use crate::common::{FixtureRepo, isolate_env, teer_bin};

const PATIENCE: Duration = Duration::from_secs(30);

/// A server directory. Dropped, it kills the server process that still
/// runs there.
struct Home {
    dir: tempfile::TempDir,
}

impl Home {
    fn new() -> Home {
        isolate_env();
        Home {
            dir: tempfile::tempdir().unwrap(),
        }
    }

    fn paths(&self) -> Paths {
        Paths {
            dir: self.dir.path().join("data"),
        }
    }

    fn endpoint(&self) -> Endpoint {
        Endpoint {
            paths: self.paths(),
            program: teer_bin().to_path_buf(),
        }
    }

    /// A server in this process.
    async fn start(&self) -> Running {
        self.start_with(Config::default()).await
    }

    async fn start_with(&self, config: Config) -> Running {
        let opts = Options {
            paths: self.paths(),
            config,
            build: BUILD.to_string(),
            echo: false,
        };
        teer::server::start(opts).await.unwrap()
    }

    /// The pid of the server process that runs here.
    fn server_pid(&self) -> Option<u32> {
        read_pid(&self.paths().pid()).filter(|&pid| pid != std::process::id())
    }
}

impl Drop for Home {
    fn drop(&mut self) {
        // Beside the server that runs: two clients that found none each
        // started one, and the second waits a few seconds for the pid
        // file before it gives up. With the first one killed it would
        // take over and stay. Each is known by its data directory.
        let text = |c: &mut Command| {
            let out = c.output().map(|o| o.stdout).unwrap_or_default();
            String::from_utf8_lossy(&out).into_owned()
        };
        let servers = text(Command::new("pgrep").args(["-f", "teer server --detach"]));
        let ours = format!("TEER_DATA_DIR={}", self.paths().dir.display());
        let here = |pid: &&str| {
            let seen = text(Command::new("ps").args(["eww", "-o", "command=", "-p", pid]));
            seen.split_whitespace().any(|word| word == ours)
        };
        let waiting: Vec<&str> = servers.lines().filter(here).collect();
        let running = self.server_pid().map(|pid| pid.to_string());
        for pid in waiting.into_iter().chain(running.as_deref()) {
            let _ = Command::new("kill").args(["-9", pid]).status();
        }
    }
}

/// A repository on branch `feat` with two changed functions, not committed.
fn repo() -> FixtureRepo {
    let r = FixtureRepo::new();
    r.write("pay.py", "def pay(amount):\n    return amount\n")
        .write("tax.py", "def tax(amount):\n    return amount\n")
        .commit("init");
    r.git(&["checkout", "-q", "-b", "feat"]);
    r.write("pay.py", "def pay(amount):\n    return amount * 2\n")
        .write("tax.py", "def tax(amount):\n    return amount * 3\n");
    r
}

fn uri(path: &Path) -> String {
    format!("file://{}", path.display())
}

/// The editor's end of a `teer lsp` process. Dropped, it kills the process.
struct Editor {
    child: Child,
    /// `None`: the editor hung up.
    stdin: Option<ChildStdin>,
    from: mpsc::Receiver<Message>,
    /// What the server sent by itself, in order: notifications, requests.
    seen: Vec<Message>,
    next: i32,
}

impl Editor {
    /// Start `teer lsp` on the server of `home` and initialize it with
    /// `folder` as the workspace.
    fn start(home: &Home, folder: &Path, options: Value) -> Editor {
        let mut child = Command::new(teer_bin())
            .arg("lsp")
            .env("TEER_DATA_DIR", home.paths().dir)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .unwrap();
        let stdin = child.stdin.take().unwrap();
        let mut stdout = BufReader::new(child.stdout.take().unwrap());
        let (to, from) = mpsc::channel();
        std::thread::spawn(move || {
            while let Ok(Some(message)) = Message::read(&mut stdout) {
                if to.send(message).is_err() {
                    break;
                }
            }
        });
        let mut editor = Editor {
            child,
            stdin: Some(stdin),
            from,
            seen: Vec::new(),
            next: 1,
        };
        let params = json!({
            "processId": null,
            "rootUri": null,
            "workspaceFolders": [{ "uri": uri(folder), "name": "repo" }],
            "initializationOptions": options,
            "capabilities": { "workspace": { "codeLens": { "refreshSupport": true } } },
        });
        let hello = editor.request("initialize", params).unwrap();
        assert_eq!(hello["serverInfo"]["name"], "teer");
        let can = &hello["capabilities"];
        assert_eq!(can["hoverProvider"], true);
        assert_eq!(can["codeActionProvider"], true);
        let commands = can["executeCommandProvider"]["commands"]
            .as_array()
            .unwrap();
        assert!(commands.contains(&json!("teer.units")), "{commands:?}");
        editor.notify("initialized", json!({}));
        editor
    }

    fn write(&mut self, message: Message) {
        message.write(self.stdin.as_mut().unwrap()).unwrap();
    }

    fn notify(&mut self, method: &str, params: Value) {
        self.write(Notification::new(method.into(), params).into());
    }

    fn read(&mut self, why: &str) -> Message {
        let message = self.from.recv_timeout(PATIENCE);
        message.unwrap_or_else(|_| panic!("teer lsp sent nothing: {why}"))
    }

    /// Send a request and wait for its answer: the result, or the
    /// error's message.
    fn request(&mut self, method: &str, params: Value) -> Result<Value, String> {
        let id = RequestId::from(self.next);
        self.next += 1;
        self.write(Request::new(id.clone(), method.into(), params).into());
        loop {
            match self.read(method) {
                Message::Response(r) if r.id == id => {
                    return r.response_result.map_err(|e| e.message);
                }
                other => self.seen.push(other),
            }
        }
    }

    fn execute(&mut self, command: &str, arguments: Value) -> Result<Value, String> {
        let params = json!({ "command": command, "arguments": arguments });
        self.request("workspace/executeCommand", params)
    }

    /// The diagnostics published for `file` so far, the last ones last.
    fn published(&self, file: &Path) -> Vec<Vec<Value>> {
        let of = |m: &Message| match m {
            Message::Notification(n)
                if n.method == "textDocument/publishDiagnostics"
                    && n.params["uri"] == uri(file).as_str() =>
            {
                n.params["diagnostics"].as_array().cloned()
            }
            _ => None,
        };
        self.seen.iter().filter_map(of).collect()
    }

    /// Wait until the diagnostics of `file` are as `wanted` says; those.
    fn diagnostics(&mut self, file: &Path, wanted: impl Fn(&[Value]) -> bool) -> Vec<Value> {
        let begun = Instant::now();
        loop {
            if let Some(last) = self.published(file).pop()
                && wanted(&last)
            {
                return last;
            }
            assert!(
                begun.elapsed() < PATIENCE,
                "the diagnostics of {} did not come: {:?}",
                file.display(),
                self.published(file).last()
            );
            let message = self.read("diagnostics");
            self.seen.push(message);
        }
    }

    /// How often the server asked for `method`.
    fn asked(&self, method: &str) -> usize {
        let is = |m: &&Message| matches!(m, Message::Request(r) if r.method == method);
        self.seen.iter().filter(is).count()
    }

    /// Say shutdown and exit, as an editor that closes; the process ends
    /// well.
    fn close(mut self) {
        assert_eq!(self.request("shutdown", Value::Null), Ok(Value::Null));
        self.notify("exit", Value::Null);
        self.ended();
    }

    /// Close the pipe with no word, as an editor that dies; the process
    /// ends by itself.
    fn hang_up(mut self) {
        self.stdin = None;
        self.ended();
    }

    fn ended(&mut self) {
        let begun = Instant::now();
        loop {
            if let Some(status) = self.child.try_wait().unwrap() {
                assert!(status.success(), "{status}");
                return;
            }
            assert!(begun.elapsed() < PATIENCE, "teer lsp did not end");
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

impl Drop for Editor {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn at(file: &Path, line: u32) -> Value {
    json!({ "textDocument": { "uri": uri(file) }, "position": { "line": line, "character": 4 } })
}

fn on(file: &Path, line: u32, only: Value) -> Value {
    let here = json!({ "line": line, "character": 0 });
    let mut context = json!({ "diagnostics": [] });
    if !only.is_null() {
        context["only"] = only;
    }
    json!({
        "textDocument": { "uri": uri(file) },
        "range": { "start": here, "end": here },
        "context": context,
    })
}

fn titles(actions: &Value) -> Vec<&str> {
    let all = actions.as_array().unwrap().iter();
    all.map(|a| a["title"].as_str().unwrap()).collect()
}

const HINT: i64 = 4;
const WARNING: i64 = 2;

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_editor_shows_the_review_and_decides_on_it() {
    let home = Home::new();
    let server = home.start().await;
    let r = repo();
    let (pay, tax) = (r.path().join("pay.py"), r.path().join("tax.py"));

    // The inbox is empty: the language server opens the workspace's change.
    let mut editor = Editor::start(&home, &r.path(), json!({}));
    let first = editor.diagnostics(&pay, |d| !d.is_empty());
    assert_eq!(first.len(), 1, "one hint for a unit with no finding");
    let hint = &first[0];
    assert_eq!(hint["severity"], HINT);
    assert_eq!(hint["source"], "teer");
    let message = hint["message"].as_str().unwrap();
    assert!(
        message.starts_with("pay: ") && !message.contains("pending"),
        "{message}"
    );
    assert_eq!(hint["range"]["start"], json!({"line": 0, "character": 0}));
    editor.diagnostics(&tax, |d| d.len() == 1);
    let items = server.handle.items();
    assert_eq!(items.len(), 1);
    let id = items[0].id.clone();

    // The model's part, as prepare would put it in: a statement on line 2
    // and a proposed change.
    let found = server.handle.change(&id, |review| {
        let u = (review.units.iter_mut())
            .find(|u| u.symbol == "pay")
            .unwrap();
        u.prep = Prep::Ready;
        u.summary = Some("Pays twice the amount.".into());
        u.changes = vec![Change {
            marker: Marker::Changed,
            statement: "Doubles the amount\nfor every caller.".into(),
            evidence: vec![LineRef {
                side: Side::New,
                line: 2,
            }],
            risk: Risk::High,
        }];
        let proposal = Proposal {
            reason: Reason::Statements,
            summary: "Pay the amount once.".into(),
            hunks: vec![ProposedHunk {
                file: "pay.py".into(),
                lines: Range::new(2, 2),
                old: "amount * 2".into(),
                new: "amount".into(),
                why: "no doubling".into(),
                parses: true,
                state: HunkState::Proposed,
            }],
            dropped: 0,
        };
        let result = DiveResult {
            text: proposal.summary.clone(),
            sources: Vec::new(),
            proposal: Some(proposal),
        };
        u.dive.results.insert(DiveKind::Fix, result);
        u.id.clone()
    });
    let unit = found.await.unwrap();

    // The finding is a warning on the line it cites; the hint is gone.
    let with = editor.diagnostics(&pay, |d| d.iter().any(|d| d["severity"] == WARNING));
    assert_eq!(with.len(), 1);
    assert_eq!(with[0]["message"], "Doubles the amount");
    assert_eq!(with[0]["range"]["start"]["line"], 1);
    assert_eq!(with[0]["range"]["end"], json!({"line": 2, "character": 0}));
    assert_eq!(with[0]["data"], json!({"unit": unit, "finding": 0}));

    // Hover: all of it.
    let hover = editor.request("textDocument/hover", at(&pay, 1)).unwrap();
    assert_eq!(hover["contents"]["kind"], "markdown");
    // Each new review has the editor read the code lenses again.
    assert!(editor.asked("workspace/codeLens/refresh") >= 2);
    let text = hover["contents"]["value"].as_str().unwrap();
    for part in [
        "**pay** (function, changed)",
        "Pays twice the amount.",
        "1. *high, changed, line 2*: Doubles the amount\n   for every caller.",
        "Proposed change: Pay the amount once.",
    ] {
        assert!(text.contains(part), "no {part:?} in {text}");
    }
    assert_eq!(hover["range"]["start"]["line"], 0);
    let nothing = editor.request("textDocument/hover", at(&pay, 7));
    assert_eq!(nothing, Ok(Value::Null), "no unit on that line");
    let outside = Path::new("/somewhere/else.py");
    let nothing = editor.request("textDocument/hover", at(outside, 0));
    assert_eq!(nothing, Ok(Value::Null));

    // Code lens: level and state above the unit.
    let whole = json!({ "textDocument": { "uri": uri(&pay) } });
    let lenses = editor.request("textDocument/codeLens", whole.clone());
    let lenses = lenses.unwrap();
    assert_eq!(lenses.as_array().unwrap().len(), 1);
    let title = lenses[0]["command"]["title"].as_str().unwrap();
    assert!(!title.contains("pending"), "{title}");
    assert_eq!(lenses[0]["range"]["start"]["line"], 0);

    // Code actions: the decisions, the marks, and the proposed hunk as
    // an edit the editor applies.
    let actions = editor.request("textDocument/codeAction", on(&pay, 1, Value::Null));
    let actions = actions.unwrap();
    assert_eq!(
        titles(&actions),
        [
            "teer: accept",
            "teer: flag",
            "teer: note…",
            "teer: mark finding useful: Doubles the amount",
            "teer: mark finding not useful: Doubles the amount",
            "teer: put in proposed change: no doubling",
        ]
    );
    assert_eq!(
        actions[0]["command"],
        json!({"title": "teer: accept", "command": "teer.accept", "arguments": [{"unit": unit}]})
    );
    let quick = json!(["quickfix"]);
    let fixes = editor.request("textDocument/codeAction", on(&pay, 1, quick));
    let fixes = fixes.unwrap();
    assert_eq!(
        titles(&fixes),
        ["teer: put in proposed change: no doubling"]
    );
    let edits = &fixes[0]["edit"]["changes"][uri(&pay)];
    assert_eq!(
        *edits,
        json!([{
            "range": {
                "start": {"line": 1, "character": 11},
                "end": {"line": 1, "character": 21},
            },
            "newText": "amount",
        }])
    );
    // The editor has the file open with other text: the edit is for that.
    let opened = json!({ "textDocument": {
        "uri": uri(&pay), "languageId": "python", "version": 1,
        "text": "# paid\ndef pay(amount):\n    return amount * 2\n",
    }});
    editor.notify("textDocument/didOpen", opened);
    let fixes = editor.request("textDocument/codeAction", on(&pay, 1, json!(["quickfix"])));
    let moved = &fixes.unwrap()[0]["edit"]["changes"][uri(&pay)][0]["range"];
    assert_eq!(moved["start"], json!({"line": 2, "character": 11}));
    let closed = json!({ "textDocument": { "uri": uri(&pay) } });
    editor.notify("textDocument/didClose", closed);

    // The units, for the editor's list.
    let units = editor.execute("teer.units", json!([])).unwrap();
    let units = units.as_array().unwrap();
    assert_eq!(units.len(), 2);
    let row = units.iter().find(|u| u["id"] == unit.as_str()).unwrap();
    let level = row["level"].as_str().unwrap();
    assert!(["close", "look", "routine"].contains(&level), "{level}");
    let mut same = row.clone();
    same["level"] = Value::Null;
    assert_eq!(
        same,
        json!({
            "id": unit,
            "file": pay,
            "uri": uri(&pay),
            "symbol": "pay",
            "kind": "function",
            "status": "changed",
            "level": null,
            "state": "pending",
            "label": title,
            "text": "Pays twice the amount.",
            "range": {
                "start": {"line": 0, "character": 0},
                "end": {"line": 2, "character": 0},
            },
            "findingLine": 1,
            "findings": 1,
        })
    );

    // A second client of the server follows the same review.
    let mut other = Client::connect(&home.endpoint(), ClientKind::Tui)
        .await
        .unwrap();
    let follow = Action::Subscribe {
        item: Some(id.clone()),
    };
    other.act(follow).await.unwrap();
    let of = |c: &Client, symbol: &str| {
        let review = c.state().review.as_ref().unwrap();
        let unit = review.units.iter().find(|u| u.symbol == symbol);
        unit.unwrap().clone()
    };

    // A note with the text as the second argument, a mark, then accept by
    // place: each reaches the other client.
    let no_text = editor.execute("teer.note", json!([{ "unit": unit }]));
    assert_eq!(no_text, Err("teer needs the text of the note".into()));
    let note = json!([{ "unit": unit }, "why times two?"]);
    assert_eq!(editor.execute("teer.note", note), Ok(Value::Null));
    let mark = json!([{ "unit": unit, "finding": 0, "useful": true }]);
    assert_eq!(editor.execute("teer.useful", mark), Ok(Value::Null));
    let hover = editor.request("textDocument/hover", at(&pay, 1)).unwrap();
    let text = hover["contents"]["value"].as_str().unwrap();
    assert!(text.contains("line 2, marked useful*"), "{text}");
    assert!(text.contains("Your note: why times two?"), "{text}");
    let here = json!([{ "uri": uri(&pay), "line": 1 }]);
    assert_eq!(editor.execute("teer.accept", here.clone()), Ok(Value::Null));
    editor.diagnostics(&pay, |d| d.is_empty());
    until(&mut other, |c| of(c, "pay").decision == Decision::Accepted).await;
    assert_eq!(of(&other, "pay").note.unwrap().text, "why times two?");
    assert_eq!(of(&other, "pay").findings[0].useful, Some(true));
    let lenses = editor.request("textDocument/codeLens", whole).unwrap();
    let title = lenses[0]["command"]["title"].as_str().unwrap();
    assert!(title.ends_with(" · accepted"), "{title}");
    let actions = editor.request("textDocument/codeAction", on(&pay, 0, Value::Null));
    assert_eq!(
        titles(&actions.unwrap())[..2],
        ["teer: flag", "teer: take the flag back"]
    );

    // Next: the one unit that still waits; from there, none other.
    let next = editor.execute("teer.next", here).unwrap();
    assert_eq!(next["uri"], uri(&tax).as_str());
    assert_eq!(next["range"]["start"], json!({"line": 0, "character": 0}));
    let there = json!([{ "uri": uri(&tax), "line": 0 }]);
    assert_eq!(editor.execute("teer.next", there), Ok(Value::Null));

    // A flag made in the other client arrives as new diagnostics.
    let flag = Action::Flag {
        item: id.clone(),
        unit: of(&other, "tax").id,
    };
    other.act(flag).await.unwrap();
    let flagged = editor.diagnostics(&tax, |d| {
        let said = d.first().and_then(|d| d["message"].as_str());
        said.is_some_and(|m| m.ends_with(", flagged"))
    });
    assert_eq!(flagged.len(), 1);
    let actions = editor.request("textDocument/codeAction", on(&tax, 1, Value::Null));
    assert_eq!(
        titles(&actions.unwrap()),
        ["teer: accept", "teer: remove flag", "teer: note…"]
    );

    // What teer does not know says so.
    let unknown = editor.execute("teer.accept", json!([{ "unit": "no::unit" }]));
    assert_eq!(
        unknown,
        Err("there is no changed unit of the review".into())
    );
    let unknown = editor.request("textDocument/definition", at(&pay, 1));
    assert_eq!(unknown, Err("teer has no textDocument/definition".into()));

    editor.close();
    server.handle.shutdown();
    server.wait().await;
}

/// Read `client`'s messages until its state is as `wanted` says.
async fn until(client: &mut Client, wanted: impl Fn(&Client) -> bool) {
    while !wanted(client) {
        let message = tokio::time::timeout(PATIENCE, client.recv()).await;
        message.expect("no message in time").unwrap();
    }
}

#[test]
fn a_saved_file_is_read_again_and_no_hint_comes_when_switched_off() {
    let home = Home::new();
    let r = repo();
    let tax = r.path().join("tax.py");

    // No server runs: the language server starts one.
    let options = json!({ "pendingUnits": false });
    let mut editor = Editor::start(&home, &r.path(), options);
    let units = |editor: &mut Editor| {
        let units = editor.execute("teer.units", json!([])).unwrap();
        units.as_array().unwrap().clone()
    };
    let wait = |editor: &mut Editor, n: usize| {
        let begun = Instant::now();
        while units(editor).len() != n {
            assert!(begun.elapsed() < PATIENCE, "never {n} units");
            std::thread::sleep(Duration::from_millis(20));
        }
    };
    wait(&mut editor, 2);
    assert!(home.server_pid().is_some(), "a server process");
    assert!(editor.published(&tax).is_empty(), "no finding, no hint");

    // A third function is saved: the review has it.
    r.write("fee.py", "def fee(amount):\n    return 1\n");
    let saved = json!({ "textDocument": { "uri": uri(&r.path().join("fee.py")) } });
    editor.notify("textDocument/didSave", saved);
    wait(&mut editor, 3);
    let flag = json!([{ "uri": uri(&tax), "line": 1 }]);
    assert_eq!(editor.execute("teer.flag", flag), Ok(Value::Null));
    let rows = units(&mut editor);
    let row = rows.iter().find(|u| u["symbol"] == "tax").unwrap();
    assert_eq!(row["state"], "flagged");
    assert!(editor.published(&tax).is_empty());
    editor.close();
}

#[test]
fn outside_a_repository_it_stays_quiet() {
    let home = Home::new();
    let folder = tempfile::tempdir().unwrap();
    let file: PathBuf = folder.path().join("notes.py");
    std::fs::write(&file, "x = 1\n").unwrap();

    let mut editor = Editor::start(&home, folder.path(), json!({}));
    assert_eq!(
        editor.request("textDocument/hover", at(&file, 0)),
        Ok(Value::Null)
    );
    let actions = editor.request("textDocument/codeAction", on(&file, 0, Value::Null));
    assert_eq!(actions, Ok(Value::Null));
    assert_eq!(editor.execute("teer.units", json!([])), Ok(json!([])));
    assert_eq!(editor.execute("teer.next", json!([])), Ok(Value::Null));
    let accept = editor.execute("teer.accept", json!([{ "uri": uri(&file), "line": 0 }]));
    assert_eq!(accept, Err("teer has no review of this folder".into()));
    let saved = json!({ "textDocument": { "uri": uri(&file) } });
    editor.notify("textDocument/didSave", saved);
    assert_eq!(editor.request("shutdown", Value::Null), Ok(Value::Null));
    assert!(editor.seen.is_empty(), "{:?}", editor.seen);
    assert!(home.server_pid().is_none(), "no server was started");
    assert!(!home.paths().socket().exists());
}

/// A `file:` URI as an editor writes it: what is no plain letter is
/// percent-encoded.
fn encoded(path: &Path) -> String {
    let mut text = String::from("file://");
    for &b in path.to_string_lossy().as_bytes() {
        if b.is_ascii_alphanumeric() || b"-._~/".contains(&b) {
            text.push(b as char);
        } else {
            text.push_str(&format!("%{b:02X}"));
        }
    }
    text
}

fn doc(uri: &str) -> Value {
    json!({ "textDocument": { "uri": uri } })
}

fn says_flagged(list: &[Value]) -> bool {
    let said = list.first().and_then(|d| d["message"].as_str());
    said.is_some_and(|m| m.ends_with(", flagged"))
}

/// Wait until `wanted` holds.
async fn eventually(what: &str, wanted: impl Fn() -> bool) {
    let begun = Instant::now();
    while !wanted() {
        assert!(begun.elapsed() < PATIENCE, "never: {what}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

const OLD_LINE: &str = "    ä = '𝛑'; return amount * 2\n";

/// The model's part on unit `pay` of `päy tax.py`: a statement on line 3,
/// one on removed code, and a proposed change of line 3.
fn describe(review: &mut teer::review::model::Review) -> String {
    let u = (review.units.iter_mut())
        .find(|u| u.symbol == "pay")
        .unwrap();
    u.prep = Prep::Ready;
    let change = |statement: &str, side, line, risk| Change {
        marker: Marker::Changed,
        statement: statement.into(),
        evidence: vec![LineRef { side, line }],
        risk,
    };
    u.changes = vec![
        change("Doubles the amount", Side::New, 3, Risk::High),
        change("Drops the plain return", Side::Old, 3, Risk::Low),
    ];
    let proposal = Proposal {
        reason: Reason::Statements,
        summary: "Pay the amount once.".into(),
        hunks: vec![ProposedHunk {
            file: "päy tax.py".into(),
            lines: Range::new(3, 3),
            old: "amount * 2".into(),
            new: "amount * 1".into(),
            why: "no doubling".into(),
            parses: true,
            state: HunkState::Proposed,
        }],
        dropped: 0,
    };
    let result = DiveResult {
        text: proposal.summary.clone(),
        sources: Vec::new(),
        proposal: Some(proposal),
    };
    u.dive.results.insert(DiveKind::Fix, result);
    u.id.clone()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn places_are_lines_from_zero_and_utf16_columns_and_a_hunk_put_in_is_told() {
    let home = Home::new();
    let server = home.start().await;
    let r = FixtureRepo::new();
    let head = "# ä\ndef pay(amount):\n";
    r.write("päy tax.py", &format!("{head}    ä = '𝛑'; return amount\n"))
        .commit("init");
    r.git(&["checkout", "-q", "-b", "feat"]);
    r.write("päy tax.py", &format!("{head}{OLD_LINE}"));
    let pay = r.path().join("päy tax.py");
    let there = encoded(&pay);
    assert!(there.ends_with("/p%C3%A4y%20tax.py"), "{there}");

    // The editor says where it listens: the item names it.
    let options = json!({ "editor": "/tmp/nvim.test.0" });
    let mut editor = Editor::start(&home, &r.path(), options);
    let of = |editor: &Editor| {
        let all = editor.seen.iter().filter_map(|m| match m {
            Message::Notification(n) if n.method == "textDocument/publishDiagnostics" => {
                assert_eq!(n.params["uri"], there.as_str(), "the editor's own name");
                n.params["diagnostics"].as_array().cloned()
            }
            _ => None,
        });
        // Each one is looked at, not only the last.
        all.collect::<Vec<_>>().pop()
    };
    let wait = |editor: &mut Editor, wanted: &dyn Fn(&[Value]) -> bool| loop {
        if let Some(list) = of(editor).filter(|l| wanted(l)) {
            return list;
        }
        let message = editor.read("diagnostics");
        editor.seen.push(message);
    };
    let hint = wait(&mut editor, &|l| l.len() == 1);
    // The unit is lines 2 and 3; the editor counts from 0.
    assert_eq!(
        hint[0]["range"]["start"],
        json!({"line": 1, "character": 0})
    );
    let id = server.handle.items()[0].id.clone();
    let listens = || server.handle.items()[0].editor.clone();
    eventually("the editor's address", || listens().is_some()).await;
    assert_eq!(listens().as_deref(), Some("/tmp/nvim.test.0"));

    let unit = server.handle.change(&id, describe).await.unwrap();
    let list = wait(&mut editor, &|l| l.len() == 2);
    // Both on line 3: the one cites it, the other cites removed code and
    // is where the change touched the unit, not on the unit's first line.
    for (d, message) in list
        .iter()
        .zip(["Doubles the amount", "Drops the plain return"])
    {
        assert_eq!(d["message"], message);
        assert_eq!(d["range"]["start"], json!({"line": 2, "character": 0}));
        assert_eq!(d["range"]["end"], json!({"line": 3, "character": 0}));
    }
    // Hover with the cursor past the wide characters of the line.
    let past =
        json!({ "textDocument": { "uri": there }, "position": { "line": 2, "character": 30 } });
    let hover = editor.request("textDocument/hover", past).unwrap();
    assert_eq!(hover["range"]["start"], json!({"line": 1, "character": 0}));
    assert_eq!(hover["range"]["end"], json!({"line": 3, "character": 0}));
    let lenses = editor.request("textDocument/codeLens", doc(&there));
    assert_eq!(lenses.unwrap()[0]["range"]["start"]["line"], 1);

    // The proposed change as an edit: `ä` is one UTF-16 unit, `𝛑` two.
    let fix = |editor: &mut Editor| {
        let here = json!({ "line": 2, "character": 0 });
        let params = json!({
            "textDocument": { "uri": there },
            "range": { "start": here, "end": here },
            "context": { "diagnostics": [], "only": ["quickfix"] },
        });
        editor.request("textDocument/codeAction", params).unwrap()
    };
    let fixes = fix(&mut editor);
    assert_eq!(fixes.as_array().unwrap().len(), 1);
    let edits = &fixes[0]["edit"]["changes"][there.as_str()];
    let range = json!({
        "start": {"line": 2, "character": 21},
        "end": {"line": 2, "character": 31},
    });
    assert_eq!(*edits, json!([{ "range": range, "newText": "amount * 1" }]));
    let command = &fixes[0]["command"];
    assert_eq!(command["command"], "teer.applied");
    assert_eq!(command["arguments"], json!([{ "unit": unit, "hunk": 0 }]));

    // The editor makes the edit in its buffer and runs the command, then
    // the user takes the edit back and saves: nothing was put in.
    let new_line = OLD_LINE.replace("* 2", "* 1");
    let text = |line: &str, version: u32| {
        json!({
            "textDocument": { "uri": there, "languageId": "python", "version": version },
            "contentChanges": [{ "text": format!("{head}{line}") }],
        })
    };
    let mut opened = text(OLD_LINE, 1);
    opened["textDocument"]["text"] = format!("{head}{OLD_LINE}").into();
    editor.notify("textDocument/didOpen", opened);
    editor.notify("textDocument/didChange", text(&new_line, 2));
    let run = |editor: &mut Editor| {
        let arguments = command["arguments"].clone();
        assert_eq!(editor.execute("teer.applied", arguments), Ok(Value::Null));
    };
    run(&mut editor);
    editor.notify("textDocument/didChange", text(OLD_LINE, 3));
    let before = server.handle.review(&id).await.unwrap().revision;
    editor.notify("textDocument/didSave", doc(&there));
    // The save has the server read the change again, and no more.
    let begun = Instant::now();
    while server.handle.review(&id).await.unwrap().revision == before {
        assert!(begun.elapsed() < PATIENCE, "the change was not read again");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let state = |review: &teer::review::model::Review| {
        let fix = &review.unit(&unit).unwrap().dive.results[&DiveKind::Fix];
        fix.proposal.as_ref().unwrap().hunks[0].state
    };
    let held = server.handle.read(&id, state).await.unwrap();
    assert_eq!(held, HunkState::Proposed);
    assert_eq!(fix(&mut editor).as_array().unwrap().len(), 1);

    // The edit again, and the file is saved with it: the server marks the
    // hunk as put in, and the editor offers it no more.
    editor.notify("textDocument/didChange", text(&new_line, 4));
    run(&mut editor);
    let held = server.handle.read(&id, state).await.unwrap();
    assert_eq!(held, HunkState::Proposed, "not saved yet");
    r.write("päy tax.py", &format!("{head}{new_line}"));
    editor.notify("textDocument/didSave", doc(&there));
    let begun = Instant::now();
    while server.handle.read(&id, state).await.unwrap() != HunkState::Applied {
        assert!(begun.elapsed() < PATIENCE, "the server was not told");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let begun = Instant::now();
    while !fix(&mut editor).as_array().unwrap().is_empty() {
        assert!(begun.elapsed() < PATIENCE, "still offered");
    }
    let here =
        json!({ "textDocument": { "uri": there }, "position": { "line": 2, "character": 0 } });
    let hover = editor.request("textDocument/hover", here).unwrap();
    let said = hover["contents"]["value"].as_str().unwrap();
    assert!(said.contains("line 3 (put in): no doubling"), "{said}");

    // A finding the unit does not have.
    let mark = json!([{ "unit": unit, "finding": 7, "useful": true }]);
    let no = editor.execute("teer.useful", mark);
    assert_eq!(no, Err("the unit has no finding 8".into()));

    // The editor closes: its address goes with the connection.
    editor.close();
    eventually("no address", || listens().is_none()).await;
    server.handle.shutdown();
    server.wait().await;
}

#[test]
fn a_file_outside_the_review_has_nothing() {
    let home = Home::new();
    let r = FixtureRepo::new();
    r.write("pay.py", "def pay(amount):\n    return amount\n")
        .write("same.py", "def same():\n    return 1\n")
        .commit("init");
    r.git(&["checkout", "-q", "-b", "feat"]);
    let (pay, same) = (r.path().join("pay.py"), r.path().join("same.py"));

    // Nothing changed yet: no review, and no word about it.
    let mut editor = Editor::start(&home, &r.path(), json!({}));
    assert_eq!(editor.execute("teer.units", json!([])), Ok(json!([])));
    r.write("pay.py", "def pay(amount):\n    return amount * 2\n");
    editor.notify("textDocument/didSave", doc(&uri(&pay)));
    editor.diagnostics(&pay, |d| d.len() == 1);

    // A file of the repository the change does not touch.
    let opened = json!({ "textDocument": {
        "uri": uri(&same), "languageId": "python", "version": 1,
        "text": "def same():\n    return 1\n",
    }});
    editor.notify("textDocument/didOpen", opened);
    assert_eq!(
        editor.request("textDocument/hover", at(&same, 0)),
        Ok(Value::Null)
    );
    let lenses = editor.request("textDocument/codeLens", doc(&uri(&same)));
    assert_eq!(lenses, Ok(json!([])));
    let actions = editor.request("textDocument/codeAction", on(&same, 0, Value::Null));
    assert_eq!(actions, Ok(Value::Null));
    let accept = editor.execute("teer.accept", json!([{ "uri": uri(&same), "line": 0 }]));
    assert_eq!(accept, Err("there is no changed unit of the review".into()));
    // A file of no repository, and a buffer with no file.
    for other in ["file:///somewhere/else.py", "untitled:Untitled-1"] {
        let here =
            json!({ "textDocument": { "uri": other }, "position": { "line": 0, "character": 0 } });
        assert_eq!(editor.request("textDocument/hover", here), Ok(Value::Null));
        assert_eq!(
            editor.request("textDocument/codeLens", doc(other)),
            Ok(Value::Null)
        );
        editor.notify("textDocument/didSave", doc(other));
    }
    assert!(editor.published(&same).is_empty());

    // The change is taken back: the item leaves, and its diagnostics.
    r.write("pay.py", "def pay(amount):\n    return amount\n");
    editor.notify("textDocument/didSave", doc(&uri(&pay)));
    editor.diagnostics(&pay, |d| d.is_empty());
    assert_eq!(editor.execute("teer.units", json!([])), Ok(json!([])));
    editor.close();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_file_changed_on_disk_moves_what_the_editor_shows() {
    let home = Home::new();
    let mut config = Config::default();
    config.fix_loop.quiet_seconds = 0.2;
    let server = home.start_with(config).await;
    let r = repo();
    let tax = r.path().join("tax.py");
    let mut editor = Editor::start(&home, &r.path(), json!({}));
    let first = editor.diagnostics(&tax, |d| d.len() == 1);
    assert_eq!(first[0]["range"]["start"]["line"], 0);

    // An agent writes the file; the editor is told nothing. The server's
    // watch reads the change again and the unit is where it is now. (The
    // watch measures from its first look: a write before that is missed.)
    let log = home.paths().log();
    let watched = || std::fs::read_to_string(&log).is_ok_and(|l| l.contains("tree watch of"));
    eventually("the tree watch", watched).await;
    r.write(
        "tax.py",
        "import os\n\n\ndef tax(amount):\n    return amount * 3\n",
    );
    let moved = editor.diagnostics(&tax, |d| {
        d.first().is_some_and(|d| d["range"]["start"]["line"] != 0)
    });
    let unit = moved.iter().find(|d| {
        let said = d["message"].as_str().unwrap();
        said.starts_with("tax: ")
    });
    assert_eq!(unit.unwrap()["range"]["start"]["line"], 3, "{moved:?}");
    // Line 1 is the import now: no unit there.
    let above = editor.request("textDocument/hover", at(&tax, 0));
    assert_eq!(above, Ok(Value::Null));
    let hover = editor.request("textDocument/hover", at(&tax, 4)).unwrap();
    let said = hover["contents"]["value"].as_str().unwrap();
    assert!(said.contains("**tax**"), "{said}");
    editor.close();
    server.handle.shutdown();
    server.wait().await;
}

#[test]
fn the_server_stops_and_the_editor_goes_on() {
    let home = Home::new();
    let r = repo();
    let (pay, tax) = (r.path().join("pay.py"), r.path().join("tax.py"));
    let mut editor = Editor::start(&home, &r.path(), json!({}));
    editor.diagnostics(&pay, |d| d.len() == 1);
    // Some changes, so the review's revision is well above a new server's.
    for n in 0..6 {
        let note = json!([{ "uri": uri(&pay), "line": 1 }, format!("note {n}")]);
        assert_eq!(editor.execute("teer.note", note), Ok(Value::Null));
    }
    let first = home.server_pid().unwrap();
    assert!(teer::client::kill_server(&home.endpoint()).unwrap());
    assert!(home.server_pid().is_none());

    // What the editor has stays, and it can still be read.
    let hover = editor.request("textDocument/hover", at(&pay, 1)).unwrap();
    let said = hover["contents"]["value"].as_str().unwrap();
    assert!(said.contains("Your note: note 5"), "{said}");
    assert_eq!(editor.published(&pay).last().unwrap().len(), 1);

    // A decision starts the server again; the editor shows its review,
    // though that server counts its revisions from the start.
    let here = json!([{ "uri": uri(&pay), "line": 1 }]);
    assert_eq!(editor.execute("teer.accept", here), Ok(Value::Null));
    editor.diagnostics(&pay, |d| d.is_empty());
    let second = home.server_pid().unwrap();
    assert_ne!(first, second);

    // The editor follows the new server: a flag of another client comes.
    let flag = |symbol: &str| {
        let mut other = Blocking::connect(&home.endpoint(), ClientKind::Cli).unwrap();
        let item = other.state().items[0].id.clone();
        let follow = Action::Subscribe {
            item: Some(item.clone()),
        };
        other.act(follow).unwrap();
        let review = other.state().review.as_ref().unwrap();
        let unit = review.units.iter().find(|u| u.symbol == symbol).unwrap();
        let unit = unit.id.clone();
        other.act(Action::Flag { item, unit }).unwrap();
    };
    flag("tax");
    editor.diagnostics(&tax, says_flagged);

    // The server is killed with no goodbye. A file opened in the editor
    // is enough to follow a new one.
    let _ = Command::new("kill")
        .args(["-9", &second.to_string()])
        .status();
    let begun = Instant::now();
    while teer::server::store::process_alive(second) {
        assert!(begun.elapsed() < PATIENCE, "the server did not die");
        std::thread::sleep(Duration::from_millis(20));
    }
    let opened = json!({ "textDocument": {
        "uri": uri(&pay), "languageId": "python", "version": 1,
        "text": "def pay(amount):\n    return amount * 2\n",
    }});
    editor.notify("textDocument/didOpen", opened);
    let begun = Instant::now();
    while home.server_pid().is_none_or(|pid| pid == second) {
        assert!(begun.elapsed() < PATIENCE, "no new server");
        std::thread::sleep(Duration::from_millis(20));
    }
    flag("pay");
    editor.diagnostics(&pay, says_flagged);
    editor.close();
}

#[test]
fn two_editors_start_at_once_and_see_each_other() {
    let home = Home::new();
    let r = repo();
    let (pay, tax) = (r.path().join("pay.py"), r.path().join("tax.py"));
    // No server runs: both start one, and one of the two stays.
    let (mut a, mut b) = std::thread::scope(|s| {
        let start = || Editor::start(&home, &r.path(), json!({}));
        let (a, b) = (s.spawn(start), s.spawn(start));
        (a.join().unwrap(), b.join().unwrap())
    });
    a.diagnostics(&pay, |d| d.len() == 1);
    b.diagnostics(&pay, |d| d.len() == 1);
    let ep = home.endpoint();
    let inbox = Blocking::attach(&ep, ClientKind::Cli).unwrap().unwrap();
    assert_eq!(inbox.state().items.len(), 1, "one item for both");
    drop(inbox);

    // A decision in the one is in the other, both ways.
    let here = json!([{ "uri": uri(&pay), "line": 1 }]);
    assert_eq!(a.execute("teer.accept", here), Ok(Value::Null));
    a.diagnostics(&pay, |d| d.is_empty());
    b.diagnostics(&pay, |d| d.is_empty());
    let there = json!([{ "uri": uri(&tax), "line": 0 }]);
    assert_eq!(b.execute("teer.flag", there.clone()), Ok(Value::Null));
    a.diagnostics(&tax, says_flagged);
    b.diagnostics(&tax, says_flagged);

    // The one dies with no word: its process ends, the other goes on.
    a.hang_up();
    assert_eq!(b.execute("teer.unflag", there), Ok(Value::Null));
    b.diagnostics(&tax, |d| !says_flagged(d));
    let rows = b.execute("teer.units", json!([])).unwrap();
    let states: Vec<&str> = (rows.as_array().unwrap().iter())
        .map(|u| u["state"].as_str().unwrap())
        .collect();
    assert_eq!(states.len(), 2);
    assert!(states.contains(&"accepted") && states.contains(&"pending"));
    b.close();
}
