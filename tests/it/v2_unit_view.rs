//! A unit with the focus in the code pane: its code, the advice asked for
//! with `K` and `enter` (never before) and kept, the ask tile, and its
//! links. Models are the mock adapter.

use crate::common;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use common::v2::{self, open_unit, press, screen};
use common::*;
use serde_json::json;
use teer::agent::mock::MockAdapter;
use teer::approve::Tools;
use teer::config::Config;
use teer::keymap::{Action, Keymap};
use teer::review::dive::DiveEvent;
use teer::review::model::{
    Change, Decision, DiveKind, Marker, Prep, Review, Risk, SessionRef, Unit,
};
use teer::review::{BuildOptions, build_review, store};
use teer::session::Runtime;
use teer::session::app::{AppEvent, Effect, Overlay};
use teer::tui::app::App;

// ---- Helpers -----------------------------------------------------------

/// A description of `risk`: high makes a unit •, medium •, low •.
fn change(risk: Risk) -> Change {
    Change {
        marker: Marker::Changed,
        statement: "it changes".into(),
        evidence: Vec::new(),
        risk,
    }
}

/// Unit `u{i}` in `file`, described at `risk`.
fn rated(i: usize, file: &str, risk: Risk) -> Unit {
    let mut u = v2::unit(i, file);
    u.prep = Prep::Ready;
    u.summary = Some(format!("s{i} does a thing"));
    u.changes = vec![change(risk)];
    u
}

/// • • • in `f0.rs`, • • • in `f1.rs`.
fn mixed() -> Vec<Unit> {
    vec![
        rated(0, "f0.rs", Risk::High),
        rated(1, "f0.rs", Risk::Medium),
        rated(2, "f0.rs", Risk::Low),
        rated(3, "f1.rs", Risk::High),
        rated(4, "f1.rs", Risk::Medium),
        rated(5, "f1.rs", Risk::High),
    ]
}

fn session(cwd: &Path) -> SessionRef {
    SessionRef {
        agent: "mock".into(),
        id: "s1".into(),
        cwd: cwd.to_path_buf(),
    }
}

/// `review` started the way `teer` starts it, with an agent (or not); the
/// app and what the start asked for.
fn started(review: Review, agent: bool) -> (App, Vec<Effect>) {
    let _env = isolate_env();
    let cwd = review.repo_root.clone();
    let mut app = App::new(review, Config::default(), Keymap::default());
    let effects = app.start(agent, None, Vec::new(), Some(session(&cwd)));
    (app, effects)
}

/// The units the recommendation is asked for in `effects`, in order.
fn recommends(effects: &[Effect]) -> Vec<String> {
    effects
        .iter()
        .filter_map(|e| match e {
            Effect::Dive {
                unit_id,
                kind: DiveKind::Recommend,
                ..
            } => Some(unit_id.clone()),
            _ => None,
        })
        .collect()
}

/// Ids in queue order.
fn queue(app: &App) -> Vec<String> {
    app.order
        .iter()
        .map(|&i| app.review.units[i].id.clone())
        .collect()
}

/// The answer to `kind` on unit `id` of `app`, about its code as it is.
fn ready(app: &App, id: &str, kind: DiveKind, text: &str) -> AppEvent {
    AppEvent::Dive(DiveEvent::Ready {
        id: id.into(),
        fingerprint: app.review.unit(id).unwrap().fingerprint.clone(),
        kind,
        text: text.into(),
        sources: Vec::new(),
    })
}

/// Wide enough for a tile beside the text to hold its lines whole.
fn text(app: &App) -> String {
    screen(app, 160, 50)
}

/// What the payments module has; `checkout.py` calls `pay` from it.
const PAYMENTS: &str = "def pay(order):\n    total = order.total\n    return charge(total)\n";

/// The Python fixture (`checkout.py` changed, `payments.py` not), with an
/// agent session.
fn fixture() -> (FixtureRepo, Review) {
    let _env = isolate_env();
    let repo = FixtureRepo::new();
    repo.write("checkout.py", PY_OLD)
        .write("payments.py", PAYMENTS)
        .commit("init");
    repo.write("checkout.py", PY_NEW);
    let mut review = build_review(&repo.path(), &BuildOptions::default()).unwrap();
    review.agent_session = Some(session(&repo.path()));
    (repo, review)
}

const CHARGE: &str = "checkout.py::charge_order";
const HELPER: &str = "checkout.py::new_helper";

