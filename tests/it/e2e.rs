//! The whole thing as a user meets it, on the real binary: a cold start,
//! an agent's Stop hook, a review by a client that is no Rust (JSON
//! lines on the socket), a restart in the middle, several changes at
//! once, the tree watch and the loop without a human.
//!
//! Nothing here uses teer's own client library: the commands are run as
//! processes and the client is a plain socket, so a test fails when the
//! parts no longer fit each other. Each test has a server directory and
//! a config file of its own; the server it started is killed when the
//! test ends. Tests marked `ignore` show a defect that is known.

use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use teer::server::store::Paths;

use crate::common::{FixtureRepo, isolate_env, teer_bin};

/// How long a test waits for what must come.
const PATIENCE: Duration = Duration::from_secs(30);

/// A server directory with its config file. Dropped, it kills the server
/// process that still runs there.
struct Home {
    dir: tempfile::TempDir,
}

impl Home {
    /// With the default config.
    fn new() -> Home {
        Home::with_config("")
    }

    fn with_config(config: &str) -> Home {
        isolate_env();
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("config.toml"), config).unwrap();
        Home { dir }
    }

    fn paths(&self) -> Paths {
        Paths {
            dir: self.dir.path().join("data"),
        }
    }

    /// `teer` on this directory's server. No notification, no GitHub,
    /// and the agents' folders are those of [`isolate_env`].
    fn command(&self, args: &[&str]) -> Command {
        let mut c = Command::new(teer_bin());
        c.args(args)
            .current_dir(self.dir.path())
            .env("TEER_DATA_DIR", self.paths().dir)
            .env("TEER_CONFIG", self.dir.path().join("config.toml"))
            .env("TEER_NO_NOTIFY", "1")
            .env("TEER_NO_GITHUB", "1")
            .env_remove("TEER_DEBUG")
            .env_remove("TEER_NO_SERVER");
        c
    }

    /// Run `teer` with `stdin` piped in.
    fn run(&self, args: &[&str], stdin: Option<&str>) -> Output {
        self.run_in(self.dir.path(), args, stdin)
    }

    /// [`Home::run`] from inside `cwd`.
    fn run_in(&self, cwd: &Path, args: &[&str], stdin: Option<&str>) -> Output {
        let mut child = self
            .command(args)
            .current_dir(cwd)
            .stdin(match stdin {
                Some(_) => Stdio::piped(),
                None => Stdio::null(),
            })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        if let Some(text) = stdin {
            // A hook that reads only the start of a huge payload closes
            // the pipe early: that is no failure of the test.
            let _ = child.stdin.take().unwrap().write_all(text.as_bytes());
        }
        child.wait_with_output().unwrap()
    }

    /// The stdout of a `teer` that must succeed.
    fn out(&self, args: &[&str]) -> String {
        let out = self.run(args, None);
        assert!(
            out.status.success(),
            "teer {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).unwrap()
    }

    /// `teer ls`, without the last line end.
    fn ls(&self) -> String {
        self.out(&["ls"]).trim_end().to_string()
    }

    /// `teer ls --json`: the items.
    fn items(&self) -> Vec<Value> {
        serde_json::from_str(&self.out(&["ls", "--json"])).unwrap()
    }

    /// The one item of the inbox.
    fn item(&self) -> Value {
        let mut items = self.items();
        assert_eq!(items.len(), 1, "{items:?}");
        items.remove(0)
    }

    /// The pid in the pid file.
    fn pid(&self) -> Option<u32> {
        let text = std::fs::read_to_string(self.paths().pid()).ok()?;
        text.trim().parse().ok()
    }

    fn log(&self) -> String {
        std::fs::read_to_string(self.paths().log()).unwrap_or_default()
    }

    /// What `teer server --print-socket --json` says: the socket, and
    /// what a client's `hello` must name.
    fn about(&self) -> Value {
        serde_json::from_str(&self.out(&["server", "--print-socket", "--json"])).unwrap()
    }

    /// Claude Code's Stop hook as `teer setup` installs it, with the
    /// JSON Claude Code writes to its stdin.
    fn hook(&self, repo: &Path, session: &str, active: bool) -> Output {
        let payload = json!({
            "session_id": session, "transcript_path": "/t.jsonl", "cwd": repo,
            "hook_event_name": "Stop", "stop_hook_active": active,
        });
        let args = ["notify", "--agent", "claude", "--wait", "20"];
        self.run(&args, Some(&payload.to_string()))
    }

    /// The hook, which must be quiet and leave one item: that item.
    fn stopped(&self, repo: &Path) -> Value {
        let out = self.hook(repo, "s1", false);
        assert!(out.status.success() && out.stdout.is_empty() && out.stderr.is_empty());
        self.item()
    }
}

impl Drop for Home {
    fn drop(&mut self) {
        if let Some(pid) = self.pid() {
            let _ = Command::new("kill").args(["-9", &pid.to_string()]).status();
        }
        // The socket of a long directory is in the temp dir.
        let _ = std::fs::remove_file(self.paths().socket());
    }
}

fn alive(pid: u32) -> bool {
    let out = Command::new("kill").args(["-0", &pid.to_string()]).output();
    out.unwrap().status.success()
}

/// Wait until `get` gives something.
fn eventually<T>(what: &str, mut get: impl FnMut() -> Option<T>) -> T {
    let begun = Instant::now();
    loop {
        if let Some(got) = get() {
            return got;
        }
        assert!(begun.elapsed() < PATIENCE, "never: {what}");
        std::thread::sleep(Duration::from_millis(40));
    }
}

