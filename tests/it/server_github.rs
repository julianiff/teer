//! The GitHub poll of the server (`server::github`), against a `gh` that
//! is a script: a requested review and a review on the user's pull
//! request become items once, the wait GitHub asks for is kept, a `gh`
//! that fails is logged once, and a restart tells nothing twice.
//!
//! No test runs the real `gh` or reaches the network: the poll gets its
//! `gh` through `Settings`, and the script prints what the test wrote
//! next to it.

use std::path::{Path, PathBuf};
use std::time::Duration;

use teer::config::Config;
use teer::proto::{BUILD, Item, ItemKey, ItemKind, Turn};
use teer::server::github::{Settings, spawn_with};
use teer::server::store::Paths;
use teer::server::{Options, Running};

use crate::common::isolate_env;
use crate::common::sandbox::script;

const SHOP_7: &str = "https://github.com/acme/shop/pull/7";
const SHOP_9: &str = "https://github.com/acme/shop/pull/9";

/// No notifications, and the next poll may come at once.
const QUIET: &str = "HTTP/2.0 200 OK\r\nX-Poll-Interval: 0\r\n\r\n[]";

/// A server directory and a `gh` that prints the files beside it:
/// `user`, `requested` and `mine` (the two searches), `notifications`
/// (the whole answer, with its headers), `pr-<number>` (`gh pr view`).
/// Every call is a line of `gh.log`.
struct Fx {
    dir: tempfile::TempDir,
}

impl Fx {
    fn new() -> Fx {
        isolate_env();
        let fx = Fx {
            dir: tempfile::tempdir().unwrap(),
        };
        script(
            &fx.gh(),
            r#"dir=$(dirname "$0")
echo "$*" >> "$dir/gh.log"
case "$1 $2" in
  "api user") cat "$dir/user" ;;
  "api -i") cat "$dir/notifications" ;;
  "search prs")
    case "$3" in
      --review-requested=@me) cat "$dir/requested" ;;
      --author=@me) cat "$dir/mine" ;;
      *) exit 1 ;;
    esac ;;
  "pr view") cat "$dir/pr-$(basename "$3")" ;;
  *) exit 1 ;;
esac"#,
        );
        fx.set("user", r#"{"login":"me"}"#)
            .set("requested", "[]")
            .set("mine", "[]")
            .set("notifications", QUIET);
        fx
    }

    fn gh(&self) -> PathBuf {
        self.dir.path().join("gh")
    }

    fn paths(&self) -> Paths {
        Paths {
            dir: self.dir.path().join("data"),
        }
    }

    /// What `gh` prints for `name` from now on (in one step: a `gh` that
    /// runs now reads the old or the new, never half).
    fn set(&self, name: &str, text: &str) -> &Fx {
        let tmp = self.dir.path().join(format!("{name}.new"));
        std::fs::write(&tmp, text).unwrap();
        std::fs::rename(&tmp, self.dir.path().join(name)).unwrap();
        self
    }

    /// The searches list these pull requests, each as `(url, updatedAt)`.
    fn list(&self, name: &str, prs: &[(&str, &str)]) -> &Fx {
        let found: Vec<_> = (prs.iter())
            .map(|(url, at)| {
                let title = format!("Title of {}", url.rsplit('/').next().unwrap());
                serde_json::json!({"url": url, "updatedAt": at, "title": title, "body": "Why it is done.\n\nHow."})
            })
            .collect();
        self.set(name, &serde_json::to_string(&found).unwrap())
    }

    /// `gh pr view` of pull request `number`: open, by `author`, at
    /// `head`, with these reviews as `(id, author)`.
    fn pr(&self, number: u32, author: &str, head: &str, reviews: &[(&str, &str)]) -> &Fx {
        let reviews: Vec<_> = (reviews.iter().enumerate())
            .map(|(i, (id, by))| {
                serde_json::json!({
                    "id": id,
                    "author": {"login": by},
                    "state": "COMMENTED",
                    "submittedAt": format!("2026-12-04T10:00:{i:02}Z"),
                })
            })
            .collect();
        let detail = serde_json::json!({
            "state": "OPEN",
            "headRefOid": head,
            "author": {"login": author},
            "reviews": reviews,
            "reviewRequests": [{"__typename": "User", "login": "me"}],
        });
        self.set(&format!("pr-{number}"), &detail.to_string())
    }

    /// The notifications answer: these threads as `(reason, pull request
    /// number)`, and the headers `headers`.
    fn notifications(&self, headers: &str, threads: &[(&str, u32)]) -> &Fx {
        let threads: Vec<_> = (threads.iter())
            .map(|(reason, n)| {
                serde_json::json!({
                    "id": n.to_string(),
                    "reason": reason,
                    "unread": true,
                    "updated_at": "2099-01-01T00:00:00Z",
                    "subject": {
                        "type": "PullRequest",
                        "url": format!("https://api.github.com/repos/acme/shop/pulls/{n}"),
                    },
                    "repository": {"html_url": "https://github.com/acme/shop"},
                })
            })
            .collect();
        let body = serde_json::to_string(&threads).unwrap();
        self.set(
            "notifications",
            &format!("HTTP/2.0 200 OK\r\n{headers}\r\n{body}"),
        )
    }

    /// Every call of `gh` so far that begins with `prefix`.
    fn calls(&self, prefix: &str) -> Vec<String> {
        let log = std::fs::read_to_string(self.dir.path().join("gh.log")).unwrap_or_default();
        (log.lines().filter(|l| l.starts_with(prefix)))
            .map(str::to_string)
            .collect()
    }

    /// The lines of the server's log that have `needle`.
    fn logged(&self, needle: &str) -> Vec<String> {
        let log = std::fs::read_to_string(self.paths().log()).unwrap_or_default();
        (log.lines().filter(|l| l.contains(needle)))
            .map(str::to_string)
            .collect()
    }

    /// The poll with this directory's `gh` and waits a test can sit out.
    fn settings(&self) -> Settings {
        let wait = Duration::from_millis(30);
        Settings {
            gh: self.gh().into(),
            state: self.paths().dir.join("github.json"),
            poll: wait,
            search: wait,
            backoff: wait,
        }
    }

    /// A server here. Its own poll is off: the tests' environment names a
    /// `gh` that is not there.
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

