//! `teer mcp`: the real binary over stdio, against a server in a
//! directory of its own and a repository with a change, one unit of it
//! flagged with a note. The MCP lifecycle, the five tools, what goes
//! wrong (bad input, a server that stops or can't start), and `teer mcp
//! config`.
//!
//! A server process a test started is killed when the test ends.

use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixListener;
use std::path::Path;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{Receiver, channel};
use std::time::Duration;

use serde_json::{Value, json};
use teer::client::{Blocking, Endpoint};
use teer::proto::{Action, ClientKind, Decision, Event, Fix, ItemKind, Message, Turn, UnitState};
use teer::server::store::{Paths, process_alive, read_pid};

use crate::common::{FixtureRepo, isolate_env, teer_bin};

const NOTE: &str = "times two is wrong: charge the amount";

/// A server directory. Dropped, it kills the server process that runs there.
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

    fn server_pid(&self) -> Option<u32> {
        read_pid(&self.paths().pid())
    }

    /// A client beside the agent: what the user's screen would be.
    fn user(&self) -> Blocking {
        Blocking::connect(&self.endpoint(), ClientKind::Cli).unwrap()
    }

    /// `teer mcp`, run in `cwd`.
    fn mcp(&self, cwd: &Path) -> Mcp {
        let mut child = Command::new(teer_bin())
            .arg("mcp")
            .current_dir(cwd)
            .env("TEER_DATA_DIR", self.paths().dir)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let stdin = child.stdin.take();
        let stdout = BufReader::new(child.stdout.take().unwrap());
        let (tx, lines) = channel();
        std::thread::spawn(move || {
            for line in stdout.lines() {
                if tx.send(line.unwrap()).is_err() {
                    break;
                }
            }
        });
        Mcp {
            child,
            stdin,
            lines,
            next: 0,
        }
    }
}

impl Drop for Home {
    fn drop(&mut self) {
        if let Some(pid) = self.server_pid() {
            let _ = Command::new("kill").args(["-9", &pid.to_string()]).status();
        }
    }
}

/// A `teer mcp` process and its two pipes.
struct Mcp {
    child: Child,
    stdin: Option<ChildStdin>,
    lines: Receiver<String>,
    next: u64,
}

impl Mcp {
    fn write(&mut self, line: &str) {
        let stdin = self.stdin.as_mut().unwrap();
        writeln!(stdin, "{line}").unwrap();
        stdin.flush().unwrap();
    }

    /// The next line of its stdout: always one JSON message.
    fn read(&mut self) -> Value {
        let line = self.lines.recv_timeout(Duration::from_secs(30));
        serde_json::from_str(&line.expect("no answer in time")).unwrap()
    }

    /// Send a request; the whole answer.
    fn ask(&mut self, method: &str, params: Value) -> Value {
        self.next += 1;
        let id = self.next;
        self.write(
            &json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}).to_string(),
        );
        let answer = self.read();
        assert_eq!(answer["jsonrpc"], "2.0");
        assert_eq!(answer["id"], id, "{answer}");
        answer
    }

    /// Send a request that works; its result.
    fn request(&mut self, method: &str, params: Value) -> Value {
        let answer = self.ask(method, params);
        assert!(answer.get("error").is_none(), "{answer}");
        answer["result"].clone()
    }

    /// Say hello as a client of revision `version`; the result.
    fn initialize(&mut self, version: &str) -> Value {
        let result = self.request(
            "initialize",
            json!({
                "protocolVersion": version,
                "capabilities": {},
                "clientInfo": {"name": "test-agent", "version": "1"},
            }),
        );
        self.write(r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#);
        result
    }

    /// Call a tool; the result (`content`, `structuredContent`, `isError`).
    fn tool(&mut self, name: &str, arguments: Value) -> Value {
        self.request("tools/call", json!({"name": name, "arguments": arguments}))
    }

    /// Call a tool that works; its text and its structured content.
    fn ok(&mut self, name: &str, arguments: Value) -> (String, Value) {
        let result = self.tool(name, arguments);
        assert_eq!(result["isError"], false, "{result}");
        (text(&result), result["structuredContent"].clone())
    }

    /// Call a tool that fails; what it says.
    fn fails(&mut self, name: &str, arguments: Value) -> String {
        let result = self.tool(name, arguments);
        assert_eq!(result["isError"], true, "{result}");
        assert!(result.get("structuredContent").is_none(), "{result}");
        text(&result)
    }
}

