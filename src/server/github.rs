//! The GitHub poll: asks `gh` (`crate::gh::program`) for the
//! notifications of the user, no more often than GitHub allows, and emits
//! [`crate::proto::Event::ReviewRequested`] for a review asked of the
//! user and [`crate::proto::Event::ReviewReceived`] for a review on a
//! pull request of theirs. No webhook: nothing listens on the network.
//!
//! Two sources. The notifications API is the fast one: GitHub says how
//! long to wait between two polls (`X-Poll-Interval`), and an answer that
//! did not change (`304`) costs nothing. `gh search prs` is the net and
//! the start state: the open pull requests that wait for the user's
//! review, and the user's own open ones, read at start and then seldom.
//!
//! The poll only reads: it marks no notification as read. What it told
//! the server already is kept in `github.json` in the data dir, so a
//! restart tells nothing twice. A failure (no `gh`, not logged in, no
//! network, the rate limit) is logged once and the poll waits longer.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::time::Duration;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::time::Instant;

use super::ServerHandle;
use crate::proto::{Event, ItemKey};

/// The shortest wait between two polls of the notifications, also when
/// GitHub allows less.
const POLL: Duration = Duration::from_secs(60);

/// The wait between two reads of the open pull requests (`gh search prs`).
const SEARCH: Duration = Duration::from_secs(600);

/// The wait after the first failure. Each failure after it doubles the
/// wait, up to [`BACKOFF_STEPS`] times.
const BACKOFF: Duration = Duration::from_secs(60);
const BACKOFF_STEPS: u32 = 5;

/// The longest wait GitHub's rate limit can ask of the poll.
const LIMIT_WAIT_MAX: Duration = Duration::from_secs(3600);

/// A failure of the same kind is logged again only after the poll worked
/// in between and this much time went by.
const LOG_AGAIN: Duration = Duration::from_secs(3600);

/// How many pull requests one search and one notifications poll read.
const PAGE: usize = 100;

/// A pull request the poll did not see for this long is forgotten.
const FORGET_DAYS: i64 = 90;

/// What the poll runs with. [`Settings::user`] is what the server uses;
/// tests give their own `gh` and short waits.
#[derive(Debug, Clone)]
pub struct Settings {
    /// The `gh` program.
    pub gh: OsString,
    /// The file that keeps what was told already.
    pub state: PathBuf,
    /// The shortest wait between two polls of the notifications.
    pub poll: Duration,
    /// The wait between two reads of the open pull requests.
    pub search: Duration,
    /// The wait after the first failure.
    pub backoff: Duration,
}

impl Settings {
    /// The poll of the user's server: the real `gh`, `github.json` in the
    /// server's data dir.
    pub fn user(handle: &ServerHandle) -> Settings {
        Settings {
            gh: crate::gh::program(),
            state: handle.paths().dir.join("github.json"),
            poll: POLL,
            search: SEARCH,
            backoff: BACKOFF,
        }
    }
}

/// Start the poll. Called once when the server starts; the task ends
/// with [`ServerHandle::stopped`]. There is no poll when
/// `TEER_NO_GITHUB` is set, or when `gh` is not installed.
pub fn spawn(handle: ServerHandle) {
    if std::env::var_os("TEER_NO_GITHUB").is_some_and(|v| !v.is_empty() && v != "0") {
        handle.log("github: off (TEER_NO_GITHUB is set)");
        return;
    }
    let settings = Settings::user(&handle);
    if !installed(&settings.gh) {
        handle.log("github: off (gh is not installed)");
        return;
    }
    spawn_with(handle, settings);
}

/// Start the poll with `settings`, whatever the environment says.
pub fn spawn_with(handle: ServerHandle, settings: Settings) {
    tokio::spawn(async move {
        let stop = handle.clone();
        let poll = Poll::new(handle, settings);
        // A `gh` that runs is killed with the task.
        tokio::select! {
            _ = stop.stopped() => {}
            _ = poll.run() => {}
        }
    });
}

