//! Proposed changes that teer asks for by itself (see FEATURES.md, proposed
//! changes): what a proposal answers (the note, then the statements that
//! weigh medium or high, then the advice, then the flag alone), and when
//! teer asks: for a unit the reviewer flagged or wrote a note on, once per
//! unit and code, not for an accepted unit, not for what teer found alone,
//! not before the unit is described, not with `auto = false`, not without
//! an agent.

use crate::common;

use common::v2::{Driver, review, singles, unit};
use teer::fix::propose::target;
use teer::fix::{Proposal, Reason};
use teer::review::dive::DiveEvent;
use teer::review::model::{
    Change, Decision, DiveKind, DiveResult, LineRef, Marker, Prep, Risk, SessionRef, Side, Unit,
};
use teer::review::prepare::PrepareEvent;
use teer::session::app::{AppEvent, Effect, Overlay};

fn statement(text: &str, risk: Risk) -> Change {
    Change {
        marker: Marker::Changed,
        statement: text.into(),
        evidence: vec![LineRef {
            side: Side::New,
            line: 4,
        }],
        risk,
    }
}

/// `u` described, with a statement of `risk`: a finding from medium on.
fn found(mut u: Unit, risk: Risk) -> Unit {
    u.prep = Prep::Ready;
    u.changes = vec![statement("The id reaches the query unescaped.", risk)];
    u
}

/// Three files of one unit each (`u0`..`u2`), `u1` with a medium finding,
/// and an agent. The cursor is on `u0`'s file.
fn driver() -> Driver {
    let mut us = singles(3);
    us[1] = found(us[1].clone(), Risk::Medium);
    let mut d = Driver::of(us);
    agent(&mut d);
    assert_eq!(d.selected().as_deref(), Some("u0"));
    d
}

fn agent(d: &mut Driver) {
    d.app.has_agent = true;
    d.app.review.agent_session = Some(SessionRef::default());
}

/// The proposed changes `effects` ask for, by unit.
fn asked(effects: &[Effect]) -> Vec<String> {
    effects
        .iter()
        .filter_map(|e| match e {
            Effect::Dive {
                unit_id,
                kind: DiveKind::Fix,
                web: false,
            } => Some(unit_id.clone()),
            _ => None,
        })
        .collect()
}

fn fingerprint(d: &Driver, id: &str) -> String {
    d.app.review.unit(id).unwrap().fingerprint.clone()
}

fn proposed(d: &mut Driver, id: &str, hunks: Vec<teer::fix::ProposedHunk>) -> Vec<Effect> {
    let p = Proposal {
        reason: Reason::Statements,
        summary: "Nothing is wrong: the id is cast before.".into(),
        hunks,
        dropped: 0,
    };
    d.app.on_app_event(AppEvent::Dive(DiveEvent::Proposed {
        id: id.into(),
        fingerprint: fingerprint(d, id),
        text: p.summary.clone(),
        proposal: Box::new(p),
    }))
}

fn failed(d: &mut Driver, id: &str) -> Vec<Effect> {
    d.app.on_app_event(AppEvent::Dive(DiveEvent::Failed {
        id: id.into(),
        fingerprint: fingerprint(d, id),
        kind: DiveKind::Fix,
        error: "boom".into(),
    }))
}

