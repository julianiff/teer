//! Drawing the `:w` sheet (v2 Phase 6): the default next step for the
//! decisions made, its alternatives, the details of the one picked, and
//! the notes. Which steps there are and what they do is
//! [`crate::session::finish`]'s.

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Borders, Clear, Padding, Paragraph, Wrap};

use super::app::App;
use super::ui::{self, fixed};
use crate::approve;
use crate::commit::{self, Branch};
use crate::keymap::Action;
use crate::review::model::{Decision, Side, Unit};
use crate::session::app::{DraftState, Overlay};
use crate::session::finish::{Step, proposal_line};
use crate::util::{sanitize, truncate, wrap};
use unicode_width::UnicodeWidthStr;

/// Most file rows listed for a commit before "and N more".
const FILES_SHOWN: usize = 8;

/// "1 unit", "3 units".
fn units(n: usize) -> String {
    if n == 1 {
        "1 unit".into()
    } else {
        format!("{n} units")
    }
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

/// The sheet over the screen: what is left and the steps on top, the
/// selected step's details and the units with a note below them
/// (scrolling), the keys or the pending question at the bottom.
pub fn draw(f: &mut Frame, app: &App) {
    let Overlay::Finish { sel } = app.overlay else {
        return;
    };
    let t = &app.theme;
    let area = f.area();
    let box_w = area.width.saturating_sub(2).min(100);
    // Borders and padding take 4 columns.
    let w = box_w.saturating_sub(4) as usize;
    if box_w < 16 || area.height < 6 {
        f.render_widget(Clear, centered(area, box_w, area.height));
        return;
    }
    let steps = app.finish_steps();
    let sel = sel.min(steps.len().saturating_sub(1));
    let step = steps.get(sel).copied();
    let (accepted, flagged, pending) = app.decision_counts();

    let mut head: Vec<Line> = Vec::new();
    let what = if pending > 0 {
        let warn = Style::new().fg(t.risk_medium).add_modifier(Modifier::BOLD);
        Line::styled(
            format!(
                "{} pending · {} goes to the first",
                units(pending),
                app.keys.label(Action::MoveNextPending)
            ),
            warn,
        )
    } else if flagged > 0 {
        Line::styled(
            format!("{flagged} flagged · {accepted} accepted"),
            t.muted(),
        )
    } else {
        Line::styled(format!("All {} accepted.", units(accepted)), t.ok())
    };
    head.push(what);
    if let Some(hint) = app.finish_hint() {
        head.push(Line::styled(truncate(&hint, w), t.accent()));
    }
    // Never claim more than was seen: the files teer couldn't show.
    let name = |f: &crate::git::SkippedFile| {
        f.path
            .file_name()
            .map(|n| sanitize(&n.to_string_lossy()))
            .unwrap_or_default()
    };
    if let Some(note) = app.review.not_shown(name) {
        for l in wrap(&format!("{note}."), w).into_iter().take(2) {
            head.push(Line::styled(l, Style::new().fg(t.risk_medium)));
        }
    }
    head.push(Line::default());
    for (i, s) in steps.iter().enumerate() {
        let label = truncate(&app.step_label(*s), w.saturating_sub(2));
        head.push(if i == sel {
            Line::from(vec![
                Span::styled("▌ ", t.accent()),
                Span::styled(label, t.accent().add_modifier(Modifier::BOLD)),
            ])
        } else {
            Line::from(vec![Span::raw("  "), Span::styled(label, t.text())])
        });
    }

    let mut body: Vec<Line> = vec![Line::default()];
    body.extend(details(app, step, w));
    let notes = notes(app, w);
    if !notes.is_empty() {
        body.push(Line::default());
        body.extend(notes);
    }

    let (foot, plain) = if let Some(asked) = app.finish.confirm {
        let label = capitalized(&app.step_label(asked));
        let anyway = if label.ends_with("anyway") {
            ""
        } else {
            " anyway"
        };
        let q = format!("{} still pending. {label}{anyway}?", units(pending));
        let (keys, plain) = ui::hint_line(
            app,
            &[
                ui::hint(format!("{}/{}", fixed::YES, fixed::ENTER), "yes"),
                ui::hint(fixed::ESC, "no"),
            ],
        );
        let mut lines: Vec<Line> = wrap(&q, w)
            .into_iter()
            .map(|l| Line::styled(l, t.bold()))
            .collect();
        lines.push(keys);
        (lines, plain)
    } else if app.finish.editing.is_some() {
        let (keys, plain) = ui::hint_line(
            app,
            &[ui::hint(fixed::ENTER, "save"), ui::hint(fixed::ESC, "back")],
        );
        (vec![keys], plain)
    } else {
        let k = |a: Action| app.keys.label(a);
        let mut keys = Vec::new();
        if let Some(s) = step {
            keys.push(ui::hint(fixed::ENTER, s.verb()));
        }
        if steps.len() > 1 {
            keys.push(ui::hint(
                format!("{} {}", k(Action::MoveDown), k(Action::MoveUp)),
                "pick",
            ));
        }
        match step {
            Some(Step::Commit) => keys.push(ui::hint(k(Action::NoteEdit), "edit message")),
            Some(s) if s.verdict().is_some() => {
                keys.push(ui::hint(k(Action::NoteEdit), "edit summary"))
            }
            _ => {}
        }
        if pending > 0 {
            keys.push(ui::hint(k(Action::MoveNextPending), "first pending"));
        }
        keys.push(ui::hint(fixed::ESC, "close"));
        let (line, plain) = ui::hint_line(app, &keys);
        (vec![line], plain)
    };
    let foot_h = foot
        .iter()
        .map(|l| wrap(&line_text(l), w).len().max(1))
        .sum::<usize>()
        .clamp(1, 4) as u16;

    let head_h = head.len() as u16;
    let want = (head_h as usize + body.len() + foot_h as usize + 2).clamp(6, 40) as u16;
    let r = centered(area, box_w, want.min(area.height.saturating_sub(2).max(6)));
    f.render_widget(Clear, r);
    let title = format!(
        " Finish · {} ",
        truncate(&app.review.subject(), w.saturating_sub(12))
    );
    let block = Block::new()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(t.accent())
        .title(Span::styled(title, t.accent().add_modifier(Modifier::BOLD)))
        .padding(Padding::new(1, 1, 0, 0));
    let inner = block.inner(r);
    f.render_widget(block, r);
    // The steps first, the keys last; the body gets the rest and scrolls.
    let head_h = head_h.min(inner.height.saturating_sub(foot_h));
    let rows = inner.height.saturating_sub(head_h + foot_h) as usize;
    let max = body.len().saturating_sub(rows);
    app.finish.max_scroll.set(max);
    let start = app.finish.scroll.min(max);
    let shown: Vec<Line> = body.into_iter().skip(start).take(rows).collect();
    let mut y = inner.y;
    f.render_widget(
        Paragraph::new(head),
        Rect::new(inner.x, y, inner.width, head_h),
    );
    y += head_h;
    f.render_widget(
        Paragraph::new(shown),
        Rect::new(inner.x, y, inner.width, rows as u16),
    );
    y += rows as u16;
    let foot_area = Rect::new(inner.x, y, inner.width, foot_h.min(inner.height));
    f.render_widget(Paragraph::new(foot).wrap(Wrap { trim: true }), foot_area);
    ui::click_hints(f, app, foot_area, &plain);
}

/// A line's text without its styles.
fn line_text(l: &Line) -> String {
    l.spans.iter().map(|s| s.content.as_ref()).collect()
}

/// `s` with its first letter upper case.
fn capitalized(s: &str) -> String {
    let mut c = s.chars();
    match c.next() {
        Some(first) => first.to_uppercase().chain(c).collect(),
        None => String::new(),
    }
}

/// What the selected step does, in a few lines: the commit's files and
/// message, the post's summary and inline comments, where the notes go.
fn details(app: &App, step: Option<Step>, w: usize) -> Vec<Line<'static>> {
    let t = &app.theme;
    let say = |text: String| -> Vec<Line<'static>> {
        wrap(&text, w)
            .into_iter()
            .map(|l| Line::styled(l, t.muted()))
            .collect()
    };
    match step {
        None => Vec::new(),
        Some(Step::Commit) => commit_details(app, w),
        Some(s) => match app.step_text(s) {
            Some(text) => say(text),
            None => post_details(app, s, w),
        },
    }
}