/// Is the program `gh` there: the file when it is a path, else on `PATH`.
fn installed(gh: &OsStr) -> bool {
    let program = Path::new(gh);
    if program.components().count() > 1 {
        return program.is_file();
    }
    std::env::var_os("PATH")
        .is_some_and(|path| std::env::split_paths(&path).any(|dir| dir.join(program).is_file()))
}

/// What the poll knows of one pull request.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Known {
    /// The head commit the review request was told at.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    head: Option<String>,
    /// The latest review of someone else the poll knows.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    review: Option<String>,
    /// `updatedAt` as the search gave it when the pull request was read
    /// last: the same value again needs no second read.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    updated: Option<String>,
    /// The search listed it as a review that waits for the user.
    #[serde(default)]
    listed: bool,
    seen: DateTime<Utc>,
}

impl Known {
    fn new() -> Known {
        Known {
            head: None,
            review: None,
            updated: None,
            listed: false,
            seen: Utc::now(),
        }
    }
}

/// `github.json`: what the poll told the server already.
#[derive(Debug, Default, PartialEq, Serialize, Deserialize)]
struct Seen {
    /// The open pull requests were read once. Before that, a review on a
    /// pull request of the user is old news: kept, not told.
    #[serde(default)]
    baseline: bool,
    /// Notifications up to this time are read.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    since: Option<String>,
    /// `Last-Modified` of the last notifications answer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    last_modified: Option<String>,
    /// By pull request URL.
    #[serde(default)]
    prs: BTreeMap<String, Known>,
}

impl Seen {
    /// The saved state; a new one when there is none or it can't be read.
    fn load(path: &Path) -> Seen {
        std::fs::read(path)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default()
    }
}

/// Why a poll did not work.
#[derive(Debug, PartialEq)]
enum Trouble {
    /// `gh` is gone.
    Missing,
    /// `gh` has no login.
    Login,
    /// GitHub's rate limit, and how long it asks to wait when it says so.
    RateLimit(Option<Duration>),
    /// No network, a timeout, an answer teer can't read.
    Other(String),
}

impl Trouble {
    /// One word per kind: a kind is logged once.
    fn kind(&self) -> &'static str {
        match self {
            Trouble::Missing => "missing",
            Trouble::Login => "login",
            Trouble::RateLimit(_) => "rate limit",
            Trouble::Other(_) => "other",
        }
    }

    fn line(&self) -> String {
        match self {
            Trouble::Missing => "github: gh is not installed".into(),
            Trouble::Login => "github: gh is not logged in (run `gh auth login`)".into(),
            Trouble::RateLimit(_) => "github: the rate limit is reached".into(),
            Trouble::Other(why) => format!("github: gh failed: {why}"),
        }
    }
}

/// Why a `gh` run that ended with an error did.
fn classify(out: &crate::gh::Output) -> Trouble {
    let text = out.stderr.to_ascii_lowercase();
    if out.code == Some(4) || text.contains("gh auth login") || text.contains("http 401") {
        Trouble::Login
    } else if text.contains("rate limit") {
        Trouble::RateLimit(None)
    } else {
        let first = out.stderr.lines().find(|l| !l.trim().is_empty());
        let why = first.unwrap_or("it printed no reason");
        Trouble::Other(crate::util::truncate(&crate::util::sanitize(why), 200))
    }
}

/// An HTTP answer as `gh api -i` prints it.
#[derive(Debug, PartialEq)]
struct Answer {
    status: u16,
    /// Names in lower case.
    headers: Vec<(String, String)>,
    body: String,
}

impl Answer {
    /// `None` when `out` does not begin with a status line.
    fn parse(out: &str) -> Option<Answer> {
        let mut lines = out.split_inclusive('\n');
        let status_line = lines.next()?;
        let status = status_line
            .strip_prefix("HTTP/")?
            .split_whitespace()
            .nth(1)?
            .parse()
            .ok()?;
        let mut headers = Vec::new();
        let mut at = status_line.len();
        for line in lines {
            at += line.len();
            let Some((name, value)) = line.trim_end().split_once(':') else {
                break;
            };
            headers.push((name.trim().to_ascii_lowercase(), value.trim().to_string()));
        }
        Some(Answer {
            status,
            headers,
            body: out[at..].to_string(),
        })
    }

