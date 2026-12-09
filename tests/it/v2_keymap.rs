//! v2's default keys on today's screens (Phase 1): one test per binding of
//! the default table, typed in Neovim notation through `App::on_key` on a
//! synthetic review, and the keymap's modes around them: prefixes and their
//! timeout, counts, the command line, visual mode, undo saved
//! with the review, and rebinding. The keymap module's own tests cover the
//! notation and the four rules; `no_key_literals` the "no `KeyCode::`" rule.

use crate::common;

use std::collections::HashMap;
use std::path::PathBuf;

use common::v2::{Driver, review, singles, unit, units};
use teer::keymap::{Action, KeySpec, Keymap, Trigger};
use teer::review::model::{Change, Decision, DiveKind, DiveResult, Marker, Range, Risk};
use teer::session::app::{Effect, Overlay};

use Decision::{Accepted as A, Investigate as F, Pending as P};

/// `d` with the units at list positions `at` flagged.
fn flag(d: &mut Driver, at: &[usize]) {
    for &p in at {
        let i = d.app.order[p];
        d.app.review.units[i].decision = F;
    }
}

/// `d` with the units at list positions `at` accepted.
fn accept(d: &mut Driver, at: &[usize]) {
    for &p in at {
        let i = d.app.order[p];
        d.app.review.units[i].decision = A;
    }
}

/// `u` with one change statement.
fn described(mut u: teer::review::model::Unit) -> teer::review::model::Unit {
    u.changes = vec![Change {
        marker: Marker::Changed,
        statement: "Changes how orders are charged.".into(),
        evidence: Vec::new(),
        risk: Risk::Low,
    }];
    u
}

// ---- Moves --------------------------------------------------------------------

#[test]
fn j_and_down_move_down_and_a_count_moves_that_many_rows() {
    let mut d = Driver::singles(9);
    d.keys("j");
    assert_eq!(d.sel(), 1);
    d.keys("<down>");
    assert_eq!(d.sel(), 2);
    d.keys("3j");
    assert_eq!(d.sel(), 5);
    d.keys("10j");
    assert_eq!(d.sel(), 8, "no further than the last row");
    assert!(
        d.decisions().iter().all(|x| *x == P),
        "moves decide nothing"
    );
}

#[test]
fn k_and_up_move_up_with_a_count() {
    let mut d = Driver::singles(9);
    d.select(8);
    d.keys("k");
    assert_eq!(d.sel(), 7);
    d.keys("<up>");
    assert_eq!(d.sel(), 6);
    d.keys("4k");
    assert_eq!(d.sel(), 2);
    d.keys("9k");
    assert_eq!(d.sel(), 0);
}

#[test]
fn gg_and_home_go_to_the_first_row_and_shift_g_and_end_to_the_last() {
    let mut d = Driver::singles(9);
    d.keys("G");
    assert_eq!(d.sel(), 8);
    d.keys("gg");
    assert_eq!(d.sel(), 0);
    d.keys("<end>");
    assert_eq!(d.sel(), 8);
    d.keys("<home>");
    assert_eq!(d.sel(), 0);
}

#[test]
fn n_and_shift_n_jump_between_pending_units_with_a_count() {
    let mut d = Driver::singles(9);
    accept(&mut d, &[1, 2, 4]);
    d.keys("n");
    assert_eq!(d.sel(), 3);
    d.keys("n");
    assert_eq!(d.sel(), 5);
    d.keys("N");
    assert_eq!(d.sel(), 3);
    d.keys("N");
    assert_eq!(d.sel(), 0);
    d.keys("N");
    assert_eq!(d.sel(), 0, "nothing pending before the first");
    d.keys("2n");
    assert_eq!(d.sel(), 5, "a count jumps that many times");
    d.keys("2N");
    assert_eq!(d.sel(), 0);
    assert_eq!(d.positions(A), vec![1, 2, 4], "jumps decide nothing");
}

#[test]
fn bracket_f_jumps_between_files_with_a_count() {
    // f0: rows 0-2, f1: 3-5, f2: 6-8.
    let mut d = Driver::new(9);
    d.select(1);
    d.keys("]f");
    assert_eq!(d.sel(), 3);
    d.keys("[f");
    assert_eq!(d.sel(), 0);
    d.keys("2]f");
    assert_eq!(d.sel(), 6);
    d.keys("]f");
    assert_eq!(d.sel(), 6, "no file after the last");
    d.select(5);
    d.keys("[f");
    assert_eq!(
        d.sel(),
        0,
        "from inside a file, the previous file's first unit"
    );
}

