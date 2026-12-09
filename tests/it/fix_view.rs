//! Proposed changes: fix_view (see FEATURES.md, proposed changes).
//!
//! The change proposed for a unit, in the pane under its code: its
//! summary and each open hunk behind a bar (whole with the focus in the
//! pane), the first open hunk `p` puts in (after a y/n prompt; on a pull
//! request as a suggestion), `P` every open one, and `<space>e` asking
//! for a change and scrolling to it.

use crate::common;

use std::path::PathBuf;

use common::v2::{Driver, review, unit};
use teer::fix::{HunkState, Proposal, ProposedHunk, Reason};
use teer::git::{ChangedFile, FileStatus};
use teer::review::model::{Decision, DiveKind, DiveResult, PrInfo, Range, SessionRef, Unit};
use teer::session::app::{AppEvent, Effect, Overlay};

/// Twenty lines `l1`..`l20`, changed at lines 2 and 17: a code change of
/// two hunks.
fn file(path: &str) -> ChangedFile {
    let old: Vec<String> = (1..=20).map(|i| format!("l{i}")).collect();
    let mut new = old.clone();
    new[1] = "L2".into();
    new[16] = "L17".into();
    ChangedFile {
        path: PathBuf::from(path),
        old_path: None,
        status: FileStatus::Modified,
        old_content: Some(old.join("\n")),
        new_content: Some(new.join("\n")),
    }
}

/// Unit `u{i}` over all twenty lines of `path`.
fn changed(i: usize, path: &str) -> Unit {
    let mut u = unit(i, path);
    u.old_range = Some(Range::new(1, 20));
    u.new_range = Some(Range::new(1, 20));
    u
}

/// Two units with a code change each (`u0` in `a.rs`, `u1` in `b.rs`),
/// and an agent.
fn driver() -> Driver {
    let mut r = review(vec![changed(0, "a.rs"), changed(1, "b.rs")]);
    r.files = vec![file("a.rs"), file("b.rs")];
    let mut d = Driver::with(r, teer::keymap::Keymap::default());
    agent(&mut d);
    d
}

fn agent(d: &mut Driver) {
    d.app.has_agent = true;
    d.app.review.agent_session = Some(SessionRef::default());
}

/// A hunk replacing line `line` of `file` (`l{line}`) with `new`, between
/// a line of context on each side.
fn hunk(file: &str, line: u32, new: &str, why: &str) -> ProposedHunk {
    ProposedHunk {
        file: PathBuf::from(file),
        lines: Range::new(line - 1, line + 1),
        old: format!("l{}\nl{line}\nl{}", line - 1, line + 1),
        new: format!("l{}\n{new}\nl{}", line - 1, line + 1),
        why: why.into(),
        parses: true,
        state: HunkState::Proposed,
    }
}

/// A proposal answering the reviewer's note, its hunks `hunks`.
fn proposal(hunks: Vec<ProposedHunk>) -> Proposal {
    Proposal {
        reason: Reason::Note,
        summary: "Casts the id before the query; nothing else changes.".into(),
        hunks,
        dropped: 0,
    }
}

/// Three hunks: two in `a.rs` (lines 5 and 12), one in `b.rs` (line 9).
fn three() -> Proposal {
    proposal(vec![
        hunk("a.rs", 5, "L5 = int(l5)", "cast before it is used"),
        hunk("a.rs", 12, "L12 checked", "check the owner"),
        hunk("b.rs", 9, "L9 logged", "log the refusal"),
    ])
}

/// Unit `id` with proposal `p`.
fn propose(d: &mut Driver, id: &str, p: Proposal) {
    let u = d.app.review.unit_mut(id).unwrap();
    u.dive.results.insert(
        DiveKind::Fix,
        DiveResult {
            text: p.summary.clone(),
            proposal: Some(p),
            ..Default::default()
        },
    );
}

fn states(d: &Driver, id: &str) -> Vec<HunkState> {
    let u = d.app.review.unit(id).unwrap();
    u.dive.results[&DiveKind::Fix]
        .proposal
        .as_ref()
        .unwrap()
        .hunks
        .iter()
        .map(|h| h.state)
        .collect()
}

