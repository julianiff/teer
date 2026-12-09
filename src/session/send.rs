//! `s`: send what the ask tile says (an answer, the advice) to an agent
//! session running in this repository, which applies it. Proposed hunks
//! aren't sent: `p`/`P` put them in. See [`crate::send`].
//!
//! The message is plain text: who sends it and about what unit, a line
//! naming what follows, the tile's result, and what to do with it. The
//! picker ([`Overlay::SendTo`]) lists the sessions, the one that wrote the
//! change first chosen; with pi installed but without teer's extension,
//! its last row offers to install it.

use super::app::{App, Effect, Overlay};
use super::names;
use super::tools;
use crate::keymap::{Action, Edit, Key};
use crate::review::model::{Cite, DiveKind, DiveResult, Unit, UnitKind};
use crate::send::{Agent, PiState, Target};
use crate::util::sanitize;

/// Most characters a message holds: past it, the result is cut short.
pub const MESSAGE_MAX: usize = 8000;

/// The message's last line: what the session is to do with it.
pub const CLOSING: &str =
    "Change the code to address this. Keep it small and say what you changed, or why not.";

/// The picker's last row with pi installed but without teer's extension.
pub const PI_ROW: &str = "pi: install teer's extension so pi sessions can be reached";

/// What the picker asks before installing pi's extension.
pub const PI_QUESTION: &str =
    "Install teer's pi extension? pi sessions started from then on can be reached.";

/// What [`App`] keeps for `s` besides the picker itself: the session
/// chosen last (this run only, never saved), whether the picker offers to
/// install pi's extension, and whether it is asking before it does.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct SendState {
    /// The session a result went to last, by agent and id.
    pub last: Option<(Agent, String)>,
    /// The picker's last row installs teer's pi extension.
    pub pi_offer: bool,
    /// The picker asks before installing it.
    pub confirm_pi: bool,
}

/// A tile's result as a message: its text, and what it is ("the advice").
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Message {
    pub text: String,
    pub what: String,
}

/// How long ago `active_at` (ms since the epoch) was at `now` (the same):
/// "just now", "2 min ago", "3 h ago", "4 d ago"; empty when unknown.
pub fn ago(active_at: u64, now: u64) -> String {
    if active_at == 0 {
        return String::new();
    }
    let s = now.saturating_sub(active_at) / 1000;
    match s {
        0..60 => "just now".into(),
        60..3600 => format!("{} min ago", s / 60),
        3600..86_400 => format!("{} h ago", s / 3600),
        _ => format!("{} d ago", s / 86_400),
    }
}

/// Now, in ms since the epoch.
pub fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

/// Text from the review for the message: control characters (escapes
/// among them) go, newlines and tabs stay.
fn plain(s: &str) -> String {
    s.chars()
        .map(|c| if c == '\r' { '\n' } else { c })
        .filter(|&c| c == '\n' || c == '\t' || !c.is_control())
        .collect::<String>()
        .trim()
        .to_string()
}

/// One line of text from the review: control characters and line breaks
/// become spaces.
fn one_line(s: &str) -> String {
    sanitize(s).trim().to_string()
}

/// `src/x.php:41`, `src/x.php:3-9`.
fn cite(c: &Cite) -> String {
    let file = one_line(&c.file.display().to_string());
    if c.end > c.start {
        format!("{file}:{}-{}", c.start, c.end)
    } else {
        format!("{file}:{}", c.start)
    }
}

/// Where `u` is, for the message's first line: `src/x.rs:10-24`, or the
/// file alone (a whole file, or no lines known).
fn unit_place(u: &Unit) -> String {
    let file = one_line(&u.file.display().to_string());
    let range = u.new_range.or(u.old_range);
    match range {
        _ if u.kind == UnitKind::File => file,
        Some(r) if r.end > r.start => format!("{file}:{}-{}", r.start, r.end),
        Some(r) => format!("{file}:{}", r.start),
        None => file,
    }
}

