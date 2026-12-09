//! What tells the user without a window: the one-line status for a tmux
//! or shell status line (`teer status`), and one desktop notification
//! when a turn comes to them ([`super::Change::Turn`]). Nothing else
//! notifies.
//!
//! The rules against noise:
//! - an item whose units are all routine or accepted never notifies;
//! - turns that come within a quiet window make one notification
//!   (`3 items wait for you`);
//! - an item notifies once per [`Timing::repeat`], however often its turn
//!   comes back in that time;
//! - an item a client opened in the window, or whose turn went out again
//!   (the fix loop sent it), does not notify;
//! - `TEER_NO_NOTIFY=1` turns all of it off.
//!
//! The server has no terminal, so the notification goes through a
//! program of the desktop: `osascript` on macOS, `notify-send` elsewhere.
//! With neither, there is none. The text comes from repositories and
//! GitHub: it is cleaned ([`Note::new`]) and only ever passed as
//! arguments, never through a shell or inside a script.

use std::collections::HashMap;
use std::ffi::OsStr;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use tokio::sync::broadcast::error::RecvError;
use tokio::time::Instant;

use super::{Change, ServerHandle};
use crate::proto::{Counts, Item, ItemKey, ItemKind, Turn};

/// Set to anything but `0`: the server notifies nothing.
pub const NO_NOTIFY: &str = "TEER_NO_NOTIFY";

/// The title of each notification.
pub const TITLE: &str = "teer";

/// The longest subtitle and text, in characters.
const SUBTITLE_MAX: usize = 60;
const TEXT_MAX: usize = 120;

/// One notification: where (`subtitle`, may be empty) and what (`text`).
/// Both are clean: one line, no control characters, cut to a length.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Note {
    pub subtitle: String,
    pub text: String,
}

impl Note {
    pub fn new(subtitle: &str, text: &str) -> Note {
        Note {
            subtitle: clean(subtitle, SUBTITLE_MAX),
            text: clean(text, TEXT_MAX),
        }
    }
}

/// `s` as one line of at most `max` characters: control characters and
/// line breaks become spaces, characters that turn the text direction
/// go, runs of spaces are one, and a cut ends in `…`.
fn clean(s: &str, max: usize) -> String {
    let turns = |c: char| matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}');
    let spaced: String = (s.chars().filter(|&c| !turns(c)))
        .map(|c| match c {
            '\u{2028}' | '\u{2029}' => ' ',
            c if c.is_control() => ' ',
            c => c,
        })
        .collect();
    let line = spaced.split_whitespace().collect::<Vec<_>>().join(" ");
    if line.chars().count() <= max {
        return line;
    }
    let cut: String = line.chars().take(max.saturating_sub(1)).collect();
    format!("{}…", cut.trim_end())
}

/// Shows a [`Note`] to the user. The server's is [`System`]; tests give
/// one that records.
pub trait Notifier: Send + Sync + 'static {
    fn notify(&self, note: &Note) -> Result<()>;
}

/// How long the notifications wait.
#[derive(Debug, Clone, Copy)]
pub struct Timing {
    /// Turns that come this soon after each other make one notification
    /// (the wait is at most four times this).
    pub quiet: Duration,
    /// An item that notified does not notify again for this long.
    pub repeat: Duration,
}

impl Default for Timing {
    fn default() -> Timing {
        Timing {
            quiet: Duration::from_secs(4),
            repeat: Duration::from_secs(120),
        }
    }
}

/// Is `value`, what [`NO_NOTIFY`] is set to, a "no notifications"?
pub fn muted(value: Option<&OsStr>) -> bool {
    value.is_some_and(|v| !v.is_empty() && v != "0")
}

/// Start notifying. Called once when the server starts; the task ends
/// with [`ServerHandle::stopped`].
pub fn spawn(handle: ServerHandle) {
    // A unit test's server never reaches the desktop.
    if cfg!(test) || muted(std::env::var_os(NO_NOTIFY).as_deref()) {
        return;
    }
    let Some(system) = System::find() else {
        handle.log("no notification program: a turn shows in `teer status` only");
        return;
    };
    watch(handle, Arc::new(system), Timing::default());
}

/// Notify through `notifier` of each turn that comes to the user from
/// now on, until the server stops.
pub fn watch(
    handle: ServerHandle,
    notifier: Arc<dyn Notifier>,
    timing: Timing,
) -> tokio::task::JoinHandle<()> {
    let changes = handle.subscribe();
    tokio::spawn(run(handle, changes, notifier, timing))
}

/// The turns that wait for one notification.
struct Window {
    items: Vec<String>,
    /// When it closes, and when at the latest.
    due: Instant,
    last: Instant,
}

