//! The code pane with the focus in it, and its ask tile. `l` on a file
//! moves the focus from the tree into the pane: the move keys scroll the
//! code, `]]` `[[` go from unit to unit, `]c` `[c` from hunk to hunk, and
//! the unit at the top of a scrolled text is the one the keys act on. `K`
//! opens the ask tile on that unit (the advice, `enter` on it, and the
//! conversation); `tab` moves the focus between the code and the tile,
//! `zz` zooms what has it. `h` ends a zoom, then closes the tile, then
//! goes back to the tree. How it looks is the front end's.

use std::cell::{Cell, RefCell};

use super::app::{App, Effect, Overlay, QUESTION_MAX, SCROLL_STEP, typed};
use crate::keymap::{Action, Edit, Key};
use crate::review::history::{MarkChange, Step};
use crate::review::model::DiveKind;

/// The pane's state.
#[derive(Debug, Default)]
pub struct PaneView {
    /// The keys go to the pane, not to the tree. Read it through
    /// [`App::in_pane`]: on a directory the pane is empty.
    pub focus: bool,
    /// The ask tile is open.
    pub ask: bool,
    /// The ask tile has the focus; else the code.
    pub on_ask: bool,
    /// What has the focus fills the screen (`zz`).
    pub zoom: bool,
    /// Keys go into the ask tile's question; else, with a link in focus
    /// (`App::ask.link`), to the links ([`App::ask_links`]); else, with the
    /// ask tile in focus, to the pane as on the code.
    pub typing: bool,
    /// Where each hunk of the code changes starts, in lines of the text,
    /// as last drawn.
    pub hunks: RefCell<Vec<usize>>,
    /// Each unit in the text, by its position in the queue's order, and
    /// the line it starts at, as last drawn.
    pub starts: RefCell<Vec<(usize, usize)>>,
    /// Each finding's box in the text, as last drawn: the unit (by its
    /// position in the queue's order), which of its findings
    /// ([`crate::review::comments::comments`]), and the box's last line.
    pub findings: RefCell<Vec<(usize, usize, usize)>>,
    /// Scroll the text to the change proposed for the selected unit when
    /// it is next drawn (`<space>e`).
    pub reveal_fix: Cell<bool>,
    /// A scroll made the unit at the top the selected one: the text stays
    /// where it is scrolled to.
    pub followed: Cell<bool>,
    /// How far the text can scroll, as last drawn.
    pub text_max: Cell<usize>,
    /// Whether the text was last drawn with the focus in the pane: it has
    /// more lines then.
    pub full: Cell<bool>,
    /// Asked this session whether questions may use the web (Q7).
    pub web_asked: bool,
    /// The question waiting for that answer, by index.
    pub web_question: Option<usize>,
}

impl App {
    /// Is the focus in the pane: `l` moved it there and the cursor is on a
    /// unit.
    pub fn in_pane(&self) -> bool {
        self.pane.focus && self.selected().is_some()
    }

    /// Is the ask tile open, with the focus in the pane?
    pub fn ask_open(&self) -> bool {
        self.in_pane() && self.pane.ask
    }

    /// `l`, `enter` on a file: the focus goes into the pane.
    pub(crate) fn enter_pane(&mut self) {
        if self.selected().is_some() {
            self.pane.focus = true;
        }
    }

    /// Back to the tree: the tile closes and a zoom ends.
    pub fn leave_pane(&mut self) {
        self.close_ask();
        self.pane.focus = false;
    }

    /// The cursor is on a directory or on nothing: a focus left in the
    /// pane goes back to the tree.
    pub(crate) fn settle_focus(&mut self) {
        if self.pane.focus && self.selected().is_none() {
            self.leave_pane();
        }
    }

    /// May a question use the web: the config allows it, it isn't a pull
    /// request, and the reviewer said yes this session.
    pub fn web_allowed(&self) -> bool {
        self.cfg.dive_web && self.review.pr.is_none() && self.dive_web_ok
    }

    /// The next question that could use the web asks first.
    pub fn web_may_ask(&self) -> bool {
        self.cfg.dive_web && self.review.pr.is_none() && !self.dive_web_ok && !self.pane.web_asked
    }

    /// Give the ask tile the focus (or the code); typing stops.
    pub(crate) fn focus_ask(&mut self, on: bool) {
        self.pane.on_ask = on && self.pane.ask;
        self.pane.typing = false;
        self.ask.link = None;
    }

