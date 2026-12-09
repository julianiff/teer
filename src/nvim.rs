//! The Neovim plugin, carried in the binary: `teer setup` writes it to a
//! folder teer owns and adds it to Neovim, so the plugin and the binary
//! are always the same build.
//!
//! The files go to `nvim` in teer's data directory ([`plugin_dir`]), with
//! the build that wrote them in `VERSION`. A newer binary writes them
//! again by itself ([`refresh`]), once the folder is there.
//!
//! How Neovim gets to know the folder ([`way`]):
//! - lazy.nvim that reads `lua/plugins/`: one new file there,
//!   `teer.lua`, that names the folder. A file that is there already is
//!   never changed.
//! - no lazy.nvim: a link in Neovim's own package folder
//!   (`site/pack/teer/start/teer.nvim`), which Neovim loads at start.
//!   lazy.nvim switches that folder off, so this is not for it.
//! - else: the lines to add are printed, and nothing is changed.

use std::path::{Path, PathBuf};

use crate::proto::BUILD;

/// The plugin's files, by their path in the plugin folder.
pub const FILES: &[(&str, &str)] = &[
    ("plugin/teer.lua", include_str!("../nvim/plugin/teer.lua")),
    (
        "lua/teer/init.lua",
        include_str!("../nvim/lua/teer/init.lua"),
    ),
    (
        "lua/teer/client.lua",
        include_str!("../nvim/lua/teer/client.lua"),
    ),
    (
        "lua/teer/health.lua",
        include_str!("../nvim/lua/teer/health.lua"),
    ),
    (
        "lua/teer/panel.lua",
        include_str!("../nvim/lua/teer/panel.lua"),
    ),
    (
        "lua/teer/picker.lua",
        include_str!("../nvim/lua/teer/picker.lua"),
    ),
    (
        "lua/teer/proposal.lua",
        include_str!("../nvim/lua/teer/proposal.lua"),
    ),
];

/// The file in the plugin folder that names the build that wrote it.
const VERSION: &str = "VERSION";

/// Where the plugin's files go: `nvim` in teer's data directory.
pub fn plugin_dir() -> PathBuf {
    crate::review::store::data_dir().join("nvim")
}

/// Write the plugin's files to `dir`, and take away Lua files of an older
/// build that this one does not have.
pub fn write(dir: &Path) -> Result<(), String> {
    let fail = |p: &Path, e: std::io::Error| format!("can't write {}: {e}", p.display());
    for (name, text) in FILES {
        let file = dir.join(name);
        if let Some(parent) = file.parent() {
            std::fs::create_dir_all(parent).map_err(|e| fail(parent, e))?;
        }
        // Whole or not at all: a Neovim that starts now reads no half file.
        let tmp = file.with_extension("lua.tmp");
        std::fs::write(&tmp, text).map_err(|e| fail(&tmp, e))?;
        std::fs::rename(&tmp, &file).map_err(|e| fail(&file, e))?;
    }
    for folder in ["plugin", "lua/teer"] {
        let Ok(entries) = std::fs::read_dir(dir.join(folder)) else {
            continue;
        };
        for entry in entries.flatten() {
            let name = format!("{folder}/{}", entry.file_name().to_string_lossy());
            if name.ends_with(".lua") && !FILES.iter().any(|(f, _)| *f == name) {
                let _ = std::fs::remove_file(entry.path());
            }
        }
    }
    let version = dir.join(VERSION);
    std::fs::write(&version, BUILD).map_err(|e| fail(&version, e))
}

/// Write the plugin again when `dir` has the files of another build.
/// Nothing when `teer setup` never wrote them there. Whether it wrote.
pub fn refresh(dir: &Path) -> bool {
    match std::fs::read_to_string(dir.join(VERSION)) {
        Ok(was) if was.trim() != BUILD => write(dir).is_ok(),
        _ => false,
    }
}