    fn header(&self, name: &str) -> Option<&str> {
        let found = self.headers.iter().find(|(n, _)| n == name);
        found.map(|(_, v)| v.as_str())
    }

    fn seconds(&self, name: &str) -> Option<u64> {
        self.header(name)?.parse().ok()
    }

    /// How long the rate limit asks to wait, when this answer is one.
    fn rate_limit(&self) -> Option<Trouble> {
        let spent = self.header("x-ratelimit-remaining") == Some("0");
        let retry = self.seconds("retry-after");
        if !matches!(self.status, 403 | 429) || !(spent || retry.is_some()) {
            return None;
        }
        let reset = self.seconds("x-ratelimit-reset").map(|at| {
            let now = Utc::now().timestamp().max(0) as u64;
            at.saturating_sub(now) + 1
        });
        let wait = retry.or(reset).map(Duration::from_secs);
        Some(Trouble::RateLimit(wait.map(|w| w.min(LIMIT_WAIT_MAX))))
    }
}

/// The pull request a notification is about and why it came: `None` when
/// it is about something else.
fn thread_pr(thread: &Value) -> Option<(String, String)> {
    if thread["subject"]["type"].as_str()? != "PullRequest" {
        return None;
    }
    let number: u32 = (thread["subject"]["url"].as_str()?)
        .rsplit('/')
        .next()?
        .parse()
        .ok()?;
    let repo = thread["repository"]["html_url"].as_str()?;
    let url = format!("{}/pull/{number}", repo.trim_end_matches('/'));
    crate::pr::parse_url(&url).ok()?;
    Some((thread["reason"].as_str()?.to_string(), url))
}

#[derive(Debug, Deserialize)]
struct Login {
    #[serde(default)]
    login: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ReviewOf {
    id: String,
    author: Option<Login>,
    #[serde(default)]
    state: String,
    submitted_at: Option<String>,
}

#[derive(Debug, Deserialize)]
struct Asked {
    #[serde(rename = "__typename", default)]
    kind: String,
    login: Option<String>,
}

/// A pull request as `gh pr view --json` prints it.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Detail {
    state: String,
    head_ref_oid: String,
    author: Option<Login>,
    #[serde(default)]
    reviews: Vec<ReviewOf>,
    #[serde(default)]
    review_requests: Vec<Asked>,
}

/// The fields [`Detail`] reads.
const DETAIL_FIELDS: &str = "state,headRefOid,author,reviews,reviewRequests";

fn same_login(a: &str, b: &str) -> bool {
    a.eq_ignore_ascii_case(b)
}

impl Detail {
    fn open(&self) -> bool {
        self.state == "OPEN"
    }

    fn by(&self, me: &str) -> bool {
        (self.author.as_ref()).is_some_and(|a| same_login(&a.login, me))
    }

    /// Is a review asked of `me`, or of a team (teer can't tell whose).
    fn asks(&self, me: &str) -> bool {
        self.review_requests.iter().any(|r| match &r.login {
            Some(login) => same_login(login, me),
            None => r.kind == "Team",
        })
    }

    /// The id of the newest review that someone else sent.
    fn latest_review(&self, me: &str) -> Option<&str> {
        (self.reviews.iter())
            .filter(|r| r.state != "PENDING")
            .filter(|r| !(r.author.as_ref()).is_some_and(|a| same_login(&a.login, me)))
            .max_by(|a, b| a.submitted_at.cmp(&b.submitted_at))
            .map(|r| r.id.as_str())
    }
}

/// A pull request the search lists.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Found {
    url: String,
    #[serde(default)]
    updated_at: String,
    #[serde(default)]
    title: String,
    #[serde(default)]
    body: String,
}

/// The repository among `repos` that is a clone of the pull request's.
fn clone_for(url: &str, repos: &[PathBuf]) -> Option<PathBuf> {
    let info = crate::pr::parse_url(url).ok()?;
    (repos.iter())
        .find(|repo| crate::pr::find_remote(repo, &info).is_ok())
        .cloned()
}