/// The focus in the pane on `u0` (no tile is open), drawn `h` rows high.
fn open(d: &mut Driver, h: u16) -> String {
    d.keys("l");
    assert!(d.in_pane());
    assert!(!d.app.pane.ask);
    d.render(100, h)
}

fn row_of(screen: &str, text: &str) -> usize {
    row_after(screen, text, 0)
}

/// The colour of the cell at `x`, `y` of the screen drawn `w` x `h`.
fn colour_at(d: &Driver, w: u16, h: u16, x: u16, y: u16) -> Option<ratatui::style::Color> {
    use ratatui::{Terminal, backend::TestBackend};
    let mut t = Terminal::new(TestBackend::new(w, h)).unwrap();
    t.draw(|f| teer::tui::ui::draw(f, &d.app)).unwrap();
    t.backend().buffer()[(x, y)].style().fg
}

/// The first row from `from` on where `text` is drawn.
fn row_after(screen: &str, text: &str, from: usize) -> usize {
    screen
        .lines()
        .skip(from)
        .position(|l| l.contains(text))
        .map(|r| r + from)
        .unwrap_or_else(|| panic!("{text:?} isn't drawn after row {from}:\n{screen}"))
}

#[test]
fn with_the_focus_in_the_pane_the_proposal_is_under_the_code_as_on_the_tree() {
    let mut d = driver();
    let mut p = three();
    p.hunks[2].parses = false;
    propose(&mut d, "u0", p);
    let tree = d.render(120, 80);
    let text = open(&mut d, 80);
    // One layout: the same lines behind the same bar, after the code.
    let code = row_of(&text, "17 + L17");
    let head = row_of(&text, "▎ proposed · Casts the id before the query;");
    assert!(head > code, "{text}");
    let mut at = head;
    for s in [
        "▎   4   l4",
        "▎   5 - l5",
        "▎   5 + L5 = int(l5)",
        "▎   6   l6",
        "▎  12 + L12 checked",
        "▎ b.rs:8-10",
        "▎ doesn't parse",
        "▎   9 + L9 logged",
    ] {
        at = row_after(&text, s, at + 1);
        assert!(tree.contains(s), "{s} on the tree too:\n{tree}");
    }
    // No box of its own, and no second list of keys.
    assert!(!text.contains("Proposed change"), "{text}");
    assert!(!text.contains("P put all"), "{text}");
    // The bottom bar names the key first, and the way back.
    let bar = text.lines().last().unwrap();
    assert!(bar.contains("p put in · a accept · f flag"), "{bar}");
    assert!(bar.contains("h back"), "{bar}");
    // The bar is in the accent.
    let line = text.lines().nth(head).unwrap();
    let x = line[..line.find('▎').unwrap()].chars().count() as u16;
    assert_eq!(
        colour_at(&d, 100, 80, x, head as u16),
        Some(d.app.theme.accent)
    );
}

#[test]
fn while_a_change_is_on_its_way_the_pane_spins_and_says_what_it_does() {
    let mut d = driver();
    let text = open(&mut d, 80);
    assert!(!text.contains("proposed"), "nothing asked:\n{text}");
    d.app.review.unit_mut("u0").unwrap().dive.note = "check the owner".into();
    d.app
        .review
        .unit_mut("u0")
        .unwrap()
        .dive_pending
        .insert(DiveKind::Fix);
    let text = d.render(100, 80);
    let row = text
        .lines()
        .nth(row_of(&text, "writing a proposed change…"));
    let spinner = row
        .unwrap()
        .split("writing a proposed change…")
        .nth(1)
        .and_then(|r| r.trim_start().chars().next())
        .unwrap();
    assert!(('⠀'..='⣿').contains(&spinner), "{text}");
    d.app.progress.insert(
        ("u0".into(), DiveKind::Fix),
        "checking the hunks parse".into(),
    );
    let text = d.render(100, 80);
    assert!(text.contains("· checking the hunks parse"), "{text}");
    // On the tree the line is short.
    d.keys("h");
    let text = d.render(100, 80);
    assert!(text.contains("writing a proposed change…"), "{text}");
    assert!(!text.contains("checking the hunks parse"), "{text}");
}

