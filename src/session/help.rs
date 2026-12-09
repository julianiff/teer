//! What the help (`?`) lists: the actions the queue and each panel
//! handle, in the help's groups (Move, Decide, Look closer, More, Finish),
//! pairs on one row, built from the keymap. The queue has one list for the
//! tree and the code pane: what a key does where the focus is, and the
//! keys that do nothing there under "Not now". Front ends lay the rows out.

use super::app::{App, Overlay};
use crate::keymap::Action;

/// The actions the queue handles, for the help, in the order it lists them
/// inside each of its groups (Move, Decide, Look closer, More, Finish).
pub const QUEUE: &[Action] = &[
    Action::MoveDown,
    Action::MoveUp,
    Action::MoveFirst,
    Action::MoveLast,
    Action::MoveNextPending,
    Action::MovePrevPending,
    Action::MoveNextUnit,
    Action::MovePrevUnit,
    Action::MoveNextHunk,
    Action::MovePrevHunk,
    Action::MoveNextFile,
    Action::MovePrevFile,
    Action::ScrollHalfDown,
    Action::ScrollHalfUp,
    Action::ScrollPageDown,
    Action::ScrollPageUp,
    Action::FindUnit,
    Action::DecideAccept,
    Action::DecideFlag,
    Action::NoteEdit,
    Action::NoteDelete,
    Action::MarkUseful,
    Action::MarkNotUseful,
    Action::FixApply,
    Action::FixApplyAll,
    Action::VisualStart,
    Action::HistoryUndo,
    Action::ViewOpen,
    Action::ViewBack,
    Action::AskOpen,
    Action::MoveNextTile,
    Action::MovePrevTile,
    Action::ToggleZoom,
    Action::GotoEditor,
    Action::ToolFix,
    Action::SendSession,
    Action::SendFlagged,
    Action::ToggleAutoAccepted,
    Action::ToggleSeverity,
    Action::ToggleFlagged,
    Action::ToggleProposed,
    Action::ToolSettings,
    Action::HelpOpen,
    Action::FinishOpen,
    Action::ReviewRerun,
    Action::ReviewReset,
    Action::ViewClose,
];

/// The actions the sheet handles, for the help. `⏎` (the step) and `esc`
/// (close) are the sheet's own keys, as on every sheet.
pub const FINISH: &[Action] = &[
    Action::MoveDown,
    Action::MoveUp,
    Action::MoveFirst,
    Action::MoveLast,
    Action::MoveNextPending,
    Action::NoteEdit,
    Action::SendFlagged,
    Action::ScrollHalfDown,
    Action::ScrollHalfUp,
    Action::ScrollPageDown,
    Action::ScrollPageUp,
    Action::ViewBack,
    Action::ViewClose,
    Action::HelpOpen,
];

/// The actions the find list (`/`) handles.
pub const JUMP: &[Action] = &[
    Action::MoveDown,
    Action::MoveUp,
    Action::MoveFirst,
    Action::MoveLast,
    Action::ViewOpen,
    Action::ViewBack,
    Action::ViewClose,
];

/// The panel the help is about, if any: the one it was opened over
/// ([`App::help_over`]), else the one open. Its name and the actions it
/// handles.
pub fn help_panel(app: &App) -> Option<(&'static str, &'static [Action])> {
    let over = match &app.overlay {
        Overlay::Help => app.help_over.as_ref()?,
        other => other,
    };
    match over {
        Overlay::Jump { .. } => Some(("jump list", JUMP)),
        Overlay::Finish { .. } => Some(("finish", FINISH)),
        _ => None,
    }
}

/// The actions the panel the help is about handles; with none open, the
/// queue's.
pub fn screen_actions(app: &App) -> &'static [Action] {
    help_panel(app).map_or(QUEUE, |(_, actions)| actions)
}

/// What the help calls what it is about: the panel, else where the focus
/// is.
pub fn screen_name(app: &App) -> &'static str {
    match help_panel(app) {
        Some((name, _)) => name,
        None if app.in_pane() => "code",
        None => "files",
    }
}

