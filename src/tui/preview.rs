//! The pane beside the queue's tree (below it on a narrow terminal): the
//! changes of the file under the cursor. Each of its listed units in line
//! order, in one text that scrolls: a head line (the level's bar, the
//! unit's name, and `accepted` or `flagged` once it is decided), what the agent says it
//! does, then its code change with the agent's statements written into it
//! (see [`super::diff`]), the change the agent proposes for it with the
//! keys that answer it, the reviewer's note and the answers to what the
//! reviewer asked about it. A file that is one whole
//! unit has no head line: the tree names it. On a directory the pane is
//! empty.
//!
//! `l` moves the focus into the pane (see [`crate::session::pane`]): its
//! edge is thick and in the accent, and nothing in its text is cut short
//! (why each unit has its level, every line of the summary, of the code
//! change and of a proposed hunk). On a narrow terminal it then takes the
//! tree's room too, under the file's name. `K` opens the ask tile
//! ([`super::tile`]) beside the code, or below it where that is narrow.
//!
//! Also the scrolling of a text cut to its rows.

use std::ops::Range;
use std::path::Path;

use crate::session::names;
use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Borders, Paragraph};

use super::app::{App, Target};
use super::{slim, tile};
use crate::review::model::{Decision, Prep, Unit, UnitKind, UnitStatus};
use crate::util::{truncate, wrap};

/// Width at which the pane sits beside the list.
const SIDE_WIDTH: u16 = 110;
/// The list never gets fewer rows than this when a bottom pane is drawn.
const MIN_LIST_ROWS: u16 = 3;
/// Bounds of a bottom pane, its top edge included.
const MIN_PANE_ROWS: u16 = 5;
const MAX_PANE_ROWS: u16 = 24;
/// Narrowest list beside the pane; it is never wider than [`SIDE_LIST_MOST`].
const MIN_SIDE_LIST: u16 = 24;
/// Widest list beside the pane, in percent: the code change gets the rest.
const SIDE_LIST_MOST: u32 = 45;
/// From this width the ask tile sits beside the code, else below it.
const TILE_BESIDE: u16 = 110;
/// Most lines of what the agent says a unit does, over its code.
const SUMMARY_LINES: usize = 2;
/// Most lines of a proposed hunk the pane shows; the rest is counted.
const HUNK_LINES: usize = 12;
/// Narrowest room for a proposed hunk's rows.
const MIN_HUNK_WIDTH: usize = 8;
/// Cells a unit's text is indented by: under its name, past the bar and
/// the level's bar.
const UNDER_NAME: usize = 3;

/// Which edge of the list the pane sits on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pane {
    Side,
    Bottom,
}

/// What the list needs to show all of itself: its width (every row whole)
/// and its rows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ListSize {
    pub width: u16,
    pub rows: u16,
}

impl ListSize {
    /// A list that takes all the room it is given.
    pub const FULL: ListSize = ListSize {
        width: u16::MAX,
        rows: u16::MAX,
    };

    /// The size of `app`'s queue, as far as a layout of `area` needs it.
    pub fn of(app: &App, area: Rect) -> ListSize {
        if area.width >= SIDE_WIDTH {
            let width = slim::fit_width(app).min(u16::MAX as usize) as u16;
            return ListSize {
                width,
                ..ListSize::FULL
            };
        }
        // Every row of the tree is a line: a list this long takes all it gets.
        if app.rows().len() >= area.height as usize {
            return ListSize::FULL;
        }
        ListSize {
            rows: slim::build_queue(app, area.width).lines.len() as u16,
            ..ListSize::FULL
        }
    }
}

/// Splits `area` into the list and the pane, which is always there unless
/// the area is too small to hold one. At 110 columns or more the pane sits
/// beside the list, and the list is as wide as `list` needs, at least 24
/// columns and at most 45%. Otherwise the pane sits below and takes about
/// 60% of the height (5 to 24 rows), and more when the list leaves more
/// free; the list keeps its rows, at least 3. A pane under 2 rows is not
/// drawn.
pub fn layout_fit(area: Rect, list: ListSize) -> (Rect, Option<(Rect, Pane)>) {
    if area.width == 0 || area.height == 0 {
        return (area, None);
    }
    if area.width >= SIDE_WIDTH {
        let most = (u32::from(area.width) * SIDE_LIST_MOST / 100) as u16;
        let width = list.width.clamp(MIN_SIDE_LIST, most);
        let [list, pane] =
            Layout::horizontal([Constraint::Length(width), Constraint::Min(0)]).areas(area);
        return (list, Some((pane, Pane::Side)));
    }
    let wanted = (area.height * 3 / 5).clamp(MIN_PANE_ROWS, MAX_PANE_ROWS);
    let free = area.height.saturating_sub(list.rows.max(MIN_LIST_ROWS));
    let rows = wanted
        .max(free)
        .min(area.height.saturating_sub(MIN_LIST_ROWS));
    if rows < 2 {
        return (area, None);
    }
    let [list, pane] = Layout::vertical([Constraint::Min(1), Constraint::Length(rows)]).areas(area);
    (list, Some((pane, Pane::Bottom)))
}

