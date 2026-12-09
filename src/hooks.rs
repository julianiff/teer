//! The hook entries that make an agent run `teer notify` when it stops:
//! Claude Code's Stop hook (`~/.claude/settings.json`), the Codex notify
//! program (`~/.codex/config.toml`) and the pi extension
//! (`teer-inbox.ts`, installed by [`crate::send::pi`]). `teer setup` shows
//! them first and writes them when the user agrees.
//!
//! Each entry is merged into the agent's own file: every other setting
//! stays, teer's entry is there at most once, the file is replaced in one
//! step, and a `<file>.teer-backup` copy is made before the first change.
//! A file teer can't read as what it should be is never written.

use std::ffi::{OsStr, OsString};
use std::io::Write;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, anyhow, bail};
use serde::de::{self, MapAccess, SeqAccess, Visitor};
use serde::ser::SerializeMap;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use toml_edit::{Array, DocumentMut, Item, value};

use crate::send::{Dirs, PiState};

/// What is found of a hook on this machine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum State {
    /// teer's entry is in the file.
    Installed,
    /// The agent is there, the entry is not.
    NotInstalled,
    /// The agent is not on this machine.
    NotFound,
    /// The file can't take the entry as it is, and why: teer leaves it.
    Conflict(String),
}

impl State {
    /// The state in a word or two, for a list.
    pub fn label(&self) -> &'static str {
        match self {
            State::Installed => "installed",
            State::NotInstalled => "not installed",
            State::NotFound => "not found",
            State::Conflict(_) => "conflict",
        }
    }
}

/// One entry in an agent's own config.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hook {
    /// `claude`, `codex` or `pi` ([`crate::notify::AGENTS`]).
    pub agent: &'static str,
    /// The file the entry goes into.
    pub file: PathBuf,
    /// The entry as it is written, to show before it is.
    pub text: String,
    pub state: State,
}

impl Hook {
    /// The agent's name as it is shown.
    pub fn title(&self) -> &'static str {
        match self.agent {
            "claude" => "Claude Code",
            "codex" => "Codex",
            _ => "pi",
        }
    }

    /// What is there and what would be written: the file, then the text.
    pub fn detail(&self) -> String {
        let file = self.file.display();
        let text = indent(&self.text);
        match &self.state {
            State::Installed => format!("in {file}:\n{text}"),
            State::NotInstalled => format!("add to {file}:\n{text}"),
            State::NotFound => format!("{} is not on this machine", self.title()),
            State::Conflict(why) => format!("{why}\nto add by hand, in {file}:\n{text}"),
        }
    }
}

fn indent(text: &str) -> String {
    text.lines()
        .map(|l| format!("  {l}"))
        .collect::<Vec<_>>()
        .join("\n")
}

/// Where the agents are looked for, and the `teer` their hooks run. Tests
/// make their own.
#[derive(Debug, Clone)]
pub struct Places {
    pub dirs: Dirs,
    /// The `pi` program.
    pub pi: OsString,
    /// `teer` as a hook runs it: the name, or a path.
    pub teer: String,
}

impl Places {
    /// The agents' folders ([`Dirs::from_env`]) and `teer` by its name when
    /// it is on PATH, else the path of the teer that runs now.
    pub fn from_env() -> Places {
        let on_path = crate::send::find_program(OsStr::new("teer")).is_some();
        let teer = match std::env::current_exe() {
            Ok(exe) if !on_path => exe.to_string_lossy().into_owned(),
            _ => "teer".into(),
        };
        Places {
            dirs: Dirs::from_env(),
            pi: crate::send::pi::program(),
            teer,
        }
    }
}

/// The hook of each agent, with what is found of it on this machine.
/// Nothing is written.
pub fn hooks() -> Vec<Hook> {
    hooks_in(&Places::from_env())
}

/// [`hooks`], looked for in `places`.
pub fn hooks_in(places: &Places) -> Vec<Hook> {
    vec![claude(places), codex(places), pi(places)]
}

