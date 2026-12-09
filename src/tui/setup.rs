//! The setup screen (`teer setup`, the first start in a terminal, and
//! `<space>s` in a review): what prepares reviews, the fast model, and a
//! test answer from it before the choice is saved; then the agent hooks
//! (`crate::hooks`), shown before any is written. The lists take
//! normal-mode keys from the keymap; the model filter is a text input.

use std::io::IsTerminal;
use std::path::Path;
use std::time::{Duration, Instant};

use anyhow::Result;
use crossterm::event::{Event, EventStream, KeyEvent, KeyEventKind};
use futures::StreamExt;
use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::Modifier;
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use tokio::sync::mpsc::{UnboundedSender, unbounded_channel};
use unicode_width::UnicodeWidthStr;

use super::slim::SPINNER;
use super::theme::Theme;
use crate::config::Config;
use crate::hooks::{Hook, State};
use crate::keymap::{Action, Edit, Key, Keymap, Outcome};
use crate::setup::{Choice, Found, PRESETS, Preset, Tool};
use crate::util::{sanitize, truncate, truncate_pad};

/// A terminal to draw the screen in.
pub fn can_run() -> bool {
    std::io::stdin().is_terminal() && std::io::stdout().is_terminal()
}

/// Where the screen was opened, which says what leaving it does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Opened {
    /// The first start: leaving means "not now".
    First,
    /// `teer setup`: leaving quits.
    Command,
    /// `<space>s` in a review: leaving goes back to it.
    Review,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    Provider,
    Fast,
    Check,
    /// After the choice is saved: the hook of each agent, and what to do
    /// with it.
    Hooks,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Load<T> {
    Waiting,
    Done(T),
    Failed(String),
}

/// What the loop around the screen does next.
#[derive(Debug, Clone, PartialEq)]
pub enum Effect {
    /// List the models of the chosen provider.
    Models,
    /// Ask the fast model for a test answer.
    Check,
    /// Save the choice; the screen goes on to the hooks.
    Save,
    /// Change the hooks as planned ([`Setup::planned`]).
    Hooks,
    /// Out of the hooks step: setup is done, the choice is saved.
    Done,
    /// Back from the first step, or close: "not now", out of `teer setup`,
    /// or back to the review.
    Leave,
    /// ctrl+c: out of teer.
    Quit,
}

/// How the screen ended.
#[derive(Debug)]
pub enum Ended {
    /// The choice, saved: the config as teer reads it now.
    Saved(Box<Config>),
    /// Left without saving.
    Left,
    /// ctrl+c: teer stops.
    Quit,
}

/// Answers from the jobs; the number says which request they answer.
pub enum Reply {
    Found(Vec<bool>),
    Tools(Vec<Tool>),
    Models(u64, Result<Vec<String>, String>),
    Checked(u64, Result<Duration, String>),
    Hooks(Vec<Hook>),
    /// What changing the hooks did, a line per hook, and the hooks as they
    /// are now.
    Changed(Vec<Result<String, String>>, Vec<Hook>),
}

pub struct Setup {
    pub opened: Opened,
    pub step: Step,
    pub cfg: Config,
    /// Whether each preset's CLI is installed; `None` while looking.
    pub found: Option<Vec<bool>>,
    /// What was found of the programs teer runs besides the agent; `None`
    /// while looking.
    pub tools: Option<Vec<Tool>>,
    pub preset: usize,
    pub models: Load<Vec<String>>,
    pub filter: String,
    pub sel: usize,
    pub fast: Option<String>,
    pub check: Load<Duration>,
    /// The hook of each agent; `None` while looking.
    pub hooks: Option<Vec<Hook>>,
    /// Per hook: change it. One that is not installed is added, an
    /// installed one is removed.
    pub plan: Vec<bool>,
    /// The hook the cursor is on.
    pub hook: usize,
    /// What the last change of the hooks did.
    pub changed: Option<Vec<Result<String, String>>>,
    /// Counts requests, so an answer to an older one is dropped.
    pub asked: u64,
    pub started: Instant,
    pub theme: Theme,
    /// The lists move with it; the model filter is a text input
    /// ([`Keymap::edit`]).
    pub keys: Keymap,
    pub tick: u64,
}

/// A row of a model list: the value it picks and a note.
struct Row {
    value: String,
    label: String,
    note: String,
}