/// `text` cut to at most `max` characters at a line's end, saying so.
fn cut(text: String, max: usize) -> String {
    const CUT: &str = "\n… (cut short: the rest is in teer)";
    if text.chars().count() <= max {
        return text;
    }
    let keep = max.saturating_sub(CUT.chars().count());
    let head: String = text.chars().take(keep).collect();
    let head = match head.rfind('\n') {
        Some(i) if i > 0 => head[..i].to_string(),
        _ => head,
    };
    format!("{}{CUT}", head.trim_end())
}

/// What `kind`'s tile has to send, or that it has nothing (yet).
enum Body {
    /// What it is, the line before it, and the result.
    Some {
        what: &'static str,
        intro: &'static str,
        body: String,
    },
    /// The status line saying there is nothing to send.
    None(String),
}

fn nothing_yet() -> Body {
    Body::None("Ask has nothing to send yet.".into())
}

impl App {
    /// `s`: what the tile in focus says, as a message for an agent; then
    /// the sessions to send it to.
    pub(crate) fn send_to_session(&mut self) -> Vec<Effect> {
        if self.review.pr.is_some() {
            self.status = format!(
                "On a pull request nothing is applied here: {} posts the review.",
                self.keys.label(Action::FinishOpen)
            );
            return Vec::new();
        }
        if !self.ask_focused() {
            self.status = format!(
                "Open the ask tile ({}) to send its result.",
                self.keys.label(Action::AskOpen)
            );
            return Vec::new();
        }
        let Some(u) = self.selected() else {
            return Vec::new();
        };
        match self.tile_message(u) {
            Ok(Message { text, what }) => {
                self.status = "Looking for agent sessions in this repository…".into();
                vec![Effect::ListSessions { text, what }]
            }
            Err(why) => {
                self.status = why;
                Vec::new()
            }
        }
    }

    /// Whether `s` on the ask tile of `u` sends something: there is a
    /// result, and this isn't a pull request.
    pub fn can_send(&self, u: &Unit) -> bool {
        self.review.pr.is_none() && self.tile_message(u).is_ok()
    }

    /// The message the ask tile of `u` makes, or the status line saying
    /// why there is none.
    pub fn tile_message(&self, u: &Unit) -> Result<Message, String> {
        // The last answer of the conversation, else the advice.
        let body = match self.ask_body(u) {
            Body::None(_) => advice_body(u),
            body => body,
        };
        let (what, intro, body) = match body {
            Body::Some { what, intro, body } => (what, intro, body),
            Body::None(why) => return Err(why),
        };
        let head = format!(
            "teer, reviewing {}: {} ({})",
            one_line(&self.review.subject()),
            names::row_name(u),
            unit_place(u)
        );
        // The head, the intro and the closing always go in; the body is cut.
        let fixed = head.chars().count() + intro.chars().count() + CLOSING.chars().count() + 5;
        let body = cut(body, MESSAGE_MAX.saturating_sub(fixed));
        Ok(Message {
            text: format!("{head}\n\n{intro}\n{body}\n\n{CLOSING}"),
            what: what.into(),
        })
    }

    /// The Ask tile: the last answer in the unit's conversation, with its
    /// question and the code it points at.
    fn ask_body(&self, u: &Unit) -> Body {
        let last = self
            .chat_of(&u.id)
            .into_iter()
            .rev()
            .find_map(|n| {
                let q = &self.review.questions[n];
                q.answer.as_ref().map(|a| (q, a))
            })
            .filter(|(_, a)| !a.text.trim().is_empty());
        let Some((q, a)) = last else {
            return nothing_yet();
        };
        let mut body = format!(
            "Question: {}\nAnswer:\n{}",
            one_line(&q.text),
            plain(&a.text)
        );
        if !a.shown.is_empty() {
            body.push_str("\nCode it points at:");
            for s in &a.shown {
                body.push_str(&format!("\n- {} ({})", cite(&s.cite), one_line(&s.why)));
            }
        }
        Body::Some {
            what: "the answer",
            intro: "A question about it, and the agent's answer:",
            body,
        }
    }