#[test]
fn hunk_jumps_stop_at_the_code_changes_and_space_e_goes_to_the_proposal() {
    let mut d = driver();
    propose(&mut d, "u0", three());
    open(&mut d, 20);
    let code = d.app.pane.hunks.borrow().clone();
    assert_eq!(code.len(), 2);
    let max = d.app.pane.text_max.get();
    assert!(max > code[1], "{code:?} {max}");
    d.keys("]c");
    assert_eq!(d.app.detail_offset(), code[0]);
    d.keys("]c");
    assert_eq!(d.app.detail_offset(), code[1]);
    // The proposed hunks are no stops: `<space>e` goes to them.
    d.keys("]c");
    assert_eq!(d.status(), "No more hunks below.");
    assert!(dives(&d.keys("<space>e")).is_empty());
    let text = d.render(100, 20);
    let top = text.lines().find(|l| l.contains('▎')).unwrap();
    assert!(top.contains("▎ proposed · Casts the id"), "{text}");
    assert!(d.app.detail_offset() > code[1]);
    d.keys("2[c");
    assert_eq!(d.app.detail_offset(), code[0]);
    d.keys("[c");
    assert_eq!(d.status(), "No more hunks above.");
    // With the whole text on screen there is nowhere to jump.
    d.keys("gg");
    d.render(100, 120);
    assert_eq!(d.app.pane.text_max.get(), 0);
    d.keys("]c");
    assert_eq!(d.status(), "The whole change is on screen.");
}

#[test]
fn p_asks_then_puts_the_first_open_hunk_in_and_shift_p_every_open_one() {
    let mut d = driver();
    let mut p = three();
    p.hunks[0].state = HunkState::Applied;
    propose(&mut d, "u0", p);
    open(&mut d, 30);
    // With the focus in the pane, wherever it is scrolled to.
    d.keys("G");
    assert!(d.keys("p").is_empty());
    assert!(d.in_pane());
    assert_eq!(
        d.overlay(),
        &Overlay::ConfirmApply {
            id: "u0".into(),
            hunks: vec![1],
        }
    );
    let text = d.render(100, 30);
    assert!(text.contains("Put this hunk into a.rs? (+1 −1)"), "{text}");
    assert_eq!(
        d.keys("y"),
        vec![Effect::ApplyHunks {
            unit_id: "u0".into(),
            hunks: vec![1],
        }]
    );
    assert_eq!(d.overlay(), &Overlay::None);
    assert_eq!(d.status(), "Putting the hunk in…");
    // Every open one; `n` says no.
    d.keys("P");
    assert_eq!(
        d.overlay(),
        &Overlay::ConfirmApply {
            id: "u0".into(),
            hunks: vec![1, 2],
        }
    );
    let text = d.render(100, 30);
    assert!(text.contains("Put 2 hunks into 2 files?"), "{text}");
    assert!(d.keys("n").is_empty());
    assert_eq!(d.overlay(), &Overlay::None);
    assert_eq!(states(&d, "u0")[1..], [HunkState::Proposed; 2]);
    assert!(d.in_pane());
}

#[test]
fn p_from_the_queue_asks_about_the_first_open_hunk_and_the_queue_stays() {
    let mut d = driver();
    let mut p = three();
    p.hunks[0].state = HunkState::Applied;
    p.hunks[2].parses = false;
    propose(&mut d, "u0", p);
    assert_eq!(d.selected().as_deref(), Some("u0"));
    assert!(d.keys("p").is_empty());
    assert!(!d.in_pane());
    assert_eq!(
        d.overlay(),
        &Overlay::ConfirmApply {
            id: "u0".into(),
            hunks: vec![1],
        }
    );
    // The question is asked over the queue; no leaves all as it was.
    let text = d.render(100, 30);
    assert!(text.contains("Put this hunk into a.rs? (+1 −1)"), "{text}");
    assert!(d.keys("<esc>").is_empty());
    assert_eq!((d.in_pane(), d.overlay()), (false, &Overlay::None));
    assert_eq!(states(&d, "u0")[1..], [HunkState::Proposed; 2]);
    // Yes writes it.
    d.keys("p");
    assert_eq!(
        d.keys("y"),
        vec![Effect::ApplyHunks {
            unit_id: "u0".into(),
            hunks: vec![1],
        }]
    );
    assert!(!d.in_pane());
    // `P`: every open one. A hunk that doesn't parse is asked about as such.
    d.keys("P");
    assert_eq!(
        d.overlay(),
        &Overlay::ConfirmApply {
            id: "u0".into(),
            hunks: vec![1, 2],
        }
    );
    let text = d.render(100, 30);
    assert!(
        text.contains("Put 2 hunks into 2 files? 1 of them don't parse."),
        "{text}"
    );
}

