//! `teer setup`: the agents it offers, what is found of them on this
//! machine, the models to pick from, writing the choice into the config
//! (comments and other settings stay as they are).
//! It asks line by line on the terminal ([`run`]).

use std::ffi::OsStr;
use std::io::{BufRead, Write};
use std::path::Path;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use toml_edit::{DocumentMut, value};

use crate::config::{Config, Provider};
use crate::util::sanitize;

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

/// What is found of git, which teer needs, and of gh for pull requests
/// (installed and logged in).
pub async fn tools() -> Vec<Tool> {
    let gh_program = crate::approve::Tools::default().gh;
    let git = tokio::task::spawn_blocking(|| crate::agent::claude::is_installed("git"));
    let gh = gh_tool(&gh_program).await;
    let git = git.await.unwrap_or(false);
    let git = Tool {
        name: "git".into(),
        needed: true,
        found: if git {
            Found::Ready("found".into())
        } else {
            Found::Missing("not installed".into())
        },
        about: if git {
            "reads the changes".into()
        } else {
            "needed: teer reads every change with it".into()
        },
    };
    vec![git, gh]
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

/// The questions of `teer setup`, asked line by line: what is read from
/// `input` answers what is written to `out`.
struct Lines<'a> {
    input: &'a mut dyn BufRead,
    out: &'a mut dyn Write,
}

impl Lines<'_> {
    fn say(&mut self, text: &str) -> Result<()> {
        writeln!(self.out, "{text}").context("can't write")
    }

    /// The answer to `question`, trimmed; empty takes the default the
    /// question names. `None` when the input ended.
    fn ask(&mut self, question: &str) -> Result<Option<String>> {
        write!(self.out, "{question} ").context("can't write")?;
        self.out.flush().context("can't write")?;
        let mut line = String::new();
        if self.input.read_line(&mut line).context("can't read")? == 0 {
            writeln!(self.out).context("can't write")?;
            return Ok(None);
        }
        Ok(Some(line.trim().to_string()))
    }

    /// A yes or no; an empty answer is `default`. `None` when the input
    /// ended.
    fn yes(&mut self, question: &str, default: bool) -> Result<Option<bool>> {
        let hint = if default { "[Y/n]" } else { "[y/N]" };
        loop {
            let Some(answer) = self.ask(&format!("{question} {hint}"))? else {
                return Ok(None);
            };
            match answer.to_ascii_lowercase().as_str() {
                "" => return Ok(Some(default)),
                "y" | "yes" => return Ok(Some(true)),
                "n" | "no" => return Ok(Some(false)),
                _ => self.say("Answer y or n.")?,
            }
        }
    }

    /// One of `n` rows by its number; an empty answer is row `default`.
    /// With `named`, an answer that is no number is taken as it is.
    fn pick(
        &mut self,
        question: &str,
        n: usize,
        default: usize,
        named: bool,
    ) -> Result<Option<Picked>> {
        loop {
            let Some(answer) = self.ask(&format!("{question} [{}]", default + 1))? else {
                return Ok(None);
            };
            match answer.parse::<usize>() {
                _ if answer.is_empty() => return Ok(Some(Picked::Row(default))),
                Ok(i) if (1..=n).contains(&i) => return Ok(Some(Picked::Row(i - 1))),
                Err(_) if named => return Ok(Some(Picked::Named(answer))),
                _ => self.say(&format!("Answer a number from 1 to {n}."))?,
            }
        }
    }
}

/// What [`Lines::pick`] got.
enum Picked {
    Row(usize),
    Named(String),
}

