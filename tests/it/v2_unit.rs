//! A unit looked at closer, with the focus in the code pane (U1–U7 of
//! `docs/v2-map.md` §11, and the acceptance scenario "look closer"): `l`
//! moves the focus into the pane on any unit; the ask tile asks the agent
//! what to do about it only on `K` and `enter`; go-to, the leader tools,
//! and deciding without leaving the pane. Keys go in as Neovim notation;
//! the agent's answers come in as the `AppEvent`s the runtime would send,
//! so nothing calls a model.

use crate::common;

use std::path::PathBuf;

use common::v2::{Driver, find, review, unit};
use common::{FixtureRepo, isolate_env};
use teer::config::Config;
use teer::review::ask::Progress;
use teer::review::attention::Level;
use teer::review::dive::DiveEvent;
use teer::review::model::{
    Answer, Change, Decision, DiveKind, LineRef, Marker, Prep, Range, Related, Review, Risk, Side,
    Unit,
};
use teer::review::{BuildOptions, build_review};
use teer::session::app::{AppEvent, Effect};

use Decision::{Accepted as A, Investigate as F, Pending as P};

/// The heading of the advice in the ask tile.
const ADVICE: &str = "Advice";

/// Units whose advice `effects` ask for (`Effect::Dive` of kind
/// Recommend).
fn recommends(effects: &[Effect]) -> Vec<String> {
    asked(effects, DiveKind::Recommend)
}

/// Units whose `kind` answer `effects` ask for.
fn asked(effects: &[Effect], kind: DiveKind) -> Vec<String> {
    effects
        .iter()
        .filter_map(|e| match e {
            Effect::Dive {
                unit_id, kind: k, ..
            } if *k == kind => Some(unit_id.clone()),
            _ => None,
        })
        .collect()
}

/// The question `effects` send to the agent (`Effect::Ask`).
fn question_sent(effects: &[Effect]) -> Option<usize> {
    effects.iter().find_map(|e| match e {
        Effect::Ask { index } => Some(*index),
        _ => None,
    })
}

/// Is the ask tile (`K`) in focus?
fn ask_panel_open(d: &Driver) -> bool {
    d.app.pane.on_ask
}

// ---- Fixtures ---------------------------------------------------------------------

/// Unit names: none is part of another, so the screen tells them apart.
const NAMES: [&str; 7] = [
    "alpha", "bravo", "charlie", "delta", "echo", "foxtrot", "golf",
];

fn at(line: u32) -> Vec<LineRef> {
    vec![LineRef {
        side: Side::New,
        line,
    }]
}

/// Unit `u{i}` named `NAMES[i]` in `f{i/3}.rs`, its level set by `risk`: •
/// high, • medium (described by the agent), • when `None` (needs no
/// description).
fn leveled(i: usize, risk: Option<Risk>) -> Unit {
    let mut u = unit(i, &format!("f{}.rs", i / 3));
    u.symbol = NAMES[i].into();
    u.new_range = Some(Range::new(1 + 10 * (i as u32 % 3), 5 + 10 * (i as u32 % 3)));
    u.summary = Some(format!("{} now charges once.", NAMES[i]));
    if let Some(risk) = risk {
        u.prep = Prep::Ready;
        u.changes = vec![Change {
            marker: Marker::Changed,
            statement: format!("{} charges once.", NAMES[i]),
            evidence: at(2),
            risk,
        }];
    }
    u
}

/// No web search: questions go out without the one-time confirm.
fn cfg() -> Config {
    Config {
        dive_web: false,
        ..Config::default()
    }
}

/// The unit the pane's cursor is on, as an id: the selected one, when
/// the pane draws its head line.
fn on_show(d: &Driver) -> Option<String> {
    let u = d.app.selected()?;
    let head = format!("┃ {}", u.symbol);
    d.render(140, 40).contains(&head).then(|| u.id.clone())
}

/// Move the focus into the pane on unit `id`, from the tree.
fn open(d: &mut Driver, id: &str) -> Vec<Effect> {
    d.select_id(id);
    let effects = d.keys("l");
    assert!(d.in_pane(), "{id}");
    assert_eq!(on_show(d).as_deref(), Some(id));
    effects
}

