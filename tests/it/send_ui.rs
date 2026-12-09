//! Sending a tile's result to an agent session: send_ui (see FEATURES.md).
//!
//! `s` on a tile in the unit view builds a plain-text message from what
//! the tile says (the advice, the tests' gaps,
//! the cases that surprised, the last answer) and asks for the sessions
//! running in the repository; the picker chooses the session that wrote
//! the change, else the one chosen last, and sends on `enter`. No real
//! session here: the runtime's events are fed by hand.

use crate::common;

use std::path::PathBuf;

use common::v2::{Driver, review, unit};
use teer::keymap::Keymap;
use teer::review::model::{
    Answer, Cite, DiveKind, DiveResult, PrInfo, Question, Range, SessionRef, Shown, Unit,
};
use teer::send::{Agent, PiState, Target};
use teer::session::app::{AppEvent, Effect, Overlay};
use teer::session::send::{CLOSING, MESSAGE_MAX, PI_ROW};

const HEAD: &str = "teer, reviewing your changes: charge (src/pay.rs:10-24)";

/// The unit every test sends from: `charge` in `src/pay.rs`, lines 10-24.
fn charge() -> Unit {
    let mut u = unit(0, "src/pay.rs");
    u.symbol = "charge".into();
    u.new_range = Some(Range::new(10, 24));
    u.old_range = Some(Range::new(10, 20));
    u
}

/// A review of `u` and one more unit, prepared by Claude Code session
/// `wrote-it`, with an agent: the unit view opens with the advice tile.
fn driver(u: Unit) -> Driver {
    let mut r = review(vec![u, unit(1, "src/z.rs")]);
    r.agent_session = Some(SessionRef {
        agent: "claude".into(),
        id: "wrote-it".into(),
        cwd: r.repo_root.clone(),
    });
    let mut d = Driver::with(r, Keymap::default());
    d.app.has_agent = true;
    d.select_id("u0");
    d
}

fn result(text: &str) -> DiveResult {
    DiveResult {
        text: text.into(),
        ..Default::default()
    }
}

fn cite(file: &str, start: u32, end: u32) -> Cite {
    Cite {
        file: file.into(),
        start,
        end,
    }
}

fn with(mut u: Unit, kind: DiveKind, r: DiveResult) -> Unit {
    u.dive.results.insert(kind, r);
    u
}

fn advised() -> Unit {
    let mut r = result("Retry the charge once.\nLog the \u{1b}[31mfailure\u{1b}[0m.");
    r.sources = vec!["https://docs.example/retry".into()];
    with(charge(), DiveKind::Recommend, r)
}

/// The message and what it is, from the `ListSessions` among `effects`.
fn listed(effects: &[Effect]) -> (String, String) {
    effects
        .iter()
        .find_map(|e| match e {
            Effect::ListSessions { text, what } => Some((text.clone(), what.clone())),
            _ => None,
        })
        .unwrap_or_else(|| panic!("no ListSessions in {effects:?}"))
}

fn lists(effects: &[Effect]) -> bool {
    effects
        .iter()
        .any(|e| matches!(e, Effect::ListSessions { .. }))
}

fn target(agent: Agent, id: &str, name: &str, active_at: u64) -> Target {
    Target {
        agent,
        id: id.into(),
        name: name.into(),
        cwd: PathBuf::from("/v2/repo"),
        status: "idle".into(),
        active_at,
        socket: None,
    }
}

/// Three sessions, the most recently active first: Codex, then Claude
/// Code's `macos-41` (another session), then the one that wrote the change.
fn targets() -> Vec<Target> {
    vec![
        target(Agent::Codex, "thread-9", "019a2b", 3),
        target(Agent::ClaudeCode, "other", "macos-41", 2),
        target(Agent::ClaudeCode, "wrote-it", "macos-7", 1),
    ]
}

