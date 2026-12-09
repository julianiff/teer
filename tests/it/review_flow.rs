//! The review flow of the server, as the Neovim plugin drives it: open a
//! local change, write comments on lines, and finish: the comments go to
//! an agent session (or come back as text when none runs), or the
//! reviewed files are committed. Test code is marked, so a client can
//! leave it out of the list.

use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;

use serde_json::{Value, json};
use teer::config::Config;
use teer::proto::{Action, BUILD, Target};
use teer::server::store::Paths;
use teer::server::{Options, Running};

use crate::common::{FixtureRepo, isolate_env};

/// A server in this process, with a data dir of its own.
async fn server(home: &tempfile::TempDir) -> (Running, Paths) {
    isolate_env();
    let paths = Paths {
        dir: home.path().join("data"),
    };
    let opts = Options {
        paths: Paths {
            dir: paths.dir.clone(),
        },
        config: Config::default(),
        build: BUILD.to_string(),
        echo: false,
    };
    (teer::server::start(opts).await.unwrap(), paths)
}

/// A repository with a changed function, a changed test of it and a
/// changed text file, not committed.
fn repo() -> FixtureRepo {
    let r = FixtureRepo::new();
    r.write("pay.py", "def pay(amount):\n    return amount\n")
        .write("tests/test_pay.py", "def test_pay():\n    assert True\n")
        .write("src/tax.rs", &tax_rs("1", "1"))
        .commit("init");
    r.write("pay.py", "def pay(amount):\n    return amount * 2\n")
        .write("src/tax.rs", &tax_rs("2", "2"))
        .write(
            "tests/test_pay.py",
            "def test_pay():\n    assert pay(1) == 2\n",
        );
    r
}

/// A Rust file with a function and a test of it in `mod tests`.
fn tax_rs(rate: &str, want: &str) -> String {
    format!(
        "pub fn tax(amount: u32) -> u32 {{\n    amount * {rate}\n}}\n\n#[cfg(test)]\nmod tests {{\n    \
use super::*;\n\n    #[test]\n    fn taxes() {{\n        assert_eq!(tax(1), {want});\n    }}\n}}\n"
    )
}

fn open(r: &FixtureRepo) -> Action {
    Action::Open {
        target: Target::Repo {
            path: r.path(),
            base: None,
        },
    }
}

fn comment(item: &str, line: u32, text: Option<&str>) -> Action {
    Action::Comment {
        item: item.into(),
        file: "pay.py".into(),
        line,
        text: text.map(String::from),
        code: Some("    return amount * 2".into()),
    }
}

fn symbols(review: &teer::proto::ReviewState) -> Vec<&str> {
    review.units.iter().map(|u| u.symbol.as_str()).collect()
}