#[test]
fn double_brackets_step_through_the_units_of_the_file() {
    let mut d = Driver::new(6);
    // In the queue: the pane's cursor, over the units and on into the
    // neighbouring file.
    for (keys, to) in [("]]", 1), ("[[", 0), ("3]]", 3), ("[[", 2), ("gg", 0)] {
        d.keys(keys);
        assert_eq!((d.in_pane(), d.sel()), (false, to), "{keys}");
    }
    d.keys("[[");
    assert_eq!((d.sel(), d.status()), (0, "first unit"));
    assert!(d.decisions().iter().all(|x| *x == P));
    // With the focus in the pane: the same units, decided or not, and
    // the focus stays there.
    d.keys("l");
    assert_eq!(d.app.selected_id().as_deref(), Some("u0"));
    d.app.review.unit_mut("u1").unwrap().decision = A;
    for (keys, to) in [("]]", 1), ("3]]", 4), ("9]]", 5), ("2[[", 3)] {
        d.keys(keys);
        assert_eq!((d.in_pane(), d.sel()), (true, to), "{keys}");
    }
    d.keys("9]]]]");
    assert_eq!((d.sel(), d.status()), (5, "last unit"));
}

#[test]
fn bracket_c_jumps_hunks_or_says_when_they_come() {
    for keys in ["]c", "[c"] {
        let mut d = Driver::new(3);
        let effects = d.keys(keys);
        assert!(effects.is_empty(), "{keys}: {effects:?}");
        assert!(d.status().contains("unk"), "{keys}: {:?}", d.status());
        assert_eq!(d.sel(), 0, "{keys} moves no row");
        assert!(d.decisions().iter().all(|x| *x == P));
    }
}

// ---- Scrolling ----------------------------------------------------------------

/// `d`'s detail area as if drawn `rows` high with `max` lines to scroll.
fn detail(d: &mut Driver, rows: usize, max: usize) {
    d.app.detail_offset();
    d.app.detail_rows.set(rows);
    d.app.detail_max_scroll.set(max);
    d.app.pane.text_max.set(max);
}

#[test]
fn ctrl_d_and_ctrl_u_scroll_the_detail_half_its_rows() {
    let mut d = Driver::new(3);
    detail(&mut d, 20, 100);
    d.keys("<c-d>");
    assert_eq!(d.app.detail_offset(), 10);
    d.keys("<c-d>");
    assert_eq!(d.app.detail_offset(), 20);
    d.keys("<c-u>");
    assert_eq!(d.app.detail_offset(), 10);
    assert_eq!(d.sel(), 0, "scrolling moves no row");
}

#[test]
fn page_down_and_page_up_scroll_a_page() {
    let mut d = Driver::new(3);
    detail(&mut d, 20, 100);
    d.keys("<pagedown>");
    assert_eq!(d.app.detail_offset(), 18);
    d.keys("<pageup>");
    assert_eq!(d.app.detail_offset(), 0);
    assert_eq!(d.sel(), 0);
}

// ---- Find -----------------------------------------------------------------------

#[test]
fn slash_opens_the_find_list() {
    let mut d = Driver::new(3);
    d.keys("/");
    assert_eq!(
        *d.overlay(),
        Overlay::Jump {
            query: String::new(),
            sel: 0
        }
    );
}

// ---- Decisions ------------------------------------------------------------------

#[test]
fn a_accepts_and_advances_to_the_next_pending_unit() {
    let mut d = Driver::singles(6);
    accept(&mut d, &[2]);
    let effects = d.keys("a");
    assert!(effects.contains(&Effect::Save), "{effects:?}");
    assert_eq!(d.decision(0), A);
    assert_eq!(d.sel(), 1);
    d.keys("a");
    assert_eq!(d.sel(), 3, "decided units are skipped");
    assert_eq!(d.undo_steps(), 2);
    assert_eq!(*d.overlay(), Overlay::None);
}

#[test]
fn a_count_accepts_this_unit_and_the_next_pending_ones_in_one_step() {
    let mut d = Driver::singles(9);
    accept(&mut d, &[2]);
    d.keys("3a");
    assert_eq!(d.positions(A), vec![0, 1, 2, 3]);
    assert_eq!(d.sel(), 4, "on the next pending unit");
    assert_eq!(d.undo_steps(), 1, "one step");
    d.keys("u");
    assert_eq!(d.positions(A), vec![2], "undone together");
}

#[test]
fn f_flags_and_advances_asking_for_no_note() {
    let mut d = Driver::singles(6);
    d.keys("f");
    assert_eq!(d.decision(0), F);
    assert_eq!(d.sel(), 1);
    assert_eq!(*d.overlay(), Overlay::None);
    assert_eq!(d.note("u0"), "");
    d.keys("f");
    assert_eq!(d.decision(1), F);
    assert_eq!(d.sel(), 2);
}