/// The folders of the user's Neovim, and the plugin folder.
#[derive(Debug, Clone)]
pub struct Places {
    /// Neovim's config directory (`~/.config/nvim`).
    pub config: PathBuf,
    /// Neovim's data directory (`~/.local/share/nvim`).
    pub data: PathBuf,
    /// Where teer writes the plugin.
    pub plugin: PathBuf,
    /// The home directory, to write a path with `~`.
    pub home: Option<PathBuf>,
}

impl Places {
    /// As Neovim finds them: `$XDG_CONFIG_HOME` and `$XDG_DATA_HOME`, else
    /// `~/.config` and `~/.local/share`, each with `$NVIM_APPNAME` (`nvim`).
    pub fn from_env() -> Places {
        let home = directories::BaseDirs::new().map(|b| b.home_dir().to_path_buf());
        let base = |var: &str, rest: &[&str]| {
            std::env::var_os(var)
                .filter(|d| !d.is_empty())
                .map(PathBuf::from)
                .unwrap_or_else(|| {
                    let mut dir = home.clone().unwrap_or_else(|| PathBuf::from("."));
                    dir.extend(rest);
                    dir
                })
        };
        let app = std::env::var("NVIM_APPNAME")
            .ok()
            .filter(|a| !a.is_empty())
            .unwrap_or_else(|| "nvim".into());
        Places {
            config: base("XDG_CONFIG_HOME", &[".config"]).join(&app),
            data: base("XDG_DATA_HOME", &[".local", "share"]).join(&app),
            plugin: plugin_dir(),
            home,
        }
    }

    /// The file lazy.nvim reads for teer.
    pub fn lazy_file(&self) -> PathBuf {
        self.config.join("lua").join("plugins").join("teer.lua")
    }

    /// The link in Neovim's package folder.
    pub fn pack_link(&self) -> PathBuf {
        (self.data.join("site").join("pack").join("teer"))
            .join("start")
            .join("teer.nvim")
    }

    /// The plugin folder as a Lua string: with `~` when it is in the home
    /// directory, so the file works on another machine too.
    fn plugin_lua(&self) -> String {
        let short = (self.home.as_deref())
            .and_then(|h| self.plugin.strip_prefix(h).ok())
            .map(|rest| format!("~/{}", rest.display()));
        let path = short.unwrap_or_else(|| self.plugin.display().to_string());
        format!("'{}'", path.replace('\\', "\\\\").replace('\'', "\\'"))
    }
}

/// How teer gets into this Neovim.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Way {
    /// It is there: this file or link names teer already.
    Has(PathBuf),
    /// lazy.nvim reads `lua/plugins/`: write this file.
    Lazy(PathBuf),
    /// No lazy.nvim: make this link in the package folder.
    Pack(PathBuf),
    /// lazy.nvim with another layout: only say what to add.
    Manual,
}

/// Whether a file of the config hands `plugins` to lazy.nvim:
/// `setup("plugins")` or `import = "plugins"`.
fn reads_plugins(config: &Path) -> bool {
    let mut files = vec![config.join("init.lua")];
    if let Ok(entries) = std::fs::read_dir(config.join("lua")) {
        files.extend(entries.flatten().map(|e| e.path()));
    }
    files.iter().any(|f| {
        let Ok(text) = std::fs::read_to_string(f) else {
            return false;
        };
        let text: String = text.chars().filter(|c| !c.is_whitespace()).collect();
        [
            "setup(\"plugins\"",
            "setup('plugins'",
            "import=\"plugins\"",
            "import='plugins'",
        ]
        .iter()
        .any(|needle| text.contains(needle))
    })
}

/// Which way fits the Neovim at `places`.
pub fn way(places: &Places) -> Way {
    let (file, link) = (places.lazy_file(), places.pack_link());
    if file.exists() {
        return Way::Has(file);
    }
    if link.symlink_metadata().is_ok() {
        return Way::Has(link);
    }
    let lazy = places.config.join("lazy-lock.json").exists()
        || places.data.join("lazy").join("lazy.nvim").exists();
    if !lazy {
        return Way::Pack(link);
    }
    if file.parent().is_some_and(Path::is_dir) && reads_plugins(&places.config) {
        Way::Lazy(file)
    } else {
        Way::Manual
    }
}

