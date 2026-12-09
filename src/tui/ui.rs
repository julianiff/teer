//! Drawing: header, bottom bar, and each screen.

use crate::session::names;
use ratatui::Frame;
use ratatui::buffer::Buffer;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, Paragraph, Wrap};
use unicode_width::UnicodeWidthStr;

use super::app::{App, Target};
use super::slim;
use crate::keymap::{Action, Trigger};
use crate::review::attention::Level;
use crate::session::app::Overlay;
use crate::session::fix;
use crate::session::help::{
    HelpRow, help_groups, help_panel, help_shown, more_line, screen_actions, screen_name,
};
use crate::util::{sanitize, truncate, wrap};

pub fn draw(f: &mut Frame, app: &App) {
    app.targets.borrow_mut().clear();
    // Nothing to scroll unless a detail area says so.
    app.detail_max_scroll.set(0);
    let [header, body, footer] = Layout::vertical([
        Constraint::Length(header_rows(app, f.area().width as usize)),
        Constraint::Min(1),
        Constraint::Length(1),
    ])
    .areas(f.area());
    draw_header(f, app, header);
    super::queue::draw(f, app, body);
    draw_bar(f, app, footer);
    match &app.overlay {
        Overlay::ConfirmReset => draw_confirm_reset(f, app),
        Overlay::Help => draw_help(f, app),
        // A note is typed in the bottom bar.
        Overlay::Note { .. } => {}
        Overlay::ConfirmDeleteNote { id } => {
            let name = app
                .review
                .unit(id)
                .map(|u| sanitize(&u.symbol))
                .unwrap_or_default();
            draw_confirm(f, app, format!("Delete the note on {name}?"))
        }
        Overlay::ConfirmWeb => draw_confirm(
            f,
            app,
            "Web search sends generic queries (never your code) to external services. Continue?"
                .into(),
        ),
        Overlay::ConfirmApply { id, hunks } => draw_confirm(f, app, app.apply_question(id, hunks)),
        Overlay::Finish { .. } => super::finish::draw(f, app),
        Overlay::Jump { query, sel } => draw_jump(f, app, query, *sel),
        Overlay::SendTo {
            targets, sel, what, ..
        } => super::send::draw(f, app, targets, *sel, what),
        Overlay::None => {}
    }
}

fn target(app: &App, r: Rect, t: Target) {
    app.targets.borrow_mut().push((r, t));
}

/// How the keys of the modes with fixed keys are shown: sheets
/// ([`Keymap::sheet`]), text inputs ([`Keymap::edit`]) and yes/no prompts
/// ([`Keymap::confirm`]). The keymap owns these keys and they can't be
/// rebound; a test checks each label against it.
///
/// [`Keymap::sheet`]: crate::keymap::Keymap::sheet
/// [`Keymap::edit`]: crate::keymap::Keymap::edit
/// [`Keymap::confirm`]: crate::keymap::Keymap::confirm
pub(super) mod fixed {
    /// Confirms a sheet, submits a text input, says yes.
    pub const ENTER: &str = "⏎";
    /// Cancels a sheet or a text input.
    pub const ESC: &str = "esc";
    /// Says yes, as enter does.
    pub const YES: &str = "y";
    /// Move in a list while typing its query.
    pub const ARROW_UP: &str = "↑";
    pub const ARROW_DOWN: &str = "↓";
    /// Asks the last question again.
    pub const RETRY: &str = "^r";
    /// Moves the focus from the question to the links.
    pub const TAB: &str = "tab";
}

/// What a click on a hint naming `label` does: press the key it names
/// (`⏎`, `esc`, `^d`, `y` for `y/⏎`), or run the action whose key it is
/// when that is a sequence or a command (`gg`, `␣x`, `:w`).
fn hint_target(app: &App, label: &str) -> Option<Target> {
    // `/` is a key of its own; elsewhere it separates two keys.
    let first = match label.split('/').next() {
        Some(k) if !k.is_empty() => k,
        _ => label,
    };
    if let Some([k]) = crate::keymap::parse_label(first).as_deref() {
        return Some(Target::Key(k.event()));
    }
    Action::all()
        .find(|a| app.keys.triggers(*a).any(|t| t.label() == first))
        .map(Target::Action)
}

/// Make each key hint of `hints` (`key what · key what`, as drawn inside
/// `area`) a click target pressing its key, or running its action when the
/// key is a sequence. Hints that name two keys (`j k move`) or none (`any
/// other key`) are left alone.
pub(super) fn click_hints(f: &mut Frame, app: &App, area: Rect, hints: &str) {
    for hint in hints.split('·').map(str::trim) {
        let Some((key, what)) = hint.split_once(' ') else {
            continue;
        };
        let Some(t) = hint_target(app, key) else {
            continue;
        };
        let first = what.split(' ').next().unwrap_or_default();
        let one_key = crate::keymap::parse_label(first).is_some_and(|k| k.len() == 1);
        if one_key || (first.chars().count() <= 2 && hint_target(app, first).is_some()) {
            continue;
        }
        if let Some(r) = find(f.buffer_mut(), area, hint) {
            target(app, r, t);
        }
    }
}

/// The cells of row `y` from `x0` to `x1`, each with its column; a wide
/// character once, without the cell it hides.
fn cells(buf: &Buffer, y: u16, x0: u16, x1: u16) -> Vec<(u16, &str)> {
    let mut out = Vec::new();
    let mut x = x0;
    while x <= x1 {
        let Some(cell) = buf.cell((x, y)) else { break };
        let s = cell.symbol();
        out.push((x, s));
        x += s.width().max(1) as u16;
    }
    out
}

/// Where `text` is first drawn inside `area`, on one row.
pub(super) fn find(buf: &Buffer, area: Rect, text: &str) -> Option<Rect> {
    if text.is_empty() {
        return None;
    }
    for y in area.top()..area.bottom() {
        let row = cells(buf, y, area.left(), area.right().saturating_sub(1));
        let mut joined = String::new();
        let mut at = Vec::with_capacity(row.len());
        for (x, s) in &row {
            at.push((joined.len(), *x));
            joined.push_str(s);
        }
        if let Some(i) = joined.find(text) {
            let x = at
                .iter()
                .rev()
                .find(|(b, _)| *b <= i)
                .map_or(area.x, |p| p.1);
            return Some(Rect::new(x, y, text.width() as u16, 1));
        }
    }
    None
}

/// A `(key, what)` pair for [`hint_line`].
pub(super) fn hint(key: impl Into<String>, what: impl Into<String>) -> (String, String) {
    (key.into(), what.into())
}

/// `keys` (`(key, what)`) as one line, the keys in the accent, and as the
/// plain text [`click_hints`] reads.
pub(super) fn hint_line(app: &App, keys: &[(String, String)]) -> (Line<'static>, String) {
    let t = &app.theme;
    let mut spans = Vec::new();
    for (i, (k, what)) in keys.iter().enumerate() {
        if i > 0 {
            spans.push(Span::raw(" · "));
        }
        spans.push(Span::styled(k.clone(), t.accent()));
        spans.push(Span::raw(format!(" {what}")));
    }
    let plain = keys
        .iter()
        .map(|(k, what)| format!("{k} {what}"))
        .collect::<Vec<_>>()
        .join(" · ");
    (Line::from(spans), plain)
}