impl Setup {
    pub fn new(cfg: Config, opened: Opened, keys: Keymap) -> Setup {
        let preset = Preset::of(&cfg);
        let theme = Theme::new(cfg.theme);
        Setup {
            opened,
            step: Step::Provider,
            cfg,
            found: None,
            tools: None,
            preset,
            models: Load::Waiting,
            filter: String::new(),
            sel: 0,
            fast: None,
            check: Load::Waiting,
            hooks: None,
            plan: Vec::new(),
            hook: 0,
            changed: None,
            asked: 0,
            started: Instant::now(),
            theme,
            keys,
            tick: 0,
        }
    }

    pub fn chosen(&self) -> Preset {
        PRESETS[self.preset]
    }

    /// The steps, in their order.
    pub const STEPS: [Step; 4] = [Step::Provider, Step::Fast, Step::Check, Step::Hooks];

    /// The choice so far.
    pub fn choice(&self) -> Choice {
        Choice {
            provider: self.chosen().provider,
            fast: self.fast.clone().unwrap_or_default(),
        }
    }

    /// The hooks to change: the ones marked in [`Setup::plan`].
    pub fn planned(&self) -> Vec<Hook> {
        let hooks = self.hooks.iter().flatten();
        hooks
            .zip(&self.plan)
            .filter(|(_, change)| **change)
            .map(|(h, _)| h.clone())
            .collect()
    }

    /// The hooks as found: with `add`, each one not installed is marked to
    /// be added.
    fn set_hooks(&mut self, hooks: Vec<Hook>, add: bool) {
        self.plan = hooks
            .iter()
            .map(|h| add && h.state == State::NotInstalled)
            .collect();
        self.hook = self.hook.min(hooks.len().saturating_sub(1));
        self.hooks = Some(hooks);
    }

    /// The fast model the config has now, when the provider stays.
    fn current(&self) -> Option<String> {
        if self.cfg.provider != Some(self.chosen().provider) {
            return None;
        }
        self.cfg.prepare_model.clone()
    }

    fn rows(&self) -> Vec<Row> {
        let p = self.chosen();
        let suggest = p.suggest;
        let current = self.current();
        let mut names: Vec<String> = match &self.models {
            Load::Done(m) => m.clone(),
            _ => Vec::new(),
        };
        names.push("default".into());
        let f = self.filter.trim().to_lowercase();
        let mut rows: Vec<Row> = names
            .into_iter()
            .filter(|n| f.is_empty() || n.to_lowercase().contains(&f))
            .map(|n| {
                let note = if n == "default" {
                    format!("{}'s own model", p.provider.title())
                } else if current.as_deref() == Some(n.as_str()) {
                    "now".into()
                } else if n == suggest {
                    "suggested".into()
                } else {
                    String::new()
                };
                Row {
                    label: n.clone(),
                    value: n,
                    note,
                }
            })
            .collect();
        let typed = self.filter.trim();
        if !typed.is_empty() && !rows.iter().any(|r| r.value == typed) {
            rows.insert(
                0,
                Row {
                    value: typed.into(),
                    label: typed.into(),
                    note: "as typed".into(),
                },
            );
        }
        rows
    }

    /// Move into the model step: start on the model configured now or the
    /// suggestion.
    fn enter_models(&mut self) {
        self.step = Step::Fast;
        self.filter.clear();
        self.select_wanted();
    }

    fn select_wanted(&mut self) {
        let s = self.chosen().suggest;
        let want = self
            .current()
            .or_else(|| (!s.is_empty()).then(|| s.to_string()));
        let rows = self.rows();
        self.sel = want
            .and_then(|w| rows.iter().position(|r| r.value == w))
            .unwrap_or(0);
    }

    pub fn on_key(&mut self, k: KeyEvent) -> Option<Effect> {
        if k.kind == KeyEventKind::Release {
            return None;
        }
        let k = Key::from_event(&k);
        if self.keys.is_interrupt(k) {
            return Some(Effect::Quit);
        }
        match self.step {
            // Lists without text: normal mode.
            Step::Provider | Step::Check | Step::Hooks => match self.keys.feed(k, Instant::now()) {
                Outcome::Run { action, count } => self.on_action(action, count.unwrap_or(1)),
                _ => None,
            },
            // Text: the model filter.
            Step::Fast => {
                let e = self.keys.edit(k);
                self.model_edit(e)
            }
        }
    }