#[test]
fn p_from_the_queue_takes_the_unit_under_the_cursor() {
    // Two units in a.rs; the cursor's has nothing proposed.
    let mut r = review(vec![changed(0, "a.rs"), changed(1, "a.rs")]);
    r.files = vec![file("a.rs")];
    let mut d = Driver::with(r, teer::keymap::Keymap::default());
    agent(&mut d);
    propose(&mut d, "u1", proposal(vec![hunk("a.rs", 5, "L5", "why")]));
    assert_eq!(d.selected().as_deref(), Some("u0"));
    // Not the other unit's hunk: the status says where it is.
    assert!(d.keys("p").is_empty());
    assert_eq!(d.overlay(), &Overlay::None);
    assert_eq!(
        d.status(),
        "No proposed change on this unit: ]] [[ go to the unit that has one."
    );
    d.keys("]]");
    assert_eq!(d.selected().as_deref(), Some("u1"));
    d.keys("p");
    assert_eq!(
        d.overlay(),
        &Overlay::ConfirmApply {
            id: "u1".into(),
            hunks: vec![0],
        }
    );
    d.keys("<esc>[[");
    // An accepted unit's proposal is answered: nothing points to it.
    d.app.review.unit_mut("u1").unwrap().decision = Decision::Accepted;
    assert!(d.keys("p").is_empty());
    assert_eq!(d.overlay(), &Overlay::None);
    assert_eq!(d.status(), "No proposed change: ␣e asks for one.");
}

#[test]
fn p_from_the_queue_on_a_pull_request_suggests_and_flags() {
    let mut d = driver();
    d.app.review.pr = Some(pr());
    propose(&mut d, "u0", three());
    assert_eq!(d.keys("p"), vec![Effect::Save]);
    assert!(!d.in_pane());
    assert_eq!(states(&d, "u0")[0], HunkState::Suggested);
    assert_eq!(states(&d, "u0")[1..], [HunkState::Proposed; 2]);
    assert_eq!(d.decision_of("u0"), Decision::Investigate);
}

#[test]
fn nothing_to_put_in_says_how_to_ask_or_that_it_is_in() {
    let mut d = driver();
    d.keys("l");
    assert!(d.keys("p").is_empty());
    assert_eq!(d.status(), "No proposed change: ␣e asks for one.");
    assert!(d.keys("P").is_empty());
    assert_eq!(d.status(), "No proposed change: ␣e asks for one.");
    let mut p = three();
    for h in &mut p.hunks {
        h.state = HunkState::Applied;
    }
    propose(&mut d, "u0", p);
    d.render(100, 40);
    assert!(d.keys("P").is_empty());
    assert_eq!(d.status(), "Every proposed hunk is put in already.");
}

fn pr() -> PrInfo {
    PrInfo {
        host: "github.com".into(),
        port: None,
        base_assumed: None,
        owner: "o".into(),
        repo: "r".into(),
        number: 7,
        remote: None,
        head_sha: Some("head".into()),
        approved_head: None,
        repo_dir: None,
    }
}

