//! The terminal screen as a client of the teer server: what the reviewer
//! decides in the screen reaches every other client, what another client
//! decides shows in the screen at once, two screens on one change stay in
//! step, and a screen whose server goes away works on alone.
//!
//! Each test has a server of its own, in this process, in a directory of
//! its own; the screen runs as `tui::run` runs it (tests/it/common/run.rs).

use std::path::Path;
use std::time::Duration;

use teer::approve::Tools;
use teer::client::{Client, Endpoint};
use teer::config::Config;
use teer::proto::{Action, BUILD, ClientKind, Decision as Sent, Target, UnitState};
use teer::review::model::{Change, Decision, LineRef, Marker, Prep, Risk, Side};
use teer::review::{BuildOptions, build_review, store};
use teer::server::store::Paths;
use teer::server::{Options, Running};

use crate::common::run::Session;
use crate::common::{FixtureRepo, isolate_env, teer_bin};

const PAY: &str = "pay.py::pay";
const TAX: &str = "tax.py::tax";
const WAIT: Duration = Duration::from_secs(20);

/// A server directory, and the server that runs there in this process.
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

    async fn start(&self) -> Running {
        let opts = Options {
            paths: self.paths(),
            config: Config::default(),
            build: BUILD.to_string(),
            echo: false,
        };
        teer::server::start(opts).await.unwrap()
    }
}

