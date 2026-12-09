//! `teer notify` and the loop without a human: a hook that reports a stop
//! stays quiet and makes one item per change; a critical finding from the
//! code goes back to the agent that stopped, through the hook that waits
//! or through its session; each round is on the item and on its units;
//! the round limit, `auto = "off"` and `findings = "facts"` hold.
//!
//! The agents are stand-ins: the hook's JSON is written to stdin by the
//! test, a Claude Code session is a Unix socket with its registry file.
//! Each test has a server directory of its own, and a server it started
//! as a process is killed when the test ends.

use std::io::{Read, Write};
use std::os::unix::net::UnixListener;
use std::path::Path;
use std::process::{Command, Output, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use teer::client::{Blocking, Endpoint};
use teer::config::{Config, LoopAuto, LoopFindings};
use teer::proto::{
    Action, BUILD, ClientKind, Event, Fix, Item, ItemKind, ReviewState, Target, Turn, Via,
};
use teer::review::model::{Change as Statement, LineRef, Marker, Prep, Risk, Side};
use teer::server::store::{Paths, read_pid};
use teer::server::{Change, Options, Running, ServerHandle};

use crate::common::{FixtureRepo, isolate_env, teer_bin};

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

    /// A server in this process, with `config`.
    async fn start(&self, config: Config) -> Running {
        let opts = Options {
            paths: self.paths(),
            config,
            build: BUILD.to_string(),
            echo: false,
        };
        teer::server::start(opts).await.unwrap()
    }

    fn server_pid(&self) -> Option<u32> {
        read_pid(&self.paths().pid()).filter(|&pid| pid != std::process::id())
    }

    /// `teer` on this directory's server, with a config file of its own
    /// (none is written: the defaults) and `stdin` piped in.
    fn teer(&self, args: &[&str], stdin: Option<&str>) -> Output {
        let mut child = Command::new(teer_bin())
            .args(args)
            .current_dir(self.dir.path())
            .env("TEER_DATA_DIR", self.paths().dir)
            .env("TEER_CONFIG", self.dir.path().join("config.toml"))
            .env_remove("TEER_DEBUG")
            .stdin(match stdin {
                Some(_) => Stdio::piped(),
                None => Stdio::null(),
            })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        if let Some(text) = stdin {
            let mut pipe = child.stdin.take().unwrap();
            pipe.write_all(text.as_bytes()).unwrap();
        }
        child.wait_with_output().unwrap()
    }

    fn items(&self) -> Vec<Item> {
        let out = self.teer(&["ls", "--json"], None);
        serde_json::from_slice(&out.stdout).unwrap()
    }

    fn log(&self) -> String {
        std::fs::read_to_string(self.paths().log()).unwrap_or_default()
    }
}

impl Drop for Home {
    fn drop(&mut self) {
        if let Some(pid) = self.server_pid() {
            let _ = Command::new("kill").args(["-9", &pid.to_string()]).status();
        }
    }
}

/// Wait until `get` gives something, for at most 20 seconds.
fn eventually<T>(what: &str, mut get: impl FnMut() -> Option<T>) -> T {
    let begun = Instant::now();
    loop {
        if let Some(got) = get() {
            return got;
        }
        assert!(begun.elapsed() < Duration::from_secs(20), "never: {what}");
        std::thread::sleep(Duration::from_millis(30));
    }
}

/// A key as AWS writes them, put together here so no scanner takes this
/// file for a leak.
fn key(tail: &str) -> String {
    ["AKIA", tail].concat()
}

const PAY: &str = "def pay(amount):\n    return amount * 2\n";
const SHOP: &str = "from pay import pay\n\n\ndef checkout(cart):\n    return pay(cart.total)\n";

fn tax(body: &str) -> String {
    format!("def tax(amount):\n{body}    return amount\n")
}

fn fee(body: &str) -> String {
    format!("def fee(amount):\n{body}    return 1\n")
}

/// A repository on branch `feat` with nothing critical: one function
/// changed.
fn plain() -> FixtureRepo {
    let r = FixtureRepo::new();
    r.write("tax.py", &tax("")).commit("init");
    r.git(&["checkout", "-q", "-b", "feat"]);
    r.write("tax.py", &tax("    amount += 1\n"));
    r
}

/// A repository on branch `feat` where `pay` is removed and `checkout`
/// still calls it: a fact from the code that needs a close look.
fn removed_but_called() -> FixtureRepo {
    let r = FixtureRepo::new();
    r.write("pay.py", PAY).write("shop.py", SHOP).commit("init");
    r.git(&["checkout", "-q", "-b", "feat"]);
    r.write("pay.py", "");
    r
}