    /// Close the ask tile, the focus back on the code; a zoom ends. The
    /// conversation stays with the unit.
    pub(crate) fn close_ask(&mut self) {
        self.pane.ask = false;
        self.pane.zoom = false;
        self.focus_ask(false);
        self.ask.chat_scroll.set(None);
    }

    /// `K`: the focus in the pane, the ask tile open on the unit under the
    /// cursor, typing, at the end of the conversation.
    pub(crate) fn open_ask(&mut self) {
        if self.selected().is_none() {
            self.status = "Select a file to ask about it.".into();
            return;
        }
        self.enter_pane();
        self.pane.ask = true;
        self.pane.zoom = false;
        self.focus_ask(true);
        self.pane.typing = true;
        self.ask.chat_scroll.set(None);
    }

    /// The selected unit is another one: the ask tile shows that unit's
    /// conversation, from its end.
    pub(crate) fn ask_follows(&mut self) {
        self.ask.chat_scroll.set(None);
        self.ask.link = None;
    }

    /// Is the ask tile in focus, with nothing over it?
    pub(crate) fn ask_focused(&self) -> bool {
        self.ask_open() && self.overlay == Overlay::None && self.pane.on_ask
    }

    /// Whether the ask tile takes the keys: it is in focus, typing or on
    /// its links.
    pub(crate) fn ask_has_keys(&self) -> bool {
        self.ask_focused() && (self.pane.typing || self.ask.link.is_some())
    }

    /// Keys of the ask tile. Typing, a text input ([`Keymap::edit`]):
    /// letters go into the question, `enter` asks it, `ctrl+r` asks the
    /// last again, `tab` (`shift+tab`) moves to the first (last) link,
    /// `↑ ↓` and the page keys scroll, `esc` stops typing (the tile keeps
    /// the focus, and the pane's keys work again). On the links see
    /// [`App::ask_link_key`].
    ///
    /// [`Keymap::edit`]: crate::keymap::Keymap::edit
    pub(crate) fn ask_key(&mut self, k: Key) -> Vec<Effect> {
        if let Some(i) = self.ask.link {
            return self.ask_link_key(i, k);
        }
        let page = self.detail_rows.get().saturating_sub(2).max(1) as isize;
        match self.keys.edit(k) {
            Edit::Cancel => self.pane.typing = false,
            Edit::Submit => return self.ask_send(),
            Edit::Tab => {
                // The newest answer's first link.
                let links = self.ask_links();
                let newest = links.last().map(|(q, _)| *q);
                self.ask.link = links.iter().position(|(q, _)| Some(*q) == newest);
                self.pane.typing = self.ask.link.is_none();
            }
            Edit::BackTab => {
                self.ask.link = self.ask_links().len().checked_sub(1);
                self.pane.typing = self.ask.link.is_none();
            }
            Edit::Down => return self.chat_scroll(SCROLL_STEP),
            Edit::Up => return self.chat_scroll(-SCROLL_STEP),
            Edit::PageDown => return self.chat_scroll(page),
            Edit::PageUp => return self.chat_scroll(-page),
            Edit::Retry => {
                let last = self
                    .selected_id()
                    .and_then(|id| self.chat_of(&id).last().copied());
                if let Some(n) = last {
                    return self.ask_question(n);
                }
            }
            e => {
                typed(&mut self.ask.draft, e, QUESTION_MAX);
            }
        }
        Vec::new()
    }

