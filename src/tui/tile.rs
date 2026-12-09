//! The ask tile beside the pane's code (`K`), with an agent: it offers the
//! advice (what to do about the unit under the cursor: `enter` on it) and
//! any other question; nothing is asked before. The advice goes on top of
//! the conversation. With nothing asked yet the tile is small: what it
//! offers, and the question line.

use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Paragraph};
use unicode_width::UnicodeWidthStr;

use super::answers;
use super::app::{App, Target};
use super::{ask, preview};
use crate::keymap::Action;
use crate::review::model::{DiveKind, Unit};
use crate::session::{names, tools};
use crate::util::{truncate, wrap};

/// The heading of what the agent wrote: the heading, then who wrote it,
/// cut to fit `w` cells.
fn heading_by(app: &App, text: &str, by: String, w: usize) -> Line<'static> {
    let room = w.saturating_sub(text.width() + 3);
    Line::from(vec![
        Span::styled(format!(" {text}"), app.theme.bold()),
        Span::styled(format!("  {}", truncate(&by, room)), app.theme.muted()),
    ])
}

/// What the ask tile shows above the conversation, `w` cells wide: the
/// advice once it was asked for (the answer, or that it is on its way)
/// under its heading and who gave it. Empty before that.
fn advice_lines(app: &App, u: &Unit, w: usize) -> Vec<Line<'static>> {
    let kind = DiveKind::Recommend;
    let mut lines = Vec::new();
    let answered = u.dive.results.contains_key(&kind);
    if answered || tools::pending(u, kind) {
        let by = if answered {
            tools::answer_label(app)
        } else {
            String::new()
        };
        lines.push(heading_by(app, answers::ADVICE, by, w));
        lines.extend(answers::section_body(app, u, kind, w));
    }
    lines
}

/// Whether the ask tile has nothing to show yet: no advice asked for, no
/// question. Then it is small: what it offers, and the
/// question line.
fn ask_empty(app: &App, u: &Unit) -> bool {
    let kind = DiveKind::Recommend;
    app.chat_of(&u.id).is_empty() && !u.dive.results.contains_key(&kind) && !tools::pending(u, kind)
}

/// Rows the ask tile needs `w` columns wide, borders included, while it
/// [has nothing yet](ask_empty): what it says and offers, the rule, the
/// question line. `None` once it has a conversation: then it takes the
/// room it gets.
pub fn small_height(app: &App, u: &Unit, w: u16) -> Option<u16> {
    if !ask_empty(app, u) {
        return None;
    }
    let inner = (w as usize).saturating_sub(2);
    let lines = empty_ask(app, inner).len() + offer_lines(app, u, inner).len();
    Some(lines as u16 + 2 + 2)
}

/// The ask tile in `area`: a rounded border (in the accent with the
/// `focus`), the unit it asks about on top, and with the focus its keys at
/// the bottom.
pub fn draw(f: &mut Frame, app: &App, u: &Unit, area: Rect, focus: bool) {
    let t = &app.theme;
    if area.width < 12 || area.height < 3 {
        return;
    }
    app.targets.borrow_mut().push((area, Target::Ask));
    let k = |a: Action| app.keys.label(a);
    let key = format!(" {}", k(Action::AskOpen));
    let room = (area.width as usize).saturating_sub(key.width() + 14);
    let mut title = vec![
        Span::styled(key, t.accent()),
        Span::styled(
            format!(" Ask about {} ", truncate(&names::row_name(u), room)),
            t.bold(),
        ),
    ];
    if tools::pending(u, DiveKind::Recommend)
        || app
            .chat_of(&u.id)
            .iter()
            .any(|n| app.ask.pending.contains(n))
    {
        title.push(Span::styled(format!("{} ", app.spinner()), t.muted()));
    }
    let keys = if app.ask.link.is_some() {
        format!(
            " {} {} links · {} open · {} type · {} done ",
            k(Action::MoveDown),
            k(Action::MoveUp),
            k(Action::ViewOpen),
            k(Action::NoteEdit),
            k(Action::ViewBack)
        )
    } else if app.pane.typing {
        format!(
            " {} ask · {} links · {} again · {} done ",
            super::ui::fixed::ENTER,
            super::ui::fixed::TAB,
            super::ui::fixed::RETRY,
            super::ui::fixed::ESC
        )
    } else {
        let mut keys = format!(
            " {} type · {} code · {} close ",
            k(Action::AskOpen),
            k(Action::MoveNextTile),
            k(Action::ViewBack)
        );
        // `s send` where the tile has a result to send to an agent session.
        if app.can_send(u) {
            keys = format!(" {} send ·{keys}", k(Action::SendSession));
        }
        if app.offers_at_once() {
            keys = format!(" {} asks 1 ·{keys}", k(Action::ViewOpen));
        }
        keys
    };
    let mut block = Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(if focus { t.accent() } else { t.muted() })
        .title(Line::from(title));
    if focus {
        block = block.title_bottom(Line::styled(keys, t.muted()).right_aligned());
    }
    let inner = block.inner(area);
    f.render_widget(block, area);
    let inner = Rect::new(
        inner.x + 1,
        inner.y,
        inner.width.saturating_sub(2),
        inner.height,
    );
    if inner.width < 4 || inner.height == 0 {
        return;
    }
    draw_ask(f, app, u, inner, focus);
}

