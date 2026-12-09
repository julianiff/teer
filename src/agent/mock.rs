//! A scriptable adapter for tests. Records everything sent to it.

use std::path::Path;
use std::sync::{Arc, Mutex};

use anyhow::Result;
use async_trait::async_trait;
use serde_json::Value;

use super::{AgentAdapter, SessionInfo};
use crate::review::model::SessionRef;

type Responder = dyn Fn(&str, &Value) -> Result<Value> + Send + Sync;

#[derive(Clone)]
pub struct MockAdapter {
    pub sessions: Vec<SessionInfo>,
    responder: Arc<Responder>,
    /// Prompts received by `ask_structured`.
    pub prompts: Arc<Mutex<Vec<String>>>,
    /// The `web` flag of every `ask_dive` call.
    pub web_calls: Arc<Mutex<Vec<bool>>>,
    /// How many questions came through `ask_prepare`.
    pub prepare_calls: Arc<Mutex<usize>>,
}

impl MockAdapter {
    pub fn new(responder: impl Fn(&str, &Value) -> Result<Value> + Send + Sync + 'static) -> Self {
        MockAdapter {
            sessions: Vec::new(),
            responder: Arc::new(responder),
            prompts: Arc::default(),
            web_calls: Arc::default(),
            prepare_calls: Arc::default(),
        }
    }
}

#[async_trait]
impl AgentAdapter for MockAdapter {
    fn list_sessions(&self, _repo: &Path) -> Result<Vec<SessionInfo>> {
        Ok(self.sessions.clone())
    }

    async fn ask_structured(&self, _s: &SessionRef, prompt: &str, schema: &Value) -> Result<Value> {
        self.prompts.lock().unwrap().push(prompt.to_string());
        (self.responder)(prompt, schema)
    }

    async fn ask_dive(
        &self,
        s: &SessionRef,
        prompt: &str,
        schema: &Value,
        web: bool,
    ) -> Result<Value> {
        self.web_calls.lock().unwrap().push(web);
        self.ask_structured(s, prompt, schema).await
    }

    async fn ask_prepare(&self, s: &SessionRef, prompt: &str, schema: &Value) -> Result<Value> {
        *self.prepare_calls.lock().unwrap() += 1;
        self.ask_structured(s, prompt, schema).await
    }
}