async fn run(
    handle: ServerHandle,
    mut changes: tokio::sync::broadcast::Receiver<Change>,
    notifier: Arc<dyn Notifier>,
    timing: Timing,
) {
    let mut window: Option<Window> = None;
    // When each item notified last.
    let mut told: HashMap<String, Instant> = HashMap::new();
    loop {
        let due = window.as_ref().map(|w| w.due);
        let closes = async {
            match due {
                Some(at) => tokio::time::sleep_until(at).await,
                None => std::future::pending().await,
            }
        };
        tokio::select! {
            _ = handle.stopped() => return,
            change = changes.recv() => match change {
                Ok(Change::Turn(id)) => {
                    let now = Instant::now();
                    let w = window.get_or_insert_with(|| Window {
                        items: Vec::new(),
                        due: now,
                        last: now + timing.quiet * 4,
                    });
                    w.due = (now + timing.quiet).min(w.last);
                    if !w.items.contains(&id) {
                        w.items.push(id);
                    }
                }
                // The user looks at it, or it is gone: nothing to tell.
                Ok(Change::Opened(id) | Change::Removed(id)) => {
                    if let Some(w) = &mut window {
                        w.items.retain(|i| *i != id);
                    }
                }
                // A turn missed while behind still shows in `teer status`.
                Ok(_) | Err(RecvError::Lagged(_)) => {}
                Err(RecvError::Closed) => return,
            },
            _ = closes => {
                let now = Instant::now();
                told.retain(|_, at| now.duration_since(*at) < timing.repeat);
                let items: Vec<Item> = (window.take().into_iter())
                    .flat_map(|w| w.items)
                    .filter(|id| !told.contains_key(id))
                    .filter_map(|id| handle.item(&id))
                    .collect();
                let Some((note, ids)) = note_for(&items) else {
                    continue;
                };
                told.extend(ids.into_iter().map(|id| (id, now)));
                handle.log(&format!("notified: {} | {}", note.subtitle, note.text));
                let notifier = notifier.clone();
                let shown = tokio::task::spawn_blocking(move || notifier.notify(&note)).await;
                if let Ok(Err(e)) = shown {
                    handle.log(&format!("couldn't notify: {e:#}"));
                }
            }
        }
    }
}

/// Is a turn on `item` worth a notification? Not when nothing but
/// routine or accepted units wait in it. A fix the user waits for always
/// is, and so is a pull request that has no review yet.
fn worth(item: &Item) -> bool {
    let waits = item.counts.close + item.counts.look > 0;
    item.turn == Turn::Yours
        && match item.kind {
            ItemKind::FixReturned => true,
            ItemKind::ReviewRequested | ItemKind::ReviewReceived => waits || item.counts.units == 0,
            ItemKind::AgentWork => waits,
        }
}

/// The one notification for the items whose turn came, and the ids of
/// the items it tells of. `None` when none is worth one.
pub fn note_for(items: &[Item]) -> Option<(Note, Vec<String>)> {
    let items: Vec<&Item> = items.iter().filter(|i| worth(i)).collect();
    let note = match items.as_slice() {
        [] => return None,
        [item] => Note::new(&place(item), &words(item)),
        many => {
            let mut places: Vec<String> = Vec::new();
            for p in many.iter().map(|i| place(i)) {
                if !places.contains(&p) {
                    places.push(p);
                }
            }
            Note::new(
                &places.join(", "),
                &format!("{} items wait for you", many.len()),
            )
        }
    };
    Some((note, items.iter().map(|i| i.id.clone()).collect()))
}

/// Where the item is: `repository · branch`, or `owner/repo#7`.
fn place(item: &Item) -> String {
    match (&item.pr, &item.key) {
        (Some(pr), _) => format!("{}/{}#{}", pr.owner, pr.repo, pr.number),
        (
            None,
            ItemKey::Pr {
                owner,
                repo,
                number,
                ..
            },
        ) => format!("{owner}/{repo}#{number}"),
        (None, ItemKey::Change { repo, .. }) => {
            let name = repo.file_name().unwrap_or(repo.as_os_str());
            let name = name.to_string_lossy();
            match &item.branch {
                Some(branch) => format!("{name} · {branch}"),
                None => name.into_owned(),
            }
        }
    }
}

/// `2 close look · 5 worth a look`: the units that wait above routine.
fn waiting(counts: &Counts) -> Option<String> {
    let parts: Vec<String> = [(counts.close, "close look"), (counts.look, "worth a look")]
        .iter()
        .filter(|(n, _)| *n > 0)
        .map(|(n, what)| format!("{n} {what}"))
        .collect();
    (!parts.is_empty()).then(|| parts.join(" · "))
}

/// What waits in the item, in one line.
fn words(item: &Item) -> String {
    match item.kind {
        ItemKind::FixReturned => {
            format!("fixed by the agent: {} · check the fix", item.fix_rounds)
        }
        ItemKind::ReviewRequested | ItemKind::ReviewReceived => {
            format!("{}: {}", item.kind.words(), item.title)
        }
        ItemKind::AgentWork => waiting(&item.counts).unwrap_or_default(),
    }
}