/// The queue and the pane for `app` in `area`. With the focus in the
/// pane, the pane has all of a narrow `area`, and of any while it is
/// zoomed: the list has no room then.
pub fn layout_of(app: &App, area: Rect) -> (Rect, Option<(Rect, Pane)>) {
    let alone = app.in_pane() && (app.pane.zoom || area.width < SIDE_WIDTH);
    if alone && area.height >= 2 {
        let none = Rect::new(area.x, area.y, area.width, 0);
        return (none, Some((area, Pane::Bottom)));
    }
    layout_fit(area, ListSize::of(app, area))
}

/// `text` wrapped to `w` after a two-column `mark`, `indent` cells in, the
/// rest under the text. The mark and the text are styled apart.
fn marked(
    mark: &str,
    text: &str,
    w: usize,
    (mark_style, text_style): (Style, Style),
    indent: usize,
) -> Vec<Line<'static>> {
    let pad = " ".repeat(indent);
    wrap(text, w.saturating_sub(indent + 2))
        .into_iter()
        .enumerate()
        .map(|(k, l)| {
            let lead = if k == 0 {
                Span::styled(format!("{pad}{mark} "), mark_style)
            } else {
                Span::raw(format!("{pad}  "))
            };
            Line::from(vec![lead, Span::styled(l, text_style)])
        })
        .collect()
}

/// `text` wrapped to `w` in at most [`SUMMARY_LINES`] lines; when cut, the
/// last ends in `…`.
fn summary_lines(text: &str, w: usize) -> Vec<String> {
    let mut lines = wrap(text, w);
    if lines.len() > SUMMARY_LINES {
        lines.truncate(SUMMARY_LINES);
        if let Some(last) = lines.last_mut() {
            *last = format!("{}…", truncate(last, w.saturating_sub(1)));
        }
    }
    lines
}

/// Does `u` say in its summary what `above`, the unit shown directly
/// above it in the same file, says already? The units of one file often
/// share a summary: it is shown once.
pub fn repeats(above: Option<&Unit>, u: &Unit) -> bool {
    let said = |u: &Unit| u.summary.as_deref().map(str::trim).map(str::to_owned);
    said(u).is_some() && above.and_then(said) == said(u)
}

/// Why `u` has its level, `indent` cells in: the rules that set the level,
/// in the level's colour, then its written reasons (`Unit::reasons`:
/// expensive to undo, what the commits or PR
/// description don't mention), each wrapped behind a muted `·`.
pub fn check_lines(app: &App, u: &Unit, w: usize, indent: usize) -> Vec<Line<'static>> {
    let t = &app.theme;
    let mut lines = Vec::new();
    if let Some(a) = app.assessment(&u.id)
        && !a.reasons.is_empty()
    {
        let level = a.level.shown(u.auto_accepted());
        // No bar of its own: the head line above has the level's.
        let pad = " ".repeat(indent);
        let style = slim::level_style(app, level);
        for l in wrap(&a.reasons.join(" · "), w.saturating_sub(indent)) {
            lines.push(Line::styled(format!("{pad}{l}"), style));
        }
    }
    for r in &u.reasons {
        lines.extend(marked("·", r, w, (t.muted(), t.text()), indent));
    }
    lines
}