/// Which failures were logged, so a poll that keeps failing says so once.
#[derive(Default)]
struct Health {
    /// Failed passes in a row.
    fails: u32,
    /// When each kind of failure was logged last.
    logged: BTreeMap<&'static str, Instant>,
    /// When a pass worked last.
    worked: Option<Instant>,
}

impl Health {
    /// Is `kind` worth a log line now.
    fn tell(&mut self, kind: &'static str) -> bool {
        let again = match self.logged.get(kind) {
            Some(&at) => self.worked.is_some_and(|ok| ok > at) && at.elapsed() >= LOG_AGAIN,
            None => true,
        };
        if again {
            self.logged.insert(kind, Instant::now());
        }
        again
    }
}

struct Poll {
    handle: ServerHandle,
    set: Settings,
    seen: Seen,
    /// The login of the user, asked once.
    me: Option<String>,
    health: Health,
    search_at: Instant,
    notify_at: Instant,
}

impl Poll {
    fn new(handle: ServerHandle, set: Settings) -> Poll {
        let mut seen = Seen::load(&set.state);
        // Only what comes from now on is news.
        (seen.since).get_or_insert_with(|| Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string());
        let now = Instant::now();
        Poll {
            handle,
            set,
            seen,
            me: None,
            health: Health::default(),
            search_at: now,
            notify_at: now,
        }
    }

    async fn run(mut self) {
        loop {
            match self.pass().await {
                Ok(()) => {
                    self.health.fails = 0;
                    self.health.worked = Some(Instant::now());
                }
                Err(trouble) => self.failed(trouble),
            }
            tokio::time::sleep_until(self.search_at.min(self.notify_at)).await;
        }
    }

    /// Do what is due: the search first, so the notifications start from
    /// a known state.
    async fn pass(&mut self) -> Result<(), Trouble> {
        let now = Instant::now();
        if now >= self.search_at {
            self.search().await?;
            self.search_at = Instant::now() + self.set.search;
        }
        if now >= self.notify_at {
            let allowed = self.notifications().await?;
            self.notify_at = Instant::now() + allowed.max(self.set.poll);
        }
        Ok(())
    }

    /// Log the failure when it is a new one, and wait longer each time.
    fn failed(&mut self, trouble: Trouble) {
        if self.health.tell(trouble.kind()) {
            self.handle.log(&trouble.line());
        }
        let wait = match trouble {
            Trouble::RateLimit(Some(wait)) => wait.max(self.set.backoff),
            _ => self.set.backoff * 2u32.pow(self.health.fails.min(BACKOFF_STEPS)),
        };
        self.health.fails += 1;
        let until = Instant::now() + wait;
        self.search_at = self.search_at.max(until);
        self.notify_at = self.notify_at.max(until);
    }

    async fn gh(&self, args: &[&str]) -> Result<crate::gh::Output, Trouble> {
        let cwd = self.set.state.parent().unwrap_or(Path::new("."));
        match crate::gh::run(&self.set.gh, cwd, args, None).await {
            Ok(out) => Ok(out),
            Err(crate::gh::Error::NotInstalled) => Err(Trouble::Missing),
            Err(crate::gh::Error::Failed(why)) => Err(Trouble::Other(why)),
        }
    }

    /// What `gh args` printed, as `T`.
    async fn json<T: serde::de::DeserializeOwned>(&self, args: &[&str]) -> Result<T, Trouble> {
        let out = self.gh(args).await?;
        if !out.ok {
            return Err(classify(&out));
        }
        serde_json::from_str(&out.stdout).map_err(|e| {
            Trouble::Other(format!(
                "teer can't read what `gh {}` printed: {e}",
                args[0]
            ))
        })
    }

    /// The login of the user.
    async fn me(&mut self) -> Result<String, Trouble> {
        if let Some(me) = &self.me {
            return Ok(me.clone());
        }
        let user: Login = self.json(&["api", "user"]).await?;
        if user.login.is_empty() {
            return Err(Trouble::Other("gh named no user".into()));
        }
        self.me = Some(user.login.clone());
        Ok(user.login)
    }