/// What `teer setup` shows before it writes: each hook's state, file and
/// text.
pub fn show(hooks: &[Hook]) -> String {
    hooks
        .iter()
        .map(|h| {
            format!(
                "{}: {}\n{}\n",
                h.title(),
                h.state.label(),
                indent(&h.detail())
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Write the entries of `hooks` that are not installed, keeping the rest of
/// each file. The files written; one that has the entry already is not.
pub fn install(hooks: &[Hook]) -> Result<Vec<PathBuf>> {
    each(hooks, State::NotInstalled, |h| match h.agent {
        "claude" => install_claude(h),
        "codex" => install_codex(h),
        _ => install_pi(h),
    })
}

/// Take teer's entry out of the files of `hooks` that are installed,
/// keeping the rest of each file. The files changed.
pub fn remove(hooks: &[Hook]) -> Result<Vec<PathBuf>> {
    each(hooks, State::Installed, |h| match h.agent {
        "claude" => remove_claude(h),
        "codex" => remove_codex(h),
        _ => remove_pi(h),
    })
}

/// Run `change` on each of `hooks` in state `state`: the files of those it
/// says it changed.
fn each(
    hooks: &[Hook],
    state: State,
    change: impl Fn(&Hook) -> Result<bool>,
) -> Result<Vec<PathBuf>> {
    let mut files = Vec::new();
    for h in hooks.iter().filter(|h| h.state == state) {
        if change(h).with_context(|| format!("{}'s hook", h.title()))? {
            files.push(h.file.clone());
        }
    }
    Ok(files)
}

// --------------------------------------------------------------- Claude Code

/// What every Stop hook of teer's has after the program.
const CLAUDE_ARGS: &str = " notify --agent claude";

fn claude(places: &Places) -> Hook {
    let file = places.dirs.claude.join("settings.json");
    let command = format!("{}{CLAUDE_ARGS} --wait 20", shell_word(&places.teer));
    // Written out, since the keys keep this order.
    let text = format!(
        r#"{{
  "hooks": {{
    "Stop": [
      {{
        "hooks": [
          {{
            "type": "command",
            "command": {},
            "timeout": 30
          }}
        ]
      }}
    ]
  }}
}}"#,
        Json::String(command)
    );
    let state = match read_settings(&file) {
        Ok(None) if !places.dirs.claude.is_dir() => State::NotFound,
        Ok(None) => State::NotInstalled,
        Ok(Some((doc, _))) => match stop_groups(&doc) {
            Ok(groups) if has_teers(groups) => State::Installed,
            Ok(_) => State::NotInstalled,
            Err(e) => State::Conflict(format!("{}: {e}; teer does not change it", file.display())),
        },
        Err(e) => State::Conflict(e),
    };
    Hook {
        agent: "claude",
        file,
        text,
        state,
    }
}

/// `s` as one word of a shell command.
fn shell_word(s: &str) -> String {
    if !s.is_empty()
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || "/._-".contains(c))
    {
        return s.into();
    }
    format!("'{}'", s.replace('\'', r"'\''"))
}

/// Is `program` a `teer`, by its name or by a path to it?
fn is_teer(program: &str) -> bool {
    Path::new(program).file_name() == Some(OsStr::new("teer"))
}

/// Is `command` a Stop hook teer wrote: a `teer`, then [`CLAUDE_ARGS`]?
fn is_teers_command(command: &str) -> bool {
    command.split_once(CLAUDE_ARGS).is_some_and(|(program, _)| {
        let program = program.trim().trim_matches(['\'', '"']);
        program == "teer" || program.starts_with('/') && is_teer(program)
    })
}

/// The settings in `file` and whether they end with a newline; `None` when
/// there is no file. An empty file is an empty object. A file that is not
/// JSON is an error that says so.
fn read_settings(file: &Path) -> Result<Option<(Json, bool)>, String> {
    let text = match std::fs::read_to_string(file) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(format!("can't read {}: {e}", file.display())),
    };
    if text.trim().is_empty() {
        return Ok(Some((Json::Object(Vec::new()), true)));
    }
    match serde_json::from_str(&text) {
        Ok(doc) => Ok(Some((doc, text.ends_with('\n')))),
        Err(e) => Err(format!(
            "{} is not valid JSON ({e}); teer does not change it",
            file.display()
        )),
    }
}

/// The groups of `hooks.Stop` in the settings `doc`; none when it has no
/// such key. An error when the settings are not laid out as Claude Code's.
fn stop_groups(doc: &Json) -> Result<&[Json], String> {
    let Json::Object(_) = doc else {
        return Err("the settings are not a JSON object".into());
    };
    let stop = match doc.get("hooks") {
        None => return Ok(&[]),
        Some(hooks @ Json::Object(_)) => hooks.get("Stop"),
        Some(_) => return Err("`hooks` is not an object".into()),
    };
    match stop {
        None => Ok(&[]),
        Some(Json::Array(groups)) => Ok(groups),
        Some(_) => Err("`hooks.Stop` is not a list".into()),
    }
}

/// Is the hook `h` of a Stop group one of teer's?
fn is_teers_hook(h: &Json) -> bool {
    matches!(h.get("command"), Some(Json::String(c)) if is_teers_command(c))
}