/// `line` behind the bar that marks what the agent wrote, `indent` cells in.
pub fn barred(app: &App, line: Line<'static>, indent: usize) -> Line<'static> {
    let mut spans = vec![
        Span::raw(" ".repeat(indent)),
        Span::styled("┃ ", app.theme.agent()),
    ];
    spans.extend(line.spans);
    Line::from(spans).style(line.style)
}

/// What the pane says while the agent writes a proposed change.
pub const WRITING: &str = "writing a proposed change…";

/// The change the agent proposes for `u` as the pane shows it under the
/// unit's code, `indent` cells in and at most `w` wide, as blocks. While
/// it is written, one muted line with a spinner (in `full`, also what the
/// agent is doing). With hunks not put in
/// yet (and the unit not accepted), behind one accent bar: `proposed ·`
/// and its summary, then each open hunk as the code change draws its rows
/// (its `file:lines` first when it is in another file, a warning when its
/// file doesn't parse with it), at most [`HUNK_LINES`] lines of each
/// unless `full` (the bottom bar names the keys that answer it). With every hunk
/// done, `put in` (`suggested` on a pull request). Nothing for a
/// proposal without hunks: the agent found nothing to change.
pub fn proposal_blocks(
    app: &App,
    u: &Unit,
    w: usize,
    indent: usize,
    full: bool,
) -> Vec<Vec<Line<'static>>> {
    use crate::fix::HunkState;
    use crate::review::model::{DiveKind, Risk};
    use crate::session::{fix, tools};
    let t = &app.theme;
    let pad = " ".repeat(indent);
    let room = w.saturating_sub(indent);
    let plain = |text: &str, style: Style| Line::styled(truncate(text, room), style);
    let one = |l: Line<'static>| vec![vec![indented(l, indent)]];
    if tools::pending(u, DiveKind::Fix) {
        let mut text = format!("{WRITING} {}", app.spinner());
        if let Some(doing) = app
            .progress
            .get(&(u.id.clone(), DiveKind::Fix))
            .filter(|_| full)
        {
            text.push_str(&format!(" · {doing}"));
        }
        return one(plain(&text, t.muted()));
    }
    let Some(p) = fix::proposal(u).filter(|p| !p.hunks.is_empty()) else {
        return Vec::new();
    };
    let open = p.open();
    if open.is_empty() {
        let suggested = p.hunks.iter().any(|h| h.state == HunkState::Suggested);
        let word = fix::state_word(if suggested {
            HunkState::Suggested
        } else {
            HunkState::Applied
        });
        return one(plain(word, t.ok()));
    }
    if u.decision == Decision::Accepted {
        return Vec::new();
    }
    let inner = room.saturating_sub(2);
    let bar = |l: Line<'static>| {
        let mut spans = vec![Span::raw(pad.clone()), Span::styled("▎ ", t.accent())];
        spans.extend(l.spans);
        Line::from(spans).style(l.style)
    };
    let quiet = |text: &str| Line::styled(truncate(text, inner), t.muted());
    let mut blocks: Vec<Vec<Line<'static>>> = Vec::new();
    for l in summary_lines(&format!("proposed · {}", p.summary), inner) {
        blocks.push(vec![bar(Line::styled(l, t.text()))]);
    }
    for (k, &i) in open.iter().enumerate() {
        let h = &p.hunks[i];
        if k > 0 {
            blocks.push(vec![bar(Line::default())]);
        }
        if h.file != u.file {
            blocks.push(vec![bar(quiet(&fix::place(h)))]);
        }
        if !h.parses {
            let warn = truncate(fix::NO_PARSE, inner);
            blocks.push(vec![bar(Line::styled(warn, t.risk(Risk::Medium)))]);
        }
        // Too narrow for a row of code: the head says it.
        if inner < MIN_HUNK_WIDTH {
            continue;
        }
        let rows = super::diff::proposed_rows(app, h, inner);
        let most = if full { usize::MAX } else { HUNK_LINES };
        let (total, mut shown, mut lines) = (rows.len(), 0, 0usize);
        for row in rows {
            if shown > 0 && lines.saturating_add(row.len()) > most {
                break;
            }
            lines += row.len();
            shown += 1;
            blocks.push(row.into_iter().take(most).map(&bar).collect());
        }
        if shown < total {
            let left = total - shown;
            let s = if left == 1 { "" } else { "s" };
            blocks.push(vec![bar(quiet(&format!("… {left} more line{s}")))]);
        }
    }
    blocks
}

/// Notes how far what has the focus, `h` rows, can scroll: the scroll
/// keys go by it.
pub fn keep_scroll(app: &App, max: usize, h: usize) {
    app.detail_max_scroll.set(max);
    app.detail_rows.set(h);
}

/// What [`scroll_rows`] made of the blocks.
pub struct Scroll {
    pub lines: Vec<Line<'static>>,
    /// The offset asked for, no further than `max`.
    pub offset: usize,
    /// How far the blocks can scroll.
    pub max: usize,
    /// Lines of the blocks above the first one shown.
    pub above: usize,
    /// Which of `lines` are the blocks': the rest say what is cut.
    pub shown: Range<usize>,
}

