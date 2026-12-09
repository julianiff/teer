//! What a review offers: the help's rows, the questions the ask tile
//! offers, and the severity bar.

use crate::common;

use common::v2::Driver;
use teer::review::model::SessionRef;
use teer::session::suggest::Offer;
use teer::session::{Effect, Overlay};

/// A review of three units with an agent.
fn driver() -> Driver {
    let mut d = Driver::new(3);
    d.app.has_agent = true;
    d.app.review.agent_session = Some(SessionRef::default());
    d
}

thread_local! {
    static NOT_NOW_ROWS: std::cell::RefCell<String> = const { std::cell::RefCell::new(String::new()) };
}

/// The help's rows as text, a row a line: the ones that do something
/// right now, and the ones under "Not now".
fn help_rows(d: &Driver) -> (String, String) {
    use teer::session::help::{NOT_NOW, help_groups, screen_actions};
    let (mut now, mut not_now) = (String::new(), String::new());
    for (name, rows) in help_groups(&d.app, screen_actions(&d.app)) {
        for r in rows {
            assert_eq!(r.off, name == NOT_NOW, "{}", r.what);
            let to = if r.off { &mut not_now } else { &mut now };
            to.push_str(&format!("{}  {}\n", r.keys, r.what));
        }
    }
    (now, not_now)
}

#[test]
fn the_help_lists_the_tools_of_a_review() {
    let mut d = driver();
    d.keys("l?");
    let (help, _) = help_rows(&d);
    for word in ["ask about the unit", "propose a change"] {
        assert!(help.contains(word), "help lacks {word}:\n{help}");
    }
}

#[test]
fn a_signature_the_change_made_long_is_offered_as_two_questions() {
    use teer::review::model::Signature;
    let mut d = driver();
    let i = d.app.order[d.app.sel];
    let name = {
        let u = &mut d.app.review.units[i];
        u.signature = Some(Signature {
            params: 11,
            optional: 9,
            alike: 9,
            alike_type: "string".into(),
            before: Some(8),
        });
        u.symbol.rsplit("::").next().unwrap().to_string()
    };
    d.keys("l");
    let offered = d.app.suggestions();
    let design = offered
        .iter()
        .find(|s| s.text.starts_with("Is the signature of"))
        .expect("the design question");
    assert_eq!(
        design.text,
        format!(
            "Is the signature of {name} a design weakness? It has 11 parameters, 3 new, 9 optional, \
9 of type string. Read its callers and say what to do in this change."
        )
    );
    assert_eq!(design.offer, Offer::Question);
    assert_eq!(design.about, "signature · 11 parameters");
    assert!(
        offered.iter().any(|s| s.text
            == format!(
                "Do the callers of {name} pass its 11 arguments by position, and can two change \
places with no error?"
            )),
        "{offered:?}"
    );
    // Not when the change left the list as long as it was.
    d.app.review.units[i].signature.as_mut().unwrap().before = Some(11);
    assert!(
        !d.app
            .suggestions()
            .iter()
            .any(|s| s.text.contains("signature")),
        "{:?}",
        d.app.suggestions()
    );
}

#[test]
fn an_answer_offers_what_to_ask_next_and_its_number_asks_it() {
    let mut d = driver();
    let e = d.keys("l");
    // No tile, and nothing asked yet.
    assert!(!d.app.pane.ask);
    assert!(!e.iter().any(|x| matches!(x, Effect::Dive { .. })), "{e:?}");
    let offered: Vec<_> = d.app.suggestions().into_iter().map(|s| s.offer).collect();
    assert_eq!(offered, [Offer::Advice]);
    // The reviewer's own question. (The first question of a session asks
    // whether it may use the web.)
    d.keys("Kwho calls it?<cr>");
    assert_eq!(d.overlay(), &Overlay::ConfirmWeb);
    let e = d.keys("n");
    assert!(e.iter().any(|x| matches!(x, Effect::Ask { .. })), "{e:?}");
    // What its answer leads to is offered, with what it follows up.
    let n = d.app.review.questions.len() - 1;
    d.app.review.questions[n].answer = Some(teer::review::model::Answer {
        text: "AssetController::show calls it without a check.".into(),
        next: vec!["Does a test cover a user without access?".into()],
        ..Default::default()
    });
    let next = d.app.suggestions();
    assert_eq!(next.len(), 2);
    assert_eq!(next[1].text, "Does a test cover a user without access?");
    assert_eq!(next[1].about, "the last answer");
    let shown = d.render(160, 40);
    assert!(
        shown.contains("2 Does a test cover a user without access? (the last answer)"),
        "{shown}"
    );
    // Its number and enter asks it, as the reviewer's own.
    let e = d.keys("2<cr>");
    assert!(e.iter().any(|x| matches!(x, Effect::Ask { .. })), "{e:?}");
    let asked = d.app.review.questions.last().unwrap();
    assert_eq!(asked.text, "Does a test cover a user without access?");
    // Asked: no longer offered.
    assert_eq!(d.app.suggestions().len(), 1);
}