#[test]
fn a_proposal_answers_the_note_then_the_findings_then_the_advice_then_the_flag() {
    let mut u = unit(0, "a.rs");
    assert!(target(&u).is_none());
    // The flag alone: the agent looks for what to improve.
    u.decision = Decision::Investigate;
    let (reason, context) = target(&u).unwrap();
    assert_eq!(reason, Reason::Flagged);
    assert!(
        context.contains("The reviewer flagged this unit"),
        "{context}"
    );
    u.dive.results.insert(
        DiveKind::Recommend,
        DiveResult {
            text: "1. Use a prepared statement.".into(),
            ..Default::default()
        },
    );
    assert_eq!(target(&u).unwrap().0, Reason::Advice);
    // A statement of low risk is no finding.
    u.changes = vec![statement("Renames the helper.", Risk::Low)];
    assert_eq!(target(&u).unwrap().0, Reason::Advice);
    u.changes
        .push(statement("Drops the owner check.", Risk::High));
    u.changes
        .push(statement("Reads the id unescaped.", Risk::Medium));
    let (reason, context) = target(&u).unwrap();
    assert_eq!(reason, Reason::Statements);
    // What is said to be wrong, with its risk and lines; nothing else.
    assert!(
        context.contains("  - [high risk] Drops the owner check. (line 4)"),
        "{context}"
    );
    assert!(
        context.contains("  - [medium risk] Reads the id unescaped. (line 4)"),
        "{context}"
    );
    assert!(!context.contains("Renames the helper."), "{context}");
    assert!(!context.contains("prepared statement"), "{context}");
    for s in [
        "Fix what these statements say is wrong, and nothing else.",
        "describes intended behaviour and nothing is wrong, propose no hunk",
    ] {
        assert!(context.contains(s), "{s}:\n{context}");
    }
    u.dive.note = "Bind the id.".into();
    let (reason, context) = target(&u).unwrap();
    assert_eq!(reason, Reason::Note);
    assert!(!context.contains("owner check"), "{context}");
}

#[test]
fn a_flag_asks_once_and_says_nothing() {
    let mut d = driver();
    // What teer found is no reason by itself: reaching the file asks for
    // nothing.
    assert!(asked(&d.keys("j")).is_empty());
    assert_eq!(d.selected().as_deref(), Some("u1"));
    // The flag asks, as `<space>e` asks, and nothing else opens.
    let effects = d.keys("f");
    assert_eq!(d.decision_of("u1"), Decision::Investigate);
    assert_eq!(asked(&effects), ["u1"]);
    assert_eq!((d.in_pane(), d.overlay()), (false, &Overlay::None));
    assert!(!d.app.pane.ask);
    let u = d.app.review.unit("u1").unwrap();
    assert!(u.dive_pending.contains(&DiveKind::Fix));
    // On its way: not again.
    d.select_id("u1");
    assert!(asked(&d.keys("kj")).is_empty());
    // It failed: logged, not said, and not asked again.
    let said = d.status().to_string();
    failed(&mut d, "u1");
    assert_eq!(d.status(), said);
    assert!(d.app.review.unit("u1").unwrap().dive_pending.is_empty());
    assert!(asked(&d.keys("kj")).is_empty());
    // `<space>e` still asks, and says what comes back.
    assert_eq!(asked(&d.keys("<space>e")), ["u1"]);
    failed(&mut d, "u1");
    assert_eq!(d.status(), "Question (Fix) failed: boom");
    // The flag taken back and set again: the same code is not asked twice.
    assert!(asked(&d.keys("ff")).is_empty());
}

#[test]
fn a_proposal_without_hunks_is_kept_quietly_and_not_asked_again() {
    let mut d = driver();
    assert_eq!(asked(&d.keys("jf")), ["u1"]);
    d.select_id("u1");
    let said = d.status().to_string();
    let effects = proposed(&mut d, "u1", Vec::new());
    assert!(effects.contains(&Effect::Save), "{effects:?}");
    assert!(asked(&effects).is_empty());
    assert_eq!(d.status(), said);
    assert!(asked(&d.keys("kj")).is_empty());
    // Nothing of it in the pane or the bar.
    let text = d.render(120, 30);
    assert!(!text.contains("▎") && !text.contains("proposed"), "{text}");
    // A new session has it saved: still not asked.
    d.app.fix_asked.clear();
    assert!(asked(&d.keys("kj")).is_empty());
    // `<space>e` says what the agent said.
    d.keys("<space>e");
    assert_eq!(
        d.status(),
        "The agent proposed no change: Nothing is wrong: the id is cast before."
    );
    // A note written since asks again, for the note.
    d.keys("h");
    d.app.review.unit_mut("u1").unwrap().dive.note = "Bind it anyway.".into();
    assert_eq!(asked(&d.keys("<space>e")), ["u1"]);
}

