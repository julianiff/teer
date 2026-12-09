//! The fix rounds in the session (see [`crate::flow`]): `<space>M` sends
//! what is flagged to the reviewer's agent, teer waits for its changes,
//! and the re-run says on each row how it went.
//!
//! | Where | `<space>M` sends |
//! | --- | --- |
//! | the tree or the pane | every flagged unit that is listed |
//! | a visual selection | the flagged units of its rows |
//!
//! Each unit goes with what teer found on it, the reviewer's note
//! and its proposed change. They go to an agent session
//! running in the repository (the picker of `s`); with none running, to
//! the agent CLI.
//! After `flow.max_rounds` rounds nothing more is sent. On a pull request
//! nothing is sent: `:w` posts the review.

use super::app::{App, Effect, Overlay};
use crate::config::Provider;
use crate::keymap::Action;
use crate::review::model::Decision;
use crate::severity::Severity;

/// How a unit that went to the agent stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum FixState {
    /// The agent has it: teer waits for the changes.
    WithAgent,
    /// The agent changed it: the reviewer checks the fix.
    Check,
    /// The agent left it as it was.
    NotFixed,
}

impl FixState {
    /// What a row says after its name.
    pub fn words(self) -> &'static str {
        match self {
            FixState::WithAgent => "with your agent",
            FixState::Check => "check the fix",
            FixState::NotFixed => "not fixed",
        }
    }
}

/// The severity bar over the queue: each setting with how many units it
/// lists, the flagged units and whether only they are listed, and the fix
/// round.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SeverityBar {
    pub setting: Severity,
    /// Units listed with `all`, `medium+` and `high`: the units accepted
    /// for you not counted.
    pub counts: [usize; 3],
    /// Flagged units at the severity listed: what `zf` lists.
    pub flagged: usize,
    /// Only they are listed (`zf`).
    pub flagged_only: bool,
    /// Units with a proposed change that waits, at the severity listed:
    /// what `zc` lists.
    pub proposed: usize,
    /// Only they are listed (`zc`).
    pub proposed_only: bool,
    /// Fix rounds so far, and the most there are.
    pub round: u32,
    pub max_rounds: u32,
}

/// Flagged units on their way to the agent, until they are known to have
/// arrived.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Outgoing {
    pub text: String,
    pub units: Vec<String>,
}

/// `1 flagged unit`, `3 flagged units`.
pub(crate) fn flagged(n: usize) -> String {
    format!("{n} flagged unit{}", if n == 1 { "" } else { "s" })
}

impl App {
    /// The severity bar as data.
    pub fn severity_bar(&self) -> SeverityBar {
        let mut counts = [0usize; 3];
        for i in (0..self.review.units.len()).filter(|&i| !self.review.units[i].auto_accepted()) {
            let s = self.severity_of(i);
            counts[0] += 1;
            counts[1] += usize::from(s >= Severity::Medium);
            counts[2] += usize::from(s >= Severity::High);
        }
        SeverityBar {
            setting: self.severity,
            counts,
            flagged: self.flagged_listed().len(),
            flagged_only: self.flagged_only,
            proposed: self.proposed_listed(),
            proposed_only: self.proposed_only,
            round: self.review.flow.round,
            max_rounds: self.cfg.flow.max_rounds,
        }
    }

    /// How unit `id` stands with the agent, if it went out last round.
    pub fn fix_state(&self, id: &str) -> Option<FixState> {
        let flow = &self.review.flow;
        let has = |ids: &[String]| ids.iter().any(|x| x == id);
        if flow.fixing {
            return has(&flow.sent).then_some(FixState::WithAgent);
        }
        let open = self
            .review
            .unit(id)
            .is_some_and(|u| u.decision != Decision::Accepted);
        if !open {
            None
        } else if has(&flow.not_fixed) {
            Some(FixState::NotFixed)
        } else if has(&flow.fixed) {
            Some(FixState::Check)
        } else {
            None
        }
    }