fn waits(dir: &Path, session: &str) -> Event {
    Event::AgentWaits {
        agent: "claude".into(),
        cwd: dir.to_path_buf(),
        session_id: Some(session.into()),
        seconds: 5,
    }
}

fn stopped(dir: &Path, session: &str) -> Event {
    Event::AgentStopped {
        agent: "claude".into(),
        cwd: dir.to_path_buf(),
        session_id: Some(session.into()),
    }
}

/// The fix state of each unit of `review` that has one, by symbol.
fn fixes(review: &ReviewState) -> Vec<(String, Fix)> {
    let mut all: Vec<(String, Fix)> = (review.units.iter())
        .filter_map(|u| Some((u.symbol.clone(), u.fix?)))
        .collect();
    all.sort_by(|a, b| a.0.cmp(&b.0));
    all
}

async fn state(handle: &ServerHandle, id: &str) -> (Item, Vec<(String, Fix)>) {
    let review = handle.review(id).await.unwrap();
    (handle.item(id).unwrap(), fixes(&review))
}

/// Whether a turn came to the user among the changes told since `turns`
/// was taken.
fn turn_came(turns: &mut tokio::sync::broadcast::Receiver<Change>, id: &str) -> bool {
    let mut came = false;
    while let Ok(change) = turns.try_recv() {
        came |= change == Change::Turn(id.to_string());
    }
    came
}

/// A Claude Code session `session` in `repo`, as its registry describes
/// it, listening on a socket. What each connection that says something
/// wrote, line by line.
struct Session {
    _dir: tempfile::TempDir,
    said: mpsc::Receiver<Vec<String>>,
}

fn claude_session(pid: u32, session: &str, repo: &Path) -> Session {
    session_that(pid, session, repo, None)
}

/// [`claude_session`] that keeps each connection open until the sender
/// it gives says so (at most 2 seconds): the message to it is on its way
/// that long.
fn slow_claude_session(pid: u32, session: &str, repo: &Path) -> (Session, mpsc::Sender<()>) {
    let (go, hold) = mpsc::channel();
    (session_that(pid, session, repo, Some(hold)), go)
}

fn session_that(pid: u32, session: &str, repo: &Path, hold: Option<mpsc::Receiver<()>>) -> Session {
    // A Unix socket path may be at most about 104 bytes.
    let dir = tempfile::Builder::new()
        .prefix("tn")
        .tempdir_in("/tmp")
        .unwrap();
    let sock = dir.path().join("s.sock");
    let listener = UnixListener::bind(&sock).unwrap();
    let registry = isolate_env().path().join("agents/claude/sessions");
    std::fs::create_dir_all(&registry).unwrap();
    let entry = json!({
        "pid": pid, "sessionId": session, "cwd": repo, "startedAt": 1000,
        "version": "2.1.322", "peerProtocol": 1, "kind": "interactive",
        "messagingSocketPath": sock, "name": format!("teer-{pid}"), "status": "idle",
        "statusUpdatedAt": 3000, "updatedAt": 2000,
    });
    std::fs::write(registry.join(format!("{pid}.json")), entry.to_string()).unwrap();
    let (tx, said) = mpsc::channel();
    std::thread::spawn(move || {
        for conn in listener.incoming() {
            let mut conn = conn.unwrap();
            let mut text = String::new();
            let _ = conn.read_to_string(&mut text);
            if text.is_empty() {
                continue;
            }
            if tx.send(text.lines().map(String::from).collect()).is_err() {
                return;
            }
            if let Some(hold) = &hold {
                let _ = hold.recv_timeout(Duration::from_secs(2));
            }
        }
    });
    Session { _dir: dir, said }
}

impl Session {
    /// The message the session got.
    fn message(&self) -> String {
        let lines = (self.said.recv_timeout(Duration::from_secs(20))).expect("a message");
        let line: Value = serde_json::from_str(lines.last().unwrap()).unwrap();
        line["message"]["content"].as_str().unwrap().to_string()
    }

    /// No other message comes within `wait`.
    fn nothing_more(&self, wait: Duration) -> bool {
        self.said.recv_timeout(wait).is_err()
    }
}

/// The id of the unit named `symbol` in item `id`.
async fn unit_id(handle: &ServerHandle, id: &str, symbol: &str) -> String {
    let review = handle.review(id).await.unwrap();
    let unit = review.units.iter().find(|u| u.symbol == symbol);
    unit.expect("the unit").id.clone()
}

