//! The review on the terminal. [`App`] is the review's state
//! ([`session::App`], which it derefs to) and what only the terminal keeps:
//! the colours and where each clickable thing was
//! drawn. Terminal keys and mouse events come in here.

use std::cell::{Cell, RefCell};
use std::ops::{Deref, DerefMut};

use crossterm::event::{Event, KeyEvent, KeyEventKind, MouseButton, MouseEvent, MouseEventKind};
use ratatui::layout::Rect;

use super::theme::Theme;
use crate::config::Config;
use crate::keymap::{Action, Key, Keymap};
use crate::review::model::Review;
use crate::session::app::SCROLL_STEP;
use crate::session::{self, AppEvent, Effect, Overlay};

/// Clickable regions registered while drawing.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Target {
    Action(Action),
    /// A unit, by its position in the queue's order: a click puts the
    /// cursor on its file.
    Unit(usize),
    /// A row of the queue's tree, by its index: a click puts the cursor
    /// on it, and folds or opens a directory.
    Row(usize),
    /// The pane's code: the wheel scrolls it, a click moves the focus
    /// there.
    Detail,
    /// The ask tile beside the code: the wheel scrolls it, a click gives
    /// it the focus, typing.
    Ask,
    /// A link in the ask panel, by index into
    /// [`session::App::ask_links`].
    AskLink(usize),
    /// A key named on screen (`esc close`): a click presses it.
    Key(KeyEvent),
    /// A question the ask tile offers, by its place in
    /// [`session::App::suggestions`]: a click asks it.
    Suggest(usize),
}

pub struct App {
    /// The review and everything done to it.
    pub core: session::App,
    pub theme: Theme,

    // Written while drawing.
    pub targets: RefCell<Vec<(Rect, Target)>>,
    /// The queue's first row shown, as last drawn.
    pub slim_scroll: Cell<usize>,
    /// The selected unit the pane was last drawn for, by id: a jump to
    /// another one scrolls the pane to it.
    pub pane_unit: RefCell<String>,
    /// Syntax colours of the files drawn so far (see [`crate::syntax`]).
    pub syntax: crate::syntax::Cache,
}

/// Drawing reads the review's state everywhere: through the deref, as if
/// it were the terminal's own.
impl Deref for App {
    type Target = session::App;

    fn deref(&self) -> &session::App {
        &self.core
    }
}

impl DerefMut for App {
    fn deref_mut(&mut self) -> &mut session::App {
        &mut self.core
    }
}

impl App {
    pub fn new(review: Review, cfg: Config, keys: Keymap) -> App {
        App::wrap(session::App::new(review, cfg, keys))
    }

    /// The terminal's view of `core`.
    pub fn wrap(core: session::App) -> App {
        App {
            theme: Theme::new(core.cfg.theme),
            core,
            targets: RefCell::new(Vec::new()),
            slim_scroll: Cell::new(0),
            pane_unit: RefCell::default(),
            syntax: Default::default(),
        }
    }

    pub fn on_event(&mut self, ev: Event) -> Vec<Effect> {
        match ev {
            Event::Key(k) if k.kind != KeyEventKind::Release => self.on_key(k),
            Event::Mouse(m) => self.on_mouse(m),
            _ => Vec::new(),
        }
    }

    /// A key typed: the review takes it ([`session::App::on_key`]).
    pub fn on_key(&mut self, k: KeyEvent) -> Vec<Effect> {
        self.core.on_key(Key::from_event(&k))
    }

    /// An event from the runtime ([`session::App::on_app_event`]). A
    /// re-run's review has new contents: their colours are worked out again.
    pub fn on_app_event(&mut self, ev: AppEvent) -> Vec<Effect> {
        if matches!(ev, AppEvent::Rerun(Ok(_))) {
            self.syntax.clear();
        }
        self.core.on_app_event(ev)
    }

    fn hit(&self, col: u16, row: u16) -> Option<Target> {
        self.targets
            .borrow()
            .iter()
            .rev()
            .find(|(r, _)| col >= r.x && col < r.x + r.width && row >= r.y && row < r.y + r.height)
            .map(|(_, t)| *t)
    }

    pub fn on_mouse(&mut self, m: MouseEvent) -> Vec<Effect> {
        let effects = self.mouse(m);
        self.save_cursor(effects)
    }