/// `spans` cut to `w` cells, the last one shown ending in `…` when cut.
fn fit(spans: Vec<Span<'static>>, w: usize) -> Vec<Span<'static>> {
    let mut out = Vec::new();
    let mut used = 0;
    for s in spans {
        let sw = s.content.width();
        if used + sw <= w {
            used += sw;
            out.push(s);
            continue;
        }
        let room = w.saturating_sub(used);
        if room > 0 {
            out.push(Span::styled(truncate(&s.content, room), s.style));
        }
        break;
    }
    out
}

/// The summary of the whole change the queue's header shows under what is
/// reviewed, on one line; `None` while there is none.
fn summary_line(app: &App) -> Option<String> {
    let s = app.review.intent.summary.as_deref()?;
    let s = sanitize(s).split_whitespace().collect::<Vec<_>>().join(" ");
    (!s.is_empty()).then_some(s)
}

/// The most rows the change's summary takes in the header.
const SUMMARY_ROWS: usize = 2;

/// The change's summary wrapped to `w` cells, one cell in: at most
/// [`SUMMARY_ROWS`] rows, the last one ending in `…` when cut.
fn summary_rows(app: &App, w: usize) -> Vec<String> {
    let Some(s) = summary_line(app) else {
        return Vec::new();
    };
    let room = w.saturating_sub(1);
    let mut rows = crate::util::wrap(&s, room);
    if rows.len() > SUMMARY_ROWS {
        rows.truncate(SUMMARY_ROWS);
        if let Some(last) = rows.last_mut() {
            // `truncate` adds the `…` itself when this does not fit.
            *last = truncate(&format!("{last} …"), room);
        }
    }
    rows
}

/// Rows of the header in `w` cells: what is reviewed, and on the queue the
/// change's summary under it when there is one.
fn header_rows(app: &App, w: usize) -> u16 {
    1 + summary_rows(app, w).len() as u16
}

/// The header: what the change is called (the pull
/// request's title, the branch's name, `your changes`), with what teer is
/// doing on the right; on the queue, the summary of the change under it.
fn draw_header(f: &mut Frame, app: &App, area: Rect) {
    let t = &app.theme;
    let summary = summary_rows(app, area.width as usize);
    for (i, text) in summary.iter().enumerate() {
        let y = area.y + 1 + i as u16;
        if y >= area.bottom() {
            break;
        }
        let row = Rect::new(area.x, y, area.width, 1);
        f.render_widget(
            Paragraph::new(Line::styled(format!(" {text}"), t.muted())),
            row,
        );
    }
    let area = Rect::new(area.x, area.y, area.width, area.height.min(1));
    let r = &app.review;
    // What the change is called, and for a titled pull request its number.
    let title = r.title();
    let number = match &r.pr {
        Some(pr) if title != format!("PR #{}", pr.number) => format!(" #{}", pr.number),
        _ => String::new(),
    };
    let mut right = Vec::new();
    if !app.has_agent && app.agent_note.as_deref() == Some(crate::session::app::NO_AGENT) {
        right.push(Span::styled("no agent  ", t.muted()));
    }
    let (done, total) = app.prep_progress();
    if done < total {
        right.push(Span::styled(
            format!("{} preparing {done}/{total}  ", app.spinner()),
            t.muted(),
        ));
    }
    // The status on the right is never cut and keeps a gap before it.
    let rw: usize = right.iter().map(|s| s.content.width()).sum();
    let budget = (area.width as usize).saturating_sub(if rw > 0 { rw + 2 } else { 0 });
    let title = truncate(&format!(" {title}"), budget);
    // The number only when all of it fits.
    let number = if title.width() + number.width() <= budget {
        number
    } else {
        String::new()
    };
    let pad = (area.width as usize).saturating_sub(title.width() + number.width() + rw);
    let mut line = vec![
        Span::styled(title, t.bold()),
        Span::styled(number, t.muted()),
        Span::raw(" ".repeat(pad)),
    ];
    line.extend(right);
    f.render_widget(Paragraph::new(Line::from(line)), area);
}

/// The buttons while a visual selection is on: what applies to it, and the
/// way out.
fn visual_buttons(app: &App) -> Vec<(Target, String, &'static str)> {
    let b = |a: Action, label: &'static str| (Target::Action(a), app.keys.label(a), label);
    vec![
        b(Action::DecideAccept, "accept"),
        b(Action::DecideFlag, "flag"),
        b(Action::ViewBack, "leave"),
    ]
}

/// What was typed of a sequence or count, then each key that can follow
/// and what it does; the tile keys only with the focus in the pane, the
/// one place they do anything.
fn pending_spans(app: &App, typed: &str) -> Vec<Span<'static>> {
    let t = &app.theme;
    let mut spans = vec![Span::styled(
        typed.to_string(),
        t.accent().add_modifier(Modifier::BOLD),
    )];
    const TILES: [Action; 3] = [
        Action::MoveNextTile,
        Action::MovePrevTile,
        Action::ToggleZoom,
    ];
    let unit = app.in_pane() && help_panel(app).is_none();
    let follow = app
        .keys
        .hint()
        .into_iter()
        .filter(|(_, a)| unit || !TILES.contains(a));
    for (i, (rest, a)) in follow.enumerate() {
        spans.push(Span::styled(if i == 0 { "  " } else { " · " }, t.muted()));
        spans.push(Span::styled(rest, t.accent()));
        spans.push(Span::raw(format!(" {}", a.describe())));
    }
    spans
}

/// `:`, the command typed so far and the cursor, then the commands it can
/// still become.
fn command_spans(app: &App, text: &str) -> Vec<Span<'static>> {
    let t = &app.theme;
    let mut spans = vec![
        Span::styled(format!(":{}", sanitize(text)), t.bold()),
        Span::styled(" ", Style::new().add_modifier(Modifier::REVERSED)),
    ];
    let commands = app
        .keys
        .bindings()
        .filter_map(|(a, trigger)| match trigger {
            Trigger::Command(c) if c.starts_with(text) => Some((trigger.label(), a)),
            _ => None,
        });
    for (i, (label, a)) in commands.enumerate() {
        spans.push(Span::styled(if i == 0 { "   " } else { " · " }, t.muted()));
        spans.push(Span::styled(label, t.accent()));
        spans.push(Span::styled(format!(" {}", a.describe()), t.muted()));
    }
    spans
}

/// Cells `spans` take.
fn spans_width(spans: &[Span]) -> usize {
    spans.iter().map(|s| s.content.width()).sum()
}