/// The lazy.nvim file for teer.
pub fn lazy_spec(places: &Places) -> String {
    format!(
        "-- Written by `teer setup`. teer does not change this file again: it is yours.
-- Delete it to take teer out of Neovim.
return {{
  -- `teer setup` writes the plugin here, and a newer teer keeps it up to date.
  dir = {dir},
  name = 'teer.nvim',
  -- After the start, so it costs the start nothing and `:checkhealth teer` finds it.
  event = 'VeryLazy',
  -- Key maps: take the comment signs away, and change the keys as you like.
  -- keys = {{
  --   {{ '<leader>tt', '<cmd>Teer<cr>', desc = 'teer: pick a pull request or a local change' }},
  --   {{ '<leader>tn', '<cmd>TeerNext<cr>', desc = 'teer: next unit' }},
  --   {{ '<leader>tp', '<cmd>TeerPrev<cr>', desc = 'teer: previous unit' }},
  --   {{ '<leader>td', '<cmd>TeerDiff<cr>', desc = 'teer: the diff of this file' }},
  --   {{ '<leader>tc', '<cmd>TeerComment<cr>', desc = 'teer: comment on this line' }},
  --   {{ '<leader>tf', '<cmd>TeerFinish<cr>', desc = 'teer: finish the review' }},
  -- }},
  opts = {{}},
}}
",
        dir = places.plugin_lua()
    )
}

/// The lines to add by hand, for [`Way::Manual`].
pub fn manual_lines(places: &Places) -> String {
    format!(
        "{{ dir = {}, name = 'teer.nvim', event = 'VeryLazy', opts = {{}} }}",
        places.plugin_lua()
    )
}