    /// An action on the agents' list or the last step; moves go `count`
    /// rows.
    fn on_action(&mut self, action: Action, count: u32) -> Option<Effect> {
        if self.step == Step::Hooks {
            return self.hooks_action(action, count);
        }
        if self.step == Step::Check {
            match action {
                Action::ViewOpen if !matches!(self.check, Load::Waiting) => {
                    self.step = Step::Hooks;
                    return Some(Effect::Save);
                }
                Action::ViewBack => self.enter_models(),
                Action::ViewClose => return Some(Effect::Leave),
                _ => {}
            }
            return None;
        }
        let n = PRESETS.len();
        let by = count as usize % n;
        match action {
            Action::MoveDown => self.preset = (self.preset + by) % n,
            Action::MoveUp => self.preset = (self.preset + n - by) % n,
            Action::MoveFirst => self.preset = 0,
            Action::MoveLast => self.preset = n - 1,
            Action::ViewBack | Action::ViewClose => return Some(Effect::Leave),
            Action::ViewOpen => {
                self.fast = None;
                self.models = Load::Waiting;
                self.enter_models();
                return Some(Effect::Models);
            }
            _ => {}
        }
        None
    }

    /// An action on the hooks' list: the marked ones are changed only on
    /// [`Action::ViewOpen`]; every other way out changes none.
    fn hooks_action(&mut self, action: Action, count: u32) -> Option<Effect> {
        let n = self.plan.len();
        let state = self.hooks.as_ref().and_then(|h| h.get(self.hook));
        let state = state.map(|h| h.state.clone());
        match action {
            Action::ViewOpen if self.plan.contains(&true) => return Some(Effect::Hooks),
            Action::ViewOpen | Action::ViewBack | Action::ViewClose => return Some(Effect::Done),
            _ if n == 0 => {}
            Action::MoveDown => self.hook = (self.hook + count as usize % n) % n,
            Action::MoveUp => self.hook = (self.hook + n - count as usize % n) % n,
            Action::MoveFirst => self.hook = 0,
            Action::MoveLast => self.hook = n - 1,
            Action::DecideAccept if state == Some(State::NotInstalled) => {
                self.plan[self.hook] ^= true;
            }
            Action::NoteDelete if state == Some(State::Installed) => {
                self.plan[self.hook] ^= true;
            }
            _ => {}
        }
        None
    }

    /// A key in a model step: the filter takes the text, up and down move.
    fn model_edit(&mut self, e: Edit) -> Option<Effect> {
        let rows = self.rows();
        match e {
            Edit::Up => self.sel = self.sel.saturating_sub(1),
            Edit::Down => self.sel = (self.sel + 1).min(rows.len().saturating_sub(1)),
            Edit::Cancel => {
                self.step = Step::Provider;
            }
            Edit::Backspace => {
                self.filter.pop();
                self.sel = 0;
            }
            Edit::ClearLine => {
                self.filter.clear();
                self.sel = 0;
            }
            Edit::Char(c) => {
                self.filter.push(c);
                self.sel = 0;
            }
            Edit::Submit => {
                self.fast = Some(rows.get(self.sel)?.value.clone());
                self.step = Step::Check;
                self.check = Load::Waiting;
                return Some(Effect::Check);
            }
            _ => {}
        }
        None
    }

    pub fn apply(&mut self, r: Reply) {
        match r {
            Reply::Found(f) => self.found = Some(f),
            Reply::Tools(t) => self.tools = Some(t),
            Reply::Hooks(h) => self.set_hooks(h, true),
            Reply::Changed(done, h) => {
                self.changed = Some(done);
                self.set_hooks(h, false);
            }
            Reply::Models(n, m) if n == self.asked => {
                self.models = match m {
                    Ok(list) => Load::Done(list),
                    Err(e) => Load::Failed(e),
                };
                if self.filter.is_empty() {
                    self.select_wanted();
                }
            }
            Reply::Checked(n, c) if n == self.asked => {
                self.check = match c {
                    Ok(d) => Load::Done(d),
                    Err(e) => Load::Failed(e),
                }
            }
            _ => {}
        }
    }
}

