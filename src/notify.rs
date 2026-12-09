//! `teer notify`: what an agent's hook runs when the agent stops (Claude
//! Code's Stop hook, the Codex notify program, the pi extension). It
//! tells the server, starting it when none runs, and the server makes or
//! updates the item of that change.
//!
//! Where the stop was comes from the flags, else from what the agent
//! hands over: Claude Code writes JSON to the hook's stdin (`cwd`,
//! `session_id`), Codex gives its notify program one JSON argument
//! (`cwd`, `thread-id`), teer's pi extension passes flags.
//!
//! It is a hook, so it never breaks its agent: it prints nothing, exits
//! 0 whatever happens (outside a repository, nothing changed, no server),
//! and returns in well under a second: a copy of itself, detached, talks
//! to the server, and the hook leaves it behind when a large change
//! takes longer to read.
//! `TEER_DEBUG` makes it say on stderr what went wrong.
//!
//! With `--wait` on Claude Code it waits that long for the server's
//! check of the stop instead. When the loop without a human
//! (`server::fixloop`) starts a round in that time, it prints the Stop
//! hook's answer that makes the same session go on and fix the finding:
//! `{"decision":"block","reason":…}`. The server never gives the same
//! finding on the same code twice and stops after `[loop] max_rounds`,
//! so a session whose `stop_hook_active` is set is not held for ever.
//! An agent with no such channel gets the finding through its session.

use std::io::{IsTerminal, Read};
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use serde_json::Value;

use crate::client::{Blocking, Endpoint};
use crate::proto::{ClientKind, Event, Turn, Via};
use crate::server::fixloop::HOOK_AGENT;

/// The agents that have a hook.
pub const AGENTS: [&str; 3] = ["claude", "codex", "pi"];

/// Set for the detached copy: it talks to the server itself.
const SENDS: &str = "TEER_NOTIFY_SENDS";

/// How long stdin may take to give the hook's JSON: Claude Code writes
/// it at once, and a pipe nobody writes to must not hold the hook.
const STDIN_WAIT: Duration = Duration::from_millis(300);

/// The most the hook's JSON may be.
const STDIN_CAP: u64 = 1024 * 1024;

/// How long the hook stays for its detached copy: a small change is in
/// the inbox when the hook returns, a large one soon after.
const STAY: Duration = Duration::from_millis(600);

/// How long past `--wait` the server's answer may take to arrive.
const GRACE: Duration = Duration::from_secs(2);

/// What `teer notify` was given.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Notify {
    /// One of [`AGENTS`].
    pub agent: String,
    /// Where the agent worked; else what the agent's JSON says, else the
    /// current directory.
    pub cwd: Option<PathBuf>,
    /// The agent's session, to send a fix back to; else what the agent's
    /// JSON says.
    pub session: Option<String>,
    /// Seconds to wait for a finding to give back to the agent.
    pub wait: Option<u64>,
    /// The JSON an agent hands its notify program as an argument (Codex).
    pub payload: Option<String>,
}

/// Tell the server at `ep` that the agent stopped. Never an error: a
/// hook that fails breaks its agent.
pub fn run(ep: &Endpoint, n: Notify) -> Result<()> {
    if let Err(e) = notify(ep, n) {
        debug(&format!("{e:#}"));
    }
    Ok(())
}

fn debug(msg: &str) {
    if std::env::var_os("TEER_DEBUG").is_some() {
        eprintln!("teer notify: {msg}");
    }
}

/// The JSON object on stdin, when something is piped in and it comes in
/// time.
fn stdin_json() -> Option<Value> {
    if std::io::stdin().is_terminal() {
        return None;
    }
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let mut text = String::new();
        let _ = std::io::stdin().take(STDIN_CAP).read_to_string(&mut text);
        let _ = tx.send(text);
    });
    object(&rx.recv_timeout(STDIN_WAIT).ok()?)
}

fn object(text: &str) -> Option<Value> {
    serde_json::from_str::<Value>(text)
        .ok()
        .filter(Value::is_object)
}

/// Where the agent stopped and in which session: the flags first, then
/// the agent's own JSON.
fn stop(n: &Notify, given: Option<&Value>) -> Result<(PathBuf, Option<String>)> {
    let said = |keys: &[&str]| {
        (keys.iter())
            .find_map(|k| given?.get(k)?.as_str())
            .filter(|s| !s.is_empty())
            .map(String::from)
    };
    let cwd = match (n.cwd.clone()).or_else(|| said(&["cwd"]).map(PathBuf::from)) {
        Some(dir) => dir,
        None => std::env::current_dir().context("no current directory")?,
    };
    let session = (n.session.clone()).or_else(|| said(&["session_id", "thread-id"]));
    Ok((cwd, session))
}