/// The agent's answer of `kind` about unit `id` arrives.
fn answer(d: &mut Driver, id: &str, kind: DiveKind, text: &str) -> Vec<Effect> {
    let fingerprint = d.app.review.unit(id).unwrap().fingerprint.clone();
    d.app.on_app_event(AppEvent::Dive(DiveEvent::Ready {
        id: id.into(),
        fingerprint,
        kind,
        text: text.into(),
        sources: Vec::new(),
    }))
}

/// Pending units at • or •, in queue order, by id.
fn closer_looks(d: &Driver) -> Vec<String> {
    d.app
        .order
        .iter()
        .filter(|&&i| {
            let u = &d.app.review.units[i];
            u.decision == P && matches!(d.app.shown_level(i), Level::Attention | Level::Look)
        })
        .map(|&i| d.app.review.units[i].id.clone())
        .collect()
}

// ---- U1 ---------------------------------------------------------------------------

/// `big` changes 30 lines at its top and one at its end, far apart.
fn two_hunks() -> (FixtureRepo, Review) {
    isolate_env();
    let body = |head: &dyn Fn(usize) -> String, tail: &str| {
        let mut s = String::from("def big(x):\n");
        for i in 0..30 {
            s.push_str(&format!("    {}\n", head(i)));
        }
        for i in 0..20 {
            s.push_str(&format!("    kept_{i} = {i}\n"));
        }
        s.push_str(&format!("    tail = '{tail}'\n    return x\n"));
        s
    };
    let repo = FixtureRepo::new();
    repo.write("big.py", &body(&|i| format!("old_line_{i} = {i}"), "old"))
        .commit("init");
    repo.write(
        "big.py",
        &body(&|i| format!("first_hunk_{i} = {i}"), "second_hunk"),
    );
    let mut r = build_review(&repo.path(), &BuildOptions::default()).unwrap();
    let u = r.units.iter_mut().find(|u| u.symbol == "big").unwrap();
    u.prep = Prep::Ready;
    u.changes = vec![Change {
        marker: Marker::Changed,
        statement: "Renames the counters.".into(),
        evidence: at(2),
        risk: Risk::Medium,
    }];
    (repo, r)
}

#[test]
fn sections_and_hunk_jumps() {
    let (_repo, r) = two_hunks();
    let id = r
        .units
        .iter()
        .find(|u| u.symbol == "big")
        .unwrap()
        .id
        .clone();
    let mut d = Driver::open_with_agent(r.clone(), cfg());
    open(&mut d, &id);

    // The pane beside the tree: the unit under its name, why it has its
    // level, then the whole change with what the agent says in it. The
    // advice is in a tile of its own, which `K` opens.
    let screen = d.render(140, 200);
    let row = |what: &str| {
        find(&screen, what)
            .unwrap_or_else(|| panic!("{what}:\n{screen}"))
            .1
    };
    let name = screen.lines().nth(row("┃ big") as usize).unwrap();
    assert!(name.trim_start().starts_with("▌┃ big.py"), "{name}");
    let rows = [
        row("┃ big"),
        row("medium risk"),
        row("first_hunk_0 "),
        row("Renames the counters."),
        row("second_hunk"),
    ];
    assert!(rows.windows(2).all(|w| w[0] < w[1]), "{rows:?}\n{screen}");
    assert!(!d.app.pane.ask);
    assert!(!screen.contains("Ask about"), "{screen}");

    // `]c` and `[c` jump between the hunks.
    let first = |s: &str| s.contains("old_line_0 ") || s.contains("first_hunk_0 ");
    let screen = d.render(140, 30);
    assert!(
        first(&screen) && !screen.contains("second_hunk"),
        "{screen}"
    );
    let mut presses = 0;
    while !d.render(140, 30).contains("second_hunk") && presses < 3 {
        d.keys("]c");
        presses += 1;
    }
    let screen = d.render(140, 30);
    assert!(
        screen.contains("second_hunk"),
        "after {presses} ]c:\n{screen}"
    );
    assert!(!first(&screen), "{screen}");
    let mut presses = 0;
    while !first(&d.render(140, 30)) && presses < 3 {
        d.keys("[c");
        presses += 1;
    }
    assert!(first(&d.render(140, 30)), "after {presses} [c");
    assert!(d.in_pane());
}

