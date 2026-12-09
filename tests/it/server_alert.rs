//! The one notification when a turn comes to the user
//! (`teer::server::alert`): one per turn, none for a routine item, one
//! for all that come together, clean text, and none at all with
//! `TEER_NO_NOTIFY=1`.
//!
//! No test here reaches the desktop: the notifier is one that records,
//! or a stand-in program in a folder of the test.

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use teer::config::Config;
use teer::proto::{Action, BUILD, Counts, Event, Item, ItemKey, ItemKind, PrRef, Prepared, Turn};
use teer::server::alert::{self, NO_NOTIFY, Note, Notifier, System, Timing, Tool};
use teer::server::store::{Paths, read_pid};
use teer::server::{Options, Running, ServerHandle};

use crate::common::{FixtureRepo, isolate_env, teer_bin};

/// Runs before `main`: every server of this test binary, and every
/// server process a test starts, has `TEER_NO_NOTIFY=1`. Nothing else
/// reads the environment that early.
#[used]
#[cfg_attr(target_os = "macos", unsafe(link_section = "__DATA,__mod_init_func"))]
#[cfg_attr(not(target_os = "macos"), unsafe(link_section = ".init_array"))]
static MUTE: extern "C" fn() = {
    extern "C" fn mute() {
        // SAFETY: no other thread runs yet.
        unsafe { std::env::set_var("TEER_NO_NOTIFY", "1") }
    }
    mute
};

/// A notifier that records.
#[derive(Default)]
struct Fake(Mutex<Vec<Note>>);

impl Notifier for Fake {
    fn notify(&self, note: &Note) -> anyhow::Result<()> {
        self.0.lock().unwrap().push(note.clone());
        Ok(())
    }
}

impl Fake {
    fn notes(&self) -> Vec<Note> {
        self.0.lock().unwrap().clone()
    }