/// The one-line editor: `label`, then the text wrapped with the cursor.
fn editor_lines(app: &App, label: &str, text: &str, w: usize) -> Vec<Line<'static>> {
    let mut out = vec![Line::styled(label.to_string(), app.theme.bold())];
    let mut lines = wrap(&sanitize(text), w.saturating_sub(1));
    if lines.is_empty() {
        lines.push(String::new());
    }
    let last = lines.len() - 1;
    for (i, l) in lines.into_iter().enumerate() {
        let mut sp = vec![Span::raw(l)];
        if i == last {
            sp.push(Span::styled(
                " ",
                Style::new().add_modifier(Modifier::REVERSED),
            ));
        }
        out.push(Line::from(sp));
    }
    out
}

/// The commit: the files and the branch, the changes left out, the message.
fn commit_details(app: &App, w: usize) -> Vec<Line<'static>> {
    let t = &app.theme;
    let rows = commit::file_rows(&app.review);
    let n = rows.len();
    let plural = if n == 1 { "" } else { "s" };
    let what = match &app.finish.branch {
        Some(Branch::Named(b)) => format!("Commits {n} file{plural} on {}:", sanitize(b)),
        Some(Branch::Detached) => format!("Commits {n} file{plural} on a detached HEAD:"),
        _ => format!("Commits {n} file{plural}:"),
    };
    let mut out: Vec<Line> = wrap(&what, w)
        .into_iter()
        .map(|l| Line::styled(l, t.accent()))
        .collect();
    for (sym, path) in rows.iter().take(FILES_SHOWN) {
        let color = match sym {
            '+' => t.added,
            '−' => t.removed,
            _ => t.changed,
        };
        out.push(Line::from(vec![
            Span::raw("  "),
            Span::styled(sym.to_string(), Style::new().fg(color)),
            Span::raw(format!(" {}", truncate(path, w.saturating_sub(4)))),
        ]));
    }
    if n > FILES_SHOWN {
        out.push(Line::styled(
            format!("  … and {} more", n - FILES_SHOWN),
            t.muted(),
        ));
    }
    let others = app.finish.others;
    if others > 0 {
        let text = if others == 1 {
            "1 other changed file is not part of this review and will not be included.".to_string()
        } else {
            format!(
                "{others} other changed files are not part of this review and will not be included."
            )
        };
        for l in wrap(&text, w) {
            out.push(Line::styled(l, t.muted()));
        }
    }
    out.push(Line::default());
    if let Some(text) = &app.finish.editing {
        out.extend(editor_lines(app, "Edit the subject (one line):", text, w));
        return out;
    }
    let mut label = vec![Span::styled("Message", t.accent())];
    match app.finish.draft {
        Some(DraftState::Pending) => label.push(Span::styled(
            format!("  {} drafting…", app.spinner()),
            t.muted(),
        )),
        Some(DraftState::Drafted) => label.push(Span::styled("  drafted by the agent", t.muted())),
        Some(DraftState::Template) => label.push(Span::styled("  template", t.muted())),
        Some(DraftState::Edited) | None => {}
    }
    out.push(Line::from(label));
    for l in wrap(&app.finish.message, w.saturating_sub(2)) {
        out.push(Line::from(format!("  {l}")));
    }
    out
}