/// Wait until `done` says so.
async fn until(what: &str, done: impl Fn() -> bool) {
    let begun = std::time::Instant::now();
    while !done() {
        assert!(
            begun.elapsed() < Duration::from_secs(20),
            "it took too long: {what}"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

/// Wait until `gh` was called `more` times more with `prefix`.
async fn polls(fx: &Fx, prefix: &str, more: usize) {
    let want = fx.calls(prefix).len() + more;
    until(prefix, || fx.calls(prefix).len() >= want).await;
}

fn number(item: &Item) -> u32 {
    match &item.key {
        ItemKey::Pr { number, .. } => *number,
        ItemKey::Change { .. } => panic!("not a pull request: {item:?}"),
    }
}

async fn stop(server: Running) {
    server.handle.shutdown();
    server.wait().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_requested_review_is_one_item_and_the_same_answer_again_is_nothing() {
    let fx = Fx::new();
    fx.list("requested", &[(SHOP_7, "t1")])
        .pr(7, "bob", "aaa", &[]);
    let server = fx.start().await;
    assert_eq!(
        fx.logged("github:").len(),
        1,
        "the server's own poll is off"
    );
    assert!(fx.logged("github: off (gh is not installed)").len() == 1);
    spawn_with(server.handle.clone(), fx.settings());

    until("the item", || !server.handle.items().is_empty()).await;
    let items = server.handle.items();
    assert_eq!(items.len(), 1);
    assert_eq!(
        (items[0].kind, items[0].turn),
        (ItemKind::ReviewRequested, Turn::Yours)
    );
    assert_eq!(number(&items[0]), 7);
    // It has no review yet: it is called as GitHub calls it.
    assert_eq!(items[0].title, "Title of 7");
    assert_eq!(
        items[0].description.as_deref(),
        Some("Why it is done.\n\nHow.")
    );
    // The inbox has no clone of acme/shop: the item says so.
    let problem = items[0].problem.as_deref().unwrap_or_default();
    assert!(
        problem.contains("teer knows no clone of acme/shop"),
        "{problem}"
    );

    // The same answers again, many times: no second event, and the pull
    // request is not read again.
    polls(&fx, "search prs --review-requested", 4).await;
    polls(&fx, "api -i notifications", 3).await;
    assert_eq!(fx.logged(r#"event: {"name":"review_requested""#).len(), 1);
    assert_eq!(fx.calls("pr view").len(), 1);
    assert_eq!(server.handle.items().len(), 1);

    // Activity that leaves the head as it is: read again, nothing told.
    fx.list("requested", &[(SHOP_7, "t2")]);
    polls(&fx, "pr view", 1).await;
    polls(&fx, "search prs --review-requested", 2).await;
    assert_eq!(fx.logged(r#"event: {"name":"review_requested""#).len(), 1);

    // A new head is a new state: one more event on the same item.
    fx.pr(7, "bob", "bbb", &[])
        .list("requested", &[(SHOP_7, "t3")]);
    until("the second event", || {
        fx.logged(r#"event: {"name":"review_requested""#).len() == 2
    })
    .await;
    polls(&fx, "search prs --review-requested", 2).await;
    assert_eq!(fx.logged(r#"event: {"name":"review_requested""#).len(), 2);
    assert_eq!(server.handle.items().len(), 1);

    // The poll only reads: nothing it runs can change a notification.
    let all = fx.calls("");
    let writes = [
        "-X", "--method", "-f", "-F", "--field", "--input", "PATCH", "PUT", "DELETE",
    ];
    for call in &all {
        let words: Vec<&str> = call.split(' ').collect();
        assert!(!words.iter().any(|w| writes.contains(w)), "{call}");
        let read = [
            "api user",
            "api -i notifications?",
            "search prs ",
            "pr view ",
        ];
        assert!(read.iter().any(|r| call.starts_with(r)), "{call}");
    }
    assert_eq!(fx.logged("github:").len(), 1, "no failure was logged");
    stop(server).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_new_review_on_the_users_pull_request_is_review_received() {
    let fx = Fx::new();
    // The review that is there at the first start is old news.
    fx.list("mine", &[(SHOP_9, "t1")])
        .pr(9, "me", "aaa", &[("R1", "bob")]);
    let server = fx.start().await;
    spawn_with(server.handle.clone(), fx.settings());
    polls(&fx, "search prs --author", 3).await;
    assert!(server.handle.items().is_empty());

    // The user's own answer is no review of someone else.
    fx.pr(9, "me", "aaa", &[("R1", "bob"), ("R2", "me")])
        .list("mine", &[(SHOP_9, "t2")]);
    polls(&fx, "pr view", 1).await;
    polls(&fx, "search prs --author", 2).await;
    assert!(server.handle.items().is_empty());

    fx.pr(
        9,
        "me",
        "aaa",
        &[("R1", "bob"), ("R2", "me"), ("R3", "eve")],
    )
    .list("mine", &[(SHOP_9, "t3")]);
    until("the item", || !server.handle.items().is_empty()).await;
    let items = server.handle.items();
    assert_eq!(
        (items[0].kind, items[0].turn, number(&items[0])),
        (ItemKind::ReviewReceived, Turn::Yours, 9)
    );
    polls(&fx, "search prs --author", 3).await;
    assert_eq!(fx.logged(r#"event: {"name":"review_received""#).len(), 1);
    stop(server).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_notification_tells_what_the_search_does_not_list() {
    let fx = Fx::new();
    fx.list("mine", &[(SHOP_9, "t1")]).pr(9, "me", "aaa", &[]);
    let server = fx.start().await;
    spawn_with(server.handle.clone(), fx.settings());
    polls(&fx, "api -i notifications", 2).await;
    assert!(server.handle.items().is_empty());

    // A review on the user's pull request, a review asked of the user,
    // and a comment on a pull request of someone else. The searches say
    // what they said before.
    fx.pr(9, "me", "aaa", &[("R1", "bob")])
        .pr(11, "bob", "ccc", &[])
        .pr(7, "bob", "ddd", &[("R5", "eve")])
        .notifications(
            "X-Poll-Interval: 0\r\n",
            &[
                ("comment", 9),
                ("review_requested", 11),
                ("mention", 7),
                ("subscribed", 9),
            ],
        );
    until("two items", || server.handle.items().len() == 2).await;
    let mut kinds: Vec<(u32, ItemKind)> = (server.handle.items().iter())
        .map(|i| (number(i), i.kind))
        .collect();
    kinds.sort_by_key(|k| k.0);
    assert_eq!(
        kinds,
        [
            (9, ItemKind::ReviewReceived),
            (11, ItemKind::ReviewRequested)
        ]
    );

    // The same threads in every answer from now on: nothing more.
    polls(&fx, "api -i notifications", 4).await;
    assert_eq!(fx.logged(r#"event: {"name":"review_received""#).len(), 1);
    assert_eq!(fx.logged(r#"event: {"name":"review_requested""#).len(), 1);
    assert_eq!(server.handle.items().len(), 2);
    // Each poll asks for what is new since the newest thread it read.
    let last = fx.calls("api -i notifications").pop().unwrap();
    assert!(
        last.contains("all=true") && last.contains("since=2099-01-01T00:00:00Z"),
        "{last}"
    );
    stop(server).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_wait_github_asks_for_is_kept() {
    let fx = Fx::new();
    fx.notifications("X-Poll-Interval: 3600\r\n", &[]);
    let server = fx.start().await;
    // The poll itself would come back after 30 ms; the search does.
    spawn_with(server.handle.clone(), fx.settings());
    polls(&fx, "api -i notifications", 1).await;
    polls(&fx, "search prs --author", 5).await;
    assert_eq!(fx.calls("api -i notifications").len(), 1);
    stop(server).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_gh_that_fails_or_is_missing_is_logged_once() {
    let fx = Fx::new();
    script(
        &fx.gh(),
        r#"echo "$*" >> "$(dirname "$0")/gh.log"
echo "error connecting to api.github.com" >&2
exit 1"#,
    );
    let server = fx.start().await;
    spawn_with(server.handle.clone(), fx.settings());
    // Each try waits longer than the one before it.
    polls(&fx, "api user", 4).await;
    assert_eq!(
        fx.logged("github: gh failed: error connecting to api.github.com")
            .len(),
        1
    );
    assert_eq!(fx.logged("github: gh failed").len(), 1);
    assert!(server.handle.items().is_empty());

    // Not logged in is another failure: one more line, once.
    script(
        &fx.gh(),
        r#"echo "$*" >> "$(dirname "$0")/gh.log"
echo "To get started with GitHub CLI, please run:  gh auth login" >&2
exit 4"#,
    );
    until("the login line", || {
        !fx.logged("github: gh is not logged in").is_empty()
    })
    .await;
    polls(&fx, "api user", 2).await;
    assert_eq!(fx.logged("github: gh is not logged in").len(), 1);
    stop(server).await;

    // No gh at all, on a poll that was started all the same.
    let fx = Fx::new();
    std::fs::remove_file(fx.gh()).unwrap();
    let server = fx.start().await;
    spawn_with(server.handle.clone(), fx.settings());
    until("the line", || {
        !fx.logged("github: gh is not installed").is_empty()
    })
    .await;
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert_eq!(fx.logged("github: gh is not installed").len(), 1);
    // The server is there and works.
    assert!(server.handle.items().is_empty());
    assert!(Path::new(&fx.paths().socket()).exists());
    stop(server).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_restart_tells_nothing_twice() {
    let fx = Fx::new();
    fx.list("requested", &[(SHOP_7, "t1")])
        .pr(7, "bob", "aaa", &[])
        .list("mine", &[(SHOP_9, "t1")])
        .pr(9, "me", "aaa", &[("R1", "bob")])
        .notifications(
            "Last-Modified: Fri, 04 Dec 2026 10:00:00 GMT\r\nX-Poll-Interval: 0\r\n",
            &[("review_requested", 7)],
        );
    let server = fx.start().await;
    spawn_with(server.handle.clone(), fx.settings());
    until("the item", || !server.handle.items().is_empty()).await;
    polls(&fx, "api -i notifications", 2).await;
    stop(server).await;
    assert!(fx.settings().state.exists());

    // The poll ended with the server.
    tokio::time::sleep(Duration::from_millis(100)).await;
    let calls = fx.calls("").len();
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(fx.calls("").len(), calls);

    let server = fx.start().await;
    assert_eq!(server.handle.items().len(), 1, "the inbox was saved");
    spawn_with(server.handle.clone(), fx.settings());
    polls(&fx, "search prs --author", 3).await;
    polls(&fx, "api -i notifications", 3).await;
    assert_eq!(fx.logged(r#"event: {"name":"review_requested""#).len(), 1);
    assert_eq!(
        fx.logged(r#"event: {"name":"review_received""#).len(),
        0,
        "the review of before the first start is still old news"
    );
    // It asks only for what changed since the answer it had last.
    let first = &fx.calls("api -i notifications")[..];
    let after = &first[first.len() - 3..];
    for call in after {
        assert!(
            call.ends_with("-H If-Modified-Since: Fri, 04 Dec 2026 10:00:00 GMT")
                && call.contains("since=2099-01-01T00:00:00Z"),
            "{call}"
        );
    }

    // What is new after the restart is told.
    fx.pr(9, "me", "aaa", &[("R1", "bob"), ("R2", "eve")])
        .list("mine", &[(SHOP_9, "t2")]);
    until("the review", || server.handle.items().len() == 2).await;
    stop(server).await;
}