fn notify(ep: &Endpoint, n: Notify) -> Result<()> {
    let sends = std::env::var_os(SENDS).is_some();
    let given = match &n.payload {
        Some(json) => object(json),
        None if n.agent == HOOK_AGENT && !sends => stdin_json(),
        None => None,
    };
    let (cwd, session_id) = stop(&n, given.as_ref())?;
    let agent = n.agent;
    if sends {
        // No server is started for a place that is no repository.
        crate::git::repo_root(&cwd)?;
        let event = Event::AgentStopped {
            agent,
            cwd,
            session_id,
        };
        Blocking::connect(ep, ClientKind::Cli)?.emit(event)?;
        return Ok(());
    }
    let wait = n.wait.filter(|&s| s > 0 && agent == HOOK_AGENT);
    let Some(seconds) = wait else {
        return detach(ep, &agent, &cwd, session_id.as_deref());
    };
    crate::git::repo_root(&cwd)?;
    let event = Event::AgentWaits {
        agent,
        cwd,
        session_id,
        seconds,
    };
    // Beside the hook, so a server that hangs can't hold the agent.
    let (tx, rx) = mpsc::channel();
    let ep = ep.clone();
    std::thread::spawn(move || {
        let _ = tx.send(round(&ep, event));
    });
    let answer = rx
        .recv_timeout(Duration::from_secs(seconds) + GRACE)
        .context("the teer server did not answer in time")??;
    if let Some(reason) = answer {
        println!(
            "{}",
            serde_json::json!({"decision": "block", "reason": reason})
        );
    }
    Ok(())
}

/// Report the stop and wait for the server's check: what the agent is to
/// fix, when the loop without a human started a round for this hook.
fn round(ep: &Endpoint, event: Event) -> Result<Option<String>> {
    let mut client = Blocking::connect(ep, ClientKind::Cli)?;
    let Some(id) = client.emit(event)? else {
        return Ok(None);
    };
    let item = client.state().items.iter().find(|i| i.id == id);
    Ok(item.and_then(|item| {
        let auto = item.auto_fix.as_ref()?;
        let mine =
            item.turn == Turn::Theirs && auto.round == item.fix_rounds && auto.via == Via::Hook;
        mine.then(|| auto.text.clone())
    }))
}

/// Start a copy of this command that reports the stop, and stay for it
/// only [`STAY`]: reading a large change takes longer than a hook may.
fn detach(ep: &Endpoint, agent: &str, cwd: &std::path::Path, session: Option<&str>) -> Result<()> {
    let mut copy = std::process::Command::new(&ep.program);
    copy.args(["notify", "--agent", agent, "--cwd"]).arg(cwd);
    if let Some(session) = session {
        copy.args(["--session", session]);
    }
    let stderr = match std::env::var_os("TEER_DEBUG") {
        Some(_) => Stdio::inherit(),
        None => Stdio::null(),
    };
    let mut copy = copy
        .env(SENDS, "1")
        .env("TEER_DATA_DIR", &ep.paths.dir)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(stderr)
        .process_group(0)
        .spawn()
        .with_context(|| format!("can't start {}", ep.program.display()))?;
    let begun = Instant::now();
    while begun.elapsed() < STAY && copy.try_wait()?.is_none() {
        std::thread::sleep(Duration::from_millis(5));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn given(agent: &str) -> Notify {
        Notify {
            agent: agent.into(),
            cwd: None,
            session: None,
            wait: None,
            payload: None,
        }
    }

    #[test]
    fn the_agents_json_names_the_stop_and_the_flags_win() {
        // Claude Code's Stop hook, on stdin.
        let claude = object(
            r#"{"session_id":"s1","transcript_path":"/t.jsonl","cwd":"/work/repo","hook_event_name":"Stop","stop_hook_active":false}"#,
        );
        let (cwd, session) = stop(&given("claude"), claude.as_ref()).unwrap();
        assert_eq!((cwd, session.as_deref()), ("/work/repo".into(), Some("s1")));
        // Codex's notify argument.
        let codex = object(
            r#"{"type":"agent-turn-complete","thread-id":"019a","turn-id":"7","cwd":"/work/x","input-messages":["hi"],"last-assistant-message":"done"}"#,
        );
        let (cwd, session) = stop(&given("codex"), codex.as_ref()).unwrap();
        assert_eq!((cwd, session.as_deref()), ("/work/x".into(), Some("019a")));
        let flags = Notify {
            cwd: Some("/flag".into()),
            session: Some("mine".into()),
            ..given("claude")
        };
        let (cwd, session) = stop(&flags, claude.as_ref()).unwrap();
        assert_eq!((cwd, session.as_deref()), ("/flag".into(), Some("mine")));
        // No JSON: the current directory, no session.
        assert!(object("not json").is_none() && object("[1]").is_none());
        let (cwd, session) = stop(&given("pi"), None).unwrap();
        assert_eq!(cwd, std::env::current_dir().unwrap());
        assert_eq!(session, None);
    }
}