/// What the bar says first: `4 pending · 1 flagged · 37 accepted · 2
/// proposed` (units accepted for you are accepted; proposed: the units
/// with a proposed change not put in yet; a count of none is left out), or
/// once nothing is pending `Nothing pending. :w to finish` and what is
/// flagged and accepted. Flagged units are open work: while `<space>M`
/// would send them, `Nothing pending · 4 flagged: ␣M sends them`. With it,
/// which span names the key of the next step and its action, to click.
fn count_spans(app: &App) -> (Vec<Span<'static>>, Option<(usize, Action)>) {
    let t = &app.theme;
    let (accepted, flagged, pending) = app.decision_counts();
    let sep = || Span::styled(" · ", t.muted());
    let to_send = if flagged > 0 {
        app.flagged_to_send()
    } else {
        0
    };
    let (mut spans, next) = if pending > 0 {
        (
            vec![Span::styled(format!("{pending} pending"), t.bold())],
            None,
        )
    } else if to_send > 0 {
        let spans = vec![
            Span::styled("Nothing pending", t.bold()),
            sep(),
            Span::styled(format!("{flagged} flagged: "), t.bad()),
            Span::styled(app.keys.label(Action::SendFlagged), t.accent()),
            Span::styled(
                if to_send == flagged {
                    " sends them".to_string()
                } else {
                    format!(" sends {to_send}")
                },
                t.bold(),
            ),
        ];
        (spans, Some((3, Action::SendFlagged)))
    } else {
        let spans = vec![
            Span::styled("Nothing pending. ", t.bold()),
            Span::styled(app.keys.label(Action::FinishOpen), t.accent()),
            Span::styled(" to finish", t.bold()),
        ];
        (spans, Some((1, Action::FinishOpen)))
    };
    if flagged > 0 && (pending > 0 || to_send == 0) {
        spans.extend([sep(), Span::styled(format!("{flagged} flagged"), t.bad())]);
    }
    if accepted > 0 {
        spans.extend([
            sep(),
            Span::styled(format!("{accepted} accepted"), t.muted()),
        ]);
    }
    let proposed = app.proposed_count();
    if proposed > 0 {
        spans.extend([
            sep(),
            Span::styled(format!("{proposed} proposed"), t.accent()),
        ]);
    }
    (spans, next)
}

/// The keys that matter for what has the focus, each with the click that
/// presses it, its label in the keymap and a word, most useful first. The
/// ask tile: the key that closes it (typing or on its links, the one that
/// ends that; its other keys are on its edge). Else what answers the unit
/// under the cursor: `p put in` (`suggest` on a pull request) when a
/// proposed hunk waits (as the pane shows it: not on a unit you
/// accepted), `a accept`, `f flag`, `i note`; then `l open` on the tree,
/// `K ask` with an agent, `h back` in the pane, and there on a unit with
/// findings `+ useful`, `- not useful`. A key that isn't bound is
/// left out.
fn guide(app: &App) -> Vec<(Target, String, &'static str)> {
    let mut items = Vec::new();
    let mut add = |a: Action, what: &'static str| {
        let key = app.keys.label(a);
        if !key.is_empty() {
            items.push((Target::Action(a), key, what));
        }
    };
    let pane = app.in_pane();
    if pane && app.pane.ask && app.pane.on_ask {
        if !app.ask_has_keys() {
            add(Action::ViewBack, "close");
        } else if let Some([esc]) = crate::keymap::parse_label(fixed::ESC).as_deref() {
            items.push((Target::Key(esc.event()), fixed::ESC.to_string(), "done"));
        }
        return items;
    }
    let Some(u) = app.selected() else {
        return items;
    };
    if app.hunks_to_put().is_some() && fix::awaits_answer(u) {
        let put = if app.review.pr.is_some() {
            "suggest"
        } else {
            "put in"
        };
        add(Action::FixApply, put);
    }
    add(Action::DecideAccept, "accept");
    add(Action::DecideFlag, "flag");
    add(Action::NoteEdit, "note");
    if !pane {
        add(Action::ViewOpen, "open");
    }
    if app.can_ask() {
        add(Action::AskOpen, "ask");
    }
    if pane {
        add(Action::ViewBack, "back");
        // In the code, where the findings are read: were they worth it?
        // Last, so a narrow bar leaves these out first.
        if !crate::review::comments::comments(u).is_empty() {
            add(Action::MarkUseful, "useful");
            add(Action::MarkNotUseful, "not useful");
        }
    }
    items
}

/// Cells between the counts and the first key of [`guide`].
const GUIDE_GAP: usize = 3;

