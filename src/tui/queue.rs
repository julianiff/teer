//! The queue: teer's one screen. The tree of the changed files (see
//! [`super::slim`]) and the changes of the file under the cursor (see
//! [`super::preview`]) beside it on a wide terminal, else below it. The
//! focus is on the tree or, after `l`, in the pane.

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::Modifier;
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;

use super::app::{App, Target};
use super::slim;
use super::{preview, ui};
use crate::keymap::Action;
use crate::severity::Severity;

/// Below this many rows the list gets them all: no severity bar.
const BAR_MIN_AREA: u16 = 6;

/// Draw the queue into `area`: the tree, and the changes of the file under the cursor beside or below it.
pub fn draw(f: &mut Frame, app: &App, area: Rect) {
    let area = ui::banner(f, app, area);
    let area = draw_severity(f, app, area);
    if app.flagged_only && app.order.is_empty() {
        ui::draw_nothing(f, app, area, app.nothing_flagged_line());
        return;
    }
    if app.proposed_only && app.order.is_empty() {
        ui::draw_nothing(f, app, area, app.nothing_proposed_line());
        return;
    }
    let tree = app.rows();
    if tree.is_empty() {
        ui::draw_empty(f, app, area);
        return;
    }
    let (list, pane) = preview::layout_of(app, area);
    // The pane with the focus has the tree's room too where it is narrow.
    if list.height > 0 {
        let rows = slim::build_queue(app, list.width);
        let at = app.cursor_row().unwrap_or(0);
        ui::draw_rows(f, app, list, &rows, at, Target::Row);
    }
    if let Some((rect, kind)) = pane {
        preview::draw_pane(f, app, rect, kind);
    }
}

/// The severity bar as text, and where its parts are in it.
pub struct BarText {
    pub text: String,
    /// The setting that is on.
    pub on: (usize, usize),
    /// The flagged cell; empty with nothing flagged and every unit listed.
    pub flagged: (usize, usize),
    /// The proposed cell; empty with no proposed change and every unit
    /// listed.
    pub proposed: (usize, usize),
    /// Where what follows the cells starts.
    pub end: usize,
}

/// The severity bar's text: each setting with how many units it lists,
/// the one that is on in brackets; the flagged units, in brackets while
/// only they are listed (`zf`); then the fix round once there is one, and
/// what `<space>M` would send.
pub fn severity_bar(app: &App) -> BarText {
    let bar = app.severity_bar();
    let mut text = String::from(" Severity");
    let mut on = (0, 0);
    let settings = [Severity::Low, Severity::Medium, Severity::High];
    for (s, n) in settings.into_iter().zip(bar.counts) {
        text.push_str("  ");
        let cell = format!("{} {n}", s.setting());
        if s == bar.setting {
            on = (text.len(), text.len() + cell.len() + 2);
            text.push_str(&format!("[{cell}]"));
        } else {
            text.push_str(&cell);
        }
    }
    let mut flagged = (text.len(), text.len());
    if bar.flagged_only || bar.flagged > 0 {
        text.push_str("  ");
        let cell = format!("flagged {}", bar.flagged);
        let start = text.len();
        text.push_str(&if bar.flagged_only {
            format!("[{cell}]")
        } else {
            cell
        });
        flagged = (start, text.len());
    }
    let mut proposed = (text.len(), text.len());
    if bar.proposed_only || bar.proposed > 0 {
        text.push_str("  ");
        let cell = format!("proposed {}", bar.proposed);
        let start = text.len();
        text.push_str(&if bar.proposed_only {
            format!("[{cell}]")
        } else {
            cell
        });
        proposed = (start, text.len());
    }
    let end = text.len();
    let round = (bar.round > 0).then(|| format!("round {} of {}", bar.round, bar.max_rounds));
    let more: Vec<String> = round.into_iter().chain(app.fix_line()).collect();
    if !more.is_empty() {
        text.push_str("   ");
        text.push_str(&more.join(" · "));
    }
    BarText {
        text,
        on,
        flagged,
        proposed,
        end,
    }
}