fn found(d: &mut Driver, targets: Vec<Target>, pi: PiState) -> Vec<Effect> {
    let effects = d.app.on_app_event(AppEvent::Sessions {
        targets,
        pi,
        text: format!("{HEAD}\n\nThe advice:\nRetry the charge once.\n\n{CLOSING}"),
        what: "the advice".into(),
    });
    d.effects.extend(effects.iter().cloned());
    effects
}

fn sel(d: &Driver) -> usize {
    match d.overlay() {
        Overlay::SendTo { sel, .. } => *sel,
        o => panic!("no picker: {o:?}"),
    }
}

fn sent_to(effects: &[Effect]) -> Option<(Target, String)> {
    effects.iter().find_map(|e| match e {
        Effect::SendToSession { target, text } => Some(((**target).clone(), text.clone())),
        _ => None,
    })
}

// ---- The message, tile by tile ------------------------------------------------

#[test]
fn the_advice_goes_with_its_sources_between_the_head_and_what_to_do() {
    let mut d = driver(advised());
    d.keys("lK<esc>");
    assert!(d.app.pane.on_ask);
    let effects = d.keys("s");
    let (text, what) = listed(&effects);
    assert_eq!(what, "the advice");
    assert_eq!(
        text,
        format!(
            "{HEAD}\n\nThe advice:\nRetry the charge once.\nLog the [31mfailure[0m.\n\
             Sources:\n- https://docs.example/retry\n\n{CLOSING}"
        )
    );
    assert!(!text.contains('\u{1b}'), "no escape reaches the session");
    assert_eq!(d.status(), "Looking for agent sessions in this repository…");
    assert_eq!(
        d.overlay(),
        &Overlay::None,
        "the picker waits for the sessions"
    );
}

#[test]
fn ask_sends_the_last_answer_with_its_question() {
    let mut d = driver(charge());
    let q = |text: &str, answer: Option<&str>| Question {
        text: text.into(),
        unit: Some("u0".into()),
        answer: answer.map(|a| Answer {
            text: a.into(),
            shown: Vec::new(),
            related: Vec::new(),
            next: Vec::new(),
        }),
        error: None,
    };
    let mut last = q(
        "Why retry only once?",
        Some("A second retry would double-charge."),
    );
    last.answer.as_mut().unwrap().shown = vec![Shown {
        cite: cite("src/pay.rs", 12, 14),
        why: "the retry".into(),
        code: vec!["retry()".into()],
        in_change: true,
        changed: Vec::new(),
    }];
    d.app.review.questions = vec![
        q("What does it charge?", Some("The order total.")),
        Question {
            unit: Some("u1".into()),
            ..q("Another unit's", Some("Not this one."))
        },
        last,
        q("Still on its way?", None),
    ];
    d.keys("lK<esc>");
    assert!(d.app.pane.on_ask);
    assert!(!d.app.pane.typing);
    let (text, what) = listed(&d.keys("s"));
    assert_eq!(what, "the answer");
    assert_eq!(
        text,
        format!(
            "{HEAD}\n\nA question about it, and the agent's answer:\n\
             Question: Why retry only once?\n\
             Answer:\nA second retry would double-charge.\n\
             Code it points at:\n- src/pay.rs:12-14 (the retry)\n\n{CLOSING}"
        )
    );
}

#[test]
fn typing_a_question_s_is_a_letter() {
    let mut d = driver(charge());
    d.keys("lK");
    assert!(d.app.pane.typing);
    assert!(!lists(&d.keys("s")));
    assert_eq!(d.app.ask.draft, "s");
}

#[test]
fn a_long_result_is_cut_short_and_still_says_what_to_do() {
    let long = "This is a line of advice that goes on.\n".repeat(400);
    let mut d = driver(with(charge(), DiveKind::Recommend, result(&long)));
    d.keys("lK<esc>");
    let (text, _) = listed(&d.keys("s"));
    assert!(text.chars().count() <= MESSAGE_MAX, "{}", text.len());
    assert!(text.starts_with(HEAD));
    assert!(text.contains("… (cut short: the rest is in teer)\n\n"));
    assert!(text.ends_with(CLOSING));
}