/// The ask tile: the conversation about `u` (or, before the first
/// question, what to ask and the tools that bring more light), a rule, and
/// the question being typed. With the `focus` the scroll keys go by it.
fn draw_ask(f: &mut Frame, app: &App, u: &Unit, area: Rect, focus: bool) {
    let t = &app.theme;
    let w = area.width as usize;
    // What the tile offers to ask next sits over the question line, cut
    // so the conversation keeps a row.
    let mut offered = offer_lines(app, u, w);
    offered.truncate((area.height as usize).saturating_sub(3));
    let [talk, offers, rule, input] = Layout::vertical([
        Constraint::Min(1),
        Constraint::Length(offered.len() as u16),
        Constraint::Length(1),
        Constraint::Length(1),
    ])
    .areas(area);
    // A click on an offered question asks it.
    for (row, (_, i)) in offered.iter().enumerate() {
        if let Some(i) = i {
            let r = Rect::new(offers.x, offers.y + row as u16, offers.width, 1);
            app.targets.borrow_mut().push((r, Target::Suggest(*i)));
        }
    }
    let lines: Vec<Line> = offered.into_iter().map(|(l, _)| l).collect();
    f.render_widget(Paragraph::new(lines), offers);
    let chat = app.chat_of(&u.id);
    if ask_empty(app, u) {
        let lines = preview::cut(app, empty_ask(app, w), talk.height as usize);
        f.render_widget(Paragraph::new(lines), talk);
        app.ask.chat_max.set(0);
    } else {
        ask::draw_talk(
            f,
            app,
            talk,
            ask::Talk {
                head: advice_lines(app, u, w),
                which: &chat,
                scroll: &app.ask.chat_scroll,
                max: &app.ask.chat_max,
                focus: app.ask.link,
            },
        );
    }
    if focus {
        app.detail_rows.set(talk.height as usize);
        app.detail_max_scroll.set(app.ask.chat_max.get());
    }
    f.render_widget(Paragraph::new(Line::styled("─".repeat(w), t.muted())), rule);
    let typing = focus && app.pane.typing && app.ask.link.is_none();
    f.render_widget(
        Paragraph::new(ask::input_line(app, " ┃ ", &app.ask.draft, typing, w)),
        input,
    );
}

/// What the ask tile says before anything is asked, `w` cells wide: that
/// anything can be asked, with its key. What it offers to ask is under it
/// ([`offer_lines`]).
fn empty_ask(app: &App, w: usize) -> Vec<Line<'static>> {
    let t = &app.theme;
    let mut lines = Vec::new();
    if !app.has_agent {
        let none = "No agent: asking needs one. `teer setup` picks Claude Code or Codex.";
        for l in wrap(none, w.saturating_sub(1)) {
            lines.push(Line::styled(format!(" {l}"), t.muted()));
        }
        return lines;
    }
    lines.push(Line::from(vec![
        Span::styled(format!(" {} ", app.keys.label(Action::AskOpen)), t.accent()),
        Span::styled(answers::ASK_ANYTHING, t.bold()),
    ]));
    lines
}

/// Rows a question offered takes at most.
const OFFER_ROWS: usize = 2;

/// The questions the ask tile offers to ask next about `u`
/// ([`App::suggestions_for`]), `w` cells wide: a line saying how one is
/// asked, then each under its number with what it follows up, and with
/// each line the question a click on it asks. Nothing when none is
/// offered.
fn offer_lines(app: &App, u: &Unit, w: usize) -> Vec<(Line<'static>, Option<usize>)> {
    let t = &app.theme;
    let offered = app.suggestions_for(u);
    if offered.is_empty() {
        return Vec::new();
    }
    let enter = super::ui::fixed::ENTER;
    let how = if offered.len() == 1 {
        format!(" ask next: {enter} asks it")
    } else {
        format!(" ask next: {enter} asks 1, a number and {enter} another")
    };
    let mut lines = vec![(
        Line::styled(crate::util::truncate(&how, w), t.muted()),
        None,
    )];
    for (i, s) in offered.iter().enumerate() {
        let text = if s.about.is_empty() {
            s.text.clone()
        } else {
            format!("{} ({})", s.text, s.about)
        };
        let mut rows = wrap(&text, w.saturating_sub(4));
        if rows.len() > OFFER_ROWS {
            rows.truncate(OFFER_ROWS);
            if let Some(last) = rows.last_mut() {
                *last = crate::util::truncate(&format!("{last}…"), w.saturating_sub(4));
            }
        }
        for (k, row) in rows.into_iter().enumerate() {
            let lead = if k == 0 {
                Span::styled(format!(" {} ", i + 1), t.accent())
            } else {
                Span::raw("   ")
            };
            lines.push((Line::from(vec![lead, Span::styled(row, t.bold())]), Some(i)));
        }
    }
    lines
}