#[test]
fn l_and_enter_move_the_focus_into_the_pane_on_any_unit_and_h_back() {
    let mut units: Vec<Unit> = (0..4).map(|i| leveled(i, None)).collect();
    units[1].decision = A;
    units[2].decision = F;
    let mut d = Driver::open(review(units), cfg());
    for (id, keys) in [("u0", "l"), ("u1", "<cr>"), ("u2", "l"), ("u3", "<cr>")] {
        d.select_id(id);
        let row = d.sel();
        d.keys(keys);
        assert!(d.in_pane(), "{id}");
        assert_eq!(on_show(&d).as_deref(), Some(id));
        d.keys(if id == "u2" { "<esc>" } else { "h" });
        assert!(!d.in_pane(), "{id}");
        assert_eq!(d.sel(), row, "{id}: back on its row");
    }
}

// ---- U2 ---------------------------------------------------------------------------

/// alpha •, bravo •, charlie • (f0); delta •, echo • (f1); foxtrot •,
/// golf • (f2).
fn mixed() -> Vec<Unit> {
    use Risk::{High, Medium};
    [
        Some(High),
        Some(Medium),
        None,
        Some(High),
        Some(Medium),
        Some(Medium),
        None,
    ]
    .into_iter()
    .enumerate()
    .map(|(i, r)| leveled(i, r))
    .collect()
}

#[test]
fn advice_on_demand_and_cache() {
    let mut d = Driver::open_with_agent(review(mixed()), cfg());
    let looks = closer_looks(&d);
    assert_eq!(looks.len(), 5, "{looks:?}");
    // Nothing is asked as the queue opens, nor as a unit opens.
    assert!(recommends(&d.effects).is_empty(), "{:?}", d.effects);
    let third = looks[2].clone();
    let effects = open(&mut d, &third);
    assert!(recommends(&effects).is_empty(), "{effects:?}");
    // `K` and `enter` ask, once.
    assert_eq!(recommends(&d.keys("K<cr>")), vec![third.clone()]);
    answer(
        &mut d,
        &third,
        DiveKind::Recommend,
        "Add a test for the retry.",
    );
    assert!(d.render(140, 60).contains("Add a test for the retry."));
    d.keys("hh");
    assert!(!d.in_pane());
    // Again: the pane says there is advice, `K` shows it, nothing asked.
    let effects = open(&mut d, &third);
    assert!(recommends(&effects).is_empty(), "cached: {effects:?}");
    assert!(d.render(140, 60).contains("advice · K shows it"));
    let effects = d.keys("K");
    assert!(recommends(&effects).is_empty(), "cached: {effects:?}");
    assert!(d.render(140, 60).contains("Add a test for the retry."));
    d.keys("<esc>hh");
    assert!(!d.in_pane());

    // Any unit, routine too, can be asked about.
    let effects = open(&mut d, "u6");
    assert!(recommends(&effects).is_empty(), "{effects:?}");
    assert_eq!(recommends(&d.keys("K<cr>")), vec!["u6".to_string()]);
}

#[test]
fn advice_is_gone_once_the_code_changed_and_the_key_asks_again() {
    let mut d = Driver::open_with_agent(review(mixed()), cfg());
    let id = closer_looks(&d)[0].clone();
    open(&mut d, &id);
    d.keys("K<cr>");
    answer(&mut d, &id, DiveKind::Recommend, "Fine as it is.");
    d.keys("hh");
    // The cache is per unit and content hash: a re-run on the same code
    // keeps the answer...
    d.app
        .on_app_event(AppEvent::Rerun(Ok(Box::new(review(mixed())))));
    let mut effects = open(&mut d, &id);
    effects.extend(d.keys("K"));
    assert!(!recommends(&effects).contains(&id), "{effects:?}");
    assert!(d.render(140, 60).contains("Fine as it is."));
    d.keys("<esc>hh");
    assert!(!d.in_pane());
    // ...and after the code changed it is gone; the key asks again.
    let mut changed = review(mixed());
    changed.unit_mut(&id).unwrap().fingerprint = "changed".into();
    d.app.on_app_event(AppEvent::Rerun(Ok(Box::new(changed))));
    let mut effects = open(&mut d, &id);
    effects.extend(d.keys("K"));
    assert!(recommends(&effects).is_empty(), "{effects:?}");
    assert!(!d.render(140, 60).contains("Fine as it is."));
    assert_eq!(recommends(&d.keys("<cr>")), vec![id]);
}

// ---- U3 ---------------------------------------------------------------------------