impl Drop for Home {
    /// No server process stays behind, should a client have started one.
    fn drop(&mut self) {
        let pid = teer::server::store::read_pid(&self.paths().pid());
        if let Some(pid) = pid.filter(|&pid| pid != std::process::id()) {
            let _ = std::process::Command::new("kill")
                .args(["-9", &pid.to_string()])
                .status();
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

/// The screen on the change in `dir`, attached to the server at `ep`, once
/// it has the server's review.
async fn screen(dir: &Path, ep: Endpoint) -> Session {
    let review = build_review(dir, &BuildOptions::default()).unwrap();
    let mut s = Session::start(review, Config::default(), None, None, Tools::default());
    s.attach(ep);
    assert!(
        s.until(WAIT, has_review).await,
        "no review from the server: {}",
        s.status()
    );
    s
}

fn has_review(s: &Session) -> bool {
    s.app.link.as_ref().is_some_and(|l| l.server.is_some())
}

/// Another client on the change in `dir` (Neovim, say), following its
/// review; and the item's id.
async fn other(dir: &Path, ep: &Endpoint) -> (Client, String) {
    let mut client = Client::connect(ep, ClientKind::Nvim).await.unwrap();
    let open = Action::Open {
        target: Target::Repo {
            path: dir.to_path_buf(),
            base: None,
        },
    };
    let item = client.act(open).await.unwrap().unwrap();
    let follow = Action::Subscribe {
        item: Some(item.clone()),
    };
    client.act(follow).await.unwrap();
    (client, item)
}

fn unit<'a>(client: &'a Client, id: &str) -> &'a UnitState {
    let review = client.state().review.as_ref().expect("a review");
    review.units.iter().find(|u| u.id == id).expect("the unit")
}

/// Read what the server sends `client` until `done` holds.
async fn see(client: &mut Client, done: impl Fn(&Client) -> bool) {
    while !done(client) {
        let m = tokio::time::timeout(WAIT, client.recv()).await;
        m.expect("no message in time").unwrap();
    }
}

fn decision(s: &Session, id: &str) -> Decision {
    s.app.review.unit(id).unwrap().decision
}

/// The row of the queue that names `file`.
fn row(s: &Session, file: &str) -> String {
    let screen = s.render(120, 30);
    let row = screen.lines().find(|l| l.contains(file));
    row.unwrap_or_else(|| panic!("no row for {file}:\n{screen}"))
        .to_string()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_decision_made_in_the_screen_reaches_another_client() {
    let (home, r) = (Home::new(), repo());
    let server = home.start().await;
    let mut s = screen(&r.path(), home.endpoint()).await;
    let (mut nvim, _) = other(&r.path(), &home.endpoint()).await;

    s.go_to("pay");
    s.keys("a");
    assert_eq!(decision(&s, PAY), Decision::Accepted, "at once, here");
    see(&mut nvim, |c| unit(c, PAY).decision == Sent::Accepted).await;
    s.go_to("tax");
    s.keys("f");
    see(&mut nvim, |c| unit(c, TAX).decision == Sent::Flagged).await;
    // `f` again takes the flag back.
    s.go_to("tax");
    s.keys("f");
    see(&mut nvim, |c| unit(c, TAX).decision == Sent::Pending).await;

    // The server owns the review's file: it has the decision, and the
    // screen keeps only its own copy beside it.
    let review = &s.app.review;
    let saved = store::load(
        &review.repo_root,
        None,
        &review.base,
        &review.head,
        &review.head_commit,
    );
    let saved = saved.expect("the server saved the review");
    assert_eq!(saved.unit(PAY).unwrap().decision, Decision::Accepted);
    s.app.link.take().unwrap().close().await;
    server.handle.shutdown();
    server.wait().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_decision_of_another_client_changes_the_screen_and_the_cursor_stays() {
    let (home, r) = (Home::new(), repo());
    let server = home.start().await;
    let mut s = screen(&r.path(), home.endpoint()).await;
    let (mut nvim, item) = other(&r.path(), &home.endpoint()).await;

    s.go_to("pay");
    let at = s.selected();
    assert!(s.render(120, 30).contains("2 pending"));
    assert_eq!(s.counts(), (0, 0, 2));
    let accept = Action::Accept {
        item: item.clone(),
        unit: TAX.into(),
    };
    nvim.act(accept).await.unwrap();
    let seen = s.until(WAIT, |s| decision(s, TAX) == Decision::Accepted);
    assert!(seen.await, "{}", s.status());
    assert!(s.render(120, 30).contains("1 pending · 1 accepted"));
    assert_eq!(s.counts(), (1, 0, 1));
    assert_eq!(s.selected(), at);
    // The unit says so where its code is shown.
    s.go_to("tax");
    assert!(
        s.render(120, 30).contains("tax accepted"),
        "{}",
        s.render(120, 30)
    );

    // `u` here takes back the last step of the review, whoever made it.
    s.keys("u");
    see(&mut nvim, |c| unit(c, TAX).decision == Sent::Pending).await;
    assert_eq!(decision(&s, TAX), Decision::Pending);
    server.handle.shutdown();
    server.wait().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_note_a_flag_and_undo_go_both_ways() {
    let (home, r) = (Home::new(), repo());
    let server = home.start().await;
    let mut s = screen(&r.path(), home.endpoint()).await;
    let (mut nvim, item) = other(&r.path(), &home.endpoint()).await;

    // A note written here, and deleted here.
    s.go_to("pay");
    s.keys("iwhy twice?<cr>");
    assert_eq!(s.note("pay"), "why twice?");
    see(&mut nvim, |c| {
        unit(c, PAY)
            .note
            .as_ref()
            .is_some_and(|n| n.text == "why twice?")
    })
    .await;
    let delete = s.key(teer::keymap::Action::NoteDelete);
    s.keys(&format!("{delete}y"));
    see(&mut nvim, |c| unit(c, PAY).note.is_none()).await;

    // A note and a flag from the other client.
    let note = Action::Note {
        item: item.clone(),
        unit: TAX.into(),
        text: Some("rate is wrong".into()),
    };
    nvim.act(note).await.unwrap();
    let flag = Action::Flag {
        item: item.clone(),
        unit: TAX.into(),
    };
    nvim.act(flag).await.unwrap();
    let seen = s.until(WAIT, |s| {
        decision(s, TAX) == Decision::Investigate && s.note("tax") == "rate is wrong"
    });
    assert!(seen.await, "{}", s.status());
    assert!(
        row(&s, "tax.py").contains("flagged"),
        "{}",
        s.render(120, 30)
    );

    // Two units accepted here as one step: `u` takes both back, there too.
    s.keys("ggVGa");
    see(&mut nvim, |c| unit(c, PAY).decision == Sent::Accepted).await;
    assert_eq!(
        unit(&nvim, TAX).decision,
        Sent::Flagged,
        "not pending: kept"
    );
    s.keys("u");
    see(&mut nvim, |c| unit(c, PAY).decision == Sent::Pending).await;
    assert_eq!(decision(&s, PAY), Decision::Pending);

    // Undo from the other client shows here.
    nvim.act(Action::Undo { item }).await.unwrap();
    let seen = s.until(WAIT, |s| decision(s, TAX) == Decision::Pending);
    assert!(seen.await, "{}", s.status());
    server.handle.shutdown();
    server.wait().await;
}

/// What the server's agent would write about `pay`: one statement.
fn describe(review: &mut teer::review::model::Review) {
    let u = review.unit_mut(PAY).unwrap();
    u.prep = Prep::Ready;
    u.summary = Some("Doubles the amount.".into());
    u.changes = vec![Change {
        marker: Marker::Changed,
        statement: "Pays twice the amount.".into(),
        evidence: vec![LineRef {
            side: Side::New,
            line: 2,
        }],
        risk: Risk::High,
    }];
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_mark_on_a_finding_goes_both_ways_and_the_server_logs_it_once() {
    let (home, r) = (Home::new(), repo());
    let server = home.start().await;
    let mut s = screen(&r.path(), home.endpoint()).await;
    let (mut nvim, item) = other(&r.path(), &home.endpoint()).await;

    // The server describes the unit: the screen takes what it saved.
    server.handle.change(&item, describe).await.unwrap();
    let described = |s: &Session| s.app.review.unit(PAY).unwrap().prep == Prep::Ready;
    assert!(s.until(WAIT, described).await, "{}", s.status());
    let u = s.app.review.unit(PAY).unwrap();
    assert_eq!(u.summary.as_deref(), Some("Doubles the amount."));
    see(&mut nvim, |c| unit(c, PAY).findings.len() == 1).await;

    let mark = |s: &Session| {
        let found = teer::review::comments::comments(s.app.review.unit(PAY).unwrap());
        found[0].useful
    };
    s.go_to("pay");
    s.keys("1+");
    assert_eq!(mark(&s), Some(true), "at once, here");
    see(&mut nvim, |c| unit(c, PAY).findings[0].useful == Some(true)).await;
    // `u` takes the mark off, there too.
    s.keys("u");
    assert_eq!(mark(&s), None);
    see(&mut nvim, |c| unit(c, PAY).findings[0].useful.is_none()).await;

    // Marked by the other client: it shows here.
    let not_useful = Action::Useful {
        item,
        unit: PAY.into(),
        finding: 0,
        useful: Some(false),
    };
    nvim.act(not_useful).await.unwrap();
    assert!(s.until(WAIT, |s| mark(s) == Some(false)).await);

    // One line in the log for each mark: the server's, none of the screen's.
    let repo = r.path().display().to_string();
    let logged: Vec<Option<bool>> = teer::useful::read()
        .into_iter()
        .filter(|e| e.repo == repo)
        .map(|e| e.useful)
        .collect();
    assert_eq!(logged, [Some(true), None, Some(false)]);
    server.handle.shutdown();
    server.wait().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn two_screens_on_one_change_both_work_and_stay_in_step() {
    let (home, r) = (Home::new(), repo());
    let server = home.start().await;
    let mut one = screen(&r.path(), home.endpoint()).await;
    let mut two = screen(&r.path(), home.endpoint()).await;
    for s in [&one, &two] {
        assert!(!s.status().contains("open in"), "{}", s.status());
        assert!(s.app.link.is_some());
    }

    one.go_to("pay");
    one.keys("a");
    let seen = two.until(WAIT, |s| decision(s, PAY) == Decision::Accepted);
    assert!(seen.await, "{}", two.status());
    two.go_to("tax");
    two.keys("f");
    let seen = one.until(WAIT, |s| decision(s, TAX) == Decision::Investigate);
    assert!(seen.await, "{}", one.status());
    assert_eq!(one.counts(), two.counts());
    assert!(row(&one, "tax.py").contains("flagged"));
    assert!(
        two.render(120, 30)
            .contains("1 flagged: ␣M sends them · 1 accepted"),
        "{}",
        two.render(120, 30)
    );
    server.handle.shutdown();
    server.wait().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn without_its_server_the_screen_says_so_and_works_on_alone() {
    let (home, r) = (Home::new(), repo());
    let server = home.start().await;
    let mut s = screen(&r.path(), home.endpoint()).await;
    s.go_to("pay");
    s.keys("a");
    s.settle().await;

    server.handle.shutdown();
    server.wait().await;
    let alone = s.until(WAIT, |s| s.app.link.is_none());
    assert!(alone.await, "{}", s.status());
    assert!(
        s.status().starts_with("The teer server is not there"),
        "{}",
        s.status()
    );
    assert!(s.status().ends_with("The review goes on here, alone."));
    assert_eq!(
        decision(&s, PAY),
        Decision::Accepted,
        "what was decided stays"
    );

    // It decides and saves by itself now, and starts no server.
    s.go_to("tax");
    s.keys("f");
    let review = &s.app.review;
    let saved = store::load(
        &review.repo_root,
        None,
        &review.base,
        &review.head,
        &review.head_commit,
    );
    let saved = saved.expect("saved by the screen");
    assert_eq!(saved.unit(TAX).unwrap().decision, Decision::Investigate);
    assert_eq!(saved.unit(PAY).unwrap().decision, Decision::Accepted);
    s.keys("u");
    assert_eq!(decision(&s, TAX), Decision::Pending);
    assert!(!home.paths().socket().exists());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn with_no_server_to_reach_the_screen_starts_alone() {
    let (home, r) = (Home::new(), repo());
    // A program that is no teer: the server does not start.
    let ep = Endpoint {
        paths: home.paths(),
        program: "/nonexistent/teer".into(),
    };
    let review = build_review(&r.path(), &BuildOptions::default()).unwrap();
    let mut s = Session::start(review, Config::default(), None, None, Tools::default());
    s.attach(ep);
    // Decided before the screen knows: nothing is lost.
    s.go_to("pay");
    s.keys("a");
    assert!(s.until(WAIT, |s| s.app.link.is_none()).await);
    assert!(s.status().starts_with("The teer server is not there"));
    assert_eq!(decision(&s, PAY), Decision::Accepted);
    let review = &s.app.review;
    let saved = store::load(
        &review.repo_root,
        None,
        &review.base,
        &review.head,
        &review.head_commit,
    );
    let saved = saved.expect("saved by the screen");
    assert_eq!(saved.unit(PAY).unwrap().decision, Decision::Accepted);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn code_changed_under_another_client_reruns_the_screens_review() {
    let (home, r) = (Home::new(), repo());
    let server = home.start().await;
    let mut s = screen(&r.path(), home.endpoint()).await;
    let (mut nvim, _) = other(&r.path(), &home.endpoint()).await;

    // An agent adds a function and stops: the server reads the change.
    r.write(
        "pay.py",
        "def pay(amount):\n    return amount * 2\n\n\ndef refund(amount):\n    return -amount\n",
    );
    let stopped = teer::proto::Event::AgentStopped {
        agent: "claude".into(),
        cwd: r.path(),
        session_id: None,
    };
    nvim.emit(stopped).await.unwrap();
    let seen = s.until(WAIT, |s| s.app.review.unit("pay.py::refund").is_some());
    assert!(seen.await, "{}", s.status());
    assert_eq!(s.reruns(), 1);
    // In step now: nothing more re-runs.
    s.settle().await;
    assert_eq!(s.reruns(), 1);
    server.handle.shutdown();
    server.wait().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_proposed_change_at_the_server_shows_and_the_server_puts_it_in() {
    use teer::fix::{HunkState, Proposal, ProposedHunk, Reason};
    use teer::review::model::{DiveKind, DiveResult, Range};
    let (home, r) = (Home::new(), repo());
    let server = home.start().await;
    let mut s = screen(&r.path(), home.endpoint()).await;
    let (_nvim, item) = other(&r.path(), &home.endpoint()).await;

    // The server's agent proposed a change (as `propose` keeps one).
    let propose = |review: &mut teer::review::model::Review| {
        let proposal = Proposal {
            reason: Reason::Flagged,
            summary: "Rounds the amount.".into(),
            hunks: vec![ProposedHunk {
                file: "pay.py".into(),
                lines: Range::new(2, 2),
                old: "    return amount * 2".into(),
                new: "    return round(amount * 2)".into(),
                why: String::new(),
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
        let u = review.unit_mut(PAY).unwrap();
        u.dive.results.insert(DiveKind::Fix, result);
    };
    server.handle.change(&item, propose).await.unwrap();
    let open = |s: &Session| teer::session::fix::open_hunks(s.app.review.unit(PAY).unwrap());
    assert!(s.until(WAIT, |s| open(s) == [0]).await, "{}", s.status());

    // `p`, then yes: the server writes the hunk, and the review is read again.
    s.go_to("pay");
    let put = s.key(teer::keymap::Action::FixApply);
    s.keys(&format!("{put}y"));
    let reran = s.until(WAIT, |s| s.reruns() > 0);
    assert!(reran.await, "{}", s.status());
    assert!(r.file("pay.py").contains("return round(amount * 2)"));
    assert!(
        s.status().contains("by the proposed change"),
        "{}",
        s.status()
    );
    server.handle.shutdown();
    server.wait().await;
}