pub fn draw(f: &mut Frame, s: &Setup) {
    let t = &s.theme;
    let [header, body, footer] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Min(1),
        Constraint::Length(1),
    ])
    .areas(f.area());
    let steps = Setup::STEPS;
    let n = steps.iter().position(|x| *x == s.step).unwrap_or(0) + 1;
    let right = format!("{n}/{} ", steps.len());
    let left = vec![
        Span::styled(" teer ", t.accent().add_modifier(Modifier::BOLD)),
        Span::styled(" setup", t.muted()),
    ];
    let pad = (header.width as usize).saturating_sub(12 + right.len());
    let mut spans = left;
    spans.push(Span::raw(" ".repeat(pad)));
    spans.push(Span::styled(right, t.muted()));
    f.render_widget(Paragraph::new(Line::from(spans)), header);

    let body = Rect::new(
        body.x + 2.min(body.width),
        body.y + 1.min(body.height),
        body.width.saturating_sub(4),
        body.height.saturating_sub(1),
    );
    let w = body.width as usize;
    let mut lines = Vec::new();
    match s.step {
        Step::Provider => provider_lines(s, w, &mut lines),
        Step::Fast => model_lines(s, w, body.height as usize, &mut lines),
        Step::Check => check_lines(s, w, &mut lines),
        Step::Hooks => hooks_lines(s, w, body.height as usize, &mut lines),
    }
    f.render_widget(Paragraph::new(lines), body);

    let leave = match s.opened {
        Opened::First => "not now",
        Opened::Command => "quit",
        Opened::Review => "back",
    };
    // The lists' keys come from the keymap; the text inputs' are fixed.
    let k = &s.keys;
    let moves = format!("{}/{}", k.label(Action::MoveDown), k.label(Action::MoveUp));
    let buttons: Vec<(String, &str)> = match s.step {
        Step::Provider => vec![
            (k.labels(Action::ViewOpen), "next"),
            (moves, "move"),
            (k.labels(Action::ViewBack), leave),
        ],
        Step::Fast => vec![
            ("⏎".into(), "pick"),
            ("↑/↓".into(), "move"),
            ("esc".into(), "back"),
        ],
        Step::Check => vec![
            (
                k.labels(Action::ViewOpen),
                if matches!(s.check, Load::Failed(_)) {
                    "save anyway"
                } else {
                    "save"
                },
            ),
            (k.labels(Action::ViewBack), "back"),
            (k.label(Action::ViewClose), leave),
        ],
        Step::Hooks => {
            let writes = s.plan.contains(&true);
            let mut b = vec![(
                k.labels(Action::ViewOpen),
                if writes { "write" } else { "done" },
            )];
            let at = s.hooks.as_ref().and_then(|h| h.get(s.hook));
            let marked = s.plan.get(s.hook) == Some(&true);
            match at.map(|h| &h.state) {
                Some(State::NotInstalled) => b.push((
                    k.label(Action::DecideAccept),
                    if marked { "skip" } else { "add" },
                )),
                Some(State::Installed) => b.push((
                    k.label(Action::NoteDelete),
                    if marked { "keep" } else { "remove" },
                )),
                _ => {}
            }
            b.push((moves, "move"));
            if writes {
                b.push((k.labels(Action::ViewBack), "write nothing"));
            }
            b
        }
    };
    let right = match s.step {
        Step::Fast => "type to filter or name a model",
        _ => "",
    };
    let (line, _) = super::ui::footer_line(t, &buttons, right, footer.width as usize);
    f.render_widget(Paragraph::new(line), footer);
}

fn title(s: &Setup, lines: &mut Vec<Line<'static>>, head: &str, sub: &str) {
    let t = &s.theme;
    lines.push(Line::styled(head.to_string(), t.bold()));
    if !sub.is_empty() {
        lines.push(Line::styled(sub.to_string(), t.muted()));
    }
    lines.push(Line::default());
}

fn marker(s: &Setup, selected: bool) -> (Span<'static>, ratatui::style::Style) {
    let t = &s.theme;
    if selected {
        (
            Span::styled("▌ ", t.accent()),
            t.accent().add_modifier(Modifier::BOLD),
        )
    } else {
        (Span::raw("  "), t.text())
    }
}