#[test]
fn without_an_agent_the_pane_offers_nothing_that_needs_one() {
    let units = vec![leveled(0, Some(Risk::High)), leveled(1, None)];
    let mut d = Driver::open(review(units), cfg());
    assert!(d.effects.is_empty(), "no agent, no calls: {:?}", d.effects);
    for id in ["u0", "u1"] {
        let effects = open(&mut d, id);
        assert!(effects.is_empty(), "{id}: {effects:?}");
        let screen = d.render(140, 60);
        let bar = screen.lines().last().unwrap();
        assert!(bar.contains("a accept · f flag · i note · h back"), "{bar}");
        for gone in [ADVICE, "advice ·", "K ask", "proposed"] {
            assert!(!screen.contains(gone), "{id}: {gone}\n{screen}");
        }
        d.keys("h");
    }
}

// ---- U4 ---------------------------------------------------------------------------

#[test]
fn ask_panel_lifecycle() {
    let units: Vec<Unit> = (0..3).map(|i| leveled(i, Some(Risk::Medium))).collect();
    let mut d = Driver::open_with_agent(review(units), cfg());
    open(&mut d, "u0");

    // Focused: what is typed is the question, not keys.
    d.keys("K");
    assert!(ask_panel_open(&d));
    assert!(d.in_pane(), "a panel in the unit view");
    let effects = d.keys("is alpha safe after a refund?<cr>");
    let first = question_sent(&effects).expect("asked");
    assert_eq!(d.decision_of("u0"), P, "typing decides nothing");
    let q = &d.app.review.questions[first];
    assert_eq!(q.text, "is alpha safe after a refund?");
    assert_eq!(q.unit.as_deref(), Some("u0"));

    // Steps, then the answer as it is written, then the answer.
    d.app.on_app_event(AppEvent::Asking {
        index: first,
        progress: Progress::Step("read f0.rs".into()),
    });
    assert!(d.render(140, 60).contains("read f0.rs"));
    d.app.on_app_event(AppEvent::Asking {
        index: first,
        progress: Progress::Text("It is safe".into()),
    });
    assert!(d.render(140, 60).contains("It is safe"));
    d.app.on_app_event(AppEvent::Answer {
        index: first,
        result: Ok(Answer {
            text: "It is safe: bravo refunds first.".into(),
            related: vec![Related {
                id: "u1".into(),
                why: "it refunds".into(),
            }],
            ..Default::default()
        }),
    });
    assert!(
        d.render(140, 60)
            .contains("It is safe: bravo refunds first.")
    );

    // A follow-up stays in the same panel, about the same unit.
    let effects = d.keys("and twice?<cr>");
    let second = question_sent(&effects).expect("asked again");
    assert_eq!(d.app.review.questions[second].unit.as_deref(), Some("u0"));
    assert!(ask_panel_open(&d));

    // Esc stops typing, a second one closes it; the conversation is kept
    // with the unit.
    d.keys("<esc>");
    assert!(ask_panel_open(&d) && !d.app.pane.typing);
    d.keys("<esc>");
    assert!(!ask_panel_open(&d));
    assert!(d.in_pane());
    assert_eq!(on_show(&d).as_deref(), Some("u0"));
    d.keys("K");
    let screen = d.render(140, 60);
    assert!(screen.contains("is alpha safe after a refund?"), "{screen}");
    assert!(screen.contains("and twice?"), "{screen}");
    d.keys("<esc>");
    d.keys("n");
    assert_eq!(on_show(&d).as_deref(), Some("u1"));
    d.keys("K");
    // Another unit, another conversation: the tile is about bravo and
    // offers to ask; alpha's question is noted under alpha's code.
    let screen = d.render(140, 60);
    assert!(screen.contains("K Ask about bravo"), "{screen}");
    assert!(screen.contains("ask anything about it"), "{screen}");
    assert!(d.app.chat_of("u1").is_empty());
    d.keys("<esc>N");
    assert_eq!(on_show(&d).as_deref(), Some("u0"));

    // `tab` goes to the links, `enter` follows one.
    d.keys("K<tab><cr>");
    assert!(d.in_pane());
    assert_eq!(on_show(&d).as_deref(), Some("u1"), "to the related unit");
}

// ---- U5 ---------------------------------------------------------------------------

