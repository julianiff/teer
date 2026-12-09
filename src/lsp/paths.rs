//! Where the editor's files are in the review: the worktree the workspace
//! folder is in, and `file:` URIs to and from the review's file names.

use std::path::{Path, PathBuf};
use std::str::FromStr;

use lsp_types::Uri;

/// The worktree the editor works in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Workspace {
    /// The worktree as git names it (links resolved): what the server
    /// keys its item by.
    pub root: PathBuf,
    /// The same directory as the editor names it. URIs sent to the editor
    /// are below it, so they name the buffers the editor has.
    shown: PathBuf,
}

impl Workspace {
    /// The worktree `dir` is in; `None` when it is in no git repository.
    pub fn find(dir: &Path) -> Option<Workspace> {
        let root = crate::git::repo_root(dir).ok()?;
        let real = dir.canonicalize().ok()?;
        let shown = match real.strip_prefix(&root) {
            Ok(below) => {
                let mut shown = dir.to_path_buf();
                for _ in below.components() {
                    shown.pop();
                }
                shown
            }
            Err(_) => root.clone(),
        };
        Some(Workspace { root, shown })
    }

    /// The file of `uri`, relative to the worktree: the name a unit has.
    pub fn file(&self, uri: &Uri) -> Option<PathBuf> {
        let path = path_of(uri)?;
        for dir in [&self.shown, &self.root] {
            if let Ok(rel) = path.strip_prefix(dir) {
                return Some(rel.to_path_buf());
            }
        }
        let real = path.canonicalize().ok()?;
        real.strip_prefix(&self.root).ok().map(Path::to_path_buf)
    }

    /// `file` of the review as the editor names it.
    pub fn path(&self, file: &Path) -> PathBuf {
        self.shown.join(file)
    }

    /// The URI of `file` of the review.
    pub fn uri(&self, file: &Path) -> Uri {
        uri_of(&self.path(file))
    }
}

/// The path a `file:` URI names.
pub fn path_of(uri: &Uri) -> Option<PathBuf> {
    if !uri.scheme()?.as_str().eq_ignore_ascii_case("file") {
        return None;
    }
    let text = uri.path().as_str().as_bytes();
    let mut out = Vec::with_capacity(text.len());
    let mut i = 0;
    while i < text.len() {
        let hex = |b: u8| (b as char).to_digit(16);
        match (text[i], text.get(i + 1), text.get(i + 2)) {
            (b'%', Some(&a), Some(&b)) if hex(a).is_some() && hex(b).is_some() => {
                out.push((hex(a)? * 16 + hex(b)?) as u8);
                i += 3;
            }
            (b, ..) => {
                out.push(b);
                i += 1;
            }
        }
    }
    Some(PathBuf::from(String::from_utf8(out).ok()?))
}

/// The `file:` URI of an absolute path.
pub fn uri_of(path: &Path) -> Uri {
    let mut text = String::from("file://");
    for &b in path.to_string_lossy().as_bytes() {
        if b.is_ascii_alphanumeric() || b"-._~/".contains(&b) {
            text.push(b as char);
        } else {
            text.push_str(&format!("%{b:02X}"));
        }
    }
    Uri::from_str(&text).expect("an encoded path is a URI")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_path_goes_to_a_uri_and_back() {
        let path = Path::new("/work/my repo/src/päy+tax.py");
        let uri = uri_of(path);
        assert_eq!(uri.as_str(), "file:///work/my%20repo/src/p%C3%A4y%2Btax.py");
        assert_eq!(path_of(&uri).unwrap(), path);
        // As Neovim writes it: `+` is left alone.
        let nvim = Uri::from_str("file:///work/my%20repo/src/p%C3%A4y+tax.py").unwrap();
        assert_eq!(path_of(&nvim).unwrap(), path);
        assert_eq!(
            path_of(&Uri::from_str("untitled:Untitled-1").unwrap()),
            None
        );
    }

    #[test]
    fn a_file_is_named_as_the_editor_names_the_folder() {
        let ws = Workspace {
            root: "/private/var/repo".into(),
            shown: "/var/repo".into(),
        };
        let uri = ws.uri(Path::new("src/pay.py"));
        assert_eq!(uri.as_str(), "file:///var/repo/src/pay.py");
        assert_eq!(ws.file(&uri).unwrap(), Path::new("src/pay.py"));
        let real = Uri::from_str("file:///private/var/repo/src/pay.py").unwrap();
        assert_eq!(ws.file(&real).unwrap(), Path::new("src/pay.py"));
        assert_eq!(
            ws.file(&Uri::from_str("file:///other/pay.py").unwrap()),
            None
        );
    }
}