#[test]
fn the_queue_has_the_severity_bar_and_what_the_agent_left_says_so() {
    let mut d = driver();
    let shown = d.render(120, 30);
    assert!(
        shown.contains(" Severity  [all 3]  medium+ 0  high 0"),
        "{shown}"
    );
    // Flagged (the unit under the cursor, and no other of the file's
    // three): the bar names the key that sends it.
    d.keys("f");
    let shown = d.render(120, 30);
    assert!(
        shown.contains("␣M sends 1 flagged unit to your agent"),
        "{shown}"
    );
    // A selection flags the file's other two.
    d.keys("Vf");
    let shown = d.render(120, 30);
    assert!(
        shown.contains("␣M sends 3 flagged units to your agent"),
        "{shown}"
    );
    let e = d.keys("<space>M");
    assert!(
        matches!(e.last(), Some(Effect::ListSessions { what, .. }) if what == "what is flagged"),
        "{e:?}"
    );
    // A round that left the unit as it was: its row says so.
    let id = d
        .app
        .review
        .units
        .iter()
        .find(|u| u.decision == teer::review::model::Decision::Investigate)
        .unwrap()
        .id
        .clone();
    d.app.review.flow.round = 1;
    d.app.review.flow.not_fixed = vec![id];
    let shown = d.render(120, 30);
    assert!(shown.contains("not fixed"), "{shown}");
    assert!(shown.contains("round 1 of 3"), "{shown}");
}

// ---- `?` lists what does nothing now last, and says why -----------------------

#[test]
fn the_help_lists_what_does_nothing_right_now_last_and_says_why() {
    let help = |d: &mut Driver| {
        d.keys("?");
        let (s, off) = help_rows(d);
        d.keys("<esc>");
        // What does nothing is found in the second.
        NOT_NOW_ROWS.with(|c| *c.borrow_mut() = off);
        s
    };
    let not_now = || NOT_NOW_ROWS.with(|c| c.borrow().clone());
    let mut d = driver();
    let s = help(&mut d);
    // Nothing decided, noted or flagged yet: nothing to undo, delete,
    // reset or list.
    for gone in [
        "undo the last decision",
        "delete the note",
        "re-run and reset every decision",
        "list only the flagged units",
        "show units accepted for you",
    ] {
        assert!(!s.contains(gone), "{gone}:\n{s}");
        assert!(not_now().contains(gone), "{gone}:\n{}", not_now());
    }
    for why in [
        "undo the last decision · nothing to undo",
        "delete the note · no note",
        "list only the flagged units · nothing flagged",
    ] {
        assert!(not_now().contains(why), "{why}:\n{}", not_now());
    }
    for there in ["accept / flag the unit", "edit the note", "finish"] {
        assert!(s.contains(there), "{there}:\n{s}");
    }
    // A flag and a note later, they are there.
    d.keys("f");
    d.keys("ggia note<cr>");
    let s = help(&mut d);
    for there in [
        "undo the last decision",
        "delete the note",
        "re-run and reset every decision",
        "list only the flagged units",
    ] {
        assert!(s.contains(there), "{there}:\n{s}");
    }
    // The unit view: no hunk to put in while none is proposed, and the
    // tile keys only with a tile open.
    d.keys("l");
    let s = help(&mut d);
    assert!(!s.contains("put the proposed hunk"), "{s}");
    assert!(!s.contains("next / previous tile"), "{s}");
    d.keys("K<esc>");
    let s = help(&mut d);
    assert!(s.contains("next / previous tile"), "{s}");
    assert!(s.contains("zoom what has the focus"), "{s}");
    // Without an agent no tile is open, and what needs one is not listed.
    let mut d = Driver::new(3);
    d.keys("l");
    let s = help(&mut d);
    for gone in ["next / previous tile", "ask about the unit", "advice"] {
        assert!(!s.contains(gone), "{gone}:\n{s}");
    }
    assert!(
        not_now().contains("ask about the unit · needs an agent"),
        "{}",
        not_now()
    );
    assert!(s.contains("open in the editor"), "{s}");
}