/// What the mock agent answers: a recommendation, or an answer to a
/// question that links `new_helper` and shows `pay`.
fn responder(prompt: &str, _schema: &serde_json::Value) -> anyhow::Result<serde_json::Value> {
    if prompt.contains("DIVE:Recommend") {
        return Ok(json!({ "text": "Check the currency before paying.", "sources": [] }));
    }
    if prompt.contains("\nASK") || prompt.starts_with("ASK") {
        return Ok(json!({
            "text": "It raises on an unsupported currency, then pays.",
            "show": [{ "file": "payments.py", "start": 1, "end": 3, "why": "pay" }],
            "related": [{ "id": HELPER, "why": "it calls charge_order" }],
        }));
    }
    anyhow::bail!("unexpected prompt")
}

/// Run `effects` the way `teer` does, with `mock` as the agent, and hand
/// the app what comes back.
async fn run(app: &mut App, mock: &MockAdapter, effects: Vec<Effect>) {
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let rt = Runtime {
        adapter: Some(Arc::new(mock.clone())),
        tx,
        build: BuildOptions::default(),
        tools: Tools::default(),
    };
    let asked = effects
        .iter()
        .filter(|e| matches!(e, Effect::Dive { .. } | Effect::Ask { .. }))
        .count();
    for e in effects {
        rt.exec(app, e);
    }
    drop(rt);
    let mut done = 0;
    while done < asked {
        let ev = tokio::time::timeout(Duration::from_secs(10), rx.recv())
            .await
            .expect("an answer in time")
            .expect("the runtime is there");
        if matches!(
            ev,
            AppEvent::Answer { .. } | AppEvent::Dive(DiveEvent::Ready { .. })
        ) {
            done += 1;
        }
        if let AppEvent::Dive(DiveEvent::Failed { error, .. }) = &ev {
            panic!("{error}");
        }
        app.on_app_event(ev);
    }
}

// ---- U1: the code and hunk jumps ----------------------------------------------

#[test]
fn the_code_and_hunk_jumps() {
    let (_repo, review) = fixture();
    let (mut app, started_with) = started(review, true);
    let effects = open_unit(&mut app, CHARGE);
    assert!(app.in_pane());
    // Nothing asked the agent for advice.
    let asked = [recommends(&started_with), recommends(&effects)].concat();
    assert!(asked.is_empty(), "{asked:?}");
    let text = text(&app);
    let at = |s: &str| {
        text.find(s)
            .unwrap_or_else(|| panic!("{s:?} missing:\n{text}"))
    };
    // The tree with its file, and beside it the unit under its name with
    // the cursor on it, then its code; no tile.
    let head = text.lines().nth(2).unwrap();
    assert!(head.contains("┃ checkout.py"), "{text}");
    assert!(head.contains(" ┃ charge_order"), "{text}");
    assert!(at(" ┃ charge_order") < at("raise ValueError"));
    assert!(!app.pane.ask);
    assert!(!text.contains("Ask about"), "{text}");

    // The advice, once asked for, is in the ask tile.
    let u = app.review.unit_mut(CHARGE).unwrap();
    u.prep = Prep::Ready;
    u.changes = vec![change(Risk::Low)];
    app.rebuild_order();
    assert_eq!(recommends(&press(&mut app, "K<cr>")), [CHARGE]);
    let answer = ready(&app, CHARGE, DiveKind::Recommend, "Check the currency.");
    app.on_app_event(answer);
    let text = screen(&app, 120, 60);
    assert!(text.contains("Check the currency."), "{text}");

    // ]c and [c: from hunk to hunk, the text scrolled to each.
    screen(&app, 120, 14);
    let hunks = app.pane.hunks.borrow().clone();
    assert!(!hunks.is_empty());
    press(&mut app, "]c");
    assert_eq!(app.detail_offset(), hunks[0].min(app.pane.text_max.get()));
    let short = screen(&app, 120, 14);
    assert!(short.contains("lines above"), "{short}");
    press(&mut app, "[c");
    assert_eq!(app.status, "No more hunks above.");
}

// ---- U2: advice on demand, and kept ------------------------------------------