// ---- Nothing to send, and where `s` says so ---------------------------------

#[test]
fn a_tile_without_a_result_or_still_waiting_has_nothing_to_send_yet() {
    // The advice, not asked yet.
    let mut d = driver(charge());
    d.keys("lK<esc>");
    assert!(d.app.pane.on_ask);
    assert!(!lists(&d.keys("s")));
    assert_eq!(d.status(), "Ask has nothing to send yet.");

    // On its way: the old answer doesn't go.
    let mut u = advised();
    u.dive_pending.insert(DiveKind::Recommend);
    let mut d = driver(u);
    d.keys("lK<esc>");
    assert!(!lists(&d.keys("s")));
    assert_eq!(d.status(), "Ask has nothing to send yet.");

    // Asked nothing yet.
    let mut d = driver(charge());
    d.keys("lK<esc>");
    assert!(!lists(&d.keys("s")));
    assert_eq!(d.status(), "Ask has nothing to send yet.");
}

#[test]
fn without_the_ask_tile_in_focus_s_says_to_open_it() {
    for keys in ["", "l", "lK<esc><tab>"] {
        let mut d = driver(advised());
        if !keys.is_empty() {
            d.keys(keys);
        }
        assert!(!d.app.pane.on_ask);
        assert!(!lists(&d.keys("s")), "{keys}");
        assert_eq!(d.status(), "Open the ask tile (K) to send its result.");
    }
}

#[test]
fn on_a_pull_request_nothing_is_sent() {
    let mut d = driver(advised());
    d.app.review.pr = Some(PrInfo::default());
    d.keys("lK<esc>");
    assert!(!lists(&d.keys("s")));
    assert_eq!(
        d.status(),
        "On a pull request nothing is applied here: :w posts the review."
    );
    // Nor does its tile offer it.
    let screen = d.render(140, 40);
    assert!(!screen.contains("s send ·"), "{screen}");
}

// ---- The picker ---------------------------------------------------------------

#[test]
fn the_picker_chooses_the_session_that_wrote_the_change() {
    let mut d = driver(advised());
    found(&mut d, targets(), PiState::NotFound);
    assert!(matches!(d.overlay(), Overlay::SendTo { what, .. } if what == "the advice"));
    assert_eq!(
        sel(&d),
        2,
        "the session that wrote it, though not the latest"
    );
    assert!(d.app.wrote_change(&targets()[2]));
    assert!(!d.app.wrote_change(&targets()[1]));
}

#[test]
fn else_the_session_chosen_last_else_the_first() {
    let mut d = driver(advised());
    d.app.review.agent_session = None;
    found(&mut d, targets(), PiState::NotFound);
    assert_eq!(sel(&d), 0, "the first, most recently active");
    d.keys("j");
    let effects = d.keys("<cr>");
    let (t, _) = sent_to(&effects).expect("sent");
    assert_eq!(t.id, "other");
    // Next time it is chosen first, wherever it is listed now.
    let mut again = targets();
    again.swap(1, 2);
    found(&mut d, again, PiState::NotFound);
    assert_eq!(sel(&d), 2);
    // Gone: the first again.
    d.keys("<esc>");
    found(&mut d, targets()[..1].to_vec(), PiState::NotFound);
    assert_eq!(sel(&d), 0);
}

#[test]
fn j_and_k_move_enter_sends_and_esc_or_h_cancel() {
    let mut d = driver(advised());
    found(&mut d, targets(), PiState::NotFound);
    d.keys("k");
    assert_eq!(sel(&d), 1);
    d.keys("kk");
    assert_eq!(sel(&d), 0, "no further than the first");
    d.keys("<down>jj");
    assert_eq!(sel(&d), 2, "no further than the last");
    d.keys("<up>");
    let effects = d.keys("<cr>");
    let (t, text) = sent_to(&effects).expect("enter sends");
    assert_eq!(t, targets()[1]);
    assert!(text.starts_with(HEAD) && text.ends_with(CLOSING), "{text}");
    assert_eq!(d.overlay(), &Overlay::None);
    assert_eq!(d.status(), "Sending to Claude Code macos-41…");

    for cancel in ["<esc>", "h", "q"] {
        found(&mut d, targets(), PiState::NotFound);
        let effects = d.keys(cancel);
        assert!(effects.is_empty(), "{cancel}: {effects:?}");
        assert_eq!(d.overlay(), &Overlay::None, "{cancel} cancels");
    }
}

