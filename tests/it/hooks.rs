//! The agent hooks (`teer::hooks`): what is found of each, what is shown,
//! and merging teer's entry into the agent's own file and out of it again.
//! Every file is in a temp dir; no real agent folder is read.

use std::path::{Path, PathBuf};

use teer::hooks::{Hook, Places, State, hooks_in, install, remove, show};
use teer::send::Dirs;

use crate::common::sandbox::script;

/// Agent folders in a temp dir of their own. None is there at first, and
/// no pi is installed.
pub struct World {
    pub dir: tempfile::TempDir,
    pub places: Places,
}

pub fn world() -> World {
    let dir = tempfile::tempdir().unwrap();
    let at = |name: &str| dir.path().join(name);
    let places = Places {
        dirs: Dirs {
            claude: at("claude"),
            codex: at("codex"),
            pi: at("pi"),
        },
        pi: at("no-pi").into(),
        teer: "teer".into(),
    };
    World { dir, places }
}

impl World {
    /// Write `text` to `rel`, with its folders.
    pub fn put(&self, rel: &str, text: &str) -> PathBuf {
        let p = self.dir.path().join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, text).unwrap();
        p
    }

    pub fn read(&self, rel: &str) -> String {
        std::fs::read_to_string(self.dir.path().join(rel)).unwrap()
    }

    /// Every file and folder there is, sorted.
    pub fn files(&self) -> Vec<String> {
        fn walk(dir: &Path, root: &Path, out: &mut Vec<String>) {
            for e in std::fs::read_dir(dir).unwrap().flatten() {
                let p = e.path();
                out.push(p.strip_prefix(root).unwrap().display().to_string());
                if p.is_dir() && !p.is_symlink() {
                    walk(&p, root, out);
                }
            }
        }
        let mut out = Vec::new();
        walk(self.dir.path(), self.dir.path(), &mut out);
        out.sort();
        out
    }

    pub fn hook(&self, agent: &str) -> Hook {
        let all = hooks_in(&self.places);
        all.into_iter().find(|h| h.agent == agent).unwrap()
    }
}

/// `h` as setup held it before the file changed: still to be installed.
fn stale(h: &Hook) -> Hook {
    Hook {
        state: State::NotInstalled,
        ..h.clone()
    }
}

const ENTRY: &str = r#"{
  "hooks": {
    "Stop": [
      {
        "hooks": [
          {
            "type": "command",
            "command": "teer notify --agent claude --wait 20",
            "timeout": 30
          }
        ]
      }
    ]
  }
}"#;

/// Settings with keys out of alphabetical order, another event's hook and
/// a Stop hook of the user's, as Claude Code writes them.
const POPULATED: &str = r#"{
  "model": "opus",
  "env": {
    "ZED": "1",
    "ALPHA": "2"
  },
  "hooks": {
    "PreToolUse": [
      {
        "matcher": "Bash",
        "hooks": [
          {
            "type": "command",
            "command": "echo pre"
          }
        ]
      }
    ],
    "Stop": [
      {
        "hooks": [
          {
            "type": "command",
            "command": "say done"
          }
        ]
      }
    ]
  },
  "alwaysThinkingEnabled": true,
  "cleanupPeriodDays": 30.5
}
"#;

#[test]
fn an_agent_that_is_not_there_gets_nothing() {
    let w = world();
    let all = hooks_in(&w.places);
    assert_eq!(
        all.iter().map(|h| h.agent).collect::<Vec<_>>(),
        ["claude", "codex", "pi"]
    );
    assert!(all.iter().all(|h| h.state == State::NotFound), "{all:?}");
    assert!(show(&all).contains("Claude Code: not found\n  Claude Code is not on this machine"));
    assert_eq!(install(&all).unwrap(), Vec::<PathBuf>::new());
    assert_eq!(remove(&all).unwrap(), Vec::<PathBuf>::new());
    assert_eq!(w.files(), Vec::<String>::new());
}

