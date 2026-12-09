//! The teer server, its protocol and its clients: a client starts the
//! server and attaches, clients see each other's actions, an item is one
//! per change, the state survives a restart, and `teer ls` / `teer
//! status` / `teer kill-server` on the command line.
//!
//! Each test has a server directory of its own, and a server it started
//! as a process is killed when the test ends.

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use teer::client::{Blocking, Client, Endpoint, kill_server};
use teer::config::Config;
use teer::proto::{
    Action, BUILD, ClientKind, Decision, Event, Item, ItemKind, Message, Target, Turn, Update,
};
use teer::server::store::{Paths, process_alive, read_pid};
use teer::server::{Options, Running};

use crate::common::{FixtureRepo, isolate_env, teer_bin};

/// A server directory. Dropped, it kills the server process that still
/// runs there.
pub(crate) struct Home {
    pub(crate) dir: tempfile::TempDir,
}

impl Home {
    pub(crate) fn new() -> Home {
        isolate_env();
        Home {
            dir: tempfile::tempdir().unwrap(),
        }
    }

    pub(crate) fn paths(&self) -> Paths {
        Paths {
            dir: self.dir.path().join("data"),
        }
    }

    pub(crate) fn endpoint(&self) -> Endpoint {
        Endpoint {
            paths: self.paths(),
            program: teer_bin().to_path_buf(),
        }
    }

    /// A server in this process, of build `build`.
    pub(crate) async fn start(&self, build: &str) -> Running {
        let opts = Options {
            paths: self.paths(),
            config: Config::default(),
            build: build.to_string(),
            echo: false,
        };
        teer::server::start(opts).await.unwrap()
    }

    /// The pid of the server process that runs here.
    pub(crate) fn server_pid(&self) -> Option<u32> {
        read_pid(&self.paths().pid()).filter(|&pid| pid != std::process::id())
    }

    /// Run `teer` on this directory's server; its stdout.
    pub(crate) fn teer(&self, args: &[&str]) -> String {
        let out = Command::new(teer_bin())
            .args(args)
            .env("TEER_DATA_DIR", self.paths().dir)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "teer {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).unwrap()
    }
}

impl Drop for Home {
    fn drop(&mut self) {
        if let Some(pid) = self.server_pid() {
            let _ = Command::new("kill").args(["-9", &pid.to_string()]).status();
        }
    }
}

/// A repository on branch `feat` with two changed functions, not committed.
pub(crate) fn repo() -> FixtureRepo {
    let r = FixtureRepo::new();
    r.write("pay.py", "def pay(amount):\n    return amount\n")
        .write("tax.py", "def tax(amount):\n    return amount\n")
        .commit("init");
    r.git(&["checkout", "-q", "-b", "feat"]);
    r.write("pay.py", "def pay(amount):\n    return amount * 2\n")
        .write("tax.py", "def tax(amount):\n    return amount * 3\n");
    r
}

pub(crate) fn open(dir: PathBuf) -> Action {
    Action::Open {
        target: Target::Repo {
            path: dir,
            base: None,
        },
    }
}

pub(crate) fn stopped(dir: &Path) -> Event {
    Event::AgentStopped {
        agent: "claude".into(),
        cwd: dir.to_path_buf(),
        session_id: Some("s1".into()),
    }
}

pub(crate) fn subscribe(item: &str) -> Action {
    Action::Subscribe {
        item: Some(item.to_string()),
    }
}

/// Read `client`'s messages until one is `wanted`.
pub(crate) async fn until(client: &mut Client, wanted: impl Fn(&Message) -> bool) {
    let wait = std::time::Duration::from_secs(20);
    loop {
        let m = tokio::time::timeout(wait, client.recv()).await;
        if wanted(&m.expect("no message in time").unwrap()) {
            return;
        }
    }
}