fn flag(item: &str, unit: String) -> Action {
    Action::Flag {
        item: item.into(),
        unit,
    }
}

fn send(item: &str) -> Action {
    Action::Send { item: item.into() }
}

#[test]
fn notify_outside_a_repository_is_silent_and_exits_0() {
    let home = Home::new();
    let nowhere = tempfile::tempdir().unwrap();
    let dir = nowhere.path().to_str().unwrap();
    let stdin = json!({"session_id": "s1", "cwd": dir, "stop_hook_active": false}).to_string();
    let runs: [(&[&str], Option<&str>); 5] = [
        (&["notify", "--agent", "claude", "--cwd", dir], None),
        (
            &["notify", "--agent", "claude", "--wait", "2"],
            Some(&stdin),
        ),
        (
            &["notify", "--agent", "claude", "--wait", "2"],
            Some("no json"),
        ),
        (&["notify", "--agent", "pi", "--cwd", "/no/such/dir"], None),
        (
            &["notify", "--agent", "codex", "{\"cwd\":\"/no/such\"}"],
            None,
        ),
    ];
    for (args, stdin) in runs {
        let out = home.teer(args, stdin);
        assert!(out.status.success(), "{args:?}");
        assert_eq!(
            (out.stdout.as_slice(), out.stderr.as_slice()),
            (&b""[..], &b""[..]),
            "{args:?}"
        );
    }
    // The copies that report beside the hook are done by now or soon:
    // none of them starts a server for a place that is no repository.
    std::thread::sleep(Duration::from_millis(500));
    assert!(home.server_pid().is_none() && !home.paths().inbox().exists());
}

#[test]
fn notify_with_claudes_stdin_json_makes_one_item_and_updates_it() {
    let home = Home::new();
    let r = plain();
    let hook = |session: &str| {
        json!({
            "session_id": session, "transcript_path": "/t.jsonl", "cwd": r.path(),
            "hook_event_name": "Stop", "stop_hook_active": false,
        })
        .to_string()
    };
    // The hook runs elsewhere: the JSON says where the agent worked.
    let out = home.teer(&["notify", "--agent", "claude"], Some(&hook("s1")));
    assert!(out.status.success());
    assert!(out.stdout.is_empty() && out.stderr.is_empty());
    let item = eventually("the item", || home.items().into_iter().next());
    assert_eq!((item.kind, item.turn), (ItemKind::AgentWork, Turn::Yours));
    assert_eq!(item.repo, r.path());
    let agent = item.agent.as_ref().unwrap();
    assert_eq!(
        (agent.agent.as_str(), agent.session_id.as_deref()),
        ("claude", Some("s1"))
    );
    // Nothing critical: the loop without a human did nothing.
    assert_eq!((item.fix_rounds, item.auto_fix), (0, None));

    // A flag wins over the JSON; the same change is the same item.
    let args = ["notify", "--agent", "claude", "--session", "s2"];
    let out = home.teer(&args, Some(&hook("s1")));
    assert!(out.status.success() && out.stdout.is_empty());
    eventually("the session of the second stop", || {
        let items = home.items();
        let session = items[0].agent.as_ref()?.session_id.clone();
        (session.as_deref() == Some("s2")).then_some(())
    });
    let items = home.items();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].id, item.id);

    // Codex hands its notify program one JSON argument.
    let codex = json!({"type": "agent-turn-complete", "thread-id": "t9", "cwd": r.path()});
    let out = home.teer(&["notify", "--agent", "codex", &codex.to_string()], None);
    assert!(out.status.success() && out.stdout.is_empty() && out.stderr.is_empty());
    eventually("the codex thread", || {
        let agent = home.items().into_iter().next()?.agent?;
        (agent.agent == "codex" && agent.session_id.as_deref() == Some("t9")).then_some(())
    });
    assert_eq!(home.items().len(), 1);
}

