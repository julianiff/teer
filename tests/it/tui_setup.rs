//! The setup screen: picking an agent, its models, the test answer, the
//! agent hooks, and what is drawn on the way.

use std::time::Duration;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use teer::config::{Config, Provider};
use teer::hooks::{Hook, State};
use teer::keymap::{Keymap, parse_keys};
use teer::setup::{Found, PRESETS, Tool};
use teer::tui::setup::{Effect, Opened, Reply, Setup, Step, draw};

fn setup(cfg: Config, opened: Opened) -> Setup {
    Setup::new(cfg, opened, Keymap::default())
}

/// Type `keys`, in Neovim notation; what the last one did.
fn keys(s: &mut Setup, keys: &str) -> Option<Effect> {
    let mut last = None;
    for k in parse_keys(keys).unwrap() {
        last = s.on_key(k.event());
    }
    last
}

fn press(s: &mut Setup, code: KeyCode) -> Option<Effect> {
    s.on_key(KeyEvent::new(code, KeyModifiers::NONE))
}

fn typed(s: &mut Setup, text: &str) {
    for c in text.chars() {
        press(s, KeyCode::Char(c));
    }
}

fn screen(s: &Setup) -> String {
    screen_of(s, 22)
}

/// The screen on a terminal `rows` high.
fn screen_of(s: &Setup, rows: u16) -> String {
    let mut t = Terminal::new(TestBackend::new(100, rows)).unwrap();
    t.draw(|f| draw(f, s)).unwrap();
    let buf = t.backend().buffer().clone();
    (0..buf.area.height)
        .map(|y| {
            (0..buf.area.width)
                .map(|x| buf[(x, y)].symbol())
                .collect::<String>()
                .trim_end()
                .to_string()
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn found(s: &mut Setup) {
    let f = PRESETS
        .iter()
        .map(|p| match p.provider {
            Provider::Claude => true,
            Provider::Codex => false,
        })
        .collect();
    s.apply(Reply::Found(f));
    let tool = |name: &str, needed, found, about: &str| Tool {
        name: name.into(),
        needed,
        found,
        about: about.into(),
    };
    s.apply(Reply::Tools(vec![
        tool(
            "git",
            true,
            Found::Ready("found".into()),
            "reads the changes",
        ),
        tool(
            "gh",
            false,
            Found::Broken("not logged in".into()),
            "run `gh auth login`",
        ),
        tool(
            "nvim",
            false,
            Found::Missing("not installed".into()),
            "`gf` opens a unit in it",
        ),
    ]));
}

fn models(s: &mut Setup, list: &[&str]) {
    let n = s.asked;
    s.apply(Reply::Models(
        n,
        Ok(list.iter().map(|m| m.to_string()).collect()),
    ));
}

#[test]
fn claude_code_with_its_suggested_model() {
    let mut s = setup(Config::default(), Opened::First);
    found(&mut s);
    let first = screen(&s);
    assert!(first.contains("What prepares your reviews?"), "{first}");
    assert!(first.contains("▌ Claude Code"), "{first}");
    assert!(first.contains("found"), "{first}");
    assert!(first.contains("not installed"), "{first}");
    assert!(first.contains("Also used"), "{first}");
    assert!(
        first.contains("gh            not logged in") && first.contains("run `gh auth login`"),
        "{first}"
    );
    assert!(
        first.contains("l/⏎ next   j/k move   h/esc not now"),
        "{first}"
    );
    assert!(first.contains("1/4"), "{first}");
    insta::assert_snapshot!("agents", first);

    assert_eq!(press(&mut s, KeyCode::Enter), Some(Effect::Models));
    assert_eq!(s.step, Step::Fast);
    models(&mut s, &["haiku", "sonnet", "opus"]);
    let fast = screen(&s);
    assert!(fast.contains("Fast model"), "{fast}");
    assert!(
        fast.contains("▌ haiku") && fast.contains("suggested"),
        "{fast}"
    );
    assert!(
        fast.contains("default") && fast.contains("Claude Code's own model"),
        "{fast}"
    );

    assert_eq!(press(&mut s, KeyCode::Enter), Some(Effect::Check));
    assert!(screen(&s).contains("asking haiku for a test answer"));
    // Saving waits for the test answer.
    assert_eq!(press(&mut s, KeyCode::Enter), None);
    let n = s.asked;
    s.apply(Reply::Checked(n, Ok(Duration::from_millis(6200))));
    let ready = screen(&s);
    assert!(ready.contains("ok: haiku answered in 6.2s"), "{ready}");
    assert!(ready.contains("Next: the agent hooks."), "{ready}");
    assert_eq!(press(&mut s, KeyCode::Enter), Some(Effect::Save));
    let c = s.choice();
    assert_eq!((c.provider, c.fast.as_str()), (Provider::Claude, "haiku"));
    assert_eq!(s.step, Step::Hooks, "saved: on to the hooks");
}

#[test]
fn a_typed_model() {
    let mut s = setup(Config::default(), Opened::Command);
    let at = PRESETS.iter().position(|p| p.name == "Codex").unwrap();
    for _ in 0..at {
        press(&mut s, KeyCode::Down);
    }
    assert_eq!(press(&mut s, KeyCode::Enter), Some(Effect::Models));
    assert_eq!(s.step, Step::Fast);
    assert!(screen(&s).contains("2/4"));
    let n = s.asked;
    s.apply(Reply::Models(n, Err("codex isn't on your PATH".into())));
    let failed = screen(&s);
    assert!(
        failed.contains("couldn't list the models: codex isn't on your PATH"),
        "{failed}"
    );
    // No list: what is typed is the model.
    typed(&mut s, "vendor/small:free");
    assert!(screen(&s).contains("as typed"));
    assert_eq!(press(&mut s, KeyCode::Enter), Some(Effect::Check));
    let n = s.asked;
    s.apply(Reply::Checked(n, Err("401: not logged in".into())));
    let check = screen(&s);
    assert!(check.contains("the test answer failed"), "{check}");
    assert!(check.contains("save anyway"), "{check}");
    let c = s.choice();
    assert_eq!(c.provider, Provider::Codex);
    assert_eq!(c.fast, "vendor/small:free");
}

#[test]
fn filtering_back_and_leaving() {
    let mut s = setup(Config::default(), Opened::Command);
    press(&mut s, KeyCode::Enter);
    models(&mut s, &["haiku", "sonnet", "opus"]);
    typed(&mut s, "op");
    let f = screen(&s);
    assert!(f.contains("filter  op"), "{f}");
    assert!(f.contains("▌ op") && f.contains("as typed"), "{f}");
    assert!(f.contains("opus") && !f.contains("haiku"), "{f}");
    press(&mut s, KeyCode::Down);
    press(&mut s, KeyCode::Enter);
    assert_eq!(s.fast.as_deref(), Some("opus"));
    // Back to the fast model, back to the agents, and out.
    press(&mut s, KeyCode::Esc);
    assert_eq!(s.step, Step::Fast);
    press(&mut s, KeyCode::Esc);
    assert_eq!(s.step, Step::Provider);
    assert!(screen(&s).contains("h/esc quit"));
    assert_eq!(press(&mut s, KeyCode::Esc), Some(Effect::Leave));
    let ctrl_c = KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL);
    assert_eq!(s.on_key(ctrl_c), Some(Effect::Quit));
}

#[test]
fn programs_show_while_looking() {
    let s = setup(Config::default(), Opened::Command);
    let looking = screen(&s);
    for name in ["git", "gh", "nvim"] {
        assert!(looking.contains(&format!("    {name}")), "{looking}");
    }
    // The editor is the one the config names.
    let cfg: Config = toml::from_str(
        "editor = \"'/Applications/IntelliJ IDEA.app/Contents/MacOS/idea' --line {line} {file}\"",
    )
    .unwrap();
    let s = setup(cfg, Opened::Command);
    let looking = screen(&s);
    assert!(looking.contains("    idea "), "{looking}");
    assert!(!looking.contains("nvim"), "{looking}");
}

#[test]
fn an_answer_to_an_older_request_is_dropped() {
    let mut s = setup(Config::default(), Opened::Command);
    press(&mut s, KeyCode::Enter);
    s.asked = 2;
    s.apply(Reply::Models(1, Ok(vec!["stale".into()])));
    assert!(!screen(&s).contains("stale"));
}

#[test]
fn it_starts_on_what_the_config_has() {
    let cfg: Config =
        toml::from_str("provider = \"codex\"\nprepare_model = \"small-2\"\n").unwrap();
    let mut s = setup(cfg, Opened::Command);
    assert_eq!(s.chosen().name, "Codex");
    press(&mut s, KeyCode::Enter);
    models(&mut s, &["big-1", "small-2"]);
    assert!(screen(&s).contains("▌ small-2"), "{}", screen(&s));
}

#[test]
fn the_agents_move_with_the_keymap() {
    let mut s = setup(Config::default(), Opened::First);
    let last = PRESETS.len() - 1;
    keys(&mut s, "j");
    assert_eq!(s.preset, 1);
    keys(&mut s, "kk");
    assert_eq!(s.preset, last, "wraps around");
    keys(&mut s, "gg");
    assert_eq!(s.preset, 0);
    keys(&mut s, "G");
    assert_eq!(s.preset, last);
    keys(&mut s, "gg3j");
    assert_eq!(s.preset, 1, "a count moves that many rows, around");
    keys(&mut s, "<home><down>");
    assert_eq!(s.preset, 1);
    // `l` picks, as enter does.
    keys(&mut s, "gg");
    assert_eq!(keys(&mut s, "l"), Some(Effect::Models));
    assert_eq!(s.step, Step::Fast);
}

#[test]
fn in_the_model_filter_letters_are_text() {
    let mut s = setup(Config::default(), Opened::Command);
    keys(&mut s, "<cr>");
    models(&mut s, &["haiku", "sonnet", "opus"]);
    keys(&mut s, "hjklq");
    assert_eq!(s.step, Step::Fast);
    assert_eq!(s.filter, "hjklq");
    keys(&mut s, "<c-u>");
    assert_eq!(s.filter, "");
    // Arrows and ctrl+n / ctrl+p move.
    s.sel = 0;
    keys(&mut s, "<c-n><c-n>");
    assert_eq!(s.sel, 2);
    keys(&mut s, "<c-p><up>");
    assert_eq!(s.sel, 0);
    keys(&mut s, "<down>");
    assert_eq!(s.sel, 1);
}

#[test]
fn h_leaves_the_first_step_and_q_the_last() {
    let mut s = setup(Config::default(), Opened::Command);
    assert_eq!(keys(&mut s, "h"), Some(Effect::Leave));
    assert_eq!(keys(&mut s, "q"), Some(Effect::Leave));
    keys(&mut s, "<cr>");
    models(&mut s, &["haiku", "sonnet"]);
    assert_eq!(keys(&mut s, "<cr>"), Some(Effect::Check));
    let n = s.asked;
    s.apply(Reply::Checked(n, Ok(Duration::from_millis(900))));
    let check = screen(&s);
    assert!(check.contains("l/⏎ save   h/esc back   q quit"), "{check}");
    assert!(check.contains("l/⏎ saves it to "), "{check}");
    // `h` goes back a step; `q` leaves without saving.
    keys(&mut s, "h");
    assert_eq!(s.step, Step::Fast);
    assert_eq!(keys(&mut s, "<cr>"), Some(Effect::Check));
    assert_eq!(keys(&mut s, "l"), None, "saving waits for the test answer");
    s.apply(Reply::Checked(n, Ok(Duration::from_millis(900))));
    assert_eq!(keys(&mut s, "q"), Some(Effect::Leave));
    assert_eq!(keys(&mut s, "l"), Some(Effect::Save));
}

#[test]
fn from_a_review_leaving_goes_back_to_it() {
    let s = setup(Config::default(), Opened::Review);
    let first = screen(&s);
    assert!(first.contains("h/esc back"), "{first}");
    assert!(!first.contains("`teer setup` changes it later"), "{first}");
}

#[test]
fn rebound_keys_work_and_are_shown() {
    use std::collections::HashMap;
    use teer::keymap::KeySpec;
    let over = HashMap::from([
        ("view.open".to_string(), KeySpec::One("o".into())),
        ("move.down".to_string(), KeySpec::One("<c-j>".into())),
    ]);
    let (km, _) = Keymap::new(&over, 1000).unwrap();
    let mut s = Setup::new(Config::default(), Opened::First, km);
    found(&mut s);
    let first = screen(&s);
    assert!(first.contains("o next   ^j/k move"), "{first}");
    keys(&mut s, "j");
    assert_eq!(s.preset, 0, "j no longer moves");
    keys(&mut s, "<c-j>");
    assert_eq!(s.preset, 1);
    assert_eq!(keys(&mut s, "<cr>"), None, "enter no longer picks");
    assert_eq!(keys(&mut s, "o"), Some(Effect::Models));
}

/// Through the agent, the model and the test answer, to the hooks step.
fn to_hooks(s: &mut Setup) {
    assert_eq!(keys(s, "<cr>"), Some(Effect::Models));
    models(s, &["haiku", "sonnet"]);
    assert_eq!(keys(s, "<cr>"), Some(Effect::Check));
    let n = s.asked;
    s.apply(Reply::Checked(n, Ok(Duration::from_millis(900))));
    assert_eq!(keys(s, "<cr>"), Some(Effect::Save));
    assert_eq!(s.step, Step::Hooks);
}

fn hook(agent: &'static str, file: &str, text: &str, state: State) -> Hook {
    Hook {
        agent,
        file: file.into(),
        text: text.into(),
        state,
    }
}

/// Claude Code without the hook, a Codex with a notify program of its own,
/// no pi.
fn found_hooks(claude: State) -> Vec<Hook> {
    let entry = "{\n  \"hooks\": {\n    \"Stop\": [\n      {\n        \"hooks\": [\n          {\n            \"type\": \"command\",\n            \"command\": \"teer notify --agent claude --wait 20\",\n            \"timeout\": 30\n          }\n        ]\n      }\n    ]\n  }\n}";
    vec![
        hook("claude", "/home/u/.claude/settings.json", entry, claude),
        hook(
            "codex",
            "/home/u/.codex/config.toml",
            "notify = [\"teer\", \"notify\", \"--agent\", \"codex\"]",
            State::Conflict(
                "/home/u/.codex/config.toml has `notify = [\"say\"]`; teer does not change it.\nCodex runs one notify program: call teer from yours."
                    .into(),
            ),
        ),
        hook(
            "pi",
            "/home/u/.pi/agent/extensions/teer-inbox.ts",
            "teer's pi extension",
            State::NotFound,
        ),
    ]
}

#[test]
fn the_hooks_are_shown_before_any_is_written() {
    let mut s = setup(Config::default(), Opened::Command);
    to_hooks(&mut s);
    let looking = screen(&s);
    assert!(looking.contains("looking for the agents"), "{looking}");
    assert!(looking.contains("4/4"), "{looking}");
    assert_eq!(keys(&mut s, "<cr>"), Some(Effect::Done), "none to write");

    s.apply(Reply::Hooks(found_hooks(State::NotInstalled)));
    let first = screen(&s);
    assert!(
        first.contains("▌ Claude Code   not installed   add"),
        "{first}"
    );
    assert!(
        first.contains("add to /home/u/.claude/settings.json:"),
        "{first}"
    );
    assert!(
        first.contains("\"command\": \"teer notify --agent claude --wait 20\","),
        "{first}"
    );
    assert!(
        first.contains("l/⏎ write   a skip   j/k move   h/esc write nothing"),
        "{first}"
    );
    insta::assert_snapshot!("hooks", first);
    // With the room, the whole entry.
    insta::assert_snapshot!("hooks_tall", screen_of(&s, 30));
    assert_eq!(s.planned(), found_hooks(State::NotInstalled)[..1]);

    // Each agent can be skipped; with none left, nothing is written.
    assert_eq!(keys(&mut s, "a"), None);
    let skipped = screen(&s);
    assert!(
        skipped.contains("▌ Claude Code   not installed   skip"),
        "{skipped}"
    );
    assert!(skipped.contains("l/⏎ done   a add   j/k move"), "{skipped}");
    assert!(!skipped.contains("write"), "{skipped}");
    assert!(s.planned().is_empty());
    assert_eq!(keys(&mut s, "<cr>"), Some(Effect::Done));
    assert_eq!(keys(&mut s, "a"), None);

    // A conflict and an agent that is not there can't be marked.
    keys(&mut s, "j");
    let conflict = screen(&s);
    assert!(
        conflict.contains("▌ Codex         conflict        not changed"),
        "{conflict}"
    );
    assert!(
        conflict.contains("has `notify = [\"say\"]`; teer does not change it."),
        "{conflict}"
    );
    assert!(
        conflict.contains("to add by hand, in /home/u/.codex/config.toml:"),
        "{conflict}"
    );
    assert!(
        !conflict.contains(" a skip") && !conflict.contains(" a add"),
        "{conflict}"
    );
    keys(&mut s, "ad");
    keys(&mut s, "G");
    assert!(screen(&s).contains("pi is not on this machine"));
    keys(&mut s, "ad");
    assert_eq!(s.planned(), found_hooks(State::NotInstalled)[..1]);

    // Only ⏎ writes; every other way out writes nothing.
    assert_eq!(keys(&mut s, "h"), Some(Effect::Done));
    assert_eq!(keys(&mut s, "q"), Some(Effect::Done));
    assert_eq!(keys(&mut s, "l"), Some(Effect::Hooks));
}

#[test]
fn setup_again_shows_an_installed_hook_and_offers_to_remove_it() {
    let mut s = setup(Config::default(), Opened::Command);
    s.apply(Reply::Hooks(found_hooks(State::Installed)));
    to_hooks(&mut s);
    let first = screen(&s);
    assert!(
        first.contains("▌ Claude Code   installed       keep"),
        "{first}"
    );
    assert!(
        first.contains("in /home/u/.claude/settings.json:"),
        "{first}"
    );
    assert!(first.contains("l/⏎ done   d remove   j/k move"), "{first}");
    assert!(s.planned().is_empty(), "kept unless asked");
    assert_eq!(keys(&mut s, "a"), None, "`a` adds; it removes nothing");
    assert!(s.planned().is_empty());

    keys(&mut s, "d");
    let marked = screen(&s);
    assert!(
        marked.contains("▌ Claude Code   installed       remove"),
        "{marked}"
    );
    assert!(
        marked.contains("l/⏎ write   d keep   j/k move   h/esc write nothing"),
        "{marked}"
    );
    assert_eq!(keys(&mut s, "<cr>"), Some(Effect::Hooks));
    assert_eq!(s.planned(), found_hooks(State::Installed)[..1]);

    // What the write did, and the hooks as they are now; nothing is marked.
    s.apply(Reply::Changed(
        vec![Ok(
            "Claude Code: removed from /home/u/.claude/settings.json".into(),
        )],
        found_hooks(State::NotInstalled),
    ));
    let after = screen(&s);
    insta::assert_snapshot!("hooks_changed", after);
    assert!(
        after.contains("▌ Claude Code   not installed   skip"),
        "{after}"
    );
    assert!(s.planned().is_empty());
    assert_eq!(keys(&mut s, "<cr>"), Some(Effect::Done));

    s.apply(Reply::Changed(
        vec![Err(
            "Codex's hook: can't write /home/u/.codex/config.toml".into()
        )],
        found_hooks(State::NotInstalled),
    ));
    assert!(screen(&s).contains("Codex's hook: can't write /home/u/.codex/config.toml"));
}

#[test]
fn nothing_is_written_before_the_hooks_step_says_so() {
    let w = crate::hooks::world();
    let settings = "{\n  \"model\": \"opus\"\n}\n";
    w.put("claude/settings.json", settings);
    w.put("codex/config.toml", "model = \"o\"\n");
    let before = w.files();
    let mut s = setup(Config::default(), Opened::First);
    s.apply(Reply::Hooks(teer::hooks::hooks_in(&w.places)));
    to_hooks(&mut s);
    screen(&s);
    // Skip Codex; move about; leave: still nothing.
    keys(&mut s, "jakgg");
    assert_eq!(keys(&mut s, "<esc>"), Some(Effect::Done));
    assert_eq!(w.files(), before);
    assert_eq!(w.read("claude/settings.json"), settings);

    // ⏎: what the screen's loop then does with the marked ones.
    assert_eq!(keys(&mut s, "<cr>"), Some(Effect::Hooks));
    let done = teer::setup::change_hooks(&s.planned());
    let file = w.places.dirs.claude.join("settings.json");
    assert_eq!(
        done,
        [Ok(format!("Claude Code: added to {}", file.display()))]
    );
    assert!(
        w.read("claude/settings.json")
            .contains("teer notify --agent claude --wait 20")
    );
    assert_eq!(w.read("codex/config.toml"), "model = \"o\"\n", "skipped");

    // Removal, the same way, puts the file back.
    s.apply(Reply::Changed(done, teer::hooks::hooks_in(&w.places)));
    assert_eq!(keys(&mut s, "d<cr>"), Some(Effect::Hooks));
    let done = teer::setup::change_hooks(&s.planned());
    assert_eq!(
        done,
        [Ok(format!("Claude Code: removed from {}", file.display()))]
    );
    assert_eq!(w.read("claude/settings.json"), settings);
}