#[test]
fn the_first_client_starts_the_server_and_gets_the_state() {
    let home = Home::new();
    let ep = home.endpoint();
    assert!(Blocking::attach(&ep, ClientKind::Cli).unwrap().is_none());
    let mut a = Blocking::connect(&ep, ClientKind::Cli).unwrap();
    assert_eq!(a.state().build, BUILD);
    assert!(a.state().items.is_empty());
    let pid = home.server_pid().expect("a server process");
    let mode = std::fs::metadata(ep.paths.socket()).unwrap().permissions();
    assert_eq!(mode.mode() & 0o777, 0o600);

    let r = repo();
    let id = a.emit(stopped(&r.path())).unwrap().expect("an item");
    assert_eq!(a.state().items.len(), 1);
    let item = &a.state().items[0];
    assert_eq!(
        (item.id.as_str(), item.kind),
        (id.as_str(), ItemKind::AgentWork)
    );
    assert_eq!(item.turn, Turn::Yours);
    assert_eq!(item.branch.as_deref(), Some("feat"));
    assert_eq!(item.counts.units, 2);
    assert_eq!(
        item.agent.as_ref().unwrap().session_id.as_deref(),
        Some("s1")
    );

    // A second client attaches to the same server and gets all of it.
    drop(a);
    let mut b = Blocking::connect(&ep, ClientKind::Nvim).unwrap();
    assert_eq!(home.server_pid(), Some(pid), "it stayed up with no client");
    assert_eq!(b.state().items.len(), 1);
    b.act(subscribe(&id)).unwrap();
    let review = b.state().review.as_ref().expect("the review");
    assert_eq!(review.root, r.path());
    let files: Vec<&Path> = review.units.iter().map(|u| u.file.as_path()).collect();
    assert!(files.contains(&Path::new("pay.py")) && files.contains(&Path::new("tax.py")));

    assert!(kill_server(&ep).unwrap());
    assert!(!process_alive(pid));
    assert!(!ep.paths.socket().exists() && !ep.paths.pid().exists());
    assert!(!kill_server(&ep).unwrap(), "none runs now");
}