/// A client on the socket that sends one action and gives its answer:
/// the `done` or `error` line, as the plugin gets it.
fn ask(paths: &Paths, action: Value) -> Value {
    let stream = UnixStream::connect(paths.socket()).unwrap();
    let mut lines = BufReader::new(stream.try_clone().unwrap()).lines();
    let mut w = stream;
    let hello = json!({"type": "hello", "version": 1, "build": BUILD, "client": "nvim"});
    writeln!(w, "{hello}").unwrap();
    writeln!(
        w,
        "{}",
        json!({"type": "action", "id": 1, "action": action})
    )
    .unwrap();
    loop {
        let line = lines.next().expect("the server left").unwrap();
        let v: Value = serde_json::from_str(&line).unwrap();
        if v["for"] == 1 {
            return v;
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn comments_are_kept_by_line_and_test_code_is_marked() {
    let home = tempfile::tempdir().unwrap();
    let (running, _) = server(&home).await;
    let h = running.handle.clone();
    let r = repo();
    let item = h.apply(open(&r)).await.unwrap().unwrap();

    let review = h.review(&item).await.unwrap();
    let test = |symbol: &str| {
        let unit = review.units.iter().find(|u| u.symbol == symbol);
        unit.unwrap_or_else(|| panic!("no unit {symbol}: {:?}", symbols(&review)))
            .test
    };
    assert!(test("test_pay"));
    assert!(!test("pay"));
    // A test in a Rust file's `mod tests` is test code too.
    assert!(!test("tax"));
    assert!(test("tests::taxes"));
    assert!(review.comments.is_empty());

    h.apply(comment(&item, 2, Some("  round it to cents \n")))
        .await
        .unwrap();
    h.apply(comment(&item, 1, Some("name the unit")))
        .await
        .unwrap();
    // One comment for each line: the second one takes the place of the first.
    h.apply(comment(&item, 2, Some("round it"))).await.unwrap();
    let review = h.review(&item).await.unwrap();
    let said: Vec<(u32, &str)> = (review.comments.iter())
        .map(|c| (c.line, c.text.as_str()))
        .collect();
    assert_eq!(said, [(1, "name the unit"), (2, "round it")]);
    assert_eq!(
        review.comments[1].code.as_deref(),
        Some("return amount * 2")
    );

    // No text deletes it; a path out of the repository is refused.
    h.apply(comment(&item, 1, None)).await.unwrap();
    assert_eq!(h.review(&item).await.unwrap().comments.len(), 1);
    let outside = Action::Comment {
        item: item.clone(),
        file: "../x.py".into(),
        line: 1,
        text: Some("x".into()),
        code: None,
    };
    assert!(h.apply(outside).await.is_err());

    // The comments stay when the change is read again.
    h.apply(open(&r)).await.unwrap();
    assert_eq!(h.review(&item).await.unwrap().comments.len(), 1);
    h.shutdown();
    running.wait().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn comments_no_session_takes_come_back_as_the_message() {
    let home = tempfile::tempdir().unwrap();
    let (running, paths) = server(&home).await;
    let h = running.handle.clone();
    let r = repo();
    let item = h.apply(open(&r)).await.unwrap().unwrap();

    let send = json!({"name": "finish", "item": item, "how": "send"});
    let (p, s) = (
        Paths {
            dir: paths.dir.clone(),
        },
        send.clone(),
    );
    let none = tokio::task::spawn_blocking(move || ask(&p, s))
        .await
        .unwrap();
    assert_eq!(none["type"], "error", "{none}");
    assert!(
        none["message"].as_str().unwrap().contains(":TeerComment"),
        "{none}"
    );

    h.apply(comment(&item, 2, Some("round it to cents")))
        .await
        .unwrap();
    let done = tokio::task::spawn_blocking(move || ask(&paths, send))
        .await
        .unwrap();
    assert_eq!(done["type"], "done", "{done}");
    let message = done["message"].as_str().unwrap();
    assert!(
        message.starts_with("No agent session took 1 comment"),
        "{message}"
    );
    let text = done["text"].as_str().unwrap();
    assert!(
        text.contains("- `pay.py:2` (`return amount * 2`): round it to cents"),
        "{text}"
    );
    assert!(text.contains("the uncommitted changes"), "{text}");
    // They went out: the review has them no more.
    assert!(h.review(&item).await.unwrap().comments.is_empty());

    // A pull request's verdict is not for a local change.
    let approve = Action::Finish {
        item: item.clone(),
        how: teer::proto::Finish::Approve,
        message: None,
    };
    let why = h.apply(approve).await.unwrap_err().to_string();
    assert!(why.contains("no pull request"), "{why}");
    h.shutdown();
    running.wait().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn finish_commits_the_reviewed_files_and_the_item_goes() {
    let home = tempfile::tempdir().unwrap();
    let (running, _) = server(&home).await;
    let h = running.handle.clone();
    let r = repo();
    let item = h.apply(open(&r)).await.unwrap().unwrap();
    let commit = |message: &str| Action::Finish {
        item: item.clone(),
        how: teer::proto::Finish::Commit,
        message: Some(message.into()),
    };

    let why = h.apply(commit("  ")).await.unwrap_err().to_string();
    assert!(why.contains("empty"), "{why}");

    // A file changed since the review: nothing is committed.
    r.write("pay.py", "def pay(amount):\n    return amount * 3\n");
    let why = h.apply(commit("Double it")).await.unwrap_err().to_string();
    assert!(why.contains("pay.py") && why.contains(":Teer"), "{why}");
    assert_eq!(r.git(&["log", "--oneline"]).lines().count(), 1);

    h.apply(open(&r)).await.unwrap();
    h.apply(commit("Triple the payment\n\nAnd test it."))
        .await
        .unwrap();
    assert_eq!(
        r.git(&["log", "-1", "--format=%s"]).trim(),
        "Triple the payment"
    );
    assert_eq!(r.git(&["status", "--porcelain"]).trim(), "");
    // Nothing is left to review: the item is gone.
    assert!(h.items().is_empty());
    h.shutdown();
    running.wait().await;
}
