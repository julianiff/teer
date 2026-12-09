//! `teer setup`, without the screen: the agents it offers, what is found
//! of them on this machine, the models to pick from, and writing the choice
//! into the config (comments and other settings stay as they are).

use std::ffi::OsStr;
use std::path::Path;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use toml_edit::{DocumentMut, value};

use crate::config::{Config, Provider};
use crate::hooks::{Hook, State};
use crate::keymap::{Action, Keymap};

/// One of the agents setup offers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Preset {
    pub name: &'static str,
    pub provider: Provider,
    /// The fast model to suggest first.
    pub suggest: &'static str,
}

pub const PRESETS: &[Preset] = &[
    Preset {
        name: "Claude Code",
        provider: Provider::Claude,
        suggest: "haiku",
    },
    Preset {
        name: "Codex",
        provider: Provider::Codex,
        suggest: "",
    },
];

impl Preset {
    /// What setup says about it before it is picked.
    pub fn about(self) -> &'static str {
        match self.provider {
            Provider::Claude => "claude -p, headless",
            Provider::Codex => "codex exec, read-only",
        }
    }

    /// The preset that matches what `cfg` has now, to start from.
    pub fn of(cfg: &Config) -> usize {
        let p = cfg.provider();
        PRESETS.iter().position(|s| s.provider == p).unwrap_or(0)
    }
}

/// Whether each preset's CLI is installed on this machine, in their order.
pub fn detect() -> Vec<bool> {
    PRESETS
        .iter()
        .map(|p| crate::agent::claude::is_installed(p.provider.program()))
        .collect()
}

/// A program teer runs besides the agent, and what is found of it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tool {
    pub name: String,
    /// teer doesn't work without it.
    pub needed: bool,
    pub found: Found,
    /// What it is for, or what to do about it.
    pub about: String,
}

/// What is found of a [`Tool`]; each says so in a few words.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Found {
    /// Usable as it is: "found", "logged in as …".
    Ready(String),
    /// There, but not usable as it is.
    Broken(String),
    /// Not on this machine.
    Missing(String),
}

/// How long `gh auth status` may take: it asks GitHub.
const GH_TIMEOUT: Duration = Duration::from_secs(10);

/// The programs [`tools`] looks for, in its order: the editor by the name
/// `editor` in `cfg` gives it.
pub fn tool_names(cfg: &Config) -> Vec<String> {
    let editor = cfg.editor().map_or("editor".into(), |e| e.name());
    vec!["git".into(), "gh".into(), editor]
}

/// What is found of each of [`tool_names`]: git teer needs, gh for pull
/// requests (installed and logged in), the editor of `cfg` for
/// `goto.editor` in `keys`.
pub async fn tools(cfg: &Config, keys: &Keymap) -> Vec<Tool> {
    let names = tool_names(cfg);
    let gh_program = crate::approve::Tools::default().gh;
    let git = tokio::task::spawn_blocking(|| crate::agent::claude::is_installed("git"));
    let gh = gh_tool(&gh_program).await;
    let git = git.await.unwrap_or(false);
    let tool = |name: &String, needed, found: bool, missing: &str, about: &str| Tool {
        name: name.clone(),
        needed,
        found: if found {
            Found::Ready("found".into())
        } else {
            Found::Missing(missing.into())
        },
        about: about.into(),
    };
    // Looked up, not run: `--version` may open an IDE's window.
    let opens = format!(
        "`{}` opens a unit in it (`editor` in the config)",
        keys.label(Action::GotoEditor)
    );
    let editor = match cfg.editor() {
        Ok(e) => tool(
            &names[2],
            false,
            on_path(e.program()),
            "not installed",
            &opens,
        ),
        Err(e) => Tool {
            name: names[2].clone(),
            needed: false,
            found: Found::Broken("invalid".into()),
            about: format!("{e:#}"),
        },
    };
    vec![
        tool(
            &names[0],
            true,
            git,
            "not installed",
            if git {
                "reads the changes"
            } else {
                "needed: teer reads every change with it"
            },
        ),
        gh,
        editor,
    ]
}

/// Is `program` an executable file: as given when it has a `/`, else in a
/// folder on PATH?
fn on_path(program: &str) -> bool {
    use std::os::unix::fs::PermissionsExt;
    let runs = |p: &Path| {
        std::fs::metadata(p).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
    };
    if program.contains('/') {
        return runs(Path::new(program));
    }
    std::env::var_os("PATH")
        .is_some_and(|path| std::env::split_paths(&path).any(|dir| runs(&dir.join(program))))
}