    /// Wait until `n` notes are there; all of them.
    async fn wait(&self, n: usize) -> Vec<Note> {
        for _ in 0..400 {
            if self.notes().len() >= n {
                return self.notes();
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        panic!("{n} notifications didn't come: {:?}", self.notes());
    }
}

/// The quiet window of most tests.
const QUIET: Duration = Duration::from_millis(400);

/// A window long enough to do several things in it, also on a busy machine.
const WIDE: Duration = Duration::from_secs(3);

/// A server in this process with a recording notifier on it.
struct Served {
    _dir: tempfile::TempDir,
    server: Running,
    quiet: Duration,
    fake: Arc<Fake>,
}

impl Served {
    /// With `quiet` as the window of its notifier.
    async fn start(quiet: Duration) -> Served {
        isolate_env();
        let dir = tempfile::tempdir().unwrap();
        let opts = Options {
            paths: Paths {
                dir: dir.path().join("data"),
            },
            config: Config::default(),
            build: BUILD.to_string(),
            echo: false,
        };
        let server = teer::server::start(opts).await.unwrap();
        let fake = Served::listen(&server.handle, quiet, Duration::from_secs(60));
        Served {
            _dir: dir,
            server,
            quiet,
            fake,
        }
    }

    /// One more recording notifier.
    fn listen(handle: &ServerHandle, quiet: Duration, repeat: Duration) -> Arc<Fake> {
        let fake = Arc::new(Fake::default());
        alert::watch(handle.clone(), fake.clone(), Timing { quiet, repeat });
        fake
    }

    /// Long enough for the window to close after the last turn, and for
    /// its notification to be shown.
    async fn settle(&self) {
        tokio::time::sleep(self.quiet + Duration::from_millis(1500)).await;
    }

    fn handle(&self) -> &ServerHandle {
        &self.server.handle
    }

    /// An agent stopped in `repo`; the item.
    async fn stopped(&self, repo: &FixtureRepo) -> Item {
        let event = Event::AgentStopped {
            agent: "claude".into(),
            cwd: repo.path(),
            session_id: None,
        };
        let id = self.handle().emit(event).await.unwrap().expect("an item");
        self.handle().item(&id).unwrap()
    }

    async fn stop(self) {
        self.server.handle.shutdown();
        self.server.wait().await;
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

fn name(repo: &FixtureRepo) -> String {
    let path = repo.path();
    path.file_name().unwrap().to_str().unwrap().to_string()
}

/// An item as the server would list it.
fn item(id: &str, kind: ItemKind, branch: &str, title: &str, counts: Counts) -> Item {
    Item {
        sent: None,
        auto_fix: None,
        editor: None,
        summary: None,
        description: None,
        id: id.into(),
        kind,
        key: ItemKey::Change {
            repo: "/work/shop".into(),
            worktree: "/work/shop".into(),
            branch: Some(branch.into()),
        },
        title: title.into(),
        repo: "/work/shop".into(),
        branch: Some(branch.into()),
        pr: None,
        turn: Turn::Yours,
        counts,
        prepared: Prepared::Levels,
        fix_rounds: 0,
        agent: None,
        problem: None,
        updated_at: chrono::Utc::now(),
    }
}

fn counts(close: u32, look: u32, routine: u32) -> Counts {
    Counts {
        units: close + look + routine,
        close,
        look,
        routine,
        ..Counts::default()
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_turn_makes_one_notification() {
    let s = Served::start(QUIET).await;
    let r = repo();
    let item = s.stopped(&r).await;
    assert_eq!((item.counts.close, item.counts.look), (0, 2), "{item:?}");

    let notes = s.fake.wait(1).await;
    assert_eq!(
        notes,
        [Note {
            subtitle: format!("{} · feat", name(&r)),
            text: "2 worth a look".into(),
        }]
    );
    // The agent stops again: the turn was the user's already.
    s.stopped(&r).await;
    s.settle().await;
    assert_eq!(s.fake.notes().len(), 1);
    s.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_item_with_routine_units_only_makes_none() {
    let s = Served::start(QUIET).await;
    let r = FixtureRepo::new();
    r.write("a.py", "def a():\n    return 1\n").commit("init");
    r.git(&["checkout", "-q", "-b", "feat"]);
    r.write("b.py", "def b():\n    return 2\n");
    let item = s.stopped(&r).await;
    let c = item.counts;
    assert!(c.routine > 0 && c.close + c.look == 0, "{c:?}");
    assert_eq!(item.turn, Turn::Yours);

    s.settle().await;
    assert_eq!(s.fake.notes(), []);
    s.stop().await;
}

#[test]
fn what_is_routine_or_accepted_is_not_worth_a_notification() {
    let work = |c| item("a", ItemKind::AgentWork, "feat", "your changes", c);
    assert!(alert::note_for(&[work(counts(0, 0, 3))]).is_none());
    // Two units that are accepted, none that waits.
    let accepted = Counts {
        units: 2,
        accepted: 2,
        ..Counts::default()
    };
    assert!(alert::note_for(&[work(accepted)]).is_none());
    let mut theirs = work(counts(1, 0, 0));
    theirs.turn = Turn::Theirs;
    assert!(alert::note_for(&[theirs]).is_none(), "not the user's turn");

    let (note, ids) = alert::note_for(&[work(counts(2, 5, 1))]).unwrap();
    assert_eq!(note.subtitle, "shop · feat");
    assert_eq!(note.text, "2 close look · 5 worth a look");
    assert_eq!(ids, ["a"]);
}

#[test]
fn the_text_says_what_kind_of_turn_came() {
    let mut fix = item("a", ItemKind::FixReturned, "feat", "t", counts(0, 0, 2));
    fix.fix_rounds = 1;
    let (note, _) = alert::note_for(&[fix]).unwrap();
    assert_eq!(note.text, "fixed by the agent: 1 · check the fix");

    // A pull request that has no review yet (no clone) still asks.
    let mut asked = item(
        "b",
        ItemKind::ReviewRequested,
        "x",
        "Add retries",
        Counts::default(),
    );
    asked.pr = Some(PrRef {
        url: "https://github.com/acme/shop/pull/7".into(),
        owner: "acme".into(),
        repo: "shop".into(),
        number: 7,
    });
    let (note, _) = alert::note_for(std::slice::from_ref(&asked)).unwrap();
    assert_eq!(note.subtitle, "acme/shop#7");
    assert_eq!(note.text, "review requested: Add retries");
    // With a review of routine units only, it does not.
    asked.counts = counts(0, 0, 4);
    assert!(alert::note_for(&[asked]).is_none());
}

#[tokio::test(flavor = "multi_thread")]
async fn items_that_come_together_make_one_summary() {
    let s = Served::start(WIDE).await;
    let repos = [repo(), repo(), repo()];
    for r in &repos {
        s.stopped(r).await;
    }
    let notes = s.fake.wait(1).await;
    assert_eq!(notes[0].text, "3 items wait for you");
    assert!(notes[0].subtitle.contains(" · feat"), "{:?}", notes[0]);
    s.settle().await;
    assert_eq!(s.fake.notes().len(), 1);
    s.stop().await;
}

#[test]
fn a_summary_counts_only_what_is_worth_it() {
    let items = [
        item("a", ItemKind::AgentWork, "one", "t", counts(1, 0, 0)),
        item("b", ItemKind::AgentWork, "two", "t", counts(0, 0, 9)),
        item("c", ItemKind::AgentWork, "three", "t", counts(0, 1, 0)),
    ];
    let (note, ids) = alert::note_for(&items).unwrap();
    assert_eq!(note.text, "2 items wait for you");
    assert_eq!(note.subtitle, "shop · one, shop · three");
    assert_eq!(ids, ["a", "c"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_turn_that_comes_back_soon_does_not_repeat() {
    let s = Served::start(QUIET).await;
    // A second notifier that forgets at once: it shows the turn did come.
    let each = Served::listen(s.handle(), QUIET, Duration::ZERO);
    let r = repo();
    let item = s.stopped(&r).await;
    s.fake.wait(1).await;
    each.wait(1).await;

    // Flag, send, and the agent stops: the turn is back, a fix returned.
    let review = s.handle().review(&item.id).await.unwrap();
    let flag = Action::Flag {
        item: item.id.clone(),
        unit: review.units[0].id.clone(),
    };
    s.handle().apply(flag).await.unwrap();
    let send = Action::Send {
        item: item.id.clone(),
    };
    s.handle().apply(send).await.unwrap();
    assert_eq!(s.handle().item(&item.id).unwrap().turn, Turn::Theirs);
    let back = s.stopped(&r).await;
    assert_eq!((back.kind, back.turn), (ItemKind::FixReturned, Turn::Yours));

    let notes = each.wait(2).await;
    assert_eq!(notes[1].text, "fixed by the agent: 1 · check the fix");
    s.settle().await;
    assert_eq!(s.fake.notes().len(), 1, "one per item in the repeat time");
    s.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_item_opened_or_sent_out_in_the_window_makes_none() {
    let s = Served::start(WIDE).await;
    let (opened, closed) = (repo(), repo());
    let a = s.stopped(&opened).await;
    let b = s.stopped(&closed).await;
    // A client opens the first review; the second leaves the inbox.
    let open = Action::Subscribe {
        item: Some(a.id.clone()),
    };
    s.handle().apply(open).await.unwrap();
    s.handle()
        .apply(Action::Close { item: b.id })
        .await
        .unwrap();
    s.settle().await;
    assert_eq!(s.fake.notes(), []);

    // The same when the turn went out again before the window closed.
    let r = repo();
    let c = s.stopped(&r).await;
    let review = s.handle().review(&c.id).await.unwrap();
    let flag = Action::Flag {
        item: c.id.clone(),
        unit: review.units[0].id.clone(),
    };
    // Not `subscribe`: the handle's `review` opens nothing.
    s.handle().apply(flag).await.unwrap();
    s.handle().apply(Action::Send { item: c.id }).await.unwrap();
    s.settle().await;
    assert_eq!(s.fake.notes(), []);
    s.stop().await;
}

/// A folder with a stand-in for this system's notification program: it
/// writes its arguments, each ended by a NUL, to `args` beside it.
fn stand_in() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let program = dir.path().join(Tool::here().program());
    let script = "#!/bin/sh\nfor a in \"$@\"; do printf '%s\\0' \"$a\"; done > \"$0.args\"\n";
    std::fs::write(&program, script).unwrap();
    std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
    dir
}

/// What the stand-in in `dir` was run with; `None` when it never ran.
fn args_of(dir: &Path) -> Option<Vec<String>> {
    let file = dir.join(format!("{}.args", Tool::here().program()));
    let text = std::fs::read_to_string(file).ok()?;
    Some(text.split_terminator('\0').map(str::to_string).collect())
}

#[test]
fn the_text_is_clean_and_reaches_the_program_as_plain_arguments() {
    let bin = stand_in();
    let marker = bin.path().join("marker");
    let branch = format!(
        "x\"; do shell script \"touch {m}\"; \"\\\n$(touch {m})`touch {m}`\u{1b}[31m",
        m = marker.display()
    );
    let title = format!("-e 'quit'\r\n\"{}\"\\", "long ".repeat(200));
    let mut asked = item(
        "a",
        ItemKind::ReviewRequested,
        &branch,
        &title,
        counts(1, 0, 0),
    );
    let (note, _) = alert::note_for(std::slice::from_ref(&asked)).unwrap();
    for text in [&note.subtitle, &note.text] {
        assert!(!text.chars().any(char::is_control), "{text:?}");
        assert!(text.chars().count() <= 120, "{text:?}");
    }
    assert!(note.subtitle.chars().count() <= 60);
    assert!(
        note.subtitle
            .starts_with("shop · x\"; do shell script \"touch "),
        "{note:?}"
    );
    assert!(
        note.text
            .starts_with("review requested: -e 'quit' \"long long ")
    );
    assert!(note.text.ends_with('…'), "a long title is cut: {note:?}");

    // The real notifier, with the stand-in as its program.
    let system = System::find_in(bin.path().as_os_str()).expect("the stand-in");
    assert_eq!(system.program, bin.path().join(Tool::here().program()));
    system.notify(&note).unwrap();
    let args = args_of(bin.path()).expect("it ran");
    let texts = &args[args.len() - 2..];
    match Tool::here() {
        Tool::Osascript => {
            assert_eq!(texts, [note.subtitle.clone(), note.text.clone()]);
            assert_eq!(args[args.len() - 3], "teer");
            // The script is the same whatever the text is.
            assert!(args[..args.len() - 3].iter().all(|a| !a.contains("shop")));
        }
        Tool::NotifySend => {
            assert_eq!(texts[0], format!("teer · {}", note.subtitle));
            assert_eq!(texts[1], note.text);
            assert_eq!(args[args.len() - 3], "--");
        }
    }
    assert!(!marker.exists(), "nothing in the text ran");

    // A text that starts like an option is still the text.
    asked.branch = None;
    asked.key = ItemKey::Change {
        repo: "/work/-e".into(),
        worktree: "/work/-e".into(),
        branch: None,
    };
    let (note, _) = alert::note_for(&[asked]).unwrap();
    assert_eq!(note.subtitle, "-e");
    system.notify(&note).unwrap();
    let args = args_of(bin.path()).unwrap();
    assert_eq!(args[args.len() - 2], "-e");
}

#[test]
fn without_a_notification_program_there_is_no_notifier() {
    let empty = tempfile::tempdir().unwrap();
    assert!(System::find_in(empty.path().as_os_str()).is_none());
    assert!(System::find_in(std::ffi::OsStr::new("")).is_none());
}

/// A server process of its own, started by `teer notify` with the
/// stand-in first on `PATH`. Dropped, the server is killed.
struct Process {
    dir: tempfile::TempDir,
    bin: tempfile::TempDir,
}

impl Process {
    fn new() -> Process {
        isolate_env();
        Process {
            dir: tempfile::tempdir().unwrap(),
            bin: stand_in(),
        }
    }

    fn data(&self) -> PathBuf {
        self.dir.path().join("data")
    }

    /// `teer notify` for `repo`; the server it starts gets `no_notify`.
    fn notify(&self, repo: &FixtureRepo, no_notify: Option<&str>) {
        let mut path = vec![self.bin.path().to_path_buf()];
        path.extend(std::env::split_paths(&std::env::var_os("PATH").unwrap()));
        let mut cmd = Command::new(teer_bin());
        cmd.args(["notify", "--agent", "claude", "--cwd"])
            .arg(repo.path())
            .env("TEER_DATA_DIR", self.data())
            .env("PATH", std::env::join_paths(path).unwrap());
        match no_notify {
            Some(v) => cmd.env(NO_NOTIFY, v),
            None => cmd.env_remove(NO_NOTIFY),
        };
        let out = cmd.output().unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        let paths = Paths { dir: self.data() };
        if let Some(pid) = read_pid(&paths.pid()) {
            let _ = Command::new("kill").args(["-9", &pid.to_string()]).status();
        }
    }
}

#[test]
fn no_notify_in_the_environment_turns_the_server_quiet() {
    // What the start of this file set, for each server a test starts.
    assert!(alert::muted(std::env::var_os(NO_NOTIFY).as_deref()));

    let (loud, quiet) = (Process::new(), Process::new());
    let (r1, r2) = (repo(), repo());
    quiet.notify(&r2, Some("1"));
    loud.notify(&r1, None);
    // The server's own window is 4 seconds.
    let begun = std::time::Instant::now();
    let args = loop {
        if let Some(args) = args_of(loud.bin.path()).filter(|a| !a.is_empty()) {
            break args;
        }
        assert!(begun.elapsed() < Duration::from_secs(30), "no notification");
        std::thread::sleep(Duration::from_millis(100));
    };
    assert_eq!(args.last().unwrap(), "2 worth a look");
    assert!(args.contains(&"teer".to_string()) || args.iter().any(|a| a.starts_with("teer · ")));
    // The quiet one had the same time, and more.
    std::thread::sleep(Duration::from_secs(1));
    assert_eq!(args_of(quiet.bin.path()), None);
    let log = std::fs::read_to_string(Paths { dir: loud.data() }.log()).unwrap();
    assert!(log.contains("notified: "), "{log}");
}

#[test]
fn the_status_line_counts_only_the_users_turn() {
    let work = |id: &str, c| item(id, ItemKind::AgentWork, "feat", "t", c);
    assert_eq!(alert::status_line(&[]), None);
    let mut theirs = work("a", counts(1, 0, 0));
    theirs.turn = Turn::Theirs;
    assert_eq!(alert::status_line(std::slice::from_ref(&theirs)), None);

    let mut items = vec![
        theirs,
        work("b", counts(0, 0, 2)),
        work("c", counts(0, 1, 0)),
    ];
    assert_eq!(alert::status_line(&items).as_deref(), Some("2"));
    items.push(work("d", counts(2, 0, 0)));
    assert_eq!(alert::status_line(&items).as_deref(), Some("3 · 1 close"));
    items.push(item("e", ItemKind::FixReturned, "x", "t", counts(0, 1, 0)));
    assert_eq!(
        alert::status_line(&items).as_deref(),
        Some("4 · 1 close · 1 fixed")
    );
    items.remove(3);
    assert_eq!(alert::status_line(&items).as_deref(), Some("3 · 1 fixed"));
}