/// Draw the severity bar on top of `area` (a click on it goes to the next
/// setting, as `zp` does; one on the flagged cell lists only the flagged
/// units or every unit again, as `zf` does); what is left of `area`. A review with no unit
/// to list, and a terminal too short, have none.
fn draw_severity(f: &mut Frame, app: &App, area: Rect) -> Rect {
    if area.height < BAR_MIN_AREA || app.severity_bar().counts[0] == 0 {
        return area;
    }
    let t = &app.theme;
    let BarText {
        text,
        on: (a, b),
        flagged: (c, d),
        proposed: (p, q),
        end,
    } = severity_bar(app);
    let bold = t.text().add_modifier(Modifier::BOLD);
    let flagged = if app.flagged_only { bold } else { t.muted() };
    let proposed = if app.proposed_only { bold } else { t.muted() };
    let line = Line::from(vec![
        Span::styled(text[..a].to_string(), t.muted()),
        Span::styled(text[a..b].to_string(), bold),
        Span::styled(text[b..c].to_string(), t.muted()),
        Span::styled(text[c..d].to_string(), flagged),
        Span::styled(text[d..p].to_string(), t.muted()),
        Span::styled(text[p..q].to_string(), proposed),
        Span::styled(text[end..].to_string(), t.accent()),
    ]);
    let top = Rect::new(area.x, area.y, area.width, 1);
    f.render_widget(Paragraph::new(line), top);
    let mut targets = app.targets.borrow_mut();
    targets.push((top, Target::Action(Action::ToggleSeverity)));
    // The cells are ASCII: a byte is a column.
    let cell = Rect::new(area.x + c as u16, area.y, (d - c) as u16, 1).intersection(top);
    if !cell.is_empty() {
        targets.push((cell, Target::Action(Action::ToggleFlagged)));
    }
    let cell = Rect::new(area.x + p as u16, area.y, (q - p) as u16, 1).intersection(top);
    if !cell.is_empty() {
        targets.push((cell, Target::Action(Action::ToggleProposed)));
    }
    drop(targets);
    Rect::new(area.x, area.y + 1, area.width, area.height - 1)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;
    use crate::keymap::Keymap;
    use crate::review::model::{Decision, Prep, Range, Review, Unit, UnitKind, UnitStatus};
    use std::path::PathBuf;
    use unicode_width::UnicodeWidthStr;

    fn unit(i: usize, file: &str, decision: Decision) -> Unit {
        Unit {
            id: format!("u{i}"),
            file: PathBuf::from(file),
            symbol: format!("symbol_{i}"),
            kind: UnitKind::Function,
            status: UnitStatus::Changed,
            old_range: None,
            new_range: Some(Range::new(1, 4)),
            nested: Vec::new(),
            renamed_from: None,
            fingerprint: format!("fp{i}"),
            changes: Vec::new(),
            prep: Prep::Skipped,
            callers: Vec::new(),
            callees: Vec::new(),
            decision,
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

    fn app(units: Vec<Unit>) -> App {
        let review = Review {
            id: "q".into(),
            repo_root: PathBuf::from("/r"),
            base: "b".into(),
            head: crate::git::WORKTREE.into(),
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
        let mut app = App::new(review, Config::default(), Keymap::default());
        app.rebuild_order();
        app
    }

    fn three() -> App {
        let mut flagged = unit(1, "src/billing/routes.rs", Decision::Investigate);
        flagged.dive.note =
            "The retry is gone and nothing replaces it when the call times out.".into();
        app(vec![
            unit(0, "src/billing/charge.rs", Decision::Pending),
            flagged,
            unit(2, "src/ui/cart.rs", Decision::Accepted),
        ])
    }

    /// `app` drawn `w` x `h`, one string per row.
    fn render(app: &App, w: u16, h: u16) -> Vec<String> {
        use ratatui::{Terminal, backend::TestBackend};
        let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
        term.draw(|f| ui::draw(f, app)).unwrap();
        let buf = term.backend().buffer().clone();
        (0..h)
            .map(|y| (0..w).map(|x| buf[(x, y)].symbol()).collect())
            .collect()
    }

    #[test]
    fn zf_lists_only_the_flagged_units_and_the_bar_says_so() {
        use crossterm::event::{KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
        let mut app = three();
        // Nothing flagged and every unit listed: the bar has no flagged cell.
        app.review.units[1].decision = Decision::Pending;
        let s = render(&app, 160, 30);
        // Under the header.
        let bar = 1;
        assert_eq!(s[bar].trim_end(), " Severity  [all 3]  medium+ 0  high 0");
        // On with nothing flagged: the cell, and the queue says so.
        app.run_action(Action::ToggleFlagged, None);
        let s = render(&app, 160, 30);
        assert_eq!(
            s[bar].trim_end(),
            " Severity  [all 3]  medium+ 0  high 0  [flagged 0]"
        );
        assert_eq!(
            s[bar + 2].trim_end(),
            " Nothing is flagged: f flags a unit. zf lists every unit again."
        );
        assert!(!s.join("\n").contains("charge.rs"), "{s:#?}");
        // A click on the cell is `zf`: every unit again.
        let click = |app: &mut App, column: u16| {
            app.on_mouse(MouseEvent {
                kind: MouseEventKind::Up(MouseButton::Left),
                column,
                row: bar as u16,
                modifiers: KeyModifiers::NONE,
            });
        };
        let cell = s[bar].find("[flagged").unwrap() as u16;
        click(&mut app, cell + 2);
        assert!(!app.flagged_only);
        assert!(render(&app, 160, 30).join("\n").contains("charge.rs"));
        // Something flagged: listed alone, its count in brackets.
        app.review.units[1].decision = Decision::Investigate;
        let s = render(&app, 160, 30);
        assert!(
            s[bar].contains("high 0  flagged 1   ␣M sends"),
            "{}",
            s[bar]
        );
        let cell = s[bar].find("flagged 1").unwrap() as u16;
        click(&mut app, cell);
        assert!(app.flagged_only);
        let s = render(&app, 160, 30);
        assert!(
            s[bar].contains("high 0  [flagged 1]   ␣M sends"),
            "{}",
            s[bar]
        );
        let text = s.join("\n");
        assert!(text.contains("routes.rs"), "{text}");
        assert!(
            !text.contains("charge.rs") && !text.contains("cart.rs"),
            "{text}"
        );
        // A click elsewhere on the bar is still `zp`.
        click(&mut app, 3);
        assert!(app.flagged_only);
        assert_eq!(app.severity, Severity::Medium);
        // It fits any size.
        for (w, h) in [(120, 40), (60, 12), (20, 6), (8, 3)] {
            render(&app, w, h);
        }
    }

    #[test]
    fn the_queue_draws_rows_preview_and_bar_at_any_size() {
        let mut app = three();
        app.review.intent.summary = Some("Refunds, retried.".into());
        let s = render(&app, 160, 30);
        assert_eq!(s[0].trim_end(), " your changes");
        assert_eq!(s[1].trim_end(), " Refunds, retried.");
        // The severity bar: what each setting lists, what is flagged, and
        // what `␣M` sends.
        assert_eq!(
            s[2].trim_end(),
            " Severity  [all 3]  medium+ 0  high 0  flagged 1   ␣M sends 1 flagged unit to your agent"
        );
        // The tree on the left, the cursor on its first file; beside it
        // that file's unit.
        let tree: Vec<String> = s[3..9]
            .iter()
            .map(|l| {
                l.split('│')
                    .next()
                    .unwrap_or_default()
                    .trim_end()
                    .to_string()
            })
            .collect();
        assert_eq!(
            tree,
            [
                "   src/",
                "     billing/",
                "▌    ┃ charge.rs",
                "     ┃ routes.rs flagged",
                "     ui/",
                "     ┃ cart.rs",
            ]
        );
        assert!(s[3].contains("┃ symbol_0"), "{}", s[3]);
        let bar = s.last().unwrap();
        assert!(
            bar.starts_with(" 1 pending · 1 flagged · 1 accepted"),
            "{bar}"
        );
        assert!(bar.trim_end().ends_with("? keys"), "{bar}");
        // Each row a click target, the pane the wheel's.
        let targets = app.targets.borrow().clone();
        let rows = targets
            .iter()
            .filter(|(_, t)| matches!(t, crate::tui::app::Target::Row(_)))
            .count();
        assert_eq!(rows, 6);
        assert!(
            targets
                .iter()
                .any(|(_, t)| *t == crate::tui::app::Target::Detail)
        );
        for (w, h) in [
            (0, 0),
            (1, 1),
            (10, 3),
            (30, 8),
            (80, 24),
            (109, 40),
            (110, 40),
        ] {
            let s = render(&app, w, h);
            assert_eq!(s.len(), h as usize);
            for l in &s {
                assert_eq!(l.width(), w as usize, "{w}x{h}: {l}");
            }
        }
    }
}