/// A client that is no teer: JSON lines on the socket.
struct Wire {
    r: BufReader<UnixStream>,
    w: UnixStream,
    n: u64,
}

impl Wire {
    /// Connect to the server that runs, and say nothing yet.
    fn open(home: &Home) -> Wire {
        let socket = home.about()["socket"].as_str().unwrap().to_string();
        let w = UnixStream::connect(&socket).unwrap_or_else(|e| panic!("{socket}: {e}"));
        w.set_read_timeout(Some(PATIENCE)).unwrap();
        let r = BufReader::new(w.try_clone().unwrap());
        Wire { r, w, n: 0 }
    }

    /// Connect and say hello as `teer server --print-socket --json` tells
    /// a client to: the state that comes back.
    fn hello(home: &Home) -> (Wire, Value) {
        let about = home.about();
        let mut wire = Wire::open(home);
        wire.send(&json!({
            "type": "hello", "version": about["protocol"], "build": about["build"],
            "client": "cli",
        }));
        let state = wire.recv().expect("the state");
        assert_eq!(state["type"], "state", "{state}");
        (wire, state)
    }

    fn raw(&mut self, bytes: &[u8]) {
        self.w.write_all(bytes).unwrap();
    }

    fn send(&mut self, message: &Value) {
        self.raw(format!("{message}\n").as_bytes());
    }

    /// The next message; none when the server closed the connection.
    fn recv(&mut self) -> Option<Value> {
        let mut line = String::new();
        let n = self.r.read_line(&mut line).expect("a line in time");
        (n > 0).then(|| serde_json::from_str(&line).unwrap())
    }

    /// Send `action` and read up to its answer: the updates it caused,
    /// then its `done` or `error`.
    fn act(&mut self, action: Value) -> Vec<Value> {
        self.n += 1;
        self.send(&json!({"type": "action", "id": self.n, "action": action}));
        let mut got = Vec::new();
        loop {
            let m = self.recv().expect("an answer");
            let answer = matches!(m["type"].as_str(), Some("done" | "error"));
            let mine = m.get("for").is_none_or(|id| *id == json!(self.n));
            got.push(m);
            if answer && mine {
                return got;
            }
        }
    }

    /// [`Wire::act`] that must be done: the review among what came.
    fn done(&mut self, action: Value) -> Value {
        let got = self.act(action.clone());
        let last = got.last().unwrap();
        assert_eq!(last["type"], "done", "{action}: {last}");
        let review = got.iter().rev().find_map(|m| {
            let review = match m["type"].as_str() {
                Some("state") => &m["review"],
                _ => &m["update"]["review"],
            };
            review.is_object().then(|| review.clone())
        });
        review.unwrap_or(Value::Null)
    }

    /// [`Wire::act`] that must fail: the error's message.
    fn refused(&mut self, action: Value) -> String {
        let got = self.act(action.clone());
        let last = got.last().unwrap();
        assert_eq!(last["type"], "error", "{action}: {last}");
        last["message"].as_str().unwrap().to_string()
    }
}

/// The unit of `review` named `symbol`.
fn unit<'a>(review: &'a Value, symbol: &str) -> &'a Value {
    let units = review["units"].as_array().expect("a review");
    (units.iter().find(|u| u["symbol"] == symbol)).unwrap_or_else(|| panic!("no {symbol}"))
}

fn follow(item: &Value) -> Value {
    json!({"name": "subscribe", "item": item["id"]})
}

fn on(name: &str, item: &Value, unit: &str) -> Value {
    json!({"name": name, "item": item["id"], "unit": unit})
}

const PAY: &str =
    "def pay(amount):\n    return amount\n\n\ndef refund(amount):\n    return -amount\n";
const PAY_NEW: &str =
    "def pay(amount):\n    return amount * 2\n\n\ndef refund(amount):\n    return amount\n";

/// A repository on branch `feat` with three changed functions in two
/// files, not committed.
fn shop() -> FixtureRepo {
    let r = FixtureRepo::new();
    r.write("pay.py", PAY)
        .write("tax.py", "def tax(amount):\n    return amount\n")
        .commit("init");
    r.git(&["checkout", "-q", "-b", "feat"]);
    r.write("pay.py", PAY_NEW)
        .write("tax.py", "def tax(amount):\n    return amount * 3\n");
    r
}

/// The row of `teer ls` for an agent's change in `repo` on your turn.
fn row(repo: &FixtureRepo, kind: &str, what: &str) -> String {
    let path = repo.path();
    let place = path.file_name().unwrap().to_string_lossy();
    format!("yours   {kind:<16}  {place}  your changes  {what}")
}

/// A key as AWS writes them, put together here so no scanner takes this
/// file for a leak.
fn key(tail: &str) -> String {
    ["AKIA", tail].concat()
}

// ------------------------------------------------------------ 1. cold start