fn provider_lines(s: &Setup, w: usize, lines: &mut Vec<Line<'static>>) {
    let t = &s.theme;
    let sub = if s.opened == Opened::First {
        "teer asks an agent to describe every change. Pick one; `teer setup` changes it later."
    } else {
        "teer asks an agent to describe every change."
    };
    title(s, lines, "What prepares your reviews?", sub);
    let name_w = PRESETS.iter().map(|p| p.name.len()).max().unwrap_or(0) + 3;
    let looking = (
        SPINNER[(s.tick as usize) % SPINNER.len()].to_string(),
        t.muted(),
    );
    let found: Vec<_> = (0..PRESETS.len())
        .map(|i| match s.found.as_ref().map(|f| f[i]) {
            None => looking.clone(),
            Some(true) => ("found".into(), t.ok()),
            Some(false) => ("not installed".into(), t.muted()),
        })
        .collect();
    let tools: Vec<_> = match &s.tools {
        None => (crate::setup::tool_names(&s.cfg).into_iter())
            .map(|name| (name, looking.clone(), String::new()))
            .collect(),
        Some(tools) => tools.iter().map(|tool| tool_row(s, tool)).collect(),
    };
    let found_w = (found.iter().chain(tools.iter().map(|(_, f, _)| f)))
        .map(|(f, _)| f.width())
        .max()
        .unwrap_or(0)
        .clamp(13, 28)
        + 3;
    let rest = w.saturating_sub(2 + name_w + found_w);
    let row = |gutter, name: &str, style, (found, found_style): (String, _), about: &str| {
        Line::from(vec![
            gutter,
            Span::styled(truncate_pad(name, name_w), style),
            Span::styled(truncate_pad(&sanitize(&found), found_w), found_style),
            Span::styled(truncate(&sanitize(about), rest), t.muted()),
        ])
    };
    for (i, (p, found)) in PRESETS.iter().zip(found).enumerate() {
        let (gutter, style) = marker(s, i == s.preset);
        lines.push(row(gutter, p.name, style, found, p.about()));
    }
    lines.push(Line::default());
    lines.push(Line::styled("Also used", t.bold()));
    for (name, found, about) in tools {
        lines.push(row(Span::raw("  "), &name, t.text(), found, &about));
    }
    lines.push(Line::default());
    lines.push(Line::styled(
        "Next: a fast model describes every change.",
        t.muted(),
    ));
}

/// A program's row: what is found of it, styled, and what it is for.
fn tool_row(s: &Setup, tool: &Tool) -> (String, (String, ratatui::style::Style), String) {
    let t = &s.theme;
    let found = match &tool.found {
        Found::Ready(f) => (f.clone(), t.ok()),
        Found::Broken(f) => (f.clone(), t.bad()),
        Found::Missing(f) if tool.needed => (f.clone(), t.bad()),
        Found::Missing(f) => (f.clone(), t.muted()),
    };
    (tool.name.clone(), found, tool.about.clone())
}

fn model_lines(s: &Setup, w: usize, h: usize, lines: &mut Vec<Line<'static>>) {
    let t = &s.theme;
    let p = s.chosen();
    title(
        s,
        lines,
        "Fast model",
        "Describes every change. Pick a quick, cheap one.",
    );
    let filter = format!("filter  {}▏", s.filter);
    lines.push(Line::styled(filter, t.muted()));
    let rows = s.rows();
    match &s.models {
        Load::Waiting => lines.push(Line::styled(
            format!(
                "{} listing {}'s models…",
                SPINNER[(s.tick as usize) % SPINNER.len()],
                p.name
            ),
            t.muted(),
        )),
        Load::Failed(e) => lines.push(Line::styled(
            truncate(&format!("couldn't list the models: {}", sanitize(e)), w),
            t.bad(),
        )),
        Load::Done(_) => lines.push(Line::default()),
    }
    if rows.is_empty() {
        lines.push(Line::styled("  type a model name", t.muted()));
        return;
    }
    let room = h.saturating_sub(lines.len()).max(1);
    let top = s.sel.saturating_sub(room.saturating_sub(1));
    let label_w = rows
        .iter()
        .map(|r| r.label.len())
        .max()
        .unwrap_or(0)
        .min(w / 2)
        + 3;
    for (i, r) in rows.iter().enumerate().skip(top).take(room) {
        let (gutter, style) = marker(s, i == s.sel);
        lines.push(Line::from(vec![
            gutter,
            Span::styled(truncate_pad(&sanitize(&r.label), label_w), style),
            Span::styled(truncate(&r.note, w.saturating_sub(label_w + 2)), t.muted()),
        ]));
    }
}

