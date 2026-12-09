//! Text helpers for proposed hunks: where a hunk's old text is in a file,
//! how edits are put into a text, and which paths are inside the
//! repository.

use std::ops::Range;
use std::path::{Component, Path};

/// A path relative to the repository that stays inside it, and out of
/// `.git` (its config and hooks run code).
pub(crate) fn in_repo(file: &Path) -> bool {
    !file.as_os_str().is_empty()
        && file.components().all(|c| match c {
            Component::Normal(part) => !part.eq_ignore_ascii_case(".git"),
            _ => false,
        })
}

/// Where `needle` starts in `text` (byte offsets, overlapping matches
/// included), at most `max` of them. None for an empty `needle`.
pub(crate) fn occurrences(text: &str, needle: &str, max: usize) -> Vec<usize> {
    let mut out = Vec::new();
    let Some(first) = needle.chars().next() else {
        return out;
    };
    let mut from = 0;
    while out.len() < max {
        let Some(i) = text[from..].find(needle) else {
            break;
        };
        out.push(from + i);
        from += i + first.len_utf8();
    }
    out
}

/// `text` with each byte range of `edits` (in order, none overlapping)
/// replaced by its text.
pub(crate) fn splice(text: &str, edits: &[(Range<usize>, &str)]) -> String {
    let mut out = String::with_capacity(text.len());
    let mut at = 0;
    for (r, new) in edits {
        out.push_str(&text[at..r.start]);
        out.push_str(new);
        at = r.end;
    }
    out.push_str(&text[at..]);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn occurrences_overlap_and_stop_at_max() {
        assert_eq!(occurrences("aaa", "aa", 5), [0, 1]);
        assert_eq!(occurrences("abcabc", "bc", 1), [1]);
        assert_eq!(occurrences("éxé", "é", 5), [0, 3]);
        assert!(occurrences("abc", "", 5).is_empty());
        assert!(occurrences("abc", "d", 5).is_empty());
    }

    #[test]
    fn splice_replaces_each_range_in_one_pass() {
        let t = "one\ntwo\nthree\n";
        assert_eq!(
            splice(t, &[(0..3, "1"), (8..13, "")]),
            "1\ntwo\n\n".to_string()
        );
        assert_eq!(splice(t, &[]), t);
    }

    #[test]
    fn only_paths_inside_the_repository_and_out_of_git() {
        assert!(in_repo(Path::new("src/a.php")));
        assert!(!in_repo(Path::new("../a.php")));
        assert!(!in_repo(Path::new("/etc/hosts")));
        assert!(!in_repo(Path::new(".git/config")));
        assert!(!in_repo(Path::new("sub/.GIT/hooks/pre-commit")));
        assert!(!in_repo(Path::new("")));
    }
}
