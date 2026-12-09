//! One screen: the tree of the files and the code pane. `l` moves the
//! focus into the pane, `h` back; `K` opens the ask tile beside the code
//! (below it where the pane is narrow), `tab` moves between the two and
//! `zz` zooms what has the focus. Under 110 columns the pane has the whole
//! screen while it has the focus.

use crate::common;

use common::v2::{Driver, find};
use crossterm::event::{KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use ratatui::style::Color;
use ratatui::{Terminal, backend::TestBackend};
use teer::review::model::{Decision, SessionRef};

/// Six units, three in `f0.rs` and three in `f1.rs`, with an agent.
fn driver() -> Driver {
    let mut d = Driver::new(6);
    d.app.has_agent = true;
    d.app.review.agent_session = Some(SessionRef::default());
    d
}

/// Where `text` is on the screen drawn `w` x `h`: its column and row.
fn at(d: &Driver, w: u16, h: u16, text: &str) -> (u16, u16) {
    let screen = d.render(w, h);
    find(&screen, text).unwrap_or_else(|| panic!("{text:?} isn't drawn:\n{screen}"))
}

/// The colour of the cell at `x`, `y` of the screen drawn `w` x `h`.
fn colour(d: &Driver, w: u16, h: u16, (x, y): (u16, u16)) -> Option<Color> {
    let mut t = Terminal::new(TestBackend::new(w, h)).unwrap();
    t.draw(|f| teer::tui::ui::draw(f, &d.app)).unwrap();
    t.backend().buffer()[(x, y)].style().fg
}

/// A click on `text`, on the screen drawn `w` x `h`.
fn click(d: &mut Driver, w: u16, h: u16, text: &str) {
    let (x, y) = at(d, w, h, text);
    for kind in [
        MouseEventKind::Down(MouseButton::Left),
        MouseEventKind::Up(MouseButton::Left),
    ] {
        d.app.on_mouse(MouseEvent {
            kind,
            column: x + 1,
            row: y,
            modifiers: KeyModifiers::NONE,
        });
    }
}

#[test]
fn from_110_columns_the_tree_stays_beside_the_pane_in_focus() {
    let mut d = driver();
    for w in [110, 150] {
        let tree = d.render(w, 30);
        d.keys("l");
        assert!(d.in_pane());
        let pane = d.render(w, 30);
        // The tree is where it was; the pane's edge is thick.
        for file in ["┃ f0.rs", "┃ f1.rs"] {
            assert_eq!(find(&tree, file), find(&pane, file), "{w}: {pane}");
        }
        assert!(tree.contains("│▌┃ s0"), "{w}: {tree}");
        assert!(pane.contains("┃ ┃ s0"), "{w}: {pane}");
        d.keys("h");
        assert!(!d.in_pane());
        assert_eq!(d.render(w, 30), tree, "{w}");
    }
}

#[test]
fn under_110_columns_the_pane_in_focus_has_the_whole_screen() {
    let mut d = driver();
    let tree = d.render(109, 30);
    assert!(tree.contains("┃ f1.rs"), "{tree}");
    // The pane is under the tree, behind a plain rule.
    let rule = at(&d, 109, 30, "────").1;
    assert!(rule > 2, "{tree}");
    d.keys("l");
    let pane = d.render(109, 30);
    // No tree: the rule is on top, thick, and names the file.
    assert!(!pane.contains("f1.rs"), "{pane}");
    let top = pane.lines().nth(2).unwrap();
    assert!(top.starts_with(" f0.rs ━━━━"), "{pane}");
    assert_eq!(at(&d, 109, 30, " ┃ s0").1, 3, "{pane}");
    // Another file: its name.
    d.keys("]f");
    let pane = d.render(109, 30);
    assert!(
        pane.lines().nth(2).unwrap().starts_with(" f1.rs ━━━━"),
        "{pane}"
    );
    // `h`: the tree is back, the cursor on that file.
    d.keys("h");
    let back = d.render(109, 30);
    assert!(back.contains("▌┃ f1.rs"), "{back}");
    assert!(back.contains(" ┃ f0.rs"), "{back}");
}

#[test]
fn the_edge_of_what_has_the_focus_is_in_the_accent() {
    let mut d = driver();
    let (accent, muted) = (d.app.theme.accent, d.app.theme.muted);
    let (w, h) = (150, 30);
    // The tree: the pane's edge is plain.
    let (x, y) = at(&d, w, h, "│▌┃ s0");
    assert_eq!(colour(&d, w, h, (x, y)), Some(muted));
    // The code.
    d.keys("l");
    assert_eq!(at(&d, w, h, "┃ ┃ s0"), (x, y));
    assert_eq!(colour(&d, w, h, (x, y)), Some(accent));
    // The ask tile: its border, and the pane's edge plain again.
    d.keys("K<esc>");
    assert_eq!(at(&d, w, h, "│ ┃ s0"), (x, y));
    assert_eq!(colour(&d, w, h, (x, y)), Some(muted));
    let tile = at(&d, w, h, "╭ K Ask about s0");
    assert_eq!(colour(&d, w, h, tile), Some(accent));
    // `tab`: the code again.
    d.keys("<tab>");
    assert_eq!(colour(&d, w, h, (x, y)), Some(accent));
    assert_eq!(colour(&d, w, h, tile), Some(muted));
}

#[test]
fn the_ask_tile_is_beside_the_code_when_there_is_room_and_else_below_it() {
    let mut d = driver();
    d.keys("K");
    assert!(d.in_pane() && d.app.pane.ask && d.app.pane.on_ask);
    // Wide: beside the code, on the row of the unit's name.
    let (name, tile) = (
        at(&d, 150, 30, " ┃ s0"),
        at(&d, 150, 30, "╭ K Ask about s0"),
    );
    assert_eq!(name.1, tile.1);
    assert!(tile.0 > name.0);
    // The tree is still there.
    assert!(d.render(150, 30).contains("┃ f1.rs"));
    // Narrower: below the code, as wide as the pane.
    for w in [120, 90] {
        let (name, tile) = (at(&d, w, 30, " ┃ s0"), at(&d, w, 30, "╭ K Ask about s0"));
        assert!(tile.1 > name.1, "{w}");
        assert!(tile.0 <= name.0, "{w}");
    }
    // With nothing asked yet it is small: what it offers, and the line to
    // type on, at the end of the screen.
    let screen = d.render(90, 30);
    let top = at(&d, 90, 30, "╭ K Ask about s0").1;
    let foot = at(&d, 90, 30, "╰──").1;
    assert_eq!(foot, 28, "{screen}");
    assert!(foot - top < 8, "{screen}");
    assert!(screen.contains("K ask anything about it"), "{screen}");
}

#[test]
fn tab_moves_between_the_code_and_the_tile_and_zz_zooms_what_has_the_focus() {
    let mut d = driver();
    d.keys("lK<esc>");
    assert!(d.app.pane.on_ask && !d.app.pane.typing);
    for keys in ["<tab>", "gt", "<s-tab>", "gT"] {
        let was = d.app.pane.on_ask;
        d.keys(keys);
        assert_eq!(d.app.pane.on_ask, !was, "{keys}");
        assert!(d.in_pane() && d.app.pane.ask, "{keys}");
    }
    // `zz` on the tile: the tile alone.
    assert!(d.app.pane.on_ask);
    d.keys("zz");
    let screen = d.render(150, 30);
    assert!(screen.contains("K Ask about s0"), "{screen}");
    assert!(
        !screen.contains(" ┃ s0") && !screen.contains("f1.rs"),
        "{screen}"
    );
    // `tab`: the code alone.
    d.keys("<tab>");
    let screen = d.render(150, 30);
    assert!(screen.contains(" ┃ s0"), "{screen}");
    assert!(
        !screen.contains("Ask about") && !screen.contains("f1.rs"),
        "{screen}"
    );
    assert!(
        screen.lines().nth(2).unwrap().starts_with(" f0.rs ━━━━"),
        "{screen}"
    );
    // `h` ends the zoom, then closes the tile, then leaves the pane.
    d.keys("h");
    let screen = d.render(150, 30);
    assert!(
        screen.contains("Ask about s0") && screen.contains("f1.rs"),
        "{screen}"
    );
    d.keys("h");
    assert!(d.in_pane() && !d.app.pane.ask);
    d.keys("h");
    assert!(!d.in_pane());
    // `zz` without the tile: the code alone, on any width.
    d.keys("lzz");
    assert!(!d.render(150, 30).contains("f1.rs"));
    d.keys("<esc>");
    assert!(d.in_pane());
    assert!(d.render(150, 30).contains("f1.rs"));
}

#[test]
fn the_tile_follows_the_unit_the_cursor_goes_to() {
    let mut d = driver();
    d.keys("lK<esc><tab>");
    assert!(d.render(150, 30).contains("K Ask about s0"));
    d.keys("]]");
    assert!(d.in_pane() && d.app.pane.ask);
    assert!(d.render(150, 30).contains("K Ask about s1"));
    // `a` decides and goes on; the tile is about the next one.
    d.keys("a");
    assert_eq!(d.decision_of("u1"), Decision::Accepted);
    assert!(d.in_pane());
    assert!(d.render(150, 30).contains("K Ask about s2"));
}

#[test]
fn the_bar_names_the_keys_of_what_has_the_focus() {
    let mut d = driver();
    let bar = |d: &Driver| d.bar(150, 30);
    assert!(
        bar(&d).contains("a accept · f flag · i note · l open · K ask"),
        "{}",
        bar(&d)
    );
    assert!(!bar(&d).contains("h back"), "{}", bar(&d));
    d.keys("l");
    assert!(
        bar(&d).contains("a accept · f flag · i note · K ask · h back"),
        "{}",
        bar(&d)
    );
    assert!(!bar(&d).contains("l open"), "{}", bar(&d));
    // The tile: typing, then not.
    d.keys("K");
    assert!(bar(&d).contains("esc done"), "{}", bar(&d));
    assert!(!bar(&d).contains("a accept"), "{}", bar(&d));
    d.keys("<esc>");
    assert!(bar(&d).contains("h close"), "{}", bar(&d));
    d.keys("<tab>");
    assert!(bar(&d).contains("K ask · h back"), "{}", bar(&d));
    // No agent: nothing to ask.
    d.app.has_agent = false;
    d.keys("hh");
    assert!(bar(&d).contains("i note · l open"), "{}", bar(&d));
    assert!(!bar(&d).contains("K ask"), "{}", bar(&d));
}

#[test]
fn a_click_moves_the_focus_where_it_lands() {
    let mut d = driver();
    let (w, h) = (150, 30);
    // On the code: into the pane.
    click(&mut d, w, h, "┃ s1");
    assert!(d.in_pane());
    // On a file of the tree: back to the tree, on that file.
    click(&mut d, w, h, "┃ f1.rs");
    assert!(!d.in_pane());
    assert_eq!(d.selected().as_deref(), Some("u3"));
    // On the tile: it has the focus, typing; on the code: the code has it.
    d.keys("K<esc><tab>");
    assert!(!d.app.pane.on_ask);
    click(&mut d, w, h, "K ask anything");
    assert!(d.app.pane.on_ask && d.app.pane.typing);
    click(&mut d, w, h, "┃ s4");
    assert!(d.in_pane() && d.app.pane.ask && !d.app.pane.on_ask);
    // A click on the tree closes the tile with the focus.
    click(&mut d, w, h, "┃ f0.rs");
    assert!(!d.in_pane() && !d.app.pane.ask);
}

#[test]
fn the_selection_is_the_trees_and_does_nothing_in_the_pane() {
    let mut d = driver();
    d.keys("lV");
    assert!(d.in_pane());
    assert!(d.app.visual.is_none());
    d.keys("hV");
    assert!(d.app.visual.is_some());
}