#[test]
fn on_a_pull_request_they_become_suggestions_and_flag_the_unit() {
    let mut d = driver();
    d.app.review.pr = Some(pr());
    propose(&mut d, "u0", three());
    let text = open(&mut d, 120);
    let bar = text.lines().last().unwrap();
    assert!(bar.contains("p suggest · a accept"), "{bar}");
    // Nothing is written: the hunk is a suggestion, the unit flagged.
    assert_eq!(d.keys("p"), vec![Effect::Save]);
    assert_eq!(d.overlay(), &Overlay::None);
    assert_eq!(
        states(&d, "u0"),
        [
            HunkState::Suggested,
            HunkState::Proposed,
            HunkState::Proposed
        ]
    );
    assert_eq!(d.decision_of("u0"), Decision::Investigate);
    assert_eq!(d.status(), "Suggested: it goes into the review on :w.");
    assert_eq!(
        (d.in_pane(), d.app.selected_id().as_deref()),
        (true, Some("u0")),
        "the focus stays on the unit"
    );
    // A hunk suggested is shown no more; the next open one is the first.
    let text = d.render(100, 120);
    assert!(!text.contains("L5 = int(l5)"), "{text}");
    assert!(text.contains("▎  12 + L12 checked"), "{text}");
    // `u` takes the flag back.
    d.keys("u");
    assert_eq!(d.decision_of("u0"), Decision::Pending);
    // The rest; the unit flagged again, once.
    assert_eq!(d.keys("P"), vec![Effect::Save]);
    assert_eq!(states(&d, "u0"), [HunkState::Suggested; 3]);
    assert_eq!(d.decision_of("u0"), Decision::Investigate);
    for keys in ["p", "P"] {
        assert!(d.keys(keys).is_empty());
        assert_eq!(
            d.status(),
            "Every proposed hunk is suggested already: it goes into the review on :w."
        );
    }
    assert!(
        !d.effects
            .iter()
            .any(|e| matches!(e, Effect::ApplyHunks { .. }))
    );
}

#[test]
fn written_they_are_put_in_and_the_review_runs_again() {
    let mut d = driver();
    propose(&mut d, "u0", three());
    let effects = d.app.on_app_event(AppEvent::FixApplied {
        unit_id: "u0".into(),
        hunks: vec![0, 2],
        result: Ok(vec![PathBuf::from("a.rs"), PathBuf::from("b.rs")]),
    });
    assert_eq!(effects, vec![Effect::Save, Effect::Rerun]);
    assert_eq!(
        states(&d, "u0"),
        [HunkState::Applied, HunkState::Proposed, HunkState::Applied]
    );
    assert_eq!(d.status(), "Put into 2 files; reviewing again.");
    // The re-run says what it did: the unit is as at the base again.
    let mut again = d.app.review.clone();
    again.units.retain(|u| u.id != "u0");
    d.app.on_app_event(AppEvent::Rerun(Ok(Box::new(again))));
    assert_eq!(
        d.status(),
        "1 unit left the review by the proposed change: as at the base again."
    );
    propose(&mut d, "u1", three());
    let effects = d.app.on_app_event(AppEvent::FixApplied {
        unit_id: "u1".into(),
        hunks: vec![1],
        result: Err("a.rs changed: the text isn't there once".into()),
    });
    assert!(effects.is_empty());
    assert_eq!(states(&d, "u1")[1], HunkState::Proposed);
    assert_eq!(
        d.status(),
        "Not put in: a.rs changed: the text isn't there once"
    );
}

fn dives(effects: &[Effect]) -> Vec<(String, DiveKind)> {
    effects
        .iter()
        .filter_map(|e| match e {
            Effect::Dive { unit_id, kind, .. } => Some((unit_id.clone(), *kind)),
            _ => None,
        })
        .collect()
}

