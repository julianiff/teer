//! teer.nvim (`nvim/`): headless Neovim runs the plugin's own test,
//! `nvim/tests/run.lua`, against a server in a data dir of its own and a
//! repository with a change. In the first test the plugin starts that
//! server with the `teer` cargo built, loses it and finds it again; in
//! the second the server runs here, so the test can put a finding in.

use std::path::Path;
use std::process::{Command, Output};

use teer::config::Config;
use teer::fix::model::{HunkState, ProposedHunk};
use teer::fix::{Proposal, Reason};
use teer::proto::{Action, BUILD, Target};
use teer::review::model::{Change, DiveKind, DiveResult, LineRef, Marker, Prep, Range, Risk, Side};
use teer::server::Options;
use teer::server::store::{Paths, read_pid};

use crate::common::{FixtureRepo, isolate_env, teer_bin};

/// Kills the server process that runs in the data dir, also when the
/// test fails.
struct Server(Paths);

impl Drop for Server {
    fn drop(&mut self) {
        let pid = read_pid(&self.0.pid()).filter(|&pid| pid != std::process::id());
        if let Some(pid) = pid {
            let _ = Command::new("kill").args(["-9", &pid.to_string()]).status();
            let _ = std::fs::remove_file(self.0.socket());
        }
    }
}

fn no_nvim() -> bool {
    let missing = Command::new("nvim").arg("--version").output().is_err();
    if missing {
        eprintln!("skipped: nvim is not on PATH, so teer.nvim is not tested");
    }
    missing
}

/// A repository on branch `feat` with three changed functions in two
/// files, not committed: `pay` (lines 1-2) and `refund` (5-6) of
/// `pay.py`, `tax` (4-5) of `tax.py`. Each change is the unit's last line.
fn repo() -> FixtureRepo {
    let pay = "def pay(amount):\n    return amount\n\n\ndef refund(amount):\n    return -amount\n";
    let tax = "RATE = 3\n\n\ndef tax(amount):\n    return amount\n";
    let r = FixtureRepo::new();
    r.write("pay.py", pay).write("tax.py", tax).commit("init");
    r.git(&["checkout", "-q", "-b", "feat"]);
    r.write("pay.py", &pay.replace("amount\n", "amount * 2\n"))
        .write(
            "tax.py",
            &tax.replace("return amount", "return amount * RATE"),
        );
    r
}

/// Run scenario `scenario` of `nvim/tests/run.lua` in headless Neovim, in
/// `repo`, with the server of data dir `data`.
fn run_lua(scenario: &str, home: &Path, data: &Path, repo: &Path) -> Output {
    let plugin = Path::new(env!("CARGO_MANIFEST_DIR")).join("nvim");
    Command::new("nvim")
        .args(["--headless", "-u", "NONE", "-i", "NONE", "--cmd"])
        .arg(format!("set rtp+={}", plugin.display()))
        .arg("-l")
        .arg(plugin.join("tests/run.lua"))
        .arg(repo)
        .arg(scenario)
        .current_dir(home)
        .env("TEER_TEST_BIN", teer_bin())
        .env("TEER_DATA_DIR", data)
        // Neovim's own files, and git's config, stay out of the user's.
        .env("XDG_CONFIG_HOME", home.join("xdg/config"))
        .env("XDG_DATA_HOME", home.join("xdg/data"))
        .env("XDG_STATE_HOME", home.join("xdg/state"))
        .env("XDG_CACHE_HOME", home.join("xdg/cache"))
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .output()
        .unwrap()
}

fn assert_ok(out: &Output) {
    assert!(
        out.status.success(),
        "nvim/tests/run.lua failed:\n{}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn the_plugin_starts_the_server_and_follows_a_review() {
    if no_nvim() {
        return;
    }
    isolate_env();
    let home = tempfile::tempdir().unwrap();
    let server = Server(Paths {
        dir: home.path().join("data"),
    });
    let repo = repo();
    assert_ok(&run_lua("review", home.path(), &server.0.dir, &repo.path()));

    // The last thing the plugin did: `:TeerClose!` took the item out.
    let ls = Command::new(teer_bin())
        .args(["ls", "--json"])
        .env("TEER_DATA_DIR", &server.0.dir)
        .output()
        .unwrap();
    let items: serde_json::Value = serde_json::from_slice(&ls.stdout).unwrap();
    assert_eq!(items, serde_json::json!([]));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_plugin_shows_findings_and_marks_them() {
    if no_nvim() {
        return;
    }
    isolate_env();
    let home = tempfile::tempdir().unwrap();
    // Dropped last: the language server's own server, should it start one.
    let guard = Server(Paths {
        dir: home.path().join("data"),
    });
    let opts = Options {
        paths: Paths {
            dir: guard.0.dir.clone(),
        },
        config: Config::default(),
        build: BUILD.to_string(),
        echo: false,
    };
    let server = teer::server::start(opts).await.unwrap();
    let repo = repo();

    // The model's part, as prepare would put it in: a statement on line 2.
    let target = Target::Repo {
        path: repo.path(),
        base: None,
    };
    let opened = server.handle.apply(Action::Open { target }).await;
    let id = opened.unwrap().unwrap();
    let seeded = server.handle.change(&id, |review| {
        let u = (review.units.iter_mut())
            .find(|u| u.symbol == "pay")
            .unwrap();
        u.prep = Prep::Ready;
        u.changes = vec![Change {
            marker: Marker::Changed,
            statement: "Doubles the amount\nfor every caller.".into(),
            evidence: vec![LineRef {
                side: Side::New,
                line: 2,
            }],
            risk: Risk::High,
        }];
        // A proposed change on `refund` and one on `tax`, as the agent
        // would give them.
        let hunks = [
            ("refund", "pay.py", 6, "-amount * 2", "-amount"),
            ("tax", "tax.py", 5, "amount * RATE", "amount * RATE / 100"),
        ];
        for (symbol, file, line, old, new) in hunks {
            let u = (review.units.iter_mut())
                .find(|u| u.symbol == symbol)
                .unwrap();
            let proposal = Proposal {
                reason: Reason::Flagged,
                summary: format!("Change {symbol}."),
                hunks: vec![ProposedHunk {
                    file: file.into(),
                    lines: Range::new(line, line),
                    old: old.into(),
                    new: new.into(),
                    why: "as asked".into(),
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
        }
    });
    seeded.await.unwrap();

    let (dir, data, at) = (home.path().to_path_buf(), guard.0.dir.clone(), repo.path());
    let out = tokio::task::spawn_blocking(move || run_lua("findings", &dir, &data, &at));
    assert_ok(&out.await.unwrap());

    // What the plugin did last is in the server: the finding is marked
    // not useful.
    let review = server.handle.review(&id).await.unwrap();
    let pay = review.units.iter().find(|u| u.symbol == "pay").unwrap();
    assert_eq!(pay.findings[0].useful, Some(false));

    server.handle.shutdown();
    server.wait().await;
}
