//! `~/.config/teer/config.toml`.
//!
//! ```toml
//! theme = "dark"            # dark | light | mono
//! concurrency = 4           # agent requests in flight
//! languages = ["rust", "python", "typescript", "javascript", "php", "go"]
//! large_review = 150        # above this many units, prepare lazily per file
//! dive_web = true           # a question about a unit may search the web (asks once per session)
//! provider = "claude"       # claude | codex; `teer setup` picks it (asked on first start)
//! prepare_model = "haiku"   # fast model that describes units; "default" = the CLI's own
//! prepare_effort = "low"    # low | medium | high | xhigh | max | default
//! auto_accept = "no_behavior_change"  # accept units with no behavior change for you (za shows them) | none
//! timeoutlen = 1000         # milliseconds a key prefix (g, ], [, z, space) waits for the next key
//!
//! [fix_loop]                # after `<space>M` sent the flagged units to an agent session
//! quiet_seconds = 5         # re-run once the files changed and then stayed the same this long
//!
//! [flow]                    # the fix rounds (`<space>M`)
//! max_rounds = 3            # fix rounds before teer sends the agent nothing more
//!
//! [propose]                 # proposed changes
//! auto = true               # ask for one when a unit is flagged or has a note; false: only `<space>e` asks
//!
//! [prepare]                 # the model part of preparing an inbox item (`teer server`)
//! when = "quiet"            # quiet: once the change stayed the same for fix_loop.quiet_seconds | open: when you open the item
//!
//! [loop]                    # the loop without a human (`teer server`)
//! auto = "critical"         # critical: a close-look finding goes back to the agent that stopped | off
//! max_rounds = 2            # rounds before the item comes to you, fixed or not
//! findings = "facts"        # facts: only what the code itself shows goes back | all: the model's high-risk statements too
//!
//! [keys]                    # action id = key or keys, in Neovim notation (see `crate::keymap`)
//! "decide.accept" = "a"
//! "move.down" = ["j", "<down>"]
//! ```

use std::collections::HashMap;
use std::path::Path;

use anyhow::{Context, Result};
use serde::Deserialize;

use crate::keymap::{KeySpec, Keymap};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum Theme {
    #[default]
    Dark,
    Light,
    Mono,
}

/// Which units teer accepts for the reviewer before the review opens.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum AutoAccept {
    /// None: every unit waits for the reviewer.
    None,
    /// Units with no behavior change (formatting, comments, renames).
    #[default]
    NoBehaviorChange,
}

/// What prepares the reviews: a coding agent's headless mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum Provider {
    /// `claude -p` (Claude Code).
    #[default]
    Claude,
    /// `codex exec` (Codex).
    Codex,
}

impl Provider {
    /// The config value, also the agent name saved with a review.
    pub fn name(self) -> &'static str {
        match self {
            Provider::Claude => "claude",
            Provider::Codex => "codex",
        }
    }

    /// The CLI's name in words.
    pub fn title(self) -> &'static str {
        match self {
            Provider::Claude => "Claude Code",
            Provider::Codex => "Codex",
        }
    }

    /// The program run headless.
    pub fn program(self) -> &'static str {
        match self {
            Provider::Claude => crate::agent::commands::CLAUDE_BIN,
            Provider::Codex => crate::agent::commands::CODEX_BIN,
        }
    }
}

/// `[fix_loop]`: how teer waits for the changes to notes it sent to an
/// agent session (`<space>M`), watching the working tree.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default)]
pub struct FixLoop {
    /// Seconds the files must stay the same, after they changed, before
    /// teer re-runs the review on its own. Fractions work.
    pub quiet_seconds: f64,
}

/// `[flow]`: the fix rounds (`<space>M`).
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default)]
pub struct FlowConfig {
    /// Most fix rounds: after this many, teer sends the agent nothing
    /// more on its own word, and what is left is the reviewer's.
    pub max_rounds: u32,
}

/// `[propose]`: the changes the agent proposes.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default)]
pub struct ProposeConfig {
    /// Ask for a proposed change when a unit is flagged or has a note
    /// (see `App::propose_reached`); `false`: only
    /// `<space>e` asks.
    pub auto: bool,
}