/// `blocks` in `h` rows, from line `offset` on. A block shows whole or not
/// at all (a wrapped code row is one block), unless it alone is taller
/// than the rows. While something is cut, the first row says how much is
/// above and the last how much is left and which key scrolls, with
/// `editor` also the editor's key. Hints sit after `indent` cells and take
/// at most `w`.
pub fn scroll_rows(
    app: &App,
    blocks: Vec<Vec<Line<'static>>>,
    w: usize,
    h: usize,
    indent: usize,
    editor: bool,
    offset: usize,
) -> Scroll {
    use crate::keymap::Action;
    let total: usize = blocks.iter().map(Vec::len).sum();
    let starts: Vec<usize> = blocks
        .iter()
        .scan(0, |at, b| {
            let start = *at;
            *at += b.len();
            Some(start)
        })
        .collect();
    // The row that says what is above, when there is room for it.
    let head = usize::from(h >= 3);
    // Scrolled furthest, the last block is at the bottom: the first start
    // from which the rest fits under that row.
    let max = if total <= h {
        0
    } else {
        starts
            .iter()
            .copied()
            .find(|&s| s > 0 && total - s + head <= h)
            .unwrap_or_else(|| starts.last().copied().unwrap_or(0))
    };
    let offset = offset.min(max);
    // The first block that starts at the offset or after it.
    let first = starts.iter().position(|&s| s >= offset).unwrap_or(0);
    let above = starts.get(first).copied().unwrap_or(0);
    let k = |a| app.keys.label(a);
    let plural = |n: usize| if n == 1 { "" } else { "s" };
    let hint = |text: String| {
        Line::styled(
            format!("{}{}", " ".repeat(indent), truncate(&text, w)),
            app.theme.muted(),
        )
    };
    let mut out = Vec::new();
    let mut top = 0;
    if above > 0 && head > 0 {
        out.push(hint(format!(
            "… {above} line{} above · {} scroll up",
            plural(above),
            k(Action::ScrollHalfUp)
        )));
        top = 1;
    }
    let rest = total - above;
    // Keep a row for what is left when not everything fits.
    let budget = if rest + top <= h {
        h - top
    } else {
        h.saturating_sub(top + 1)
    };
    let mut used = 0;
    for b in blocks.into_iter().skip(first) {
        if used + b.len() > budget {
            if used == 0 {
                // A block too tall for the room: as much of it as fits.
                out.extend(b.into_iter().take(budget));
                used = budget;
            }
            break;
        }
        used += b.len();
        out.extend(b);
    }
    let left = rest - used;
    let shown = top..top + used;
    if left > 0 && h > top {
        let mut more = format!(
            "… {left} more line{} · {} scroll",
            plural(left),
            k(Action::ScrollHalfDown)
        );
        if editor {
            more.push_str(&format!(" · {} editor", k(Action::GotoEditor)));
        }
        out.push(hint(more));
    }
    Scroll {
        lines: out,
        offset,
        max,
        above,
        shown,
    }
}

/// The changes of a file as the pane draws them.
#[derive(Default)]
pub struct FileText {
    /// Its rows, each the lines it wraps into (see [`scroll_rows`]).
    pub blocks: Vec<Vec<Line<'static>>>,
    /// The line each unit starts at, by its position in the queue's order.
    pub starts: Vec<(usize, usize)>,
    /// The line each hunk of the code changes starts at.
    pub hunks: Vec<usize>,
    /// The line the change proposed for a unit starts at, by the unit's
    /// position in the queue's order.
    pub proposed: Vec<(usize, usize)>,
    /// Each finding's box: the unit's position in the queue's order, which
    /// of its findings, and the box's last line.
    pub findings: Vec<(usize, usize, usize)>,
    /// How many lines the blocks hold.
    lines: usize,
}

impl FileText {
    fn push(&mut self, block: Vec<Line<'static>>) {
        self.lines += block.len();
        self.blocks.push(block);
    }
}

/// `advice · K shows it`, muted, once the agent gave its advice on `u`:
/// the ask tile has it.
fn advice_line(app: &App, u: &Unit) -> Option<Line<'static>> {
    use crate::keymap::Action;
    use crate::review::model::DiveKind;
    let key = app.keys.label(Action::AskOpen);
    let given = u.dive.results.contains_key(&DiveKind::Recommend);
    (given && !key.is_empty())
        .then(|| Line::styled(format!("advice · {key} shows it"), app.theme.muted()))
}

