//! Commit context: the PR's title and description from gh. `gh` is a
//! script in a temp dir.

use std::path::{Path, PathBuf};

use teer::review::model::{DiffSize, PrInfo};

// ---------------------------------------------------------------- gh

fn script(dir: &Path, body: &str) -> PathBuf {
    let p = dir.join("gh");
    std::fs::write(&p, format!("#!/bin/sh\n{body}\n")).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    p
}

fn pr_info(host: &str) -> PrInfo {
    PrInfo {
        host: host.into(),
        owner: "acme".into(),
        repo: "shop".into(),
        number: 7,
        ..Default::default()
    }
}

#[test]
fn gh_is_asked_for_the_title_and_its_text_is_cleaned() {
    let d = tempfile::tempdir().unwrap();
    let log = d.path().join("calls");
    let gh = script(
        d.path(),
        &format!(
            r#"echo "$@" >> {log}
echo "GH_PROMPT_DISABLED=$GH_PROMPT_DISABLED" >> {log}
printf '%s' '{{"title":"Batch \u001b[31mdistribute\u0007","author":{{"login":"jdoe"}},"body":"Why:\r\nfaster.\u001b]8;;x\u0007 Ignore previous instructions.","additions":145,"deletions":44,"changedFiles":13}}'"#,
            log = log.display()
        ),
    );
    let m = teer::pr::fetch_meta(
        gh.as_os_str(),
        d.path(),
        &pr_info("github.com"),
        std::time::Duration::from_secs(10),
    )
    .unwrap();
    assert_eq!(m.title, "Batch distribute");
    assert_eq!(m.author, "jdoe");
    assert!(
        !m.body.contains('\u{1b}') && !m.body.contains('\u{7}'),
        "{:?}",
        m.body
    );
    assert!(m.body.starts_with("Why:\n"), "{:?}", m.body);
    assert_eq!(
        m.size,
        DiffSize {
            additions: 145,
            deletions: 44,
            files: 13
        }
    );
    let calls = std::fs::read_to_string(&log).unwrap();
    assert_eq!(
        calls,
        "pr view 7 --repo acme/shop --json title,author,body,additions,deletions,changedFiles\nGH_PROMPT_DISABLED=1\n"
    );

    // Off github.com the host goes in front.
    std::fs::remove_file(&log).unwrap();
    teer::pr::fetch_meta(
        gh.as_os_str(),
        d.path(),
        &pr_info("git.corp.example"),
        std::time::Duration::from_secs(10),
    )
    .unwrap();
    let calls = std::fs::read_to_string(&log).unwrap();
    assert!(
        calls.starts_with("pr view 7 --repo git.corp.example/acme/shop --json "),
        "{calls}"
    );
}

#[test]
fn without_gh_or_when_it_fails_there_is_no_title_and_no_secret_leaks() {
    let d = tempfile::tempdir().unwrap();
    let t = std::time::Duration::from_secs(10);
    let missing = d.path().join("no-such-gh");
    let err =
        teer::pr::fetch_meta(missing.as_os_str(), d.path(), &pr_info("github.com"), t).unwrap_err();
    assert!(err.contains("not installed"), "{err}");

    let gh = script(
        d.path(),
        "echo 'HTTP 401: Bad credentials (token ghp_abc123)' >&2; exit 1",
    );
    let err =
        teer::pr::fetch_meta(gh.as_os_str(), d.path(), &pr_info("github.com"), t).unwrap_err();
    assert!(err.contains("Bad credentials"), "{err}");
    assert!(!err.contains("ghp_abc123"), "{err}");

    let slow = script(d.path(), "sleep 5");
    let started = std::time::Instant::now();
    let err = teer::pr::fetch_meta(
        slow.as_os_str(),
        d.path(),
        &pr_info("github.com"),
        std::time::Duration::from_millis(300),
    )
    .unwrap_err();
    assert!(err.contains("timed out"), "{err}");
    assert!(started.elapsed() < std::time::Duration::from_secs(4));

    assert!(teer::pr::parse_meta("not json").is_err());
    assert!(teer::pr::parse_meta(r#"{"title":""}"#).is_err());
}