/// The post: that the head is checked, the summary comment, the inline
/// comments.
fn post_details(app: &App, step: Step, w: usize) -> Vec<Line<'static>> {
    let t = &app.theme;
    let Some(pr) = app.review.pr.as_ref() else {
        return Vec::new();
    };
    let mut out: Vec<Line> = wrap(&crate::session::finish::head_check(pr), w)
        .into_iter()
        .map(|l| Line::styled(l, t.muted()))
        .collect();
    out.push(Line::default());
    if let Some(text) = &app.finish.editing {
        out.extend(editor_lines(app, "Edit the summary (one line):", text, w));
        return out;
    }
    if step == Step::ApproveWithComment && app.finish.summary.is_none() {
        out.push(Line::styled(
            format!(
                "Write the comment first: {} or ⏎ opens the editor.",
                app.keys.label(Action::NoteEdit)
            ),
            t.accent(),
        ));
        return out;
    }
    let plan = approve::plan(&app.review, &app.order, &app.finish_summary(), true);
    out.push(Line::styled("Summary comment", t.accent()));
    out.extend(posted(app, &plan.body, w.saturating_sub(2), "  ", "  "));
    out.push(Line::default());
    if plan.inline.is_empty() {
        out.push(Line::styled("No inline comments.", t.muted()));
        return out;
    }
    let n = plan.inline.len();
    let mut head = format!("{n} inline comment{}", if n == 1 { "" } else { "s" });
    match plan.inline.iter().filter(|c| c.suggestion).count() {
        0 => {}
        1 => head.push_str(" · 1 suggests a change"),
        k => head.push_str(&format!(" · {k} suggest a change")),
    }
    out.push(Line::styled(head, t.accent()));
    for (i, c) in plan.inline.iter().enumerate() {
        let side = if c.side == Side::Old { " (old)" } else { "" };
        let lines = match c.start_line {
            Some(s) => format!("{s}-{}", c.line),
            None => c.line.to_string(),
        };
        let text = format!("{}:{lines}{side}  {}", sanitize(&c.path), c.body);
        out.extend(posted(app, &text, w.saturating_sub(4), "  ", "    "));
        // A suggestion's block ends it: a blank before the next comment.
        if c.suggestion && i + 1 < plan.inline.len() {
            out.push(Line::default());
        }
    }
    out
}