    /// The session the picker chooses first: the one that wrote the
    /// change, else the one chosen last, else the first.
    fn default_target(&self, targets: &[Target]) -> usize {
        targets
            .iter()
            .position(|t| self.wrote_change(t))
            .or_else(|| {
                let (agent, id) = self.send.last.as_ref()?;
                targets
                    .iter()
                    .position(|t| t.agent == *agent && t.id == *id)
            })
            .unwrap_or(0)
    }

    /// Is `t` the session that wrote the change: the one the review was
    /// prepared from.
    pub fn wrote_change(&self, t: &Target) -> bool {
        let Some(s) = &self.review.agent_session else {
            return false;
        };
        let agent = match t.agent {
            Agent::ClaudeCode => "claude",
            Agent::Codex => "codex",
            Agent::Pi => "pi",
        };
        !s.id.is_empty() && s.id == t.id && s.agent == agent
    }

    /// The sessions found for `text`: the picker, or why there is none.
    /// `pi` says whether pi sessions could be among them: installed
    /// without teer's extension, the picker's last row installs it.
    pub(crate) fn sessions_found(
        &mut self,
        targets: Vec<Target>,
        pi: PiState,
        text: String,
        what: String,
    ) -> Vec<Effect> {
        let offer = pi == PiState::NoExtension;
        // A fix round's units with no session to take them: the agent
        // CLI gets them, as it gets the notes.
        if targets.is_empty() && self.is_flow_text(&text) {
            return self.flagged_to_cli(text);
        }
        if targets.is_empty() && !offer {
            self.status = format!(
                "No agent session runs in this repository: start one, then {} again.",
                self.keys.label(Action::SendSession)
            );
            return Vec::new();
        }
        // Something else opened meanwhile: it stays.
        if self.overlay != Overlay::None {
            self.status = format!(
                "The sessions came while something else was open: {} again.",
                self.keys.label(Action::SendSession)
            );
            return Vec::new();
        }
        self.status.clear();
        self.send.pi_offer = offer;
        self.send.confirm_pi = false;
        let sel = self.default_target(&targets);
        self.overlay = Overlay::SendTo {
            targets,
            sel,
            text,
            what,
        };
        Vec::new()
    }

    /// The picker's rows: its sessions, then the pi row when it offers
    /// one.
    pub fn send_rows(&self) -> usize {
        match &self.overlay {
            Overlay::SendTo { targets, .. } => targets.len() + usize::from(self.send.pi_offer),
            _ => 0,
        }
    }

    /// Keys of the session picker: `j`/`k` (and the list's other moves)
    /// choose a session, `enter` (or `view.open`) sends to it, or on the
    /// pi row asks before installing pi's extension; `esc`, `h` or `q`
    /// cancel. Asking, `y`/`enter` installs, any other key goes back.
    pub(crate) fn send_key(&mut self, k: Key) -> Vec<Effect> {
        if !matches!(self.overlay, Overlay::SendTo { .. }) {
            return Vec::new();
        }
        if self.send.confirm_pi {
            self.send.confirm_pi = false;
            if self.keys.confirm(k) {
                self.close_picker();
                self.status = "Installing teer's pi extension…".into();
                return vec![Effect::InstallPiExtension];
            }
            return Vec::new();
        }
        let action = match self.keys.edit(k) {
            Edit::Submit => {
                self.keys.reset();
                Some(Action::ViewOpen)
            }
            Edit::Cancel => {
                self.keys.reset();
                Some(Action::ViewBack)
            }
            _ => self.panel_action(k),
        };
        let last = self.send_rows().saturating_sub(1);
        let Overlay::SendTo { sel, .. } = &mut self.overlay else {
            return Vec::new();
        };
        match action {
            Some(Action::MoveDown) => *sel = (*sel + 1).min(last),
            Some(Action::MoveUp) => *sel = sel.saturating_sub(1),
            Some(Action::MoveFirst) => *sel = 0,
            Some(Action::MoveLast) => *sel = last,
            Some(Action::ViewOpen) => return self.send_chosen(),
            Some(Action::ViewBack | Action::ViewClose) => self.close_picker(),
            _ => {}
        }
        Vec::new()
    }