#[test]
fn a_cold_start_starts_one_server_and_kill_server_stops_it() {
    let home = Home::new();
    // `teer status` starts nothing and says nothing.
    assert_eq!(home.out(&["status"]), "");
    assert!(home.pid().is_none() && !home.paths().dir.exists());

    // `teer ls` starts the server by itself.
    let begun = Instant::now();
    assert_eq!(home.out(&["ls"]), "The inbox is empty.\n");
    assert!(begun.elapsed() < Duration::from_secs(10));
    let pid = home.pid().expect("a server");
    assert!(alive(pid));
    assert!(home.log().contains(&format!("started: pid {pid}")));

    // What a client that is no Rust needs, with nothing started for it.
    let about = home.about();
    let socket = PathBuf::from(about["socket"].as_str().unwrap());
    assert_eq!(socket, home.paths().socket());
    assert!(socket.exists());
    assert_eq!(
        home.out(&["server", "--print-socket"]).trim(),
        socket.to_str().unwrap()
    );
    assert_eq!(about["build"], teer::proto::BUILD);
    assert_eq!(about["protocol"], teer::proto::PROTOCOL_VERSION);

    // A second server does not start, and the first is not hurt.
    for args in [&["server"][..], &["server", "--detach"]] {
        let out = home.run(args, None);
        assert!(!out.status.success());
        let said = String::from_utf8_lossy(&out.stderr);
        assert!(
            said.contains(&format!("runs already (pid {pid})")),
            "{said}"
        );
    }
    assert_eq!(home.pid(), Some(pid));
    assert_eq!(home.out(&["ls"]), "The inbox is empty.\n");

    assert_eq!(home.out(&["kill-server"]), "");
    assert!(!alive(pid) && !socket.exists() && home.pid().is_none());
    assert_eq!(home.out(&["kill-server"]), "teer: no server runs\n");
}

#[test]
fn a_server_killed_hard_leaves_files_the_next_client_takes_over() {
    let home = Home::new();
    let r = shop();
    home.stopped(&r.path());
    let before = home.ls();
    let pid = home.pid().unwrap();
    let socket = home.paths().socket();
    Command::new("kill")
        .args(["-9", &pid.to_string()])
        .status()
        .unwrap();
    eventually("the server is gone", || (!alive(pid)).then_some(()));
    assert!(
        socket.exists() && home.pid() == Some(pid),
        "both files stay"
    );

    // No server: the status is read from what was saved, and nothing
    // is there to stop.
    assert_eq!(home.out(&["status"]), "1\n");
    assert_eq!(home.out(&["kill-server"]), "teer: no server runs\n");
    // The next client starts a server over the old files.
    assert_eq!(home.ls(), before);
    let new = home.pid().unwrap();
    assert!(new != pid && alive(new));
}

// ------------------------------------------------------ 2. an agent stops

#[test]
fn the_stop_hook_makes_one_item_and_a_later_stop_brings_it_up_to_date() {
    let home = Home::new();
    let r = shop();
    // No server runs: the hook starts it.
    let item = home.stopped(&r.path());
    assert_eq!(item["kind"], "agent_work");
    assert_eq!(item["turn"], "yours");
    assert_eq!(item["branch"], "feat");
    assert_eq!(item["repo"], json!(r.path()));
    assert_eq!(item["key"]["by"], "change");
    let counts = json!({
        "units": 3, "close": 0, "look": 3, "routine": 0, "accepted": 0, "flagged": 0,
        "described": 0, "skipped": 0,
    });
    assert_eq!(item["counts"], counts);
    assert_eq!(item["prepared"], "levels");
    assert_eq!(
        item["agent"],
        json!({"agent": "claude", "session_id": "s1", "cwd": r.path()})
    );
    assert_eq!(home.ls(), row(&r, "agent work", "3 look · levels only"));
    assert_eq!(home.out(&["status"]), "1\n");

    // One more edit, and the hook without `--wait`: the stop goes to the
    // server beside the hook, which returns at once.
    r.write("fee.py", "def fee(amount):\n    return 1\n");
    let payload = json!({"session_id": "s2", "cwd": r.path()}).to_string();
    let out = home.run(&["notify", "--agent", "claude"], Some(&payload));
    assert!(out.status.success() && out.stdout.is_empty() && out.stderr.is_empty());
    let now = eventually("the second stop", || {
        Some(home.item()).filter(|i| i["counts"]["units"] == 4)
    });
    assert_eq!(now["id"], item["id"], "the same item");
    assert_eq!(now["agent"]["session_id"], "s2");
    assert_eq!(
        home.ls(),
        row(&r, "agent work", "3 look · 1 routine · levels only")
    );

    // Codex gives its notify program one JSON argument.
    let codex = json!({"type": "agent-turn-complete", "thread-id": "019a", "cwd": r.path()});
    let out = home.run(&["notify", "--agent", "codex", &codex.to_string()], None);
    assert!(out.status.success() && out.stdout.is_empty() && out.stderr.is_empty());
    eventually("the codex stop", || {
        Some(home.item()).filter(|i| i["agent"]["agent"] == "codex")
    });
    assert_eq!(home.item()["agent"]["session_id"], "019a");
}

#[test]
fn a_hook_with_nothing_to_report_is_quiet_and_makes_no_item() {
    let home = Home::new();
    assert_eq!(home.out(&["ls"]), "The inbox is empty.\n");
    let nowhere = tempfile::tempdir().unwrap();
    let clean = FixtureRepo::new();
    clean
        .write("a.py", "def a():\n    return 1\n")
        .commit("init");
    let huge = json!({"session_id": "big", "cwd": nowhere.path(), "junk": "x".repeat(3_000_000)});
    let wait = ["notify", "--agent", "claude", "--wait", "5"];
    let quiet = |out: Output, what: &str| {
        assert!(out.status.success(), "{what}");
        assert!(out.stdout.is_empty() && out.stderr.is_empty(), "{what}");
    };
    // A directory that is no repository, with and without `--wait`.
    quiet(home.hook(nowhere.path(), "s1", false), "no repository");
    let payload = json!({"session_id": "s1", "cwd": nowhere.path()}).to_string();
    quiet(
        home.run(&["notify", "--agent", "claude"], Some(&payload)),
        "no repository",
    );
    // A repository with nothing changed.
    quiet(home.hook(&clean.path(), "s1", false), "nothing changed");
    // Broken JSON and a payload far over the limit, from a directory
    // that is no repository: the hook falls back to where it runs.
    for stdin in [
        "{\"session_id\": \"x\", \"cwd\": ",
        "not json",
        &huge.to_string(),
    ] {
        quiet(
            home.run_in(nowhere.path(), &wait, Some(stdin)),
            "bad payload",
        );
    }
    assert_eq!(home.out(&["ls"]), "The inbox is empty.\n");
    assert_eq!(home.out(&["status"]), "");

    // Broken JSON inside a repository: the stop is still reported, for
    // the directory the hook runs in.
    let r = shop();
    quiet(
        home.run_in(&r.path(), &wait, Some("not json")),
        "bad payload in a repo",
    );
    assert_eq!(home.item()["repo"], json!(r.path()));
}

