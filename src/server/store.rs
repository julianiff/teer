//! Where the server keeps its state on disk, so a restart loses nothing:
//! the socket, the pid file, the log and the inbox, all in one directory
//! (the teer data dir). The reviews themselves are saved by
//! `review::store`, as the terminal session saves them.

use std::io::Write;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

use super::inbox::Entry;

/// The version of `inbox.json`. A file of a newer teer is not read.
const CURRENT: u32 = 1;

/// The longest socket path teer binds: the system's limit, less the room
/// the server needs for the name it binds under first.
const SOCKET_PATH_MAX: usize = 88;

/// The server's files.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Paths {
    pub dir: PathBuf,
}

impl Paths {
    /// The user's: the teer data dir (`$TEER_DATA_DIR`, else
    /// `~/.local/share/teer`).
    pub fn user() -> Paths {
        Paths {
            dir: crate::review::store::data_dir(),
        }
    }

    /// The Unix socket clients connect to (mode 0600): `server.sock` in
    /// the directory. A socket's path is short by the system's rule (104
    /// bytes on macOS), so for a directory with a long path the socket is
    /// `sock` in a folder of its own in the temp dir, named by the
    /// directory. The temp dir can be everybody's (`/tmp`): the folder is
    /// the user's alone ([`Paths::guard_socket`], [`Paths::socket_reachable`]).
    pub fn socket(&self) -> PathBuf {
        let socket = self.dir.join("server.sock");
        if socket.as_os_str().len() <= SOCKET_PATH_MAX {
            return socket;
        }
        let name = crate::util::hash_hex(&[self.dir.as_os_str().as_encoded_bytes()]);
        std::env::temp_dir()
            .join(format!("teer-{name}"))
            .join("sock")
    }

    /// The folder of the socket when it is not the directory itself.
    fn socket_dir(&self) -> Option<PathBuf> {
        let dir = self.socket().parent()?.to_path_buf();
        (dir != self.dir).then_some(dir)
    }

    /// Make the directory, and the socket's folder, the user's alone
    /// (mode 0700) before the server binds: no other user of the machine
    /// reaches the socket, also in the moment before its own mode is set,
    /// or reads the log and the inbox. A socket folder that somebody else
    /// made, or a link in its place, is an error.
    pub fn guard_socket(&self) -> Result<()> {
        private_dir(&self.dir)?;
        let Some(dir) = self.socket_dir() else {
            return Ok(());
        };
        let me = std::fs::metadata(&self.dir)?.uid();
        match std::fs::DirBuilder::new().mode(0o700).create(&dir) {
            Err(e) if e.kind() != std::io::ErrorKind::AlreadyExists => {
                return Err(e).with_context(|| format!("can't make {}", dir.display()));
            }
            _ => {}
        }
        let meta = std::fs::symlink_metadata(&dir)?;
        if !meta.is_dir() || meta.uid() != me {
            bail!(
                "{} is not a folder of yours: teer does not put its socket there",
                dir.display()
            );
        }
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700))?;
        Ok(())
    }

    /// May a client connect to the socket? `false` when no server can
    /// listen there (no directory, no socket folder). An error when the
    /// socket's folder in the temp dir is not the user's alone: whoever
    /// made it could answer in the server's place.
    pub fn socket_reachable(&self) -> Result<bool> {
        let Some(dir) = self.socket_dir() else {
            return Ok(true);
        };
        let (Ok(meta), Ok(own)) = (
            std::fs::symlink_metadata(&dir),
            std::fs::metadata(&self.dir),
        ) else {
            return Ok(false);
        };
        if !meta.is_dir() || meta.uid() != own.uid() || meta.mode() & 0o077 != 0 {
            bail!(
                "{} is not a private folder of yours: teer does not connect to a socket in it",
                dir.display()
            );
        }
        Ok(true)
    }

    /// The pid of the server that runs, one line.
    pub fn pid(&self) -> PathBuf {
        self.dir.join("server.pid")
    }

    pub fn log(&self) -> PathBuf {
        self.dir.join("server.log")
    }

    /// The inbox: its items and where each one's review is built from.
    pub fn inbox(&self) -> PathBuf {
        self.dir.join("inbox.json")
    }
}