#[test]
fn f_again_on_a_flagged_unit_removes_the_flag_and_stays() {
    let mut d = Driver::singles(6);
    d.keys("f");
    assert_eq!(d.decision(0), F);
    d.keys("gg");
    let effects = d.keys("f");
    assert!(effects.contains(&Effect::Save), "{effects:?}");
    assert_eq!(d.positions(F), Vec::<usize>::new());
    assert_eq!(d.sel(), 0, "the cursor stays on it");
    assert_eq!(d.undo_steps(), 2);
    d.keys("u");
    assert_eq!(d.decision(0), F, "u brings the flag back");
}

#[test]
fn a_count_on_f_flags_several() {
    let mut d = Driver::singles(6);
    d.keys("2f");
    assert_eq!(d.positions(F), vec![0, 1]);
    assert_eq!(*d.overlay(), Overlay::None);
    assert_eq!(d.undo_steps(), 1);
}

#[test]
fn i_opens_the_note_line_and_decides_nothing() {
    let mut d = Driver::new(3);
    d.keys("i");
    assert!(
        matches!(d.overlay(), Overlay::Note { id, .. } if id == "u0"),
        "{:?}",
        d.overlay()
    );
    d.keys("hello<cr>");
    assert_eq!(d.note("u0"), "hello");
    assert_eq!(d.decision(0), P);
    assert_eq!(d.sel(), 0);
    assert_eq!(d.undo_steps(), 0, "a note is no decision");
}

// ---- Visual mode ----------------------------------------------------------------

#[test]
fn visual_mode_applies_to_selection() {
    let mut d = Driver::singles(9);
    d.select(1);
    d.keys("V");
    assert_eq!(d.app.visual_rows(), Some(1..=1));
    d.keys("jj");
    assert_eq!(d.sel(), 3);
    assert_eq!(
        d.app.visual_rows(),
        Some(1..=3),
        "moves extend the selection"
    );
    d.keys("a");
    assert_eq!(d.positions(A), vec![1, 2, 3]);
    assert_eq!(d.app.visual, None, "deciding leaves visual mode");
    assert_eq!(d.undo_steps(), 1);
}

#[test]
fn visual_f_flags_the_selection() {
    let mut d = Driver::singles(6);
    d.keys("Vjf");
    assert_eq!(d.positions(F), vec![0, 1]);
    assert_eq!(*d.overlay(), Overlay::None);
    assert_eq!(d.app.visual, None);
}

#[test]
fn esc_leaves_visual_mode_and_decides_nothing() {
    let mut d = Driver::new(6);
    d.keys("Vj<esc>");
    assert_eq!(d.app.visual, None);
    assert!(!d.in_pane());
    assert!(d.decisions().iter().all(|x| *x == P));
    d.keys("Vh");
    assert_eq!(d.app.visual, None, "h is view.back too");
}

#[test]
fn another_action_leaves_visual_mode_then_runs() {
    let mut d = Driver::new(6);
    d.keys("Vj?");
    assert_eq!(d.app.visual, None);
    assert_eq!(*d.overlay(), Overlay::Help);
    assert!(d.decisions().iter().all(|x| *x == P));
}

// ---- Undo -----------------------------------------------------------------------

#[test]
fn u_undoes_through_the_reviews_history() {
    let mut d = Driver::singles(6);
    d.keys("aa");
    assert_eq!(d.sel(), 2);
    let effects = d.keys("u");
    assert!(effects.contains(&Effect::Save), "{effects:?}");
    assert_eq!(d.decisions()[..2], [A, P]);
    assert_eq!(d.sel(), 1, "the cursor goes to the unit undone");
    d.keys("u");
    assert!(d.decisions().iter().all(|x| *x == P));
    d.keys("u");
    assert!(
        d.decisions().iter().all(|x| *x == P),
        "nothing left to undo"
    );
    assert!(!d.status().is_empty(), "says there is nothing to undo");
}

#[test]
fn undo_survives_restart() {
    let mut r = review(singles(6));
    r.repo_root = PathBuf::from("/v2/undo-survives-restart");
    let mut d = Driver::with(r, Keymap::default());
    d.keys("aa");
    assert_eq!(d.decisions()[..2], [A, A]);
    teer::review::store::save(&d.app.review).unwrap();

    let r = &d.app.review;
    let back = teer::review::store::load(&r.repo_root, None, &r.base, &r.head, &r.head_commit)
        .expect("saved");
    let mut d = Driver::with(back, Keymap::default());
    assert_eq!(d.decisions()[..2], [A, A]);
    d.keys("uu");
    assert!(
        d.decisions().iter().all(|x| *x == P),
        "undo after a restart"
    );
}

// ---- Views ----------------------------------------------------------------------