/// Is `gh` installed and logged in? `gh auth status` says, with the account.
pub async fn gh_tool(gh: &OsStr) -> Tool {
    let tool = |found, about: &str| Tool {
        name: "gh".into(),
        needed: false,
        found,
        about: about.into(),
    };
    let what_for = "pull request titles, posting reviews";
    let login = "run `gh auth login`";
    let cwd = std::env::temp_dir();
    let run = crate::gh::run(gh, &cwd, &["auth", "status"], None);
    let out = match tokio::time::timeout(GH_TIMEOUT, run).await {
        Err(_) => {
            let why = format!("`gh auth status` ran over {}s", GH_TIMEOUT.as_secs());
            return tool(Found::Broken("no answer".into()), &why);
        }
        Ok(Err(crate::gh::Error::NotInstalled)) => {
            return tool(Found::Missing("not installed".into()), what_for);
        }
        Ok(Err(crate::gh::Error::Failed(why))) => {
            return tool(Found::Broken("doesn't run".into()), &why);
        }
        Ok(Ok(out)) => out,
    };
    match gh_account(&format!("{}\n{}", out.stdout, out.stderr)) {
        Some((host, user)) if host == "github.com" => {
            tool(Found::Ready(format!("logged in as {user}")), what_for)
        }
        Some((host, user)) => tool(
            Found::Ready(format!("logged in as {user} on {host}")),
            what_for,
        ),
        None if out.ok => tool(Found::Ready("logged in".into()), what_for),
        None => tool(Found::Broken("not logged in".into()), login),
    }
}

/// The host and account of the first "Logged in to <host> account <user>"
/// line of `gh auth status` (older gh: "… to <host> as <user>").
fn gh_account(text: &str) -> Option<(String, String)> {
    text.lines().find_map(|l| {
        let (_, rest) = l.split_once("Logged in to ")?;
        match rest.split_whitespace().collect::<Vec<_>>()[..] {
            [host, "account" | "as", user, ..] => Some((host.into(), user.into())),
            _ => None,
        }
    })
}

/// The models to pick from: the provider's list, its suggestion first.
pub async fn models(provider: Provider, suggest: &str) -> Result<Vec<String>> {
    let mut list = match provider {
        Provider::Claude => ["haiku", "sonnet", "opus"].map(String::from).to_vec(),
        Provider::Codex => {
            let bin = crate::agent::commands::CODEX_BIN;
            tokio::task::spawn_blocking(move || crate::agent::codex::list_models(bin)).await??
        }
    };
    if let Some(i) = list.iter().position(|m| m == suggest) {
        let m = list.remove(i);
        list.insert(0, m);
    }
    Ok(list)
}

/// Ask the fast model of `cfg` for a tiny answer, in an empty directory.
pub async fn test_answer(cfg: Config) -> Result<Duration, String> {
    let dir = tempfile::tempdir().map_err(|e| e.to_string())?;
    let agent = crate::start::discover_agent(dir.path(), false, &cfg)?;
    let session =
        crate::review::model::SessionRef::fresh(cfg.provider().name(), dir.path().to_path_buf());
    let schema = serde_json::json!({
        "type": "object",
        "properties": { "ok": { "type": "boolean" } },
        "required": ["ok"],
        "additionalProperties": false
    });
    let prompt =
        "This is a connection test from teer, a code review tool. Answer with {\"ok\": true}.";
    let start = Instant::now();
    let ask = agent.adapter.ask_prepare(&session, prompt, &schema);
    match tokio::time::timeout(Duration::from_secs(120), ask).await {
        Err(_) => Err("no answer within 120s".into()),
        Ok(Err(e)) => Err(format!("{e:#}")),
        Ok(Ok(v)) if v["ok"].as_bool().is_some() => Ok(start.elapsed()),
        Ok(Ok(v)) => Err(format!("unexpected answer: {v}")),
    }
}

/// Do what setup planned for each of `hooks`: add the entry of one that is
/// not installed, take out the entry of one that is. What was done, one
/// line per hook; `Err` when it failed.
pub fn change_hooks(hooks: &[Hook]) -> Vec<Result<String, String>> {
    hooks
        .iter()
        .map(|h| {
            let one = std::slice::from_ref(h);
            let (changed, done) = match h.state {
                State::Installed => (crate::hooks::remove(one), "removed from"),
                _ => (crate::hooks::install(one), "added to"),
            };
            match changed {
                Ok(files) if files.is_empty() => Ok(format!("{}: nothing to change", h.title())),
                Ok(_) => Ok(format!("{}: {done} {}", h.title(), h.file.display())),
                Err(e) => Err(format!("{e:#}")),
            }
        })
        .collect()
}

/// What setup decided.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Choice {
    pub provider: Provider,
    pub fast: String,
}

impl Choice {
    /// `cfg` with the choice in it, as teer will read it.
    pub fn apply(&self, cfg: &Config) -> Config {
        let mut c = cfg.clone();
        c.provider = Some(self.provider);
        c.prepare_model = Some(self.fast.clone());
        // An effort the new provider doesn't take goes back to its default.
        if c.prepare_model().is_err() {
            c.prepare_effort = None;
        }
        c
    }
}