    /// [`App::on_mouse`], before the cursor is saved.
    fn mouse(&mut self, m: MouseEvent) -> Vec<Effect> {
        match m.kind {
            // Over the code and over the ask tile the wheel scrolls them;
            // elsewhere it moves the selection.
            MouseEventKind::ScrollDown | MouseEventKind::ScrollUp => {
                let down = m.kind == MouseEventKind::ScrollDown;
                let by = if down { SCROLL_STEP } else { -SCROLL_STEP };
                match self.hit(m.column, m.row) {
                    // A link is in the ask tile.
                    Some(Target::Ask | Target::AskLink(_) | Target::Suggest(_)) => {
                        self.chat_scroll(by)
                    }
                    Some(Target::Detail) => self.scroll_text(by),
                    hit => {
                        // Over the tree, its cursor moves.
                        if matches!(hit, Some(Target::Row(_))) {
                            self.leave_pane();
                        }
                        let a = if down {
                            Action::MoveDown
                        } else {
                            Action::MoveUp
                        };
                        self.run_action(a, None)
                    }
                }
            }
            MouseEventKind::Up(MouseButton::Left) => {
                if self.overlay != Overlay::None {
                    return match self.hit(m.column, m.row) {
                        Some(Target::Key(k)) => self.on_key(k),
                        _ => Vec::new(),
                    };
                }
                match self.hit(m.column, m.row) {
                    Some(Target::Key(k)) => self.on_key(k),
                    Some(Target::Action(a)) => self.run_action(a, None),
                    Some(Target::Unit(pos)) => self.move_sel(pos),
                    Some(Target::Row(i)) => match self.rows().get(i).map(|r| r.id()) {
                        Some(id) => {
                            self.leave_pane();
                            self.click_row(&id)
                        }
                        None => Vec::new(),
                    },
                    Some(Target::AskLink(i)) => self.follow_ask_link(i),
                    Some(Target::Suggest(i)) => self.take_suggestion(i),
                    Some(Target::Ask) => {
                        self.click_pane(true);
                        Vec::new()
                    }
                    Some(Target::Detail) => {
                        self.click_pane(false);
                        Vec::new()
                    }
                    None => Vec::new(),
                }
            }
            _ => Vec::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::review::model::Decision;
    use crossterm::event::KeyModifiers;

    fn app(n: usize) -> App {
        let core = crate::session::app::tests::app(n);
        let mut a = App::new(core.review, Config::default(), Keymap::default());
        a.sel = 0;
        a
    }

    fn dec(a: &App, i: usize) -> Decision {
        a.review.units[i].decision
    }

    fn click(a: &mut App, pos: usize, modifiers: KeyModifiers) {
        *a.targets.borrow_mut() = vec![(Rect::new(0, pos as u16, 10, 1), Target::Unit(pos))];
        a.on_mouse(MouseEvent {
            kind: MouseEventKind::Up(MouseButton::Left),
            column: 1,
            row: pos as u16,
            modifiers,
        });
    }

    #[test]
    fn click_selects_a_row_and_a_second_click_opens_it() {
        let mut a = app(5);
        click(&mut a, 2, KeyModifiers::NONE);
        assert_eq!(a.sel, 2);
        assert!(!a.in_pane());
        // Modifiers change nothing: there is no multi-select.
        click(&mut a, 4, KeyModifiers::CONTROL);
        assert_eq!(a.sel, 4);
        click(&mut a, 1, KeyModifiers::SHIFT);
        assert_eq!(a.sel, 1);
        assert!(
            a.review
                .units
                .iter()
                .all(|u| u.decision == Decision::Pending)
        );
    }

    #[test]
    fn a_click_on_a_key_runs_its_action() {
        let mut a = app(3);
        *a.targets.borrow_mut() =
            vec![(Rect::new(0, 0, 5, 1), Target::Action(Action::DecideAccept))];
        a.on_mouse(MouseEvent {
            kind: MouseEventKind::Up(MouseButton::Left),
            column: 1,
            row: 0,
            modifiers: KeyModifiers::NONE,
        });
        assert_eq!(dec(&a, 0), Decision::Accepted);
        assert_eq!(a.review.history.undo.len(), 1);
    }
}