    /// The flagged units that are listed, in the list's order (indexes
    /// into `review.units`).
    pub fn flagged_listed(&self) -> Vec<usize> {
        (self.order.iter().copied())
            .filter(|&i| self.review.units[i].decision == Decision::Investigate)
            .collect()
    }

    /// How many units with a proposed change that waits `zc` lists: those
    /// the severity lists, the units accepted for you with `za` only.
    pub fn proposed_listed(&self) -> usize {
        let units = &self.review.units;
        (0..units.len())
            .filter(|&i| self.show_auto || !units[i].auto_accepted())
            .filter(|&i| self.severity.lists(self.severity_of(i)))
            .filter(|&i| super::fix::awaits_answer(&units[i]))
            .count()
    }

    /// What the queue says in place of its rows while only the units with
    /// a proposed change are listed and there is none.
    pub fn nothing_proposed_line(&self) -> String {
        format!(
            "No proposed change waits: {} asks for one on a unit. {} lists every unit again.",
            self.keys.label(Action::ToolFix),
            self.keys.label(Action::ToggleProposed)
        )
    }

    /// What the queue says in place of its rows while only the flagged
    /// units are listed and there is none: that, and the key that lists
    /// every unit again.
    pub fn nothing_flagged_line(&self) -> String {
        let all = self.keys.label(Action::ToggleFlagged);
        let below = (self.review.units.iter())
            .filter(|u| u.decision == Decision::Investigate)
            .count();
        if below > 0 {
            format!(
                "Nothing flagged at severity {}: {} below it. {} lists more, {all} every unit again.",
                self.severity.setting(),
                flagged(below),
                self.keys.label(Action::ToggleSeverity)
            )
        } else {
            format!(
                "Nothing is flagged: {} flags a unit. {all} lists every unit again.",
                self.keys.label(Action::DecideFlag)
            )
        }
    }

    /// What the severity bar says while something is flagged: the key that
    /// sends it, and how much. `None` where nothing would go out.
    pub fn fix_line(&self) -> Option<String> {
        if self.review.pr.is_some() || self.review.flow.fixing {
            return None;
        }
        let n = self.flagged_listed().len();
        if n == 0 {
            return None;
        }
        let key = self.keys.label(Action::SendFlagged);
        let max = self.cfg.flow.max_rounds;
        Some(if self.review.flow.round >= max {
            format!("{max} fix rounds are done: {} left to you", flagged(n))
        } else {
            format!("{key} sends {} to your agent", flagged(n))
        })
    }

    /// How many flagged units `<space>M` sends right now:
    /// the listed ones. None on a pull request, while the agent has a
    /// round, and after the last round.
    pub fn flagged_to_send(&self) -> usize {
        let flow = &self.review.flow;
        if self.review.pr.is_some() || flow.fixing || flow.round >= self.cfg.flow.max_rounds {
            return 0;
        }
        self.flagged_listed().len()
    }

    /// `<space>M`: send what is flagged (see the module's table).
    pub(crate) fn send_flagged(&mut self) -> Vec<Effect> {
        let key = self.keys.label(Action::SendFlagged);
        if self.review.pr.is_some() {
            self.status = format!(
                "On a pull request nothing goes to your agent: {} posts the review.",
                self.keys.label(Action::FinishOpen)
            );
            return Vec::new();
        }
        let max = self.cfg.flow.max_rounds;
        if self.review.flow.round >= max {
            self.status =
                format!("{max} fix rounds are done (flow.max_rounds): what is flagged is yours.");
            return Vec::new();
        }
        let mut effects = Vec::new();
        let picked: Vec<usize> = if let Some(rows) = self.visual_rows() {
            self.visual = None;
            (self.units_of_rows(rows).into_iter())
                .map(|p| self.order[p])
                .filter(|&i| self.review.units[i].decision == Decision::Investigate)
                .collect()
        } else {
            self.flagged_listed()
        };
        if picked.is_empty() {
            let flag = self.keys.label(Action::DecideFlag);
            let below = (self.review.units.iter().enumerate())
                .filter(|(i, u)| {
                    u.decision == Decision::Investigate
                        && !self.severity.lists(self.severity_of(*i))
                })
                .count();
            self.status = if below > 0 {
                format!(
                    "Nothing flagged at severity {}: {} below it ({} lists more).",
                    self.severity.setting(),
                    flagged(below),
                    self.keys.label(Action::ToggleSeverity)
                )
            } else {
                format!("Nothing is flagged: {flag} flags what your agent must fix, then {key}.")
            };
            return effects;
        }
        let found: Vec<_> = picked
            .iter()
            .map(|&i| (&self.review.units[i], self.levels[i].reasons.clone()))
            .collect();
        let out = Outgoing {
            text: crate::notes::findings_prompt(&self.review, &found, self.review.flow.round + 1),
            units: picked
                .iter()
                .map(|&i| self.review.units[i].id.clone())
                .collect(),
        };
        self.overlay = Overlay::None;
        let text = out.text.clone();
        self.flow_out = Some(out);
        self.status = "Looking for your agent session…".into();
        effects.push(Effect::ListSessions {
            text,
            what: "what is flagged".into(),
        });
        effects
    }