#[test]
fn a_click_selects_a_row_and_enter_sends_to_it() {
    let mut d = driver(advised());
    found(&mut d, targets(), PiState::NotFound);
    d.app.pick(0);
    assert_eq!(sel(&d), 0);
    d.app.pick(9);
    assert_eq!(sel(&d), 2, "past the last row, the last");
    d.app.pick(1);
    let effects = d.keys("<cr>");
    let (t, _) = sent_to(&effects).expect("sent");
    assert_eq!(t.id, "other");
    assert_eq!(d.overlay(), &Overlay::None);
}

#[test]
fn no_session_says_to_start_one() {
    let mut d = driver(advised());
    let effects = found(&mut d, Vec::new(), PiState::NotFound);
    assert!(effects.is_empty());
    assert_eq!(d.overlay(), &Overlay::None);
    assert_eq!(
        d.status(),
        "No agent session runs in this repository: start one, then s again."
    );
    found(&mut d, Vec::new(), PiState::Ready);
    assert_eq!(d.overlay(), &Overlay::None);
    // Sessions that come while something else is open leave it open.
    d.app.overlay = Overlay::Help;
    found(&mut d, targets(), PiState::NotFound);
    assert_eq!(d.overlay(), &Overlay::Help);
    assert_eq!(
        d.status(),
        "The sessions came while something else was open: s again."
    );
}

#[test]
fn pi_without_teers_extension_offers_to_install_it_after_a_question() {
    let mut d = driver(advised());
    found(&mut d, Vec::new(), PiState::NoExtension);
    assert!(matches!(d.overlay(), Overlay::SendTo { targets, .. } if targets.is_empty()));
    assert_eq!(d.app.send_rows(), 1);
    let screen = d.render(120, 30);
    assert!(
        screen.contains("No agent session runs in this repository."),
        "{screen}"
    );
    assert!(screen.contains(PI_ROW), "{screen}");
    assert!(screen.contains("⏎ install · esc cancel"), "{screen}");

    // Enter asks first; anything but yes goes back to the list.
    assert!(d.keys("<cr>").is_empty());
    assert!(d.app.send.confirm_pi);
    let screen = d.render(120, 30);
    assert!(screen.contains("Install teer's pi extension?"), "{screen}");
    assert!(screen.contains("y/⏎ yes · esc no"), "{screen}");
    assert!(d.keys("n").is_empty());
    assert!(!d.app.send.confirm_pi);
    assert!(matches!(d.overlay(), Overlay::SendTo { .. }));

    d.keys("<cr>");
    let effects = d.keys("y");
    assert_eq!(effects, vec![Effect::InstallPiExtension]);
    assert_eq!(d.overlay(), &Overlay::None);
    assert_eq!(d.status(), "Installing teer's pi extension…");

    d.app.on_app_event(AppEvent::PiExtension(Ok(PathBuf::from(
        "/home/pi/extensions/teer-inbox.ts",
    ))));
    assert_eq!(
        d.status(),
        "Installed /home/pi/extensions/teer-inbox.ts: pi sessions started from now on can be reached."
    );
}

#[test]
fn with_sessions_the_pi_row_is_last() {
    let mut d = driver(advised());
    found(&mut d, targets(), PiState::NoExtension);
    assert_eq!(d.app.send_rows(), 4);
    assert_eq!(sel(&d), 2, "still the session that wrote the change");
    d.keys("G");
    assert_eq!(sel(&d), 3);
    d.keys("<cr>");
    assert!(d.app.send.confirm_pi);
    assert_eq!(d.keys("<cr>"), vec![Effect::InstallPiExtension]);
}