#[test]
fn an_accepted_unit_is_not_asked_about() {
    let mut d = driver();
    d.app.review.unit_mut("u1").unwrap().decision = Decision::Accepted;
    assert!(asked(&d.keys("j")).is_empty());
    // Flagged, it still is: the change goes out with the flag.
    d.app.review.unit_mut("u1").unwrap().decision = Decision::Investigate;
    assert_eq!(asked(&d.keys("kj")), ["u1"]);
}

#[test]
fn a_finding_alone_is_no_reason_to_ask_a_flag_or_a_note_is() {
    let d = driver();
    let mut u = d.app.review.unit("u1").unwrap().clone();
    assert!(!d.app.wants_proposal(&u));
    u.changes
        .push(statement("Drops the owner check.", Risk::High));
    assert!(!d.app.wants_proposal(&u));
    // The reviewer's flag is one, and so is a note.
    u.decision = Decision::Investigate;
    assert!(d.app.wants_proposal(&u));
    u.decision = Decision::Pending;
    u.dive.note = "Check the owner.".into();
    assert!(d.app.wants_proposal(&u));
    // Not once the unit is accepted.
    u.decision = Decision::Accepted;
    assert!(!d.app.wants_proposal(&u));

    // In the queue: moving over a finding, into its code and back asks
    // for nothing.
    let mut d = driver();
    assert!(asked(&d.keys("jkjlh")).is_empty());
}

#[test]
fn a_note_alone_is_a_reason_to_ask() {
    let mut d = Driver::singles(2);
    agent(&mut d);
    d.app.review.unit_mut("u1").unwrap().dive.note = "Bind the id.".into();
    assert_eq!(asked(&d.keys("j")), ["u1"]);
}

#[test]
fn with_auto_off_or_no_agent_only_leader_e_asks() {
    let mut d = driver();
    d.app.cfg.propose.auto = false;
    assert!(asked(&d.keys("jf")).is_empty());
    d.select_id("u1");
    assert_eq!(asked(&d.keys("l<space>e")), ["u1"]);
    assert!(d.in_pane());

    let mut d = driver();
    d.app.has_agent = false;
    assert!(asked(&d.keys("jf")).is_empty());
    d.select_id("u1");
    assert!(asked(&d.keys("l<space>e")).is_empty());
}

#[test]
fn a_unit_is_asked_about_once_its_statements_are_in() {
    let mut d = driver();
    {
        let u = d.app.review.unit_mut("u1").unwrap();
        u.prep = Prep::Pending;
        u.changes.clear();
        u.decision = Decision::Investigate;
    }
    assert!(asked(&d.keys("j")).is_empty());
    // Described while the cursor is on its file: asked now.
    let effects = d.app.on_app_event(AppEvent::Prep(PrepareEvent::Ready {
        id: "u1".into(),
        fingerprint: fingerprint(&d, "u1"),
        changes: vec![statement("The id reaches the query unescaped.", Risk::High)],
        summary: Some("Loads an asset.".into()),
        explain: None,
        cost: None,
        unmentioned: None,
        dropped: Vec::new(),
    }));
    assert_eq!(asked(&effects), ["u1"]);
    assert_eq!(d.status(), "");
}

#[test]
fn opening_a_flagged_unit_and_starting_on_its_file_ask_too() {
    // `l` on the file the review opened on.
    let mut us = singles(2);
    us[0] = found(us[0].clone(), Risk::Medium);
    us[0].decision = Decision::Investigate;
    let mut d = Driver::of(us.clone());
    agent(&mut d);
    assert_eq!(asked(&d.keys("l")), ["u0"]);
    assert!(d.in_pane());
    // No tile opens by itself.
    assert!(!d.app.pane.ask);

    // The start, on a review described before.
    let mut d = Driver::of(us);
    let effects = d
        .app
        .start(true, None, Vec::new(), Some(SessionRef::default()));
    assert_eq!(asked(&effects), ["u0"]);
}