#[test]
fn advice_is_asked_for_on_demand_once_and_kept() {
    let (mut app, effects) = started(v2::review(mixed()), true);
    // Nothing is asked before the reviewer says so: not on start, not on
    // opening a unit.
    assert!(recommends(&effects).is_empty());
    let first = queue(&app)[0].clone();
    assert!(recommends(&open_unit(&mut app, &first)).is_empty());
    assert_eq!(recommends(&press(&mut app, "K<cr>")), vec![first.clone()]);

    // The answer is kept with the unit and shown; not asked again.
    let answer = ready(&app, &first, DiveKind::Recommend, "Rename it back.");
    app.on_app_event(answer);
    assert!(text(&app).contains("Rename it back."));
    assert!(recommends(&open_unit(&mut app, &first)).is_empty());
    assert!(recommends(&press(&mut app, "K<cr>")).is_empty());

    // Saved and run again on the same code: it is still there.
    let mut again = v2::review(mixed());
    store::merge_previous(&mut again, &app.review);
    let (mut app2, _) = started(again, true);
    assert!(recommends(&open_unit(&mut app2, &first)).is_empty());
    assert!(text(&app2).contains("advice · K shows it"));
    assert!(recommends(&press(&mut app2, "K")).is_empty());
    assert!(text(&app2).contains("Rename it back."));

    // The code changed: the advice is gone, and the key asks again.
    let mut units = mixed();
    units
        .iter_mut()
        .find(|u| u.id == first)
        .unwrap()
        .fingerprint = "changed".into();
    let mut changed = v2::review(units);
    store::merge_previous(&mut changed, &app.review);
    let (mut app3, _) = started(changed, true);
    open_unit(&mut app3, &first);
    press(&mut app3, "K");
    assert!(!text(&app3).contains("Rename it back."));
    assert_eq!(recommends(&press(&mut app3, "<cr>")), [first]);
}

#[tokio::test]
async fn the_mock_agent_answers_the_advice_asked_for() {
    let (_repo, review) = fixture();
    let (mut app, _) = started(review, true);
    let mock = MockAdapter::new(responder);
    open_unit(&mut app, CHARGE);
    let dives = press(&mut app, "K<cr>")
        .into_iter()
        .filter(|e| matches!(e, Effect::Dive { .. }))
        .collect();
    run(&mut app, &mock, dives).await;
    // Never the web before the reviewer allowed it.
    assert!(mock.web_calls.lock().unwrap().iter().all(|w| !w));
    assert!(text(&app).contains("Check the currency before paying."));
}

// ---- U3: no agent -------------------------------------------------------------

#[test]
fn without_an_agent_nothing_asks_and_the_tile_says_why() {
    let (mut app, effects) = started(v2::review(mixed()), false);
    assert!(recommends(&effects).is_empty());
    let effects = open_unit(&mut app, "u0");
    assert!(recommends(&effects).is_empty());
    let text = text(&app);
    assert!(text.contains(" ┃ s0"), "{text}");
    for gone in ["Advice", "advice ·", "K ask"] {
        assert!(!text.contains(gone), "{gone}:\n{text}");
    }
    // No tile is open without an agent.
    assert!(!app.pane.ask);
    // Asking says why it can't.
    press(&mut app, "K");
    assert!(screen(&app, 120, 40).contains("No agent: asking needs one"));
}

// ---- U4: the ask panel ------------------------------------------------------------