/// Make `dir`, with its parents, a folder only the user can enter (mode
/// 0700). One that is there keeps its content and gets the mode; that
/// fails for a folder of somebody else.
fn private_dir(dir: &Path) -> Result<()> {
    let made = (std::fs::DirBuilder::new().recursive(true).mode(0o700)).create(dir);
    made.and_then(|()| std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700)))
        .with_context(|| format!("can't make {} yours alone", dir.display()))
}

#[derive(Serialize, Deserialize)]
struct Saved {
    version: u32,
    items: Vec<Entry>,
}

/// The saved inbox; empty when there is none, or it can't be read.
pub fn load(path: &Path) -> Vec<Entry> {
    std::fs::read(path)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Saved>(&bytes).ok())
        .filter(|s| s.version <= CURRENT)
        .map(|s| s.items)
        .unwrap_or_default()
}

pub fn save(path: &Path, items: &[Entry]) -> Result<()> {
    let saved = Saved {
        version: CURRENT,
        items: items.to_vec(),
    };
    crate::review::store::write_atomic(path, &serde_json::to_vec_pretty(&saved)?)
        .with_context(|| format!("can't save {}", path.display()))
}

/// The config for one repository: the user's config file at `path` with
/// its `[repo."<name>"]` table laid over the rest, for the first of
/// `names` that has one (`[repo."/work/shop".loop]` sets `[loop]` for the
/// changes in `/work/shop`). `None` when the file has no table for any of
/// them. Only the user's own file is read, never one in the repository: a
/// pull request must not set what teer does with it.
pub fn repo_config(path: &Path, names: &[String]) -> Result<Option<crate::config::Config>> {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e).with_context(|| format!("can't read {}", path.display())),
    };
    let invalid = || format!("invalid config at {}", path.display());
    let mut all: toml::Table = toml::from_str(&text).with_context(invalid)?;
    let Some(toml::Value::Table(mut repos)) = all.remove("repo") else {
        return Ok(None);
    };
    let Some(toml::Value::Table(over)) = names.iter().find_map(|n| repos.remove(n)) else {
        return Ok(None);
    };
    lay_over(&mut all, over);
    all.try_into().map(Some).with_context(invalid)
}

/// Put each value of `over` into `base`; a table goes key by key.
fn lay_over(base: &mut toml::Table, over: toml::Table) {
    for (key, value) in over {
        match (base.get_mut(&key), value) {
            (Some(toml::Value::Table(had)), toml::Value::Table(new)) => lay_over(had, new),
            (_, value) => {
                base.insert(key, value);
            }
        }
    }
}

/// The pid in the pid file at `path`.
pub fn read_pid(path: &Path) -> Option<u32> {
    std::fs::read_to_string(path).ok()?.trim().parse().ok()
}