/// Write `choice` into the config at `path`, keeping everything else in it.
pub fn save(path: &Path, cfg: &Config, choice: &Choice) -> Result<()> {
    let text = match std::fs::read_to_string(path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(e).with_context(|| format!("can't read {}", path.display())),
    };
    let mut doc: DocumentMut = text
        .parse()
        .with_context(|| format!("invalid config at {}", path.display()))?;
    let applied = choice.apply(cfg);
    doc["provider"] = value(choice.provider.name());
    doc["prepare_model"] = value(&choice.fast);
    if applied.prepare_effort.is_none() {
        doc.remove("prepare_effort");
    }
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).with_context(|| format!("can't create {}", dir.display()))?;
    }
    let tmp = path.with_extension("toml.tmp");
    std::fs::write(&tmp, doc.to_string())
        .with_context(|| format!("can't write {}", tmp.display()))?;
    std::fs::rename(&tmp, path).with_context(|| format!("can't write {}", path.display()))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saving_keeps_comments_and_other_settings() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("teer/config.toml");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(
            &path,
            "# mine\ntheme = \"light\"\nprepare_effort = \"minimal\"\n\n[keys]\n\"decide.accept\" = \"y\"\n",
        )
        .unwrap();
        let cfg = Config::load(&path).unwrap();
        let choice = Choice {
            provider: Provider::Claude,
            fast: "vendor/small:free".into(),
        };
        save(&path, &cfg, &choice).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.starts_with("# mine\ntheme = \"light\"\n"), "{text}");
        // Claude Code has no `minimal`: back to the default.
        assert!(!text.contains("prepare_effort"), "{text}");
        let saved = Config::load(&path).unwrap();
        assert_eq!(saved.provider, Some(Provider::Claude));
        assert_eq!(
            saved.prepare_model().unwrap().model.as_deref(),
            Some("vendor/small:free")
        );
        assert_eq!(
            saved.keys.get("decide.accept"),
            Some(&crate::keymap::KeySpec::One("y".into()))
        );
        assert_eq!(saved.theme, crate::config::Theme::Light);
    }

    #[test]
    fn a_cli_provider_saves_no_api_table() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let choice = Choice {
            provider: Provider::Claude,
            fast: "haiku".into(),
        };
        save(&path, &Config::default(), &choice).unwrap();
        let saved = Config::load(&path).unwrap();
        assert_eq!(saved.provider, Some(Provider::Claude));
    }

    #[test]
    fn the_account_gh_is_logged_in_with() {
        let now = "github.com\n  ✓ Logged in to github.com account octo (keyring)\n  - Active account: true\n";
        assert_eq!(gh_account(now), Some(("github.com".into(), "octo".into())));
        let older = "ghe.corp\n  ✓ Logged in to ghe.corp as octo (oauth_token)\n";
        assert_eq!(gh_account(older), Some(("ghe.corp".into(), "octo".into())));
        let failed = "github.com\n  X Failed to log in to github.com account octo (keyring)\n";
        assert_eq!(gh_account(failed), None);
    }

    /// A `gh` that prints `out` and exits with `code`.
    fn fake_gh(dir: &Path, out: &str, code: i32) -> std::path::PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let p = dir.join("gh");
        std::fs::write(&p, format!("#!/bin/sh\nprintf '{out}'\nexit {code}\n")).unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
        p
    }

    #[tokio::test]
    async fn gh_installed_logged_in_or_not() {
        let dir = tempfile::tempdir().unwrap();
        let ok = fake_gh(
            dir.path(),
            "github.com\\n  ✓ Logged in to github.com account octo (keyring)\\n",
            0,
        );
        let t = gh_tool(ok.as_os_str()).await;
        assert_eq!(t.found, Found::Ready("logged in as octo".into()));

        let out = fake_gh(
            dir.path(),
            "You are not logged into any GitHub hosts. To log in, run: gh auth login\\n",
            1,
        );
        let t = gh_tool(out.as_os_str()).await;
        assert_eq!(t.found, Found::Broken("not logged in".into()));
        assert_eq!(t.about, "run `gh auth login`");

        let none = gh_tool(dir.path().join("no-gh").as_os_str()).await;
        assert_eq!(none.found, Found::Missing("not installed".into()));
        assert!(!none.needed);
    }

    #[test]
    fn the_preset_of_a_config() {
        let mut cfg = Config::default();
        assert_eq!(PRESETS[Preset::of(&cfg)].name, "Claude Code");
        cfg.provider = Some(Provider::Codex);
        assert_eq!(PRESETS[Preset::of(&cfg)].name, "Codex");
    }
}