#[test]
fn l_and_enter_open_any_unit_in_the_unit_view() {
    for (pos, keys) in [(1, "l"), (2, "<cr>")] {
        let mut d = Driver::new(6);
        flag(&mut d, &[2]);
        d.select(pos);
        d.keys(keys);
        assert!(d.in_pane(), "{keys}");
    }
}

#[test]
fn h_and_esc_do_nothing_on_the_list_outside_visual_mode() {
    let mut d = Driver::new(6);
    d.select(2);
    for keys in ["h", "<esc>"] {
        assert!(d.keys(keys).is_empty(), "{keys}");
        assert!(!d.in_pane());
        assert_eq!(d.sel(), 2);
        assert_eq!(*d.overlay(), Overlay::None);
    }
}

#[test]
fn q_and_colon_q_save_and_quit_from_the_list() {
    let mut d = Driver::new(3);
    assert_eq!(d.keys("q"), vec![Effect::Save, Effect::Quit]);
    let mut d = Driver::new(3);
    assert_eq!(d.keys(":q<cr>"), vec![Effect::Save, Effect::Quit]);
}

#[test]
fn shift_k_opens_ask() {
    // On the queue: the unit view, with the ask panel open.
    let mut d = Driver::new(3);
    d.keys("K");
    assert!(d.in_pane());
    assert!(d.app.pane.on_ask);
    // In the unit view: the ask tile, typing; esc stops typing, a second
    // esc closes the tile.
    d.keys("<esc>");
    assert!(d.app.pane.on_ask);
    assert!(!d.app.pane.typing);
    d.keys("<esc>");
    assert!(!d.app.pane.on_ask);
    d.keys("K");
    assert!(d.app.pane.on_ask);
    assert!(d.app.pane.typing);
    assert_eq!(*d.overlay(), Overlay::None);
}

#[test]
fn question_mark_opens_the_help() {
    let mut d = Driver::new(3);
    d.keys("?");
    assert_eq!(*d.overlay(), Overlay::Help);
}

// ---- Go to ----------------------------------------------------------------------

#[test]
fn gf_opens_the_editor_at_the_unit() {
    let mut us = units(3);
    us[0].new_range = Some(Range::new(12, 20));
    let mut d = Driver::of(us);
    d.select_id("u0");
    assert_eq!(
        d.keys("gf"),
        vec![Effect::Edit {
            file: PathBuf::from("f0.rs"),
            line: 12
        }]
    );
}

#[test]
fn za_says_when_nothing_is_accepted_for_you() {
    let mut d = Driver::new(3);
    assert!(d.keys("za").is_empty());
    assert_eq!(d.status(), "No units are accepted for you.");
}

#[test]
fn zp_goes_to_the_next_severity_and_says_what_is_not_listed() {
    let mut d = Driver::new(3);
    assert_eq!(d.keys("zp"), vec![Effect::Save]);
    assert_eq!(d.app.severity, teer::severity::Severity::Medium);
    assert_eq!(
        d.status(),
        "Severity: medium+. 3 units below it not listed."
    );
    assert_eq!(d.keys("3zp"), vec![Effect::Save]);
    assert_eq!(d.status(), "Severity: all.");
}

// ---- Leader: tools --------------------------------------------------------------

#[test]
fn the_v1_tile_keys_are_gone_from_the_queue_and_the_unit_view() {
    // v1's tile: what to do (`␣w`). (`␣a`, once the agent reading the
    // tests, asks for advice now.)
    let keys = "<space>w";
    let mut d = Driver::of(units(3).into_iter().map(described).collect());
    d.app.has_agent = true;
    d.app.review.agent_session = Some(teer::review::model::SessionRef::default());
    assert!(d.keys(keys).is_empty(), "{keys}");
    assert!(!d.in_pane(), "{keys}");
    assert_eq!(d.decisions(), vec![P, P, P], "{keys}");
    d.keys("l");
    assert!(d.in_pane(), "{keys}");
    assert!(d.keys(keys).is_empty(), "{keys}");
    assert!(!d.app.pane.on_ask, "{keys}");
}

#[test]
fn leader_e_asks_for_a_proposed_change() {
    // From the tree, the focus staying there: no agent, no change.
    let mut d = Driver::new(3);
    d.keys("<space>e");
    assert!(!d.in_pane());
    assert_eq!(d.app.selected_id().as_deref(), Some("u0"));
    assert_eq!(d.status(), "No agent: proposing a change needs one.");
    // With an agent and something to fix (a note): the agent is asked.
    d.app.has_agent = true;
    d.app.review.agent_session = Some(teer::review::model::SessionRef::default());
    d.app.review.unit_mut("u0").unwrap().dive.note = "check the owner".into();
    assert_eq!(
        d.keys("<space>e"),
        vec![Effect::Dive {
            unit_id: "u0".into(),
            kind: DiveKind::Fix,
            web: false
        }]
    );
}