/// As many of `items` ([`guide`]) as fit in `room` cells, from the first:
/// `key word · key word`, muted, after [`GUIDE_GAP`] blanks. With each
/// item shown, the cell it starts at and how many it takes.
fn guide_spans(
    app: &App,
    items: &[(Target, String, &'static str)],
    room: usize,
) -> (Vec<Span<'static>>, Vec<(usize, usize)>) {
    let t = &app.theme;
    let sep = " · ";
    let mut spans = Vec::new();
    let mut at = Vec::new();
    let mut used = GUIDE_GAP;
    for (i, (_, key, what)) in items.iter().enumerate() {
        let text = format!("{key} {what}");
        let lead = if i == 0 { 0 } else { sep.width() };
        if used + lead + text.width() > room {
            break;
        }
        spans.push(Span::raw(if i == 0 {
            " ".repeat(GUIDE_GAP)
        } else {
            sep.to_string()
        }));
        at.push((used + lead, text.width()));
        used += lead + text.width();
        spans.push(Span::raw(text));
    }
    let spans = spans.into_iter().map(|s| s.style(t.muted())).collect();
    (spans, at)
}

/// The note being typed in the bar: the unit's id and the text so far.
/// `None` when no note is typed.
fn typed_note(app: &App) -> Option<(&str, &str)> {
    match &app.overlay {
        Overlay::Note { id, text } => Some((id, text)),
        _ => None,
    }
}

/// The bottom bar (of the queue, and under the `:w` sheet): the counts ([`count_spans`]), then the sequence or
/// count that waits and what can follow, the command being typed, or
/// `-- VISUAL --` and what applies to the selection; with none of these
/// and nothing over the screen, the keys that matter now ([`guide`]), as
/// many as fit; the status on the right, or where the keys are. While a
/// note is typed, the note line.
fn draw_bar(f: &mut Frame, app: &App, area: Rect) {
    let t = &app.theme;
    let w = area.width as usize;
    if let Some((id, text)) = typed_note(app) {
        draw_note_line(f, app, area, id, text);
        return;
    }
    let (counts, finish) = count_spans(app);
    let counts_w = spans_width(&counts);
    // A command, a waiting sequence or count, or visual mode; with how many
    // cells of it stay in view: the counts give way first.
    let (mode, essential, visual) = if let Some(text) = app.keys.command_line() {
        (command_spans(app, text), text.width() + 2, false)
    } else if let Some(typed) = app.keys.pending() {
        (pending_spans(app, &typed), typed.width(), false)
    } else if app.visual_rows().is_some() {
        let lead = "-- VISUAL --";
        (vec![Span::styled(lead, t.bold())], lead.width(), true)
    } else {
        (Vec::new(), 0, false)
    };
    let waiting = !mode.is_empty() && !visual;
    let with_counts = mode.is_empty() || 1 + counts_w + 2 + essential <= w;
    let mut left = vec![Span::raw(" ")];
    let finish = if with_counts {
        let at = finish.map(|(i, a)| (left.len() + i, a));
        left.extend(counts);
        if !mode.is_empty() {
            left.push(Span::raw("  "));
        }
        at
    } else {
        None
    };
    left.extend(mode);
    if visual {
        // What applies to the selection, as buttons; the rows are marked.
        let status = app.status.clone();
        // Each button starts with a blank of its own.
        left.push(Span::raw(" "));
        let left = fit(left, w);
        finish_target(app, area, &left, finish);
        let lead_w = spans_width(&left);
        let buttons = visual_buttons(app);
        let keys: Vec<(String, &str)> = buttons.iter().map(|(_, k, l)| (k.clone(), *l)).collect();
        let (line, widths) = bar_line(t, &keys, &status, w - lead_w, true);
        let mut x = area.x + lead_w as u16;
        for ((tgt, ..), bw) in buttons.into_iter().zip(widths) {
            target(app, Rect::new(x, area.y, bw as u16, 1), tgt);
            x += bw as u16 + 1;
        }
        let mut spans = left;
        spans.extend(line.spans);
        f.render_widget(Paragraph::new(Line::from(spans)), area);
        return;
    }
    // On the right the status, which is never cut for the rest; with none,
    // in normal mode, the key that lists the keys.
    let mut help = false;
    let tail: Vec<Span> = if waiting {
        Vec::new()
    } else if !app.status.is_empty() {
        vec![Span::styled(app.status.clone(), t.muted())]
    } else {
        help = true;
        vec![
            Span::styled(app.keys.label(Action::HelpOpen), t.accent()),
            Span::styled(" keys ", t.muted()),
        ]
    };
    let tail_w = spans_width(&tail).min(w.saturating_sub(2));
    // The key hint gives way to the counts.
    let (right, right_w) = if help && 1 + counts_w + 2 + tail_w > w {
        (Vec::new(), 0)
    } else {
        (fit(tail, tail_w), tail_w)
    };
    let help_w = if help { right_w } else { 0 };
    let mut left = fit(left, w.saturating_sub(right_w + usize::from(right_w > 0)));
    finish_target(app, area, &left, finish);
    // What the keys do now, in the room the counts and the right leave.
    if !waiting && app.overlay == Overlay::None {
        let at = spans_width(&left);
        let room = w.saturating_sub(at + right_w + 2 * usize::from(right_w > 0));
        let items = guide(app);
        let (spans, cells) = guide_spans(app, &items, room);
        for ((tgt, ..), (x, cw)) in items.into_iter().zip(cells) {
            let r = Rect::new(area.x + (at + x) as u16, area.y, cw as u16, 1);
            target(app, r, tgt);
        }
        left.extend(spans);
    }
    let left_w = spans_width(&left);
    if help_w > 0 {
        let r = Rect::new(area.x + (w - help_w) as u16, area.y, help_w as u16, 1);
        target(app, r, Target::Action(Action::HelpOpen));
    }
    let mut spans = left;
    spans.push(Span::raw(" ".repeat(w.saturating_sub(left_w + right_w))));
    spans.extend(right);
    f.render_widget(Paragraph::new(Line::from(spans)), area);
}

/// Make the key of the next step that `left[i]` names (`:w`, or `␣M`
/// while units are flagged), drawn from the left of `area`, a click
/// target, unless it was cut.
fn finish_target(app: &App, area: Rect, left: &[Span], next: Option<(usize, Action)>) {
    let Some((i, a)) = next else { return };
    let key = app.keys.label(a);
    if left.get(i).is_some_and(|s| s.content == key) {
        let x = area.x + spans_width(&left[..i]) as u16;
        let r = Rect::new(x, area.y, key.width() as u16, 1);
        target(app, r, Target::Action(a));
    }
}

/// Most cells of a unit's name the note line shows.
const NOTE_LINE_NAME: usize = 24;

/// The note line at the bottom (`f`, `i`): which unit, the
/// text with the cursor after it and its end in view, and on the right
/// what enter and esc do.
fn draw_note_line(f: &mut Frame, app: &App, area: Rect, id: &str, text: &str) {
    use unicode_width::UnicodeWidthChar;
    let t = &app.theme;
    let w = area.width as usize;
    let name = app
        .review
        .unit(id)
        .map(names::row_name)
        .unwrap_or_else(|| sanitize(id));
    let (keys, plain) = hint_line(
        app,
        &[hint(fixed::ENTER, "save"), hint(fixed::ESC, "cancel")],
    );
    let keys_w = plain.width();
    // The keys only when the text keeps room.
    let show_keys = w >= keys_w + 2 + 40;
    let room = w.saturating_sub(if show_keys { keys_w + 2 } else { 0 });
    let mut spans = vec![
        Span::styled(" note on ", t.muted()),
        Span::styled(truncate(&name, NOTE_LINE_NAME), t.bold()),
        Span::styled(": ", t.muted()),
    ];
    let text_room = room.saturating_sub(spans_width(&spans) + 1);
    let typed = sanitize(text);
    // The end of the text in view, `…` in front when its start is cut.
    let shown = if typed.width() <= text_room {
        typed
    } else {
        let mut tail = Vec::new();
        let mut used = 1;
        for c in typed.chars().rev() {
            let cw = c.width().unwrap_or(0);
            if used + cw > text_room {
                break;
            }
            used += cw;
            tail.push(c);
        }
        std::iter::once('…').chain(tail.into_iter().rev()).collect()
    };
    spans.push(Span::raw(shown));
    spans.push(Span::styled(
        " ",
        Style::new().add_modifier(Modifier::REVERSED),
    ));
    let mut spans = fit(spans, room);
    if show_keys {
        let used = spans_width(&spans);
        spans.push(Span::raw(" ".repeat(w.saturating_sub(used + keys_w + 1))));
        spans.extend(keys.spans);
    }
    f.render_widget(Paragraph::new(Line::from(spans)), area);
    if show_keys {
        let keys_area = Rect::new(area.x + (w - keys_w - 1) as u16, area.y, keys_w as u16, 1);
        click_hints(f, app, keys_area, &plain);
    }
}

/// A footer `w` cells wide: the buttons (`key label`) that fit, left to
/// right, then `status`, muted, at the right edge. Also the cells each
/// button shown takes, without the blank after it.
pub(super) fn footer_line(
    t: &super::theme::Theme,
    buttons: &[(String, &str)],
    status: &str,
    w: usize,
) -> (Line<'static>, Vec<usize>) {
    bar_line(t, buttons, status, w, false)
}

/// [`footer_line`]; with `status_first` the status is never cut for the
/// buttons, which drop from the end to leave it room.
fn bar_line(
    t: &super::theme::Theme,
    buttons: &[(String, &str)],
    status: &str,
    w: usize,
    status_first: bool,
) -> (Line<'static>, Vec<usize>) {
    let reserved = if status_first && !status.is_empty() {
        truncate(status, w).width() + 1
    } else {
        0
    };
    let mut spans = Vec::new();
    let mut widths = Vec::new();
    let mut used = 0;
    for (key, label) in buttons {
        let bw = key.width() + label.width() + 3;
        if used + bw + reserved > w {
            break;
        }
        spans.push(Span::styled(
            format!(" {key}"),
            t.button().patch(t.accent()),
        ));
        spans.push(Span::styled(format!(" {label} "), t.button()));
        spans.push(Span::raw(" "));
        widths.push(bw);
        used += bw + 1;
    }
    let status = truncate(status, w.saturating_sub(used + 1));
    spans.push(Span::raw(
        " ".repeat(w.saturating_sub(used + status.width())),
    ));
    spans.push(Span::styled(status, t.muted()));
    (Line::from(spans), widths)
}

fn pad(r: Rect, x: u16, y: u16) -> Rect {
    Rect::new(
        r.x + x.min(r.width),
        r.y + y.min(r.height),
        r.width.saturating_sub(2 * x),
        r.height.saturating_sub(y),
    )
}

/// Say once, above the review, why there are no behavior statements: a
/// row on top of `area` when there is a reason other than `--no-agent`.
/// What is left of `area`.
pub(super) fn banner(f: &mut Frame, app: &App, area: Rect) -> Rect {
    match app.agent_note.as_deref() {
        Some(note)
            if !app.has_agent && note != crate::session::app::NO_AGENT && area.height > 2 =>
        {
            let [banner, rest] =
                Layout::vertical([Constraint::Length(1), Constraint::Min(1)]).areas(area);
            f.render_widget(
                Paragraph::new(Line::styled(
                    truncate(&format!(" {note}"), banner.width as usize),
                    Style::new().fg(app.theme.risk_medium),
                )),
                banner,
            );
            rest
        }
        _ => area,
    }
}

/// A list with no unit to decide: the muted rows that still say what
/// changed (files teer can't show, units accepted for you), or that there
/// is nothing to review.
pub(super) fn draw_empty(f: &mut Frame, app: &App, area: Rect) {
    let rows = slim::build_queue(app, area.width);
    if !rows.lines.is_empty() {
        f.render_widget(Paragraph::new(rows.lines), area);
        return;
    }
    let msg = "Nothing to review in these changes.";
    f.render_widget(
        Paragraph::new(Line::styled(msg, app.theme.muted())).wrap(Wrap { trim: true }),
        pad(area, 1, 1),
    );
}

/// The queue with only the flagged units listed (`zf`) and none of them:
/// one muted line that says so and names the key that lists every unit
/// again.
pub(super) fn draw_nothing(f: &mut Frame, app: &App, area: Rect, msg: String) {
    f.render_widget(
        Paragraph::new(Line::styled(msg, app.theme.muted())).wrap(Wrap { trim: true }),
        pad(area, 1, 1),
    );
}

/// `rows` in `list`, scrolled so the item under the cursor is in view,
/// each item's row a click target that selects it.
pub(super) fn draw_rows(
    f: &mut Frame,
    app: &App,
    list: Rect,
    rows: &slim::Rows,
    sel: usize,
    of: impl Fn(usize) -> Target,
) {
    let h = list.height as usize;
    let (s, e) = rows.spans.get(sel).copied().unwrap_or((0, 0));
    let title = rows.titles.get(sel).copied().unwrap_or(s);
    let head = rows.heads.get(sel).copied().unwrap_or(s);
    let end = rows.ends.get(sel).copied().unwrap_or(e);
    let mut top = app.slim_scroll.get();
    // Keep the selected unit in view, with its box title above it when the
    // two fit together, else with its file's name.
    if s < top {
        top = s;
    }
    if e > top + h {
        top = if e - s >= h { s } else { e - h };
    }
    if top > title && e <= title + h {
        top = title;
    } else if top > head && e <= head + h {
        top = head;
    }
    // Below the last unit of a box, its bottom edge and the blank after it,
    // when they fit with the unit.
    if end > top + h && end - s <= h {
        top = end - h;
    }
    top = top.min(rows.lines.len().saturating_sub(1));
    app.slim_scroll.set(top);
    let visible: Vec<Line> = rows.lines.iter().skip(top).take(h).cloned().collect();
    for (k, owner) in rows.owner.iter().skip(top).take(h).enumerate() {
        if let Some(pos) = owner {
            target(
                app,
                Rect::new(list.x, list.y + k as u16, list.width, 1),
                of(*pos),
            );
        }
    }
    f.render_widget(Paragraph::new(visible), list);
}

fn centered(area: Rect, w: u16, h: u16) -> Rect {
    let w = w.min(area.width);
    let h = h.min(area.height);
    Rect::new(
        area.x + (area.width - w) / 2,
        area.y + (area.height - h) / 2,
        w,
        h,
    )
}

/// `:e!`: "Reset all 42 decisions? y/n", one per unit; yes resets them and
/// re-runs the review.
fn draw_confirm_reset(f: &mut Frame, app: &App) {
    let t = &app.theme;
    let n = app.reset_count();
    let what = if n == 1 {
        "Reset the 1 decision? y/n".to_string()
    } else {
        format!("Reset all {n} decisions? y/n")
    };
    let mut lines = vec![
        Line::styled(what, t.bold()),
        Line::styled(
            "All units go back to pending and the review re-runs.",
            t.muted(),
        ),
        Line::default(),
    ];
    let (keys, plain) = hint_line(
        app,
        &[hint(fixed::ENTER, "reset"), hint(fixed::ESC, "cancel")],
    );
    lines.push(keys);
    let rows = lines.len() as u16;
    let inner = modal(f, Paragraph::new(lines), 60, rows, t.accent());
    click_hints(f, app, inner, &plain);
}

/// `p` in a box `w` wide and `rows` high inside its border and padding,
/// centred on a cleared area, its rounded border in `border`. Where its
/// text is.
fn modal(f: &mut Frame, p: Paragraph, w: u16, rows: u16, border: Style) -> Rect {
    let r = centered(f.area(), w, rows + 4);
    f.render_widget(Clear, r);
    let block = Block::new()
        .borders(Borders::ALL)
        .border_type(ratatui::widgets::BorderType::Rounded)
        .border_style(border)
        .padding(ratatui::widgets::Padding::new(2, 2, 1, 1));
    let inner = block.inner(r);
    f.render_widget(p.block(block), r);
    inner
}

/// A line of the help's columns.
enum HelpLine<'a> {
    Group(&'static str),
    Row(&'a HelpRow),
    Blank,
}

/// `groups` in at most `cols` columns of `rows` lines, a blank line
/// between groups with `blanks`. A group starts a column when it doesn't
/// fit the one before, or with `split` runs on into the next one once its
/// name and a row fit. `None` when they don't fit.
fn help_columns<'a>(
    groups: &'a [(&'static str, Vec<HelpRow>)],
    cols: usize,
    rows: usize,
    blanks: bool,
    split: bool,
) -> Option<Vec<Vec<HelpLine<'a>>>> {
    let mut out: Vec<Vec<HelpLine>> = vec![Vec::new()];
    for (name, group) in groups {
        let col = out.last_mut().expect("a column");
        let gap = usize::from(blanks && !col.is_empty());
        let needs = if split { 2 } else { 1 + group.len() };
        if !col.is_empty() && col.len() + gap + needs > rows {
            out.push(Vec::new());
        }
        let col = out.last_mut().expect("a column");
        if blanks && !col.is_empty() {
            col.push(HelpLine::Blank);
        }
        col.push(HelpLine::Group(name));
        for r in group {
            if out.last().is_some_and(|c| c.len() >= rows) {
                out.push(Vec::new());
            }
            out.last_mut().expect("a column").push(HelpLine::Row(r));
        }
    }
    (out.len() <= cols && out.iter().all(|c| c.len() <= rows)).then_some(out)
}