#[test]
fn looking_and_showing_write_nothing() {
    let w = world();
    w.put("claude/settings.json", POPULATED);
    w.put("codex/config.toml", "model = \"o\"\n");
    script(&w.dir.path().join("pi-bin"), "exit 0");
    let places = Places {
        pi: w.dir.path().join("pi-bin").into(),
        ..w.places.clone()
    };
    let before = w.files();
    let all = hooks_in(&places);
    assert!(
        all.iter().all(|h| h.state == State::NotInstalled),
        "{all:?}"
    );
    let shown = show(&all);
    let settings = w.places.dirs.claude.join("settings.json");
    assert!(
        shown.contains(&format!(
            "Claude Code: not installed\n  add to {}:\n    {{\n      \"hooks\": {{",
            settings.display()
        )),
        "{shown}"
    );
    assert!(
        shown.contains("\"command\": \"teer notify --agent claude --wait 20\","),
        "{shown}"
    );
    assert!(
        shown.contains("    notify = [\"teer\", \"notify\", \"--agent\", \"codex\"]"),
        "{shown}"
    );
    assert!(shown.contains("pi: not installed\n  add to "), "{shown}");
    assert_eq!(w.files(), before);
    assert_eq!(w.read("claude/settings.json"), POPULATED);
}

#[test]
fn claude_with_no_settings_file_gets_one() {
    let w = world();
    std::fs::create_dir_all(&w.places.dirs.claude).unwrap();
    let h = w.hook("claude");
    assert_eq!(h.state, State::NotInstalled);
    assert_eq!(h.text, ENTRY);
    assert_eq!(
        install(std::slice::from_ref(&h)).unwrap(),
        std::slice::from_ref(&h.file)
    );
    assert_eq!(w.read("claude/settings.json"), format!("{ENTRY}\n"));
    // Nothing was there to copy, and no temp file stays.
    assert_eq!(w.files(), ["claude", "claude/settings.json"]);
    assert_eq!(w.hook("claude").state, State::Installed);
}

#[test]
fn claude_with_an_empty_settings_file() {
    let w = world();
    w.put("claude/settings.json", "");
    let h = w.hook("claude");
    assert_eq!(h.state, State::NotInstalled);
    install(&[h]).unwrap();
    assert_eq!(w.read("claude/settings.json"), format!("{ENTRY}\n"));
    assert_eq!(w.read("claude/settings.json.teer-backup"), "");
}

#[test]
fn claude_settings_keep_everything_else_and_removal_restores_them() {
    let w = world();
    w.put("claude/settings.json", POPULATED);
    let h = w.hook("claude");
    install(std::slice::from_ref(&h)).unwrap();
    let merged = w.read("claude/settings.json");
    // The user's Stop hook stays first; teer's group comes after it.
    let want = POPULATED.replace(
        r#"            "command": "say done"
          }
        ]
      }
"#,
        r#"            "command": "say done"
          }
        ]
      },
      {
        "hooks": [
          {
            "type": "command",
            "command": "teer notify --agent claude --wait 20",
            "timeout": 30
          }
        ]
      }
"#,
    );
    assert_ne!(want, POPULATED);
    assert_eq!(merged, want);
    assert_eq!(w.read("claude/settings.json.teer-backup"), POPULATED);

    // Again, from what setup held and from what is there now: no second entry.
    assert_eq!(install(&[stale(&h)]).unwrap(), Vec::<PathBuf>::new());
    assert_eq!(install(&[w.hook("claude")]).unwrap(), Vec::<PathBuf>::new());
    assert_eq!(w.read("claude/settings.json"), merged);

    let installed = w.hook("claude");
    assert_eq!(installed.state, State::Installed);
    assert_eq!(
        remove(std::slice::from_ref(&installed)).unwrap(),
        std::slice::from_ref(&h.file)
    );
    assert_eq!(w.read("claude/settings.json"), POPULATED);
    assert_eq!(w.hook("claude").state, State::NotInstalled);
    assert_eq!(remove(&[installed]).unwrap(), Vec::<PathBuf>::new());
    // The copy is made once: it is still the first file.
    assert_eq!(w.read("claude/settings.json.teer-backup"), POPULATED);
}

#[test]
fn removal_takes_only_teers_hook_out_of_a_shared_group() {
    let w = world();
    let shared = r#"{
  "hooks": {
    "Stop": [
      {
        "hooks": [
          {
            "type": "command",
            "command": "/opt/homebrew/bin/teer notify --agent claude --wait 5"
          },
          {
            "type": "command",
            "command": "say done"
          }
        ]
      }
    ]
  }
}"#;
    w.put("claude/settings.json", shared);
    let h = w.hook("claude");
    assert_eq!(h.state, State::Installed, "an older entry, by a path");
    remove(&[h]).unwrap();
    let left = w.read("claude/settings.json");
    assert!(!left.contains("teer"), "{left}");
    assert!(left.contains("say done"), "{left}");
    assert!(!left.ends_with('\n'), "no newline is added: {left:?}");
}