/// The help's groups, in its order.
pub const GROUPS: [&str; 5] = ["Move", "Decide", "Look closer", "More", "Finish"];

/// Which of [`GROUPS`] `a` is listed under: moving through the review,
/// deciding on it, looking closer at a unit (its view, asking, going to
/// code, the tools beside it and moving between them), the rest of what
/// opens, and finishing.
pub fn group_of(a: Action) -> usize {
    use Action::*;
    match a {
        MoveDown | MoveUp | MoveFirst | MoveLast | MoveNextPending | MovePrevPending
        | MoveNextHunk | MovePrevHunk | MoveNextFile | MovePrevFile | MoveNextUnit
        | MovePrevUnit | ScrollHalfDown | ScrollHalfUp | ScrollPageDown | ScrollPageUp
        | FindUnit | ViewBack => 0,
        DecideAccept | DecideFlag | NoteEdit | VisualStart | HistoryUndo | NoteDelete
        | FixApply | FixApplyAll | MarkUseful | MarkNotUseful => 1,
        ViewOpen | AskOpen | GotoEditor | ToolFix | MoveNextTile | MovePrevTile | ToggleZoom
        | SendSession | SendFlagged => 2,
        ToggleAutoAccepted | ToggleSeverity | ToggleFlagged | ToggleProposed | ToolSettings
        | HelpOpen => 3,
        FinishOpen | ReviewRerun | ReviewReset | ViewClose => 4,
    }
}

/// Actions the help puts on one row when a screen has both.
pub const PAIRS: &[(Action, Action)] = &[
    (Action::MoveDown, Action::MoveUp),
    (Action::MoveFirst, Action::MoveLast),
    (Action::MoveNextPending, Action::MovePrevPending),
    (Action::MoveNextFile, Action::MovePrevFile),
    (Action::MoveNextHunk, Action::MovePrevHunk),
    (Action::MoveNextUnit, Action::MovePrevUnit),
    (Action::ScrollHalfDown, Action::ScrollHalfUp),
    (Action::ScrollPageDown, Action::ScrollPageUp),
    (Action::DecideAccept, Action::DecideFlag),
    (Action::MarkUseful, Action::MarkNotUseful),
    (Action::ViewOpen, Action::ViewBack),
    (Action::MoveNextTile, Action::MovePrevTile),
];

/// Two descriptions on one row, the words they share said once:
/// `move down / up`, `next / previous file`.
pub fn joined(a: &str, b: &str) -> String {
    let x: Vec<&str> = a.split(' ').collect();
    let y: Vec<&str> = b.split(' ').collect();
    let pre = x.iter().zip(&y).take_while(|(p, q)| p == q).count();
    // Both keep a word of their own.
    let room = x.len().min(y.len()).saturating_sub(pre + 1);
    let suf = x
        .iter()
        .rev()
        .zip(y.iter().rev())
        .take(room)
        .take_while(|(p, q)| p == q)
        .count();
    if pre >= x.len().min(y.len()) {
        return format!("{a} / {b}");
    }
    let mut out = x[..pre].join(" ");
    if !out.is_empty() {
        out.push(' ');
    }
    out.push_str(&x[pre..x.len() - suf].join(" "));
    out.push_str(" / ");
    out.push_str(&y[pre..y.len() - suf].join(" "));
    if suf > 0 {
        out.push(' ');
        out.push_str(&x[x.len() - suf..].join(" "));
    }
    out
}

/// One row of the help: the keys and what they do; and each action on
/// it with its keys, for a click to press.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HelpRow {
    pub keys: String,
    pub what: String,
    pub each: Vec<Hint>,
    /// It does nothing right now: listed under [`NOT_NOW`], shown dim.
    pub off: bool,
}

/// A key and what it does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hint {
    /// As the keymap labels it: `gf`, `<space>e`, `:w`.
    pub keys: String,
    /// The action's id (`decide.accept`), for a click to run.
    pub action: &'static str,
    pub what: String,
}

impl Hint {
    /// `a` with every key of it, and what it does where the help was opened.
    pub fn of(app: &App, a: Action) -> Hint {
        Hint {
            keys: app.keys.labels(a),
            action: a.id(),
            what: describe(app, a).to_string(),
        }
    }
}

