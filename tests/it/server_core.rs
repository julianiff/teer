//! The server core past the basic path: `send` reaches the agent's
//! session or says how the agent pulls, a pull request is an item with
//! or without a clone and `send` posts its review, proposed changes are
//! asked for and put in, a plain `teer` and the server share a review
//! file without losing each other's work, an editor registers its
//! address, and the small things of the command line.
//!
//! The agents are stand-ins: Codex is the script of [`send_env`], Claude
//! Code a socket with its registry file, `gh` and the page opener the
//! scripts of [`Fakes`], the agent that proposes a change a `claude`
//! script on the `PATH` of a server process.

use std::io::Read;
use std::os::unix::net::UnixListener;
use std::path::Path;
use std::process::{Child, Stdio};
use std::time::{Duration, Instant};

use serde_json::json;
use teer::client::{Blocking, Client, kill_server};
use teer::config::LoopAuto;
use teer::proto::{
    Action, BUILD, ClientKind, Decision, Event, Fix, HunkState, Item, ItemKind, Message,
    ReviewState, Target, Turn, UnitState, Update,
};
use teer::review::store;

use crate::common::run::{Fakes, GithubPr};
use crate::common::sandbox::Sandbox;
use crate::common::{isolate_env, send_env};
use crate::server::{Home, open, repo, stopped, subscribe, until};

/// A Codex thread id no other test uses.
fn codex_thread() -> String {
    static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(1);
    let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    format!("019a1b2c-3d4e-7f50-9c0d-{n:012}")
}

fn agent_stopped(agent: &str, dir: &Path, session: Option<&str>) -> Event {
    Event::AgentStopped {
        agent: agent.into(),
        cwd: dir.to_path_buf(),
        session_id: session.map(String::from),
    }
}

fn review(c: &Client) -> &ReviewState {
    c.state().review.as_ref().expect("the review")
}

/// The unit of `file` in the review `c` follows.
fn unit_of(c: &Client, file: &str) -> UnitState {
    let units = &review(c).units;
    let found = units.iter().find(|u| u.file == Path::new(file));
    found.unwrap_or_else(|| panic!("no unit in {file}")).clone()
}

fn item<'a>(c: &'a Client, id: &str) -> &'a Item {
    let items = &c.state().items;
    items.iter().find(|i| i.id == id).expect("the item")
}

fn flag(item: &str, unit: &str) -> Action {
    Action::Flag {
        item: item.into(),
        unit: unit.into(),
    }
}

fn note(item: &str, unit: &str, text: &str) -> Action {
    Action::Note {
        item: item.into(),
        unit: unit.into(),
        text: Some(text.into()),
    }
}

fn send(item: &str) -> Action {
    Action::Send { item: item.into() }
}

// ---- send: an agent's change ---------------------------------------------------

#[tokio::test(flavor = "multi_thread")]
async fn send_gives_the_flagged_units_to_the_session_that_stopped() {
    let home = Home::new();
    let codex = send_env();
    let server = home.start(BUILD).await;
    let mut c = Client::connect(&home.endpoint(), ClientKind::Nvim)
        .await
        .unwrap();
    let r = repo();
    let thread = codex_thread();
    let stop = agent_stopped("codex", &r.path(), Some(&thread));
    let id = c.emit(stop).await.unwrap().unwrap();
    c.act(subscribe(&id)).await.unwrap();
    let pay = unit_of(&c, "pay.py").id;
    c.act(flag(&id, &pay)).await.unwrap();
    c.act(note(&id, &pay, "why twice the amount?"))
        .await
        .unwrap();

    c.act(send(&id)).await.unwrap();
    let name = &thread[..8];
    assert_eq!(
        c.said(),
        Some(
            format!(
                "Sent 1 flagged unit to Codex session {name}. teer checks the changes when the agent stops."
            )
            .as_str()
        )
    );
    let it = item(&c, &id);
    assert_eq!(it.turn, Turn::Theirs);
    assert_eq!(
        it.sent.as_deref(),
        Some(format!("sent to Codex session {name}").as_str())
    );
    assert_eq!(it.fix_rounds, 1);
    assert_eq!(unit_of(&c, "pay.py").fix, Some(Fix::Sent));
    assert_eq!(unit_of(&c, "tax.py").fix, None);

    // The message is the one `<space>M` sends: the flagged unit, its code
    // and the note, and nothing of the unit that is not flagged.
    let args = std::fs::read_to_string(codex.codex_calls.join(format!("{thread}.args"))).unwrap();
    let args: Vec<&str> = args.split('\0').filter(|a| !a.is_empty()).collect();
    assert_eq!(args[..2], ["queue", &format!("--thread={thread}")]);
    let text = args[2].strip_prefix("--message=").expect("the message");
    assert!(
        text.starts_with("These are the findings of my review, made in teer."),
        "{text}"
    );
    assert!(text.contains("# Review findings\n\n1 finding on"), "{text}");
    assert!(
        text.contains("`pay`") && text.contains("> why twice the amount?"),
        "{text}"
    );
    assert!(!text.contains("`tax`"), "{text}");
    let cwd = std::fs::read_to_string(codex.codex_calls.join(format!("{thread}.cwd"))).unwrap();
    assert_eq!(Path::new(cwd.trim()), r.path());

    // It is out: a second send would reach the agent twice.
    let err = c.act(send(&id)).await.unwrap_err();
    assert_eq!(
        err.to_string(),
        "what is flagged is out already: take the turn back to send again"
    );
    assert_eq!(c.said(), None);

    // The agent says what it did; a unit there is not says so.
    let answer = |unit: &str| Action::Answer {
        item: id.clone(),
        unit: unit.into(),
        text: "It was a test value: back to once.".into(),
    };
    c.act(answer(&pay)).await.unwrap();
    assert_eq!(
        unit_of(&c, "pay.py").answer.as_deref(),
        Some("It was a test value: back to once.")
    );
    let err = c.act(answer("no::unit")).await.unwrap_err();
    assert_eq!(err.to_string(), "no unit no::unit");

    // Take the turn back: no fix, nothing is out, and it can go again.
    c.act(Action::TakeBack { item: id.clone() }).await.unwrap();
    let it = item(&c, &id);
    assert_eq!((it.turn, it.sent.as_deref()), (Turn::Yours, None));
    assert_eq!((it.kind, it.fix_rounds), (ItemKind::AgentWork, 1));
    assert_eq!(unit_of(&c, "pay.py").fix, None);
    assert_eq!(unit_of(&c, "pay.py").decision, Decision::Flagged);
    c.act(send(&id)).await.unwrap();
    assert_eq!(item(&c, &id).fix_rounds, 2);
    let args = std::fs::read_to_string(codex.codex_calls.join(format!("{thread}.args"))).unwrap();
    assert!(args.contains("This is round 2"), "{args}");
    server.handle.shutdown();
    server.wait().await;
}

