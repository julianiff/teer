//! The model part of prepare in the server (`server::prepare`): it runs
//! when the change is quiet or when a client opens the item, asks only
//! the units no answer is kept for, and keeps to its limits.
//!
//! Each test runs its own `teer server` process with a `PATH` that has
//! git and a stand-in `claude` only: a script that describes each unit
//! of the prompt and records what it was asked. No model is ever called.

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use teer::client::{Blocking, Client, Endpoint};
use teer::proto::{Action, ClientKind, Event, Item, Message, Prep, Prepared, ReviewState, Update};
use teer::server::store::Paths;

use crate::common::sandbox::{real_git, script};
use crate::common::{FixtureRepo, isolate_env, teer_bin};

/// `claude`: says yes to `--version`; else describes every unit of the
/// prompt on stdin with one statement on the unit's last new line.
/// `calls.log` gets one line per call (the unit ids), `inflight.log` how
/// many calls ran when each began; `delay` holds the seconds a call takes.
const CLAUDE: &str = r#"case "$1" in --version) exit 0;; esac
d=$(dirname "$0")
mkdir "$d/run.$$"
ls -d "$d"/run.* | wc -l >> "$d/inflight.log"
[ -f "$d/delay" ] && sleep "$(cat "$d/delay")"
awk -v out="$d/calls.log" '
/^### Unit / { id = substr($0, 10); next }
/^new lines: / && id != "" {
  split(substr($0, 12), r, "-")
  if (n++) units = units ","
  units = units "{\"id\":\"" id "\",\"summary\":\"Changes it.\",\"changes\":[{\"marker\":\"changed\",\"statement\":\"Does something new.\",\"risk\":\"low\",\"evidence\":[{\"side\":\"new\",\"line\":" r[2] "}]}],\"undo\":{\"expensive\":false,\"why\":\"\",\"evidence\":[]}}"
  ids = ids " " id
  id = ""
}
END { printf "{\"structured_output\":{\"units\":[%s]}}\n", units; print ids >> out }'
rmdir "$d/run.$$""#;

/// A server process in a directory of its own. Dropped, it is killed.
struct Home {
    root: tempfile::TempDir,
    server: Child,
}

impl Home {
    /// Start a server with `config` and the stand-in `claude`.
    fn start(config: &str) -> Home {
        Home::start_with(config, true)
    }

    fn start_with(config: &str, claude: bool) -> Home {
        isolate_env();
        let root = tempfile::tempdir().unwrap();
        let bin = root.path().join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::create_dir_all(root.path().join("home")).unwrap();
        std::os::unix::fs::symlink(real_git(), bin.join("git")).unwrap();
        if claude {
            script(&bin.join("claude"), CLAUDE);
        }
        std::fs::write(root.path().join("config.toml"), config).unwrap();
        let server = Command::new(teer_bin())
            .arg("server")
            .env("HOME", root.path().join("home"))
            .env("XDG_CONFIG_HOME", root.path().join("home/.config"))
            .env("PATH", format!("{}:/usr/bin:/bin", bin.display()))
            .env("TEER_CONFIG", root.path().join("config.toml"))
            .env("TEER_DATA_DIR", root.path().join("data"))
            .env("TEER_GH", root.path().join("no-gh"))
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let home = Home { root, server };
        let begun = Instant::now();
        while Blocking::attach(&home.endpoint(), ClientKind::Cli)
            .ok()
            .flatten()
            .is_none()
        {
            assert!(begun.elapsed() < Duration::from_secs(20), "no server");
            std::thread::sleep(Duration::from_millis(20));
        }
        home
    }

    fn endpoint(&self) -> Endpoint {
        Endpoint {
            paths: Paths {
                dir: self.root.path().join("data"),
            },
            program: teer_bin().to_path_buf(),
        }
    }

    /// A client of the server that runs here; it starts none.
    fn client(&self) -> Blocking {
        Blocking::attach(&self.endpoint(), ClientKind::Cli)
            .unwrap()
            .expect("the server runs")
    }

    fn bin(&self, name: &str) -> PathBuf {
        self.root.path().join("bin").join(name)
    }

    /// What each call to the model asked about: the unit ids, per call.
    fn calls(&self) -> Vec<String> {
        let log = std::fs::read_to_string(self.bin("calls.log")).unwrap_or_default();
        log.lines().map(|l| l.trim().to_string()).collect()
    }