/// `teer setup`: say what is found of git and gh, ask for the agent and its
/// fast model, test the model, and save the choice to the config at `path`.
/// Whether the choice was saved; input that ends leaves the rest as it is.
pub async fn run(
    path: &Path,
    nvim: &crate::nvim::Places,
    input: &mut dyn BufRead,
    out: &mut dyn Write,
) -> Result<bool> {
    let cfg = Config::load(path)?;
    let mut io = Lines { input, out };
    io.say("teer setup\n\nChecks")?;
    for t in tools().await {
        let found = match &t.found {
            Found::Ready(s) => s.clone(),
            Found::Broken(s) | Found::Missing(s) => format!("{s}!"),
        };
        io.say(&format!(
            "  {:<4} {}: {}",
            t.name,
            sanitize(&found),
            sanitize(&t.about)
        ))?;
    }

    io.say("\nWhat prepares your reviews? teer asks an agent to describe every change.")?;
    let installed = detect();
    let now = cfg.provider.map(|_| Preset::of(&cfg));
    for (i, p) in PRESETS.iter().enumerate() {
        let found = if installed[i] {
            "installed"
        } else {
            "not installed"
        };
        let now = if now == Some(i) { ", now" } else { "" };
        io.say(&format!(
            "  {}  {:<12} {} ({found}{now})",
            i + 1,
            p.name,
            p.about()
        ))?;
    }
    // The one set now, else the first one that is installed.
    let default = now.unwrap_or_else(|| installed.iter().position(|f| *f).unwrap_or(0));
    let Some(Picked::Row(preset)) = io.pick("Agent", PRESETS.len(), default, false)? else {
        return Ok(false);
    };
    let preset = PRESETS[preset];

    io.say("\nThe fast model: it describes every change.")?;
    let mut names = match models(preset.provider, preset.suggest).await {
        Ok(names) => names,
        Err(e) => {
            io.say(&format!(
                "  can't list the models: {}",
                sanitize(&format!("{e:#}"))
            ))?;
            Vec::new()
        }
    };
    names.push("default".into());
    let current = (cfg.provider == Some(preset.provider))
        .then(|| cfg.prepare_model.clone())
        .flatten();
    for (i, n) in names.iter().enumerate() {
        let note = if n == "default" {
            format!(" ({}'s own model)", preset.provider.title())
        } else if current.as_deref() == Some(n.as_str()) {
            " (now)".into()
        } else if n == preset.suggest {
            " (suggested)".into()
        } else {
            String::new()
        };
        io.say(&format!("  {}  {}{note}", i + 1, sanitize(n)))?;
    }
    let default = (current.as_ref())
        .and_then(|c| names.iter().position(|n| n == c))
        .unwrap_or(0);
    let question = "Fast model, a number or a model's name";
    let fast = loop {
        let fast = match io.pick(question, names.len(), default, true)? {
            None => return Ok(false),
            Some(Picked::Row(i)) => names[i].clone(),
            Some(Picked::Named(name)) => name,
        };
        let choice = Choice {
            provider: preset.provider,
            fast: fast.clone(),
        };
        match choice.apply(&cfg).prepare_model() {
            Ok(_) => break fast,
            Err(e) => io.say(&format!("{e:#}"))?,
        }
    };
    let choice = Choice {
        provider: preset.provider,
        fast,
    };

    match io.yes("\nAsk the model for a test answer now?", true)? {
        None => return Ok(false),
        Some(false) => {}
        Some(true) => {
            io.say("  asking…")?;
            match test_answer(choice.apply(&cfg)).await {
                Ok(took) => io.say(&format!("  it answered in {:.1}s", took.as_secs_f64()))?,
                Err(why) => {
                    io.say(&format!("  no answer: {}", sanitize(&why)))?;
                    if io.yes("Save the choice anyway?", false)? != Some(true) {
                        return Ok(false);
                    }
                }
            }
        }
    }
    save(path, &cfg, &choice)?;

    // pi loads an extension to take a message; the other agents need none.
    let dirs = crate::send::Dirs::from_env();
    if crate::send::pi::state(&dirs) == crate::send::PiState::NoExtension {
        io.say(
            "\npi has no teer extension: with it, teer can send your comments to a pi session.",
        )?;
        if io.yes("Add the extension to pi?", true)? == Some(true) {
            match crate::send::pi::install(&dirs) {
                Ok(file) => io.say(&format!("  added {}", file.display()))?,
                Err(why) => io.say(&format!("  failed: {}", sanitize(&why)))?,
            }
        }
    }

    neovim(&mut io, nvim)?;
    Ok(true)
}

