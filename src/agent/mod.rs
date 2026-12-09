//! Agent adapters. teer talks to what prepares its reviews only through
//! [`AgentAdapter`]: Claude Code or Codex (see
//! [`crate::config::Provider`]).

pub mod claude;
pub mod codex;
pub mod commands;
pub mod live;
pub mod mock;
pub mod schema;
pub mod sessions;
pub mod ste;

use std::path::{Path, PathBuf};

use anyhow::Result;
use async_trait::async_trait;
use serde_json::Value;

use crate::review::model::SessionRef;
use live::LiveTx;

#[derive(Debug, Clone, PartialEq)]
pub struct SessionInfo {
    pub agent: String,
    pub id: String,
    pub cwd: PathBuf,
    pub title: String,
    pub last_activity: chrono::DateTime<chrono::Local>,
    /// Modified recently, or a running agent process is attached to it.
    pub open: bool,
}

impl SessionInfo {
    pub fn to_ref(&self) -> SessionRef {
        SessionRef {
            agent: self.agent.clone(),
            id: self.id.clone(),
            cwd: self.cwd.clone(),
        }
    }
}

/// A model and effort (`claude --model` / `--effort`, `codex -m` /
/// `model_reasoning_effort`, or the API's). `None` leaves the provider's
/// own default.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PrepareModel {
    pub model: Option<String>,
    pub effort: Option<String>,
}

#[async_trait]
pub trait AgentAdapter: Send + Sync {
    fn list_sessions(&self, repo: &Path) -> Result<Vec<SessionInfo>>;
    /// Ask a question in a throwaway run (a fork of the session, or a fresh
    /// headless run); the answer must match `schema`.
    async fn ask_structured(&self, s: &SessionRef, prompt: &str, schema: &Value) -> Result<Value>;
    /// A question about a flagged unit (`DiveKind`). `web` allows web search and fetch on top of
    /// the read-only repo tools; adapters without that split ignore it.
    async fn ask_dive(
        &self,
        s: &SessionRef,
        prompt: &str,
        schema: &Value,
        _web: bool,
    ) -> Result<Value> {
        self.ask_structured(s, prompt, schema).await
    }
    /// [`Self::ask_dive`] while `live` hears what the run does: the steps it
    /// takes and, where the provider streams it, the answer as it is
    /// written. Adapters that can't watch a run just ask.
    async fn ask_live(
        &self,
        s: &SessionRef,
        prompt: &str,
        schema: &Value,
        web: bool,
        _live: LiveTx,
    ) -> Result<Value> {
        self.ask_dive(s, prompt, schema, web).await
    }
    /// Describe units for the review: a fresh run (never a fork of the
    /// session), without tools (the code is in the prompt), on the
    /// preparation model. Adapters without that split ask as usual.
    async fn ask_prepare(&self, s: &SessionRef, prompt: &str, schema: &Value) -> Result<Value> {
        self.ask_structured(s, prompt, schema).await
    }
}