fn has_teers(groups: &[Json]) -> bool {
    groups.iter().any(
        |g| matches!(g.get("hooks"), Some(Json::Array(hooks)) if hooks.iter().any(is_teers_hook)),
    )
}

fn install_claude(h: &Hook) -> Result<bool> {
    let (mut doc, newline) = read_settings(&h.file)
        .map_err(|e| anyhow!(e))?
        .unwrap_or((Json::Object(Vec::new()), true));
    if has_teers(stop_groups(&doc).map_err(|e| anyhow!(e))?) {
        return Ok(false);
    }
    let entry: Json = serde_json::from_str(&h.text).context("the entry is not JSON")?;
    let groups = stop_groups(&entry).map_err(|e| anyhow!(e))?.to_vec();
    let hooks = doc.member("hooks", Json::Object(Vec::new()))?;
    let Json::Array(stop) = hooks.member("Stop", Json::Array(Vec::new()))? else {
        bail!("`hooks.Stop` is not a list");
    };
    stop.extend(groups);
    write_settings(&h.file, &doc, newline)?;
    Ok(true)
}

fn remove_claude(h: &Hook) -> Result<bool> {
    let Some((mut doc, newline)) = read_settings(&h.file).map_err(|e| anyhow!(e))? else {
        return Ok(false);
    };
    if !has_teers(stop_groups(&doc).map_err(|e| anyhow!(e))?) {
        return Ok(false);
    }
    let hooks = doc.member("hooks", Json::Object(Vec::new()))?;
    if let Json::Array(groups) = hooks.member("Stop", Json::Array(Vec::new()))? {
        // A group that held only teer's hook goes with it.
        groups.retain_mut(|group| match group.get_mut("hooks") {
            Some(Json::Array(list)) if list.iter().any(is_teers_hook) => {
                list.retain(|hook| !is_teers_hook(hook));
                !list.is_empty()
            }
            _ => true,
        });
    }
    hooks.drop_empty("Stop");
    doc.drop_empty("hooks");
    write_settings(&h.file, &doc, newline)?;
    Ok(true)
}

fn write_settings(file: &Path, doc: &Json, newline: bool) -> Result<()> {
    let mut text = serde_json::to_string_pretty(doc)?;
    if newline {
        text.push('\n');
    }
    write(file, &text)
}

/// JSON that keeps the order of an object's keys, so a settings file comes
/// back as it was but for teer's entry.
#[derive(Debug, Clone, PartialEq)]
enum Json {
    Null,
    Bool(bool),
    Number(serde_json::Number),
    String(String),
    Array(Vec<Json>),
    Object(Vec<(String, Json)>),
}

impl Json {
    fn get(&self, key: &str) -> Option<&Json> {
        match self {
            Json::Object(items) => items.iter().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }

    fn get_mut(&mut self, key: &str) -> Option<&mut Json> {
        match self {
            Json::Object(items) => items.iter_mut().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }

    /// The value of `key` in this object, put in as `empty` when it has
    /// none.
    fn member(&mut self, key: &str, empty: Json) -> Result<&mut Json> {
        let Json::Object(items) = self else {
            bail!("`{key}` has no JSON object to go into");
        };
        let at = match items.iter().position(|(k, _)| k == key) {
            Some(at) => at,
            None => {
                items.push((key.into(), empty));
                items.len() - 1
            }
        };
        Ok(&mut items[at].1)
    }

    /// Take `key` out of this object when its value is an empty list or
    /// object.
    fn drop_empty(&mut self, key: &str) {
        if let Json::Object(items) = self {
            items.retain(|(k, v)| {
                let empty = match v {
                    Json::Array(a) => a.is_empty(),
                    Json::Object(o) => o.is_empty(),
                    _ => false,
                };
                !(k == key && empty)
            });
        }
    }
}

impl std::fmt::Display for Json {
    /// On one line.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&serde_json::to_string(self).map_err(|_| std::fmt::Error)?)
    }
}

impl Serialize for Json {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        match self {
            Json::Null => s.serialize_unit(),
            Json::Bool(b) => s.serialize_bool(*b),
            Json::Number(n) => n.serialize(s),
            Json::String(t) => s.serialize_str(t),
            Json::Array(a) => s.collect_seq(a),
            Json::Object(items) => {
                let mut map = s.serialize_map(Some(items.len()))?;
                for (k, v) in items {
                    map.serialize_entry(k, v)?;
                }
                map.end()
            }
        }
    }
}