/// Take the pid file for this process: only one server runs per
/// directory. A file left by a server that is gone is taken over. `Err`
/// is the pid of the server that runs.
pub fn claim_pid(path: &Path) -> Result<std::result::Result<(), u32>> {
    for _ in 0..2 {
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(path)
        {
            Ok(mut f) => {
                writeln!(f, "{}", std::process::id())?;
                return Ok(Ok(()));
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => match read_pid(path) {
                Some(pid) if pid != std::process::id() && process_alive(pid) => {
                    return Ok(Err(pid));
                }
                _ => {
                    let _ = std::fs::remove_file(path);
                }
            },
            Err(e) => return Err(e).with_context(|| format!("can't write {}", path.display())),
        }
    }
    anyhow::bail!("can't take {}", path.display())
}

/// Let the pid file go, if it is this process's.
pub fn release_pid(path: &Path) {
    if read_pid(path) == Some(std::process::id()) {
        let _ = std::fs::remove_file(path);
    }
}

/// Send process `pid` a signal with `kill`; whether that worked.
fn kill(pid: u32, signal: &str) -> bool {
    std::process::Command::new("kill")
        .args([signal, &pid.to_string()])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

pub fn process_alive(pid: u32) -> bool {
    kill(pid, "-0")
}

/// Ask process `pid` to stop (SIGTERM).
pub fn terminate(pid: u32) -> bool {
    kill(pid, "-TERM")
}

/// Append a line to the log at `path`.
pub fn log(path: &Path, msg: &str) {
    let line = format!(
        "{} {msg}\n",
        chrono::Local::now().format("%Y-%m-%d %H:%M:%S")
    );
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .mode(0o600)
        .open(path)
    {
        let _ = f.write_all(line.as_bytes());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::PrepareWhen;

    fn mode(path: &Path) -> u32 {
        std::fs::symlink_metadata(path).unwrap().mode() & 0o777
    }

    #[test]
    fn the_data_dir_is_the_users_alone_before_the_server_binds() {
        let home = tempfile::tempdir().unwrap();
        // One that an older teer made, open to read for everybody.
        let dir = home.path().join("data");
        std::fs::create_dir(&dir).unwrap();
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
        let paths = Paths { dir: dir.clone() };
        assert_eq!(paths.socket(), dir.join("server.sock"));
        paths.guard_socket().unwrap();
        assert_eq!(mode(&dir), 0o700);
        assert!(paths.socket_reachable().unwrap());
        log(&paths.log(), "started");
        assert_eq!(mode(&paths.log()), 0o600);
    }

    #[test]
    fn a_socket_in_the_temp_dir_has_a_private_folder_and_no_other_is_used() {
        let home = tempfile::tempdir().unwrap();
        let paths = Paths {
            dir: home.path().join("d".repeat(SOCKET_PATH_MAX)),
        };
        let socket = paths.socket();
        let folder = socket.parent().unwrap().to_path_buf();
        assert_eq!(socket.file_name().unwrap(), "sock");
        assert_eq!(folder.parent().unwrap(), std::env::temp_dir());
        let _ = std::fs::remove_dir_all(&folder);
        // No server ran yet: nothing to connect to, and no error.
        assert!(!paths.socket_reachable().unwrap());

        paths.guard_socket().unwrap();
        assert_eq!(mode(&folder), 0o700);
        assert!(paths.socket_reachable().unwrap());

        // A folder others can enter is refused by a client, and made
        // private again by the server.
        std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o777)).unwrap();
        let err = paths.socket_reachable().unwrap_err().to_string();
        assert!(err.contains("is not a private folder of yours"), "{err}");
        paths.guard_socket().unwrap();
        assert_eq!(mode(&folder), 0o700);

        // A link in its place (to a folder of the user's, even) is
        // refused by both.
        std::fs::remove_dir(&folder).unwrap();
        std::os::unix::fs::symlink(home.path(), &folder).unwrap();
        let err = paths.guard_socket().unwrap_err().to_string();
        assert!(err.contains("is not a folder of yours"), "{err}");
        assert!(paths.socket_reachable().is_err());
        std::fs::remove_file(&folder).unwrap();
    }

    #[test]
    fn a_repository_table_lies_over_the_rest_of_the_config() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let names = |n: &[&str]| n.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert!(
            repo_config(&path, &names(&["/work/shop"]))
                .unwrap()
                .is_none()
        );
        let text = "concurrency = 2\n[fix_loop]\nquiet_seconds = 4\n[prepare]\nwhen = \"quiet\"\n\
[repo.\"/work/shop\".prepare]\nwhen = \"open\"\n[repo.\"acme/shop\"]\nconcurrency = 7\n";
        std::fs::write(&path, text).unwrap();
        let shop = repo_config(&path, &names(&["/work/shop/wt", "/work/shop"])).unwrap();
        let shop = shop.expect("its table");
        assert_eq!(shop.prepare.when, PrepareWhen::Open);
        assert_eq!(
            shop.fix_loop.quiet_seconds, 4.0,
            "what it leaves is the user's"
        );
        assert_eq!(shop.concurrency, 2);
        let pr = repo_config(&path, &names(&["acme/shop"])).unwrap().unwrap();
        assert_eq!((pr.concurrency, pr.prepare.when), (7, PrepareWhen::Quiet));
        assert!(
            repo_config(&path, &names(&["/work/other"]))
                .unwrap()
                .is_none()
        );
        std::fs::write(&path, "[repo.\"/work/shop\".prepare]\nwhen = \"never\"\n").unwrap();
        let err = repo_config(&path, &names(&["/work/shop"])).unwrap_err();
        assert!(err.to_string().starts_with("invalid config at "), "{err}");
    }
}
