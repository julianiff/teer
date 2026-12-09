//! The reviewer's note on screen: the card under a unit's code. `i` writes
//! it on the bottom bar, `d` deletes it.

use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use unicode_width::UnicodeWidthStr;

use super::app::App;
use crate::keymap::Action;
use crate::review::model::Unit;
use crate::util::{sanitize, truncate, truncate_pad, wrap};

/// Most rows of note text on a card.
const CARD_LINES: usize = 6;

/// The note on `u` as a card `w` wide, titled `you`, saying when it was
/// written on other code. Empty without a note.
pub fn card(app: &App, u: &Unit, w: usize) -> Vec<Line<'static>> {
    let note = u.dive.note.trim();
    if note.is_empty() || w < 8 {
        return Vec::new();
    }
    let t = &app.theme;
    let border = t.muted();
    let inner = w - 4;
    let title = " you ";
    let mut out = vec![Line::from(vec![
        Span::styled("╭", border),
        Span::styled(title, t.accent().add_modifier(Modifier::BOLD)),
        Span::styled(
            format!("{}╮", "─".repeat(w.saturating_sub(title.width() + 2))),
            border,
        ),
    ])];
    let line = |text: String, style: Style| {
        Line::from(vec![
            Span::styled("│ ", border),
            Span::styled(truncate_pad(&text, inner), style),
            Span::styled(" │", border),
        ])
    };
    let mut body = wrap(&sanitize(note), inner);
    if body.len() > CARD_LINES {
        body.truncate(CARD_LINES);
        if let Some(last) = body.last_mut() {
            *last = format!("{}…", truncate(last, inner.saturating_sub(1)));
        }
    }
    out.extend(body.into_iter().map(|l| line(l, t.text())));
    // On changed code the note stays until acted on (Phase 7): `a` puts it
    // away with the code accepted, `i` writes it again on this code.
    if u.note_is_stale() {
        out.push(line(
            format!(
                "the code changed since this note · {} accepts · {} edits",
                app.keys.label(Action::DecideAccept),
                app.keys.label(Action::NoteEdit)
            ),
            t.muted(),
        ));
    }
    out.push(Line::styled(
        format!("╰{}╯", "─".repeat(w.saturating_sub(2))),
        border,
    ));
    out
}
