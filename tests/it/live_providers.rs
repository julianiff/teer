//! Live checks of the provider other than Claude Code. Ignored by default;
//! they cost tokens.
//!
//! ```sh
//! # Codex, logged in (models from `codex debug models`):
//! TEER_LIVE_CODEX_FAST=gpt-6.1-terra \
//!   cargo test --test it live_providers::codex -- --ignored --nocapture
//! ```

use std::sync::Arc;

use teer::agent::codex::CodexAdapter;
use teer::agent::{AgentAdapter, PrepareModel};
use teer::review::model::SessionRef;

fn env(k: &str) -> Option<String> {
    std::env::var(k).ok().filter(|v| !v.is_empty())
}

fn model(name: Option<String>, effort: &str) -> PrepareModel {
    PrepareModel {
        model: name,
        effort: Some(effort.into()).filter(|e: &String| !e.is_empty()),
    }
}

/// Codex's strict mode takes every schema teer asks with, made strict.
#[tokio::test]
#[ignore]
async fn codex_takes_every_schema() {
    use teer::review::prompts as p;
    let schemas = [
        ("units", p::units_schema(true)),
        ("commit", p::commit_message_schema()),
    ];
    let d = tempfile::tempdir().unwrap();
    let adapter = Arc::new(CodexAdapter {
        prepare: model(env("TEER_LIVE_CODEX_FAST"), "low"),
        ..CodexAdapter::default()
    });
    let session = SessionRef::fresh("codex", d.path().to_path_buf());
    let asks = schemas.iter().map(|(name, schema)| {
        let (adapter, session) = (adapter.clone(), session.clone());
        async move {
            let prompt = "Schema test: answer with the smallest valid JSON object: empty arrays, \
one-word strings, the first enum value. Do not use tools.";
            (*name, adapter.ask_prepare(&session, prompt, schema).await)
        }
    });
    let mut failed = Vec::new();
    for (name, r) in futures::future::join_all(asks).await {
        match r {
            Ok(v) => println!("{name}: ok {v}"),
            Err(e) => {
                println!("{name}: FAILED {e:#}");
                failed.push(name);
            }
        }
    }
    assert!(failed.is_empty(), "{failed:?}");
}