/// A program of the desktop that shows a notification.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tool {
    /// macOS: `osascript` runs `display notification`.
    Osascript,
    /// The freedesktop notification service, through `notify-send`.
    NotifySend,
}

/// The AppleScript that shows its three arguments. The text never is
/// part of the script.
const SCRIPT: [&str; 3] = [
    "on run argv",
    "display notification (item 3 of argv) with title (item 1 of argv) subtitle (item 2 of argv)",
    "end run",
];

impl Tool {
    /// This system's.
    pub fn here() -> Tool {
        if cfg!(target_os = "macos") {
            Tool::Osascript
        } else {
            Tool::NotifySend
        }
    }

    pub fn program(self) -> &'static str {
        match self {
            Tool::Osascript => "osascript",
            Tool::NotifySend => "notify-send",
        }
    }

    /// The arguments that show `note`. Each text is one argument.
    pub fn args(self, note: &Note) -> Vec<String> {
        match self {
            // The title comes first: after it, `osascript` reads no
            // options, so a text that starts with `-` is text.
            Tool::Osascript => (SCRIPT.iter().flat_map(|line| ["-e", line]))
                .chain([TITLE, &note.subtitle, &note.text])
                .map(str::to_string)
                .collect(),
            Tool::NotifySend => {
                let summary = match note.subtitle.as_str() {
                    "" => TITLE.to_string(),
                    place => format!("{TITLE} · {place}"),
                };
                // The body may be read as markup.
                let body = (note.text.replace('&', "&amp;"))
                    .replace('<', "&lt;")
                    .replace('>', "&gt;");
                vec!["--app-name=teer".into(), "--".into(), summary, body]
            }
        }
    }
}

/// The notifier of the server: runs this system's [`Tool`].
#[derive(Debug, Clone)]
pub struct System {
    pub tool: Tool,
    pub program: PathBuf,
}

impl System {
    /// The tool on `PATH`; `None` when it is not installed.
    pub fn find() -> Option<System> {
        System::find_in(&std::env::var_os("PATH")?)
    }

    /// The tool in the folders of `path` (as `PATH` lists them).
    pub fn find_in(path: &OsStr) -> Option<System> {
        let tool = Tool::here();
        let program = std::env::split_paths(path)
            .filter(|dir| dir.is_absolute())
            .map(|dir| dir.join(tool.program()))
            .find(|p| p.is_file())?;
        Some(System { tool, program })
    }
}

impl Notifier for System {
    fn notify(&self, note: &Note) -> Result<()> {
        let status = Command::new(&self.program)
            .args(self.tool.args(note))
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .with_context(|| format!("can't run {}", self.program.display()))?;
        if !status.success() {
            bail!("{} failed: {status}", self.program.display());
        }
        Ok(())
    }
}

/// The inbox in one line, for a status line: how many items wait for the
/// user, how many of those need a close look, and how many are a fix
/// that came back (`3 · 1 close · 1 fixed`). `None` when none waits.
///
/// Scripts read this: the first number is always the count of items, a
/// part is left out when its number is 0, and the parts keep this order.
pub fn status_line(items: &[Item]) -> Option<String> {
    let yours = || items.iter().filter(|i| i.turn == Turn::Yours);
    let total = yours().count();
    if total == 0 {
        return None;
    }
    let close = yours().filter(|i| i.counts.close > 0).count();
    let fixed = yours().filter(|i| i.kind == ItemKind::FixReturned).count();
    let mut line = total.to_string();
    for (n, what) in [(close, "close"), (fixed, "fixed")] {
        if n > 0 {
            line.push_str(&format!(" · {n} {what}"));
        }
    }
    Some(line)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clean_makes_one_short_line() {
        assert_eq!(clean("a\nb\r\n\tc\u{0}d\u{1b}[31m", 80), "a b c d [31m");
        assert_eq!(clean("  two   spaces  ", 80), "two spaces");
        assert_eq!(clean("left\u{202e}right\u{2028}next", 80), "leftright next");
        assert_eq!(clean("abcdef", 4), "abc…");
        assert_eq!(clean("ab cdef", 4), "ab…");
        assert_eq!(clean("äöüß", 4), "äöüß", "characters, not bytes");
    }

    #[test]
    fn only_a_set_value_mutes() {
        assert!(muted(Some(OsStr::new("1"))) && muted(Some(OsStr::new("true"))));
        assert!(!muted(None) && !muted(Some(OsStr::new(""))) && !muted(Some(OsStr::new("0"))));
    }

    #[test]
    fn notify_send_gets_no_markup() {
        let note = Note::new("r · <b>", "review requested: <i>a & b</i>");
        assert_eq!(
            Tool::NotifySend.args(&note),
            [
                "--app-name=teer",
                "--",
                "teer · r · <b>",
                "review requested: &lt;i&gt;a &amp; b&lt;/i&gt;"
            ]
        );
        assert_eq!(Tool::NotifySend.args(&Note::new("", "x"))[2], "teer");
    }
}