/// A unit's head line in the pane, `w` cells: the level's bar, its name
/// (struck through when the change removes it), then `accepted` once it
/// is, `flagged`, a spinner while it is described.
/// An accepted unit's line is muted.
///
/// The `selected` unit has the selection's background over the whole
/// line while the pane has the focus (`lit`): the background is on the
/// side the keys go to, the tree's row or this line. Without the focus
/// (and without colour) a `▌` before the bar marks it instead.
pub(super) fn head_line(
    app: &App,
    pos: usize,
    u: &Unit,
    selected: bool,
    lit: bool,
    w: usize,
) -> Line<'static> {
    let t = &app.theme;
    let level = app.shown_level(app.order[pos]);
    let done = u.decision == Decision::Accepted;
    let mut tail = Vec::new();
    match u.decision {
        Decision::Accepted => tail.push(Span::styled(" accepted", t.muted())),
        Decision::Investigate => tail.push(Span::styled(" flagged", t.badge_investigate())),
        Decision::Pending => {}
    }
    if u.prep == Prep::Pending {
        tail.push(Span::styled(format!(" {}", app.spinner()), t.muted()));
    }
    let tail_w: usize = tail.iter().map(Span::width).sum();
    let name = truncate(&names::row_name(u), w.saturating_sub(UNDER_NAME + tail_w));
    let mut name_style = if done { t.muted() } else { t.bold() };
    if u.status == UnitStatus::Removed {
        name_style = name_style.add_modifier(Modifier::CROSSED_OUT);
    }
    let bar_style = if done {
        t.muted()
    } else {
        slim::bar_style(app, level)
    };
    let behind = (selected && lit && !t.mono()).then(|| t.selected_entry());
    let mut spans = vec![
        match (selected, behind.is_some(), lit) {
            (true, false, true) => Span::styled("▌", t.accent()),
            (true, false, false) => Span::styled("▌", t.muted()),
            _ => Span::raw(" "),
        },
        Span::styled(format!("{} ", level.bar()), bar_style),
        Span::styled(name, name_style),
    ];
    spans.extend(tail);
    let mut line = Line::from(spans);
    if let Some(bg) = behind {
        let pad = w.saturating_sub(line.width());
        line.spans.push(Span::raw(" ".repeat(pad)));
        for s in &mut line.spans {
            s.style = s.style.patch(bg);
        }
    }
    line
}