#[test]
fn p_and_shift_p_put_proposed_hunks_into_the_code() {
    use teer::fix::{HunkState, Proposal, ProposedHunk, Reason};

    let mut d = Driver::new(3);
    assert!(d.keys("p").is_empty());
    assert_eq!(d.status(), "No proposed change: ␣e asks for one.");
    let hunk = |line: u32| ProposedHunk {
        file: PathBuf::from("f0.rs"),
        lines: Range::new(line, line),
        old: format!("l{line}"),
        new: format!("L{line}"),
        why: String::new(),
        parses: true,
        state: HunkState::Proposed,
    };
    d.app.review.unit_mut("u0").unwrap().dive.results.insert(
        DiveKind::Fix,
        DiveResult {
            proposal: Some(Proposal {
                reason: Reason::Note,
                summary: "s".into(),
                hunks: vec![hunk(2), hunk(9)],
                dropped: 0,
            }),
            ..Default::default()
        },
    );
    // `p`: its first hunk, asked about over the queue; yes puts it in.
    assert!(d.keys("p").is_empty());
    assert!(!d.in_pane());
    assert_eq!(
        d.overlay(),
        &Overlay::ConfirmApply {
            id: "u0".into(),
            hunks: vec![0],
        }
    );
    assert_eq!(
        d.keys("y"),
        vec![Effect::ApplyHunks {
            unit_id: "u0".into(),
            hunks: vec![0],
        }]
    );
    // `P`: every one; esc says no.
    d.keys("P");
    assert_eq!(
        d.overlay(),
        &Overlay::ConfirmApply {
            id: "u0".into(),
            hunks: vec![0, 1],
        }
    );
    assert!(d.keys("<esc>").is_empty());
    assert_eq!(d.overlay(), &Overlay::None);
}

#[test]
fn s_sends_the_tiles_result_to_an_agent_session() {
    let mut d = Driver::new(3);
    assert!(d.keys("s").is_empty());
    assert_eq!(d.status(), "Open the ask tile (K) to send its result.");
    d.app.has_agent = true;
    d.app.review.agent_session = Some(teer::review::model::SessionRef::fresh(
        "mock",
        PathBuf::from("/r"),
    ));
    d.app.review.unit_mut("u0").unwrap().dive.results.insert(
        DiveKind::Recommend,
        DiveResult {
            text: "Retry once.".into(),
            ..Default::default()
        },
    );
    d.keys("l");
    assert!(d.keys("s").is_empty());
    assert_eq!(d.status(), "Open the ask tile (K) to send its result.");
    // On the advice: the sessions are looked for, with the message.
    d.keys("K<esc>");
    let effects = d.keys("s");
    let [Effect::ListSessions { text, what }] = effects.as_slice() else {
        panic!("{effects:?}");
    };
    assert_eq!(what, "the advice");
    assert!(text.contains("The advice:\nRetry once.\n"), "{text}");
}

#[test]
fn d_deletes_the_units_note_after_asking() {
    let mut d = Driver::new(3);
    assert!(d.keys("d").is_empty());
    assert_eq!(d.status(), "No note here to delete.");
    d.app.review.unit_mut("u0").unwrap().dive.note = "check this".into();
    d.keys("d");
    assert_eq!(*d.overlay(), Overlay::ConfirmDeleteNote { id: "u0".into() });
    let effects = d.keys("y");
    assert!(effects.contains(&Effect::Save), "{effects:?}");
    assert_eq!(d.note("u0"), "");
    assert_eq!(*d.overlay(), Overlay::None);
}

#[test]
fn plus_and_minus_mark_the_finding_useful_or_not_and_again_take_the_mark_off() {
    let mut d = Driver::of(vec![described(unit(0, "f0.rs"))]);
    d.app.review.repo_root = PathBuf::from("/v2/keymap-useful");
    d.app.review.units[0].prep = teer::review::model::Prep::Ready;
    let mark = |d: &Driver| d.app.review.units[0].dive.useful.values().next().copied();
    let effects = d.keys("+");
    assert!(effects.contains(&Effect::Save), "{effects:?}");
    assert_eq!(mark(&d), Some(true));
    assert_eq!(d.status(), "Marked useful: Changes how orders are charged.");
    d.keys("-");
    assert_eq!(mark(&d), Some(false));
    assert_eq!(
        d.status(),
        "Marked not useful: Changes how orders are charged."
    );
    d.keys("-");
    assert_eq!(mark(&d), None);
    assert_eq!(
        d.status(),
        "Mark taken off: Changes how orders are charged."
    );
}