/// The help (`?`): every key of the screen or panel it was opened on,
/// built from the keymap, grouped ([`GROUPS`]: Move, Decide, Look closer,
/// More, Finish), in as many columns as it takes and the terminal has room
/// for.
fn draw_help(f: &mut Frame, app: &App) {
    let t = &app.theme;
    let area = f.area();
    let (groups, hidden) = help_shown(app, help_groups(app, screen_actions(app)));
    // The last line, after a blank one: how many keys `?` again lists.
    let more = (hidden > 0).then(|| more_line(app, hidden));
    let more_h = if more.is_some() { 2 } else { 0 };
    let key_w = groups
        .iter()
        .flat_map(|(_, rows)| rows)
        .map(|r| r.keys.width())
        .max()
        .unwrap_or(0)
        .min(HELP_KEYS_MAX);
    let what_w = groups
        .iter()
        .flat_map(|(_, rows)| rows)
        .map(|r| r.what.width())
        .max()
        .unwrap_or(0);
    let natural = key_w + 2 + what_w;
    // Borders and a column of padding on each side.
    let room_w = (area.width as usize).saturating_sub(2 + 4);
    let room_h = (area.height as usize).saturating_sub(2 + more_h);
    let col_w = |n: usize| natural.min(room_w.saturating_sub((n - 1) * HELP_GAP) / n);
    let fits = |n: usize| n == 1 || col_w(n) >= HELP_COL_MIN;
    // The legend of the list's rows under the columns of a screen's keys,
    // when it fits.
    let legend = if help_panel(app).is_none() {
        help_legend(app)
    } else {
        Vec::new()
    };
    let legend_h = if legend.is_empty() {
        0
    } else {
        1 + legend.len()
    };
    // Groups kept whole and apart before cramming; then room left for the
    // legend, even if that takes another column; then fewest columns.
    let mut chosen = None;
    'search: for (blanks, split) in [(true, false), (false, false), (false, true)] {
        for room in [room_h.saturating_sub(legend_h), room_h] {
            for n in (1..=4).filter(|n| fits(*n)) {
                if let Some(cols) = help_columns(&groups, n, room, blanks, split) {
                    chosen = Some((n, cols));
                    break 'search;
                }
            }
        }
    }
    // Too many for the terminal: as many columns as fit, cut at the bottom.
    let (n, cols) = chosen.unwrap_or_else(|| {
        let n = (1..=4).filter(|n| fits(*n)).max().unwrap_or(1);
        let tall =
            help_columns(&groups, usize::MAX, room_h.max(1), false, true).unwrap_or_default();
        let mut cols: Vec<Vec<HelpLine>> = tall.into_iter().take(n).collect();
        if let Some(last) = cols.last_mut() {
            last.pop();
            last.push(HelpLine::Group("… a taller window shows more"));
        }
        (n, cols)
    });
    let cw = col_w(n);
    let col_h = cols.iter().map(Vec::len).max().unwrap_or(0);
    let with_legend = !legend.is_empty() && col_h + 1 + legend.len() <= room_h;
    let legend_h = if with_legend { 1 + legend.len() } else { 0 };
    let inner_h = col_h + legend_h + more_h;
    let legend_w = legend.iter().map(Line::width).max().unwrap_or(0);
    let mut inner_w = n * cw + (n - 1) * HELP_GAP;
    if with_legend {
        inner_w = inner_w.max(legend_w.min(room_w));
    }
    if let Some(more) = &more {
        inner_w = inner_w.max(more.width().min(room_w));
    }
    let r = centered(area, (inner_w + 4) as u16, (inner_h + 2) as u16);
    f.render_widget(Clear, r);
    let block = Block::new()
        .borders(Borders::ALL)
        .border_type(ratatui::widgets::BorderType::Rounded)
        .border_style(t.muted())
        .padding(ratatui::widgets::Padding::horizontal(1))
        .title(format!(" keys · {} ", screen_name(app)))
        .title_bottom(Line::styled(" any key closes ", t.muted()).right_aligned());
    let inner = block.inner(r);
    f.render_widget(block, r);
    for (i, col) in cols.iter().enumerate() {
        let x = inner.x + (i * (cw + HELP_GAP)) as u16;
        let rect = Rect::new(x, inner.y, (cw as u16).min(inner.width), inner.height);
        // Each column's keys only as wide as its own, leaving its text room.
        let key_w = col
            .iter()
            .filter_map(|l| match l {
                HelpLine::Row(r) => Some(r.keys.width()),
                _ => None,
            })
            .max()
            .unwrap_or(0)
            .min(key_w);
        let lines: Vec<Line> = col.iter().map(|l| help_line(app, l, key_w, cw)).collect();
        f.render_widget(Paragraph::new(lines), rect);
    }
    if with_legend {
        let y = inner.y + col_h as u16 + 1;
        let rect = Rect::new(
            inner.x,
            y,
            inner.width,
            inner.height.saturating_sub(col_h as u16 + 1),
        );
        f.render_widget(Paragraph::new(legend), rect);
    }
    // Any key closes it, and so does a click.
    if let Some([esc]) = crate::keymap::parse_label(fixed::ESC).as_deref() {
        target(app, area, Target::Key(esc.event()));
    }
    // But `?` again, or a click on the line that says so.
    if let Some(more) = more {
        let y = inner.y + (col_h + legend_h + 1) as u16;
        if y < inner.y + inner.height {
            let rect = Rect::new(inner.x, y, inner.width, 1);
            let key = app.keys.label(Action::HelpOpen);
            let rest = more[key.len()..].to_string();
            let line = Line::from(vec![
                Span::styled(key, t.accent()),
                Span::styled(rest, t.muted()),
            ]);
            f.render_widget(Paragraph::new(line), rect);
            target(app, rect, Target::Action(Action::HelpOpen));
        }
    }
}