    /// Choose row `i` of the picker (a click).
    pub fn send_select(&mut self, i: usize) {
        let last = self.send_rows().saturating_sub(1);
        if let Overlay::SendTo { sel, .. } = &mut self.overlay {
            *sel = i.min(last);
            self.send.confirm_pi = false;
        }
    }

    /// Send to the session chosen, remembering it; on the pi row, ask
    /// before installing pi's extension.
    fn send_chosen(&mut self) -> Vec<Effect> {
        let Overlay::SendTo {
            targets, sel, text, ..
        } = &self.overlay
        else {
            return Vec::new();
        };
        let Some(t) = targets.get(*sel).cloned() else {
            if self.send.pi_offer {
                self.send.confirm_pi = true;
            }
            return Vec::new();
        };
        let text = text.clone();
        self.send.last = Some((t.agent, t.id.clone()));
        self.close_picker();
        self.status = format!("Sending to {} {}…", t.agent.title(), t.name);
        vec![Effect::SendToSession {
            target: Box::new(t),
            text,
        }]
    }

    fn close_picker(&mut self) {
        self.overlay = Overlay::None;
        self.send.pi_offer = false;
        self.send.confirm_pi = false;
    }

    /// teer's pi extension was written (or not): say so.
    pub(crate) fn pi_installed(
        &mut self,
        result: Result<std::path::PathBuf, String>,
    ) -> Vec<Effect> {
        self.status = match result {
            Ok(p) => format!(
                "Installed {}: pi sessions started from now on can be reached.",
                p.display()
            ),
            Err(e) => format!("teer's pi extension isn't installed: {e}"),
        };
        Vec::new()
    }

    /// `text` went to `target`, or didn't: say so; when it didn't, put it
    /// on the clipboard.
    pub(crate) fn sent(
        &mut self,
        target: &Target,
        text: String,
        result: Result<(), String>,
    ) -> Vec<Effect> {
        // A fix round's units: once out, teer waits for the changes.
        let flow = self.is_flow_text(&text);
        match result {
            Ok(()) => {
                if flow {
                    let n = self.round_out();
                    self.start_waiting(n);
                    return vec![Effect::Save];
                }
                self.status = format!("Sent to {} {}.", target.agent.title(), target.name);
                Vec::new()
            }
            Err(e) => {
                let mut effects = vec![Effect::Copy {
                    text,
                    what: "the message".into(),
                }];
                if flow {
                    let n = self.round_out();
                    self.start_waiting(n);
                    effects.push(Effect::Save);
                }
                self.status = format!("Not sent to {} {}: {e}", target.agent.title(), target.name);
                effects
            }
        }
    }
}

/// The advice tile: the advice and its sources.
fn advice_body(u: &Unit) -> Body {
    let kind = DiveKind::Recommend;
    let Some(r) = answered(u, kind) else {
        return nothing_yet();
    };
    let text = plain(&r.text);
    if text.is_empty() {
        return nothing_yet();
    }
    let mut body = text;
    if !r.sources.is_empty() {
        body.push_str("\nSources:");
        for s in &r.sources {
            body.push_str(&format!("\n- {}", one_line(s)));
        }
    }
    Body::Some {
        what: "the advice",
        intro: "The advice:",
        body,
    }
}

/// `kind`'s answer on `u`, when it came and nothing newer is on its way.
fn answered(u: &Unit, kind: DiveKind) -> Option<&DiveResult> {
    if tools::pending(u, kind) {
        return None;
    }
    u.dive.results.get(&kind)
}
