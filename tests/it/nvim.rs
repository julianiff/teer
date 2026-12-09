//! teer.nvim (`nvim/`): headless Neovim runs the plugin's own test,
//! `nvim/tests/run.lua`, in a repository with a change. The plugin starts
//! the server with the `teer` cargo built, in a data dir of its own, picks
//! the local change, writes a comment, sends it and commits.
//!
//! No agent CLI is on the PATH of that Neovim, so no model is asked, and
//! `gh` is a script that lists one pull request.

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use teer::server::store::{Paths, read_pid};

use crate::common::{FixtureRepo, isolate_env, teer_bin};

/// Kills the server process that runs in the data dir, also when the
/// test fails.
struct Server(Paths);

impl Drop for Server {
    fn drop(&mut self) {
        let pid = read_pid(&self.0.pid()).filter(|&pid| pid != std::process::id());
        if let Some(pid) = pid {
            let _ = Command::new("kill").args(["-9", &pid.to_string()]).status();
            let _ = std::fs::remove_file(self.0.socket());
        }
    }
}

/// Where `nvim` is; `None`, with a line that says so, when it is not on
/// the PATH.
fn nvim() -> Option<PathBuf> {
    let found = std::env::var_os("PATH").and_then(|path| {
        std::env::split_paths(&path)
            .map(|dir| dir.join("nvim"))
            .find(|p| p.is_file())
    });
    if found.is_none() {
        eprintln!("skipped: nvim is not on PATH, so teer.nvim is not tested");
    }
    found
}

/// A repository with three changed files, not committed: a function, a
/// test of it, and a text file.
fn repo() -> FixtureRepo {
    let r = FixtureRepo::new();
    r.write("pay.py", "def pay(amount):\n    return amount\n")
        .write("tests/test_pay.py", "def test_pay():\n    assert True\n")
        .write("notes.txt", "hello\n")
        .commit("init");
    r.write("pay.py", "def pay(amount):\n    return amount * 2\n")
        .write(
            "tests/test_pay.py",
            "def test_pay():\n    assert pay(1) == 2\n",
        )
        .write("notes.txt", "hello there\n");
    r
}

fn script(path: &Path, body: &str) {
    std::fs::write(path, format!("#!/bin/sh\n{body}\n")).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

#[test]
fn the_plugin_picks_a_change_comments_and_finishes() {
    let Some(nvim) = nvim() else {
        return;
    };
    isolate_env();
    let home = tempfile::tempdir().unwrap();
    let home = home.path().canonicalize().unwrap();
    let server = Server(Paths {
        dir: home.join("data"),
    });
    let repo = repo();
    // Only Neovim, git and the system's tools: no agent CLI.
    let bin = home.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    std::os::unix::fs::symlink(&nvim, bin.join("nvim")).unwrap();
    let gh = home.join("gh");
    let listed = r#"[{"number": 7, "title": "Add refunds", "url": "https://github.com/acme/shop/pull/7",
"author": {"login": "ana"}, "headRefName": "feat/refunds", "updatedAt": "2020-01-01T00:00:00Z", "isDraft": false}]"#;
    script(
        &gh,
        &format!("[ \"$1 $2\" = 'pr list' ] || exit 1\ncat <<'JSON'\n{listed}\nJSON"),
    );

    let plugin = Path::new(env!("CARGO_MANIFEST_DIR")).join("nvim");
    let out = Command::new(&nvim)
        .args(["--headless", "-u", "NONE", "-i", "NONE", "--cmd"])
        .arg(format!("set rtp+={}", plugin.display()))
        .arg("-l")
        .arg(plugin.join("tests/run.lua"))
        .arg(repo.path())
        .current_dir(&home)
        .env_clear()
        .env("HOME", &home)
        .env("PATH", format!("{}:/usr/bin:/bin", bin.display()))
        .env("TERM", "xterm")
        .env("TEER_TEST_BIN", teer_bin())
        .env("TEER_DATA_DIR", &server.0.dir)
        .env("TEER_CONFIG", home.join("config.toml"))
        .env("TEER_GH", &gh)
        // No agent session is found, and none is started.
        .env("TEER_CLAUDE_DIR", home.join("agents/claude"))
        .env("TEER_CODEX_DIR", home.join("agents/codex"))
        .env("TEER_PI_DIR", home.join("agents/pi"))
        .env("TEER_CODEX_BIN", home.join("no-codex"))
        .env("TEER_PI_BIN", home.join("no-pi"))
        // Neovim's own files, and git's config, stay out of the user's.
        .env("XDG_CONFIG_HOME", home.join("xdg/config"))
        .env("XDG_DATA_HOME", home.join("xdg/data"))
        .env("XDG_STATE_HOME", home.join("xdg/state"))
        .env("XDG_CACHE_HOME", home.join("xdg/cache"))
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_AUTHOR_NAME", "t")
        .env("GIT_AUTHOR_EMAIL", "t@example.com")
        .env("GIT_COMMITTER_NAME", "t")
        .env("GIT_COMMITTER_EMAIL", "t@example.com")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "nvim/tests/run.lua failed:\n{}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(repo.git(&["log", "--oneline"]).lines().count(), 2);
}

/// What `teer setup` does with no lazy.nvim: the plugin from the binary,
/// linked into Neovim's package folder. A Neovim with no config has the
/// commands at start.
#[test]
fn neovim_loads_the_plugin_setup_put_into_its_package_folder() {
    let Some(nvim) = nvim() else {
        return;
    };
    let home = tempfile::tempdir().unwrap();
    let home = home.path().canonicalize().unwrap();
    let places = teer::nvim::Places {
        config: home.join("xdg/config/nvim"),
        data: home.join("xdg/data/nvim"),
        plugin: home.join("teer/nvim"),
        home: Some(home.clone()),
    };
    let way = teer::nvim::way(&places);
    assert_eq!(way, teer::nvim::Way::Pack(places.pack_link()));
    teer::nvim::add(&places, &way).unwrap();

    let out = Command::new(&nvim)
        .args(["--headless", "-i", "NONE"])
        .arg("+lua io.stdout:write(vim.fn.exists(':Teer') .. ' ' .. vim.fn.exists(':TeerFinish') .. ' ' .. tostring(pcall(require, 'teer.health')))")
        .arg("+qa!")
        .current_dir(&home)
        .env_clear()
        .env("HOME", &home)
        .env("PATH", "/usr/bin:/bin")
        .env("TERM", "xterm")
        .env("XDG_CONFIG_HOME", home.join("xdg/config"))
        .env("XDG_DATA_HOME", home.join("xdg/data"))
        .env("XDG_STATE_HOME", home.join("xdg/state"))
        .env("XDG_CACHE_HOME", home.join("xdg/cache"))
        .output()
        .unwrap();
    assert_eq!(
        String::from_utf8_lossy(&out.stdout).trim(),
        "2 2 true",
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
}