#[test]
fn zf_lists_only_what_is_flagged_and_again_every_unit() {
    let mut d = Driver::new(3);
    d.unit_keys("u1", "f");
    d.keys("zf");
    assert!(d.app.flagged_only);
    assert_eq!(d.app.order.len(), 1);
    assert_eq!(d.id_at(0), "u1", "the one unit listed is the flagged one");
    d.keys("zf");
    assert!(!d.app.flagged_only);
    assert_eq!(d.app.order.len(), 3);
}

#[test]
fn zc_lists_only_what_has_a_proposed_change_and_again_every_unit() {
    let mut d = Driver::new(3);
    d.keys("zc");
    assert!(d.app.proposed_only);
    assert!(d.app.order.is_empty(), "nothing is proposed");
    d.keys("zc");
    assert!(!d.app.proposed_only);
    assert_eq!(d.app.order.len(), 3);
}

#[test]
fn leader_s_opens_the_settings() {
    let mut d = Driver::new(3);
    assert_eq!(d.keys("<space>s"), vec![Effect::Settings]);
}

// ---- Command line ---------------------------------------------------------------

#[test]
fn colon_w_opens_the_finish_sheet_on_the_step_that_fits() {
    use teer::session::finish::Step;
    let mut d = Driver::new(3);
    d.keys(":w<cr>");
    assert_eq!(*d.overlay(), Overlay::Finish { sel: 0 });
    assert_eq!(d.app.finish_step(), Some(Step::KeepReviewing));
    d.keys("<esc>");

    let mut d = Driver::new(3);
    accept(&mut d, &[0, 1, 2]);
    d.keys(":w<cr>");
    assert_eq!(d.app.finish_step(), Some(Step::Commit));
}

#[test]
fn colon_e_reruns_and_colon_e_bang_asks_before_resetting() {
    let mut d = Driver::new(3);
    assert_eq!(d.keys(":e<cr>"), vec![Effect::Rerun]);
    accept(&mut d, &[0, 1]);
    d.keys(":e!<cr>");
    assert_eq!(*d.overlay(), Overlay::ConfirmReset);
    let effects = d.keys("y");
    assert!(effects.contains(&Effect::Save), "{effects:?}");
    assert!(d.decisions().iter().all(|x| *x == P));
}

#[test]
fn command_line_accepts_four_commands() {
    // `:w`, `:e`, `:e!` and `:q` are above; anything else is an error that
    // changes nothing.
    for cmd in [":x<cr>", ":wq<cr>", ":E<cr>"] {
        let mut d = Driver::singles(3);
        accept(&mut d, &[1]);
        d.select(2);
        assert!(d.keys(cmd).is_empty(), "{cmd}");
        let typed = cmd.trim_end_matches("<cr>");
        assert_eq!(d.status(), format!("Not a command: {typed}"));
        assert_eq!(*d.overlay(), Overlay::None);
        assert_eq!(d.decisions(), vec![P, A, P]);
        assert_eq!(d.sel(), 2);
        // The keys after it are normal keys again.
        d.keys("k");
        assert_eq!(d.sel(), 1);
    }
}

#[test]
fn keys_bound_nowhere_do_nothing_on_the_list() {
    for keys in ["y", "c", "p"] {
        let mut d = Driver::new(3);
        d.select(1);
        assert!(d.keys(keys).is_empty(), "{keys}");
        assert_eq!(*d.overlay(), Overlay::None, "{keys}");
        assert_eq!(d.sel(), 1, "{keys}");
        assert!(d.decisions().iter().all(|x| *x == P), "{keys}");
    }
}

// ---- The pane's ask tile ---------------------------------------------------------

#[test]
fn tile_keys_move_the_focus_and_zoom_in_the_pane_only() {
    let mut d = Driver::new(3);
    d.app.has_agent = true;
    d.app.review.agent_session = Some(teer::review::model::SessionRef::default());
    d.app.cfg.dive_web = false;
    // On the tree they do nothing.
    for keys in ["<tab>", "gt", "<s-tab>", "gT", "zz"] {
        assert!(d.keys(keys).is_empty(), "{keys}");
        assert_eq!((d.in_pane(), d.sel()), (false, 0), "{keys}");
        assert!(!d.app.pane.zoom && !d.app.pane.on_ask, "{keys}");
    }
    // `<space>e` with nothing to fix says why, and opens no tile.
    d.keys("<space>e");
    assert!(!d.in_pane() && !d.app.pane.ask);
    assert!(
        d.status().starts_with("Nothing to fix yet"),
        "{}",
        d.status()
    );
    // In the pane with no tile open, the focus has nowhere to go.
    d.keys("l<tab>gt");
    assert!(d.in_pane() && !d.app.pane.on_ask);
    // `K` opens the ask tile: the focus goes between it and the code.
    d.keys("K<esc>");
    assert!(d.app.pane.ask && d.app.pane.on_ask);
    for (keys, on_ask) in [
        ("<tab>", false),
        ("gt", true),
        ("<s-tab>", false),
        ("gT", true),
    ] {
        d.keys(keys);
        assert_eq!(d.app.pane.on_ask, on_ask, "{keys}");
    }
    d.keys("zz");
    assert!(d.app.pane.zoom);
    d.keys("zz");
    assert!(!d.app.pane.zoom);
}