/// Text that is posted as the sheet shows it, `w` cells wide after its
/// indent (`first` on the first line, `indent` on the rest): prose
/// wrapped, a fenced block (a suggestion, a diff) line by line as it is,
/// cut at the edge, a diff's lines in their colours.
fn posted(app: &App, text: &str, w: usize, first: &str, indent: &str) -> Vec<Line<'static>> {
    let t = &app.theme;
    let mut rows: Vec<Line<'static>> = Vec::new();
    let mut prose: Vec<&str> = Vec::new();
    // The open fence and whether it holds a diff.
    let mut fence: Option<(String, bool)> = None;
    let wrapped = |prose: &mut Vec<&str>, rows: &mut Vec<Line<'static>>| {
        if !prose.is_empty() {
            rows.extend(wrap(&prose.join("\n"), w).into_iter().map(Line::from));
            prose.clear();
        }
    };
    for l in text.split('\n') {
        let bare = l.trim();
        let ticks = bare.chars().take_while(|c| *c == '`').count();
        let code = |style| Line::styled(truncate(&l.replace('\t', "    "), w), style);
        match &fence {
            None if ticks >= 3 => {
                wrapped(&mut prose, &mut rows);
                fence = Some((bare[..ticks].to_string(), bare[ticks..].trim() == "diff"));
                rows.push(code(t.muted()));
            }
            None => prose.push(l),
            Some((f, diff)) => {
                let style = match l.chars().next() {
                    Some('+') if *diff => Style::new().fg(t.added),
                    Some('-') if *diff => Style::new().fg(t.removed),
                    _ => t.text(),
                };
                if ticks >= f.len() && ticks == bare.len() {
                    fence = None;
                    rows.push(code(t.muted()));
                } else {
                    rows.push(code(style));
                }
            }
        }
    }
    wrapped(&mut prose, &mut rows);
    rows.into_iter()
        .enumerate()
        .map(|(i, l)| {
            let lead = if i == 0 { first } else { indent };
            let mut spans = vec![Span::raw(lead.to_string())];
            spans.extend(l.spans);
            Line::from(spans).style(l.style)
        })
        .collect()
}

/// The notes overview: every unit with a note, its level and place, and
/// the note. Nothing when no unit has one: the flagged units without a
/// note are counted in the sheet's first line only.
fn notes(app: &App, w: usize) -> Vec<Line<'static>> {
    let noted = crate::notes::noted(&app.review);
    if noted.is_empty() {
        return Vec::new();
    }
    let mut out = vec![Line::styled(
        format!("Notes · {}", noted.len()),
        app.theme.accent(),
    )];
    for u in noted {
        out.extend(note_lines(app, u, w));
    }
    out
}

/// One unit of the notes overview.
fn note_lines(app: &App, u: &Unit, w: usize) -> Vec<Line<'static>> {
    let t = &app.theme;
    let level = app
        .assessment(&u.id)
        .map(|a| a.level.shown(u.auto_accepted()))
        .unwrap_or(crate::review::attention::Level::Routine);
    let place = crate::notes::place(u);
    let state = match u.decision {
        Decision::Investigate => "flagged",
        Decision::Accepted => "accepted",
        Decision::Pending => "pending",
    };
    let name_w = w.saturating_sub(4 + place.chars().count().min(w / 2) + state.len() + 4);
    let mut out = vec![Line::from(vec![
        Span::styled(
            format!("{} ", level.bar()),
            super::slim::level_style(app, level),
        ),
        Span::styled(truncate(&sanitize(&u.symbol), name_w), t.bold()),
        Span::styled(format!("  {}", truncate(&place, w / 2)), t.muted()),
        Span::styled(format!(" · {state}"), t.muted()),
    ])];
    for l in wrap(&sanitize(u.dive.note.trim()), w.saturating_sub(4)) {
        out.push(Line::from(vec![
            Span::raw("    "),
            Span::styled(l, t.text()),
        ]));
    }
    if u.note_is_stale() {
        out.push(Line::styled(
            "    the code changed since this note",
            t.muted(),
        ));
    }
    // What goes with the notes about its proposed change.
    if let Some(mut line) = proposed(app, u, w.saturating_sub(3)) {
        line.spans.insert(0, Span::raw("   "));
        out.push(line);
    }
    out
}