/// `line` after `by` blank cells.
fn indented(line: Line<'static>, by: usize) -> Line<'static> {
    let mut spans = vec![Span::raw(" ".repeat(by))];
    spans.extend(line.spans);
    Line::from(spans).style(line.style)
}

/// The changes of `file`, `w` cells wide: its listed units in line order,
/// a blank line between them. Of each: its head line (none for a file that
/// is one whole unit, which the tree names), what the agent says it does
/// in at most [`SUMMARY_LINES`] lines (or why it has no behavior change;
/// not when the unit above it says the same, see [`repeats`]),
/// its code change with the statements written into it (listed when its
/// code can't be shown), the change proposed for it ([`proposal_blocks`]),
/// the reviewer's note, the answers to what the reviewer asked about it,
/// and that the agent gave its advice ([`advice_line`]).
///
/// In `full` (the focus is in the pane) nothing is cut short: why each
/// unit has its level ([`check_lines`]) is under its head line, the
/// summary has all its lines, and the code change every changed line, not
/// only the ones a statement cites.
pub fn file_text(app: &App, file: &Path, w: usize, full: bool) -> FileText {
    let t = &app.theme;
    let at = app.file_units(file);
    let several = at.len() > 1;
    let mut text = FileText::default();
    let body_w = w.saturating_sub(UNDER_NAME);
    let mut above: Option<&Unit> = None;
    for pos in at {
        let u = &app.review.units[app.order[pos]];
        let repeated = repeats(above, u);
        above = Some(u);
        if !text.blocks.is_empty() {
            text.push(vec![Line::default()]);
        }
        text.starts.push((pos, text.lines));
        if several || u.kind != UnitKind::File {
            // With the focus in the pane the cursor is always shown.
            let selected = (several || full) && pos == app.sel;
            text.push(vec![head_line(app, pos, u, selected, full, w)]);
        }
        if full {
            for l in check_lines(app, u, w, UNDER_NAME) {
                text.push(vec![l]);
            }
        }
        let said = u.summary.as_deref().map(|s| (s, t.text()));
        let said = said.or(u.nbc_reason.as_deref().map(|s| (s, t.muted())));
        if let Some((s, style)) = said.filter(|_| !repeated) {
            let lines = if full {
                wrap(s, body_w)
            } else {
                summary_lines(s, body_w)
            };
            for l in lines {
                text.push(vec![indented(Line::styled(l, style), UNDER_NAME)]);
            }
        }
        let notes = if full {
            super::diff::Notes::Full
        } else {
            super::diff::Notes::Inline
        };
        let code = super::diff::code_change_of(app, u, body_w, notes);
        let first = text.lines;
        let mut at = Vec::with_capacity(code.blocks.len());
        for (k, block) in code.blocks.into_iter().enumerate() {
            at.push(text.lines);
            text.push(block.into_iter().map(|l| indented(l, UNDER_NAME)).collect());
            if let Some(&(n, _)) = code.findings.iter().find(|(_, b)| *b == k) {
                text.findings.push((pos, n, text.lines - 1));
            }
        }
        (text.hunks).extend(code.hunks.iter().filter_map(|&h| at.get(h).copied()));
        if text.lines == first && u.prep == Prep::Ready {
            // No code to write them into: the statements, listed.
            for l in slim::statement_lines(app, u, body_w, 0) {
                text.push(vec![indented(l, UNDER_NAME)]);
            }
        }
        // The change proposed for what was found, with the finding.
        text.proposed.push((pos, text.lines));
        for block in proposal_blocks(app, u, w, UNDER_NAME, full) {
            text.push(block);
        }
        // What the reviewer wrote and asked: seen where the code is. Not
        // what the open ask tile shows beside it.
        let in_tile = app.ask_open() && pos == app.sel;
        let asked = if in_tile {
            Vec::new()
        } else {
            let mut asked = super::ask::note_lines(app, &u.id, body_w);
            asked.extend(advice_line(app, u));
            asked
        };
        let own = super::notes::card(app, u, body_w).into_iter().chain(asked);
        for l in own {
            text.push(vec![indented(l, UNDER_NAME)]);
        }
    }
    text
}

/// Draw the pane into `area`: the changes of the file under the cursor
/// (see [`file_text`]), and with the focus in it the ask tile when that is
/// open. A rule shows where the list ends; with the focus on the code it
/// is thick and in the accent, and one on top names the file while the
/// pane has the list's room too. Zoomed (`zz`), only what has the focus
/// shows. Nothing on a directory.
pub fn draw_pane(f: &mut Frame, app: &App, area: Rect, pane: Pane) {
    if area.width < 4 || area.height < 2 {
        return;
    }
    // The wheel over the pane scrolls its code; a click moves the focus
    // there. The ask tile is a target of its own on top.
    app.targets.borrow_mut().push((area, Target::Detail));
    let t = &app.theme;
    let focus = app.in_pane();
    let on_ask = focus && app.pane.ask && app.pane.on_ask;
    let lit = focus && !on_ask;
    let edge = match pane {
        Pane::Side => Borders::LEFT,
        Pane::Bottom => Borders::TOP,
    };
    let mut block = Block::new().borders(edge).border_style(t.muted());
    if lit {
        block = block
            .border_type(BorderType::Thick)
            .border_style(t.accent());
    }
    let inner = block.inner(area);
    // With no tree beside it the pane says which file it shows.
    if let (true, Pane::Bottom, Some(u)) = (focus, pane, app.selected()) {
        let room = (area.width as usize).saturating_sub(4);
        let name = slim::fit_path(&u.file.display().to_string(), room);
        block = block.title(Line::styled(format!(" {name} "), t.bold()));
    }
    f.render_widget(block, area);
    let Some(u) = app.selected() else {
        app.pane_unit.take();
        return;
    };
    if inner.width < 2 || inner.height == 0 {
        return;
    }
    let (code, ask) = match (focus && app.pane.ask, app.pane.zoom) {
        (false, _) => (Some(inner), None),
        (true, true) if on_ask => (None, Some(inner)),
        (true, true) => (Some(inner), None),
        (true, false) => {
            let (code, ask) = with_tile(inner, |w| tile::small_height(app, u, w));
            (Some(code), Some(ask))
        }
    };
    if let Some(r) = code {
        draw_code(f, app, u, r, lit || !focus, focus);
    }
    if let Some(r) = ask {
        tile::draw(f, app, u, r, on_ask);
    }
}

/// `area` cut for the code and the ask tile: the tile beside the code
/// from [`TILE_BESIDE`] columns, each half of them; else below it, with
/// about half of the rows. A tile that is `small` (at its width) takes
/// only the rows it needs: beside the code the rest is blank, below it
/// the code has them.
fn with_tile(area: Rect, small: impl Fn(u16) -> Option<u16>) -> (Rect, Rect) {
    if area.width >= TILE_BESIDE {
        let [code, ask] =
            Layout::horizontal([Constraint::Ratio(1, 2), Constraint::Ratio(1, 2)]).areas(area);
        let h = small(ask.width).map_or(ask.height, |h| h.min(ask.height));
        return (code, Rect::new(ask.x, ask.y, ask.width, h));
    }
    let h = small(area.width)
        .unwrap_or(area.height / 2)
        .min(area.height);
    let [code, ask] = Layout::vertical([Constraint::Min(0), Constraint::Length(h)]).areas(area);
    (code, ask)
}

/// The changes of the file of `u`, the selected unit, in `area`, scrolled
/// where they were left; in `full` with the focus in the pane. When a jump
/// put the cursor on a unit that isn't its file's lead, or a move over the
/// units put it on one, that unit is scrolled into view; `<space>e`
/// scrolls to the change proposed for it. With `keys` the scroll keys go
/// by this text.
fn draw_code(f: &mut Frame, app: &App, u: &Unit, area: Rect, keys: bool, full: bool) {
    if area.width < 2 || area.height == 0 {
        return;
    }
    let w = (area.width - 1) as usize;
    let h = area.height as usize;
    let text = file_text(app, &u.file, w, full);
    // A unit just jumped to starts the pane, unless the file starts with
    // it; one the cursor moved to over the units always does. Not one a
    // scroll came to: the text stays where it is.
    let mut offset = app.detail_offset();
    let moved = app.pane_unit.replace(u.id.clone()) != u.id;
    let followed = app.pane.followed.take();
    let at = |rows: &[(usize, usize)]| rows.iter().find(|(pos, _)| *pos == app.sel).map(|r| r.1);
    // The focus came or went: the text has more (fewer) lines now. The
    // selected unit stays where it was on screen.
    if app.pane.full.replace(full) != full
        && let (Some(old), Some(new)) = (at(&app.pane.starts.borrow()), at(&text.starts))
    {
        offset = (new + offset).saturating_sub(old);
    }
    if app.pane_reveal.take() || (moved && !followed && !app.on_lead()) {
        offset = at(&text.starts).unwrap_or(offset);
    }
    if app.pane.reveal_fix.take() {
        offset = at(&text.proposed).unwrap_or(offset);
    }
    *app.pane.starts.borrow_mut() = text.starts;
    *app.pane.hunks.borrow_mut() = text.hunks;
    *app.pane.findings.borrow_mut() = text.findings;
    let s = scroll_rows(app, text.blocks, w, h, 1, full, offset);
    app.detail_scroll.borrow_mut().1 = s.offset;
    app.pane.text_max.set(s.max);
    if keys {
        keep_scroll(app, s.max, h);
    }
    f.render_widget(Paragraph::new(s.lines), area);
}

/// The first `h` of `lines`; when some are left out, the last row says so.
pub(super) fn cut(app: &App, mut lines: Vec<Line<'static>>, h: usize) -> Vec<Line<'static>> {
    if lines.len() > h && h > 0 {
        lines.truncate(h - 1);
        lines.push(Line::styled(" …", app.theme.muted()));
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::review::model::Decision;

    fn layout(area: Rect) -> (Rect, Option<(Rect, Pane)>) {
        layout_fit(area, ListSize::FULL)
    }

    fn r(w: u16, h: u16) -> Rect {
        Rect::new(0, 0, w, h)
    }

    #[test]
    fn wide_splits_horizontally() {
        let (l, p) = layout(r(110, 20));
        let (p, pane) = p.unwrap();
        assert_eq!(pane, Pane::Side);
        assert_eq!(l.width + p.width, 110);
        assert_eq!(p.x, l.width);
        // The list takes at most 45%: 49 of 110.
        assert_eq!(p.width, 61);
        assert_eq!(p.height, 20);
        assert_eq!(layout(r(109, 20)).1.map(|x| x.1), Some(Pane::Bottom));
    }

    #[test]
    fn narrow_gets_a_bottom_pane_sized_to_the_height() {
        for (h, want) in [
            (20u16, 12u16),
            (22, 13),
            (28, 16),
            (30, 18),
            (60, 24),
            (12, 7),
        ] {
            let (l, p) = layout(r(100, h));
            let (p, pane) = p.unwrap();
            assert_eq!(pane, Pane::Bottom, "h {h}");
            assert_eq!(p.height, want, "h {h}");
            assert_eq!(l.height + p.height, h);
            assert_eq!(p.y, l.height);
        }
    }

    #[test]
    fn the_list_keeps_three_rows_and_the_pane_shrinks_first() {
        for h in 5u16..=11 {
            let (l, p) = layout(r(100, h));
            let (p, _) = p.unwrap();
            assert!(l.height >= 3, "h {h}");
            assert_eq!(p.height, (h - 3).min((h * 3 / 5).max(5)), "h {h}");
        }
        // Under 2 spare rows there is no pane at all.
        for h in 0u16..=4 {
            assert!(layout(r(100, h)).1.is_none(), "h {h}");
        }
    }

    #[test]
    fn beside_the_list_the_pane_gets_what_the_list_does_not_need() {
        let size = |width| ListSize {
            width,
            ..ListSize::FULL
        };
        for (w, need, want) in [
            (120u16, 20u16, 24u16),
            (120, 30, 30),
            (120, 90, 54),
            (110, 0, 24),
            (200, 70, 70),
        ] {
            let (l, p) = layout_fit(r(w, 30), size(need));
            let (p, pane) = p.unwrap();
            assert_eq!(pane, Pane::Side);
            assert_eq!(l.width, want, "{w} {need}");
            assert_eq!((p.x, p.width), (want, w - want), "{w} {need}");
        }
        // A list of unknown size gets the most it can.
        assert_eq!(layout(r(120, 30)).0.width, 54);
    }

    #[test]
    fn below_a_short_list_the_pane_takes_the_free_rows() {
        let size = |rows| ListSize {
            rows,
            ..ListSize::FULL
        };
        for (h, rows, want) in [
            (28u16, 3u16, 25u16),
            (28, 10, 18),
            // Not less than the usual share of about 60%.
            (28, 13, 16),
            (40, 14, 26),
            // The list keeps 3 rows, on tiny terminals too.
            (40, 2, 37),
            (5, 1, 2),
        ] {
            let (l, p) = layout_fit(r(100, h), size(rows));
            let (p, _) = p.unwrap();
            assert_eq!(p.height, want, "h {h} rows {rows}");
            assert_eq!(l.height + p.height, h);
        }
    }

    #[test]
    fn wide_wins_over_tall() {
        let (_, p) = layout(r(150, 50));
        assert_eq!(p.unwrap().1, Pane::Side);
    }

    #[test]
    fn degenerate_areas_never_panic() {
        for (w, h) in [
            (0, 0),
            (0, 10),
            (10, 0),
            (1, 1),
            (10, 3),
            (110, 1),
            (3, 200),
        ] {
            let (l, p) = layout(r(w, h));
            assert!(l.width <= w && l.height <= h);
            if let Some((p, _)) = p {
                assert!(p.width <= w && p.height <= h);
            }
        }
        assert!(layout(r(0, 0)).1.is_none());
        assert!(layout(r(10, 0)).1.is_none());
    }

    fn app(with_unit: bool) -> App {
        use crate::config::Config;
        use crate::keymap::Keymap;
        use crate::review::model::{Range, Review, Unit, UnitKind, UnitStatus};
        use std::path::PathBuf;
        let units = if with_unit {
            vec![Unit {
                id: "f.rs::my_symbol".into(),
                file: PathBuf::from("src/f.rs"),
                symbol: "my_symbol".into(),
                kind: UnitKind::Function,
                status: UnitStatus::Changed,
                old_range: None,
                new_range: Some(Range::new(1, 5)),
                nested: Vec::new(),
                renamed_from: None,
                fingerprint: String::new(),
                changes: Vec::new(),
                prep: Prep::Unavailable,
                callers: vec!["caller_fn".into()],
                callees: Vec::new(),
                decision: Decision::Accepted,
                summary: Some("Does a thing".into()),
                explain: None,
                nbc_reason: None,
                dive: Default::default(),
                accepted_by: None,
                reasons: Vec::new(),
                dive_pending: Default::default(),
                checks: Default::default(),
                security: Vec::new(),
                signature: None,
            }]
        } else {
            Vec::new()
        };
        let review = Review {
            id: "x".into(),
            repo_root: PathBuf::from("/r"),
            base: "b".into(),
            head: "h".into(),
            head_commit: "h".into(),
            agent_session: None,
            pr: None,
            intent: Default::default(),
            created_at: chrono::Utc::now(),
            files: Vec::new(),
            units,
            skipped: Vec::new(),
            graph: Default::default(),
            questions: Vec::new(),
            version: 0,
            history: Default::default(),
            branch: None,
            cursor: None,
            severity: None,
            flow: Default::default(),
        };
        App::new(review, Config::default(), Keymap::default())
    }

    fn render(app: &App, w: u16, h: u16, pane: Pane) -> String {
        use ratatui::{Terminal, backend::TestBackend};
        let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
        term.draw(|f| draw_pane(f, app, f.area(), pane)).unwrap();
        let buf = term.backend().buffer().clone();
        (0..h)
            .map(|y| {
                (0..w)
                    .map(|x| buf[(x, y)].symbol().to_string())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn the_pane_shows_the_unit_under_the_cursor_and_what_the_agent_says() {
        let app = app(true);
        for (pane, w, h) in [(Pane::Side, 50, 20), (Pane::Bottom, 100, 8)] {
            let out = render(&app, w, h, pane);
            // The level's bar, the name, and that it is accepted.
            assert!(out.contains("┃ my_symbol accepted"), "{pane:?}:\n{out}");
            assert!(out.contains("   Does a thing"), "{pane:?}:\n{out}");
            // The tree names the file, and nothing lists the callers.
            for word in ["caller_fn", "agent", "src/f.rs"] {
                assert!(!out.contains(word), "{pane:?} {word}:\n{out}");
            }
        }
    }

    #[test]
    fn with_nothing_under_the_cursor_the_pane_is_empty() {
        let app = app(false);
        // Only the rule that ends the list.
        let out = render(&app, 50, 20, Pane::Side);
        assert!(out.lines().all(|l| l.trim_end() == "│"), "{out}");
        let out = render(&app, 100, 8, Pane::Bottom);
        assert_eq!(out.trim(), "─".repeat(100), "{out}");
        render(&app, 3, 1, Pane::Side);
        render(&app, 5, 2, Pane::Bottom);
    }
}