#[test]
fn leader_e_asks_for_a_change_when_there_is_something_to_fix() {
    // No agent: said so. The focus stays where it is and no tile opens.
    let mut d = driver();
    d.app.has_agent = false;
    assert!(dives(&d.keys("<space>e")).is_empty());
    assert!(!d.in_pane() && !d.app.pane.ask);
    assert_eq!(d.status(), "No agent: proposing a change needs one.");
    let text = d.render(150, 40);
    assert!(
        text.contains("No agent: proposing a change needs one."),
        "{text}"
    );

    // Nothing to fix yet: how to get something.
    agent(&mut d);
    for keys in ["<space>e", "l<space>e"] {
        assert!(dives(&d.keys(keys)).is_empty());
        assert_eq!(
            d.status(),
            "Nothing to fix yet: K asks what to do, i writes a note."
        );
        assert!(!d.app.pane.ask);
    }
    assert!(d.in_pane());

    // A note: asked once; on its way, said so.
    d.app.review.unit_mut("u0").unwrap().dive.note = "check the owner".into();
    assert_eq!(dives(&d.keys("<space>e")), [("u0".into(), DiveKind::Fix)]);
    assert!(
        d.app
            .review
            .unit("u0")
            .unwrap()
            .dive_pending
            .contains(&DiveKind::Fix)
    );
    assert!(dives(&d.keys("<space>e")).is_empty());
    assert!(
        d.status().starts_with("A change is on its way"),
        "{}",
        d.status()
    );

    // The advice, from the tree: asked for the unit under the cursor.
    let mut d = driver();
    d.app.review.unit_mut("u0").unwrap().dive.results.insert(
        DiveKind::Recommend,
        DiveResult {
            text: "Check the owner before loading.".into(),
            ..Default::default()
        },
    );
    assert_eq!(dives(&d.keys("<space>e")), [("u0".into(), DiveKind::Fix)]);
    assert_eq!(
        (d.in_pane(), d.app.selected_id().as_deref()),
        (false, Some("u0"))
    );
}

#[test]
fn leader_e_with_a_proposal_scrolls_the_pane_to_it() {
    let mut d = driver();
    let mut p = three();
    p.hunks[0].state = HunkState::Applied;
    propose(&mut d, "u0", p);
    let top = |text: &str| {
        text.lines()
            .find(|l| l.contains('▎'))
            .map(|l| l.to_string())
            .unwrap_or_else(|| panic!("no proposal:\n{text}"))
    };
    // From the tree: the pane scrolls there once it is drawn, and the
    // focus stays on the tree.
    assert!(dives(&d.keys("<space>e")).is_empty());
    assert!(!d.in_pane());
    d.render(100, 20);
    let at = d.app.detail_offset();
    assert!(at > d.app.pane.hunks.borrow()[1], "{at}");
    // With the focus in the pane, from the ask tile too.
    d.keys("lggK<esc>");
    assert!(d.app.pane.on_ask);
    d.render(100, 30);
    assert_eq!(d.app.detail_offset(), 0);
    d.keys("<space>e");
    let text = d.render(100, 30);
    assert!(d.app.detail_offset() > 0);
    assert!(top(&text).contains("▎ proposed · Casts the id"), "{text}");
}