// ---- Advice -----------------------------------------------------------------------

#[test]
fn space_a_asks_for_advice_from_the_queue_and_the_unit_view_only_when_pressed() {
    let mut d = Driver::of(singles(3).into_iter().map(described).collect());
    d.app.has_agent = true;
    d.app.review.agent_session = Some(teer::review::model::SessionRef::default());
    let asks = |effects: &[Effect]| {
        effects
            .iter()
            .filter(|e| {
                matches!(
                    e,
                    Effect::Dive {
                        kind: DiveKind::Recommend,
                        ..
                    }
                )
            })
            .count()
    };
    assert_eq!(asks(&d.keys("l")), 0, "opening asks nothing");
    assert_eq!(asks(&d.keys("K<cr>")), 1);
    assert!(d.app.pane.on_ask);
    d.keys("hh");
    assert!(!d.in_pane());
    // From the queue: the unit view on the next unit, asking.
    d.keys("j");
    let next = d.app.selected_id().unwrap();
    assert_eq!(asks(&d.keys("K<cr>")), 1);
    assert!(d.in_pane());
    assert_eq!(d.app.selected_id().unwrap(), next);
}

// ---- The old screens' keys ------------------------------------------------------

#[test]
fn the_v1_screens_keys_do_nothing_in_the_queue_or_the_unit_view() {
    // Swipe, the Flagged screen's arrow keys, resolutions, ask again. Its
    // tile keys (`tab` `gt` `zz`) are the unit view's again.
    for keys in ["s", "<right>", "<left>", "o", "x", "r"] {
        let mut d = Driver::new(3);
        d.select(1);
        assert!(d.keys(keys).is_empty(), "{keys}");
        assert!(!d.in_pane(), "{keys}");
        assert_eq!(d.sel(), 1, "{keys}");
        assert_eq!(*d.overlay(), Overlay::None, "{keys}");
        d.keys("l");
        assert!(d.keys(keys).is_empty(), "{keys}");
        assert!(d.in_pane(), "{keys}");
        assert!(!d.app.pane.on_ask, "{keys}");
        assert_eq!(*d.overlay(), Overlay::None, "{keys}");
        assert_eq!(d.decisions(), vec![P, P, P], "{keys}");
    }
}

#[test]
fn space_shift_m_sends_what_is_flagged_or_says_nothing_is() {
    let mut d = Driver::new(3);
    assert!(d.keys("<space>M").is_empty());
    assert!(
        d.status().starts_with("Nothing is flagged"),
        "{}",
        d.status()
    );
    d.keys("f");
    let e = d.keys("<space>M");
    assert!(
        matches!(e.last(), Some(Effect::ListSessions { .. })),
        "{e:?}"
    );
}

// ---- The keymap's modes ---------------------------------------------------------

/// One case per row of the default table: every default key is typed, as
/// it is, by a test in this file.
#[test]
fn every_default_binding() {
    let src = include_str!("v2_keymap.rs");
    let missing: Vec<String> = Keymap::default()
        .bindings()
        .map(|(a, t)| {
            let typed = match t {
                Trigger::Keys(_) => t.notation(),
                Trigger::Command(c) => format!(":{c}<cr>"),
            };
            (a, typed)
        })
        .filter(|(_, typed)| !src.contains(&format!("\"{typed}\"")))
        .map(|(a, typed)| format!("{typed} ({})", a.id()))
        .collect();
    assert!(missing.is_empty(), "no test types {missing:?}");
}

#[test]
fn screens_receive_actions_not_keys() {
    // Move accept from `a` to `e`: every screen follows the keymap.
    let over = HashMap::from([("decide.accept".to_string(), KeySpec::One("e".into()))]);
    let keys = || Keymap::new(&over, 1000).unwrap().0;

    let mut d = Driver::with(review(units(6)), keys());
    assert!(d.keys("a").is_empty());
    assert_eq!(d.decision(0), P, "a is unbound now");
    d.keys("e");
    assert_eq!(d.decision(0), A);

    let mut d = Driver::with(review(units(6)), keys());
    flag(&mut d, &[0, 1]);
    d.keys("l");
    assert!(d.in_pane());
    let on = d.app.selected_id().unwrap();
    d.keys("a");
    assert_eq!(d.decision_of(&on), F, "unit view: a is unbound");
    d.keys("e");
    assert_eq!(d.decision_of(&on), A, "unit view: e accepts");
}