#[tokio::test]
async fn ask_panel_lifecycle() {
    let (_repo, review) = fixture();
    let (mut app, _) = started(review, true);
    open_unit(&mut app, CHARGE);
    let mock = MockAdapter::new(responder);

    // K: the tile beside the text, typing; before a question, what it
    // offers.
    assert!(press(&mut app, "K").is_empty());
    assert!(app.pane.on_ask);
    assert!(app.pane.typing);
    let t = text(&app);
    assert!(t.contains("1 What should I do about this change"), "{t}");
    assert!(
        t.contains("K ask anything about it, in your own words"),
        "{t}"
    );

    // Letters are the question, not keys (a, q, h).
    press(&mut app, "what happens on a bad currency? aqh");
    assert!(app.in_pane());
    assert_eq!(app.review.unit(CHARGE).unwrap().decision, Decision::Pending);
    // The first question that could use the web asks first, once.
    assert_eq!(press(&mut app, "<cr>"), [Effect::Save]);
    assert_eq!(app.overlay, Overlay::ConfirmWeb);
    let effects = press(&mut app, "y");
    assert_eq!(effects, [Effect::Save, Effect::Ask { index: 0 }]);
    assert!(app.web_allowed());
    assert_eq!(app.review.questions[0].unit.as_deref(), Some(CHARGE));

    // Streaming: the steps, then the answer as it is written.
    app.on_app_event(AppEvent::Asking {
        index: 0,
        progress: teer::review::ask::Progress::Step("read payments.py".into()),
    });
    assert!(text(&app).contains("step 1: read payments.py"));
    app.on_app_event(AppEvent::Asking {
        index: 0,
        progress: teer::review::ask::Progress::Text("It raises".into()),
    });
    let t = text(&app);
    assert!(t.contains("It raises"), "{t}");
    assert!(t.contains(teer::tui::ask::WRITING), "{t}");
    // The answer, from the mock agent through the runtime, with the web.
    app.ask.pending.remove(&0);
    run(&mut app, &mock, vec![Effect::Ask { index: 0 }]).await;
    assert_eq!(*mock.web_calls.lock().unwrap(), [true]);
    let prompt = mock.prompts.lock().unwrap()[0].clone();
    assert!(prompt.contains("You may search the web"), "{prompt}");
    let t = text(&app);
    assert!(t.contains("It raises on an unsupported currency"), "{t}");
    assert!(t.contains("payments.py:1-3 pay"), "{t}");

    // A follow-up stays in the panel and doesn't ask about the web again.
    press(&mut app, "and when pay fails?");
    assert_eq!(
        press(&mut app, "<cr>"),
        [Effect::Save, Effect::Ask { index: 1 }]
    );
    assert_eq!(app.chat_of(CHARGE), [0, 1]);

    // tab: the links; the code opens in the editor, a unit here.
    app.ask.pending.clear();
    app.on_app_event(AppEvent::Answer {
        index: 1,
        result: Err("timed out".into()),
    });
    press(&mut app, "<tab>");
    assert_eq!(app.ask.link, Some(0));
    assert!(!app.pane.typing);
    let links = app.ask_links();
    assert_eq!(links.len(), 2, "{links:?}");
    press(&mut app, "<tab>");
    assert_eq!(
        press(&mut app, "<cr>"),
        [Effect::Edit {
            file: PathBuf::from("payments.py"),
            line: 1
        }]
    );
    // tab past the last link types again; shift+tab goes back to it.
    press(&mut app, "<tab>");
    assert!(app.pane.typing && app.ask.link.is_none());
    press(&mut app, "<s-tab><s-tab>");
    assert_eq!(app.ask.link, Some(0));
    press(&mut app, "<cr>");
    assert!(app.in_pane());
    assert_eq!(app.selected_id().unwrap(), HELPER);
    assert!(!app.pane.on_ask);

    // Back on charge_order, the conversation is still there.
    press(&mut app, "/");
    assert!(matches!(app.overlay, Overlay::Jump { .. }));
    press(&mut app, "charge<cr>");
    assert_eq!(app.selected_id().unwrap(), CHARGE);
    press(&mut app, "K");
    let t = text(&app);
    assert!(t.contains("┃ what happens on a bad currency? aqh"), "{t}");
    assert!(t.contains("┃ and when pay fails?"), "{t}");
    // esc stops typing and a second closes it; h goes back to the queue on
    // the unit's row.
    press(&mut app, "<esc>");
    assert!(app.pane.on_ask);
    press(&mut app, "<esc>");
    assert!(!app.pane.on_ask);
    assert!(app.in_pane());
    press(&mut app, "h");
    assert!(!app.in_pane());
    assert_eq!(app.selected_id().as_deref(), Some(CHARGE));
}

#[test]
fn saying_no_to_the_web_asks_from_the_code_and_never_again() {
    let (_repo, review) = fixture();
    let (mut app, _) = started(review, true);
    open_unit(&mut app, CHARGE);
    press(&mut app, "Kwhy?<cr>");
    assert_eq!(app.overlay, Overlay::ConfirmWeb);
    assert_eq!(
        press(&mut app, "n"),
        [Effect::Save, Effect::Ask { index: 0 }]
    );
    assert!(!app.web_allowed());
    assert_eq!(
        press(&mut app, "and?<cr>"),
        [Effect::Save, Effect::Ask { index: 1 }]
    );
    assert_eq!(app.overlay, Overlay::None);
}

#[test]
fn a_pull_request_never_asks_about_the_web() {
    let (_repo, mut review) = fixture();
    review.pr = Some(teer::pr::parse_url("https://github.com/acme/shop/pull/7").unwrap());
    let (mut app, _) = started(review, true);
    open_unit(&mut app, CHARGE);
    assert_eq!(
        press(&mut app, "Kwhy?<cr>"),
        [Effect::Save, Effect::Ask { index: 0 }]
    );
    assert!(!app.web_allowed());
}