    /// Keys on the ask tile's links (link `i` in focus), a panel
    /// ([`App::panel_action`]): `tab` and `j` move to the next, `shift+tab`
    /// and `k` to the one before (`tab` past the last, or `shift+tab`
    /// before the first, back to the question; `tab` and `shift+tab` are
    /// the question's own keys, [`Keymap::edit`]), `view.open` follows one
    /// (the cursor goes to a unit, code opens in the editor), `i` or `K`
    /// types again, `h`/`esc`/`q` leave the links (the tile keeps the
    /// focus), `gt` `gT` move to the code and `zz` zooms; the scroll keys
    /// scroll.
    ///
    /// [`Keymap::edit`]: crate::keymap::Keymap::edit
    fn ask_link_key(&mut self, i: usize, k: Key) -> Vec<Effect> {
        let n = self.ask_links().len();
        let last = n.saturating_sub(1);
        let page = self.detail_rows.get().saturating_sub(2).max(1) as isize;
        let typing = |app: &mut App| {
            app.ask.link = None;
            app.pane.typing = true;
        };
        match self.keys.edit(k) {
            Edit::Tab if i + 1 < n => self.ask.link = Some(i + 1),
            Edit::BackTab if i > 0 => self.ask.link = Some(i - 1),
            Edit::Tab | Edit::BackTab => typing(self),
            _ => match self.panel_action(k) {
                Some(Action::MoveDown) => self.ask.link = Some((i + 1).min(last)),
                Some(Action::MoveUp) => self.ask.link = Some(i.saturating_sub(1)),
                Some(Action::NoteEdit | Action::AskOpen) => typing(self),
                Some(Action::MoveFirst) => self.ask.link = Some(0),
                Some(Action::MoveLast) => self.ask.link = Some(last),
                Some(Action::ViewOpen) => return self.follow_ask_link(i),
                Some(Action::ViewBack | Action::ViewClose) => self.ask.link = None,
                Some(Action::MoveNextTile | Action::MovePrevTile) => self.focus_ask(false),
                Some(Action::ToggleZoom) => self.pane.zoom = !self.pane.zoom,
                Some(Action::ScrollPageDown | Action::ScrollHalfDown) => {
                    return self.chat_scroll(page);
                }
                Some(Action::ScrollPageUp | Action::ScrollHalfUp) => {
                    return self.chat_scroll(-page);
                }
                _ => {}
            },
        }
        Vec::new()
    }

    /// Ask what was typed, about the selected unit.
    fn ask_send(&mut self) -> Vec<Effect> {
        // Nothing typed, or a number alone: a question the tile offers.
        if let Some(i) = self.suggestion_typed(&self.ask.draft) {
            self.ask.draft.clear();
            return self.take_suggestion(i);
        }
        let text = std::mem::take(&mut self.ask.draft);
        self.ask_about_unit(text)
    }

    /// Ask `text` about the selected unit, as the reviewer's question. The
    /// first question that could use the web asks first whether it may
    /// (once a session, Q7); the question waits for the answer.
    pub(crate) fn ask_about_unit(&mut self, text: String) -> Vec<Effect> {
        self.ask.chat_scroll.set(None);
        let Some(id) = self.selected_id() else {
            return Vec::new();
        };
        if self.has_agent && self.web_may_ask() {
            let Some(index) = self.add_question(&text, Some(id)) else {
                return Vec::new();
            };
            self.pane.web_asked = true;
            self.pane.web_question = Some(index);
            self.overlay = Overlay::ConfirmWeb;
            return vec![Effect::Save];
        }
        match self.add_question(&text, Some(id)) {
            Some(index) => self.ask_question(index),
            None => Vec::new(),
        }
    }

    /// The answer to the web question, when a question of the ask tile
    /// waits for it: it is asked now, with the web or without.
    pub(crate) fn answer_web(&mut self, yes: bool) -> Option<Vec<Effect>> {
        let index = self.pane.web_question.take()?;
        self.dive_web_ok = yes;
        if !yes {
            self.status = "No web search this session: the agent answers from the code.".into();
        }
        Some(self.ask_question(index))
    }

    /// What the keys do with the focus in the pane, where that is not what
    /// they do on the tree: the move keys scroll, `n` `N` go from pending
    /// unit to pending unit, `tab` moves between the code and the ask
    /// tile, `zz` zooms, `enter` on the ask tile asks, and `h` ends a zoom,
    /// then closes the tile, then goes back to the tree. `None` for the
    /// keys that do the same on both sides.
    pub(crate) fn pane_action(&mut self, a: Action, count: Option<u32>) -> Option<Vec<Effect>> {
        let times = count.unwrap_or(1) as usize;
        Some(match a {
            Action::MoveDown => self.scroll_detail(times as isize),
            Action::MoveUp => self.scroll_detail(-(times as isize)),
            Action::MoveFirst => self.scroll_detail(isize::MIN / 2),
            Action::MoveLast => self.scroll_detail(isize::MAX / 2),
            Action::MoveNextPending | Action::MovePrevPending => {
                let from = self.sel;
                let effects = self.jump_pending(a == Action::MoveNextPending, times);
                self.pane_reveal.set(self.sel != from);
                effects
            }
            Action::MoveNextTile | Action::MovePrevTile => {
                self.focus_ask(!self.pane.on_ask);
                Vec::new()
            }
            Action::ToggleZoom => {
                self.pane.zoom = !self.pane.zoom;
                Vec::new()
            }
            // On the ask tile: the first question it offers is asked; with
            // none, a question is typed.
            Action::ViewOpen if self.pane.on_ask => {
                if self.offers_at_once() {
                    return Some(self.take_suggestion(0));
                }
                self.open_ask();
                Vec::new()
            }
            Action::ViewOpen | Action::VisualStart => Vec::new(),
            Action::ViewBack | Action::ViewClose => {
                if self.pane.zoom {
                    self.pane.zoom = false;
                } else if self.pane.ask {
                    self.close_ask();
                } else {
                    self.leave_pane();
                }
                Vec::new()
            }
            _ => return None,
        })
    }