/// What `a` does where the help was opened: the finish sheet's `i` writes
/// the commit message or the review summary, not a note.
pub fn describe(app: &App, a: Action) -> &'static str {
    match (help_panel(app), a) {
        (Some(("finish", _)), Action::NoteEdit) => "edit the commit message or summary",
        (None, Action::ToggleFlagged) if app.flagged_only => "list every unit again",
        (None, Action::ToggleProposed) if app.proposed_only => "list every unit again",
        (None, a) if app.in_pane() => pane_describe(app, a).unwrap_or(a.describe()),
        (None, a) => tree_describe(a).unwrap_or(a.describe()),
        _ => a.describe(),
    }
}

/// What an action does with the focus on the tree, when that differs
/// from the keymap's words: the cursor is on a file or a directory.
pub fn tree_describe(a: Action) -> Option<&'static str> {
    Some(match a {
        Action::MoveFirst => "first file",
        Action::MoveLast => "last file",
        Action::MoveNextPending => "next pending file",
        Action::MovePrevPending => "previous pending file",
        Action::ViewOpen => "into the code, or fold",
        Action::ViewBack => "fold or go up",
        Action::ViewClose => "quit",
        _ => return None,
    })
}

/// What an action does with the focus in the pane, when that differs
/// from the keymap's words: the move keys scroll what has the focus.
pub fn pane_describe(app: &App, a: Action) -> Option<&'static str> {
    Some(match a {
        Action::MoveDown => "scroll down",
        Action::MoveUp => "scroll up",
        Action::MoveFirst => "to the top",
        Action::MoveLast => "to the end",
        Action::ViewOpen => "ask the first question offered",
        Action::ViewBack | Action::ViewClose if app.pane.zoom => "end the zoom",
        Action::ViewBack | Action::ViewClose if app.pane.ask => "close the ask tile",
        Action::ViewBack | Action::ViewClose => "back to the files",
        _ => return None,
    })
}

/// Does `a` do something right now, where the help was opened? The help
/// lists only these: no undo with nothing to undo, no hunk to put in with
/// none proposed, no tile keys with no tile open, no selection with the
/// focus in the pane, nothing that needs an agent without one. In a panel
/// (the sheet) its keys all count.
pub fn relevant(app: &App, a: Action) -> bool {
    use crate::review::model::Decision;
    use Action::*;
    match help_panel(app) {
        Some(("finish", _)) if a == SendFlagged => return app.flagged_to_send() > 0,
        Some(_) => return true,
        None => {}
    }
    if AGENT_KEYS.contains(&a) && !app.can_ask() {
        return false;
    }
    let units = &app.review.units;
    let unit = app.selected();
    let in_pane = app.in_pane();
    let pending = || units.iter().any(|u| u.decision == Decision::Pending);
    let files = || {
        let mut all = units.iter().map(|u| &u.file);
        all.next().is_some_and(|first| all.any(|f| f != first))
    };
    match a {
        HistoryUndo => app.can_undo(),
        NoteDelete => unit.is_some_and(|u| !u.dive.note.trim().is_empty()),
        MarkUseful | MarkNotUseful => {
            unit.is_some_and(|u| !crate::review::comments::comments(u).is_empty())
        }
        MoveNextPending | MovePrevPending => pending(),
        MoveNextFile | MovePrevFile => files(),
        MoveNextUnit | MovePrevUnit => app.order.len() > 1,
        // On the tree it folds a directory, or goes to it.
        ViewBack if !in_pane => {
            let dir = |r: &super::tree::TreeRow| r.kind == super::tree::RowKind::Dir;
            app.rows().iter().any(dir)
        }
        // In the pane, `enter` asks what the ask tile offers.
        ViewOpen if in_pane => app.pane.on_ask && app.offers_at_once(),
        ViewOpen => unit.is_some() || app.dir.is_some(),
        MoveNextHunk | MovePrevHunk => app.pane.hunks.borrow().len() > 1,
        MoveNextTile | MovePrevTile => in_pane && app.pane.ask,
        ToggleZoom => in_pane,
        ScrollHalfDown | ScrollHalfUp | ScrollPageDown | ScrollPageUp => {
            app.detail_max_scroll.get() > 0
        }
        VisualStart if in_pane => false,
        FindUnit | VisualStart => app.order.len() > 1,
        FixApply | FixApplyAll => app.hunks_to_put().is_some(),
        SendSession => app.ask_focused() && unit.is_some_and(|u| app.can_send(u)),
        SendFlagged => app.fix_line().is_some(),
        ToggleAutoAccepted => app.auto_accepted() > 0,
        ToggleFlagged => {
            app.flagged_only || units.iter().any(|u| u.decision == Decision::Investigate)
        }
        ToggleProposed => app.proposed_only || app.proposed_count() > 0,
        ReviewReset => units.iter().any(|u| u.decision != Decision::Pending),
        _ => true,
    }
}