fn check_lines(s: &Setup, w: usize, lines: &mut Vec<Line<'static>>) {
    let t = &s.theme;
    let p = s.chosen();
    title(s, lines, "Ready", "");
    let row = |k: &str, v: String| {
        Line::from(vec![
            Span::styled(format!("{k:<14}"), t.muted()),
            Span::styled(truncate(&v, w.saturating_sub(14)), t.text()),
        ])
    };
    lines.push(row("Agent", p.name.into()));
    let fast = s.fast.clone().unwrap_or_default();
    lines.push(row("Fast model", sanitize(&fast)));
    lines.push(Line::default());
    match &s.check {
        Load::Waiting => {
            let secs = s.started.elapsed().as_secs();
            lines.push(Line::styled(
                format!(
                    "{} asking {} for a test answer… {secs}s",
                    SPINNER[(s.tick as usize) % SPINNER.len()],
                    sanitize(&fast)
                ),
                t.muted(),
            ));
        }
        Load::Done(d) => lines.push(Line::styled(
            format!(
                "ok: {} answered in {:.1}s",
                sanitize(&fast),
                d.as_secs_f64()
            ),
            t.ok(),
        )),
        Load::Failed(e) => {
            lines.push(Line::styled("the test answer failed:", t.bad()));
            for l in sanitize(e).chars().collect::<Vec<_>>().chunks(w.max(20)) {
                lines.push(Line::styled(l.iter().collect::<String>(), t.bad()));
            }
        }
    }
    lines.push(Line::default());
    lines.push(Line::styled(
        format!(
            "{} saves it to {}.",
            s.keys.labels(Action::ViewOpen),
            crate::review::store::config_path().display()
        ),
        t.muted(),
    ));
    lines.push(Line::styled("Next: the agent hooks.", t.muted()));
}

/// The hooks step: each agent's hook with its state and what the next
/// write does with it, then the file and the text of the one under the
/// cursor, cut to the `h` rows there are.
fn hooks_lines(s: &Setup, w: usize, h: usize, lines: &mut Vec<Line<'static>>) {
    let t = &s.theme;
    title(
        s,
        lines,
        "Agent hooks",
        "An agent tells teer when it stops. Nothing is written before you say so.",
    );
    let Some(hooks) = &s.hooks else {
        lines.push(Line::styled(
            format!(
                "{} looking for the agents…",
                SPINNER[(s.tick as usize) % SPINNER.len()]
            ),
            t.muted(),
        ));
        return;
    };
    let name_w = hooks.iter().map(|h| h.title().len()).max().unwrap_or(0) + 3;
    for (i, hook) in hooks.iter().enumerate() {
        let (gutter, style) = marker(s, i == s.hook);
        let marked = s.plan.get(i) == Some(&true);
        let (found, does) = match (&hook.state, marked) {
            (State::Installed, false) => (t.ok(), "keep"),
            (State::Installed, true) => (t.ok(), "remove"),
            (State::NotInstalled, false) => (t.text(), "skip"),
            (State::NotInstalled, true) => (t.text(), "add"),
            (State::NotFound, _) => (t.muted(), ""),
            (State::Conflict(_), _) => (t.bad(), "not changed"),
        };
        lines.push(Line::from(vec![
            gutter,
            Span::styled(truncate_pad(hook.title(), name_w), style),
            Span::styled(truncate_pad(hook.state.label(), 16), found),
            Span::styled(does, t.muted()),
        ]));
    }
    lines.push(Line::default());
    if let Some(changed) = &s.changed {
        for done in changed {
            let (text, style) = match done {
                Ok(text) => (text, t.ok()),
                Err(text) => (text, t.bad()),
            };
            lines.push(Line::styled(truncate(&sanitize(text), w), style));
        }
        lines.push(Line::default());
    }
    let Some(hook) = hooks.get(s.hook) else {
        return;
    };
    let detail = hook.detail();
    let detail: Vec<&str> = detail.lines().collect();
    let room = h.saturating_sub(lines.len()).max(1);
    let shown = if detail.len() > room {
        room - 1
    } else {
        detail.len()
    };
    for l in &detail[..shown] {
        // The entry's own lines are indented; what is said of it is not.
        let style = if l.starts_with(' ') {
            t.text()
        } else {
            t.muted()
        };
        lines.push(Line::styled(truncate(&sanitize(l), w), style));
    }
    if shown < detail.len() {
        lines.push(Line::styled(
            format!("… {} more lines", detail.len() - shown),
            t.muted(),
        ));
    }
}