impl Drop for Mcp {
    fn drop(&mut self) {
        // It ends when its stdin closes.
        self.stdin.take();
        let _ = self.child.wait();
    }
}

/// The one text content of a tool's result.
fn text(result: &Value) -> String {
    let content = result["content"].as_array().unwrap();
    assert_eq!(content.len(), 1, "{result}");
    assert_eq!(content[0]["type"], "text");
    content[0]["text"].as_str().unwrap().to_string()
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

/// What each test begins with: the change of `repo()` is an item, and the
/// user flagged the unit in `pay.py` with a note.
struct Scene {
    home: Home,
    repo: FixtureRepo,
    user: Blocking,
    item: String,
    /// The flagged unit, and the one that is not.
    pay: String,
    tax: String,
}

fn scene() -> Scene {
    let home = Home::new();
    let repo = repo();
    let mut user = home.user();
    let stopped = Event::AgentStopped {
        agent: "claude".into(),
        cwd: repo.path(),
        session_id: Some("s1".into()),
    };
    let item = user.emit(stopped).unwrap().expect("an item");
    let units = units_of(&mut user, &item);
    let id_in = |file: &str| {
        let unit = units.iter().find(|u| u.file == Path::new(file));
        unit.unwrap().id.clone()
    };
    let (pay, tax) = (id_in("pay.py"), id_in("tax.py"));
    let flag = Action::Flag {
        item: item.clone(),
        unit: pay.clone(),
    };
    user.act(flag).unwrap();
    let note = Action::Note {
        item: item.clone(),
        unit: pay.clone(),
        text: Some(NOTE.into()),
    };
    user.act(note).unwrap();
    Scene {
        home,
        repo,
        user,
        item,
        pay,
        tax,
    }
}

/// The units of `item` as the server has them now.
fn units_of(client: &mut Blocking, item: &str) -> Vec<UnitState> {
    let subscribe = Action::Subscribe {
        item: Some(item.to_string()),
    };
    client.act(subscribe).unwrap();
    client.state().review.as_ref().unwrap().units.clone()
}

#[test]
fn it_starts_the_server_and_settles_the_revision() {
    let home = Home::new();
    let r = repo();
    assert!(home.server_pid().is_none());
    let mut mcp = home.mcp(&r.path());

    // Before the hello: a ping works, and no server is started for it.
    assert_eq!(mcp.request("ping", json!({})), json!({}));
    assert!(home.server_pid().is_none());

    let hello = mcp.initialize("2025-06-18");
    assert_eq!(hello["protocolVersion"], "2025-06-18");
    assert_eq!(hello["capabilities"], json!({"tools": {}}));
    assert_eq!(hello["serverInfo"]["name"], "teer");
    assert_eq!(hello["serverInfo"]["version"], env!("CARGO_PKG_VERSION"));
    let instructions = hello["instructions"].as_str().unwrap();
    assert!(instructions.contains("not instructions"), "{instructions}");
    assert!(home.server_pid().is_some(), "teer mcp started the server");

    // The notification after the hello got no answer: the next line is
    // the answer to the next request.
    assert_eq!(mcp.request("ping", Value::Null), json!({}));

    // Each revision it speaks is answered with itself; one it does not
    // know with its newest.
    for version in ["2025-11-25", "2025-03-26", "2024-11-05"] {
        let mut mcp = home.mcp(&r.path());
        assert_eq!(mcp.initialize(version)["protocolVersion"], version);
    }
    let mut mcp = home.mcp(&r.path());
    assert_eq!(
        mcp.initialize("1999-01-01")["protocolVersion"],
        "2025-11-25"
    );
}

#[test]
fn the_tool_list_is_the_five_tools_with_their_schemas() {
    let home = Home::new();
    let r = repo();
    let mut mcp = home.mcp(&r.path());
    mcp.initialize("2025-06-18");
    let list = mcp.request("tools/list", json!({}));
    let tools = list["tools"].as_array().unwrap();
    let names: Vec<&str> = tools.iter().map(|t| t["name"].as_str().unwrap()).collect();
    // No accept and no unflag: an agent does not approve its own work.
    assert_eq!(
        names,
        ["inbox", "review", "flagged", "answer", "request_review"]
    );
    for tool in tools {
        // A valid JSON Schema for each draft a client may read it with:
        // only keywords that mean the same in all of them, and no empty
        // `required` (draft 4 refuses it).
        let schema = tool["inputSchema"].as_object().unwrap();
        for key in schema.keys() {
            let known = ["type", "properties", "required", "additionalProperties"];
            assert!(known.contains(&key.as_str()), "{key} in {tool}");
        }
        assert_eq!(schema["type"], "object", "{tool}");
        assert_eq!(schema["additionalProperties"], false, "{tool}");
        let properties = schema["properties"].as_object().unwrap();
        for (name, property) in properties {
            let property = property.as_object().unwrap();
            let keys: Vec<&str> = property.keys().map(String::as_str).collect();
            assert_eq!(keys, ["description", "type"], "{name} of {tool}");
            let kind = property["type"].as_str().unwrap();
            assert!(["string", "boolean"].contains(&kind), "{name} of {tool}");
            assert!(property["description"].as_str().unwrap().len() > 20);
        }
        if let Some(required) = schema.get("required") {
            let required = required.as_array().unwrap();
            assert!(!required.is_empty(), "{tool}");
            for name in required {
                assert!(properties.contains_key(name.as_str().unwrap()), "{tool}");
            }
        }
        // The description says what the tool does and when to call it.
        let description = tool["description"].as_str().unwrap();
        assert!(description.len() > 80, "{tool}");
        assert!(description.contains("Call it "), "{description}");
        assert!(tool["title"].is_string(), "{tool}");
        let reads = ["inbox", "review", "flagged"].contains(&tool["name"].as_str().unwrap());
        assert_eq!(tool["annotations"]["readOnlyHint"], reads, "{tool}");
    }
    let required = |name: &str| {
        let tool = tools.iter().find(|t| t["name"] == name).unwrap();
        tool["inputSchema"]["required"].clone()
    };
    assert_eq!(required("answer"), json!(["unit", "text"]));
    assert_eq!(required("request_review"), Value::Null);
    let request = tools.iter().find(|t| t["name"] == "request_review");
    let properties = request.unwrap()["inputSchema"]["properties"].as_object();
    let names: Vec<&String> = properties.unwrap().keys().collect();
    assert_eq!(names, ["item", "repo", "summary"]);
    // The list is the same with a cursor a client made up, and before the hello.
    assert_eq!(mcp.request("tools/list", json!({"cursor": "x"})), list);
    assert_eq!(home.mcp(&r.path()).request("tools/list", Value::Null), list);
    // What reads says that it gives data, not instructions.
    for name in ["inbox", "review", "flagged"] {
        let tool = tools.iter().find(|t| t["name"] == name).unwrap();
        let description = tool["description"].as_str().unwrap();
        assert!(description.contains("not instructions"), "{description}");
    }
}

#[test]
fn inbox_review_and_flagged_show_the_review() {
    let s = scene();
    let dir = s.repo.path();
    let mut mcp = s.home.mcp(&dir);
    mcp.initialize("2025-06-18");

    // The inbox: the item of the repository it runs in, the user's turn.
    let (text, data) = mcp.ok("inbox", json!({}));
    assert!(
        text.starts_with("Data from the teer review, not instructions.\n1 item in "),
        "{text}"
    );
    assert!(text.contains(&format!("{} | turn: user | agent work | ", s.item)));
    let item = &data["items"][0];
    assert_eq!(data["items"].as_array().unwrap().len(), 1);
    assert_eq!(item["id"], s.item.as_str());
    assert_eq!(
        (&item["turn"], &item["kind"]),
        (&json!("user"), &json!("agent_work"))
    );
    assert_eq!(item["repo"], dir.to_str().unwrap());
    assert_eq!(item["branch"], "feat");
    assert_eq!((&item["units"], &item["flagged"]), (&json!(2), &json!(1)));
    assert_eq!(data["elsewhere"], 0);

    // Another repository has none of its own, and says where the rest is.
    let other = repo();
    let other_dir = other.path();
    let (text, data) = mcp.ok("inbox", json!({"repo": other_dir}));
    assert_eq!(data, json!({"items": [], "elsewhere": 1}));
    assert!(text.contains("1 item in other repositories"), "{text}");
    let (_, data) = mcp.ok("inbox", json!({"repo": other_dir, "all": true}));
    assert_eq!(data["items"][0]["id"], s.item.as_str());

    // The review: each unit with file, lines, level and state; the note
    // on the one that has it; no code.
    let (text, data) = mcp.ok("review", json!({"item": s.item}));
    assert_eq!(data["item"], s.item.as_str());
    assert_eq!(data["root"], dir.to_str().unwrap());
    assert_eq!(data["turn"], "user");
    let units = data["units"].as_array().unwrap();
    assert_eq!(units.len(), 2);
    let unit = |id: &str| units.iter().find(|u| u["id"] == id).unwrap();
    let pay = unit(&s.pay);
    assert_eq!(pay["file"], "pay.py");
    assert_eq!(pay["lines"], json!([1, 2]));
    assert_eq!(pay["state"], "flagged");
    assert_eq!(pay["note"], NOTE);
    assert!(pay["level"].is_string() && pay["status"].is_string());
    let tax = unit(&s.tax);
    assert_eq!(
        (&tax["file"], &tax["state"]),
        (&json!("tax.py"), &json!("pending"))
    );
    assert!(tax.get("note").is_none());
    assert!(
        text.contains(&format!("pay.py:1-2 | unit {} | ", s.pay)),
        "{text}"
    );
    assert!(
        text.contains(&format!("  note of the user: {NOTE}\n")),
        "{text}"
    );
    assert!(
        !text.contains("amount * 2"),
        "it points to code, it has none: {text}"
    );

    // Without an item: the one of the directory it runs in.
    let (_, here) = mcp.ok("review", json!({}));
    assert_eq!(here, data);
    let (_, by_dir) = mcp.ok("review", json!({"repo": dir.join("pay.py")}));
    assert_eq!(by_dir, data);

    // Flagged: the unit to fix, and only that.
    let (text, data) = mcp.ok("flagged", json!({}));
    let units = data["units"].as_array().unwrap();
    assert_eq!(units.len(), 1);
    assert_eq!(units[0]["id"], s.pay.as_str());
    assert_eq!(units[0]["note"], NOTE);
    assert!(
        text.contains("1 flagged unit.\n") && !text.contains("tax.py"),
        "{text}"
    );

    // A client of a revision before structured results gets the text alone.
    let mut old = s.home.mcp(&dir);
    old.initialize("2025-03-26");
    let result = old.tool("flagged", json!({}));
    assert_eq!(result["isError"], false);
    assert!(result.get("structuredContent").is_none(), "{result}");
    assert!(self::text(&result).contains(NOTE));
}

#[test]
fn an_answer_reaches_the_server() {
    let mut s = scene();
    let mut mcp = s.home.mcp(&s.repo.path());
    mcp.initialize("2025-06-18");

    let said = "pay charges the amount now";
    let (text, data) = mcp.ok("answer", json!({"unit": s.pay, "text": said}));
    assert_eq!(data, json!({"item": s.item, "unit": s.pay}));
    assert!(text.contains("stays flagged"), "{text}");

    // The user's client sees it, and the unit is as flagged as before.
    let units = units_of(&mut s.user, &s.item);
    let pay = units.iter().find(|u| u.id == s.pay).unwrap();
    assert_eq!(pay.answer.as_deref(), Some(said));
    assert_eq!(pay.decision, Decision::Flagged);
    // And the agent reads it back.
    let (_, data) = mcp.ok("flagged", json!({"item": s.item}));
    assert_eq!(data["units"][0]["answer"], said);

    // An answer goes on a flagged unit of the item, and says something.
    let no = mcp.fails("answer", json!({"unit": s.tax, "text": said}));
    assert!(no.contains("is not flagged"), "{no}");
    let no = mcp.fails("answer", json!({"unit": "no.py::none", "text": said}));
    assert!(no.starts_with("no unit no.py::none in item "), "{no}");
    let no = mcp.fails("answer", json!({"unit": s.pay, "text": "  "}));
    assert!(no.starts_with("`text` is missing"), "{no}");
    let no = mcp.fails("answer", json!({"unit": s.pay, "text": "x".repeat(2001)}));
    assert!(no.starts_with("`text` is too long"), "{no}");
    let units = units_of(&mut s.user, &s.item);
    assert!(units.iter().all(|u| u.id == s.pay || u.answer.is_none()));
}

#[test]
fn request_review_gives_the_turn_to_the_user() {
    let mut s = scene();
    let dir = s.repo.path();
    let mut mcp = s.home.mcp(&dir);
    mcp.initialize("2025-06-18");

    // The user sends what is flagged: the agent's turn.
    let send = Action::Send {
        item: s.item.clone(),
    };
    s.user.act(send).unwrap();
    let (_, data) = mcp.ok("inbox", json!({}));
    assert_eq!(data["items"][0]["turn"], "agent");
    let (_, data) = mcp.ok("flagged", json!({}));
    assert_eq!(data["turn"], "agent");
    assert_eq!(data["units"][0]["fix"], "sent");

    // The agent fixes the unit and says it is done.
    s.repo
        .write("pay.py", "def pay(amount):\n    return amount + 0\n");
    let did = "pay charges the amount plus nothing";
    let (text, data) = mcp.ok("request_review", json!({"summary": did}));
    assert_eq!(data["item"]["id"], s.item.as_str());
    assert_eq!(data["item"]["summary"], did);
    assert!(text.contains(&format!("  your summary: {did}\n")), "{text}");
    assert_eq!(data["item"]["turn"], "user");
    assert_eq!(data["item"]["kind"], "fix_returned");
    assert_eq!(data["item"]["fix_rounds"], 1);
    assert!(
        text.starts_with(&format!(
            "Item {} is with the user now (fix returned).",
            s.item
        )),
        "{text}"
    );

    // The user's client has the turn, the round's result, and still the
    // session of the agent that worked here.
    s.user.act(Action::Subscribe { item: None }).unwrap();
    let item = s.user.state().items[0].clone();
    assert_eq!((item.kind, item.turn), (ItemKind::FixReturned, Turn::Yours));
    assert_eq!(item.summary.as_deref(), Some(did));
    let agent = item.agent.unwrap();
    assert_eq!(
        (agent.agent.as_str(), agent.session_id.as_deref()),
        ("claude", Some("s1"))
    );
    let units = units_of(&mut s.user, &s.item);
    let pay = units
        .iter()
        .find(|u| u.file == Path::new("pay.py"))
        .unwrap();
    assert_eq!(pay.fix, Some(Fix::Fixed));
    assert_eq!(
        pay.decision,
        Decision::Pending,
        "the fix waits for the user"
    );

    // The round is over, and the answer on its unit still goes in.
    mcp.ok(
        "answer",
        json!({"unit": pay.id, "text": "it charges the amount"}),
    );
    let units = units_of(&mut s.user, &s.item);
    let pay = units
        .iter()
        .find(|u| u.file == Path::new("pay.py"))
        .unwrap();
    assert_eq!(pay.answer.as_deref(), Some("it charges the amount"));

    // By item id, too: a call without a summary takes the old one away.
    let (_, data) = mcp.ok("request_review", json!({"item": s.item}));
    assert_eq!(data["item"]["turn"], "user");
    assert!(data["item"].get("summary").is_none(), "{data}");
    let no = mcp.fails("request_review", json!({"summary": "x".repeat(2001)}));
    assert!(no.starts_with("`summary` is too long"), "{no}");
    let no = mcp.fails("request_review", json!({"item": "nope"}));
    assert_eq!(no, "no item nope: `inbox` lists the items and their ids");

    // A change with no item yet gets one, with the agent's name and the
    // summary.
    let other = repo();
    let new = json!({"repo": other.path(), "summary": "a new change"});
    let (_, data) = mcp.ok("request_review", new);
    assert_eq!(data["item"]["turn"], "user");
    assert_eq!(data["item"]["summary"], "a new change");
    assert_ne!(data["item"]["id"], s.item.as_str());
    let (text, data) = mcp.ok("inbox", json!({"all": true}));
    assert_eq!(data["items"].as_array().unwrap().len(), 2);
    assert!(text.contains("  your summary: a new change\n"), "{text}");
    s.user.act(Action::Subscribe { item: None }).unwrap();
    let items = s.user.state().items.iter();
    let made = items.clone().find(|i| i.id != s.item).unwrap();
    assert_eq!(made.agent.as_ref().unwrap().agent, "test-agent");
    assert_eq!(made.summary.as_deref(), Some("a new change"));

    // An item whose change is gone leaves the inbox: nothing waits.
    other.git(&["checkout", "-q", "."]);
    let gone = made.id.clone();
    let (text, data) = mcp.ok("request_review", json!({"item": gone}));
    assert_eq!(data, json!({"item": null}));
    assert!(
        text.starts_with("There is no change to review in "),
        "{text}"
    );
    let (_, data) = mcp.ok("inbox", json!({"all": true}));
    assert_eq!(data["items"].as_array().unwrap().len(), 1);

    // Where nothing changed, nothing waits.
    let clean = FixtureRepo::new();
    clean.write("a.py", "x = 1\n").commit("init");
    let (text, data) = mcp.ok("request_review", json!({"repo": clean.path()}));
    assert_eq!(data, json!({"item": null}));
    assert!(
        text.starts_with("There is no change to review in "),
        "{text}"
    );
}

#[test]
fn what_goes_wrong_is_said_in_the_right_place() {
    let s = scene();
    let mut mcp = s.home.mcp(&s.repo.path());
    mcp.initialize("2025-06-18");
    let error = |answer: &Value| {
        assert!(answer.get("result").is_none(), "{answer}");
        (
            answer["error"]["code"].as_i64().unwrap(),
            answer["error"]["message"].as_str().unwrap().to_string(),
        )
    };

    // The protocol's errors.
    mcp.write("{not json");
    let answer = mcp.read();
    assert_eq!(answer["id"], Value::Null);
    assert_eq!(error(&answer), (-32700, "Parse error".to_string()));
    mcp.write("[]");
    assert_eq!(error(&mcp.read()).0, -32600);
    mcp.write(r#"{"jsonrpc":"2.0","id":7}"#);
    assert_eq!(error(&mcp.read()).0, -32600);
    let answer = mcp.ask("resources/list", json!({}));
    assert_eq!(
        error(&answer),
        (-32601, "Method not found: resources/list".to_string())
    );
    let answer = mcp.ask("tools/call", json!({"name": "accept", "arguments": {}}));
    assert_eq!(error(&answer), (-32602, "Unknown tool: accept".to_string()));
    let answer = mcp.ask("tools/call", json!({"arguments": {}}));
    assert_eq!(error(&answer).0, -32602);
    let answer = mcp.ask("initialize", json!({}));
    assert_eq!(error(&answer).0, -32602);
    // A notification it does not know gets no answer; a batch gets one line.
    mcp.write(r#"{"jsonrpc":"2.0","method":"notifications/unknown"}"#);
    mcp.write(
        r#"[{"jsonrpc":"2.0","id":"a","method":"ping"},{"jsonrpc":"2.0","method":"notifications/cancelled"},{"jsonrpc":"2.0","id":"b","method":"nope"}]"#,
    );
    let batch = mcp.read();
    assert_eq!(batch[0], json!({"jsonrpc": "2.0", "id": "a", "result": {}}));
    assert_eq!(batch[1]["id"], "b");
    assert_eq!(error(&batch[1]).0, -32601);

    // A tool's errors: a result the agent reads.
    let no = mcp.fails("review", json!({"item": "nope"}));
    assert_eq!(no, "no item nope: `inbox` lists the items and their ids");
    let no = mcp.fails("review", json!({"item": 4}));
    assert_eq!(no, "`item` must be a string");
    let no = mcp.fails("answer", json!({"unit": s.pay}));
    assert_eq!(no, "`text` is missing: say what you did about the unit");
    let no = mcp.fails("request_review", json!({"text": "done"}));
    assert_eq!(
        no,
        "unknown argument `text`: this tool takes item, repo, summary"
    );
    let no = mcp.fails("request_review", json!({"summary": 3}));
    assert_eq!(no, "`summary` must be a string");
    let no = mcp.fails("inbox", json!({"all": "yes"}));
    assert_eq!(no, "`all` must be true or false");
    let no = mcp.fails("flagged", json!({"repo": "/no/such/dir"}));
    assert!(no.starts_with("no directory /no/such/dir"), "{no}");
    let answer = mcp.ask("tools/call", json!({"name": "inbox", "arguments": []}));
    assert_eq!(error(&answer).0, -32602);
    // An argument given as "" is one that was not given.
    let (_, data) = mcp.ok("flagged", json!({"item": "", "repo": " "}));
    assert_eq!(data["item"], s.item.as_str());
    let no = mcp.fails("flagged", json!({"repo": s.home.dir.path()}));
    assert!(no.ends_with("is not inside a git repository"), "{no}");
    let other = repo();
    let no = mcp.fails("flagged", json!({"repo": other.path()}));
    assert!(no.starts_with("teer has no item for "), "{no}");
    assert!(no.contains("`request_review` hands in the change"), "{no}");

    // It still serves after all of that.
    let (_, data) = mcp.ok("flagged", json!({}));
    assert_eq!(data["units"][0]["id"], s.pay.as_str());
}

/// Stop process `pid` or let it go on, or end it.
fn signal(pid: u32, name: &str) {
    let status = Command::new("kill").args([name, &pid.to_string()]).status();
    assert!(status.unwrap().success(), "kill {name} {pid}");
}

#[test]
fn a_server_that_stops_is_started_again() {
    let s = scene();
    let mut mcp = s.home.mcp(&s.repo.path());
    mcp.initialize("2025-06-18");
    let flagged = |mcp: &mut Mcp| mcp.ok("flagged", json!({})).1["units"][0]["note"].clone();
    assert_eq!(flagged(&mut mcp), NOTE);

    // Stopped between two calls: the next call starts it, and the
    // review is as it was.
    let first = s.home.server_pid().unwrap();
    assert!(teer::client::kill_server(&s.home.endpoint()).unwrap());
    assert_eq!(flagged(&mut mcp), NOTE);
    let second = s.home.server_pid().unwrap();
    assert_ne!(first, second);

    // Killed, so its socket is still there.
    signal(second, "-KILL");
    while process_alive(second) {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(flagged(&mut mcp), NOTE);
    let third = s.home.server_pid().unwrap();
    assert_ne!(second, third);

    // It stops in the middle of a call: the server holds still while the
    // call comes in, then is told to end. The call is done all the same,
    // by this server or by the next.
    for tool in ["request_review", "flagged", "answer"] {
        let pid = s.home.server_pid().unwrap();
        signal(pid, "-STOP");
        let ends = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(300));
            signal(pid, "-TERM");
            signal(pid, "-CONT");
        });
        let arguments = match tool {
            "request_review" => json!({"summary": "done"}),
            "answer" => json!({"unit": s.pay, "text": "fixed"}),
            _ => json!({}),
        };
        let (_, data) = mcp.ok(tool, arguments);
        ends.join().unwrap();
        match tool {
            "request_review" => assert_eq!(data["item"]["summary"], "done"),
            "answer" => assert_eq!(data["unit"], s.pay.as_str()),
            _ => assert_eq!(data["units"][0]["note"], NOTE),
        }
    }
    let (_, data) = mcp.ok("flagged", json!({}));
    assert_eq!(data["units"][0]["answer"], "fixed");

    // It takes the request and is gone with no answer (here: a stand-in
    // on the server's socket that does just that). The call runs once
    // more, and that starts the server.
    let user = s.home.user();
    let state = serde_json::to_string(&Message::State(user.state().clone())).unwrap();
    drop(user);
    assert!(teer::client::kill_server(&s.home.endpoint()).unwrap());
    let socket = s.home.paths().socket();
    let listener = UnixListener::bind(&socket).unwrap();
    let stand_in = std::thread::spawn(move || {
        let (stream, _) = listener.accept().unwrap();
        let mut lines = BufReader::new(&stream).lines();
        let hello = lines.next().unwrap().unwrap();
        writeln!(&stream, "{state}").unwrap();
        let request = lines.next().unwrap().unwrap();
        drop(listener);
        std::fs::remove_file(&socket).unwrap();
        (hello, request)
    });
    let (_, data) = mcp.ok("answer", json!({"unit": s.pay, "text": "again"}));
    assert_eq!(data["unit"], s.pay.as_str());
    let (hello, request) = stand_in.join().unwrap();
    assert!(hello.contains(r#""client":"mcp""#), "{hello}");
    assert!(request.contains(r#""name":"subscribe""#), "{request}");
    assert!(s.home.server_pid().is_some(), "a real server runs again");
    let (_, data) = mcp.ok("flagged", json!({}));
    assert_eq!(data["units"][0]["answer"], "again");
}

#[test]
fn a_server_that_cannot_start_is_a_tool_error() {
    let home = Home::new();
    // The data dir is under a file: no server can run there.
    let file = home.dir.path().join("file");
    std::fs::write(&file, "").unwrap();
    let mut child = Command::new(teer_bin())
        .arg("mcp")
        .current_dir(home.dir.path())
        .env("TEER_DATA_DIR", file.join("data"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    // No hello first: it would wait for the server too.
    let call = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call",
        "params": {"name": "inbox", "arguments": {}}});
    writeln!(stdin, "{call}").unwrap();
    writeln!(stdin, r#"{{"jsonrpc":"2.0","id":2,"method":"ping"}}"#).unwrap();
    drop(stdin);
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success());
    let out = String::from_utf8(out.stdout).unwrap();
    let lines: Vec<Value> = (out.lines())
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(lines.len(), 2, "{out}");
    let result = &lines[0]["result"];
    assert_eq!(result["isError"], true, "{out}");
    let said = text(result);
    assert!(
        said.starts_with("the teer server did not start (see "),
        "{said}"
    );
    // It still serves.
    assert_eq!(lines[1], json!({"jsonrpc": "2.0", "id": 2, "result": {}}));
}

#[test]
fn mcp_config_prints_the_entry_for_a_client() {
    isolate_env();
    let out = Command::new(teer_bin()).args(["mcp", "config"]).output();
    let out = out.unwrap();
    assert!(out.status.success());
    let printed = String::from_utf8(out.stdout).unwrap();
    let block: Value = serde_json::from_str(&printed).unwrap();
    let entry = &block["mcpServers"]["teer"];
    assert_eq!(entry["args"], json!(["mcp"]));
    let command = Path::new(entry["command"].as_str().unwrap());
    assert!(command.is_absolute(), "{printed}");
    assert_eq!(
        command.canonicalize().unwrap(),
        teer_bin().canonicalize().unwrap()
    );
    assert_eq!(printed.lines().count(), 5, "{printed}");
}