#[test]
fn a_critical_fact_goes_back_through_the_hook_that_waits() {
    let home = Home::new();
    let r = removed_but_called();
    let hook = |active: bool| {
        json!({"session_id": "s1", "cwd": r.path(), "stop_hook_active": active}).to_string()
    };
    let wait = ["notify", "--agent", "claude", "--wait", "20"];
    let out = home.teer(&wait, Some(&hook(false)));
    assert!(out.status.success() && out.stderr.is_empty());
    // What Claude Code's Stop hook needs to make the session go on.
    let answer: Value = serde_json::from_slice(&out.stdout).expect("the hook's answer");
    assert_eq!(answer["decision"], "block");
    let reason = answer["reason"].as_str().unwrap();
    assert!(reason.contains("fix round 1 of 2"), "{reason}");
    assert!(
        reason.contains("pay.py:1-2 (before the change), function `pay`"),
        "{reason}"
    );
    assert!(
        reason.contains("1 caller still calls it: shop.py::checkout"),
        "{reason}"
    );

    // The round is on the item and on the unit: nothing is hidden.
    let items = home.items();
    assert_eq!(items.len(), 1);
    let item = &items[0];
    assert_eq!((item.turn, item.fix_rounds), (Turn::Theirs, 1));
    let auto = item.auto_fix.as_ref().expect("the loop's round");
    assert_eq!((auto.rounds, auto.round, auto.via), (1, 1, Via::Hook));
    assert_eq!(auto.text, reason);
    let mut client = Blocking::attach(&home.endpoint(), ClientKind::Cli)
        .unwrap()
        .expect("the server the hook started");
    let follow = Action::Subscribe {
        item: Some(item.id.clone()),
    };
    client.act(follow.clone()).unwrap();
    let review = client.state().review.as_ref().unwrap();
    assert_eq!(fixes(review), [("pay".to_string(), Fix::Sent)]);
    assert!(home.log().contains("through the hook"), "{}", home.log());

    // The agent stops again and changed nothing: the same finding is not
    // given twice, the session may stop, and the item comes to the user.
    let out = home.teer(&wait, Some(&hook(true)));
    assert!(out.status.success());
    assert_eq!(String::from_utf8_lossy(&out.stdout), "");
    let item = &home.items()[0];
    assert_eq!(
        (item.kind, item.turn, item.fix_rounds),
        (ItemKind::FixReturned, Turn::Yours, 1)
    );
    client.act(follow).unwrap();
    let review = client.state().review.as_ref().unwrap();
    assert_eq!(fixes(review), [("pay".to_string(), Fix::NotFixed)]);

    // An agent whose hook can't give anything back gets nothing printed.
    let codex = json!({"type": "agent-turn-complete", "thread-id": "t1", "cwd": r.path()});
    let args = ["notify", "--agent", "codex", "--wait", "5"];
    let out = home.teer(&[&args[..], &[&codex.to_string()]].concat(), None);
    assert!(out.status.success() && out.stdout.is_empty() && out.stderr.is_empty());
    // Its stop is in before the test ends, so its copy starts no server.
    eventually("the codex stop", || {
        let agent = home.items().into_iter().next()?.agent?;
        (agent.agent == "codex").then_some(())
    });
}