/// A Claude Code session `id` in `cwd` as its registry names it, in the
/// folder teer reads in tests. The socket it listens on.
/// The terminal screen starts or resumes the agent itself: it tells the
/// server `sent`, and the agent's session gets no second message.
#[tokio::test(flavor = "multi_thread")]
async fn sent_gives_the_turn_and_delivers_nothing() {
    let home = Home::new();
    let codex = send_env();
    let _server = home.start(BUILD).await;
    let mut c = Client::connect(&home.endpoint(), ClientKind::Tui)
        .await
        .unwrap();
    let r = repo();
    let thread = codex_thread();
    let stop = agent_stopped("codex", &r.path(), Some(&thread));
    let id = c.emit(stop).await.unwrap().unwrap();
    c.act(subscribe(&id)).await.unwrap();
    let pay = unit_of(&c, "pay.py").id;
    c.act(flag(&id, &pay)).await.unwrap();

    c.act(Action::Sent { item: id.clone() }).await.unwrap();
    let it = item(&c, &id);
    assert_eq!(it.turn, Turn::Theirs);
    assert_eq!(it.sent.as_deref(), Some("sent by the terminal screen"));
    assert_eq!(it.fix_rounds, 1);
    assert_eq!(unit_of(&c, "pay.py").fix, Some(Fix::Sent));
    assert!(!codex.codex_calls.join(format!("{thread}.args")).exists());

    // Told twice: still one round.
    c.act(Action::Sent { item: id.clone() }).await.unwrap();
    assert_eq!(item(&c, &id).fix_rounds, 1);
}

fn claude_session(dir: &Path, pid: u32, id: &str, cwd: &Path) -> UnixListener {
    let sock = dir.join(format!("{pid}.sock"));
    let listener = UnixListener::bind(&sock).unwrap();
    let registry = teer::send::Dirs::from_env().claude.join("sessions");
    std::fs::create_dir_all(&registry).unwrap();
    let entry = json!({
        "pid": pid, "sessionId": id, "cwd": cwd, "startedAt": 1000,
        "version": "2.1.322", "peerProtocol": 1, "kind": "interactive",
        "messagingSocketPath": sock, "name": "shop-fix", "status": "idle",
    });
    std::fs::write(registry.join(format!("{pid}.json")), entry.to_string()).unwrap();
    listener
}

#[tokio::test(flavor = "multi_thread")]
async fn send_reaches_a_claude_code_session_over_its_socket() {
    let home = Home::new();
    let server = home.start(BUILD).await;
    let mut c = Client::connect(&home.endpoint(), ClientKind::Tui)
        .await
        .unwrap();
    let r = repo();
    // A socket's path is short: under `/tmp`.
    let socks = tempfile::Builder::new()
        .prefix("tc")
        .tempdir_in("/tmp")
        .unwrap();
    let session = "5d0c7a11-8f6e-4f3b-9a55-3b1d5f0e2a77";
    let listener = claude_session(socks.path(), 4_100_077, session, &r.path());
    let (tx, got) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        for conn in listener.incoming() {
            let mut text = String::new();
            let _ = conn.unwrap().read_to_string(&mut text);
            if !text.is_empty() {
                let _ = tx.send(text);
                return;
            }
        }
    });

    let stop = agent_stopped("claude", &r.path(), Some(session));
    let id = c.emit(stop).await.unwrap().unwrap();
    c.act(subscribe(&id)).await.unwrap();
    let tax = unit_of(&c, "tax.py").id;
    c.act(flag(&id, &tax)).await.unwrap();
    c.act(send(&id)).await.unwrap();
    assert_eq!(
        item(&c, &id).sent.as_deref(),
        Some("sent to Claude Code session 5d0c7a11")
    );
    let text = got.recv_timeout(Duration::from_secs(5)).expect("a message");
    assert!(
        text.contains("# Review findings") && text.contains("`tax`"),
        "{text}"
    );
    server.handle.shutdown();
    server.wait().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn send_without_a_session_gives_the_turn_and_says_how_the_agent_pulls() {
    let home = Home::new();
    let server = home.start(BUILD).await;
    let mut c = Client::connect(&home.endpoint(), ClientKind::Cli)
        .await
        .unwrap();
    // The session that stopped is gone: nothing listens for it.
    let r = repo();
    let id = c.emit(stopped(&r.path())).await.unwrap().unwrap();
    c.act(subscribe(&id)).await.unwrap();
    let pay = unit_of(&c, "pay.py").id;
    c.act(flag(&id, &pay)).await.unwrap();
    c.act(send(&id)).await.unwrap();
    let said = c.said().expect("what the server says").to_string();
    assert_eq!(
        said,
        "No agent session took 1 flagged unit (the session isn't registered any more; has it \
ended?). It is the agent's turn: it gets them with the teer MCP tool `flagged`."
    );
    let it = item(&c, &id);
    assert_eq!(it.turn, Turn::Theirs);
    assert_eq!(
        it.sent.as_deref(),
        Some(
            "not sent (the session isn't registered any more; has it ended?): the agent gets it \
with the teer MCP tool `flagged`"
        )
    );
    assert_eq!(unit_of(&c, "pay.py").fix, Some(Fix::Sent));
    let log = std::fs::read_to_string(home.paths().log()).unwrap();
    assert!(log.contains(&format!("send {id}: the session")), "{log}");

    // The agent pulled it and stopped: the fix returned, and what was
    // sent is no longer said.
    r.write(
        "pay.py",
        "def pay(amount):\n    return amount\n\n\ndef twice(amount):\n    return 2 * amount\n",
    );
    c.emit(stopped(&r.path())).await.unwrap();
    let it = item(&c, &id);
    assert_eq!((it.kind, it.turn), (ItemKind::FixReturned, Turn::Yours));
    assert_eq!(it.sent, None);

    // A change no agent is known of (the tree watch found it).
    let other = repo();
    let quiet = Event::TreeQuiet { repo: other.path() };
    let id = c.emit(quiet).await.unwrap().unwrap();
    c.act(subscribe(&id)).await.unwrap();
    let pay = unit_of(&c, "pay.py").id;
    c.act(flag(&id, &pay)).await.unwrap();
    c.act(send(&id)).await.unwrap();
    assert!(
        c.said().unwrap().starts_with(
            "No agent session took 1 flagged unit (teer knows no agent of this change)."
        ),
        "{:?}",
        c.said()
    );
    assert_eq!(item(&c, &id).turn, Turn::Theirs);
    server.handle.shutdown();
    server.wait().await;
}

// ---- Pull requests -------------------------------------------------------------

