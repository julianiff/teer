//! The wire contract of the server: an action reads as the contract shows it.

use serde_json::json;
use teer::proto::{Action, Target};

#[test]
fn an_open_target_reads_as_the_contract_shows_it() {
    let open: Action = serde_json::from_value(json!({
        "name": "open",
        "target": {"kind": "pr", "url": "https://github.com/o/r/pull/7"},
    }))
    .unwrap();
    let target = Target::Pr {
        url: "https://github.com/o/r/pull/7".into(),
        repo: None,
    };
    assert_eq!(open, Action::Open { target });
}

// ---- A change while the review is built again ------------------------------------

// ---- The agent is done; a client stops following ---------------------------------

// ---- What an editor needs of a review ---------------------------------------------