/// Widest the help's key column gets; longer keys push their text.
const HELP_KEYS_MAX: usize = 13;
/// Narrowest a help column gets, and the cells between two.
const HELP_COL_MIN: usize = 30;
const HELP_GAP: usize = 3;

/// One line of a help column `w` wide, its keys right-aligned in `key_w`.
fn help_line(app: &App, l: &HelpLine, key_w: usize, w: usize) -> Line<'static> {
    let t = &app.theme;
    match l {
        HelpLine::Blank => Line::default(),
        HelpLine::Group(name) => Line::from(vec![
            Span::raw(" ".repeat(key_w + 2)),
            Span::styled(truncate(name, w.saturating_sub(key_w + 2)), t.bold()),
        ]),
        HelpLine::Row(r) => {
            let keys = format!("{:>key_w$}  ", r.keys);
            let room = w.saturating_sub(keys.width());
            let what = truncate(&r.what, room);
            if r.off {
                return Line::styled(format!("{keys}{what}"), t.muted());
            }
            Line::from(vec![Span::styled(keys, t.accent()), Span::raw(what)])
        }
    }
}

/// What the bars in front of the queue's rows mean, for the help: each in
/// its colour, with its words.
fn help_legend(app: &App) -> Vec<Line<'static>> {
    let t = &app.theme;
    let level = |l: Level, what: &'static str| {
        [
            Span::styled(l.bar(), slim::level_style(app, l)),
            Span::raw(format!(" {what}  ")),
        ]
    };
    vec![Line::from(
        [Span::styled("legend  ", t.muted())]
            .into_iter()
            .chain(level(Level::Attention, "close look"))
            .chain(level(Level::Look, "worth a look"))
            .chain(level(Level::Routine, "routine"))
            .chain(level(Level::Same, "accepted for you"))
            .collect::<Vec<_>>(),
    )]
}