    /// The most model calls that ran at one time.
    fn most_at_once(&self) -> usize {
        let log = std::fs::read_to_string(self.bin("inflight.log")).unwrap_or_default();
        (log.lines().map(|l| l.trim().parse().unwrap()))
            .max()
            .unwrap_or(0)
    }

    /// Each model call takes this long.
    fn delay(&self, seconds: &str) {
        std::fs::write(self.bin("delay"), seconds).unwrap();
    }

    fn log(&self) -> String {
        std::fs::read_to_string(self.root.path().join("data/server.log")).unwrap_or_default()
    }

    fn item(&self, id: &str) -> Item {
        let client = self.client();
        let item = client.state().items.iter().find(|i| i.id == id);
        item.expect("the item is in the inbox").clone()
    }

    /// Wait until item `id` is prepared as far as `wanted`.
    fn until(&self, id: &str, wanted: Prepared) {
        let begun = Instant::now();
        while self.item(id).prepared != wanted {
            assert!(
                begun.elapsed() < Duration::from_secs(30),
                "the item did not get to {wanted:?}: {}",
                self.log()
            );
            std::thread::sleep(Duration::from_millis(30));
        }
    }

    /// An agent stopped in `dir`; the item's id.
    fn stopped(&self, dir: &Path) -> String {
        let event = Event::AgentStopped {
            agent: "claude".into(),
            cwd: dir.to_path_buf(),
            session_id: Some("s1".into()),
        };
        self.client().emit(event).unwrap().expect("an item")
    }

    /// Open the item as a client does; its review then.
    fn open(&self, id: &str) -> ReviewState {
        let mut client = self.client();
        let follow = Action::Subscribe {
            item: Some(id.to_string()),
        };
        client.act(follow).unwrap();
        client.state().review.clone().expect("the review")
    }
}

impl Drop for Home {
    fn drop(&mut self) {
        let _ = self.server.kill();
        let _ = self.server.wait();
    }
}