impl<'de> Deserialize<'de> for Json {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Json, D::Error> {
        struct Any;
        impl<'de> Visitor<'de> for Any {
            type Value = Json;

            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("a JSON value")
            }
            fn visit_unit<E>(self) -> Result<Json, E> {
                Ok(Json::Null)
            }
            fn visit_bool<E>(self, v: bool) -> Result<Json, E> {
                Ok(Json::Bool(v))
            }
            fn visit_i64<E>(self, v: i64) -> Result<Json, E> {
                Ok(Json::Number(v.into()))
            }
            fn visit_u64<E>(self, v: u64) -> Result<Json, E> {
                Ok(Json::Number(v.into()))
            }
            fn visit_f64<E: de::Error>(self, v: f64) -> Result<Json, E> {
                serde_json::Number::from_f64(v)
                    .map(Json::Number)
                    .ok_or_else(|| E::custom("not a JSON number"))
            }
            fn visit_str<E>(self, v: &str) -> Result<Json, E> {
                Ok(Json::String(v.into()))
            }
            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Json, A::Error> {
                let mut list = Vec::new();
                while let Some(v) = seq.next_element()? {
                    list.push(v);
                }
                Ok(Json::Array(list))
            }
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Json, A::Error> {
                let mut items = Vec::new();
                while let Some(item) = map.next_entry::<String, Json>()? {
                    items.push(item);
                }
                Ok(Json::Object(items))
            }
        }
        d.deserialize_any(Any)
    }
}

// --------------------------------------------------------------------- Codex

/// What Codex's notify program is given after `teer`.
const CODEX_ARGS: [&str; 3] = ["notify", "--agent", "codex"];

fn codex(places: &Places) -> Hook {
    let file = places.dirs.codex.join("config.toml");
    let mut entry = DocumentMut::new();
    let words = std::iter::once(places.teer.as_str()).chain(CODEX_ARGS);
    entry["notify"] = value(Array::from_iter(words));
    let state = match read_config(&file) {
        Ok(None) if !places.dirs.codex.is_dir() => State::NotFound,
        Ok(None) => State::NotInstalled,
        Ok(Some(doc)) => match doc.get("notify") {
            None => State::NotInstalled,
            Some(item) if is_teers_notify(item) => State::Installed,
            Some(item) => State::Conflict(format!(
                "{} has `notify = {}`; teer does not change it.\n\
                 Codex runs one notify program: call teer from yours.",
                file.display(),
                item.to_string().trim()
            )),
        },
        Err(e) => State::Conflict(e),
    };
    Hook {
        agent: "codex",
        file,
        text: entry.to_string().trim_end().to_string(),
        state,
    }
}

/// Is `item` the notify program teer wrote: a `teer`, then [`CODEX_ARGS`]?
fn is_teers_notify(item: &Item) -> bool {
    let Some(words) = item.as_array() else {
        return false;
    };
    let words: Vec<&str> = words.iter().filter_map(|w| w.as_str()).collect();
    matches!(words.split_first(), Some((program, rest)) if is_teer(program) && rest == CODEX_ARGS)
}

/// The config in `file`; `None` when there is no file. A file that is not
/// TOML is an error that says so.
fn read_config(file: &Path) -> Result<Option<DocumentMut>, String> {
    let text = match std::fs::read_to_string(file) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(format!("can't read {}: {e}", file.display())),
    };
    text.parse().map(Some).map_err(|_| {
        format!(
            "{} is not valid TOML; teer does not change it",
            file.display()
        )
    })
}

fn install_codex(h: &Hook) -> Result<bool> {
    let mut doc = read_config(&h.file)
        .map_err(|e| anyhow!(e))?
        .unwrap_or_default();
    match doc.get("notify") {
        Some(item) if is_teers_notify(item) => return Ok(false),
        Some(_) => bail!(
            "`notify` is set in {}; teer does not change it",
            h.file.display()
        ),
        None => {}
    }
    let entry: DocumentMut = h.text.parse().context("the entry is not TOML")?;
    doc["notify"] = entry["notify"].clone();
    write(&h.file, &doc.to_string())?;
    Ok(true)
}

fn remove_codex(h: &Hook) -> Result<bool> {
    let Some(mut doc) = read_config(&h.file).map_err(|e| anyhow!(e))? else {
        return Ok(false);
    };
    if !doc.get("notify").is_some_and(is_teers_notify) {
        return Ok(false);
    }
    doc.remove("notify");
    write(&h.file, &doc.to_string())?;
    Ok(true)
}

// ------------------------------------------------------------------------ pi