/// A yes/no question, wrapped to at most three rows, and its keys: `y` or
/// enter says yes, anything else no.
fn draw_confirm(f: &mut Frame, app: &App, text: String) {
    let t = &app.theme;
    // The modal's border and padding take 6 columns.
    let w = (f.area().width.min(60) as usize).saturating_sub(6);
    let mut lines: Vec<Line> = wrap(&text, w)
        .into_iter()
        .take(3)
        .map(|l| Line::styled(l, t.bold()))
        .collect();
    let (keys, plain) = hint_line(
        app,
        &[
            hint(format!("{}/{}", fixed::YES, fixed::ENTER), "yes"),
            hint(fixed::ESC, "no"),
        ],
    );
    lines.push(Line::default());
    lines.push(keys);
    let rows = lines.len() as u16;
    let inner = modal(f, Paragraph::new(lines), 60, rows, t.accent());
    click_hints(f, app, inner, &plain);
}

/// The jump list (`/`): its title, the query being typed, the units it
/// lists with the selected one marked, and its keys.
fn draw_jump(f: &mut Frame, app: &App, query: &str, sel: usize) {
    let t = &app.theme;
    let area = f.area();
    let items = app.jump_items();
    let title = "Find a unit";
    let keys = vec![
        hint(format!("{} {}", fixed::ARROW_UP, fixed::ARROW_DOWN), "move"),
        hint(fixed::ENTER, "go"),
        hint(fixed::ESC, "close"),
    ];
    let box_w = area.width.saturating_sub(4).min(80);
    // The query and a rule above the list; a blank and the keys below it;
    // the borders.
    let head = 2;
    let want = head + items.len().max(1) + 2 + 2;
    let box_h = (want as u16).min(area.height.saturating_sub(2));
    if box_w < 20 || box_h < (head + 5) as u16 {
        f.render_widget(Clear, centered(area, box_w, box_h));
        return;
    }
    let r = centered(area, box_w, box_h);
    f.render_widget(Clear, r);
    let block = Block::new()
        .borders(Borders::ALL)
        .border_type(ratatui::widgets::BorderType::Rounded)
        .border_style(t.accent())
        .padding(ratatui::widgets::Padding::horizontal(1))
        .title(Span::styled(
            format!(" {} ", truncate(title, box_w.saturating_sub(6) as usize)),
            t.bold(),
        ));
    let inner = block.inner(r);
    f.render_widget(block, r);
    let w = inner.width as usize;
    let [top, list, _, keys_row] = Layout::vertical([
        Constraint::Length(head as u16),
        Constraint::Min(1),
        Constraint::Length(1),
        Constraint::Length(1),
    ])
    .areas(inner);
    // The end of the query stays in view, the cursor after it.
    let typed = sanitize(query);
    let room = w.saturating_sub(3);
    let skip = typed.width().saturating_sub(room);
    let shown: String = typed.chars().skip(skip).collect();
    let head_lines = vec![
        Line::from(vec![
            Span::styled("/ ", t.accent()),
            Span::raw(shown),
            Span::styled(" ", Style::new().add_modifier(Modifier::REVERSED)),
        ]),
        Line::styled("─".repeat(w), t.muted()),
    ];
    f.render_widget(Paragraph::new(head_lines), top);
    let rows = list.height as usize;
    let lines: Vec<Line> = if items.is_empty() {
        let empty = if query.is_empty() {
            "No units to find.".to_string()
        } else {
            format!("Nothing matches \"{}\".", sanitize(query))
        };
        vec![Line::styled(truncate(&empty, w), t.muted())]
    } else {
        let sel = sel.min(items.len() - 1);
        let first = (sel + 1).saturating_sub(rows);
        items
            .iter()
            .enumerate()
            .skip(first)
            .take(rows)
            .filter_map(|(i, &ui)| Some(jump_row(app, app.review.units.get(ui)?, i == sel, w)))
            .collect()
    };
    f.render_widget(Paragraph::new(lines), list);
    let (keys, plain) = hint_line(app, &keys);
    f.render_widget(Paragraph::new(keys), keys_row);
    click_hints(f, app, keys_row, &plain);
}

