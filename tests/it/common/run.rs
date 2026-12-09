//! Stand-ins for the programs teer starts, for tests with no network: gh,
//! the browser opener and the agent CLIs are scripts ([`Fakes`]), a pull
//! request on GitHub is a local bare repository ([`GithubPr`]); git is
//! real, in temp repos.

use std::path::PathBuf;

use serde_json::Value;
use teer::approve::Tools;

use super::sandbox::script;
use super::{FixtureRepo, isolate_env};

// ---- The process ---------------------------------------------------------------

/// Set once per test binary, before anything reads them: teer's data and
/// config in a temp dir ([`isolate_env`]); a `PATH` that starts with
/// stand-ins for `claude` and `codex` (installed, doing nothing: the
/// agent a test hands notes to is its own [`Fakes`] script); Claude Code's
/// home (`CLAUDE_CONFIG_DIR`) empty. Where Claude Code keeps sessions.
pub fn env() -> PathBuf {
    static HOME: std::sync::OnceLock<tempfile::TempDir> = std::sync::OnceLock::new();
    isolate_env();
    HOME.get_or_init(|| {
        let d = tempfile::tempdir().unwrap();
        let bin = d.path().join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        for agent in ["claude", "codex"] {
            script(&bin.join(agent), "exit 0");
        }
        std::fs::create_dir_all(d.path().join("claude/projects")).unwrap();
        let path = std::env::var_os("PATH").unwrap_or_default();
        let mut dirs = vec![bin];
        dirs.extend(std::env::split_paths(&path));
        // SAFETY: set once, before the tests of this binary read them.
        unsafe {
            std::env::set_var("PATH", std::env::join_paths(dirs).unwrap());
            std::env::set_var("CLAUDE_CONFIG_DIR", d.path().join("claude"));
        }
        d
    })
    .path()
    .join("claude/projects")
}

// ---- Fixture repos ---------------------------------------------------------------

/// A repo on `main` whose commits use its own identity, no signing and its
/// own (empty) hooks, whatever the user's global git config says.
pub fn repo() -> FixtureRepo {
    env();
    let r = FixtureRepo::new();
    r.git(&["config", "user.name", "Ada Lovelace"]);
    r.git(&["config", "user.email", "ada@example.com"]);
    r.git(&["config", "commit.gpgsign", "false"]);
    let hooks = r.path().join(".git").join("hooks");
    std::fs::create_dir_all(&hooks).unwrap();
    r.git(&["config", "core.hooksPath", hooks.to_str().unwrap()]);
    r
}

static NEXT_PR: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(4800);

/// A pull request on "GitHub": a bare repo standing in for
/// `https://github.com/acme/shop.git` (git rewrites the URL to it), with
/// `refs/pull/<n>/head` and `/merge`. The clone is on `main`, clean.
pub struct GithubPr {
    pub repo: FixtureRepo,
    _bare: tempfile::TempDir,
    pub n: u32,
    pub head: String,
}

impl GithubPr {
    /// `files` committed on `main`, then changed to `changed` on the PR.
    pub fn new(files: &[(&str, &str)], changed: &[(&str, &str)]) -> GithubPr {
        let n = NEXT_PR.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let repo = repo();
        for (f, c) in files {
            repo.write(f, c);
        }
        repo.commit("init");
        repo.git(&["checkout", "-q", "-b", "pr"]);
        for (f, c) in changed {
            repo.write(f, c);
        }
        repo.commit("pr change");
        let head = repo.git(&["rev-parse", "HEAD"]).trim().to_string();
        repo.git(&["checkout", "-q", "main"]);
        let bare = tempfile::tempdir().unwrap();
        let st = std::process::Command::new("git")
            .args(["init", "-q", "--bare", "-b", "main"])
            .arg(bare.path())
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .status()
            .unwrap();
        assert!(st.success());
        let path = bare.path().canonicalize().unwrap();
        repo.git(&[
            "remote",
            "add",
            "origin",
            "https://github.com/acme/shop.git",
        ]);
        repo.git(&[
            "config",
            &format!("url.{}.insteadOf", path.display()),
            "https://github.com/acme/shop.git",
        ]);
        repo.git(&["push", "-q", "origin", "main"]);
        repo.git(&["push", "-q", "origin", &format!("pr:refs/pull/{n}/head")]);
        repo.git(&["checkout", "-q", "--detach", "main"]);
        repo.git(&["merge", "-q", "--no-ff", "pr", "-m", "merge"]);
        repo.git(&["push", "-q", "origin", &format!("HEAD:refs/pull/{n}/merge")]);
        repo.git(&["checkout", "-q", "main"]);
        GithubPr {
            repo,
            _bare: bare,
            n,
            head,
        }
    }

    pub fn url(&self) -> String {
        format!("https://github.com/acme/shop/pull/{}", self.n)
    }