/// When the model part of preparing an inbox item runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum PrepareWhen {
    /// Once the change stayed the same for `fix_loop.quiet_seconds`.
    #[default]
    Quiet,
    /// Only when the item is opened.
    Open,
}

/// `[prepare]`: the model part of preparing an inbox item (the split into
/// units and the levels need no model and run at once).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Default)]
#[serde(default)]
pub struct PrepareConfig {
    pub when: PrepareWhen,
}

/// What the loop without a human sends back to the agent by itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum LoopAuto {
    /// A close-look finding that points to its lines.
    #[default]
    Critical,
    /// Nothing: every finding waits for the reviewer.
    Off,
}

/// Which findings the loop without a human acts on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum LoopFindings {
    /// Facts from the code: a level reason or a security fact.
    #[default]
    Facts,
    /// Also what the model said with high risk.
    All,
}

/// `[loop]`: the loop without a human. The agent that stopped fixes what
/// teer finds before the item comes to the reviewer.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct LoopConfig {
    pub auto: LoopAuto,
    /// Most rounds: after this many the item comes to the reviewer, fixed
    /// or not.
    pub max_rounds: u32,
    pub findings: LoopFindings,
}

impl Default for LoopConfig {
    fn default() -> Self {
        LoopConfig {
            auto: LoopAuto::Critical,
            max_rounds: 2,
            findings: LoopFindings::Facts,
        }
    }
}

impl Default for ProposeConfig {
    fn default() -> Self {
        ProposeConfig { auto: true }
    }
}

impl Default for FlowConfig {
    fn default() -> Self {
        FlowConfig { max_rounds: 3 }
    }
}

impl Default for FixLoop {
    fn default() -> Self {
        FixLoop { quiet_seconds: 5.0 }
    }
}

impl FixLoop {
    /// `quiet_seconds` as a duration; a negative or unreadable one is none.
    pub fn quiet(&self) -> std::time::Duration {
        let s = self.quiet_seconds;
        std::time::Duration::from_secs_f64(if s.is_finite() {
            s.clamp(0.0, 86_400.0)
        } else {
            0.0
        })
    }
}

/// What a model is used for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    /// Describes units: fast and cheap (`prepare_model`).
    Fast,
    /// Questions about a unit, Ask, commit messages: the CLI's own default
    /// model.
    Deep,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct Config {
    pub theme: Theme,
    pub concurrency: usize,
    pub languages: Option<Vec<String>>,
    pub large_review: usize,
    /// Whether the questions about a unit that can use web search may do so.
    pub dive_web: bool,
    /// What prepares reviews. `None` until `teer setup` ran, which teer
    /// offers on the first start in a terminal.
    pub provider: Option<Provider>,
    /// The model that describes units: an alias such as `haiku`, or a full
    /// model name; `default` leaves the CLI's own. Unset: the provider's
    /// fast default ([`Config::model`]).
    pub prepare_model: Option<String>,
    /// The effort for describing units; `default` leaves the provider's own.
    pub prepare_effort: Option<String>,
    /// Which units are accepted for the reviewer (`za` shows them in the list).
    pub auto_accept: AutoAccept,
    /// The command `e` opens a unit with, and commit messages and review
    /// text are edited in: `{file}` and `{line}` are filled in.
    pub editor: String,
    /// Milliseconds a key prefix waits for the next key (Neovim's name).
    pub timeoutlen: u64,
    /// Waiting for the changes to sent notes.
    pub fix_loop: FixLoop,
    /// The review, fix, review loop.
    pub flow: FlowConfig,
    /// Proposed changes.
    pub propose: ProposeConfig,
    /// When the model part of preparing an inbox item runs.
    pub prepare: PrepareConfig,
    /// The loop without a human (`[loop]`).
    #[serde(rename = "loop")]
    pub auto_loop: LoopConfig,
    /// Action id to its keys (see [`crate::keymap`]).
    pub keys: HashMap<String, KeySpec>,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            theme: Theme::Dark,
            concurrency: 4,
            languages: None,
            large_review: 150,
            dive_web: true,
            provider: None,
            prepare_model: None,
            prepare_effort: None,
            auto_accept: AutoAccept::NoBehaviorChange,
            editor: crate::editor::DEFAULT.into(),
            timeoutlen: 1000,
            fix_loop: FixLoop::default(),
            flow: FlowConfig::default(),
            propose: ProposeConfig::default(),
            prepare: PrepareConfig::default(),
            auto_loop: LoopConfig::default(),
            keys: HashMap::new(),
        }
    }
}