/// A unit in the jump list, `w` cells: the bar when `selected`, its
/// level's bar, its name and, muted, its file.
fn jump_row(app: &App, u: &crate::review::model::Unit, selected: bool, w: usize) -> Line<'static> {
    let t = &app.theme;
    let level = app.assessment(&u.id).map_or(Level::Routine, |a| a.level);
    let name = names::row_name(u);
    let file = names::file_name(&u.file);
    let name_w = w.saturating_sub(4).min(name.width());
    let file_w = w.saturating_sub(4 + name_w + 2);
    let style = if selected {
        t.accent().add_modifier(Modifier::BOLD)
    } else {
        t.text()
    };
    let mut spans = vec![
        Span::styled(if selected { "▌" } else { " " }, t.accent()),
        Span::styled(format!("{} ", level.bar()), slim::level_style(app, level)),
        Span::raw(" "),
        Span::styled(truncate(&name, name_w), style),
    ];
    if u.kind != crate::review::model::UnitKind::File && file_w > 0 {
        spans.push(Span::styled(
            format!("  {}", truncate(&file, file_w)),
            t.muted(),
        ));
    }
    Line::from(spans)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;
    use crate::keymap::{Edit, KeySpec, Keymap, Sheet, parse_keys, parse_label};
    use crate::review::model::{Decision, SessionRef};
    use std::collections::HashMap;

    /// Four pending units with an agent, the keys rebound as `over` says.
    fn app(over: &[(&str, &str)]) -> App {
        let over: HashMap<String, KeySpec> = over
            .iter()
            .map(|(id, key)| (id.to_string(), KeySpec::One(key.to_string())))
            .collect();
        let (keys, _) = Keymap::new(&over, 1000).unwrap();
        let core = crate::session::app::tests::app(4);
        let mut a = App::new(core.review, Config::default(), keys);
        a.has_agent = true;
        a.review.agent_session = Some(SessionRef::default());
        a.sel = 0;
        a
    }

    fn press(a: &mut App, keys: &str) {
        for k in parse_keys(keys).unwrap() {
            a.on_key(k.event());
        }
    }

    /// The bottom bar of `a` drawn `w` cells wide.
    fn bar(a: &App, w: u16) -> String {
        use ratatui::{Terminal, backend::TestBackend};
        let mut term = Terminal::new(TestBackend::new(w, 20)).unwrap();
        term.draw(|f| draw(f, a)).unwrap();
        let buf = term.backend().buffer();
        (0..w).map(|x| buf[(x, 19)].symbol()).collect()
    }

    #[test]
    fn the_bar_names_the_keys_that_matter_on_the_tree_and_in_the_pane() {
        let mut a = app(&[]);
        let queue = bar(&a, 110);
        assert!(
            queue.starts_with(" 4 pending   a accept · f flag · i note · l open · K ask  "),
            "{queue}"
        );
        assert!(queue.ends_with("  ? keys "), "{queue}");
        // The focus in the pane: no key opens, one goes back.
        press(&mut a, "l");
        let unit = bar(&a, 110);
        assert!(
            unit.starts_with(" 4 pending   a accept · f flag · i note · K ask · h back  "),
            "{unit}"
        );
        // The ask tile, typing: the key that ends it; then the one that
        // closes the tile. Its other keys are on its edge.
        press(&mut a, "K");
        let typing = bar(&a, 110);
        assert!(typing.starts_with(" 4 pending   esc done  "), "{typing}");
        press(&mut a, "<esc>");
        let tile = bar(&a, 110);
        assert!(tile.starts_with(" 4 pending   h close  "), "{tile}");
        press(&mut a, "h");
        assert_eq!(bar(&a, 110), unit);
        // Without an agent no key asks.
        a.has_agent = false;
        assert!(!bar(&a, 110).contains("ask"), "{}", bar(&a, 110));
    }

    #[test]
    fn the_bar_shows_the_keys_as_they_are_bound() {
        let mut a = app(&[("decide.accept", "e"), ("ask.open", "Q")]);
        let queue = bar(&a, 110);
        assert!(
            queue.contains("  e accept · f flag · i note · l open · Q ask  "),
            "{queue}"
        );
        press(&mut a, "l");
        let unit = bar(&a, 110);
        assert!(
            unit.contains("  e accept · f flag · i note · Q ask · h back  "),
            "{unit}"
        );
    }

    #[test]
    fn a_narrow_bar_drops_keys_from_the_right_and_keeps_the_counts_and_the_help() {
        let mut a = app(&[]);
        // Room for two keys between the counts and `? keys`.
        assert_eq!(bar(&a, 40), " 4 pending   a accept · f flag   ? keys ");
        // For one: a key is shown whole or not at all.
        assert_eq!(bar(&a, 31), " 4 pending   a accept   ? keys ");
        assert_eq!(bar(&a, 29), " 4 pending            ? keys ");
        // A status takes the right, as before; the keys what is left.
        a.status = "No more hunks above.".into();
        assert_eq!(
            bar(&a, 60),
            " 4 pending   a accept · f flag          No more hunks above."
        );
        // A sequence that waits, or a sheet over the screen: no keys.
        a.status.clear();
        press(&mut a, "g");
        assert!(!bar(&a, 110).contains("accept"), "{}", bar(&a, 110));
        press(&mut a, "<esc>");
        a.overlay = Overlay::ConfirmReset;
        assert!(!bar(&a, 110).contains("accept"), "{}", bar(&a, 110));
        // Every width draws.
        a.overlay = Overlay::None;
        for w in 1..=120 {
            assert_eq!(bar(&a, w).width(), w as usize, "{w}");
        }
    }

    #[test]
    fn a_click_on_a_key_in_the_bar_presses_it() {
        use crossterm::event::{KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
        let mut a = app(&[]);
        let x = bar(&a, 110).find("f flag").unwrap() as u16;
        a.on_mouse(MouseEvent {
            kind: MouseEventKind::Up(MouseButton::Left),
            column: x + 2,
            row: 19,
            modifiers: KeyModifiers::NONE,
        });
        assert_eq!(a.review.units[0].decision, Decision::Investigate);
        // The blank between two keys is no key.
        let mut a = app(&[]);
        let x = bar(&a, 110).find("a accept").unwrap() as u16;
        a.on_mouse(MouseEvent {
            kind: MouseEventKind::Up(MouseButton::Left),
            column: x + 8,
            row: 19,
            modifiers: KeyModifiers::NONE,
        });
        assert!(
            a.review
                .units
                .iter()
                .all(|u| u.decision == Decision::Pending)
        );
    }

    fn key(label: &str) -> crate::keymap::Key {
        match parse_label(label).as_deref() {
            Some([k]) => *k,
            other => panic!("{label} is not one key: {other:?}"),
        }
    }

    #[test]
    fn find_gives_where_text_is_drawn() {
        let rows = ["╭─────╮", "│ ⏎ go to · esc close"];
        let mut b = Buffer::empty(Rect::new(0, 0, 30, rows.len() as u16));
        for (y, r) in rows.iter().enumerate() {
            b.set_line(0, y as u16, &Line::raw(*r), 30);
        }
        assert_eq!(find(&b, b.area, "esc close"), Some(Rect::new(12, 1, 9, 1)));
        assert_eq!(find(&b, b.area, "⏎ go to"), Some(Rect::new(2, 1, 7, 1)));
        assert_eq!(find(&b, Rect::new(0, 0, 30, 1), "esc"), None);
    }

    #[test]
    fn fixed_labels_are_the_keys_the_modes_read() {
        let km = Keymap::default();
        for (label, sheet) in [(fixed::ENTER, Sheet::Confirm), (fixed::ESC, Sheet::Cancel)] {
            assert_eq!(km.sheet(key(label)), Some(sheet), "{label}");
        }
        for (label, edit) in [
            (fixed::ENTER, Edit::Submit),
            (fixed::ESC, Edit::Cancel),
            (fixed::ARROW_UP, Edit::Up),
            (fixed::ARROW_DOWN, Edit::Down),
            (fixed::RETRY, Edit::Retry),
            (fixed::TAB, Edit::Tab),
        ] {
            assert_eq!(km.edit(key(label)), edit, "{label}");
        }
        assert!(km.confirm(key(fixed::YES)));
        assert!(km.confirm(key(fixed::ENTER)));
        assert!(!km.confirm(key(fixed::ESC)));
    }
}