#[tokio::test(flavor = "multi_thread")]
async fn an_action_of_one_client_reaches_the_other() {
    let home = Home::new();
    let server = home.start(BUILD).await;
    let ep = home.endpoint();
    let mut a = Client::connect(&ep, ClientKind::Tui).await.unwrap();
    let mut b = Client::connect(&ep, ClientKind::Lsp).await.unwrap();
    let r = repo();

    let id = a.act(open(r.path())).await.unwrap().unwrap();
    until(
        &mut b,
        |m| matches!(m, Message::Update { update: Update::Item { item } } if item.id == id),
    )
    .await;
    a.act(subscribe(&id)).await.unwrap();
    b.act(subscribe(&id)).await.unwrap();
    let units = &b.state().review.as_ref().unwrap().units;
    let (first, second) = (units[0].id.clone(), units[1].id.clone());
    assert!(units.iter().all(|u| u.decision == Decision::Pending));

    // Accept in one client: the unit changes in the other.
    let accept = Action::Accept {
        item: id.clone(),
        unit: first.clone(),
    };
    a.act(accept).await.unwrap();
    until(&mut b, |m| {
        matches!(
            m,
            Message::Update {
                update: Update::Review { .. }
            }
        )
    })
    .await;
    let unit = |c: &Client, unit: &str| {
        let review = c.state().review.as_ref().unwrap();
        review.units.iter().find(|u| u.id == unit).unwrap().clone()
    };
    assert_eq!(unit(&b, &first).decision, Decision::Accepted);
    assert_eq!(
        unit(&a, &first).decision,
        Decision::Accepted,
        "and in its own"
    );

    // Flag with a note, then undo the flag: the same history the screen has.
    let (item, u) = (id.clone(), second.clone());
    b.act(Action::Flag { item, unit: u }).await.unwrap();
    let note = Action::Note {
        item: id.clone(),
        unit: second.clone(),
        text: Some("why times three?".into()),
    };
    b.act(note).await.unwrap();
    assert_eq!(unit(&b, &second).decision, Decision::Flagged);
    assert_eq!(unit(&b, &second).note.unwrap().text, "why times three?");
    assert_eq!(b.state().items[0].counts.flagged, 1);
    b.act(Action::Undo { item: id.clone() }).await.unwrap();
    assert_eq!(unit(&b, &second).decision, Decision::Pending);

    // A useful mark on a finding or a unit there is not says so.
    let useful = |unit: &str| Action::Useful {
        item: id.clone(),
        unit: unit.into(),
        finding: 0,
        useful: Some(true),
    };
    let err = b.act(useful(&first)).await.unwrap_err();
    assert_eq!(err.to_string(), "the unit has no finding 0");
    let err = b.act(useful("no/such::unit")).await.unwrap_err();
    assert_eq!(err.to_string(), "no unit no/such::unit");
    // What is not there says so, and names the request.
    let err = b.act(Action::Send { item: id.clone() }).await.unwrap_err();
    assert_eq!(err.to_string(), "nothing is flagged");

    // Send what is flagged: their turn. Their work comes back: a fix
    // returned, the user's turn, one round, and the unit says how it stands.
    let (item, u) = (id.clone(), second.clone());
    b.act(Action::Flag { item, unit: u }).await.unwrap();
    b.act(Action::Send { item: id.clone() }).await.unwrap();
    assert_eq!(b.state().items[0].turn, Turn::Theirs);
    assert_eq!(unit(&b, &second).fix, Some(teer::proto::Fix::Sent));
    let turns = server.handle.subscribe();
    let fixed = unit(&b, &second).file;
    r.write(
        fixed.to_str().unwrap(),
        "def fixed(amount):\n    return 0\n",
    );
    assert_eq!(
        b.emit(stopped(&r.path())).await.unwrap().as_ref(),
        Some(&id)
    );
    let item = &b.state().items[0];
    assert_eq!((item.kind, item.turn), (ItemKind::FixReturned, Turn::Yours));
    assert_eq!(item.fix_rounds, 1);
    let mut turns = turns;
    let mut came = false;
    while let Ok(change) = turns.try_recv() {
        came |= change == teer::server::Change::Turn(id.clone());
    }
    assert!(came, "the turn came to the user");

    b.act(Action::Close { item: id.clone() }).await.unwrap();
    until(
        &mut a,
        |m| matches!(m, Message::Update { update: Update::Removed { item } } if *item == id),
    )
    .await;
    assert!(a.state().items.is_empty() && a.state().review.is_none());
    server.handle.shutdown();
    until(&mut a, |m| matches!(m, Message::Bye { .. })).await;
    server.wait().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_second_event_on_the_same_change_updates_its_item() {
    let home = Home::new();
    let server = home.start(BUILD).await;
    let mut c = Client::connect(&home.endpoint(), ClientKind::Cli)
        .await
        .unwrap();
    let r = repo();
    let first = c.emit(stopped(&r.path())).await.unwrap().unwrap();
    assert_eq!(c.state().items[0].counts.units, 2);
    r.write("fee.py", "def fee(amount):\n    return 1\n");
    let tree_quiet = Event::TreeQuiet { repo: r.path() };
    assert_eq!(c.emit(tree_quiet).await.unwrap().unwrap(), first);
    assert_eq!(c.state().items.len(), 1, "one item per change");
    assert_eq!(c.state().items[0].counts.units, 3);

    // Another branch of the repository is another item.
    r.git(&["checkout", "-q", "-b", "other"]);
    let second = c.emit(stopped(&r.path())).await.unwrap().unwrap();
    assert_ne!(first, second);
    assert_eq!(c.state().items.len(), 2);

    // A change that is gone takes its item along.
    r.git(&["checkout", "-q", "main", "--", "."]);
    r.remove("fee.py");
    r.git(&["checkout", "-q", "main"]);
    let user_opened = Event::UserOpened { cwd: r.path() };
    assert_eq!(c.emit(user_opened).await.unwrap(), None);
    let err = c.act(open(r.path())).await.unwrap_err();
    assert_eq!(err.to_string(), "there is nothing to review there");
    let err = c
        .act(open(home.dir.path().to_path_buf()))
        .await
        .unwrap_err();
    assert!(
        err.to_string().contains("not inside a git repository"),
        "{err}"
    );
    server.handle.shutdown();
    server.wait().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_state_survives_a_restart() {
    let home = Home::new();
    let ep = home.endpoint();
    let r = repo();
    let server = home.start(BUILD).await;
    let mut c = Client::connect(&ep, ClientKind::Cli).await.unwrap();
    let id = c.act(open(r.path())).await.unwrap().unwrap();
    c.act(subscribe(&id)).await.unwrap();
    let unit = c.state().review.as_ref().unwrap().units[0].id.clone();
    let (item, u) = (id.clone(), unit.clone());
    c.act(Action::Flag { item, unit: u }).await.unwrap();
    let note = Action::Note {
        item: id.clone(),
        unit: unit.clone(),
        text: Some("keep this".into()),
    };
    c.act(note).await.unwrap();
    c.act(Action::Shutdown).await.unwrap();
    until(&mut c, |m| matches!(m, Message::Bye { .. })).await;
    server.wait().await;
    assert!(!ep.paths.socket().exists() && !ep.paths.pid().exists());

    let server = home.start(BUILD).await;
    let mut c = Client::connect(&ep, ClientKind::Cli).await.unwrap();
    let items = &c.state().items;
    assert_eq!(items.len(), 1);
    assert_eq!(
        (items[0].id.as_str(), items[0].counts.flagged),
        (id.as_str(), 1)
    );
    c.act(subscribe(&id)).await.unwrap();
    let review = c.state().review.as_ref().unwrap();
    let u = review.units.iter().find(|u| u.id == unit).unwrap();
    assert_eq!(u.decision, Decision::Flagged);
    assert_eq!(u.note.as_ref().unwrap().text, "keep this");
    assert!(review.can_undo);
    server.handle.shutdown();
    server.wait().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_client_of_another_build_restarts_the_server() {
    let home = Home::new();
    let ep = home.endpoint();
    let r = repo();
    let old = home.start("0.0.1-old").await;
    let id = old.handle.apply(open(r.path())).await.unwrap().unwrap();

    // The client is of this build: the old server leaves, the client
    // starts its own, and the inbox is still there.
    let c = Client::connect(&ep, ClientKind::Cli).await.unwrap();
    old.wait().await;
    assert_eq!(c.state().build, BUILD);
    assert!(home.server_pid().is_some(), "a server process took over");
    let ids: Vec<&str> = c.state().items.iter().map(|i| i.id.as_str()).collect();
    assert_eq!(ids, [id.as_str()]);
    let log = std::fs::read_to_string(ep.paths.log()).unwrap();
    assert!(log.contains("it restarts"), "{log}");
}

#[test]
fn ls_and_status_print_the_inbox_and_kill_server_stops_it() {
    let home = Home::new();
    let r = repo();
    assert_eq!(home.teer(&["status"]), "", "nothing waits");
    assert!(home.server_pid().is_none(), "status starts no server");
    assert_eq!(home.teer(&["ls"]), "The inbox is empty.\n");
    let pid = home.server_pid().expect("ls started the server");

    let dir = r.path();
    home.teer(&[
        "notify",
        "--agent",
        "claude",
        "--cwd",
        dir.to_str().unwrap(),
    ]);
    // `teer notify` may leave before the server has read the change.
    let begun = std::time::Instant::now();
    let items = loop {
        let items: Vec<Item> = serde_json::from_str(&home.teer(&["ls", "--json"])).unwrap();
        if !items.is_empty() {
            break items;
        }
        assert!(
            begun.elapsed() < std::time::Duration::from_secs(20),
            "the change `teer notify` reported never came into the inbox"
        );
        std::thread::sleep(std::time::Duration::from_millis(30));
    };
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].agent.as_ref().unwrap().agent, "claude");
    let row = home.teer(&["ls"]);
    let name = dir.file_name().unwrap().to_str().unwrap();
    assert!(
        row.starts_with(&format!("yours   agent work        {name}  your changes  ")),
        "{row}"
    );
    let status = home.teer(&["status"]);
    let waits = items[0].counts.close;
    let want = if waits > 0 { "1 · 1 close\n" } else { "1\n" };
    assert_eq!(status, want);

    assert_eq!(home.teer(&["kill-server"]), "");
    assert!(!process_alive(pid) && home.server_pid().is_none());
    assert_eq!(
        home.teer(&["status"]),
        want,
        "read from what the server saved"
    );
    assert_eq!(home.teer(&["kill-server"]), "teer: no server runs\n");
}