/// Write the plugin's files and add teer to Neovim the way `way` says.
/// What it wrote besides the plugin folder; `None` for a way that writes
/// nothing more.
pub fn add(places: &Places, way: &Way) -> Result<Option<PathBuf>, String> {
    write(&places.plugin)?;
    let fail = |p: &Path, e: std::io::Error| format!("can't write {}: {e}", p.display());
    match way {
        Way::Has(_) | Way::Manual => Ok(None),
        Way::Lazy(file) => {
            // Never over a file that is there: `create_new` fails on one.
            let mut f = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(file)
                .map_err(|e| fail(file, e))?;
            std::io::Write::write_all(&mut f, lazy_spec(places).as_bytes())
                .map_err(|e| fail(file, e))?;
            Ok(Some(file.clone()))
        }
        Way::Pack(link) => {
            if let Some(parent) = link.parent() {
                std::fs::create_dir_all(parent).map_err(|e| fail(parent, e))?;
            }
            #[cfg(unix)]
            std::os::unix::fs::symlink(&places.plugin, link).map_err(|e| fail(link, e))?;
            #[cfg(not(unix))]
            return Err("teer can't add itself to Neovim on this system".into());
            #[cfg(unix)]
            Ok(Some(link.clone()))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn places(root: &Path) -> Places {
        Places {
            config: root.join("config/nvim"),
            data: root.join("data/nvim"),
            plugin: root.join("home/.local/share/teer/nvim"),
            home: Some(root.join("home")),
        }
    }

    #[test]
    fn the_binary_carries_every_file_of_the_plugin() {
        let nvim = Path::new(env!("CARGO_MANIFEST_DIR")).join("nvim");
        let mut on_disk = Vec::new();
        for folder in ["plugin", "lua/teer"] {
            for entry in std::fs::read_dir(nvim.join(folder)).unwrap().flatten() {
                on_disk.push(format!("{folder}/{}", entry.file_name().to_string_lossy()));
            }
        }
        on_disk.sort();
        let mut carried: Vec<String> = FILES.iter().map(|(f, _)| f.to_string()).collect();
        carried.sort();
        assert_eq!(carried, on_disk);
    }

    #[test]
    fn a_newer_build_writes_the_files_again_and_takes_old_ones_away() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("nvim");
        // Never set up: nothing is written.
        assert!(!refresh(&dir));
        assert!(!dir.exists());
        write(&dir).unwrap();
        assert_eq!(std::fs::read_to_string(dir.join(VERSION)).unwrap(), BUILD);
        for (name, text) in FILES {
            assert_eq!(&std::fs::read_to_string(dir.join(name)).unwrap(), text);
        }
        assert!(!refresh(&dir), "the same build writes nothing");
        // An older build left its files.
        std::fs::write(dir.join(VERSION), "0.0.1").unwrap();
        std::fs::write(dir.join("lua/teer/init.lua"), "old").unwrap();
        std::fs::write(dir.join("lua/teer/inbox.lua"), "gone").unwrap();
        assert!(refresh(&dir));
        assert_eq!(
            std::fs::read_to_string(dir.join("lua/teer/init.lua")).unwrap(),
            FILES[1].1
        );
        assert!(!dir.join("lua/teer/inbox.lua").exists());
        assert_eq!(std::fs::read_to_string(dir.join(VERSION)).unwrap(), BUILD);
    }

    #[test]
    fn no_lazy_means_a_link_in_the_package_folder() {
        let tmp = tempfile::tempdir().unwrap();
        let p = places(tmp.path());
        let way = way(&p);
        assert_eq!(way, Way::Pack(p.pack_link()));
        assert_eq!(add(&p, &way).unwrap(), Some(p.pack_link()));
        assert_eq!(std::fs::read_link(p.pack_link()).unwrap(), p.plugin);
        assert!(p.pack_link().join("plugin/teer.lua").exists());
        // It is there now: nothing more to add.
        assert_eq!(super::way(&p), Way::Has(p.pack_link()));
    }

    #[test]
    fn lazy_that_reads_plugins_gets_one_new_file() {
        let tmp = tempfile::tempdir().unwrap();
        let p = places(tmp.path());
        std::fs::create_dir_all(p.config.join("lua/plugins")).unwrap();
        std::fs::write(p.config.join("lazy-lock.json"), "{}").unwrap();
        // lazy.nvim, but nothing says it reads `plugins`.
        std::fs::write(p.config.join("init.lua"), "require('lazy').setup({})").unwrap();
        assert_eq!(way(&p), Way::Manual);
        assert_eq!(add(&p, &Way::Manual).unwrap(), None);
        assert!(p.plugin.join("plugin/teer.lua").exists());
        assert!(manual_lines(&p).contains("dir = '~/.local/share/teer/nvim'"));

        std::fs::write(
            p.config.join("init.lua"),
            "require(\"lazy\").setup( \"plugins\", {})",
        )
        .unwrap();
        let way = way(&p);
        assert_eq!(way, Way::Lazy(p.lazy_file()));
        assert_eq!(add(&p, &way).unwrap(), Some(p.lazy_file()));
        let spec = std::fs::read_to_string(p.lazy_file()).unwrap();
        assert!(spec.contains("dir = '~/.local/share/teer/nvim',"), "{spec}");
        assert_eq!(super::way(&p), Way::Has(p.lazy_file()));
    }

    #[test]
    fn a_file_that_is_there_is_never_written_over() {
        let tmp = tempfile::tempdir().unwrap();
        let p = places(tmp.path());
        std::fs::create_dir_all(p.config.join("lua/plugins")).unwrap();
        std::fs::write(p.lazy_file(), "mine").unwrap();
        assert_eq!(way(&p), Way::Has(p.lazy_file()));
        // Even when asked to write it.
        assert!(add(&p, &Way::Lazy(p.lazy_file())).is_err());
        assert_eq!(std::fs::read_to_string(p.lazy_file()).unwrap(), "mine");
    }
}