/// What `u`'s proposed change says on one line of `w` cells (see
/// [`crate::session::finish::proposal_line`]): `▎ change proposed:
/// 2 hunks`. `None` when it has no hunk left to put in.
fn proposed(app: &App, u: &Unit, w: usize) -> Option<Line<'static>> {
    let text = proposal_line(u)?;
    let lead = " ▎ ";
    Some(Line::from(vec![
        Span::styled(lead, app.theme.accent()),
        Span::styled(
            truncate(&text, w.saturating_sub(lead.width())),
            app.theme.text(),
        ),
    ]))
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    use super::*;
    use crate::approve::{EditOutcome, Verdict};
    use crate::config::Config;
    use crate::keymap::Keymap;
    use crate::review::model::PrInfo;
    use crate::review::model::{Prep, Review, SessionRef, UnitKind, UnitStatus};
    use crate::session::app::Effect;

    use Decision::{Accepted as Acc, Investigate as Flag, Pending};

    fn unit(i: usize, d: Decision) -> Unit {
        Unit {
            id: format!("u{i}"),
            file: PathBuf::from(format!("f{i}.rs")),
            symbol: format!("s{i}"),
            kind: UnitKind::Function,
            status: UnitStatus::Changed,
            old_range: None,
            new_range: None,
            nested: Vec::new(),
            renamed_from: None,
            fingerprint: format!("fp{i}"),
            changes: Vec::new(),
            prep: Prep::Skipped,
            callers: Vec::new(),
            callees: Vec::new(),
            decision: d,
            summary: None,
            explain: None,
            nbc_reason: None,
            dive: Default::default(),
            accepted_by: None,
            reasons: Vec::new(),
            dive_pending: Default::default(),
            checks: Default::default(),
            security: Vec::new(),
            signature: None,
        }
    }

    const NOWHERE: &str = "/nowhere/teer-finish";

    fn pr() -> PrInfo {
        PrInfo {
            host: "github.com".into(),
            port: None,
            base_assumed: None,
            owner: "o".into(),
            repo: "r".into(),
            number: 7,
            remote: Some("origin".into()),
            head_sha: Some("a".repeat(40)),
            approved_head: None,
            repo_dir: Some(PathBuf::from(NOWHERE)),
        }
    }

    /// A review whose units are `d`: of the uncommitted changes when
    /// `head` is the working tree, else of a branch, or of `pr`; in a
    /// repository that doesn't exist, so nothing is read from one.
    fn app(d: &[Decision], head: &str, pr: Option<PrInfo>) -> App {
        let review = Review {
            id: "t".into(),
            repo_root: PathBuf::from(NOWHERE),
            base: "base".into(),
            head: head.into(),
            head_commit: "c".into(),
            agent_session: None,
            pr,
            intent: Default::default(),
            created_at: chrono::Utc::now(),
            files: Vec::new(),
            units: d.iter().enumerate().map(|(i, d)| unit(i, *d)).collect(),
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

    fn changes(d: &[Decision]) -> App {
        app(d, crate::git::WORKTREE, None)
    }

    fn branch(d: &[Decision]) -> App {
        app(d, "feature", None)
    }

    fn pull(d: &[Decision]) -> App {
        app(d, "feature", Some(pr()))
    }

    fn press(a: &mut App, keys: &str) -> Vec<Effect> {
        crate::keymap::parse_keys(keys)
            .unwrap()
            .into_iter()
            .flat_map(|k| a.on_key(k.event()))
            .collect()
    }

    fn open(a: &mut App) -> Vec<Effect> {
        press(a, ":w<cr>")
    }

    fn render(a: &App, w: u16, h: u16) -> String {
        let mut t = Terminal::new(TestBackend::new(w, h)).unwrap();
        t.draw(|f| super::super::ui::draw(f, a)).unwrap();
        let buf = t.backend().buffer();
        (0..buf.area.height)
            .map(|y| {
                (0..buf.area.width)
                    .map(|x| buf[(x, y)].symbol())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn each_case_has_one_default_and_its_alternatives() {
        use Step::*;
        let cases = [
            (changes(&[Acc, Flag]), vec![SendFlagged, Done, Commit]),
            (changes(&[Acc, Acc]), vec![Commit]),
            (branch(&[Acc, Flag]), vec![SendFlagged, Done]),
            (branch(&[Acc, Acc]), vec![Done]),
            (pull(&[Acc, Flag]), vec![RequestChanges, CommentOnly]),
            (pull(&[Acc, Acc]), vec![Approve, ApproveWithComment]),
        ];
        for (mut a, want) in cases {
            assert_eq!(a.finish_steps(), want);
            // Something still pending: keeping on reviewing comes first.
            a.review.units.push(unit(9, Pending));
            let mut with = vec![KeepReviewing];
            with.extend(want);
            assert_eq!(a.finish_steps(), with);
        }
    }

    #[test]
    fn commit_anyway_says_what_it_does() {
        let a = changes(&[Acc, Flag]);
        assert_eq!(a.step_label(Step::Commit), "commit anyway");
        assert_eq!(changes(&[Acc]).step_label(Step::Commit), "commit");
    }

    #[test]
    fn with_units_flagged_sending_them_is_the_first_step() {
        let mut a = changes(&[Flag, Acc, Flag]);
        open(&mut a);
        assert_eq!(a.finish_step(), Some(Step::SendFlagged));
        let screen = render(&a, 90, 30);
        assert!(
            screen.contains("▌ send 2 flagged units to your agent"),
            "{screen}"
        );
        // The step says it: no line beside it does.
        assert!(!screen.contains("sends what is flagged"), "{screen}");
        // ⏎ does what the key does from the queue: the sheet closes, and
        // what is flagged goes out.
        let sent = |e: &[Effect]| match e.last() {
            Some(Effect::ListSessions { text, what }) if what == "what is flagged" => text.clone(),
            _ => panic!("{e:?}"),
        };
        let by_step = sent(&press(&mut a, "<cr>"));
        assert_eq!(a.overlay, Overlay::None);
        assert!(by_step.contains("2 findings on"), "{by_step}");
        let mut b = changes(&[Flag, Acc, Flag]);
        assert_eq!(sent(&press(&mut b, "<space>M")), by_step);
        // The key still works from the sheet.
        open(&mut b);
        assert_eq!(sent(&press(&mut b, "<space>M")), by_step);
        assert_eq!(b.overlay, Overlay::None);
    }

    #[test]
    fn sending_is_not_offered_where_nothing_would_go_out() {
        use Step::*;
        // After the last round the sheet says that instead.
        let mut a = changes(&[Acc, Flag]);
        a.review.flow.round = a.cfg.flow.max_rounds;
        assert_eq!(a.finish_steps(), vec![Done, Commit]);
        assert_eq!(
            a.finish_hint().as_deref(),
            Some("3 fix rounds are done: what is flagged is left to you")
        );
        open(&mut a);
        assert!(render(&a, 90, 30).contains("3 fix rounds are done"));
        // While the agent has a round.
        let mut b = changes(&[Acc, Flag]);
        b.review.flow.fixing = true;
        assert_eq!(b.finish_steps(), vec![Done, Commit]);
        assert_eq!(b.finish_hint(), None);
        // Nothing flagged, or a pull request.
        assert_eq!(changes(&[Acc, Acc]).finish_steps(), vec![Commit]);
        assert_eq!(changes(&[Acc, Acc]).finish_hint(), None);
        assert_eq!(pull(&[Acc, Flag]).finish_hint(), None);
        let mut c = changes(&[Acc]);
        open(&mut c);
        assert!(!render(&c, 90, 30).contains("to your agent"));
    }

    #[test]
    fn sending_does_not_ask_first_while_units_are_pending() {
        let mut a = branch(&[Flag, Pending]);
        open(&mut a);
        assert_eq!(a.finish_step(), Some(Step::KeepReviewing));
        press(&mut a, "j");
        assert_eq!(a.finish_step(), Some(Step::SendFlagged));
        let e = press(&mut a, "<cr>");
        assert_eq!(a.finish.confirm, None);
        assert_eq!(a.overlay, Overlay::None);
        assert!(
            matches!(e.last(), Some(Effect::ListSessions { .. })),
            "{e:?}"
        );
    }

    #[test]
    fn j_and_k_pick_a_step_and_esc_or_q_close_without_doing_anything() {
        let mut a = changes(&[Acc, Flag]);
        assert!(open(&mut a).is_empty());
        assert_eq!(a.finish_step(), Some(Step::SendFlagged));
        press(&mut a, "j");
        assert_eq!(a.finish_step(), Some(Step::Done));
        press(&mut a, "j");
        assert_eq!(a.finish_step(), Some(Step::Commit));
        press(&mut a, "jj");
        assert_eq!(a.finish_step(), Some(Step::Commit));
        press(&mut a, "k");
        assert_eq!(a.finish_step(), Some(Step::Done));
        for close in ["<esc>", "q", "h", ":q<cr>"] {
            open(&mut a);
            assert!(press(&mut a, close).is_empty(), "{close}");
            assert_eq!(a.overlay, Overlay::None, "{close}");
        }
    }

    #[test]
    fn pending_units_come_first_and_n_goes_to_the_first() {
        let mut a = changes(&[Acc, Pending, Pending]);
        a.sel = 0;
        open(&mut a);
        let screen = render(&a, 90, 30);
        assert!(screen.contains("2 units pending"), "{screen}");
        // Only the cursor moved: only it is saved.
        assert_eq!(press(&mut a, "n"), vec![Effect::SaveCursor]);
        assert_eq!(a.overlay, Overlay::None);
        assert_eq!(a.selected_id().as_deref(), Some("u1"));
        // ⏎ on the default does the same.
        a.sel = 0;
        open(&mut a);
        press(&mut a, "<cr>");
        assert_eq!(a.overlay, Overlay::None);
        assert_eq!(a.selected_id().as_deref(), Some("u1"));
    }

    #[test]
    fn other_steps_ask_first_while_units_are_pending() {
        let mut a = branch(&[Flag, Pending]);
        a.review.units[0].dive.note = "why?".into();
        open(&mut a);
        press(&mut a, "jj");
        assert_eq!(a.finish_step(), Some(Step::Done));
        // No: nothing happens, the sheet stays.
        assert!(press(&mut a, "<cr>").is_empty());
        assert_eq!(a.finish.confirm, Some(Step::Done));
        let screen = render(&a, 90, 30);
        assert!(
            screen.contains("1 unit still pending. Done anyway?"),
            "{screen}"
        );
        assert!(press(&mut a, "x").is_empty());
        assert_eq!(a.finish.confirm, None);
        assert!(matches!(a.overlay, Overlay::Finish { .. }));
        // Yes: it runs.
        press(&mut a, "<cr>");
        assert_eq!(press(&mut a, "y"), vec![Effect::Save, Effect::Quit]);
        assert_eq!(a.overlay, Overlay::None);
    }

    #[test]
    fn a_branch_with_everything_accepted_is_done() {
        let mut a = branch(&[Acc, Acc]);
        open(&mut a);
        assert_eq!(press(&mut a, "<cr>"), vec![Effect::Save, Effect::Quit]);
        let line = a.finish.exit_line.clone().unwrap();
        assert_eq!(line, "Reviewed since base: 2 units accepted.");
    }

    #[test]
    fn i_edits_the_commit_message_in_the_editor_or_on_one_line() {
        let mut a = changes(&[Acc]);
        open(&mut a);
        assert_eq!(a.finish.draft, Some(DraftState::Template));
        let template = a.finish.message.clone();
        assert!(a.edits_commit_message());
        assert_eq!(
            press(&mut a, "i"),
            vec![Effect::EditComment { text: template }]
        );
        a.comment_edited(EditOutcome::Edited("Fix the bound\n\n- why".into()));
        assert_eq!(a.finish.message, "Fix the bound\n\n- why");
        assert_eq!(a.finish.draft, Some(DraftState::Edited));
        // No editor: the subject on one line, the body kept.
        press(&mut a, "i");
        a.comment_edited(EditOutcome::Unavailable("no editor".into()));
        assert_eq!(a.finish.editing.as_deref(), Some("Fix the bound"));
        press(&mut a, "<C-u>Better<cr>");
        assert_eq!(a.finish.message, "Better\n\n- why");
        assert_eq!(a.finish.editing, None);
    }

    #[test]
    fn i_edits_the_review_summary_when_posting() {
        let mut a = pull(&[Acc, Flag]);
        open(&mut a);
        assert!(!a.edits_commit_message());
        assert_eq!(
            press(&mut a, "i"),
            vec![Effect::EditComment {
                text: approve::DEFAULT_INTRO.into()
            }]
        );
        a.comment_edited(EditOutcome::Edited("Two things.".into()));
        assert_eq!(a.finish_summary(), "Two things.");
        a.comment_edited(EditOutcome::Unavailable("no editor".into()));
        assert_eq!(a.finish.editing.as_deref(), Some("Two things."));
        press(&mut a, "<C-u>One thing.<cr>");
        assert_eq!(a.finish_summary(), "One thing.");
        // Steps with nothing to write say so.
        let mut b = changes(&[Flag]);
        open(&mut b);
        assert_eq!(b.finish_step(), Some(Step::SendFlagged));
        assert!(press(&mut b, "i").is_empty());
        assert!(b.status.starts_with("Nothing to write"), "{}", b.status);
    }

    #[test]
    fn a_late_draft_never_replaces_an_edited_message() {
        let mut a = changes(&[Acc]);
        a.has_agent = true;
        a.review.agent_session = Some(SessionRef::fresh("claude", PathBuf::from(NOWHERE)));
        let e = open(&mut a);
        assert!(matches!(&e[..], [Effect::DraftCommitMessage(_)]), "{e:?}");
        assert_eq!(a.finish.draft, Some(DraftState::Pending));
        a.commit_drafted(Ok("Drafted subject\n\nbody".into()));
        assert_eq!(a.finish.message, "Drafted subject\n\nbody");
        assert_eq!(a.finish.draft, Some(DraftState::Drafted));
        // Asked once per session.
        press(&mut a, "<esc>");
        assert!(open(&mut a).is_empty());
        // Being written: a draft that comes late is dropped.
        a.finish.draft = Some(DraftState::Pending);
        press(&mut a, "i");
        a.commit_drafted(Ok("Late".into()));
        assert_eq!(a.finish.message, "Drafted subject\n\nbody");
    }

    #[test]
    fn posting_takes_enter_and_its_verdict() {
        let mut a = pull(&[Acc, Flag]);
        a.review.units[1].dive.note = "off by one".into();
        open(&mut a);
        press(&mut a, "j");
        let e = press(&mut a, "<cr>");
        let [Effect::PostReview { verdict, body, .. }] = &e[..] else {
            panic!("{e:?}");
        };
        assert_eq!(*verdict, Verdict::Comment);
        assert!(body.contains("off by one"), "{body}");
        assert!(a.approving);
        // Nothing twice while it is on its way.
        open(&mut a);
        assert!(press(&mut a, "<cr>").is_empty());
    }

    #[test]
    fn approving_with_a_comment_asks_for_the_comment_first() {
        let mut a = pull(&[Acc]);
        open(&mut a);
        let e = press(&mut a, "<cr>");
        assert!(
            matches!(
                &e[..],
                [Effect::PostReview {
                    verdict: Verdict::Approve,
                    ..
                }]
            ),
            "{e:?}"
        );
        a.approving = false;
        open(&mut a);
        press(&mut a, "j");
        let e = press(&mut a, "<cr>");
        assert!(matches!(&e[..], [Effect::EditComment { .. }]), "{e:?}");
        a.comment_edited(EditOutcome::Edited("LGTM, nice tests.".into()));
        let e = press(&mut a, "<cr>");
        let [Effect::PostReview { verdict, body, .. }] = &e[..] else {
            panic!("{e:?}");
        };
        assert_eq!(*verdict, Verdict::Approve);
        assert!(body.starts_with("LGTM, nice tests."), "{body}");
    }

    #[test]
    fn a_post_or_a_commit_that_went_through_ends_teer_with_one_line() {
        let mut a = pull(&[Acc]);
        a.approving = true;
        let e = a.posted(Verdict::Approve, Ok("PR #7 approved on GitHub.".into()));
        assert_eq!(e, vec![Effect::Save, Effect::Quit]);
        assert_eq!(
            a.finish.exit_line.as_deref(),
            Some("PR #7 approved on GitHub.")
        );
        assert!(a.review.pr.as_ref().unwrap().is_approved());
        // Failed: it says why, and teer stays.
        let mut b = pull(&[Acc]);
        let e = b.posted(Verdict::Approve, Err("gh failed: boom".into()));
        assert!(e.is_empty());
        assert_eq!(b.status, "gh failed: boom");
        assert!(!b.approving && b.finish.exit_line.is_none());

        let mut c = changes(&[Acc]);
        open(&mut c);
        c.finish.message = "Fix it\n\n- body".into();
        let e = c.commit_finished(commit::Outcome::Committed {
            short: "abc1234".into(),
        });
        assert_eq!(e, vec![Effect::Save, Effect::Quit]);
        assert_eq!(
            c.finish.exit_line.as_deref(),
            Some("Committed abc1234: Fix it")
        );
        let mut d = changes(&[Acc]);
        open(&mut d);
        let e = d.commit_finished(commit::Outcome::Failed {
            code: Some(1),
            output: "hook said no".into(),
        });
        assert!(e.is_empty());
        assert!(d.status.contains("hook said no"), "{}", d.status);
        assert!(matches!(d.overlay, Overlay::Finish { .. }));
    }

    #[test]
    fn a_pr_teer_cant_reach_or_approved_already_is_not_posted() {
        let mut p = pr();
        p.remote = None;
        let mut a = app(&[Acc], "feature", Some(p));
        open(&mut a);
        assert!(press(&mut a, "<cr>").is_empty());
        assert!(a.status.starts_with("Can't post to PR #7"), "{}", a.status);
        let mut p = pr();
        p.approved_head = p.head_sha.clone();
        let mut b = app(&[Acc], "feature", Some(p));
        open(&mut b);
        assert!(press(&mut b, "<cr>").is_empty());
        assert!(b.status.contains("already"), "{}", b.status);
    }

    #[test]
    fn the_sheet_lists_the_notes_and_fits_any_screen() {
        let mut a = changes(&[Flag, Pending, Acc, Flag]);
        a.review.units[0].dive.note = "a long note ".repeat(30);
        a.review.units[2].dive.note = "rename it".into();
        open(&mut a);
        for (w, h) in [(120, 40), (80, 24), (40, 12), (20, 6), (10, 4)] {
            render(&a, w, h);
        }
        let screen = render(&a, 100, 50);
        for want in [
            "Finish · your changes",
            "keep reviewing",
            "send 2 flagged units to your agent",
            "commit anyway",
            "Notes · 2 ",
            "s0  f0.rs · flagged",
            "s2  f2.rs · accepted",
            "rename it",
        ] {
            assert!(screen.contains(want), "{want}:\n{screen}");
        }
        // A flagged unit without a note is counted, not listed.
        assert!(!screen.contains("s3  f3.rs"), "{screen}");
        assert!(!screen.contains("no note"), "{screen}");
    }

    #[test]
    fn with_no_note_the_sheet_lists_none_and_counts_what_is_flagged() {
        let mut a = changes(&[Flag, Flag, Flag, Flag, Acc]);
        open(&mut a);
        let screen = render(&a, 80, 24);
        assert!(screen.contains("4 flagged · 1 accepted"), "{screen}");
        assert!(!screen.contains("Notes"), "{screen}");
        assert!(!screen.contains("no note"), "{screen}");
        assert!(!screen.contains("· flagged"), "{screen}");
    }
}