    /// The pull request at `url`; `None` when gh can't read this one
    /// (the next search tries again).
    async fn detail(&mut self, url: &str) -> Result<Option<Detail>, Trouble> {
        match (self.json(&["pr", "view", url, "--json", DETAIL_FIELDS])).await {
            Ok(detail) => Ok(Some(detail)),
            Err(Trouble::Other(why)) => {
                if self.health.tell("pull request") {
                    let name = super::reviews::pr_name(url);
                    self.handle
                        .log(&format!("github: can't read {name}: {why}"));
                }
                Ok(None)
            }
            Err(trouble) => Err(trouble),
        }
    }

    async fn found(&self, whose: &str) -> Result<Vec<Found>, Trouble> {
        let limit = PAGE.to_string();
        let args = [
            "search",
            "prs",
            whose,
            "--state=open",
            "--json",
            "url,updatedAt,title,body",
            "--limit",
            &limit,
        ];
        self.json(&args).await
    }

    /// Read the open pull requests: those that wait for the user's
    /// review, and the user's own.
    async fn search(&mut self) -> Result<(), Trouble> {
        let me = self.me().await?;
        let requested = self.found("--review-requested=@me").await?;
        let mine = self.found("--author=@me").await?;
        // Before the events: an item that arrives has its title at once.
        let named: Vec<(String, String, String)> = (requested.iter().chain(&mine))
            .map(|f| (f.url.clone(), f.title.clone(), f.body.clone()))
            .collect();
        self.handle.name_prs(&named);

        // A request that is gone (reviewed, taken back) can come again
        // at the same head: that is a new request.
        if requested.len() < PAGE {
            let waits: BTreeSet<&str> = requested.iter().map(|f| f.url.as_str()).collect();
            for (url, known) in &mut self.seen.prs {
                if known.listed && !waits.contains(url.as_str()) {
                    known.listed = false;
                    known.head = None;
                }
            }
        }
        for found in &requested {
            let known = self.known(&found.url);
            known.listed = true;
            if known.head.is_some() && known.updated.as_deref() == Some(&found.updated_at) {
                continue;
            }
            if let Some(detail) = self.detail(&found.url).await? {
                self.requested(&found.url, &detail).await;
                self.known(&found.url).updated = Some(found.updated_at.clone());
            }
        }
        for found in &mine {
            if self.known(&found.url).updated.as_deref() == Some(&found.updated_at) {
                continue;
            }
            if let Some(detail) = self.detail(&found.url).await? {
                self.received(&found.url, &detail, &me).await;
                self.known(&found.url).updated = Some(found.updated_at.clone());
            }
        }
        self.seen.baseline = true;
        let old = Utc::now() - chrono::Duration::days(FORGET_DAYS);
        self.seen.prs.retain(|_, known| known.seen > old);
        self.save();
        Ok(())
    }