    /// Is `text` the flagged units on their way out?
    pub(crate) fn is_flow_text(&self, text: &str) -> bool {
        self.flow_out.as_ref().is_some_and(|o| o.text == text)
    }

    /// No agent session runs here: the flagged units go to the agent CLI.
    /// Its exit re-runs the review
    /// ([`App::agent_returned`]).
    pub(crate) fn flagged_to_cli(&mut self, text: String) -> Vec<Effect> {
        let cli = self.cfg.provider();
        let session = (self.review.agent_session.as_ref())
            .filter(|s| !s.is_fresh() && cli == Provider::Claude);
        let cwd = session.map_or(self.review.repo_root.clone(), |s| s.cwd.clone());
        let resume = session.map(|s| s.id.clone());
        self.round_out();
        vec![
            Effect::Save,
            Effect::OpenAgent {
                cli,
                cwd,
                prompt: text,
                resume,
            },
        ]
    }

    /// What was on its way out reached the agent (or the clipboard): a
    /// round began, and the server is told. How many units it has.
    pub(crate) fn round_out(&mut self) -> usize {
        let Some(out) = self.flow_out.take() else {
            return 0;
        };
        let flow = &mut self.review.flow;
        flow.round += 1;
        flow.fixing = true;
        flow.not_fixed.clear();
        flow.fixed.clear();
        let n = out.units.len();
        flow.sent = out.units;
        self.ask_server(super::link::Ask::Send);
        n
    }