/// The Neovim step of `teer setup`: write the plugin to the folder teer
/// owns, and add it to Neovim in the way that fits (see [`crate::nvim`]).
/// It asks before it writes, and it never changes a file that is there.
fn neovim(io: &mut Lines, places: &crate::nvim::Places) -> Result<()> {
    use crate::nvim::{Way, add, manual_lines, way};
    io.say("\nNeovim is the review screen of teer.")?;
    let way = way(places);
    let plugin = places.plugin.display();
    let question = match &way {
        Way::Has(at) => {
            // Its own entry may name another folder (a checkout): the
            // files are written only when it is asked for.
            io.say(&format!(
                "  {} is there: teer does not change it.",
                at.display()
            ))?;
            format!("Write the plugin of this teer to {plugin}?")
        }
        Way::Lazy(file) => {
            io.say(&format!(
                "  lazy.nvim reads {}: teer adds one file there, {}.",
                file.parent().unwrap_or(file).display(),
                file.file_name().unwrap_or_default().to_string_lossy()
            ))?;
            "Add teer to Neovim?".to_string()
        }
        Way::Pack(link) => {
            io.say(&format!(
                "  teer adds a link in Neovim's package folder: {}.",
                link.display()
            ))?;
            "Add teer to Neovim?".to_string()
        }
        Way::Manual => {
            io.say("  teer can't tell where your lazy.nvim reads its plugins: it changes no file of Neovim.")?;
            format!("Write the plugin to {plugin}?")
        }
    };
    let default = !matches!(way, Way::Has(_));
    if io.yes(&question, default)? != Some(true) {
        return Ok(());
    }
    match add(places, &way) {
        Ok(wrote) => {
            io.say(&format!("  wrote the plugin to {plugin}"))?;
            match (&way, wrote) {
                (_, Some(file)) => {
                    io.say(&format!("  added {}", file.display()))?;
                    if matches!(way, Way::Lazy(_)) {
                        io.say("  it sets no key map: the file says how to add them.")?;
                    }
                    io.say("  start Neovim again, then run :Teer in a repository.")?;
                }
                (Way::Manual, None) => {
                    io.say("  add this to the plugins of lazy.nvim:")?;
                    io.say(&format!("    {}", manual_lines(places)))?;
                }
                (_, None) => {
                    io.say("  to use it, the entry that is there must name this folder:")?;
                    io.say(&format!("    {}", manual_lines(places)))?;
                }
            }
        }
        Err(why) => io.say(&format!("  failed: {}", sanitize(&why)))?,
    }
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
            "# mine\nconcurrency = 2\nprepare_effort = \"minimal\"\n\n[prepare]\nwhen = \"open\"\n",
        )
        .unwrap();
        let cfg = Config::load(&path).unwrap();
        let choice = Choice {
            provider: Provider::Claude,
            fast: "vendor/small:free".into(),
        };
        save(&path, &cfg, &choice).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.starts_with("# mine\nconcurrency = 2\n"), "{text}");
        // Claude Code has no `minimal`: back to the default.
        assert!(!text.contains("prepare_effort"), "{text}");
        let saved = Config::load(&path).unwrap();
        assert_eq!(saved.provider, Some(Provider::Claude));
        assert_eq!(
            saved.prepare_model().unwrap().model.as_deref(),
            Some("vendor/small:free")
        );
        assert_eq!(saved.concurrency, 2);
        assert_eq!(saved.prepare.when, crate::config::PrepareWhen::Open);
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

    /// The Neovim step with `answers` typed in; what it said.
    fn neovim_step(places: &crate::nvim::Places, answers: &str) -> String {
        let (mut input, mut out) = (answers.as_bytes(), Vec::new());
        let mut io = Lines {
            input: &mut input,
            out: &mut out,
        };
        neovim(&mut io, places).unwrap();
        String::from_utf8(out).unwrap()
    }

    #[test]
    fn the_neovim_step_asks_first_and_leaves_an_entry_that_is_there() {
        let tmp = tempfile::tempdir().unwrap();
        let places = crate::nvim::Places {
            config: tmp.path().join("config/nvim"),
            data: tmp.path().join("data/nvim"),
            plugin: tmp.path().join("teer/nvim"),
            home: None,
        };
        // No: nothing is written.
        let said = neovim_step(&places, "n\n");
        assert!(said.contains("Add teer to Neovim? [Y/n]"), "{said}");
        assert!(!places.plugin.exists() && !places.data.exists());
        // The input ends: nothing is written either.
        neovim_step(&places, "");
        assert!(!places.plugin.exists());
        // Yes, with no lazy.nvim: the files and the link.
        let said = neovim_step(&places, "\n");
        assert!(said.contains("start Neovim again"), "{said}");
        assert!(places.pack_link().join("lua/teer/init.lua").exists());

        // An entry of the user's own: asked with "no" first, never changed.
        let own = crate::nvim::Places {
            config: tmp.path().join("own/nvim"),
            plugin: tmp.path().join("own/teer/nvim"),
            ..places.clone()
        };
        std::fs::create_dir_all(own.lazy_file().parent().unwrap()).unwrap();
        std::fs::write(own.lazy_file(), "mine").unwrap();
        let said = neovim_step(&own, "\n");
        assert!(said.contains("teer does not change it"), "{said}");
        assert!(said.contains("[y/N]"), "{said}");
        assert!(!own.plugin.exists());
        let said = neovim_step(&own, "y\n");
        assert!(said.contains("must name this folder"), "{said}");
        assert!(own.plugin.join("plugin/teer.lua").exists());
        assert_eq!(std::fs::read_to_string(own.lazy_file()).unwrap(), "mine");
    }

    #[test]
    fn the_preset_of_a_config() {
        let mut cfg = Config::default();
        assert_eq!(PRESETS[Preset::of(&cfg)].name, "Claude Code");
        cfg.provider = Some(Provider::Codex);
        assert_eq!(PRESETS[Preset::of(&cfg)].name, "Codex");
    }
}