#[tokio::test(flavor = "multi_thread")]
async fn a_second_stop_says_what_is_to_check_and_what_is_not_fixed() {
    let home = Home::new();
    let server = home.start(Config::default()).await;
    let handle = &server.handle;
    // `pay` is removed and still called; `tax` and `fee` each get a
    // hard-coded key.
    let r = FixtureRepo::new();
    r.write("pay.py", PAY)
        .write("shop.py", SHOP)
        .write("tax.py", &tax(""))
        .write("fee.py", &fee(""))
        .commit("init");
    r.git(&["checkout", "-q", "-b", "feat"]);
    r.write("pay.py", "")
        .write(
            "tax.py",
            &tax(&format!("    k = '{}'\n", key("Q3EGRT7ZPLM2XKVB"))),
        )
        .write(
            "fee.py",
            &fee(&format!("    k = '{}'\n", key("Z7XWVT2QPLM4RKDA"))),
        );

    let mut turns = handle.subscribe();
    let id = handle.emit(waits(&r.path(), "s1")).await.unwrap().unwrap();
    let (item, units) = state(handle, &id).await;
    assert_eq!((item.turn, item.fix_rounds), (Turn::Theirs, 1));
    let sent = |name: &str| (name.to_string(), Fix::Sent);
    assert_eq!(units, [sent("fee"), sent("pay"), sent("tax")]);
    let text = &item.auto_fix.as_ref().unwrap().text;
    assert!(text.contains("3 critical findings"), "{text}");
    assert!(
        text.contains("Security: hard-coded AWS access key (AKIA…) (line 2)"),
        "{text}"
    );
    assert!(
        !text.contains("Q3EGRT7ZPLM2XKVB"),
        "the key itself stays out"
    );
    assert!(!turn_came(&mut turns, &id), "the agent has it first");

    // The tree goes quiet while the agent works: its round goes on.
    r.write("tax.py", &tax("    amount += 0\n"));
    let quiet = Event::TreeQuiet { repo: r.path() };
    assert_eq!(handle.emit(quiet).await.unwrap().as_ref(), Some(&id));
    let (item, units) = state(handle, &id).await;
    assert_eq!((item.kind, item.turn), (ItemKind::AgentWork, Turn::Theirs));
    assert_eq!(units, [sent("fee"), sent("pay"), sent("tax")]);
    assert!(!turn_came(&mut turns, &id));

    // The agent stops: it took the key out of `tax`, changed the caller
    // of `pay`, and left `fee` as it was.
    r.write("tax.py", &tax("    amount += 2\n"))
        .write("shop.py", "def checkout(cart):\n    return cart.total\n");
    assert_eq!(
        handle.emit(waits(&r.path(), "s1")).await.unwrap().as_ref(),
        Some(&id)
    );
    let (item, units) = state(handle, &id).await;
    assert_eq!(
        units,
        [
            ("fee".to_string(), Fix::NotFixed),
            ("pay".to_string(), Fix::Fixed),
            ("tax".to_string(), Fix::Fixed),
        ]
    );
    // What is not fixed is not sent again: the item comes to the user,
    // once, and says the agent had one round.
    assert_eq!(
        (item.kind, item.turn, item.fix_rounds),
        (ItemKind::FixReturned, Turn::Yours, 1)
    );
    assert_eq!(item.auto_fix.as_ref().unwrap().rounds, 1);
    assert!(turn_came(&mut turns, &id));
    server.handle.shutdown();
    server.wait().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn after_the_last_round_the_item_comes_to_the_user() {
    let home = Home::new();
    let server = home.start(Config::default()).await;
    let handle = &server.handle;
    let r = FixtureRepo::new();
    r.write("tax.py", &tax("")).commit("init");
    r.git(&["checkout", "-q", "-b", "feat"]);
    // Each time it stops, the agent has changed the code and a key is
    // still in it.
    let keys = ["Q3EGRT7ZPLM2XKVB", "Z7XWVT2QPLM4RKDA", "M4RKDAZ7XWVT2QPL"];
    let leak = |n: usize| r.write("tax.py", &tax(&format!("    k{n} = '{}'\n", key(keys[n]))));
    let mut turns = handle.subscribe();

    leak(0);
    let id = handle.emit(waits(&r.path(), "s1")).await.unwrap().unwrap();
    let (item, _) = state(handle, &id).await;
    assert_eq!((item.turn, item.fix_rounds), (Turn::Theirs, 1));
    assert!(
        item.auto_fix
            .as_ref()
            .unwrap()
            .text
            .contains("round 1 of 2"),
        "{item:?}"
    );

    leak(1);
    handle.emit(waits(&r.path(), "s1")).await.unwrap();
    let (item, units) = state(handle, &id).await;
    assert_eq!((item.turn, item.fix_rounds), (Turn::Theirs, 2));
    assert_eq!(units, [("tax".to_string(), Fix::Sent)]);
    let auto = item.auto_fix.as_ref().unwrap();
    assert_eq!((auto.rounds, auto.round), (2, 2));
    assert!(auto.text.contains("round 2 of 2"), "{}", auto.text);
    assert!(!turn_came(&mut turns, &id), "the agent still has it");

    // `max_rounds` is 2: the third stop sends nothing, fixed or not.
    leak(2);
    handle.emit(waits(&r.path(), "s1")).await.unwrap();
    let (item, units) = state(handle, &id).await;
    assert_eq!(
        (item.kind, item.turn, item.fix_rounds),
        (ItemKind::FixReturned, Turn::Yours, 2)
    );
    assert_eq!(item.auto_fix.as_ref().unwrap().rounds, 2);
    assert_eq!(units, [("tax".to_string(), Fix::Fixed)], "to check");
    assert!(item.counts.close > 0, "the finding is still there to judge");
    assert!(turn_came(&mut turns, &id));
    server.handle.shutdown();
    server.wait().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn auto_off_sends_nothing() {
    let home = Home::new();
    let mut config = Config::default();
    config.auto_loop.auto = LoopAuto::Off;
    let server = home.start(config).await;
    let handle = &server.handle;
    let r = removed_but_called();
    let session = claude_session(880_001, "off-session", &r.path());

    // The hook that waits gets no answer to print.
    let hook = json!({"session_id": "off-session", "cwd": r.path()}).to_string();
    let home = tokio::task::spawn_blocking(move || {
        let out = home.teer(&["notify", "--agent", "claude", "--wait", "5"], Some(&hook));
        assert!(out.status.success() && out.stdout.is_empty() && out.stderr.is_empty());
        home
    })
    .await
    .unwrap();
    // And a stop with no hook that waits sends nothing to the session.
    let id = handle.emit(stopped(&r.path(), "off-session")).await;
    let id = id.unwrap().unwrap();
    let (item, units) = state(handle, &id).await;
    assert_eq!((item.turn, item.fix_rounds), (Turn::Yours, 0));
    assert_eq!((item.auto_fix, units), (None, Vec::new()));
    assert!(item.counts.close > 0, "the finding waits for the user");
    assert!(
        session
            .said
            .recv_timeout(Duration::from_millis(400))
            .is_err(),
        "nothing goes to the session"
    );
    assert!(!home.log().contains("loop:"), "{}", home.log());
    server.handle.shutdown();
    server.wait().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_loop_turned_off_for_one_repository_sends_nothing_there() {
    let home = Home::new();
    let server = home.start(Config::default()).await;
    let handle = &server.handle;
    let r = removed_but_called();
    let other = removed_but_called();
    let session = claude_session(880_002, "repo-off-session", &r.path());
    let file = home.dir.path().join("config.toml");
    let path = r.path().canonicalize().unwrap();
    let table = format!("[repo.\"{}\".loop]\nauto = \"off\"\n", path.display());
    std::fs::write(&file, table).unwrap();
    handle.set_config_file(file);

    // The first stop there: the item is new, the table counts already.
    let id = handle.emit(stopped(&r.path(), "repo-off-session")).await;
    let id = id.unwrap().unwrap();
    let (item, units) = state(handle, &id).await;
    assert_eq!((item.turn, item.fix_rounds), (Turn::Yours, 0));
    assert_eq!((item.auto_fix, units), (None, Vec::new()));
    assert!(item.counts.close > 0, "the finding waits for the user");
    // A hook that waits gets nothing either.
    handle
        .emit(waits(&r.path(), "repo-off-session"))
        .await
        .unwrap();
    let (item, _) = state(handle, &id).await;
    assert_eq!((item.turn, item.auto_fix), (Turn::Yours, None));
    assert!(
        session
            .said
            .recv_timeout(Duration::from_millis(400))
            .is_err(),
        "nothing goes to the session"
    );
    assert!(!home.log().contains("loop:"), "{}", home.log());

    // Every other repository keeps the loop of the config.
    let id = handle.emit(waits(&other.path(), "s2")).await;
    let (item, _) = state(handle, &id.unwrap().unwrap()).await;
    assert_eq!(item.turn, Turn::Theirs);
    assert!(item.auto_fix.is_some());
    server.handle.shutdown();
    server.wait().await;
}

/// Make the model say something of high risk about the first unit of
/// `item`, with the line it is about.
async fn model_says(handle: &ServerHandle, item: &str, statement: &str) {
    let said = Statement {
        marker: Marker::Changed,
        statement: statement.into(),
        evidence: vec![LineRef {
            side: Side::New,
            line: 2,
        }],
        risk: Risk::High,
    };
    let change = handle.change(item, |review| {
        review.units[0].prep = Prep::Ready;
        review.units[0].changes = vec![said];
    });
    change.await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn facts_ignores_what_only_the_model_says() {
    let home = Home::new();
    let server = home.start(Config::default()).await;
    let handle = &server.handle;
    let r = plain();
    let session = claude_session(880_002, "facts-session", &r.path());
    let id = handle.emit(stopped(&r.path(), "facts-session")).await;
    let id = id.unwrap().unwrap();
    model_says(handle, &id, "Charges the card twice.").await;
    assert_eq!(handle.item(&id).unwrap().counts.close, 1, "a close look");

    // Neither the model's part getting ready nor the next stop sends it.
    handle
        .set_prepared(&id, teer::proto::Prepared::Ready)
        .unwrap();
    assert_eq!(
        handle
            .emit(waits(&r.path(), "facts-session"))
            .await
            .unwrap(),
        Some(id.clone())
    );
    assert!(
        session
            .said
            .recv_timeout(Duration::from_millis(400))
            .is_err(),
        "nothing goes to the session"
    );
    let (item, units) = state(handle, &id).await;
    assert_eq!((item.turn, item.fix_rounds), (Turn::Yours, 0));
    assert_eq!((item.auto_fix, units), (None, Vec::new()));
    server.handle.shutdown();
    server.wait().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn all_sends_the_models_finding_to_the_session_when_it_is_ready() {
    let home = Home::new();
    let mut config = Config::default();
    config.auto_loop.findings = LoopFindings::All;
    let server = home.start(config).await;
    let handle = &server.handle;
    let r = plain();
    let session = claude_session(880_003, "all-session", &r.path());
    let id = handle.emit(stopped(&r.path(), "all-session")).await;
    let id = id.unwrap().unwrap();
    assert_eq!(handle.item(&id).unwrap().turn, Turn::Yours);

    // The model's part is done and found something critical: no hook
    // waits, so it goes to the session that stopped.
    model_says(handle, &id, "Charges the card twice.").await;
    handle
        .set_prepared(&id, teer::proto::Prepared::Ready)
        .unwrap();
    let message = session.message();
    assert!(message.contains("tax.py:1-3, function `tax`"), "{message}");
    assert!(
        message.contains("High risk: Charges the card twice (line 2)."),
        "{message}"
    );
    let (item, units) = state(handle, &id).await;
    assert_eq!((item.turn, item.fix_rounds), (Turn::Theirs, 1));
    assert_eq!(units, [("tax".to_string(), Fix::Sent)]);
    let auto = item.auto_fix.unwrap();
    assert_eq!((auto.via, auto.text), (Via::Session, message));
    server.handle.shutdown();
    server.wait().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_round_that_reaches_no_session_is_taken_back() {
    let home = Home::new();
    let server = home.start(Config::default()).await;
    let handle = &server.handle;
    let r = removed_but_called();
    let mut turns = handle.subscribe();
    // No hook waits and the session the stop names does not run.
    let id = handle.emit(stopped(&r.path(), "gone-session")).await;
    let id = id.unwrap().unwrap();
    eventually("the round taken back", || {
        home.log().contains("it comes to the user").then_some(())
    });
    let (item, units) = state(handle, &id).await;
    assert_eq!(
        (item.kind, item.turn, item.fix_rounds),
        (ItemKind::AgentWork, Turn::Yours, 0)
    );
    assert_eq!((item.auto_fix, units), (None, Vec::new()));
    assert!(turn_came(&mut turns, &id), "the turn came to the user");
    assert!(
        home.log()
            .contains("not sent (its session doesn't run now)"),
        "{}",
        home.log()
    );

    // The next stop does not try the same round again.
    handle
        .emit(stopped(&r.path(), "gone-session"))
        .await
        .unwrap();
    let item = handle.item(&id).unwrap();
    assert_eq!((item.turn, item.fix_rounds), (Turn::Yours, 0));
    assert_eq!(home.log().matches("loop: round").count(), 1);

    // An item opened by the user has no agent: the loop leaves it alone.
    let other = removed_but_called();
    let open = Action::Open {
        target: Target::Repo {
            path: other.path(),
            base: None,
        },
    };
    let id = handle.apply(open).await.unwrap().unwrap();
    assert_eq!(handle.item(&id).unwrap().turn, Turn::Yours);
    server.handle.shutdown();
    server.wait().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_round_of_the_loop_reaches_the_agent_once() {
    let home = Home::new();
    let server = home.start(Config::default()).await;
    let handle = &server.handle;
    let r = removed_but_called();
    let session = claude_session(880_011, "once-session", &r.path());
    // No hook waits: the round goes to the session, from the loop alone.
    let id = handle.emit(stopped(&r.path(), "once-session")).await;
    let id = id.unwrap().unwrap();
    let message = session.message();
    assert!(message.contains("1 critical finding"), "{message}");
    // The round is saved as the server's own state: reading the review
    // takes nothing in from the file and tells no change.
    let mut told = handle.subscribe();
    let (item, units) = state(handle, &id).await;
    assert!(told.try_recv().is_err(), "a read told a change");
    assert_eq!((item.turn, item.fix_rounds), (Turn::Theirs, 1));
    assert_eq!(units, [("pay".to_string(), Fix::Sent)]);

    // The reviewer flags a unit and sends while that round is out: the
    // server refuses, so the agent has one message and one round.
    let pay = unit_id(handle, &id, "pay").await;
    handle.apply(flag(&id, pay)).await.unwrap();
    let err = handle.apply(send(&id)).await.unwrap_err();
    assert_eq!(
        err.to_string(),
        "what is flagged is out already: take the turn back to send again"
    );
    assert!(session.nothing_more(Duration::from_millis(400)));
    let item = handle.item(&id).unwrap();
    assert_eq!(
        (item.turn, item.fix_rounds, item.sent),
        (Turn::Theirs, 1, None)
    );

    // The agent stops with the same code: the same finding does not go
    // out again, and the item comes to the user.
    handle
        .emit(stopped(&r.path(), "once-session"))
        .await
        .unwrap();
    let item = handle.item(&id).unwrap();
    assert_eq!((item.turn, item.fix_rounds), (Turn::Yours, 1));
    assert!(session.nothing_more(Duration::from_millis(400)));
    assert_eq!(home.log().matches("sent to the session").count(), 1);
    server.handle.shutdown();
    server.wait().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_send_on_its_way_goes_once_and_keeps_the_loop_out() {
    let home = Home::new();
    let server = home.start(Config::default()).await;
    let handle = &server.handle;
    // Nothing critical yet: `tax` changed, `pay` is there and called.
    let r = FixtureRepo::new();
    r.write("pay.py", PAY)
        .write("shop.py", SHOP)
        .write("tax.py", &tax(""))
        .commit("init");
    r.git(&["checkout", "-q", "-b", "feat"]);
    r.write("tax.py", &tax("    amount += 1\n"));
    let (session, go) = slow_claude_session(880_012, "slow-session", &r.path());
    let id = handle.emit(stopped(&r.path(), "slow-session")).await;
    let id = id.unwrap().unwrap();
    assert_eq!(handle.item(&id).unwrap().turn, Turn::Yours);
    let tax = unit_id(handle, &id, "tax").await;
    handle.apply(flag(&id, tax)).await.unwrap();

    // While the reviewer's send is on its way to the session: a second
    // send, and the agent stops with a critical fact in its change.
    r.write("pay.py", "");
    let (first, second, stop) =
        tokio::join!(handle.apply(send(&id)), handle.apply(send(&id)), async {
            let stop = handle.emit(stopped(&r.path(), "slow-session")).await;
            let _ = go.send(());
            stop
        },);
    first.unwrap();
    assert_eq!(
        second.unwrap_err().to_string(),
        "what is flagged goes out now: wait for it"
    );
    assert_eq!(stop.unwrap().as_ref(), Some(&id));
    let message = session.message();
    assert!(message.contains("# Review findings"), "{message}");
    assert!(
        session.nothing_more(Duration::from_millis(600)),
        "one message: the reviewer's"
    );
    // One round, the reviewer's: the loop began none beside it.
    let item = handle.item(&id).unwrap();
    assert_eq!((item.fix_rounds, item.auto_fix), (1, None));
    assert!(!home.log().contains("loop: round"), "{}", home.log());
    server.handle.shutdown();
    server.wait().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_repository_has_its_own_loop_settings() {
    let home = Home::new();
    let server = home.start(Config::default()).await;
    let handle = &server.handle;
    let (off, one) = (removed_but_called(), removed_but_called());
    let path = home.dir.path().join("config.toml");
    let tables = format!(
        "[repo.\"{}\".loop]\nauto = \"off\"\n\n[repo.\"{}\".loop]\nmax_rounds = 1\n",
        off.path().display(),
        one.path().display()
    );
    std::fs::write(&path, tables).unwrap();
    handle.set_config_file(path);

    // Off for this repository: the item is the user's at once, though it
    // is new and the server's own config has the loop on.
    let mut turns = handle.subscribe();
    let id = handle.emit(waits(&off.path(), "s1")).await;
    let id = id.unwrap().unwrap();
    let (item, units) = state(handle, &id).await;
    assert_eq!((item.turn, item.fix_rounds), (Turn::Yours, 0));
    assert_eq!((item.auto_fix, units), (None, Vec::new()));
    assert!(turn_came(&mut turns, &id));

    // One round at most for the other one.
    let id = handle.emit(waits(&one.path(), "s2")).await;
    let id = id.unwrap().unwrap();
    let item = handle.item(&id).unwrap();
    assert_eq!((item.turn, item.fix_rounds), (Turn::Theirs, 1));
    let text = item.auto_fix.unwrap().text;
    assert!(text.contains("This is fix round 1 of 1"), "{text}");
    assert_eq!(home.log().matches("loop: round").count(), 1);
    server.handle.shutdown();
    server.wait().await;
}

#[test]
fn the_loop_acts_on_facts_unless_the_config_says_all() {
    assert_eq!(Config::default().auto_loop.findings, LoopFindings::Facts);
    let c: Config = toml::from_str("[loop]\nfindings = \"all\"\n").unwrap();
    assert_eq!(
        (
            c.auto_loop.findings,
            c.auto_loop.auto,
            c.auto_loop.max_rounds
        ),
        (LoopFindings::All, LoopAuto::Critical, 2)
    );
    assert!(toml::from_str::<Config>("[loop]\nfindings = \"some\"\n").is_err());
}