#[test]
fn every_flagged_unit_is_asked_about_a_few_at_a_time() {
    let flagged = |mut u: Unit| {
        u.decision = Decision::Investigate;
        u
    };
    let mut us = vec![flagged(unit(0, "a.rs"))];
    us.extend((1..=3).map(|i| flagged(found(unit(i, "b.rs"), Risk::Medium))));
    let mut d = Driver::of(us);
    agent(&mut d);
    d.app.cfg.concurrency = 2;
    // Those of the file under the cursor first.
    assert_eq!(asked(&d.keys("j")), ["u1", "u2"]);
    // One is back: the next one goes out, then the one of another file.
    assert_eq!(asked(&proposed(&mut d, "u1", Vec::new())), ["u3"]);
    assert_eq!(asked(&proposed(&mut d, "u2", Vec::new())), ["u0"]);
    assert!(asked(&proposed(&mut d, "u3", Vec::new())).is_empty());
}

#[test]
fn a_rerun_that_changes_a_flagged_unit_asks_again() {
    let mut d = driver();
    assert_eq!(asked(&d.keys("jf")), ["u1"]);
    d.select_id("u1");
    proposed(&mut d, "u1", Vec::new());
    // The same code: what was proposed is kept, nothing is asked.
    let same = d.app.review.clone();
    let effects = d.app.on_app_event(AppEvent::Rerun(Ok(Box::new(same))));
    assert!(asked(&effects).is_empty());
    // Its code changed: the old proposal is gone, and the cursor on it asks.
    let mut new = review(d.app.review.units.clone());
    for u in &mut new.units {
        u.dive = Default::default();
    }
    new.units[1].fingerprint = "fp1-changed".into();
    let effects = d.app.on_app_event(AppEvent::Rerun(Ok(Box::new(new))));
    assert_eq!(d.selected().as_deref(), Some("u1"));
    assert!(d.app.review.unit("u1").unwrap().prep == Prep::Ready);
    assert_eq!(asked(&effects), ["u1"]);
}

fn open_hunk() -> teer::fix::ProposedHunk {
    teer::fix::ProposedHunk {
        file: "f1.rs".into(),
        lines: teer::review::model::Range::new(3, 5),
        old: "l3\nl4\nl5".into(),
        new: "l3\nfixed\nl5".into(),
        why: "Casts the id.".into(),
        parses: true,
        state: teer::fix::HunkState::Proposed,
    }
}

/// The ids of the units listed, in the list's order.
fn listed(d: &Driver) -> Vec<String> {
    let units = &d.app.review.units;
    d.app.order.iter().map(|&i| units[i].id.clone()).collect()
}

#[test]
fn zc_lists_only_the_units_with_a_proposed_change_and_again_every_unit() {
    let mut d = driver();
    // Nothing proposed yet: no cell in the bar, and `zc` lists nothing.
    assert!(!d.render(120, 20).contains("proposed"));
    d.keys("zc");
    assert!(d.app.proposed_only && d.app.order.is_empty());
    let none = d.render(120, 20);
    assert!(none.contains("[proposed 0]"), "{none}");
    assert!(none.contains("No proposed change waits"), "{none}");
    // A change proposed while only they are listed joins the list.
    proposed(&mut d, "u1", vec![open_hunk()]);
    assert_eq!(listed(&d), ["u1"]);
    assert!(d.render(120, 20).contains("[proposed 1]"));
    // Again: every unit, and the cell stays to say there is one.
    d.keys("zc");
    assert!(!d.app.proposed_only);
    assert_eq!(listed(&d).len(), 3);
    assert_eq!(d.status(), "Listing every unit again.");
    let all = d.render(120, 20);
    assert!(
        all.contains("proposed 1") && !all.contains("[proposed"),
        "{all}"
    );
    // One list at a time: `zf` ends it, and `zc` ends `zf`.
    d.keys("zc");
    assert_eq!(
        d.status(),
        "Listing only the 1 unit with a proposed change."
    );
    d.keys("zf");
    assert!(d.app.flagged_only && !d.app.proposed_only);
    d.keys("zc");
    assert!(d.app.proposed_only && !d.app.flagged_only);
    assert_eq!(listed(&d), ["u1"]);
    // An accepted unit's proposed change waits no more: it leaves.
    d.keys("a");
    assert!(d.app.order.is_empty());
}