const SHOP: &str = "def pay(amount):\n    return amount\n\n\ndef tax(amount):\n    return amount\n";
const SHOP_PR: &str =
    "def pay(amount):\n    return amount * 2\n\n\ndef tax(amount):\n    return amount * 3\n";

fn requested(url: &str, clone: Option<&Path>) -> Event {
    Event::ReviewRequested {
        pr: url.into(),
        repo: clone.map(Path::to_path_buf),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_pull_request_without_a_clone_is_an_item_that_says_why_it_has_no_review() {
    let home = Home::new();
    let server = home.start(BUILD).await;
    let mut c = Client::connect(&home.endpoint(), ClientKind::Cli)
        .await
        .unwrap();
    let url = "https://github.com/acme/nowhere/pull/3";
    let id = c.emit(requested(url, None)).await.unwrap().unwrap();
    let it = item(&c, &id).clone();
    assert_eq!((it.kind, it.turn), (ItemKind::ReviewRequested, Turn::Yours));
    assert_eq!(it.title, "acme/nowhere#3");
    assert_eq!(
        it.problem.as_deref(),
        Some("teer knows no clone of acme/nowhere: open the pull request from inside one")
    );
    assert_eq!(it.counts.units, 0);
    // No review to follow, to send or to decide in: each says why.
    let why = "teer knows no clone of acme/nowhere: open the pull request from inside one";
    let err = c.act(subscribe(&id)).await.unwrap_err();
    assert_eq!(err.to_string(), why);
    let err = c.act(send(&id)).await.unwrap_err();
    assert_eq!(err.to_string(), why);
    // The same pull request again is the same item.
    let again = Event::ReviewReceived {
        pr: url.into(),
        repo: None,
    };
    assert_eq!(c.emit(again).await.unwrap().unwrap(), id);
    assert_eq!(c.state().items.len(), 1);
    assert_eq!(item(&c, &id).kind, ItemKind::ReviewReceived);

    // A clone that has no such pull request: the fetch fails, the item
    // waits and says so.
    let pr = GithubPr::new(&[("shop.py", SHOP)], &[("shop.py", SHOP_PR)]);
    let gone = format!("https://github.com/acme/shop/pull/{}", pr.n + 100_000);
    let clone = pr.repo.path();
    let id = c
        .emit(requested(&gone, Some(&clone)))
        .await
        .unwrap()
        .unwrap();
    let it = item(&c, &id);
    assert!(it.problem.is_some() && it.pr.is_none(), "{it:?}");
    assert_eq!(it.repo, clone, "the clone, until there is a checkout");

    // `teer ls` shows the problem in the item's row.
    c.act(Action::Close { item: id.clone() }).await.unwrap();
    server.handle.shutdown();
    server.wait().await;
    let rows = home.teer(&["ls"]);
    assert_eq!(
        rows,
        format!("yours   review received   acme/nowhere#3  acme/nowhere#3  {why}\n")
    );
    let items: Vec<Item> = serde_json::from_str(&home.teer(&["ls", "--json"])).unwrap();
    assert_eq!(items[0].problem.as_deref(), Some(why));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_pull_request_is_reviewed_in_teers_checkout_and_send_posts_the_review() {
    let home = Home::new();
    let fakes = Fakes::new();
    let server = home.start(BUILD).await;
    server.handle.set_tools(fakes.tools());
    let mut c = Client::connect(&home.endpoint(), ClientKind::Nvim)
        .await
        .unwrap();
    let mut pr = GithubPr::new(&[("shop.py", SHOP)], &[("shop.py", SHOP_PR)]);
    let clone = pr.repo.path();
    let id = c
        .emit(requested(&pr.url(), Some(&clone)))
        .await
        .unwrap()
        .unwrap();
    let it = item(&c, &id).clone();
    assert_eq!((it.kind, it.turn), (ItemKind::ReviewRequested, Turn::Yours));
    assert_eq!(it.problem, None);
    let of = it.pr.as_ref().expect("the pull request");
    assert_eq!((of.owner.as_str(), of.repo.as_str()), ("acme", "shop"));
    assert_eq!((of.number, of.url.as_str()), (pr.n, pr.url().as_str()));
    assert_eq!(it.counts.units, 2);
    assert_ne!(it.repo, clone, "teer's own checkout");
    assert!(it.repo.join("shop.py").is_file());
    c.act(subscribe(&id)).await.unwrap();
    assert_eq!(review(&c).root, it.repo.canonicalize().unwrap());
    assert_eq!(review(&c).head, pr.head);
    let unit = |c: &Client, symbol: &str| {
        let units = &review(c).units;
        units.iter().find(|u| u.symbol == symbol).unwrap().clone()
    };
    let (pay, tax) = (unit(&c, "pay").id, unit(&c, "tax").id);

    // Nothing decided, nothing noted: there is nothing to post.
    let err = c.act(send(&id)).await.unwrap_err();
    assert_eq!(
        err.to_string(),
        "nothing is flagged, and units still wait: there is nothing to post"
    );
    assert_eq!(fakes.gh_calls(), 0);

    // A flagged unit with a note: changes are requested, the note goes
    // on its line, and the author has the turn.
    c.act(flag(&id, &pay)).await.unwrap();
    c.act(note(&id, &pay, "why twice the amount?"))
        .await
        .unwrap();
    fakes.gh_fails();
    let err = c.act(send(&id)).await.unwrap_err();
    assert!(err.to_string().starts_with("gh failed: HTTP 401"), "{err}");
    assert_eq!(item(&c, &id).turn, Turn::Yours, "nothing changed");
    assert_eq!(unit(&c, "pay").fix, None);
    std::fs::remove_file(fakes.dir.path().join("gh_fails")).unwrap();
    let before = fakes.gh_calls();

    c.act(send(&id)).await.unwrap();
    let line = format!("Changes requested on PR #{} on GitHub.", pr.n);
    assert_eq!(c.said(), Some(line.as_str()));
    let it = item(&c, &id);
    assert_eq!(
        (it.turn, it.sent.as_deref()),
        (Turn::Theirs, Some(line.as_str()))
    );
    assert_eq!(it.fix_rounds, 1);
    assert_eq!(unit(&c, "pay").fix, Some(Fix::Sent));
    assert_eq!(fakes.gh_calls(), before + 1);
    let posted = fakes.gh_stdin(before + 1);
    assert_eq!(posted["event"], "REQUEST_CHANGES");
    assert_eq!(posted["commit_id"], pr.head.as_str());
    let comments = posted["comments"].as_array().expect("an inline comment");
    assert_eq!(comments.len(), 1);
    assert_eq!(comments[0]["path"], "shop.py");
    assert!(
        comments[0]["body"]
            .as_str()
            .unwrap()
            .contains("why twice the amount?"),
        "{posted}"
    );

    // The author pushes a fix of `pay`: the review is requested again,
    // the turn comes back, and each unit that went out says how it went.
    let fixed =
        "def pay(amount):\n    return amount\n\n\ndef tax(amount):\n    return amount * 3\n";
    let head = pr.push(&[("shop.py", fixed)]);
    assert_eq!(
        c.emit(requested(&pr.url(), None)).await.unwrap().unwrap(),
        id
    );
    let it = item(&c, &id);
    assert_eq!((it.turn, it.sent.as_deref()), (Turn::Yours, None));
    assert_eq!(review(&c).head, head);
    assert!(
        review(&c).units.iter().all(|u| u.symbol != "pay"),
        "the fix took the change of pay away"
    );
    assert_eq!(unit(&c, "tax").decision, Decision::Pending);

    // Every unit accepted: send approves, once.
    let accept = Action::Accept {
        item: id.clone(),
        unit: tax.clone(),
    };
    c.act(accept).await.unwrap();
    c.act(send(&id)).await.unwrap();
    let line = format!("PR #{} approved on GitHub.", pr.n);
    assert_eq!(c.said(), Some(line.as_str()));
    let posted = fakes.gh_stdin(fakes.gh_calls());
    assert_eq!(posted["event"], "APPROVE");
    assert_eq!(posted["commit_id"], head.as_str());
    assert_eq!(item(&c, &id).turn, Turn::Theirs);
    let calls = fakes.gh_calls();
    let err = c.act(send(&id)).await.unwrap_err();
    assert_eq!(
        err.to_string(),
        format!("You approved PR #{} at this head already.", pr.n)
    );
    assert_eq!(fakes.gh_calls(), calls);
    server.handle.shutdown();
    server.wait().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_pull_request_finds_the_clone_of_an_item_and_a_proposed_change_is_a_suggestion() {
    let home = Home::new();
    let fakes = Fakes::new();
    let server = home.start(BUILD).await;
    server.handle.set_tools(fakes.tools());
    let mut c = Client::connect(&home.endpoint(), ClientKind::Cli)
        .await
        .unwrap();
    let pr = GithubPr::new(&[("shop.py", SHOP)], &[("shop.py", SHOP_PR)]);
    // The user has a change of their own in the clone: its item names
    // the repository the pull request belongs to.
    pr.repo.write("notes.py", "def note():\n    return 1\n");
    let own = c.act(open(pr.repo.path())).await.unwrap().unwrap();
    let id = c.emit(requested(&pr.url(), None)).await.unwrap().unwrap();
    assert_ne!(own, id);
    let it = item(&c, &id).clone();
    assert_eq!((it.problem, it.counts.units), (None, 2));
    c.act(subscribe(&id)).await.unwrap();
    let pay = review(&c).units.iter().find(|u| u.symbol == "pay").unwrap();
    let pay = pay.id.clone();

    // A change the agent proposed (as the engine keeps it): on a pull
    // request `apply` writes nothing; the hunk is a suggestion and the
    // unit is flagged.
    let proposal: teer::fix::Proposal = serde_json::from_value(json!({
        "reason": {"for": "note"},
        "summary": "Pay the amount once.",
        "hunks": [{
            "file": "shop.py", "lines": {"start": 2, "end": 2},
            "old": "    return amount * 2\n", "new": "    return amount\n",
            "why": "The amount is paid once.", "state": "proposed", "parses": true,
        }],
    }))
    .unwrap();
    let keep = pay.clone();
    let kept = server.handle.change(&id, move |r| {
        use teer::review::model::{DiveKind, DiveResult};
        let result = DiveResult {
            text: proposal.summary.clone(),
            sources: Vec::new(),
            proposal: Some(proposal),
        };
        let unit = r.unit_mut(&keep).expect("the unit");
        unit.dive.results.insert(DiveKind::Fix, result);
    });
    kept.await.unwrap();
    let apply = Action::Apply {
        item: id.clone(),
        unit: pay.clone(),
        hunks: Vec::new(),
    };
    c.act(apply.clone()).await.unwrap();
    let unit = review(&c).units.iter().find(|u| u.id == pay).unwrap();
    assert_eq!(unit.decision, Decision::Flagged);
    let hunks = &unit.proposal.as_ref().expect("the proposal").hunks;
    assert_eq!(hunks[0].state, HunkState::Suggested);
    assert_eq!(
        std::fs::read_to_string(it.repo.join("shop.py")).unwrap(),
        SHOP_PR,
        "the checkout is as the pull request has it"
    );
    let err = c.act(apply).await.unwrap_err();
    assert_eq!(
        err.to_string(),
        "every proposed hunk is put in or suggested already"
    );

    // The posted review carries it as a suggestion on its line.
    c.act(send(&id)).await.unwrap();
    let posted = fakes.gh_stdin(fakes.gh_calls());
    assert_eq!(posted["event"], "REQUEST_CHANGES");
    let body = posted["comments"][0]["body"].as_str().unwrap();
    assert!(
        body.contains("```suggestion\n    return amount\n```"),
        "{posted}"
    );
    server.handle.shutdown();
    server.wait().await;
}

// ---- Proposed changes ----------------------------------------------------------

/// A server process that is killed and reaped when the test ends.
struct Process(Child);

impl Drop for Process {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// Start `teer server` for `home` as a process whose `PATH` is the
/// sandbox's: the agent it asks is the sandbox's `claude`.
fn server_process(home: &Home, sb: &Sandbox, dir: &Path) -> Process {
    let mut cmd = sb.command(dir, &["server"]);
    cmd.env("TEER_DATA_DIR", home.paths().dir)
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let process = Process(cmd.spawn().unwrap());
    let begun = Instant::now();
    while !home.paths().socket().exists() {
        assert!(
            begun.elapsed() < Duration::from_secs(30),
            "no server came up"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    process
}

#[test]
fn propose_asks_the_agent_and_apply_puts_the_hunks_into_the_working_tree() {
    let home = Home::new();
    let sb = Sandbox::new();
    sb.config("provider = \"claude\"\n");
    // The agent: reads the prompt, answers with two hunks, one in the
    // unit's own change and one in a file the change does not touch.
    let answer = json!({
        "type": "result", "subtype": "success", "is_error": false, "result": "",
        "structured_output": {
            "summary": "Tax at four times, and a fee of two.",
            "hunks": [
                {"file": "tax.py", "old": "    return amount * 3\n",
                 "new": "    return amount * 4\n", "why": "Four times is the rate."},
                {"file": "fee.py", "old": "    return 1\n", "new": "    return 2\n",
                 "why": "The fee is two."},
            ],
        },
    });
    let prompt = sb.root.path().join("prompt");
    sb.program(
        "claude",
        &format!("cat > '{}'\ncat <<'JSON'\n{answer}\nJSON", prompt.display()),
    );
    let r = repo();
    r.write("fee.py", "def fee(amount):\n    return 1\n");
    r.git(&["add", "fee.py"]);
    r.git(&["commit", "-q", "-m", "fee", "fee.py"]);
    let _server = server_process(&home, &sb, &r.path());
    let mut c = Blocking::attach(&home.endpoint(), ClientKind::Nvim)
        .unwrap()
        .expect("the server");
    let id = c.act(open(r.path())).unwrap().unwrap();
    c.act(subscribe(&id)).unwrap();
    let unit = |c: &Blocking, file: &str| {
        let units = &c.state().review.as_ref().unwrap().units;
        units.iter().find(|u| u.file == Path::new(file)).cloned()
    };
    let pay = unit(&c, "pay.py").unwrap().id;
    let propose = |unit: &str| Action::Propose {
        item: id.clone(),
        unit: unit.into(),
    };

    // Nothing says what to fix on the unit yet.
    let err = c.act(propose(&pay)).unwrap_err();
    assert_eq!(
        err.to_string(),
        "nothing to fix yet: there's no note, finding or advice"
    );
    c.act(note(&id, &pay, "the tax and the fee are too low"))
        .unwrap();
    c.act(propose(&pay)).unwrap();
    let asked = std::fs::read_to_string(&prompt).unwrap();
    assert!(asked.contains("the tax and the fee are too low"), "{asked}");
    let proposal = unit(&c, "pay.py").unwrap().proposal.expect("the proposal");
    assert_eq!(proposal.summary, "Tax at four times, and a fee of two.");
    let states = |c: &Blocking| -> Vec<HunkState> {
        let p = unit(c, "pay.py").unwrap().proposal.expect("the proposal");
        p.hunks.iter().map(|h| h.state).collect()
    };
    assert_eq!(states(&c), [HunkState::Proposed, HunkState::Proposed]);
    // In file order: the fee's hunk first.
    let files: Vec<&Path> = proposal.hunks.iter().map(|h| h.file.as_path()).collect();
    assert_eq!(files, [Path::new("fee.py"), Path::new("tax.py")]);
    let err = c.act(propose("no::unit")).unwrap_err();
    assert_eq!(err.to_string(), "no unit no::unit");

    // The fee changed since: its hunk no longer fits. Nothing is
    // written, and the hunk still waits.
    r.write("fee.py", "def fee(amount):\n    return 10\n");
    let apply = |hunks: &[usize]| Action::Apply {
        item: id.clone(),
        unit: pay.clone(),
        hunks: hunks.to_vec(),
    };
    let err = c.act(apply(&[])).unwrap_err();
    assert_eq!(
        err.to_string(),
        "not put in: fee.py changed since the change was proposed"
    );
    assert_eq!(
        r.file("tax.py"),
        "def tax(amount):\n    return amount * 3\n"
    );
    assert_eq!(r.file("fee.py"), "def fee(amount):\n    return 10\n");
    assert_eq!(states(&c), [HunkState::Proposed, HunkState::Proposed]);
    let err = c.act(apply(&[7])).unwrap_err();
    assert_eq!(err.to_string(), "not put in: there is no proposed hunk 8");

    // The hunk that fits goes into the file, the change is read again
    // (the tax unit is new code, the fee is part of the change now), and
    // the proposal says which hunk is in.
    let was = unit(&c, "tax.py").unwrap();
    c.act(apply(&[1])).unwrap();
    assert_eq!(
        r.file("tax.py"),
        "def tax(amount):\n    return amount * 4\n"
    );
    assert_eq!(states(&c), [HunkState::Proposed, HunkState::Applied]);
    assert_eq!(unit(&c, "tax.py").unwrap().decision, Decision::Pending);
    assert_eq!(unit(&c, "tax.py").unwrap().id, was.id);
    assert!(unit(&c, "fee.py").is_some(), "read again");
    assert_eq!(c.state().items[0].counts.units, 3);
    let err = c.act(apply(&[1])).unwrap_err();
    assert_eq!(err.to_string(), "not put in: nothing left to apply");
    drop(c);
    assert!(kill_server(&home.endpoint()).unwrap());
}

// ---- A plain teer on the same change -------------------------------------------

#[tokio::test(flavor = "multi_thread")]
async fn a_plain_teer_and_the_server_do_not_overwrite_each_others_review() {
    let home = Home::new();
    let server = home.start(BUILD).await;
    let mut c = Client::connect(&home.endpoint(), ClientKind::Lsp)
        .await
        .unwrap();
    let r = repo();
    let id = c.act(open(r.path())).await.unwrap().unwrap();
    c.act(subscribe(&id)).await.unwrap();
    let (pay, tax) = (unit_of(&c, "pay.py").id, unit_of(&c, "tax.py").id);
    c.act(flag(&id, &pay)).await.unwrap();

    // A plain `teer` that runs alone (`TEER_NO_SERVER`) opens the same
    // change: it reads what the server saved.
    let mut theirs = server.handle.read(&id, |r| r.clone()).await.unwrap();
    theirs = store::load(
        &theirs.repo_root,
        None,
        &theirs.base,
        &theirs.head,
        &theirs.head_commit,
    )
    .expect("the review the server saved");
    let flagged = theirs.unit(&pay).unwrap().decision;
    assert_eq!(flagged, teer::review::model::Decision::Investigate);

    // It accepts a unit, writes a note, saves and closes.
    theirs.unit_mut(&tax).unwrap().decision = teer::review::model::Decision::Accepted;
    theirs.unit_mut(&pay).unwrap().dive.note = "from the terminal".into();
    store::save(&theirs).unwrap();
    // An event meanwhile builds the review from what that teer saved.
    c.emit(Event::UserOpened { cwd: r.path() }).await.unwrap();
    assert_eq!(unit_of(&c, "tax.py").decision, Decision::Accepted);

    // The server's next change is made to what the terminal left.
    c.act(note(&id, &tax, "from the editor")).await.unwrap();
    assert_eq!(unit_of(&c, "tax.py").decision, Decision::Accepted);
    assert_eq!(unit_of(&c, "tax.py").note.unwrap().text, "from the editor");
    assert_eq!(unit_of(&c, "pay.py").decision, Decision::Flagged);
    assert_eq!(
        unit_of(&c, "pay.py").note.unwrap().text,
        "from the terminal"
    );
    let it = item(&c, &id);
    assert_eq!((it.counts.accepted, it.counts.flagged), (1, 1));

    // A save with no event: the next read shows it.
    let mut theirs = server.handle.read(&id, |r| r.clone()).await.unwrap();
    theirs.unit_mut(&pay).unwrap().decision = teer::review::model::Decision::Accepted;
    store::save(&theirs).unwrap();
    let now = server.handle.review(&id).await.unwrap();
    let pay_now = now.units.iter().find(|u| u.id == pay).unwrap();
    assert_eq!(pay_now.decision, Decision::Accepted);
    until(&mut c, |m| {
        matches!(m, Message::Update { update: Update::Review { review } }
            if review.units.iter().all(|u| u.decision == Decision::Accepted))
    })
    .await;
    assert_eq!(item(&c, &id).counts.accepted, 2);
    server.handle.shutdown();
    server.wait().await;
}

// ---- Opens beside each other -----------------------------------------------------

#[tokio::test(flavor = "multi_thread")]
async fn opens_of_different_changes_run_beside_each_other_and_one_change_is_one_item() {
    let home = Home::new();
    let server = home.start(BUILD).await;
    let handle = &server.handle;
    let repos: Vec<_> = (0..4).map(|_| repo()).collect();
    let mut opens = tokio::task::JoinSet::new();
    for r in &repos {
        // Each change twice at the same time: an open and an event.
        let (h, dir) = (handle.clone(), r.path());
        opens.spawn(async move { h.apply(open(dir)).await });
        let (h, dir) = (handle.clone(), r.path());
        opens.spawn(async move { h.emit(stopped(&dir)).await });
    }
    let mut ids = Vec::new();
    while let Some(done) = opens.join_next().await {
        ids.push(done.unwrap().unwrap().expect("an item"));
    }
    ids.sort();
    ids.dedup();
    assert_eq!(ids.len(), 4, "one item per change");
    let items = handle.items();
    assert_eq!(items.len(), 4);
    assert!(
        items
            .iter()
            .all(|i| i.counts.units == 2 && i.agent.is_some())
    );

    // A decision made while the change is read again stays.
    let id = ids[0].clone();
    let dir = items.iter().find(|i| i.id == id).unwrap().repo.clone();
    let unit = handle.review(&id).await.unwrap().units[0].id.clone();
    let reread = {
        let (h, dir) = (handle.clone(), dir.clone());
        tokio::spawn(async move { h.apply(open(dir)).await })
    };
    handle.apply(flag(&id, &unit)).await.unwrap();
    reread.await.unwrap().unwrap();
    let review = handle.review(&id).await.unwrap();
    let u = review.units.iter().find(|u| u.id == unit).unwrap();
    assert_eq!(u.decision, Decision::Flagged);
    server.handle.shutdown();
    server.wait().await;
}

// ---- Close, an editor's address, a repository's config ---------------------------

#[tokio::test(flavor = "multi_thread")]
async fn close_takes_the_item_out_and_its_saved_review_stays() {
    let home = Home::new();
    let server = home.start(BUILD).await;
    let mut c = Client::connect(&home.endpoint(), ClientKind::Cli)
        .await
        .unwrap();
    let r = repo();
    let id = c.act(open(r.path())).await.unwrap().unwrap();
    c.act(subscribe(&id)).await.unwrap();
    let pay = unit_of(&c, "pay.py").id;
    c.act(flag(&id, &pay)).await.unwrap();
    c.act(note(&id, &pay, "keep")).await.unwrap();

    c.act(Action::Close { item: id.clone() }).await.unwrap();
    assert!(c.state().items.is_empty() && c.state().review.is_none());
    let err = c.act(Action::Close { item: id.clone() }).await.unwrap_err();
    assert_eq!(err.to_string(), format!("no item {id}"));
    let err = c.act(flag(&id, &pay)).await.unwrap_err();
    assert_eq!(err.to_string(), format!("no item {id}"));

    // Opened again, the same change is the same item with what was decided.
    assert_eq!(c.act(open(r.path())).await.unwrap().unwrap(), id);
    c.act(subscribe(&id)).await.unwrap();
    let u = unit_of(&c, "pay.py");
    assert_eq!(u.decision, Decision::Flagged);
    assert_eq!(u.note.unwrap().text, "keep");
    server.handle.shutdown();
    server.wait().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_editor_registers_its_address_for_the_item_it_has_open() {
    let home = Home::new();
    let server = home.start(BUILD).await;
    let ep = home.endpoint();
    let mut nvim = Client::connect(&ep, ClientKind::Nvim).await.unwrap();
    let mut tui = Client::connect(&ep, ClientKind::Tui).await.unwrap();
    let r = repo();
    let id = nvim.act(open(r.path())).await.unwrap().unwrap();
    assert_eq!(item(&nvim, &id).editor, None);
    let editor = |address: Option<&str>| Action::Editor {
        item: id.clone(),
        address: address.map(String::from),
    };
    nvim.act(editor(Some("/tmp/nvim.1/0"))).await.unwrap();
    assert_eq!(item(&nvim, &id).editor.as_deref(), Some("/tmp/nvim.1/0"));
    let has = |want: Option<&'static str>| {
        move |m: &Message| {
            matches!(m, Message::Update { update: Update::Item { item } }
                if item.editor.as_deref() == want)
        }
    };
    until(&mut tui, has(Some("/tmp/nvim.1/0"))).await;
    assert_eq!(item(&tui, &id).editor.as_deref(), Some("/tmp/nvim.1/0"));

    // The one that said so last is the one named; each takes its own back.
    tui.act(editor(Some("/tmp/nvim.2/0"))).await.unwrap();
    assert_eq!(item(&tui, &id).editor.as_deref(), Some("/tmp/nvim.2/0"));
    tui.act(editor(None)).await.unwrap();
    assert_eq!(item(&tui, &id).editor.as_deref(), Some("/tmp/nvim.1/0"));
    let err = nvim
        .act(Action::Editor {
            item: "none".into(),
            address: Some("/tmp/x".into()),
        })
        .await
        .unwrap_err();
    assert_eq!(err.to_string(), "no item none");
    // Not over a connection: there is no editor to name.
    let err = server.handle.apply(editor(Some("/tmp/x"))).await;
    assert_eq!(
        err.unwrap_err().to_string(),
        "an editor registers over its own connection"
    );

    // It is not saved with the inbox, and it goes with the connection.
    let saved = std::fs::read_to_string(home.paths().inbox()).unwrap();
    assert!(!saved.contains("nvim.1"), "{saved}");
    drop(nvim);
    until(&mut tui, has(None)).await;
    assert_eq!(item(&tui, &id).editor, None);
    server.handle.shutdown();
    server.wait().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_repository_has_its_own_table_in_the_users_config() {
    let home = Home::new();
    let server = home.start(BUILD).await;
    let (shop, other) = (repo(), repo());
    let id = server.handle.apply(open(shop.path())).await.unwrap();
    let id = id.unwrap();
    let plain = server.handle.apply(open(other.path())).await.unwrap();
    let plain = plain.unwrap();
    assert_eq!(
        server.handle.config_for(&id).auto_loop.auto,
        LoopAuto::Critical,
        "no config file is named"
    );
    let path = home.dir.path().join("config.toml");
    let table = format!(
        "[loop]\nmax_rounds = 5\n\n[repo.\"{}\".loop]\nauto = \"off\"\n",
        shop.path().display()
    );
    std::fs::write(&path, table).unwrap();
    server.handle.set_config_file(path);
    let config = server.handle.config_for(&id);
    assert_eq!(config.auto_loop.auto, LoopAuto::Off);
    assert_eq!(config.auto_loop.max_rounds, 5);
    // A repository without a table has the config the server started with.
    let config = server.handle.config_for(&plain);
    assert_eq!(config.auto_loop.auto, LoopAuto::Critical);
    assert_eq!(config.auto_loop.max_rounds, 2);
    server.handle.shutdown();
    server.wait().await;
}

// ---- The command line ------------------------------------------------------------

#[test]
fn the_server_prints_its_socket_and_ls_says_how_an_item_stands() {
    let home = Home::new();
    isolate_env();
    let about: serde_json::Value =
        serde_json::from_str(&home.teer(&["server", "--print-socket", "--json"])).unwrap();
    assert_eq!(
        about,
        json!({
            "socket": home.paths().socket(),
            "build": BUILD,
            "protocol": teer::proto::PROTOCOL_VERSION,
        })
    );
    let socket = home.teer(&["server", "--print-socket"]);
    assert_eq!(socket, format!("{}\n", home.paths().socket().display()));
    assert!(home.server_pid().is_none(), "it starts nothing");
    assert!(!home.paths().dir.exists());

    let r = repo();
    let mut c = Blocking::connect(&home.endpoint(), ClientKind::Cli).unwrap();
    let id = c.emit(stopped(&r.path())).unwrap().unwrap();
    let name = r.path().file_name().unwrap().to_string_lossy().into_owned();
    let head = format!("agent work        {name}  your changes  ");
    let waits = |i: &Item| {
        let c = &i.counts;
        let words: Vec<String> = [(c.close, "close"), (c.look, "look"), (c.routine, "routine")]
            .iter()
            .filter(|(n, _)| *n > 0)
            .map(|(n, w)| format!("{n} {w}"))
            .collect();
        words.join(" · ")
    };
    let it = c.state().items[0].clone();
    assert_eq!(
        home.teer(&["ls"]),
        format!("yours   {head}{} · levels only\n", waits(&it))
    );

    // Flagged and sent: their turn, and the row counts the round.
    c.act(subscribe(&id)).unwrap();
    let units: Vec<String> = c
        .state()
        .review
        .as_ref()
        .unwrap()
        .units
        .iter()
        .map(|u| u.id.clone())
        .collect();
    c.act(flag(&id, &units[0])).unwrap();
    c.act(send(&id)).unwrap();
    let it = c.state().items[0].clone();
    assert_eq!(
        home.teer(&["ls"]),
        format!(
            "theirs  {head}{} · levels only · fixed by the agent: 1\n",
            waits(&it)
        )
    );
    let items: Vec<Item> = serde_json::from_str(&home.teer(&["ls", "--json"])).unwrap();
    assert_eq!(
        items,
        std::slice::from_ref(&it),
        "the JSON is the whole item"
    );
    assert!(it.sent.unwrap().starts_with("not sent ("));
    assert_eq!(home.teer(&["status"]), "", "nothing waits for the user");
    drop(c);
    assert!(kill_server(&home.endpoint()).unwrap());
}

/// What a client reads off the wire is what the Rust client keeps.
#[test]
fn an_open_target_reads_as_the_contract_shows_it() {
    let open: Action = serde_json::from_value(json!({
        "name": "open",
        "target": {"kind": "pr", "url": "https://github.com/o/r/pull/7"},
    }))
    .unwrap();
    let target = Target::Pr {
        url: "https://github.com/o/r/pull/7".into(),
        repo: None,
    };
    assert_eq!(open, Action::Open { target });
}

// ---- A change while the review is built again ------------------------------------

#[tokio::test(flavor = "multi_thread")]
async fn a_change_made_while_the_review_is_built_again_is_not_lost() {
    let home = Home::new();
    let server = home.start(BUILD).await;
    let handle = server.handle.clone();
    let pr = GithubPr::new(&[("shop.py", SHOP)], &[("shop.py", SHOP_PR)]);
    let clone = pr.repo.path();
    let id = handle.emit(requested(&pr.url(), Some(&clone))).await;
    let id = id.unwrap().unwrap();
    let units = handle.review(&id).await.unwrap().units;
    let (first, second) = (units[0].id.clone(), units[1].id.clone());

    // From now on a fetch from the remote takes more than a second.
    let slow = home.dir.path().join("slow-upload-pack");
    crate::common::sandbox::script(&slow, "sleep 1.2\nexec git-upload-pack \"$@\"");
    pr.repo
        .git(&["config", "remote.origin.uploadpack", slow.to_str().unwrap()]);

    let begun = Instant::now();
    let again = {
        let (h, event) = (handle.clone(), requested(&pr.url(), None));
        tokio::spawn(async move { h.emit(event).await })
    };
    // The build has the review it began with by now, and is not done.
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert!(!again.is_finished(), "the build is slow");
    handle.apply(flag(&id, &first)).await.unwrap();
    handle
        .apply(note(&id, &second, "written during the build"))
        .await
        .unwrap();
    // What the model part of prepare answers comes through `change`.
    let described = second.clone();
    let prepared = handle.change(&id, move |r| {
        let u = r.unit_mut(&described).expect("the unit");
        u.summary = Some("Triples the tax.".into());
        u.prep = teer::review::model::Prep::Ready;
    });
    prepared.await.unwrap();
    assert!(!again.is_finished(), "the changes came during the build");
    assert_eq!(again.await.unwrap().unwrap().unwrap(), id);
    assert!(begun.elapsed() > Duration::from_secs(1));

    let review = handle.review(&id).await.unwrap();
    let unit = |id: &str| review.units.iter().find(|u| u.id == id).unwrap();
    assert_eq!(unit(&first).decision, Decision::Flagged);
    let noted = unit(&second);
    assert_eq!(
        noted.note.as_ref().unwrap().text,
        "written during the build"
    );
    assert_eq!(noted.summary.as_deref(), Some("Triples the tax."));
    assert!(review.can_undo, "the undo history came along");
    let counts = handle.item(&id).unwrap().counts;
    assert_eq!((counts.flagged, counts.described), (1, 1));
    server.handle.shutdown();
    server.wait().await;
}

// ---- The agent is done; a client stops following ---------------------------------

#[tokio::test(flavor = "multi_thread")]
async fn an_agent_gives_the_turn_back_with_what_it_did_and_a_closed_review_is_told() {
    let home = Home::new();
    let server = home.start(BUILD).await;
    let mut c = Client::connect(&home.endpoint(), ClientKind::Mcp)
        .await
        .unwrap();
    let r = repo();
    let id = c.emit(stopped(&r.path())).await.unwrap().unwrap();
    let mut changes = server.handle.subscribe();
    c.act(subscribe(&id)).await.unwrap();
    let pay = unit_of(&c, "pay.py").id;
    c.act(flag(&id, &pay)).await.unwrap();
    c.act(send(&id)).await.unwrap();
    assert_eq!(item(&c, &id).turn, Turn::Theirs);

    // The agent fixed it and says so: the change is read again, the
    // round ends, and the turn is the user's.
    r.write("pay.py", "def pay(amount):\n    return amount + 0\n");
    let done = |item: &str, summary: Option<&str>| Action::RequestReview {
        item: item.into(),
        summary: summary.map(String::from),
    };
    let back = c.act(done(&id, Some("pay returns the amount once")));
    assert_eq!(back.await.unwrap().unwrap(), id);
    let it = item(&c, &id);
    assert_eq!((it.kind, it.turn), (ItemKind::FixReturned, Turn::Yours));
    assert_eq!(it.summary.as_deref(), Some("pay returns the amount once"));
    assert_eq!(unit_of(&c, "pay.py").fix, Some(Fix::Fixed));
    let err = c.act(done("none", None)).await.unwrap_err();
    assert_eq!(err.to_string(), "no item none");

    // The client follows nothing any more, then leaves: each is told once.
    use teer::server::Change;
    let closed = |changes: &mut tokio::sync::broadcast::Receiver<Change>| {
        let mut n = 0;
        while let Ok(change) = changes.try_recv() {
            n += usize::from(change == Change::Closed(id.clone()));
        }
        n
    };
    assert_eq!(closed(&mut changes), 0);
    c.act(Action::Subscribe { item: None }).await.unwrap();
    assert_eq!(closed(&mut changes), 1);
    c.act(subscribe(&id)).await.unwrap();
    drop(c);
    let begun = Instant::now();
    let mut told = 0;
    while told == 0 && begun.elapsed() < Duration::from_secs(5) {
        tokio::time::sleep(Duration::from_millis(10)).await;
        told = closed(&mut changes);
    }
    assert_eq!(told, 1, "leaving closes what it followed");
    assert_eq!(server.handle.paths(), &home.paths());
    server.handle.shutdown();
    server.wait().await;
}

// ---- What an editor needs of a review ---------------------------------------------

#[tokio::test(flavor = "multi_thread")]
async fn a_review_has_a_revision_its_units_their_changed_lines_and_an_editor_marks_hunks_applied() {
    let home = Home::new();
    let server = home.start(BUILD).await;
    let mut c = Client::connect(&home.endpoint(), ClientKind::Lsp)
        .await
        .unwrap();
    let r = repo();
    r.write(
        "pay.py",
        "def pay(amount):\n    fee = 1\n    return amount * 2\n\n\ndef new(amount):\n    return 0\n",
    );
    let id = c.act(open(r.path())).await.unwrap().unwrap();
    let mut changes = server.handle.subscribe();
    c.act(subscribe(&id)).await.unwrap();

    // The lines the change touched, on the new side: not the unit's first.
    let lines = |c: &Client, symbol: &str| -> Vec<(u32, u32)> {
        let units = &review(c).units;
        let u = units.iter().find(|u| u.symbol == symbol).unwrap();
        u.changed.iter().map(|l| (l.start, l.end)).collect()
    };
    assert_eq!(lines(&c, "pay"), [(2, 3)]);
    assert_eq!(lines(&c, "new"), [(6, 7)]);
    assert_eq!(lines(&c, "tax"), [(2, 2)]);

    // Each change of the review has a higher revision; so has a new build.
    let first = review(&c).revision;
    assert!(first > 0);
    let pay = review(&c).units.iter().find(|u| u.symbol == "pay").unwrap();
    let pay = pay.id.clone();
    c.act(flag(&id, &pay)).await.unwrap();
    let second = review(&c).revision;
    assert!(second > first, "{second} > {first}");
    c.emit(Event::UserOpened { cwd: r.path() }).await.unwrap();
    assert!(review(&c).revision > second);

    // A client that follows the item and subscribes again opened nothing.
    use teer::server::Change;
    let opened = |changes: &mut tokio::sync::broadcast::Receiver<Change>| {
        let mut n = 0;
        while let Ok(change) = changes.try_recv() {
            n += usize::from(change == Change::Opened(id.clone()));
        }
        n
    };
    assert_eq!(opened(&mut changes), 1);
    c.act(subscribe(&id)).await.unwrap();
    c.act(subscribe(&id)).await.unwrap();
    assert!(c.state().review.is_some());
    assert_eq!(opened(&mut changes), 0);

    // The editor put a proposed hunk into the file itself: `applied`
    // marks it and reads the change again, and writes nothing.
    let proposal: teer::fix::Proposal = serde_json::from_value(json!({
        "reason": {"for": "flagged"},
        "summary": "Tax at four times.",
        "hunks": [{
            "file": "tax.py", "lines": {"start": 2, "end": 2},
            "old": "    return amount * 3\n", "new": "    return amount * 4\n",
            "why": "Four times is the rate.", "state": "proposed", "parses": true,
        }],
    }))
    .unwrap();
    let keep = pay.clone();
    let kept = server.handle.change(&id, move |r| {
        use teer::review::model::{DiveKind, DiveResult};
        let result = DiveResult {
            text: proposal.summary.clone(),
            sources: Vec::new(),
            proposal: Some(proposal),
        };
        let unit = r.unit_mut(&keep).expect("the unit");
        unit.dive.results.insert(DiveKind::Fix, result);
    });
    kept.await.unwrap();
    let edited = "def tax(amount):\n    return amount * 4  # by the editor\n";
    r.write("tax.py", edited);
    let applied = |hunks: &[usize]| Action::Applied {
        item: id.clone(),
        unit: pay.clone(),
        hunks: hunks.to_vec(),
    };
    let err = c.act(applied(&[3])).await.unwrap_err();
    assert_eq!(err.to_string(), "not put in: there is no proposed hunk 4");
    c.act(applied(&[0])).await.unwrap();
    assert_eq!(r.file("tax.py"), edited, "the server wrote nothing");
    let unit = review(&c).units.iter().find(|u| u.id == pay).unwrap();
    let hunks = &unit.proposal.as_ref().expect("the proposal").hunks;
    assert_eq!(hunks[0].state, HunkState::Applied);
    let apply = Action::Apply {
        item: id.clone(),
        unit: pay.clone(),
        hunks: Vec::new(),
    };
    let err = c.act(apply).await.unwrap_err();
    assert_eq!(
        err.to_string(),
        "every proposed hunk is put in or suggested already"
    );
    server.handle.shutdown();
    server.wait().await;
}