impl Config {
    pub fn load(path: &Path) -> Result<Config> {
        match std::fs::read_to_string(path) {
            Ok(s) => {
                toml::from_str(&s).with_context(|| format!("invalid config at {}", path.display()))
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Config::default()),
            Err(e) => Err(e).with_context(|| format!("can't read {}", path.display())),
        }
    }

    /// `NO_COLOR` set and not empty (no-color.org) means the mono theme:
    /// the terminal library drops every colour then anyway, and mono marks
    /// with bold, dim and underline instead, so accepted rows still fade.
    pub fn with_no_color(mut self, no_color: Option<&std::ffi::OsStr>) -> Config {
        if no_color.is_some_and(|v| !v.is_empty()) {
            self.theme = Theme::Mono;
        }
        self
    }

    pub fn editor(&self) -> Result<crate::editor::Editor> {
        crate::editor::Editor::parse(&self.editor)
    }

    /// The keymap with `[keys]` applied, and warnings for the user.
    pub fn keymap(&self) -> Result<(Keymap, Vec<String>)> {
        Keymap::new(&self.keys, self.timeoutlen)
    }

    /// The provider: the configured one, else Claude Code, which was the
    /// only one before there was a choice.
    pub fn provider(&self) -> Provider {
        self.provider.unwrap_or_default()
    }

    /// `prepare_model` and `prepare_effort`, checked (see [`Self::model`]).
    pub fn prepare_model(&self) -> Result<crate::agent::PrepareModel> {
        self.model(Role::Fast)
    }

    /// The model and effort for `role`, the provider's default where unset,
    /// checked: `default` (or empty) means none given, which the CLI fills
    /// in; a model name is letters, digits and `.-_[]/:`; an effort one of
    /// the provider's levels.
    pub fn model(&self, role: Role) -> Result<crate::agent::PrepareModel> {
        let p = self.provider();
        let default = match p {
            Provider::Claude => "haiku",
            Provider::Codex => "default",
        };
        let m = model_flags(
            p,
            self.prepare_model.as_deref().unwrap_or(default),
            self.prepare_effort.as_deref().unwrap_or("low"),
            "prepare",
        )?;
        Ok(if role == Role::Deep {
            // The CLI's own default, as the user runs it.
            crate::agent::PrepareModel::default()
        } else {
            m
        })
    }

    /// The model for `role` in words, for the screens: `haiku`, or
    /// `Claude Code's default model` when the CLI picks.
    pub fn model_label(&self, role: Role) -> String {
        let p = self.provider();
        match self.model(role).ok().and_then(|m| m.model) {
            Some(m) => crate::util::sanitize(&m),
            None => format!("{}'s default model", p.title()),
        }
    }
}

/// The effort levels each provider takes.
fn efforts(p: Provider) -> &'static [&'static str] {
    match p {
        Provider::Claude => &["low", "medium", "high", "xhigh", "max"],
        Provider::Codex => &["minimal", "low", "medium", "high", "xhigh", "max"],
    }
}