    /// A re-run is in, `self.changed` says what it changed: a fix round
    /// ends. What went out and came back as it was is not fixed. What the
    /// status line adds.
    pub(crate) fn flow_reran(&mut self) -> Option<String> {
        if !self.review.flow.fixing {
            return None;
        }
        let flow = &mut self.review.flow;
        flow.fixing = false;
        let (fixed, not_fixed): (Vec<String>, Vec<String>) = (flow.sent.iter())
            .filter(|&id| self.review.units.iter().any(|u| &u.id == id))
            .cloned()
            .partition(|id| self.changed.contains(id));
        let round = self.review.flow.round;
        let line = match (fixed.len(), not_fixed.len()) {
            (0, 0) => format!("Round {round}: what you sent left the review."),
            (f, 0) => format!("Round {round}: {f} changed, check the fix."),
            (0, n) => format!("Round {round}: {n} not fixed."),
            (f, n) => format!("Round {round}: {f} changed, {n} not fixed."),
        };
        self.review.flow.fixed = fixed;
        self.review.flow.not_fixed = not_fixed;
        Some(line)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::keymap::parse_keys;

    fn app() -> App {
        crate::session::app::tests::app(3)
    }

    fn press(a: &mut App, keys: &str) -> Vec<Effect> {
        let mut out = Vec::new();
        for k in parse_keys(keys).unwrap() {
            out.extend(a.on_key(k));
        }
        out
    }

    fn flag(a: &mut App, ids: &[&str]) {
        for id in ids {
            a.review.unit_mut(id).unwrap().decision = Decision::Investigate;
        }
    }

    fn target() -> crate::send::Target {
        crate::send::Target {
            agent: crate::send::Agent::ClaudeCode,
            id: "s1".into(),
            name: "macos-41".into(),
            cwd: "/repo".into(),
            status: "idle".into(),
            active_at: 0,
            socket: None,
        }
    }

    fn sent_text(e: &[Effect]) -> String {
        match e {
            [Effect::ListSessions { text, what }] => {
                assert_eq!(what, "what is flagged");
                text.clone()
            }
            _ => panic!("{e:?}"),
        }
    }

    #[test]
    fn the_key_sends_what_is_flagged_and_nothing_else() {
        let mut a = app();
        // Nothing flagged: nothing goes out, and the status says how.
        let e = press(&mut a, "<space>M");
        assert!(e.is_empty(), "{e:?}");
        assert_eq!(
            a.status,
            "Nothing is flagged: f flags what your agent must fix, then ␣M."
        );
        assert_eq!(a.fix_line(), None);
        flag(&mut a, &["u0", "u2"]);
        assert_eq!(
            a.fix_line().as_deref(),
            Some("␣M sends 2 flagged units to your agent")
        );
        let text = sent_text(&press(&mut a, "<space>M"));
        assert!(
            text.contains("# Review findings\n\n2 findings on"),
            "{text}"
        );
        assert!(text.contains("`s0`") && text.contains("`s2`"), "{text}");
        assert!(!text.contains("`s1`"), "{text}");
        // Nothing counts as sent until it is.
        assert_eq!(a.review.flow.round, 0);
        assert!(!a.review.flow.fixing);
    }

    #[test]
    fn in_the_pane_the_key_sends_what_the_bar_says_it_sends() {
        let mut a = app();
        flag(&mut a, &["u0", "u2"]);
        // The focus in the pane, on a unit that isn't flagged.
        press(&mut a, "l]]");
        assert!(a.in_pane());
        let id = a.selected_id().unwrap();
        assert_eq!(id, "u1");
        assert_eq!(
            a.fix_line().as_deref(),
            Some("␣M sends 2 flagged units to your agent")
        );
        let text = sent_text(&press(&mut a, "<space>M"));
        assert!(text.contains("2 findings on"), "{text}");
        assert!(text.contains("`s0`") && text.contains("`s2`"), "{text}");
        // The unit under the cursor is not flagged by it, and not sent.
        assert!(!text.contains("`s1`"), "{text}");
        assert_eq!(a.review.unit(&id).unwrap().decision, Decision::Pending);
    }

    #[test]
    fn what_reaches_a_session_starts_a_round_and_teer_waits() {
        let mut a = app();
        flag(&mut a, &["u0", "u1"]);
        let text = sent_text(&press(&mut a, "<space>M"));
        let e = a.sent(&target(), text, Ok(()));
        assert_eq!(e, vec![Effect::Save]);
        assert_eq!(a.review.flow.round, 1);
        assert!(a.review.flow.fixing);
        assert!(a.waiting.is_some() && a.flow_out.is_none());
        assert_eq!(a.fix_state("u0"), Some(FixState::WithAgent));
        assert_eq!(a.fix_state("u2"), None);
        assert_eq!(a.fix_line(), None);
        // Another message sent later is no round.
        a.waiting = None;
        a.sent(&target(), "advice".into(), Ok(()));
        assert_eq!(a.review.flow.round, 1);
        assert!(a.waiting.is_none());
    }

    #[test]
    fn with_no_session_running_it_goes_to_the_agent_cli() {
        let mut a = app();
        flag(&mut a, &["u0"]);
        let text = sent_text(&press(&mut a, "<space>M"));
        let e = a.sessions_found(
            Vec::new(),
            crate::send::PiState::NotFound,
            text.clone(),
            "what is flagged".into(),
        );
        assert!(
            matches!(e.as_slice(), [Effect::Save, Effect::OpenAgent { prompt, .. }] if *prompt == text),
            "{e:?}"
        );
        assert_eq!(a.review.flow.round, 1);
        assert!(a.review.flow.fixing);
    }

    #[test]
    fn a_rerun_ends_the_round_and_each_unit_says_how_it_went() {
        let mut a = app();
        flag(&mut a, &["u1"]);
        a.review.flow.fixing = true;
        a.review.flow.round = 1;
        a.review.flow.sent = vec!["u0".into(), "u1".into(), "gone".into()];
        a.changed = ["u0".to_string()].into_iter().collect();
        assert_eq!(
            a.flow_reran().as_deref(),
            Some("Round 1: 1 changed, 1 not fixed.")
        );
        assert!(!a.review.flow.fixing);
        assert_eq!(a.fix_state("u0"), Some(FixState::Check));
        assert_eq!(a.fix_state("u1"), Some(FixState::NotFixed));
        assert_eq!(a.fix_state("u2"), None);
        // Accepted: it is closed.
        a.review.unit_mut("u0").unwrap().decision = Decision::Accepted;
        assert_eq!(a.fix_state("u0"), None);
        // Outside a round a re-run says nothing about one.
        assert_eq!(a.flow_reran(), None);
    }

    #[test]
    fn after_the_last_round_nothing_more_is_sent() {
        let mut a = app();
        flag(&mut a, &["u0"]);
        a.review.flow.round = a.cfg.flow.max_rounds;
        let e = press(&mut a, "<space>M");
        assert!(e.is_empty(), "{e:?}");
        assert!(
            a.status.starts_with("3 fix rounds are done"),
            "{}",
            a.status
        );
        assert_eq!(
            a.fix_line().as_deref(),
            Some("3 fix rounds are done: 1 flagged unit left to you")
        );
    }

    #[test]
    fn on_a_pull_request_nothing_is_sent() {
        let mut a = app();
        flag(&mut a, &["u0"]);
        a.review.pr = Some(Default::default());
        let e = press(&mut a, "<space>M");
        assert!(e.is_empty(), "{e:?}");
        assert!(a.status.starts_with("On a pull request"), "{}", a.status);
        assert_eq!(a.fix_line(), None);
    }

    #[test]
    fn the_bar_counts_what_each_severity_lists() {
        let mut a = app();
        a.review.units[1].status = crate::review::model::UnitStatus::Removed;
        a.review.units[1].callers = vec!["caller".into()];
        a.rebuild_order();
        let bar = a.severity_bar();
        assert_eq!(bar.counts, [3, 1, 1]);
        assert_eq!((bar.round, bar.max_rounds), (0, 3));
        assert_eq!((bar.flagged, bar.flagged_only), (0, false));
        // What is flagged below the severity stays where it is.
        flag(&mut a, &["u0"]);
        a.set_severity(Severity::High);
        press(&mut a, "<space>M");
        assert!(a.flow_out.is_none());
        assert_eq!(
            a.status,
            "Nothing flagged at severity high: 1 flagged unit below it (zp lists more)."
        );
        // The bar counts the flagged units that are listed.
        assert_eq!(a.severity_bar().flagged, 0);
        a.set_severity(Severity::Low);
        assert_eq!(a.severity_bar().flagged, 1);
        press(&mut a, "zf");
        let bar = a.severity_bar();
        assert_eq!((bar.flagged, bar.flagged_only), (1, true));
    }

    #[test]
    fn with_only_the_flagged_listed_and_none_the_queue_says_so() {
        let mut a = app();
        press(&mut a, "zf");
        assert_eq!(
            a.nothing_flagged_line(),
            "Nothing is flagged: f flags a unit. zf lists every unit again."
        );
        flag(&mut a, &["u0"]);
        a.set_severity(Severity::High);
        assert!(a.order.is_empty());
        assert_eq!(
            a.nothing_flagged_line(),
            "Nothing flagged at severity high: 1 flagged unit below it. zp lists more, zf every \
unit again."
        );
    }
}