    /// Scroll what has the focus `by` lines: the ask tile's conversation,
    /// else the code.
    pub fn scroll_detail(&mut self, by: isize) -> Vec<Effect> {
        if self.ask_open() && self.pane.on_ask {
            return self.chat_scroll(by);
        }
        self.scroll_text(by)
    }

    /// Scroll the code `by` lines, no further than the last frame allowed.
    /// When another unit of the file is at its top now, that one is the
    /// selected one.
    pub fn scroll_text(&mut self, by: isize) -> Vec<Effect> {
        let at = self.detail_offset();
        let to = at.saturating_add_signed(by).min(self.pane.text_max.get());
        self.detail_scroll.borrow_mut().1 = to;
        self.follow_top(at)
    }

    /// The text scrolled from line `before`: when another unit of the
    /// file is at its top now, that one is the selected one. The text stays
    /// where it is.
    fn follow_top(&mut self, before: usize) -> Vec<Effect> {
        let top = |line: usize| {
            let starts = self.pane.starts.borrow();
            let at = starts.iter().rev().find(|(_, start)| *start <= line);
            at.map(|&(pos, _)| pos)
        };
        match top(self.detail_offset()) {
            Some(pos)
                if Some(pos) != top(before)
                    && pos != self.sel
                    && pos < self.order.len()
                    && self.dir.is_none() =>
            {
                self.sel = pos;
                self.pane.followed.set(true);
                self.landed()
            }
            _ => Vec::new(),
        }
    }

    /// A click on the ask tile gives it the focus, typing; one on the code
    /// moves the focus there, into the pane.
    pub fn click_pane(&mut self, ask: bool) {
        self.enter_pane();
        self.focus_ask(ask);
        self.pane.typing = self.pane.on_ask;
    }

    /// `]c` (`[c`): scroll the code to the `times`-th hunk below (above)
    /// its top, as far as there are. A hunk the text can't scroll to is
    /// passed over.
    pub(crate) fn jump_hunk(&mut self, forward: bool, times: usize) -> Vec<Effect> {
        let mut stops = self.pane.hunks.borrow().clone();
        if stops.is_empty() {
            self.status = "No hunk to jump to here.".into();
            return Vec::new();
        }
        if !forward {
            stops.reverse();
        }
        let max = self.pane.text_max.get();
        let before = self.detail_offset();
        let mut view = before;
        let mut left = times.max(1);
        let ahead = |r: usize| if forward { r > before } else { r < before };
        for &row in stops.iter().filter(|&&r| ahead(r)) {
            if left == 0 {
                break;
            }
            // A stop counts when it changes what the text shows.
            if row.min(max) == view {
                continue;
            }
            view = row.min(max);
            left -= 1;
        }
        if view == before {
            self.status = if max == 0 {
                "The whole change is on screen."
            } else if forward {
                "No more hunks below."
            } else {
                "No more hunks above."
            }
            .into();
            return Vec::new();
        }
        self.detail_scroll.borrow_mut().1 = view;
        self.follow_top(before)
    }

    /// The findings of the selected unit from the top of the code down,
    /// each as its place in [`comments`] and the last line of its box, as
    /// last drawn; in the order of [`comments`] (the line 0) when its code
    /// isn't drawn with boxes.
    ///
    /// [`comments`]: crate::review::comments::comments
    fn finding_boxes(&self, n: usize) -> Vec<(usize, usize)> {
        let boxes = self.pane.findings.borrow();
        let own: Vec<(usize, usize)> = boxes
            .iter()
            .filter(|(pos, index, _)| *pos == self.sel && *index < n)
            .map(|&(_, index, end)| (index, end))
            .collect();
        if own.len() == n {
            own
        } else {
            (0..n).map(|index| (index, 0)).collect()
        }
    }