#[test]
fn claude_settings_that_are_not_json_are_never_written() {
    let w = world();
    let broken = "{ \"model\": \"opus\", // mine\n";
    w.put("claude/settings.json", broken);
    let h = w.hook("claude");
    let State::Conflict(why) = &h.state else {
        panic!("{:?}", h.state);
    };
    assert!(why.contains("is not valid JSON"), "{why}");
    assert!(why.contains("teer does not change it"), "{why}");
    assert!(
        show(std::slice::from_ref(&h)).contains("to add by hand, in "),
        "{}",
        show(std::slice::from_ref(&h))
    );
    // A conflict is skipped; forced, it fails.
    assert_eq!(
        install(std::slice::from_ref(&h)).unwrap(),
        Vec::<PathBuf>::new()
    );
    let e = install(&[stale(&h)]).unwrap_err();
    assert!(format!("{e:#}").contains("is not valid JSON"), "{e:#}");
    assert_eq!(w.read("claude/settings.json"), broken);
    assert_eq!(w.files(), ["claude", "claude/settings.json"]);

    // Valid JSON that is not laid out as settings is left alone too.
    for odd in ["[1, 2]", "{\"hooks\": []}", "{\"hooks\": {\"Stop\": {}}}"] {
        w.put("claude/settings.json", odd);
        let h = w.hook("claude");
        assert!(matches!(h.state, State::Conflict(_)), "{odd}: {h:?}");
        assert!(install(&[stale(&h)]).is_err(), "{odd}");
        assert_eq!(w.read("claude/settings.json"), odd);
    }
}

#[cfg(unix)]
#[test]
fn a_linked_settings_file_stays_a_link_and_keeps_its_mode() {
    use std::os::unix::fs::PermissionsExt;
    let w = world();
    let real = w.put("dotfiles/settings.json", "{}\n");
    std::fs::set_permissions(&real, std::fs::Permissions::from_mode(0o600)).unwrap();
    std::fs::create_dir_all(&w.places.dirs.claude).unwrap();
    let link = w.places.dirs.claude.join("settings.json");
    std::os::unix::fs::symlink(&real, &link).unwrap();
    install(&[w.hook("claude")]).unwrap();
    assert!(link.symlink_metadata().unwrap().is_symlink());
    assert_eq!(w.read("dotfiles/settings.json"), format!("{ENTRY}\n"));
    let mode = std::fs::metadata(&real).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o600);
    assert_eq!(w.read("claude/settings.json.teer-backup"), "{}\n");
}