// ----------------------------------------- 3. a review by a scripted client

#[test]
fn a_scripted_client_reviews_a_change_and_ls_agrees_after_each_step() {
    let home = Home::new();
    let r = shop();
    let item = home.stopped(&r.path());
    let (mut c, state) = Wire::hello(&home);
    assert_eq!(state["items"][0]["id"], item["id"]);
    assert!(state.get("review").is_none(), "no review before subscribe");
    let ls = |what: &str| assert_eq!(home.ls(), row(&r, "agent work", what));

    let review = c.done(follow(&item));
    assert_eq!(review["item"], item["id"]);
    assert_eq!(review["root"], json!(r.path()));
    assert_eq!(review["can_undo"], false);
    let ids: Vec<&str> = (review["units"].as_array().unwrap().iter())
        .map(|u| u["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids.len(), 3);
    for id in ["pay.py::pay", "pay.py::refund", "tax.py::tax"] {
        assert!(ids.contains(&id), "{ids:?}");
    }
    let pay = unit(&review, "pay");
    assert_eq!(
        (&pay["level"], &pay["decision"]),
        (&json!("look"), &json!("pending"))
    );
    assert_eq!(pay["changed"], json!([{"start": 2, "end": 2}]));

    // Accept: the item update (new counts) comes before the review, the
    // `done` last.
    let got = c.act(on("accept", &item, "pay.py::pay"));
    let kinds: Vec<&str> = (got.iter())
        .map(|m| m["update"]["change"].as_str().unwrap_or("done"))
        .collect();
    assert_eq!(kinds, ["item", "review", "done"]);
    assert_eq!(got[0]["update"]["item"]["counts"]["accepted"], 1);
    assert_eq!(
        unit(&got[1]["update"]["review"], "pay")["decision"],
        "accepted"
    );
    ls("2 look · levels only");

    let review = c.done(on("flag", &item, "pay.py::refund"));
    assert_eq!(unit(&review, "refund")["decision"], "flagged");
    assert_eq!(home.item()["counts"]["flagged"], 1);
    ls("1 look · levels only");

    let mut note = on("note", &item, "pay.py::refund");
    note["text"] = json!("why no minus?");
    let review = c.done(note.clone());
    assert_eq!(
        unit(&review, "refund")["note"],
        json!({"text": "why no minus?", "stale": false})
    );
    ls("1 look · levels only");

    // Undo takes back one decision at a time; a note is no decision.
    let review = c.done(json!({"name": "undo", "item": item["id"]}));
    assert_eq!(unit(&review, "refund")["decision"], "pending");
    assert_eq!(unit(&review, "refund")["note"]["text"], "why no minus?");
    ls("2 look · levels only");
    let review = c.done(json!({"name": "undo", "item": item["id"]}));
    assert_eq!(unit(&review, "pay")["decision"], "pending");
    assert_eq!(review["can_undo"], false);
    ls("3 look · levels only");
    assert_eq!(
        c.refused(json!({"name": "undo", "item": item["id"]})),
        "nothing to undo"
    );

    // Send needs something flagged.
    let send = json!({"name": "send", "item": item["id"]});
    assert_eq!(c.refused(send.clone()), "nothing is flagged");
    c.done(on("flag", &item, "pay.py::refund"));
    c.done(on("accept", &item, "pay.py::pay"));
    c.done(on("unflag", &item, "pay.py::refund"));
    c.done(on("flag", &item, "pay.py::refund"));

    // No session of that agent runs here: the round still begins, and
    // the server says the message did not go.
    let got = c.act(send.clone());
    let done = got.last().unwrap();
    assert_eq!(done["type"], "done", "{done}");
    assert!(
        done["message"]
            .as_str()
            .unwrap()
            .contains("MCP tool `flagged`"),
        "{done}"
    );
    let now = home.item();
    assert_eq!(
        (&now["turn"], &now["fix_rounds"]),
        (&json!("theirs"), &json!(1))
    );
    assert!(
        now["sent"].as_str().unwrap().starts_with("not sent ("),
        "{now}"
    );
    let review = c.done(follow(&item));
    assert_eq!(unit(&review, "refund")["fix"], "sent");
    assert!(unit(&review, "pay").get("fix").is_none());
    assert!(
        home.ls().starts_with("theirs  agent work  "),
        "{}",
        home.ls()
    );
    assert_eq!(home.out(&["status"]), "", "nothing waits for the user");
    assert!(c.refused(send).contains("out already"));

    // The turn comes back with no fix.
    c.done(json!({"name": "take_back", "item": item["id"]}));
    let now = home.item();
    assert_eq!(now["turn"], "yours");
    assert!(now.get("sent").is_none(), "{now}");
    assert_eq!(home.out(&["status"]), "1\n");
}

#[test]
fn lines_the_server_cannot_read_do_not_hurt_it_or_the_connection() {
    let home = Home::new();
    let r = shop();
    let item = home.stopped(&r.path());
    let pid = home.pid().unwrap();
    let (mut c, _) = Wire::hello(&home);
    c.done(follow(&item));

    // An action it does not know, a field that is not there, no JSON:
    // an error without `for`, and the connection goes on.
    let unknown = c.refused(json!({"name": "explode", "item": item["id"]}));
    assert!(unknown.contains("unknown variant `explode`"), "{unknown}");
    let missing = c.refused(json!({"name": "accept", "item": item["id"]}));
    assert!(missing.contains("missing field `unit`"), "{missing}");
    c.raw(b"this is not json\n");
    let m = c.recv().unwrap();
    assert_eq!(m["type"], "error");
    assert!(m.get("for").is_none(), "{m}");
    // What it can read but can't do names the request.
    assert_eq!(
        c.refused(on("accept", &json!({"id": "nope"}), "x")),
        "no item nope"
    );
    assert_eq!(c.refused(on("accept", &item, "nope::x")), "no unit nope::x");
    let twice =
        json!({"type": "hello", "version": 1, "build": teer::proto::BUILD, "client": "cli"});
    c.send(&twice);
    assert_eq!(c.recv().unwrap()["message"], "hello comes once");
    let review = c.done(on("accept", &item, "pay.py::pay"));
    assert_eq!(unit(&review, "pay")["decision"], "accepted");

    // An action before the hello: one error, and the server hangs up.
    let mut early = Wire::open(&home);
    early.send(&json!({"type": "action", "id": 1, "action": {"name": "undo", "item": item["id"]}}));
    assert_eq!(
        early.recv().unwrap()["message"],
        "the first line must be a hello"
    );
    assert!(early.recv().is_none());

    // Half a line, then gone: before the hello and after it.
    let mut half = Wire::open(&home);
    half.raw(b"{\"type\":\"hel");
    drop(half);
    let (mut half, _) = Wire::hello(&home);
    half.raw(b"{\"type\":\"action\",\"id\":1,\"action\":{\"name\":\"fl");
    drop(half);

    // A long line is one message.
    let mut note = on("note", &item, "tax.py::tax");
    note["text"] = json!("x".repeat(1_000_000));
    let review = c.done(note);
    assert_eq!(
        unit(&review, "tax")["note"]["text"].as_str().unwrap().len(),
        1_000_000
    );

    assert_eq!(home.pid(), Some(pid));
    assert!(alive(pid));
    assert_eq!(home.ls(), row(&r, "agent work", "2 look · levels only"));
}

#[test]
fn fifty_clients_at_once_all_get_their_answer() {
    let home = Home::new();
    let r = shop();
    let item = home.stopped(&r.path());
    let pid = home.pid().unwrap();
    let (mut first, _) = Wire::hello(&home);
    first.done(follow(&item));

    std::thread::scope(|s| {
        let (home, item) = (&home, &item);
        let clients: Vec<_> = (0..50)
            .map(|n| {
                s.spawn(move || {
                    let (mut c, state) = Wire::hello(home);
                    assert_eq!(state["items"][0]["id"], item["id"]);
                    c.done(follow(item));
                    let mut note = on("note", item, "tax.py::tax");
                    note["text"] = json!(format!("from {n}"));
                    let review = c.done(note);
                    assert!(unit(&review, "tax")["note"]["text"].is_string());
                })
            })
            .collect();
        for c in clients {
            c.join().unwrap();
        }
    });

    // The client that was there first saw each of the fifty notes.
    let mut seen = 0;
    while seen < 50 {
        let m = first.recv().expect("an update");
        seen += usize::from(m["update"]["change"] == "review");
    }
    let review = first.done(on("accept", &item, "pay.py::pay"));
    let note = unit(&review, "tax")["note"]["text"].as_str().unwrap();
    assert!(note.starts_with("from "), "{note}");
    assert_eq!(home.pid(), Some(pid));
    assert_eq!(home.ls(), row(&r, "agent work", "2 look · levels only"));
}

#[test]
fn a_client_of_another_protocol_restarts_the_server_and_the_inbox_stays() {
    let home = Home::new();
    let r = shop();
    let item = home.stopped(&r.path());
    let (mut c, _) = Wire::hello(&home);
    c.done(follow(&item));
    c.done(on("flag", &item, "tax.py::tax"));
    let before = home.ls();
    let pid = home.pid().unwrap();

    let mut other = Wire::open(&home);
    let hello =
        json!({"type": "hello", "version": 99, "build": teer::proto::BUILD, "client": "nvim"});
    other.send(&hello);
    let bye = other.recv().unwrap();
    assert_eq!(
        (&bye["type"], &bye["reason"]),
        (&json!("bye"), &json!("restart"))
    );
    assert!(other.recv().is_none());
    eventually("the server stops", || (!alive(pid)).then_some(()));
    eventually("its files go", || home.pid().is_none().then_some(()));

    // The next client starts it again, with what was decided.
    assert_eq!(home.ls(), before);
    assert_ne!(home.pid(), Some(pid));
    assert_eq!(home.item()["counts"]["flagged"], 1);
}

// ------------------------------------------------------------- 4. restart

#[test]
fn a_restart_in_the_middle_of_a_review_keeps_what_was_decided() {
    let home = Home::new();
    let r = shop();
    let item = home.stopped(&r.path());
    let (mut c, _) = Wire::hello(&home);
    c.done(follow(&item));
    c.done(on("accept", &item, "pay.py::pay"));
    c.done(on("flag", &item, "pay.py::refund"));
    let mut note = on("note", &item, "pay.py::refund");
    note["text"] = json!("why no minus?");
    c.done(note);
    c.done(json!({"name": "send", "item": item["id"]}));
    let (ls, saved) = (home.ls(), home.item());
    assert_eq!(saved["turn"], "theirs");

    let check = |home: &Home| {
        assert_eq!(home.ls(), ls);
        let now = home.item();
        for field in [
            "id",
            "kind",
            "turn",
            "counts",
            "fix_rounds",
            "sent",
            "agent",
        ] {
            assert_eq!(now[field], saved[field], "{field}");
        }
        let (mut c, _) = Wire::hello(home);
        let review = c.done(follow(&item));
        assert_eq!(unit(&review, "pay")["decision"], "accepted");
        let refund = unit(&review, "refund");
        assert_eq!(refund["decision"], "flagged");
        assert_eq!(
            refund["note"],
            json!({"text": "why no minus?", "stale": false})
        );
        assert_eq!(refund["fix"], "sent");
        assert_eq!(unit(&review, "tax")["decision"], "pending");
        assert_eq!(review["can_undo"], true, "the undo history too");
    };

    // Stopped as the user stops it.
    let pid = home.pid().unwrap();
    assert_eq!(home.out(&["kill-server"]), "");
    assert!(
        c.recv().is_some_and(|m| m["type"] == "bye"),
        "the client is told"
    );
    assert!(!alive(pid));
    check(&home);
    // Killed hard.
    let pid = home.pid().unwrap();
    Command::new("kill")
        .args(["-9", &pid.to_string()])
        .status()
        .unwrap();
    eventually("the server is gone", || (!alive(pid)).then_some(()));
    check(&home);

    // The history still works after both.
    let (mut c, _) = Wire::hello(&home);
    c.done(follow(&item));
    let review = c.done(json!({"name": "undo", "item": item["id"]}));
    assert_eq!(unit(&review, "refund")["decision"], "pending");
}

// ------------------------------------------------- 5. several changes at once

#[test]
fn two_repositories_and_a_second_worktree_are_three_items() {
    let home = Home::new();
    let (a, b) = (shop(), shop());
    let wt = tempfile::tempdir().unwrap();
    let wt_path = wt.path().join("shop-wt");
    a.git(&[
        "worktree",
        "add",
        "-q",
        "-b",
        "wt",
        wt_path.to_str().unwrap(),
        "main",
    ]);
    std::fs::write(wt_path.join("tax.py"), "def tax(amount):\n    return 0\n").unwrap();
    let wt_path = wt_path.canonicalize().unwrap();

    for dir in [a.path(), b.path(), wt_path.clone()] {
        let out = home.hook(&dir, "s1", false);
        assert!(out.status.success() && out.stdout.is_empty());
    }
    let items = home.items();
    assert_eq!(items.len(), 3);
    let of = |dir: &Path| {
        let found = items.iter().find(|i| i["repo"] == json!(dir));
        found
            .unwrap_or_else(|| panic!("no item of {}", dir.display()))
            .clone()
    };
    let (ia, ib, iw) = (of(&a.path()), of(&b.path()), of(&wt_path));
    assert_eq!(
        (&ia["branch"], &ib["branch"], &iw["branch"]),
        (&json!("feat"), &json!("feat"), &json!("wt"))
    );
    assert_eq!(
        (&ia["counts"]["units"], &iw["counts"]["units"]),
        (&json!(3), &json!(1))
    );
    // The worktree's item is of the same repository, another worktree.
    assert_eq!(iw["key"]["repo"], ia["key"]["repo"]);
    assert_ne!(iw["key"]["worktree"], ia["key"]["worktree"]);
    assert_eq!(home.out(&["status"]), "3\n");

    // A decision in one is in that one only.
    let (mut c, _) = Wire::hello(&home);
    c.done(follow(&ia));
    c.done(on("accept", &ia, "tax.py::tax"));
    let review = c.done(follow(&iw));
    assert_eq!(unit(&review, "tax")["decision"], "pending");
    let review = c.done(follow(&ib));
    assert_eq!(unit(&review, "tax")["decision"], "pending");
    let accepted = |id: &Value| {
        let items = home.items();
        let item = items.iter().find(|i| i["id"] == *id).unwrap();
        item["counts"]["accepted"].clone()
    };
    assert_eq!(
        (
            accepted(&ia["id"]),
            accepted(&ib["id"]),
            accepted(&iw["id"])
        ),
        (json!(1), json!(0), json!(0))
    );

    // A closed item leaves; the others stay.
    c.done(json!({"name": "close", "item": ib["id"]}));
    assert_eq!(home.items().len(), 2);
}

// --------------------------------------------------------- 6. the tree watch

/// A config with a short quiet time, so the watch looks every 0.4 s.
const QUICK: &str = "[fix_loop]\nquiet_seconds = 0.4\n";

#[test]
fn the_tree_watch_brings_an_item_up_to_date_and_ends_a_round_with_no_hook() {
    let home = Home::with_config(QUICK);
    let r = shop();
    let item = home.stopped(&r.path());
    eventually("the watch looks", || {
        home.log().contains(": started").then_some(())
    });

    // An edit and no hook: the item follows.
    r.write("fee.py", "def fee(amount):\n    return 1\n");
    eventually("the new unit", || {
        Some(home.item()).filter(|i| i["counts"]["units"] == 4)
    });
    assert!(home.log().contains("\"tree_quiet\""));
    assert_eq!(home.item()["id"], item["id"]);

    // What is flagged goes out; the agent's edit comes back by itself.
    let (mut c, _) = Wire::hello(&home);
    c.done(follow(&item));
    let mut note = on("note", &item, "pay.py::refund");
    note["text"] = json!("why no minus?");
    c.done(note);
    c.done(on("flag", &item, "pay.py::refund"));
    c.done(on("flag", &item, "tax.py::tax"));
    c.done(json!({"name": "send", "item": item["id"]}));
    assert_eq!(home.item()["turn"], "theirs");
    r.write(
        "pay.py",
        &PAY_NEW.replace("return amount\n", "return -amount * 1\n"),
    );
    let back = eventually("the round ends", || {
        Some(home.item()).filter(|i| i["turn"] == "yours")
    });
    assert_eq!(
        (&back["kind"], &back["fix_rounds"]),
        (&json!("fix_returned"), &json!(1))
    );
    assert!(back.get("sent").is_none(), "{back}");
    assert_eq!(home.out(&["status"]), "1 · 1 fixed\n");
    let review = c.done(follow(&item));
    let refund = unit(&review, "refund");
    assert_eq!(
        (&refund["fix"], &refund["decision"]),
        (&json!("fixed"), &json!("pending"))
    );
    assert_eq!(
        refund["note"],
        json!({"text": "why no minus?", "stale": true})
    );
    assert_eq!(unit(&review, "tax")["fix"], "not_fixed");
}

/// The CPU time process `pid` has used, in seconds.
fn cpu_seconds(pid: u32) -> f64 {
    let out = Command::new("ps")
        .args(["-o", "cputime=", "-p", &pid.to_string()])
        .output()
        .unwrap();
    // `0:00.16` or `00:00:01`, with days as `1-00:00:01`.
    let text = String::from_utf8_lossy(&out.stdout)
        .trim()
        .replace('-', ":");
    let parts = text.split(':').map(|p| p.parse::<f64>().unwrap());
    parts.fold(0.0, |all, p| all * 60.0 + p)
}

#[test]
fn a_server_with_items_and_nothing_to_do_uses_no_cpu() {
    let home = Home::with_config(QUICK);
    let (a, b) = (shop(), shop());
    for r in [&a, &b] {
        assert!(home.hook(&r.path(), "s1", false).status.success());
    }
    eventually("both watches look", || {
        (home.log().matches(": started").count() == 2).then_some(())
    });
    let pid = home.pid().unwrap();
    std::thread::sleep(Duration::from_millis(500));
    let before = cpu_seconds(pid);
    std::thread::sleep(Duration::from_secs(4));
    let used = cpu_seconds(pid) - before;
    // Two trees glanced at every 0.4 s: far under a tenth of one core.
    assert!(used < 0.4, "{used} s of CPU in 4 s with nothing to do");
    assert_eq!(home.log().matches("\"tree_quiet\"").count(), 0);
}

// ------------------------------------------------- 7. the loop with no human

#[test]
fn the_loop_gives_a_critical_finding_back_and_stops_at_max_rounds() {
    let home = Home::with_config("[loop]\nauto = \"critical\"\nmax_rounds = 2\n");
    let r = FixtureRepo::new();
    r.write("tax.py", "def tax(amount):\n    return amount\n")
        .commit("init");
    r.git(&["checkout", "-q", "-b", "feat"]);
    // Each time it stops, the agent has changed the code and a key is
    // still in it.
    let leak = |tail: &str| {
        let body = format!(
            "def tax(amount):\n    k = '{}'\n    return amount\n",
            key(tail)
        );
        r.write("tax.py", &body);
    };
    let stop = |active: bool| {
        let out = home.hook(&r.path(), "s1", active);
        assert!(out.status.success() && out.stderr.is_empty());
        String::from_utf8(out.stdout).unwrap()
    };

    // The Stop hook's answer makes the session go on, twice.
    for (n, tail) in [(1, "Q3EGRT7ZPLM2XKVB"), (2, "Z7XWVT2QPLM4RKDA")] {
        leak(tail);
        let answer: Value = serde_json::from_str(&stop(n > 1)).expect("the hook's answer");
        assert_eq!(answer["decision"], "block");
        let reason = answer["reason"].as_str().unwrap();
        assert!(reason.contains(&format!("fix round {n} of 2")), "{reason}");
        assert!(reason.contains("tax.py:1-3, function `tax`"), "{reason}");
        let item = home.item();
        assert_eq!(
            (&item["turn"], &item["fix_rounds"]),
            (&json!("theirs"), &json!(n))
        );
        assert_eq!(item["auto_fix"]["via"], "hook");
        assert_eq!(item["auto_fix"]["text"], reason);
        assert!(home.ls().starts_with("theirs  "), "{}", home.ls());
        assert_eq!(
            home.out(&["status"]),
            "",
            "the user does not hear of it yet"
        );
    }

    // The third stop: the hook says nothing, so the session stops, and
    // the item is the user's with the finding still to judge.
    leak("M4RKDAZ7XWVT2QPL");
    assert_eq!(stop(true), "");
    let item = home.item();
    assert_eq!(
        (&item["turn"], &item["kind"], &item["fix_rounds"]),
        (&json!("yours"), &json!("fix_returned"), &json!(2))
    );
    assert_eq!(item["auto_fix"]["rounds"], 2);
    assert_eq!(item["counts"]["close"], 1);
    let what = "1 close · levels only · teer's own fix rounds: 2";
    assert_eq!(home.ls(), row(&r, "fix returned", what));
    assert_eq!(home.out(&["status"]), "1 · 1 close · 1 fixed\n");
    assert_eq!(home.log().matches("loop: round").count(), 2);
}

// ------------------------------------------------------------ known defects

#[test]
#[ignore = "defect: two branches of one worktree share one saved review, so the first branch's \
            review is gone after a restart and its notes show on the second"]
fn a_second_branch_in_the_same_worktree_keeps_the_first_review() {
    let home = Home::new();
    let r = shop();
    let feat = home.stopped(&r.path());
    let (mut c, _) = Wire::hello(&home);
    c.done(follow(&feat));
    c.done(on("accept", &feat, "pay.py::pay"));
    let mut note = on("note", &feat, "tax.py::tax");
    note["text"] = json!("times three?");
    c.done(note);
    // The agent commits and goes on in a new branch from main.
    r.commit("feat work");
    r.git(&["checkout", "-q", "main"]);
    r.git(&["checkout", "-q", "-b", "other"]);
    r.write("tax.py", "def tax(amount):\n    return 0\n");
    assert!(home.hook(&r.path(), "s1", false).status.success());
    let items = home.items();
    assert_eq!(items.len(), 2);
    let other = items.iter().find(|i| i["branch"] == "other").unwrap();
    let review = c.done(follow(other));
    assert!(
        unit(&review, "tax").get("note").is_none(),
        "a note of another branch"
    );

    home.out(&["kill-server"]);
    let (mut c, _) = Wire::hello(&home);
    let review = c.done(follow(&feat));
    assert_eq!(unit(&review, "pay")["decision"], "accepted");
}

#[test]
#[ignore = "defect: a row of `teer ls` does not name the branch, so two items of one worktree \
            read the same"]
fn ls_names_the_branch() {
    let home = Home::new();
    let r = shop();
    home.stopped(&r.path());
    assert!(home.ls().contains("feat"), "{}", home.ls());
}

#[test]
#[ignore = "defect: an item whose branch was deleted stays in the inbox as your turn, with no \
            problem, and can't be opened after a restart (`nothing is left to review`)"]
fn an_item_whose_branch_is_gone_leaves_the_inbox_or_says_why() {
    let home = Home::new();
    let r = shop();
    home.stopped(&r.path());
    r.commit("feat work");
    r.git(&["checkout", "-q", "main"]);
    r.git(&["branch", "-q", "-D", "feat"]);
    assert!(home.hook(&r.path(), "s1", false).status.success());
    let left: Vec<Value> = (home.items().into_iter())
        .filter(|i| i.get("problem").is_none())
        .collect();
    assert!(left.is_empty(), "{left:?}");
    assert_eq!(home.out(&["status"]), "");
}

#[test]
#[ignore = "defect: an item whose directory was removed stays in the inbox as your turn with no \
            problem; the tree watch only logs that it ended"]
fn an_item_whose_directory_is_gone_leaves_the_inbox_or_says_why() {
    let home = Home::with_config(QUICK);
    let r = shop();
    let wt = tempfile::tempdir().unwrap();
    let dir = wt.path().join("shop-wt");
    r.git(&[
        "worktree",
        "add",
        "-q",
        "-b",
        "wt",
        dir.to_str().unwrap(),
        "main",
    ]);
    std::fs::write(dir.join("tax.py"), "def tax(amount):\n    return 0\n").unwrap();
    home.stopped(&dir);
    eventually("the watch looks", || {
        home.log().contains(": started").then_some(())
    });
    std::fs::remove_dir_all(&dir).unwrap();
    eventually("the watch ends", || {
        home.log()
            .contains("no working tree is there")
            .then_some(())
    });
    let left: Vec<Value> = (home.items().into_iter())
        .filter(|i| i.get("problem").is_none())
        .collect();
    assert!(left.is_empty(), "{left:?}");
}

#[test]
fn a_stop_with_no_session_keeps_the_session_the_item_knows() {
    let home = Home::new();
    let r = shop();
    home.stopped(&r.path());
    let wait = ["notify", "--agent", "claude", "--wait", "5"];
    assert!(
        home.run_in(&r.path(), &wait, Some("not json"))
            .status
            .success()
    );
    assert_eq!(home.item()["agent"]["session_id"], "s1");
}

#[test]
fn useful_on_a_finding_that_is_not_there_is_an_error() {
    let home = Home::new();
    let r = shop();
    let item = home.stopped(&r.path());
    let (mut c, _) = Wire::hello(&home);
    let mut mark = on("useful", &item, "pay.py::pay");
    (mark["finding"], mark["useful"]) = (json!(7), json!(true));
    c.refused(mark);
}

#[test]
#[ignore = "defect: after `max_rounds` the item is the user's, but the next stop of the agent \
            starts round 1 again and takes the item back"]
fn after_the_last_round_a_later_stop_does_not_take_the_item_back() {
    let home = Home::with_config("[loop]\nauto = \"critical\"\nmax_rounds = 1\n");
    let r = FixtureRepo::new();
    r.write("tax.py", "def tax(amount):\n    return amount\n")
        .commit("init");
    r.git(&["checkout", "-q", "-b", "feat"]);
    for tail in ["Q3EGRT7ZPLM2XKVB", "Z7XWVT2QPLM4RKDA", "M4RKDAZ7XWVT2QPL"] {
        let body = format!(
            "def tax(amount):\n    k = '{}'\n    return amount\n",
            key(tail)
        );
        r.write("tax.py", &body);
        assert!(home.hook(&r.path(), "s1", true).status.success());
    }
    let item = home.item();
    assert_eq!(
        (&item["turn"], &item["fix_rounds"]),
        (&json!("yours"), &json!(1))
    );
}
