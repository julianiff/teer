//! A repository (or pull request) can contain symlinks, FIFOs and devices.
//! teer must never follow them out of the repository, never block on them
//! and never read an unbounded amount from them.

#![cfg(unix)]

use std::path::Path;
use std::time::Duration;

#[test]
fn read_text_file_accepts_only_plain_files_inside_the_repo() {
    let dir = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    let root = dir.path();
    std::fs::write(root.join("ok.py"), "x = 1\n").unwrap();
    std::fs::write(root.join("big.py"), "y".repeat(100)).unwrap();
    std::fs::write(outside.path().join("o.py"), "secret").unwrap();
    std::os::unix::fs::symlink(outside.path().join("o.py"), root.join("l.py")).unwrap();
    std::os::unix::fs::symlink(outside.path(), root.join("d")).unwrap();
    std::os::unix::fs::symlink("/dev/zero", root.join("z.py")).unwrap();
    std::fs::create_dir(root.join("sub.py")).unwrap();
    std::fs::write(root.join("bin.py"), [0xff, 0xfe, 0x00]).unwrap();
    let read = |p: &str, limit| teer::git::read_text_file(root, Path::new(p), limit);
    assert_eq!(read("ok.py", 1000).as_deref(), Some("x = 1\n"));
    assert_eq!(read("big.py", 50), None, "over the limit");
    assert_eq!(read("big.py", 100).map(|s| s.len()), Some(100));
    assert_eq!(read("l.py", 1000), None, "symlink out of the repo");
    assert_eq!(read("d/o.py", 1000), None, "through a symlinked directory");
    assert_eq!(read("z.py", 1000), None, "device behind a symlink");
    assert_eq!(read("sub.py", 1000), None, "directory");
    assert_eq!(read("bin.py", 1000), None, "not UTF-8");
    assert_eq!(read("../x.py", 1000), None);
    assert_eq!(read("/etc/hosts", 1000), None);
    assert_eq!(read("missing.py", 1000), None);
}

#[test]
fn an_endless_device_is_refused_quickly() {
    // /dev/zero reports size 0; the cap must come from what is actually read.
    // (read_text_file refuses it by type; this documents that no path relies on len().)
    let dir = tempfile::tempdir().unwrap();
    std::os::unix::fs::symlink("/dev/zero", dir.path().join("z")).unwrap();
    let start = std::time::Instant::now();
    assert_eq!(
        teer::git::read_text_file(dir.path(), Path::new("z"), 1 << 20),
        None
    );
    assert!(start.elapsed() < Duration::from_secs(2));
}