    /// Poll the notifications once. The wait GitHub asks for before the
    /// next poll.
    async fn notifications(&mut self) -> Result<Duration, Trouble> {
        let since = self.seen.since.clone().unwrap_or_default();
        let path = format!("notifications?all=true&per_page={PAGE}&since={since}");
        let unchanged =
            (self.seen.last_modified.as_ref()).map(|at| format!("If-Modified-Since: {at}"));
        let mut args = vec!["api", "-i", path.as_str()];
        if let Some(header) = &unchanged {
            args.extend(["-H", header.as_str()]);
        }
        let out = self.gh(&args).await?;
        // gh ends with an error on 304, and still prints the answer.
        let Some(answer) = Answer::parse(&out.stdout) else {
            return Err(match out.ok {
                true => Trouble::Other("teer can't read what `gh api` printed".into()),
                false => classify(&out),
            });
        };
        let allowed = Duration::from_secs(answer.seconds("x-poll-interval").unwrap_or(0));
        match answer.status {
            200 => {}
            304 => return Ok(allowed),
            401 => return Err(Trouble::Login),
            status => {
                let limit = answer.rate_limit();
                return Err(limit.unwrap_or(Trouble::Other(format!("HTTP {status}"))));
            }
        }
        let threads: Vec<Value> = serde_json::from_str(&answer.body)
            .map_err(|e| Trouble::Other(format!("teer can't read the notifications: {e}")))?;
        let me = self.me().await?;
        let mut newest = since;
        for thread in &threads {
            if let Some(at) = thread["updated_at"].as_str()
                && at > newest.as_str()
            {
                newest = at.to_string();
            }
            let Some((reason, url)) = thread_pr(thread) else {
                continue;
            };
            let about_mine = matches!(
                reason.as_str(),
                "comment" | "author" | "mention" | "state_change"
            );
            if reason != "review_requested" && !about_mine {
                continue;
            }
            let Some(detail) = self.detail(&url).await? else {
                continue;
            };
            if reason == "review_requested" {
                // The reason stays on the thread after the review is done.
                if detail.asks(&me) {
                    self.requested(&url, &detail).await;
                }
            } else if detail.by(&me) {
                self.received(&url, &detail, &me).await;
            }
        }
        // Only now: a poll that failed half way reads the same again.
        self.seen.since = Some(newest);
        if let Some(at) = answer.header("last-modified") {
            self.seen.last_modified = Some(at.to_string());
        }
        self.save();
        Ok(allowed)
    }

    /// What is known of the pull request at `url`, seen now.
    fn known(&mut self, url: &str) -> &mut Known {
        let known = (self.seen.prs.entry(url.to_string())).or_insert_with(Known::new);
        known.seen = Utc::now();
        known
    }

    /// A review of this pull request is asked of the user: tell it once
    /// per head commit.
    async fn requested(&mut self, url: &str, detail: &Detail) {
        if !detail.open() {
            return;
        }
        let known = self.known(url);
        if known.head.as_deref() == Some(&detail.head_ref_oid) {
            return;
        }
        known.head = Some(detail.head_ref_oid.clone());
        self.emit(url, true).await;
    }

    /// The user's pull request: tell each new review of someone else once.
    async fn received(&mut self, url: &str, detail: &Detail, me: &str) {
        if !detail.open() {
            return;
        }
        let latest = detail.latest_review(me).map(str::to_string);
        let known = self.known(url);
        if latest.is_none() || known.review == latest {
            return;
        }
        known.review = latest;
        if self.seen.baseline {
            self.emit(url, false).await;
        }
    }

    /// Send the event, with the clone of the repository when the inbox
    /// has one, and save that it was sent.
    async fn emit(&mut self, url: &str, requested: bool) {
        let mut repos: Vec<PathBuf> = (self.handle.items().into_iter())
            .filter_map(|item| match item.key {
                ItemKey::Change { repo, .. } => Some(repo),
                ItemKey::Pr { .. } => None,
            })
            .collect();
        repos.sort();
        repos.dedup();
        let pr = url.to_string();
        let found = tokio::task::spawn_blocking(move || clone_for(&pr, &repos)).await;
        let (pr, repo) = (url.to_string(), found.unwrap_or(None));
        let event = match requested {
            true => Event::ReviewRequested { pr, repo },
            false => Event::ReviewReceived { pr, repo },
        };
        if let Err(e) = self.handle.emit(event).await {
            self.handle.log(&format!("github: {e:#}"));
        }
        self.save();
    }