#[test]
fn the_queue_pane_shows_the_open_hunks_under_the_code_and_the_bar_names_the_keys() {
    let mut d = driver();
    let keys = "p put in · a accept · f flag";
    let text = d.render(120, 60);
    assert!(text.contains("a accept · f flag"), "{text}");
    assert!(!text.contains("✎") && !text.contains(keys), "{text}");

    // While it is written: one line, after the code.
    d.app
        .review
        .unit_mut("u0")
        .unwrap()
        .dive_pending
        .insert(DiveKind::Fix);
    let text = d.render(120, 60);
    let code = row_of(&text, "17 + L17");
    assert!(row_of(&text, "writing a proposed change…") > code, "{text}");
    assert!(!text.contains(keys), "{text}");
    d.app.review.unit_mut("u0").unwrap().dive_pending.clear();

    // Proposed: the head, each open hunk behind the bar; the bottom bar
    // names the keys that answer it, and no line under the hunks does.
    let mut p = three();
    p.hunks[2].parses = false;
    propose(&mut d, "u0", p);
    let text = d.render(120, 60);
    println!("{text}");
    let head = row_of(&text, "▎ proposed · Casts the id before the query;");
    assert!(head > code, "{text}");
    let mut at = head;
    for s in [
        "▎   4   l4",
        "▎   5 - l5",
        "▎   5 + L5 = int(l5)",
        "▎   6   l6",
        "▎  12 - l12",
        "▎  12 + L12 checked",
        // A hunk in another file says where; one that breaks it says so.
        "▎ b.rs:8-10",
        "▎ doesn't parse",
        "▎   9 + L9 logged",
    ] {
        at = row_after(&text, s, at + 1);
    }
    assert_eq!(row_after(&text, keys, at), 59, "{text}");
    assert!(!text.contains("fine as it is"), "{text}");
    assert_eq!(text.lines().nth(at + 2).unwrap().trim(), "│", "{text}");
    // No box around it, and a.rs's own hunks don't repeat the file.
    assert!(!text.contains("a.rs:4-6"), "{text}");
    // The bar is in the accent.
    let x = text.lines().nth(head).unwrap().find('▎').unwrap();
    let x = text.lines().nth(head).unwrap()[..x].chars().count() as u16;
    assert_eq!(
        colour_at(&d, 120, 60, x, head as u16),
        Some(d.app.theme.accent)
    );

    // A hunk put in is not shown; the rest is.
    let mut p = three();
    p.hunks[0].state = HunkState::Applied;
    propose(&mut d, "u0", p);
    let text = d.render(120, 60);
    assert!(!text.contains("L5 = int(l5)"), "{text}");
    assert!(text.contains("▎  12 + L12 checked"), "{text}");
    assert!(text.contains(keys), "{text}");

    // Accepted, it is answered: nothing of it.
    d.app.review.unit_mut("u0").unwrap().decision = Decision::Accepted;
    let text = d.render(120, 60);
    assert!(!text.contains("✎") && !text.contains(keys), "{text}");
    d.app.review.unit_mut("u0").unwrap().decision = Decision::Pending;

    // Every hunk done: one line.
    let mut p = three();
    for h in &mut p.hunks {
        h.state = HunkState::Applied;
    }
    propose(&mut d, "u0", p);
    let text = d.render(120, 60);
    assert!(row_of(&text, "put in") > code, "{text}");
    assert!(!text.contains("✎") && !text.contains(keys), "{text}");
    let mut p = three();
    for h in &mut p.hunks {
        h.state = HunkState::Suggested;
    }
    propose(&mut d, "u0", p);
    d.app.review.pr = Some(pr());
    assert!(d.render(120, 60).contains("suggested"));
    // On a pull request the keys say what they do there.
    propose(&mut d, "u0", three());
    let text = d.render(120, 60);
    assert!(text.contains("p suggest · a accept · f flag"), "{text}");
    d.app.review.pr = None;

    // A proposal without hunks: the agent found nothing to change.
    propose(&mut d, "u0", proposal(Vec::new()));
    let text = d.render(120, 60);
    assert!(!text.contains("✎") && !text.contains("put in"), "{text}");
}

#[test]
fn a_long_proposed_hunk_is_cut_on_the_tree_and_whole_in_the_pane() {
    let mut d = driver();
    let old: Vec<String> = (1..=20).map(|i| format!("l{i}")).collect();
    let new: Vec<String> = (1..=20).map(|i| format!("N{i}")).collect();
    let h = ProposedHunk {
        file: PathBuf::from("a.rs"),
        lines: Range::new(1, 20),
        old: old.join("\n"),
        new: new.join("\n"),
        why: String::new(),
        parses: true,
        state: HunkState::Proposed,
    };
    propose(&mut d, "u0", proposal(vec![h]));
    let text = d.render(120, 80);
    assert!(text.contains("▎  12 - l12"), "{text}");
    assert!(!text.contains("▎  13 - l13"), "{text}");
    assert!(text.contains("▎ … 28 more lines"), "{text}");
    // `l`: nothing is cut.
    d.keys("l");
    let text = d.render(120, 80);
    assert!(text.contains("▎  20 - l20"), "{text}");
    assert!(text.contains("▎  20 + N20"), "{text}");
    assert!(!text.contains("more lines"), "{text}");
}