    /// Which finding of the selected unit `+` and `-` act on, as its
    /// number from the top of the code (from 0) and its place in
    /// [`comments`]: with a count (`2+`), that box of the unit, counted
    /// from its top; else the first box at the top of the pane or below
    /// it (with every box above the top, the last). `None` when the unit
    /// has no such finding.
    ///
    /// [`comments`]: crate::review::comments::comments
    pub fn finding_at(&self, count: Option<u32>) -> Option<(usize, usize)> {
        let n = self
            .selected()
            .map_or(0, |u| crate::review::comments::comments(u).len());
        let boxes = self.finding_boxes(n);
        let nth = match count {
            Some(c) => (c as usize).checked_sub(1)?,
            None => {
                let top = self.detail_offset();
                let below = boxes.iter().position(|(_, end)| *end >= top);
                below.unwrap_or(n.saturating_sub(1))
            }
        };
        boxes.get(nth).map(|&(index, _)| (nth, index))
    }

    /// `+` (`-`): mark the finding [`App::finding_at`] names as useful
    /// (not useful); on one that has this mark, take it off. The status
    /// line says which finding it was, and how to mark another.
    pub(crate) fn mark_finding(&mut self, useful: bool, count: Option<u32>) -> Vec<Effect> {
        let Some(u) = self.selected() else {
            self.status = "Select a file to mark a finding in it.".into();
            return Vec::new();
        };
        let found = crate::review::comments::comments(u);
        let n = found.len();
        if n == 0 {
            self.status = "No finding on this unit to mark.".into();
            return Vec::new();
        }
        let Some((nth, at)) = self.finding_at(count) else {
            self.status = format!(
                "This unit has {n} finding{}.",
                if n == 1 { "" } else { "s" }
            );
            return Vec::new();
        };
        let c = &found[at];
        let id = u.id.clone();
        let mark = (c.useful != Some(useful)).then_some(useful);
        match self.link.as_ref().and_then(|l| l.finding(u, c)) {
            // The server marks it, and writes the line in the log of
            // marks: here the mark shows at once, as a step `u` takes back.
            Some(finding) => {
                let step = Step {
                    marks: vec![MarkChange {
                        id: id.clone(),
                        finding: c.key.clone(),
                        before: c.useful,
                        after: mark,
                    }],
                    ..Default::default()
                };
                if let Some(u) = self.review.unit_mut(&id) {
                    super::link::put_mark(u, &c.key, mark);
                }
                self.review.history.record(step);
                self.ask_server(super::link::Ask::Useful {
                    unit: id.clone(),
                    finding,
                    useful: mark,
                });
            }
            None => {
                if !self.review.mark_useful(&id, at, mark) {
                    return Vec::new();
                }
            }
        }
        let did = match mark {
            Some(true) => "Marked useful",
            Some(false) => "Marked not useful",
            None => "Mark taken off",
        };
        let words = crate::util::truncate(c.text.first().map_or("", String::as_str), 40);
        self.status = if n > 1 {
            // How to mark one of the others: its number from the top.
            let other = if nth == 0 { 2 } else { 1 };
            let key = self.keys.label(if useful {
                Action::MarkUseful
            } else {
                Action::MarkNotUseful
            });
            format!(
                "{did}: {words} (finding {} of {n}; {other}{key} marks finding {other})",
                nth + 1
            )
        } else {
            format!("{did}: {words}")
        };
        vec![Effect::Save]
    }

    /// Ask the agent for advice on the selected unit: what to do about it.
    /// The ask tile opens first, in focus, at its top, where the advice
    /// is; answered already or on its way, nothing more is asked.
    pub(crate) fn ask_advice(&mut self) -> Vec<Effect> {
        if !self.can_ask() {
            self.status = "No agent: advice needs one (`teer setup` picks it).".into();
            return Vec::new();
        }
        let Some(id) = self.selected_id() else {
            return Vec::new();
        };
        self.open_ask();
        self.pane.typing = false;
        self.ask.chat_scroll.set(Some(0));
        self.dive_on(&id, DiveKind::Recommend)
    }
}