/// The help's last group: the keys of the screen that do nothing right
/// now, each with why. Hidden until `?` is pressed again ([`help_shown`]).
pub const NOT_NOW: &str = "Not now";

/// Why `a` does nothing right now, in a few words; empty when the help
/// has no better word than "not now".
pub fn why_not(app: &App, a: Action) -> String {
    use Action::*;
    if AGENT_KEYS.contains(&a) && !app.can_ask() {
        return "needs an agent".into();
    }
    match a {
        HistoryUndo => "nothing to undo",
        NoteDelete => "no note",
        MarkUseful | MarkNotUseful => "no finding on this unit",
        MoveNextPending | MovePrevPending => "nothing pending",
        MoveNextFile | MovePrevFile => "one file only",
        MoveNextUnit | MovePrevUnit => "one unit only",
        MoveNextHunk | MovePrevHunk => "one hunk only",
        MoveNextTile | MovePrevTile => "no ask tile open",
        ToggleZoom => "the focus is on the files",
        VisualStart if app.in_pane() => "the focus is in the code",
        ViewOpen if app.in_pane() => "nothing offered to ask",
        ScrollHalfDown | ScrollHalfUp | ScrollPageDown | ScrollPageUp => "nothing to scroll",
        FixApply | FixApplyAll => "no change proposed",
        ToggleAutoAccepted => "none accepted for you",
        ToggleFlagged => "nothing flagged",
        ToggleProposed => "no change proposed",
        ReviewReset => "no decisions",
        SendSession => "no answer in the ask tile",
        SendFlagged => "nothing flagged to send",
        ViewBack => "nothing to fold",
        FindUnit | VisualStart => "one unit only",
        _ => "",
    }
    .into()
}

/// The rows for `actions`, each with the group it is listed under: pairs
/// on one row, unbound actions left out. `off` rows say why they do
/// nothing.
fn rows_of(app: &App, actions: &[Action], off: bool) -> Vec<(usize, HelpRow)> {
    let what_of = |a: Action| {
        let what = describe(app, a).to_string();
        match why_not(app, a) {
            why if off && !why.is_empty() => format!("{what} · {why}"),
            _ => what,
        }
    };
    let mut rows = Vec::new();
    for &a in actions {
        // The second of a pair is on the first one's row.
        if PAIRS
            .iter()
            .any(|(x, y)| *y == a && actions.contains(x) && !app.keys.labels(*x).is_empty())
        {
            continue;
        }
        let keys = app.keys.labels(a);
        if keys.is_empty() {
            continue;
        }
        let other = PAIRS
            .iter()
            .find(|(x, y)| *x == a && actions.contains(y))
            .map(|(_, y)| *y)
            .filter(|y| !app.keys.labels(*y).is_empty());
        let row = match other {
            Some(b) => {
                let both = joined(describe(app, a), describe(app, b));
                HelpRow {
                    keys: format!("{keys} {}", app.keys.labels(b)),
                    what: match why_not(app, a) {
                        why if off && !why.is_empty() => format!("{both} · {why}"),
                        _ => both,
                    },
                    each: vec![Hint::of(app, a), Hint::of(app, b)],
                    off,
                }
            }
            None => HelpRow {
                keys,
                what: what_of(a),
                each: vec![Hint::of(app, a)],
                off,
            },
        };
        rows.push((group_of(a), row));
    }
    rows
}