fn model_flags(
    p: Provider,
    model: &str,
    effort: &str,
    name: &str,
) -> Result<crate::agent::PrepareModel> {
    let unset = |s: &str| {
        let s = s.trim();
        (!(s.is_empty() || s.eq_ignore_ascii_case("default"))).then(|| s.to_string())
    };
    let model = unset(model);
    if let Some(m) = &model {
        let ok = !m.starts_with('-')
            && m.chars()
                .all(|c| c.is_ascii_alphanumeric() || "._-[]/:".contains(c));
        if !ok {
            anyhow::bail!("invalid {name}_model '{m}' in config");
        }
    }
    let effort = unset(effort).map(|e| e.to_ascii_lowercase());
    let levels = efforts(p);
    if let Some(e) = &effort
        && !levels.contains(&e.as_str())
    {
        anyhow::bail!(
            "invalid {name}_effort '{e}' in config for {} ({} or default)",
            p.name(),
            levels.join(", ")
        );
    }
    Ok(crate::agent::PrepareModel { model, effort })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_config_and_keys() {
        let c: Config = toml::from_str(
            "theme = \"mono\"\nconcurrency = 2\ntimeoutlen = 500\n[keys]\n\"decide.accept\" = \"<c-a>\"\n\"move.down\" = [\"j\", \"<c-n>\"]\nreject = \"y\"\n",
        )
        .unwrap();
        assert_eq!(c.theme, Theme::Mono);
        assert_eq!(c.timeoutlen, 500);
        let (km, warnings) = c.keymap().unwrap();
        assert_eq!(km.label(crate::keymap::Action::DecideAccept), "^a");
        assert_eq!(km.labels(crate::keymap::Action::MoveDown), "j/^n");
        assert_eq!(
            warnings,
            vec!["[keys]: unknown action 'reject', ignored".to_string()]
        );
    }

    #[test]
    fn prepare_model_defaults_to_haiku_low_and_is_checked() {
        let p = Config::default().prepare_model().unwrap();
        assert_eq!(
            (p.model.as_deref(), p.effort.as_deref()),
            (Some("haiku"), Some("low"))
        );
        let c: Config =
            toml::from_str("prepare_model = \"claude-sonnet-5-5\"\nprepare_effort = \"High\"\n")
                .unwrap();
        let p = c.prepare_model().unwrap();
        assert_eq!(
            (p.model.as_deref(), p.effort.as_deref()),
            (Some("claude-sonnet-5-5"), Some("high"))
        );
        let c: Config =
            toml::from_str("prepare_model = \"default\"\nprepare_effort = \"\"\n").unwrap();
        assert_eq!(
            c.prepare_model().unwrap(),
            crate::agent::PrepareModel::default()
        );
        for bad in [
            "prepare_model = \"--dangerously-skip-permissions\"",
            "prepare_model = \"haiku; rm -rf /\"",
            "prepare_effort = \"turbo\"",
        ] {
            let c: Config = toml::from_str(bad).unwrap();
            assert!(c.prepare_model().is_err(), "{bad}");
        }
    }

    #[test]
    fn models_default_per_provider_and_deep_questions_follow_it() {
        let m = |c: &Config, r| {
            let m = c.model(r).unwrap();
            (m.model, m.effort)
        };
        let s = |v: &str| Some(v.to_string());
        let claude = Config::default();
        assert_eq!(m(&claude, Role::Fast), (s("haiku"), s("low")));
        // The Flagged questions keep the CLI's own model.
        assert_eq!(m(&claude, Role::Deep), (None, None));
        let codex: Config = toml::from_str("provider = \"codex\"\n").unwrap();
        assert_eq!(m(&codex, Role::Fast), (None, s("low")));
    }

    #[test]
    fn settings_of_an_older_teer_are_ignored() {
        let c: Config = toml::from_str(
            "mode = \"security\"\nsecond_opinion = true\nsecond_model = \"sonnet\"\nsecond_effort = \"low\"\nbehavior_timeout = 120\nprepare_model = \"haiku\"\n",
        )
        .unwrap();
        assert_eq!(c.prepare_model.as_deref(), Some("haiku"));
        assert!(c.prepare_model().is_ok());
    }

    #[test]
    fn efforts_are_checked_against_the_providers_levels() {
        let bad = |t: &str| {
            toml::from_str::<Config>(t)
                .unwrap()
                .prepare_model()
                .is_err()
        };
        assert!(
            bad("prepare_effort = \"minimal\"\n"),
            "Claude Code has no minimal"
        );
        assert!(!bad("provider = \"codex\"\nprepare_effort = \"minimal\"\n"));
        assert!(bad("provider = \"codex\"\nprepare_effort = \"ultra\"\n"));
        assert!(toml::from_str::<Config>("provider = \"gemini\"\n").is_err());
    }

    /// A config from when teer spoke to a model API itself: the provider
    /// is refused with the ones there are; an `[api]` table alone is not
    /// read.
    #[test]
    fn a_model_api_provider_is_refused_with_the_ones_there_are() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        std::fs::write(
            &path,
            "provider = \"api\"\n[api]\nformat = \"openai\"\nkey_env = \"OPENAI_API_KEY\"\n",
        )
        .unwrap();
        let err = format!("{:#}", Config::load(&path).unwrap_err());
        assert!(err.contains("invalid config at"), "{err}");
        assert!(
            err.contains("unknown variant `api`, expected `claude` or `codex`"),
            "{err}"
        );
        std::fs::write(&path, "provider = \"codex\"\n[api]\nformat = \"openai\"\n").unwrap();
        assert_eq!(Config::load(&path).unwrap().provider, Some(Provider::Codex));
    }

    #[test]
    fn auto_accept_defaults_to_no_behavior_change_and_can_be_off() {
        assert_eq!(Config::default().auto_accept, AutoAccept::NoBehaviorChange);
        let c: Config = toml::from_str("theme = \"dark\"\n").unwrap();
        assert_eq!(c.auto_accept, AutoAccept::NoBehaviorChange);
        let c: Config = toml::from_str("auto_accept = \"none\"\n").unwrap();
        assert_eq!(c.auto_accept, AutoAccept::None);
        let c: Config = toml::from_str("auto_accept = \"no_behavior_change\"\n").unwrap();
        assert_eq!(c.auto_accept, AutoAccept::NoBehaviorChange);
        assert!(toml::from_str::<Config>("auto_accept = \"all\"\n").is_err());
    }

    #[test]
    fn dive_web_defaults_on_and_can_be_disabled() {
        assert!(Config::default().dive_web);
        let c: Config = toml::from_str("dive_web = false\n").unwrap();
        assert!(!c.dive_web);
        let c: Config = toml::from_str("theme = \"dark\"\n").unwrap();
        assert!(c.dive_web);
    }

    #[test]
    fn no_color_means_mono() {
        use std::ffi::OsStr;
        let dark = || toml::from_str::<Config>("theme = \"dark\"\n").unwrap();
        assert_eq!(
            dark().with_no_color(Some(OsStr::new("1"))).theme,
            Theme::Mono
        );
        assert_eq!(
            dark().with_no_color(Some(OsStr::new(""))).theme,
            Theme::Dark
        );
        assert_eq!(dark().with_no_color(None).theme, Theme::Dark);
    }

    #[test]
    fn a_change_is_proposed_by_itself_unless_turned_off() {
        assert!(Config::default().propose.auto);
        let c: Config = toml::from_str("[propose]\nauto = false\n").unwrap();
        assert!(!c.propose.auto);
    }

    #[test]
    fn prepare_runs_when_quiet_and_the_loop_sends_critical_twice_unless_set() {
        let c = Config::default();
        assert_eq!(c.prepare.when, PrepareWhen::Quiet);
        assert_eq!(
            (c.auto_loop.auto, c.auto_loop.max_rounds),
            (LoopAuto::Critical, 2)
        );
        let c: Config =
            toml::from_str("[prepare]\nwhen = \"open\"\n[loop]\nauto = \"off\"\nmax_rounds = 1\n")
                .unwrap();
        assert_eq!(c.prepare.when, PrepareWhen::Open);
        assert_eq!(
            (c.auto_loop.auto, c.auto_loop.max_rounds),
            (LoopAuto::Off, 1)
        );
        assert!(toml::from_str::<Config>("[prepare]\nwhen = \"never\"\n").is_err());
    }

    #[test]
    fn the_fix_loop_waits_five_quiet_seconds_unless_set() {
        use std::time::Duration;
        assert_eq!(Config::default().fix_loop.quiet(), Duration::from_secs(5));
        let c: Config = toml::from_str("[fix_loop]\nquiet_seconds = 2\n").unwrap();
        assert_eq!(c.fix_loop.quiet(), Duration::from_secs(2));
        let c: Config = toml::from_str("[fix_loop]\nquiet_seconds = 0.25\n").unwrap();
        assert_eq!(c.fix_loop.quiet(), Duration::from_millis(250));
        let c: Config = toml::from_str("[fix_loop]\nquiet_seconds = -3\n").unwrap();
        assert_eq!(c.fix_loop.quiet(), Duration::ZERO);
    }
}