    /// The author pushes `changed` on top of the PR: its new head.
    pub fn push(&mut self, changed: &[(&str, &str)]) -> String {
        self.repo.git(&["checkout", "-q", "pr"]);
        for (f, c) in changed {
            self.repo.write(f, c);
        }
        self.repo.commit("more");
        self.head = self.repo.git(&["rev-parse", "HEAD"]).trim().to_string();
        let n = self.n;
        self.repo.git(&[
            "push",
            "-q",
            "-f",
            "origin",
            &format!("pr:refs/pull/{n}/head"),
        ]);
        self.repo.git(&["checkout", "-q", "--detach", "main"]);
        self.repo
            .git(&["merge", "-q", "--no-ff", "pr", "-m", "merge"]);
        self.repo.git(&[
            "push",
            "-q",
            "-f",
            "origin",
            &format!("HEAD:refs/pull/{n}/merge"),
        ]);
        self.repo.git(&["checkout", "-q", "main"]);
        self.head.clone()
    }
}

// ---- The programs teer starts ------------------------------------------------------

/// gh, the browser opener, the editor and the agent CLIs as scripts in one
/// temp dir. gh records each call (`call_<k>`: its arguments one per line,
/// `stdin_<k>`) and answers `{"id":1}`, or fails once [`Fakes::gh_fails`];
/// The agent records its arguments (`agent.args`) and directory (`agent.cwd`),
/// and its last one (`agent.prompt`), then runs what [`Fakes::agent`] gave
/// it.
pub struct Fakes {
    pub dir: tempfile::TempDir,
}

impl Fakes {
    pub fn new() -> Fakes {
        env();
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        script(
            &d.join("gh"),
            r#"d=$(dirname "$0")
n=$(ls "$d" | grep -c '^call_')
n=$((n+1))
: > "$d/call_$n"
for a in "$@"; do printf '%s\n' "$a" >> "$d/call_$n"; done
if [ -p /dev/stdin ] || [ -f /dev/stdin ]; then cat > "$d/stdin_$n"; fi
if [ -f "$d/gh_fails" ]; then echo "HTTP 401: Bad credentials" >&2; exit 1; fi
echo '{"id":1}'"#,
        );
        script(
            &d.join("opener"),
            r#"printf '%s\n' "$@" >> "$(dirname "$0")/opened""#,
        );
        let f = Fakes { dir };
        f.agent("exit 0");
        f
    }

    /// The agent CLI (`claude` and `codex` alike): `body` runs in the
    /// directory teer starts it in, after its arguments are recorded.
    pub fn agent(&self, body: &str) {
        let d = self.dir.path();
        let rec = r#"d=$(dirname "$0")
: > "$d/agent.args"
for a in "$@"; do printf '%s\n' "$a" >> "$d/agent.args"; last=$a; done
printf '%s' "$last" > "$d/agent.prompt"
pwd -P > "$d/agent.cwd"
echo "$(basename "$0")" > "$d/agent.name""#;
        for name in ["claude", "codex"] {
            script(&d.join(name), &format!("{rec}\n{body}"));
        }
    }

    pub fn gh_fails(&self) {
        std::fs::write(self.dir.path().join("gh_fails"), "").unwrap();
    }

    pub fn tools(&self) -> Tools {
        let d = self.dir.path();
        Tools {
            gh: d.join("gh").into(),
            opener: d.join("opener").into(),
            editor: d.join("no-editor").into(),
            claude: d.join("claude").into(),
            codex: d.join("codex").into(),
        }
    }

    /// The gh calls recorded.
    pub fn gh_calls(&self) -> usize {
        std::fs::read_dir(self.dir.path())
            .unwrap()
            .filter(|e| {
                let name = e.as_ref().unwrap().file_name();
                name.to_string_lossy().starts_with("call_")
            })
            .count()
    }

    /// What gh call `k` (from 1) read on stdin, as JSON.
    pub fn gh_stdin(&self, k: usize) -> Value {
        let s = std::fs::read_to_string(self.dir.path().join(format!("stdin_{k}"))).unwrap();
        serde_json::from_str(&s).unwrap_or_else(|e| panic!("{e}: {s}"))
    }

    /// The agent's arguments, if it ran.
    pub fn agent_args(&self) -> Option<Vec<String>> {
        let s = std::fs::read_to_string(self.dir.path().join("agent.args")).ok()?;
        Some(s.lines().map(String::from).collect())
    }

    /// The agent's last argument (its first message), if it ran.
    pub fn agent_prompt(&self) -> Option<String> {
        std::fs::read_to_string(self.dir.path().join("agent.prompt")).ok()
    }

    /// Where the agent ran, if it did.
    pub fn agent_cwd(&self) -> Option<PathBuf> {
        let s = std::fs::read_to_string(self.dir.path().join("agent.cwd")).ok()?;
        Some(PathBuf::from(s.trim()))
    }

    /// Which program ran as the agent (`claude`, `codex`), if one did.
    pub fn agent_name(&self) -> Option<String> {
        let s = std::fs::read_to_string(self.dir.path().join("agent.name")).ok()?;
        Some(s.trim().to_string())
    }
}
