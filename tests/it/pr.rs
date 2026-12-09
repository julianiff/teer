//! Pull requests, without a repository: what identifies a PR, what an
//! agent may do with untrusted code, and the exit code after a signal.

use std::path::PathBuf;
use std::sync::Arc;

use serde_json::json;
use teer::agent::mock::MockAdapter;
use teer::pr::{self, UntrustedCode};
use teer::review::model::SessionRef;

#[test]
fn the_port_is_part_of_the_prs_identity_but_not_of_old_keys() {
    let a = pr::parse_url("https://git.corp.example/team/svc/pull/5").unwrap();
    let b = pr::parse_url("https://git.corp.example:8443/team/svc/pull/5").unwrap();
    let c = pr::parse_url("https://git.corp.example:9443/team/svc/pull/5").unwrap();
    assert_eq!(a.port, None);
    assert_ne!(a.store_key(), b.store_key());
    assert_ne!(b.store_key(), c.store_key());
    // Remote matching stays host-based (an ssh remote has another port).
    assert!(pr::remote_url_matches(
        "git@git.corp.example:team/svc.git",
        &b
    ));
}

#[tokio::test]
async fn untrusted_reviews_never_get_web_tools() {
    use teer::agent::AgentAdapter;
    let mock = MockAdapter::new(|_, _| Ok(json!({"text": "t", "sources": []})));
    let web_calls = mock.web_calls.clone();
    let adapter = UntrustedCode(Arc::new(mock));
    let s = SessionRef::fresh("mock", PathBuf::from("/x"));
    adapter
        .ask_dive(&s, "DIVE:Visualize\n\nq", &json!({}), true)
        .await
        .unwrap();
    adapter
        .ask_dive(&s, "DIVE:Recommend\n\nq", &json!({}), true)
        .await
        .unwrap();
    assert_eq!(*web_calls.lock().unwrap(), [false, false]);
}

#[test]
fn exit_codes_follow_the_shell_convention() {
    assert_eq!(teer::cli::exit_code_for_signal(15), 143);
    assert_eq!(teer::cli::exit_code_for_signal(1), 129);
    assert_eq!(teer::cli::exit_code_for_signal(2), 130);
}