#[test]
fn goto_editor() {
    let units: Vec<Unit> = (0..7).map(|i| leveled(i, None)).collect();
    let mut d = Driver::open(review(units), cfg());
    open(&mut d, "u3");

    // The editor at the unit's first changed line.
    let effects = d.keys("gf");
    let edit = effects.iter().find_map(|e| match e {
        Effect::Edit { file, line } => Some((file.clone(), *line)),
        _ => None,
    });
    let (file, line) = edit.expect("the editor opens");
    assert_eq!(file, PathBuf::from("f1.rs"));
    assert!((1..=5).contains(&line), "{line}");
    assert!(d.decisions().iter().all(|x| *x == P));
}

// ---- U6 ---------------------------------------------------------------------------

#[test]
fn leader_panels() {
    let units: Vec<Unit> = (0..3).map(|i| leveled(i, Some(Risk::High))).collect();
    let mut d = Driver::open_with_agent(review(units), cfg());
    open(&mut d, "u0");

    // `<space>` alone lists the tools.
    d.keys("<space>");
    let bar = d.bar(200, 40);
    let tool = "propose a change";
    assert!(bar.contains(tool), "{tool}: {bar}");
    d.keys("<esc>");

    // The ask tile is open from the start, and `K` types in it.
    d.keys("K");
    assert!(d.app.pane.ask);
    assert!(d.app.pane.on_ask);
    assert!(d.in_pane());
}

// ---- U7 ---------------------------------------------------------------------------

#[test]
fn decide_and_advance_with_the_focus_in_the_pane() {
    let units: Vec<Unit> = (0..6).map(|i| leveled(i, None)).collect();
    let mut d = Driver::open(review(units), cfg());
    open(&mut d, "u0");

    // `n` and `N` move between pending units and decide nothing.
    d.keys("n");
    assert_eq!(on_show(&d).as_deref(), Some("u1"));
    d.keys("N");
    assert_eq!(on_show(&d).as_deref(), Some("u0"));
    assert!(d.decisions().iter().all(|x| *x == P));

    // `a` and `f` decide and go on to the next pending unit, here.
    d.keys("a");
    assert_eq!(d.decision_of("u0"), A);
    assert_eq!((d.in_pane(), on_show(&d).as_deref()), (true, Some("u1")));
    d.keys("a");
    assert_eq!(d.decision_of("u1"), A);
    assert_eq!(on_show(&d).as_deref(), Some("u2"));
    d.keys("icharges twice<cr>");
    d.keys("f");
    assert_eq!(d.decision_of("u2"), F);
    assert_eq!(d.note("u2"), "charges twice");
    assert_eq!((d.in_pane(), on_show(&d).as_deref()), (true, Some("u3")));

    // `u` takes the flag back.
    d.keys("u");
    assert_eq!(d.decision_of("u2"), P);
    assert!(d.in_pane());
}

// ---- Acceptance: look closer ----------------------------------------------------

#[test]
fn look_closer() {
    let mut d = Driver::open_with_agent(review(mixed()), cfg());
    let first = closer_looks(&d)[0].clone();
    assert_eq!(
        d.selected(),
        Some(first.clone()),
        "the queue starts on the first close look"
    );
    assert_eq!(first, "u0");
    let row = d.sel();

    // `l`, then `K` and `enter`: the advice.
    assert!(recommends(&d.keys("l")).is_empty());
    let asked_for = recommends(&d.keys("K<cr>"));
    assert_eq!(asked_for, vec![first.clone()]);
    answer(
        &mut d,
        &first,
        DiveKind::Recommend,
        "Add a test for the retry.",
    );
    assert!(d.render(140, 60).contains("Add a test for the retry."));

    // `K` streams an answer.
    let effects = d.keys("Kwhy does it retry?<cr>");
    let q = question_sent(&effects).expect("asked");
    d.app.on_app_event(AppEvent::Asking {
        index: q,
        progress: Progress::Text("Because the card".into()),
    });
    assert!(d.render(140, 60).contains("Because the card"));
    d.app.on_app_event(AppEvent::Answer {
        index: q,
        result: Ok(Answer {
            text: "Because the card may be declined.".into(),
            ..Default::default()
        }),
    });
    assert!(
        d.render(140, 60)
            .contains("Because the card may be declined.")
    );
    d.keys("<esc>");

    // `/` jumps to another unit of the review, the focus still in the
    // pane; `h` closes the tile, then goes back to the tree, the cursor
    // on that unit.
    d.keys("/bravo<cr>");
    assert_eq!((d.in_pane(), on_show(&d).as_deref()), (true, Some("u1")));
    d.keys("hh");
    assert!(!d.in_pane());
    assert_eq!(d.sel(), row + 1);
}