#[test]
fn the_pane_with_a_proposal_fits_any_size() {
    use unicode_width::UnicodeWidthStr;
    let mut d = driver();
    let mut p = three();
    p.hunks[1].new = format!("l11\n{}\nl13", "long_call(argument) ".repeat(12));
    p.hunks[2].parses = false;
    propose(&mut d, "u0", p);
    d.app
        .review
        .unit_mut("u1")
        .unwrap()
        .dive_pending
        .insert(DiveKind::Fix);
    let width = |line: &ratatui::text::Line| {
        let s: String = line.spans.iter().map(|s| s.content.as_ref()).collect();
        s.width()
    };
    for w in 0..=140usize {
        // What is proposed is never wider than the pane, its bar and the
        // indentation before it (5 cells) apart.
        for id in ["u0", "u1"] {
            let u = d.app.review.unit(id).unwrap();
            for full in [false, true] {
                let blocks = teer::tui::preview::proposal_blocks(&d.app, u, w, 3, full);
                assert!(!blocks.is_empty(), "{id} at {w}");
                for line in blocks.iter().flatten() {
                    assert!(width(line) <= w.max(5), "{id} at {w}: {line:?}");
                }
            }
        }
        // Nor is the pane's text with it, from where a row of code fits.
        for file in ["a.rs", "b.rs"] {
            for full in [false, true] {
                let file = std::path::Path::new(file);
                let text = teer::tui::preview::file_text(&d.app, file, w, full);
                for line in text.blocks.iter().flatten() {
                    assert!(w < 20 || width(line) <= w, "{file:?} at {w}: {line:?}");
                }
            }
        }
    }
    for keys in ["h", "l", "K"] {
        d.keys(keys);
        for (w, h) in [(1, 1), (8, 4), (20, 6), (40, 10), (109, 20), (110, 20)] {
            d.render(w, h);
        }
    }
}

#[test]
fn the_bar_counts_the_units_with_a_proposed_change_not_put_in() {
    let mut d = driver();
    let bar = |d: &Driver| d.render(120, 20).lines().last().unwrap().to_string();
    assert!(bar(&d).contains(" 2 pending "), "{}", bar(&d));
    assert!(!bar(&d).contains("proposed"), "{}", bar(&d));
    propose(&mut d, "u0", three());
    propose(&mut d, "u1", three());
    assert!(bar(&d).contains(" 2 pending · 2 proposed"), "{}", bar(&d));
    // Accepted, or every hunk done: no longer waiting.
    d.app.review.unit_mut("u1").unwrap().decision = Decision::Accepted;
    assert!(
        bar(&d).contains(" 1 pending · 1 accepted · 1 proposed"),
        "{}",
        bar(&d)
    );
    let mut p = three();
    for h in &mut p.hunks {
        h.state = HunkState::Applied;
    }
    propose(&mut d, "u0", p);
    assert!(!bar(&d).contains("proposed"), "{}", bar(&d));
    // One without hunks counts for nothing.
    propose(&mut d, "u0", proposal(Vec::new()));
    assert!(!bar(&d).contains("proposed"), "{}", bar(&d));
}

#[test]
fn the_ask_tile_opens_on_k_beside_the_code_and_the_tree_stays() {
    let mut d = driver();
    d.app.review.unit_mut("u0").unwrap().summary = Some("Casts the id.".into());
    // The pane: what the agent says the unit does, under its name.
    let text = d.render(150, 40);
    assert!(text.contains("┃ s0"), "{text}");
    assert!(text.contains("│   Casts the id."), "{text}");

    // `l`: the same pane, its edge thick; no tile.
    d.keys("l");
    let text = d.render(150, 40);
    assert!(text.contains("┃   Casts the id."), "{text}");
    assert!(!text.contains("Ask about"), "{text}");
    // `K`: the ask tile beside the code, the tree still there.
    d.keys("K");
    let text = d.render(150, 40);
    let ask = row_of(&text, "╭ K Ask about s0");
    let row = text.lines().nth(ask).unwrap();
    assert!(row.contains("a.rs") && row.contains("│ ┃ s0"), "{text}");
    for gone in ["Inspect further", "These keys look further"] {
        assert!(!text.contains(gone), "{gone}:\n{text}");
    }
}