/// The help's rows for `actions`, by group: each group's name and its
/// rows. What does something right now comes first, in [`GROUPS`]; what
/// has nothing to act on is listed last under [`NOT_NOW`], so every key
/// of the screen can be found.
pub fn help_groups(app: &App, actions: &[Action]) -> Vec<(&'static str, Vec<HelpRow>)> {
    let mut groups: Vec<(&'static str, Vec<HelpRow>)> =
        GROUPS.iter().map(|g| (*g, Vec::new())).collect();
    let (now, not_now): (Vec<Action>, Vec<Action>) =
        actions.iter().copied().partition(|&a| relevant(app, a));
    for (g, row) in rows_of(app, &now, false) {
        groups[g].1.push(row);
    }
    let off: Vec<HelpRow> = rows_of(app, &not_now, true)
        .into_iter()
        .map(|(_, row)| row)
        .collect();
    groups.push((NOT_NOW, off));
    groups.retain(|(_, rows)| !rows.is_empty());
    groups
}

/// The help as it shows first: `groups` without [`NOT_NOW`], and how many
/// keys that group holds (`? again: N keys that do nothing now`). Once
/// `?` was pressed again ([`App::help_all`]), every group and no count.
pub fn help_shown(
    app: &App,
    mut groups: Vec<(&'static str, Vec<HelpRow>)>,
) -> (Vec<(&'static str, Vec<HelpRow>)>, usize) {
    if app.help_all {
        return (groups, 0);
    }
    let hidden = (groups.iter().filter(|(name, _)| *name == NOT_NOW))
        .flat_map(|(_, rows)| rows)
        .map(|r| r.each.len())
        .sum();
    groups.retain(|(name, _)| *name != NOT_NOW);
    (groups, hidden)
}

/// What the help's last line says while [`NOT_NOW`] is hidden.
pub fn more_line(app: &App, hidden: usize) -> String {
    let s = if hidden == 1 {
        "key that does"
    } else {
        "keys that do"
    };
    format!(
        "{} again: {hidden} {s} nothing now",
        app.keys.label(Action::HelpOpen)
    )
}

/// Keys that need an agent.
pub const AGENT_KEYS: [Action; 2] = [Action::AskOpen, Action::ToolFix];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_queue_help_lists_each_action_once_and_no_v1_ones() {
        for (i, a) in QUEUE.iter().enumerate() {
            assert!(!QUEUE[i + 1..].contains(a), "{} twice", a.id());
            assert!(!a.id().starts_with("v1."), "{}", a.id());
        }
        for a in [
            Action::DecideAccept,
            Action::DecideFlag,
            Action::ToggleAutoAccepted,
            Action::ViewBack,
            Action::FinishOpen,
        ] {
            assert!(QUEUE.contains(&a), "{}", a.id());
        }
    }

    #[test]
    fn a_pair_says_the_words_it_shares_once() {
        assert_eq!(joined("move down", "move up"), "move down / up");
        assert_eq!(joined("first unit", "last unit"), "first / last unit");
        assert_eq!(
            joined("accept the unit", "flag the unit"),
            "accept / flag the unit"
        );
        assert_eq!(
            joined("scroll half a page down", "scroll half a page up"),
            "scroll half a page down / up"
        );
        assert_eq!(joined("open", "back"), "open / back");
        assert_eq!(joined("same", "same"), "same / same");
    }

    #[test]
    fn every_action_is_on_some_screen_once() {
        let tables = [QUEUE, FINISH, JUMP];
        for a in Action::all() {
            assert!(
                tables.iter().any(|t| t.contains(&a)),
                "{} is on no screen",
                a.id()
            );
        }
        for t in tables {
            for (i, a) in t.iter().enumerate() {
                assert!(!t[i + 1..].contains(a), "{} twice", a.id());
            }
        }
    }
}