#[test]
fn prefix_waits_shows_hint_and_times_out() {
    let mut d = Driver::singles(6);
    d.select(3);
    assert!(d.keys("g").is_empty());
    assert_eq!(d.app.keys.pending().as_deref(), Some("g"));
    assert!(
        d.app
            .keys
            .hint()
            .contains(&("f".to_string(), Action::GotoEditor))
    );
    let s = d.render(120, 30);
    assert!(
        s.contains(Action::GotoEditor.describe()),
        "the hint line lists what can follow:\n{s}"
    );

    assert!(d.timeout(), "the prefix is dropped");
    assert_eq!(d.app.keys.pending(), None);
    let s = d.render(120, 30);
    assert!(!s.contains(Action::GotoEditor.describe()), "{s}");
    // `g` alone after the timeout: `g` starts again; `gg` still works.
    d.keys("gg");
    assert_eq!(d.sel(), 0);

    // `<space>`, then the timeout, then `n`: n alone (next pending).
    let mut d = Driver::singles(6);
    accept(&mut d, &[1]);
    d.keys("<space>");
    d.timeout();
    d.keys("n");
    assert_eq!(*d.overlay(), Overlay::None, "nothing opens");
    assert_eq!(d.sel(), 2);
}

#[test]
fn the_prefix_timeout_is_configurable() {
    let (keys, _) = Keymap::new(&HashMap::new(), 3000).unwrap();
    let mut d = Driver::with(review(units(6)), keys);
    d.select(4);
    d.keys("g");
    assert!(!d.timeout(), "1.1 s is within 3 s");
    d.keys("g");
    assert_eq!(d.sel(), 0);
}

#[test]
fn counts_apply_and_esc_drops_them() {
    let mut d = Driver::singles(9);
    d.keys("3j");
    assert_eq!(d.sel(), 3);
    d.keys("5");
    assert_eq!(d.app.keys.pending().as_deref(), Some("5"));
    d.keys("<esc>");
    assert_eq!(d.app.keys.pending(), None);
    assert_eq!(d.sel(), 3, "esc with a count does nothing else");
    d.keys("a");
    assert_eq!(d.positions(A), vec![3], "the count is gone");
    // A count waits for its action, with no timeout.
    d.keys("2");
    d.timeout();
    d.keys("a");
    assert_eq!(d.positions(A), vec![3, 4, 5]);
}

#[test]
fn rebinding_changes_dispatch_and_help() {
    let over = HashMap::from([
        ("decide.accept".to_string(), KeySpec::One("e".into())),
        (
            "move.next_file".to_string(),
            KeySpec::Many(vec!["<c-n>".into(), "]n".into()]),
        ),
    ]);
    let (keys, warnings) = Keymap::new(&over, 1000).unwrap();
    assert!(warnings.is_empty(), "{warnings:?}");
    // Four files: `e` accepts the unit and goes on to the file's next.
    let mut d = Driver::with(review(units(12)), keys);
    d.keys("a");
    assert_eq!(d.decision(0), P);
    d.keys("e");
    assert_eq!(d.decision(0), A);
    assert_eq!(d.decision(1), P);
    assert_eq!(d.sel(), 1);
    d.keys("<c-n>");
    assert_eq!(d.sel(), 3);
    d.keys("]n");
    assert_eq!(d.sel(), 6);
    d.keys("[f");
    assert_eq!(d.sel(), 3, "the keys not rebound keep working");
    d.keys("]f");
    assert_eq!(d.sel(), 3, "]f is no longer bound");

    // The queue's help.
    d.keys("?");
    assert_eq!(*d.overlay(), Overlay::Help);
    let help = d.render(120, 50);
    // The row's keys: what is before its words (the help has columns).
    let accept_rows: Vec<&str> = help
        .lines()
        .filter_map(|l| l.split_once("accept /").map(|(keys, _)| keys))
        .collect();
    assert!(
        accept_rows
            .iter()
            .any(|l| l.split_whitespace().any(|w| w == "e")),
        "help names e for accept:\n{help}"
    );
    assert!(
        !accept_rows
            .iter()
            .any(|l| l.split_whitespace().any(|w| w == "a")),
        "and no longer a:\n{help}"
    );
}

#[test]
fn f_on_a_unit_with_a_note_keeps_it_as_it_was() {
    let mut d = Driver::of(vec![unit(0, "a.rs"), unit(1, "a.rs")]);
    d.app.review.unit_mut("u0").unwrap().dive.note = "old".into();
    d.keys("f");
    assert_eq!(*d.overlay(), Overlay::None);
    assert_eq!(d.note("u0"), "old");
    assert_eq!(d.decision_of("u0"), F);
}