// ---- U5: go-to ------------------------------------------------------------------

#[test]
fn goto_editor() {
    let (repo, review) = fixture();
    let (mut app, _) = started(review, true);
    open_unit(&mut app, CHARGE);

    // gf: the editor at the first changed line (the new `if`).
    let effects = press(&mut app, "gf");
    assert_eq!(
        effects,
        [Effect::Edit {
            file: PathBuf::from("checkout.py"),
            line: 9
        }]
    );
    assert_eq!(
        repo.file("checkout.py").lines().nth(8).unwrap().trim(),
        "if order.currency not in SUPPORTED:"
    );
}

// ---- U6: leader panels --------------------------------------------------------------

#[test]
fn leader_panels() {
    let (_repo, review) = fixture();
    let (mut app, _) = started(review, true);
    open_unit(&mut app, CHARGE);

    // <space> alone waits and names what follows.
    press(&mut app, "<space>");
    let hint: Vec<Action> = app.keys.hint().into_iter().map(|(_, a)| a).collect();
    assert!(hint.contains(&Action::ToolFix), "{hint:?}");
    // e: with nothing to fix, the status says why; no tile opens.
    press(&mut app, "e");
    assert!(
        app.status.starts_with("Nothing to fix yet"),
        "{}",
        app.status
    );
    assert!(app.in_pane() && !app.pane.ask);
    // `h` goes back to the tree.
    press(&mut app, "h");
    assert!(!app.in_pane());
}

// ---- U7: deciding here ----------------------------------------------------------------

#[test]
fn decide_and_advance_in_unit_view() {
    let (mut app, _) = started(v2::review(v2::units(9)), true);
    let ids = queue(&app);
    let first = ids[0].clone();
    app.sel = 0;
    open_unit(&mut app, &first);

    // a: accepted, the next pending unit on show, still here.
    press(&mut app, "a");
    assert_eq!(
        app.review.unit(&first).unwrap().decision,
        Decision::Accepted
    );
    assert!(app.in_pane());
    assert_eq!(app.selected_id().unwrap(), ids[1]);
    // a: again.
    press(&mut app, "a");
    assert_eq!(
        app.review.unit(&ids[1]).unwrap().decision,
        Decision::Accepted
    );
    assert_eq!(app.selected_id().unwrap(), ids[2]);
    // u: back to that unit, pending again.
    press(&mut app, "u");
    assert_eq!(
        app.review.unit(&ids[1]).unwrap().decision,
        Decision::Pending
    );
    assert_eq!(app.selected_id().unwrap(), ids[1]);

    // i writes a note on it, f flags it and moves on.
    press(&mut app, "icheck this<cr>");
    assert_eq!(app.review.unit(&ids[1]).unwrap().dive.note, "check this");
    press(&mut app, "f");
    assert_eq!(
        app.review.unit(&ids[1]).unwrap().decision,
        Decision::Investigate
    );
    assert_eq!(app.overlay, Overlay::None);
    assert_eq!(app.selected_id().unwrap(), ids[2]);

    // n and N move between pending units without deciding.
    press(&mut app, "n");
    assert_eq!(app.selected_id().unwrap(), ids[3]);
    press(&mut app, "N");
    assert_eq!(app.selected_id().unwrap(), ids[2]);
    assert_eq!(
        app.review.unit(&ids[2]).unwrap().decision,
        Decision::Pending
    );

    // q goes back to the queue, on the unit's row; it doesn't quit.
    let effects = press(&mut app, "q");
    assert!(!effects.contains(&Effect::Quit));
    assert!(!app.in_pane());
    assert_eq!(app.selected_id().as_deref(), Some(ids[2].as_str()));
}

#[test]
fn k_from_the_queue_opens_the_unit_asking() {
    let (mut app, _) = started(v2::review(mixed()), true);
    app.leave_pane();
    let id = app.selected_id().unwrap();
    let effects = press(&mut app, "K");
    assert!(app.in_pane());
    assert_eq!(app.selected_id().unwrap(), id);
    assert!(app.pane.on_ask);
    assert!(recommends(&effects).is_empty());
    // esc stops typing, h closes the tile, h again goes back.
    press(&mut app, "<esc>hh");
    assert!(!app.in_pane());
}