    fn save(&mut self) {
        let saved = serde_json::to_vec_pretty(&self.seen)
            .map_err(anyhow::Error::from)
            .and_then(|bytes| crate::review::store::write_atomic(&self.set.state, &bytes));
        if let Err(e) = saved
            && self.health.tell("save")
        {
            let path = self.set.state.display();
            self.handle
                .log(&format!("github: can't save {path}: {e:#}"));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn detail(json: &str) -> Detail {
        serde_json::from_str(json).unwrap()
    }

    #[test]
    fn an_answer_has_its_status_headers_and_body() {
        let out = "HTTP/2.0 200 OK\r\nLast-Modified: Fri, 04 Dec 2026 10:00:00 GMT\r\nX-Poll-Interval: 60\r\n\r\n[{\"a\": 1}]\n";
        let a = Answer::parse(out).unwrap();
        assert_eq!(a.status, 200);
        assert_eq!(a.seconds("x-poll-interval"), Some(60));
        assert_eq!(
            a.header("last-modified"),
            Some("Fri, 04 Dec 2026 10:00:00 GMT")
        );
        assert_eq!(a.body, "[{\"a\": 1}]\n");
        assert_eq!(a.rate_limit(), None);

        let a = Answer::parse("HTTP/2.0 304 Not Modified\nX-Poll-Interval: 120\n\n").unwrap();
        assert_eq!((a.status, a.body.as_str()), (304, ""));
        assert_eq!(a.seconds("x-poll-interval"), Some(120));
        assert_eq!(Answer::parse("gh: no such host\n"), None);
        assert_eq!(Answer::parse(""), None);
    }

    #[test]
    fn a_spent_rate_limit_says_how_long_to_wait() {
        let a = Answer::parse("HTTP/2.0 429 Too Many Requests\nRetry-After: 30\n\n{}").unwrap();
        let wait = Some(Duration::from_secs(30));
        assert_eq!(a.rate_limit(), Some(Trouble::RateLimit(wait)));
        let a = Answer::parse("HTTP/2.0 403 Forbidden\nX-RateLimit-Remaining: 0\n\n{}").unwrap();
        assert_eq!(a.rate_limit(), Some(Trouble::RateLimit(None)));
        let reset = Utc::now().timestamp() + 100_000;
        let out = format!(
            "HTTP/2.0 403 Forbidden\nX-RateLimit-Remaining: 0\nX-RateLimit-Reset: {reset}\n\n{{}}"
        );
        let wait = Some(LIMIT_WAIT_MAX);
        assert_eq!(
            Answer::parse(&out).unwrap().rate_limit(),
            Some(Trouble::RateLimit(wait)),
            "never longer than an hour"
        );
        // Forbidden for another reason is no rate limit.
        let a = Answer::parse("HTTP/2.0 403 Forbidden\nX-RateLimit-Remaining: 12\n\n{}").unwrap();
        assert_eq!(a.rate_limit(), None);
    }

    #[test]
    fn a_failed_gh_run_has_a_kind() {
        let out = |code, stderr: &str| crate::gh::Output {
            ok: false,
            code: Some(code),
            stdout: String::new(),
            stderr: stderr.to_string(),
        };
        assert_eq!(classify(&out(4, "")), Trouble::Login);
        let login = "To get started with GitHub CLI, please run:  gh auth login\n";
        assert_eq!(classify(&out(1, login)), Trouble::Login);
        let limit = "gh: API rate limit exceeded for user ID 1.\n";
        assert_eq!(classify(&out(1, limit)), Trouble::RateLimit(None));
        let net = "\nerror connecting to api.github.com\ncheck your internet connection\n";
        assert_eq!(
            classify(&out(1, net)),
            Trouble::Other("error connecting to api.github.com".into())
        );
    }

    #[test]
    fn a_notification_names_its_pull_request() {
        let thread = |kind: &str, url: &str| {
            serde_json::json!({
                "reason": "review_requested",
                "updated_at": "2026-12-04T10:00:00Z",
                "subject": {"type": kind, "url": url},
                "repository": {"html_url": "https://github.com/acme/shop"},
            })
        };
        let pull = "https://api.github.com/repos/acme/shop/pulls/7";
        assert_eq!(
            thread_pr(&thread("PullRequest", pull)),
            Some((
                "review_requested".into(),
                "https://github.com/acme/shop/pull/7".into()
            ))
        );
        let issue = "https://api.github.com/repos/acme/shop/issues/7";
        assert_eq!(thread_pr(&thread("Issue", issue)), None);
        assert_eq!(thread_pr(&thread("PullRequest", "")), None);
        assert_eq!(thread_pr(&serde_json::json!({})), None);
    }

    #[test]
    fn the_latest_review_is_the_newest_of_someone_else() {
        let d = detail(
            r#"{"state":"OPEN","headRefOid":"abc","author":{"login":"Me"},
            "reviews":[
              {"id":"R1","author":{"login":"bob"},"state":"COMMENTED","submittedAt":"2026-12-01T10:00:00Z"},
              {"id":"R3","author":{"login":"me"},"state":"COMMENTED","submittedAt":"2026-12-03T10:00:00Z"},
              {"id":"R2","author":{"login":"eve"},"state":"APPROVED","submittedAt":"2026-12-02T10:00:00Z"},
              {"id":"R4","author":{"login":"eve"},"state":"PENDING","submittedAt":null}
            ],
            "reviewRequests":[{"__typename":"User","login":"bob"},{"__typename":"Team","name":"core"}]}"#,
        );
        assert!(d.open() && d.by("me"));
        assert_eq!(d.latest_review("me"), Some("R2"));
        assert_eq!(d.latest_review("eve"), Some("R3"));
        assert!(d.asks("BOB"));
        assert!(d.asks("me"), "a team is asked: it can be the user's");

        let d = detail(r#"{"state":"MERGED","headRefOid":"abc","author":null}"#);
        assert!(!d.open() && !d.by("me") && !d.asks("me"));
        assert_eq!(d.latest_review("me"), None);
    }

    #[test]
    fn a_failure_of_one_kind_is_told_once() {
        let mut h = Health::default();
        assert!(h.tell("other"));
        assert!(!h.tell("other"));
        assert!(h.tell("login"), "another kind");
        assert!(!h.tell("login") && !h.tell("other"));
        // It worked in between: still not again within the hour.
        h.worked = Some(Instant::now());
        assert!(!h.tell("login"));
    }

    #[test]
    fn gh_is_installed_when_the_file_or_the_name_on_the_path_is_there() {
        let dir = tempfile::tempdir().unwrap();
        let gh = dir.path().join("gh");
        assert!(!installed(gh.as_os_str()));
        std::fs::write(&gh, "").unwrap();
        assert!(installed(gh.as_os_str()));
        assert!(!installed(OsStr::new("teer-no-such-program")));
        assert!(installed(OsStr::new("git")));
    }

    #[test]
    fn the_clone_is_the_repository_whose_remote_is_the_pull_requests() {
        let dir = tempfile::tempdir().unwrap();
        let repo = |name: &str, origin: &str| {
            let path = dir.path().join(name);
            std::fs::create_dir(&path).unwrap();
            for args in [&["init", "-q"][..], &["remote", "add", "origin", origin]] {
                let ok = std::process::Command::new("git")
                    .args(args)
                    .current_dir(&path)
                    .status()
                    .unwrap();
                assert!(ok.success());
            }
            path
        };
        let other = repo("other", "https://github.com/acme/other.git");
        let shop = repo("shop", "git@github.com:acme/shop.git");
        let repos = [other, shop.clone()];
        let url = "https://github.com/acme/shop/pull/7";
        assert_eq!(clone_for(url, &repos), Some(shop));
        assert_eq!(
            clone_for("https://github.com/acme/none/pull/7", &repos),
            None
        );
        assert_eq!(clone_for("not a url", &repos), None);
    }

    #[test]
    fn the_state_file_reads_back_and_a_broken_one_is_a_new_start() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("github.json");
        assert_eq!(Seen::load(&path), Seen::default());
        let mut seen = Seen {
            baseline: true,
            since: Some("2026-12-04T10:00:00Z".into()),
            ..Default::default()
        };
        let mut known = Known::new();
        known.head = Some("abc".into());
        (seen.prs).insert("https://github.com/acme/shop/pull/7".into(), known);
        std::fs::write(&path, serde_json::to_vec(&seen).unwrap()).unwrap();
        assert_eq!(Seen::load(&path), seen);
        std::fs::write(&path, "{ not json").unwrap();
        assert_eq!(Seen::load(&path), Seen::default());
    }
}