/// What marks an extension file as teer's, in any version.
const PI_MARKER: &str = "// teer-inbox v";

fn pi(places: &Places) -> Hook {
    let state = match crate::send::pi::state_of(&places.pi, &places.dirs) {
        PiState::NotFound => State::NotFound,
        PiState::NoExtension => State::NotInstalled,
        PiState::Ready => State::Installed,
    };
    Hook {
        agent: "pi",
        file: crate::send::pi::extension_path(&places.dirs),
        text: format!(
            "teer's pi extension, {} lines: each pi session listens for teer",
            crate::send::pi::EXTENSION.lines().count()
        ),
        state,
    }
}

/// Write the extension with [`crate::send::pi::install`], into the pi
/// folder its `file` is in (`<pi dir>/extensions/`).
fn install_pi(h: &Hook) -> Result<bool> {
    let pi = h
        .file
        .parent()
        .and_then(Path::parent)
        .context("the extension has no folder")?;
    let dirs = Dirs {
        pi: pi.to_path_buf(),
        ..Dirs::from_env()
    };
    crate::send::pi::install(&dirs).map_err(|e| anyhow!(e))?;
    Ok(true)
}

/// Delete the extension, when the file is still teer's.
fn remove_pi(h: &Hook) -> Result<bool> {
    let teers = std::fs::read_to_string(&h.file)
        .is_ok_and(|text| text.lines().any(|l| l.starts_with(PI_MARKER)));
    if !teers {
        return Ok(false);
    }
    std::fs::remove_file(&h.file).with_context(|| format!("can't delete {}", h.file.display()))?;
    Ok(true)
}

// ------------------------------------------------------------------- writing

/// Replace `file` with `text` in one step (a temp file beside it, then a
/// rename), after a `<file>.teer-backup` copy of what was there, made once.
/// A symlink stays one: what it points at is replaced.
fn write(file: &Path, text: &str) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let failed = || format!("can't write {}", file.display());
    let target = std::fs::canonicalize(file).unwrap_or_else(|_| file.to_path_buf());
    let dir = target.parent().with_context(failed)?;
    std::fs::create_dir_all(dir).with_context(|| format!("can't create {}", dir.display()))?;
    let mut mode = 0o644;
    if let Ok(meta) = std::fs::metadata(&target) {
        mode = meta.permissions().mode();
        let mut backup = file.as_os_str().to_owned();
        backup.push(".teer-backup");
        let backup = PathBuf::from(backup);
        if !backup.exists() {
            std::fs::copy(&target, &backup)
                .with_context(|| format!("can't copy to {}", backup.display()))?;
        }
    }
    let mut tmp = tempfile::Builder::new()
        .prefix(".teer-")
        .suffix(".tmp")
        .tempfile_in(dir)
        .with_context(failed)?;
    tmp.write_all(text.as_bytes()).with_context(failed)?;
    tmp.as_file()
        .set_permissions(std::fs::Permissions::from_mode(mode))
        .with_context(failed)?;
    tmp.as_file().sync_all().with_context(failed)?;
    tmp.persist(&target)
        .map_err(|e| e.error)
        .with_context(failed)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_command_is_teers_by_its_program_and_arguments() {
        for yes in [
            "teer notify --agent claude --wait 20",
            "teer notify --agent claude",
            "/opt/homebrew/bin/teer notify --agent claude --wait 5",
            "'/Users/a b/bin/teer' notify --agent claude --wait 20",
        ] {
            assert!(is_teers_command(yes), "{yes}");
        }
        for no in [
            "teer notify --agent codex",
            "say done",
            "steer notify --agent claude",
            "echo teer notify --agent claude",
        ] {
            assert!(!is_teers_command(no), "{no}");
        }
    }

    #[test]
    fn a_path_with_a_space_is_one_shell_word() {
        assert_eq!(shell_word("teer"), "teer");
        assert_eq!(shell_word("/usr/local/bin/teer"), "/usr/local/bin/teer");
        assert_eq!(shell_word("/Users/a b/teer"), "'/Users/a b/teer'");
        assert_eq!(shell_word("/it's/teer"), r"'/it'\''s/teer'");
    }

    #[test]
    fn json_keeps_the_order_of_its_keys() {
        let text = "{\n  \"z\": 1,\n  \"a\": [\n    true,\n    null,\n    1.5,\n    -2\n  ],\n  \"m\": {\n    \"b\": \"x\",\n    \"a\": {}\n  }\n}";
        let doc: Json = serde_json::from_str(text).unwrap();
        assert_eq!(serde_json::to_string_pretty(&doc).unwrap(), text);
    }
}