#[test]
fn sent_says_so_and_a_message_that_didnt_go_is_on_the_clipboard() {
    let mut d = driver(advised());
    let t = targets()[1].clone();
    let effects = d.app.on_app_event(AppEvent::Sent {
        target: Box::new(t.clone()),
        text: "the message".into(),
        result: Ok(()),
    });
    assert!(effects.is_empty());
    assert_eq!(d.status(), "Sent to Claude Code macos-41.");

    let effects = d.app.on_app_event(AppEvent::Sent {
        target: Box::new(t),
        text: "the message".into(),
        result: Err("its socket is gone".into()),
    });
    assert_eq!(
        effects,
        vec![Effect::Copy {
            text: "the message".into(),
            what: "the message".into(),
        }]
    );
    assert_eq!(
        d.status(),
        "Not sent to Claude Code macos-41: its socket is gone"
    );
}

#[test]
fn the_picker_draws_each_session_the_message_and_the_keys() {
    let mut d = driver(advised());
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64;
    let mut ts = targets();
    ts[0].active_at = now - 2 * 60_000;
    ts[0].status = "busy".into();
    ts[1].cwd = PathBuf::from("/v2/repo/web");
    ts[1].active_at = 0;
    found(&mut d, ts, PiState::NotFound);
    let screen = d.render(120, 30);
    assert!(screen.contains("╭ Send the advice to "), "{screen}");
    let row = |name: &str| {
        screen
            .lines()
            .find(|l| l.contains(name))
            .unwrap_or_else(|| panic!("no row for {name}:\n{screen}"))
            .to_string()
    };
    let codex = row("019a2b");
    assert!(codex.contains("Codex"), "{codex}");
    assert!(codex.contains("busy · 2 min ago"), "{codex}");
    let other = row("macos-41");
    assert!(other.contains("Claude Code"), "{other}");
    assert!(other.contains("in web"), "{other}");
    let wrote = row("macos-7");
    assert!(wrote.contains("wrote this change"), "{wrote}");
    assert!(
        wrote.contains('▌'),
        "the selected row has the bar:\n{screen}"
    );
    assert!(!other.contains("wrote this change"));
    // The message's first lines under a rule, then the keys.
    assert!(screen.contains(HEAD), "{screen}");
    assert!(screen.contains("The advice:"), "{screen}");
    assert!(
        screen.contains("⏎ send · j k move · esc cancel"),
        "{screen}"
    );
}

#[test]
fn a_click_on_esc_cancel_closes_the_picker() {
    use crossterm::event::{KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
    let mut d = driver(advised());
    found(&mut d, targets(), PiState::NotFound);
    let screen = d.render(120, 30);
    let (y, line) = screen
        .lines()
        .enumerate()
        .find(|(_, l)| l.contains("esc cancel"))
        .expect("the keys");
    let x = line[..line.find("esc cancel").unwrap()].chars().count() as u16;
    for kind in [
        MouseEventKind::Down(MouseButton::Left),
        MouseEventKind::Up(MouseButton::Left),
    ] {
        d.app.on_mouse(MouseEvent {
            kind,
            column: x + 1,
            row: y as u16,
            modifiers: KeyModifiers::NONE,
        });
    }
    assert_eq!(d.overlay(), &Overlay::None);
}

// ---- The tile's keys ----------------------------------------------------------

#[test]
fn a_focused_tile_with_something_to_send_says_s_send_on_its_edge() {
    let mut d = driver(advised());
    d.keys("lK<esc>");
    let screen = d.render(140, 40);
    assert!(
        screen.contains(" s send · K type · tab code · h close "),
        "{screen}"
    );

    // Nothing to send: no hint.
    let mut d = driver(charge());
    d.keys("lK<esc>");
    let screen = d.render(140, 40);
    assert!(!screen.contains("s send ·"), "{screen}");
}
