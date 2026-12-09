//! The mouse: a click selects a row or presses a key named on screen;
//! teer selects and copies no text itself.

use crate::common;

use common::*;
use crossterm::event::{Event, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use ratatui::style::Modifier;
use teer::config::Config;
use teer::keymap::Keymap;
use teer::review::model::Decision;
use teer::review::{BuildOptions, build_review};
use teer::session::app::{Effect, Overlay};
use teer::tui::app::App;
use teer::tui::ui;

const W: u16 = 100;
const H: u16 = 24;

/// `total` and `fee` changed in `calc.py` and `tax` in `lib/tax.py`, no
/// agent; the cursor on `calc.py`, whose code changes show in the pane.
fn app() -> (App, FixtureRepo) {
    let _env = isolate_env();
    let repo = FixtureRepo::new();
    repo.write(
        "calc.py",
        "def total(price, qty):\n    return price * qty\n\n\ndef fee(x):\n    return x + 1\n",
    )
    .write("lib/tax.py", "def tax(x):\n    return x\n")
    .commit("init");
    repo.write("lib/tax.py", "def tax(x):\n    return x * 2\n");
    repo.write(
        "calc.py",
        "def total(price, qty):\n    subtotal = price * qty\n    return subtotal + fee(subtotal)\n\n\ndef fee(x):\n    return x + 2\n",
    );
    let review = build_review(&repo.path(), &BuildOptions::default()).unwrap();
    let mut app = App::new(review, Config::default(), Keymap::default());
    app.start(false, None, Vec::new(), None);

    app.rebuild_order();
    let calc = app.rows().iter().position(|r| r.name == "calc.py").unwrap();
    app.select_row(calc);
    assert_eq!(app.selected().unwrap().symbol, "total");
    (app, repo)
}

/// Draw the app, as the runtime does before each event; the rows, and
/// whether each cell is drawn reversed.
fn draw(app: &App) -> (Vec<String>, Vec<Vec<bool>>) {
    let mut t = Terminal::new(TestBackend::new(W, H)).unwrap();
    t.draw(|f| ui::draw(f, app)).unwrap();
    let buf = t.backend().buffer().clone();
    let rows = (0..H)
        .map(|y| (0..W).map(|x| buf[(x, y)].symbol()).collect())
        .collect();
    let rev = (0..H)
        .map(|y| {
            (0..W)
                .map(|x| buf[(x, y)].modifier.contains(Modifier::REVERSED))
                .collect()
        })
        .collect();
    (rows, rev)
}

/// Where `text` is drawn first: its column and row.
fn at(rows: &[String], text: &str) -> (u16, u16) {
    for (y, r) in rows.iter().enumerate() {
        if let Some(i) = r.find(text) {
            return (r[..i].chars().count() as u16, y as u16);
        }
    }
    panic!("{text:?} is not on the screen:\n{}", rows.join("\n"))
}

fn mouse(app: &mut App, kind: MouseEventKind, (column, row): (u16, u16)) -> Vec<Effect> {
    app.on_event(Event::Mouse(MouseEvent {
        kind,
        column,
        row,
        modifiers: KeyModifiers::NONE,
    }))
}

fn drag(app: &mut App, from: (u16, u16), to: (u16, u16)) -> Vec<Effect> {
    draw(app);
    mouse(app, MouseEventKind::Down(MouseButton::Left), from);
    mouse(app, MouseEventKind::Drag(MouseButton::Left), to);
    draw(app);
    mouse(app, MouseEventKind::Up(MouseButton::Left), to)
}

fn click(app: &mut App, at: (u16, u16)) -> Vec<Effect> {
    draw(app);
    mouse(app, MouseEventKind::Down(MouseButton::Left), at);
    mouse(app, MouseEventKind::Up(MouseButton::Left), at)
}

/// The text the effects put on the clipboard, and how the status names it.
fn copied(effects: &[Effect]) -> Option<(String, String)> {
    effects.iter().find_map(|e| match e {
        Effect::Copy { text, what } => Some((text.clone(), what.clone())),
        _ => None,
    })
}

#[test]
fn a_drag_and_a_double_click_copy_nothing_and_mark_nothing() {
    let (mut a, _repo) = app();
    let (rows, _) = draw(&a);
    let (x, y) = at(&rows, "subtotal = price");
    assert_eq!(copied(&drag(&mut a, (x, y), (x + 7, y))), None);
    let (_, rev) = draw(&a);
    assert!(rev.iter().flatten().all(|r| !r), "nothing is marked");
    click(&mut a, (x + 2, y));
    assert_eq!(copied(&click(&mut a, (x + 2, y))), None);
    assert_eq!(a.selected().unwrap().symbol, "total", "the cursor stayed");
}

#[test]
fn a_click_selects_a_row() {
    let (mut a, _repo) = app();
    let (rows, _) = draw(&a);
    let e = click(&mut a, at(&rows, "tax.py"));
    assert_eq!(copied(&e), None);
    assert_eq!(a.selected().unwrap().symbol, "tax");
    // On a directory it folds it too, and again opens it.
    let lib = at(&rows, "lib");
    click(&mut a, lib);
    assert_eq!(a.on_dir(), Some(std::path::Path::new("lib")));
    assert!(a.selected().is_none());
    let (rows, _) = draw(&a);
    assert!(!rows.iter().any(|r| r.contains("tax.py")), "{rows:?}");
    click(&mut a, lib);
    let (rows, _) = draw(&a);
    assert!(rows.iter().any(|r| r.contains("tax.py")), "{rows:?}");
}

#[test]
fn a_double_click_on_a_button_presses_it_twice_and_copies_nothing() {
    let (mut a, _repo) = app();
    let (rows, _) = draw(&a);
    let help = at(&rows, "? keys");
    click(&mut a, help);
    assert_eq!(a.overlay, Overlay::Help);
    // The help covers the screen: a click anywhere closes it.
    let e = click(&mut a, help);
    assert_eq!(copied(&e), None);
    assert_eq!(a.overlay, Overlay::None);
}

#[test]
fn keys_named_in_an_overlay_can_be_clicked() {
    let (mut a, _repo) = app();
    v2::press(&mut a, ":e!<cr>");
    assert_eq!(a.overlay, Overlay::ConfirmReset);
    let (rows, _) = draw(&a);
    click(&mut a, at(&rows, "esc cancel"));
    assert_eq!(a.overlay, Overlay::None);
    assert!(
        a.review
            .units
            .iter()
            .all(|u| u.decision == Decision::Pending)
    );
}