fn start(s: &mut Setup, e: &Effect, tx: &UnboundedSender<Reply>) {
    s.asked += 1;
    let n = s.asked;
    let tx = tx.clone();
    match e {
        Effect::Models => {
            let p = s.chosen();
            let suggest = p.suggest;
            tokio::spawn(async move {
                let r = crate::setup::models(p.provider, suggest)
                    .await
                    .map_err(|e| format!("{e:#}"));
                let _ = tx.send(Reply::Models(n, r));
            });
        }
        Effect::Check => {
            s.started = Instant::now();
            let cfg = s.choice().apply(&s.cfg);
            tokio::spawn(async move {
                let _ = tx.send(Reply::Checked(n, crate::setup::test_answer(cfg).await));
            });
        }
        Effect::Save | Effect::Hooks | Effect::Done | Effect::Leave | Effect::Quit => {}
    }
}

/// Show the screen on a terminal of its own; saving writes the choice into
/// the config at `path`.
pub async fn run(cfg: Config, path: &Path, opened: Opened, keys: Keymap) -> Result<Ended> {
    let mut terminal = ratatui::init();
    super::ACTIVE.store(true, std::sync::atomic::Ordering::SeqCst);
    let ended = run_on(&mut terminal, cfg, path, opened, keys).await;
    super::restore_terminal();
    ended
}

/// Show the screen on `terminal`, which is up already: a review hands its
/// own over for `<space>s`, and takes it back after.
pub async fn run_on(
    terminal: &mut ratatui::DefaultTerminal,
    cfg: Config,
    path: &Path,
    opened: Opened,
    keys: Keymap,
) -> Result<Ended> {
    let mut s = Setup::new(cfg, opened, keys);
    let (tx, mut rx) = unbounded_channel();
    let found = tx.clone();
    tokio::task::spawn_blocking(move || {
        let _ = found.send(Reply::Found(crate::setup::detect()));
    });
    let hooks = tx.clone();
    tokio::task::spawn_blocking(move || {
        let _ = hooks.send(Reply::Hooks(crate::hooks::hooks()));
    });
    let (tools, cfg, keys) = (tx.clone(), s.cfg.clone(), s.keys.clone());
    tokio::spawn(async move {
        let _ = tools.send(Reply::Tools(crate::setup::tools(&cfg, &keys).await));
    });
    let mut events = EventStream::new();
    let mut tick = tokio::time::interval(Duration::from_millis(100));
    loop {
        terminal.draw(|f| draw(f, &s))?;
        tokio::select! {
            ev = events.next() => match ev {
                Some(Ok(Event::Key(k))) => match s.on_key(k) {
                    Some(Effect::Leave) => return Ok(Ended::Left),
                    Some(Effect::Quit) => return Ok(Ended::Quit),
                    Some(Effect::Save) => crate::setup::save(path, &s.cfg, &s.choice())?,
                    Some(Effect::Hooks) => {
                        let done = crate::setup::change_hooks(&s.planned());
                        s.apply(Reply::Changed(done, crate::hooks::hooks()));
                    }
                    Some(Effect::Done) => break,
                    Some(e) => start(&mut s, &e, &tx),
                    None => {}
                },
                Some(Ok(_)) => {}
                Some(Err(e)) => return Err(e.into()),
                None => return Ok(Ended::Quit),
            },
            Some(r) = rx.recv() => s.apply(r),
            _ = tick.tick() => {
                s.tick = s.tick.wrapping_add(1);
                // A key prefix waiting past `timeoutlen` is dropped.
                s.keys.tick(Instant::now());
            }
        }
    }
    Ok(Ended::Saved(Box::new(Config::load(path)?)))
}