/// `[prepare] when` and the quiet time, with Claude Code set up.
fn config(when: &str, quiet: f64, concurrency: usize) -> String {
    format!(
        "provider = \"claude\"\nconcurrency = {concurrency}\n[prepare]\nwhen = \"{when}\"\n[fix_loop]\nquiet_seconds = {quiet}\n"
    )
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

/// A function of 45 lines that ends with `last`: too long to share a
/// request with another unit.
fn long(name: &str, last: &str) -> String {
    let body: String = (0..43).map(|i| format!("    x{i} = {i}\n")).collect();
    format!("def {name}(amount):\n{body}    return {last}\n")
}

fn pause(seconds: f64) {
    std::thread::sleep(Duration::from_secs_f64(seconds));
}

#[test]
fn a_quiet_change_is_described_once() {
    let home = Home::start(&config("quiet", 0.3, 4));
    let repo = repo();
    let id = home.stopped(&repo.path());
    assert_eq!(home.item(&id).prepared, Prepared::Levels, "no model yet");
    home.until(&id, Prepared::Ready);

    // Both units are small: one request describes them.
    assert_eq!(home.calls(), ["pay.py::pay tax.py::tax"]);
    let review = home.open(&id);
    assert_eq!(review.units.len(), 2);
    for u in &review.units {
        assert_eq!(u.prep, Prep::Ready, "{}", u.id);
        assert_eq!(u.summary.as_deref(), Some("Changes it."));
        assert_eq!(u.findings.len(), 1, "{:?}", u.findings);
        assert!(u.findings[0].statement.contains("Does something new."));
        assert_eq!(u.findings[0].lines[0].line, 2);
    }
    // Opening it asks nothing more, and the log names the run.
    pause(0.5);
    assert_eq!(home.calls().len(), 1);
    assert_eq!(home.item(&id).prepared, Prepared::Ready);
    let log = home.log();
    assert!(
        log.contains(&format!(
            "prepare {id}: units asked 2, without an answer 0, kept by fingerprint 0"
        )),
        "{log}"
    );
}

#[test]
fn an_event_in_the_wait_begins_the_wait_again() {
    let home = Home::start(&config("quiet", 3.0, 4));
    let repo = repo();
    let id = home.stopped(&repo.path());
    let first = Instant::now();
    pause(1.5);
    repo.write("pay.py", "def pay(amount):\n    return amount * 4\n");
    home.stopped(&repo.path());
    // The first wait would be over now; the second is not.
    std::thread::sleep(Duration::from_secs_f64(3.75).saturating_sub(first.elapsed()));
    assert!(home.calls().is_empty(), "{:?}", home.calls());
    assert_eq!(home.item(&id).prepared, Prepared::Levels);
    home.until(&id, Prepared::Ready);
    assert_eq!(home.calls().len(), 1, "one run, for the code as it is");
}

#[test]
fn open_asks_nothing_until_a_client_opens_the_item() {
    let home = Home::start(&config("open", 0.2, 4));
    let repo = repo();
    let id = home.stopped(&repo.path());
    pause(1.2);
    assert!(home.calls().is_empty(), "{:?}", home.calls());
    assert_eq!(home.item(&id).prepared, Prepared::Levels);

    home.open(&id);
    home.until(&id, Prepared::Ready);
    assert_eq!(home.calls().len(), 1);
    let review = home.open(&id);
    assert!(review.units.iter().all(|u| u.prep == Prep::Ready));
}

#[test]
fn a_repository_has_its_own_prepare_setting() {
    // The config says "open"; one repository's table says "quiet".
    let (own, other) = (repo(), repo());
    let tables = format!(
        "{}\n[repo.\"{}\".prepare]\nwhen = \"quiet\"\n",
        config("open", 0.2, 4),
        own.path().display()
    );
    let home = Home::start(&tables);
    let waits = home.stopped(&other.path());
    let id = home.stopped(&own.path());
    home.until(&id, Prepared::Ready);
    pause(1.0);
    assert_eq!(home.calls().len(), 1, "{:?}", home.calls());
    assert_eq!(home.item(&waits).prepared, Prepared::Levels);

    // The other one is described when a client opens it, as the config says.
    home.open(&waits);
    home.until(&waits, Prepared::Ready);
    assert_eq!(home.calls().len(), 2);
}

#[test]
fn a_unit_with_the_same_code_is_not_asked_again() {
    let home = Home::start(&config("quiet", 0.3, 4));
    let repo = repo();
    let id = home.stopped(&repo.path());
    home.until(&id, Prepared::Ready);

    // The agent goes on and stops again: one unit has other code.
    repo.write("pay.py", "def pay(amount):\n    return amount * 5\n");
    home.stopped(&repo.path());
    assert_eq!(home.item(&id).prepared, Prepared::Levels);
    home.until(&id, Prepared::Ready);
    assert_eq!(home.calls(), ["pay.py::pay tax.py::tax", "pay.py::pay"]);
    let log = home.log();
    assert!(log.contains("units asked 1, without an answer 0, kept by fingerprint 1"));
    let review = home.open(&id);
    assert!(review.units.iter().all(|u| u.prep == Prep::Ready));

    // It stops once more and nothing changed: no model is asked.
    home.stopped(&repo.path());
    pause(1.2);
    assert_eq!(home.calls().len(), 2);
    assert_eq!(home.item(&id).prepared, Prepared::Ready);
}

#[test]
fn no_agent_set_up_asks_no_model() {
    // `claude` is on the PATH, but the config names no provider.
    let home = Home::start("[fix_loop]\nquiet_seconds = 0.2\n");
    let repo = repo();
    let id = home.stopped(&repo.path());
    home.open(&id);
    pause(1.2);
    assert!(home.calls().is_empty(), "{:?}", home.calls());
    assert_eq!(home.item(&id).prepared, Prepared::Levels);
    assert!(home.log().contains("prepare: no agent is set up"));
}

#[test]
fn an_agent_that_is_not_installed_leaves_the_item_at_its_levels() {
    let home = Home::start_with(&config("quiet", 0.2, 4), false);
    let repo = repo();
    let id = home.stopped(&repo.path());
    pause(1.2);
    assert_eq!(home.item(&id).prepared, Prepared::Levels);
    let log = home.log();
    assert!(log.contains(&format!("prepare {id}: not asked: Claude Code")));
}

#[test]
fn two_items_share_the_limit_of_model_calls() {
    let home = Home::start(&config("quiet", 0.3, 1));
    home.delay("0.6");
    let (a, b) = (repo(), repo());
    let first = home.stopped(&a.path());
    let second = home.stopped(&b.path());
    assert_ne!(first, second);
    home.until(&first, Prepared::Ready);
    home.until(&second, Prepared::Ready);
    assert_eq!(home.calls().len(), 2);
    assert_eq!(
        home.most_at_once(),
        1,
        "concurrency = 1 holds over all items"
    );
}

#[test]
fn a_run_for_code_that_changed_is_stopped() {
    let home = Home::start(&config("quiet", 0.3, 4));
    home.delay("2");
    let repo = repo();
    let id = home.stopped(&repo.path());
    home.until(&id, Prepared::Running);

    repo.write("pay.py", "def pay(amount):\n    return amount * 6\n");
    home.stopped(&repo.path());
    assert_eq!(home.item(&id).prepared, Prepared::Levels);
    home.until(&id, Prepared::Ready);
    // The first call was killed with its run, two seconds before it
    // would have answered: the second run asked both units.
    assert_eq!(home.calls(), ["pay.py::pay tax.py::tax"], "{}", home.log());
    let review = home.open(&id);
    assert!(review.units.iter().all(|u| u.prep == Prep::Ready));
}

#[test]
fn a_change_with_routine_units_only_waits_for_a_client() {
    let home = Home::start(&config("quiet", 0.2, 4));
    let r = FixtureRepo::new();
    r.write("pay.py", "def pay(amount):\n    return amount\n")
        .commit("init");
    r.git(&["checkout", "-q", "-b", "feat"]);
    // A new function nothing calls: routine.
    r.write("fee.py", "def fee(amount):\n    return amount\n");
    let id = home.stopped(&r.path());
    let counts = home.item(&id).counts;
    assert_eq!((counts.close, counts.look, counts.routine), (0, 0, 1));
    pause(1.2);
    assert!(home.calls().is_empty(), "{:?}", home.calls());
    assert_eq!(home.item(&id).prepared, Prepared::Levels);
    assert!(home.log().contains("not asked, routine units only (1)"));

    home.open(&id);
    home.until(&id, Prepared::Ready);
    assert_eq!(home.calls().len(), 1);
}

#[tokio::test]
async fn each_answer_reaches_the_client_as_it_comes() {
    let home = Home::start(&config("open", 0.2, 1));
    home.delay("0.4");
    let r = FixtureRepo::new();
    r.write("pay.py", &long("pay", "amount"))
        .write("tax.py", &long("tax", "amount"))
        .commit("init");
    r.git(&["checkout", "-q", "-b", "feat"]);
    r.write("pay.py", &long("pay", "amount * 2"))
        .write("tax.py", &long("tax", "amount * 3"));
    let id = home.stopped(&r.path());

    let mut client = Client::connect(&home.endpoint(), ClientKind::Tui)
        .await
        .unwrap();
    let follow = Action::Subscribe {
        item: Some(id.clone()),
    };
    client.act(follow).await.unwrap();
    // How many units were asked, and how many of those have their answer,
    // in each review the client got; and how far the item was.
    let mut steps: Vec<(usize, usize)> = Vec::new();
    let mut states = Vec::new();
    loop {
        let wait = Duration::from_secs(30);
        let m = tokio::time::timeout(wait, client.recv()).await;
        match m.expect("no message in time").unwrap() {
            Message::Update {
                update: Update::Review { review },
            } => {
                let count = |p: Prep| review.units.iter().filter(|u| u.prep == p).count();
                let step = (count(Prep::Pending), count(Prep::Ready));
                if steps.last() != Some(&step) {
                    steps.push(step);
                }
            }
            Message::Update {
                update: Update::Item { item },
            } => states.push(item.prepared),
            _ => {}
        }
        // An item update says what the item is when it is sent, so `ready`
        // may come before the last review.
        if states.last() == Some(&Prepared::Ready) && steps.last() == Some(&(0, 2)) {
            break;
        }
    }
    // Each unit is a request of its own, one at a time.
    assert_eq!(home.calls().len(), 2);
    // The review as it was before the first request may come first.
    if steps.first() == Some(&(0, 0)) {
        steps.remove(0);
    }
    assert_eq!(steps, [(2, 0), (1, 1), (0, 2)]);
}