#[test]
fn a_teer_that_is_not_on_path_is_run_by_its_path() {
    let w = world();
    std::fs::create_dir_all(&w.places.dirs.claude).unwrap();
    std::fs::create_dir_all(&w.places.dirs.codex).unwrap();
    let places = Places {
        teer: "/opt/my tools/teer".into(),
        ..w.places.clone()
    };
    let all = hooks_in(&places);
    assert!(
        all[0]
            .text
            .contains(r#""command": "'/opt/my tools/teer' notify --agent claude --wait 20""#),
        "{}",
        all[0].text
    );
    assert_eq!(
        all[1].text,
        r#"notify = ["/opt/my tools/teer", "notify", "--agent", "codex"]"#
    );
    install(&all).unwrap();
    let now = hooks_in(&places);
    assert_eq!(now[0].state, State::Installed);
    assert_eq!(now[1].state, State::Installed);
}

#[test]
fn codex_config_keeps_everything_else_and_removal_restores_it() {
    let w = world();
    let config = "# mine\nmodel = \"o\"\n\n[profiles.fast]\nmodel = \"mini\" # quick\n";
    w.put("codex/config.toml", config);
    let h = w.hook("codex");
    assert_eq!(h.state, State::NotInstalled);
    assert_eq!(h.text, r#"notify = ["teer", "notify", "--agent", "codex"]"#);
    assert_eq!(
        install(std::slice::from_ref(&h)).unwrap(),
        std::slice::from_ref(&h.file)
    );
    let merged = w.read("codex/config.toml");
    assert!(merged.starts_with("# mine\nmodel = \"o\"\n"), "{merged}");
    assert!(merged.contains("model = \"mini\" # quick"), "{merged}");
    // A key of the file itself, not of its last table.
    let read: toml::Value = toml::from_str(&merged).unwrap();
    let notify: Vec<&str> = read["notify"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap())
        .collect();
    assert_eq!(notify, ["teer", "notify", "--agent", "codex"]);
    assert_eq!(read["profiles"]["fast"]["model"].as_str(), Some("mini"));
    assert_eq!(w.read("codex/config.toml.teer-backup"), config);

    assert_eq!(install(&[stale(&h)]).unwrap(), Vec::<PathBuf>::new());
    assert_eq!(w.read("codex/config.toml"), merged);

    let installed = w.hook("codex");
    assert_eq!(installed.state, State::Installed);
    remove(&[installed]).unwrap();
    assert_eq!(w.read("codex/config.toml"), config);
    assert_eq!(w.hook("codex").state, State::NotInstalled);
}

#[test]
fn codex_with_no_config_file_gets_one() {
    let w = world();
    std::fs::create_dir_all(&w.places.dirs.codex).unwrap();
    install(&[w.hook("codex")]).unwrap();
    assert_eq!(
        w.read("codex/config.toml"),
        "notify = [\"teer\", \"notify\", \"--agent\", \"codex\"]\n"
    );
    assert_eq!(w.files(), ["codex", "codex/config.toml"]);
}

#[test]
fn a_notify_program_of_the_users_is_not_overwritten() {
    let w = world();
    let config = "notify = [\"terminal-notifier\", \"-message\"]\nmodel = \"o\"\n";
    w.put("codex/config.toml", config);
    let h = w.hook("codex");
    let State::Conflict(why) = &h.state else {
        panic!("{:?}", h.state);
    };
    assert!(
        why.contains("has `notify = [\"terminal-notifier\", \"-message\"]`"),
        "{why}"
    );
    assert!(why.contains("teer does not change it"), "{why}");
    let shown = show(std::slice::from_ref(&h));
    assert!(shown.starts_with("Codex: conflict\n"), "{shown}");
    assert!(
        shown.contains("to add by hand, in ") && shown.contains("\"--agent\", \"codex\"]"),
        "{shown}"
    );
    assert_eq!(
        install(std::slice::from_ref(&h)).unwrap(),
        Vec::<PathBuf>::new()
    );
    assert!(install(&[stale(&h)]).is_err());
    // Nor taken out, as if it were teer's.
    let as_installed = Hook {
        state: State::Installed,
        ..h.clone()
    };
    assert_eq!(remove(&[as_installed]).unwrap(), Vec::<PathBuf>::new());
    assert_eq!(w.read("codex/config.toml"), config);
    assert_eq!(w.files(), ["codex", "codex/config.toml"]);

    w.put("codex/config.toml", "notify = [\n");
    let h = w.hook("codex");
    assert!(
        matches!(&h.state, State::Conflict(why) if why.contains("is not valid TOML")),
        "{h:?}"
    );
    assert!(install(&[stale(&h)]).is_err());
    assert_eq!(w.read("codex/config.toml"), "notify = [\n");
}

#[test]
fn pi_gets_the_extension_teer_has_and_loses_only_that() {
    let w = world();
    script(&w.dir.path().join("pi-bin"), "exit 0");
    let places = Places {
        pi: w.dir.path().join("pi-bin").into(),
        ..w.places.clone()
    };
    let pi = || hooks_in(&places).pop().unwrap();
    let h = pi();
    assert_eq!((h.agent, &h.state), ("pi", &State::NotInstalled));
    assert_eq!(h.file, teer::send::pi::extension_path(&places.dirs));
    assert_eq!(
        install(std::slice::from_ref(&h)).unwrap(),
        std::slice::from_ref(&h.file)
    );
    assert_eq!(
        w.read("pi/extensions/teer-inbox.ts"),
        teer::send::pi::EXTENSION
    );
    assert_eq!(pi().state, State::Installed);
    assert_eq!(remove(&[pi()]).unwrap(), std::slice::from_ref(&h.file));
    assert!(!h.file.exists());

    // A file of that name that is not teer's stays.
    w.put("pi/extensions/teer-inbox.ts", "// mine\n");
    assert!(install(&[pi()]).is_err());
    let as_installed = Hook {
        state: State::Installed,
        ..pi()
    };
    assert_eq!(remove(&[as_installed]).unwrap(), Vec::<PathBuf>::new());
    assert_eq!(w.read("pi/extensions/teer-inbox.ts"), "// mine\n");
}
