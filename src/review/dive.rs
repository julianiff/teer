//! Agent questions asked about a unit (the "dive" naming is kept here): the
//! ask tile's recommendation and tools.

use std::sync::Arc;

use tokio::sync::mpsc::UnboundedSender;

use super::model::{DiveKind, DiveResult, Review, SessionRef, Unit};
use super::prompts;
use crate::agent::AgentAdapter;
use crate::fix::Proposal;
use crate::git::ChangedFile;

/// What came back about unit `id`. `fingerprint` is the unit's code as it
/// was asked about: an answer holds for that code only (see
/// [`Review::is_current`]).
#[derive(Debug, Clone, PartialEq)]
pub enum DiveEvent {
    Ready {
        id: String,
        fingerprint: String,
        kind: DiveKind,
        text: String,
        sources: Vec<String>,
    },
    Failed {
        id: String,
        fingerprint: String,
        kind: DiveKind,
        error: String,
    },
    /// What a long question is doing now (Behavior), for the tab. Not stored.
    Progress {
        id: String,
        kind: DiveKind,
        text: String,
    },
    /// A proposed change (`DiveKind::Fix`): `text` is its summary.
    Proposed {
        id: String,
        fingerprint: String,
        text: String,
        proposal: Box<Proposal>,
    },
}

impl DiveEvent {
    /// The unit an answer or a failure is about, and its code then; `None`
    /// for progress, which isn't kept.
    pub fn asked_on(&self) -> Option<(&str, &str)> {
        match self {
            DiveEvent::Ready {
                id, fingerprint, ..
            }
            | DiveEvent::Failed {
                id, fingerprint, ..
            }
            | DiveEvent::Proposed {
                id, fingerprint, ..
            } => Some((id, fingerprint)),
            DiveEvent::Progress { .. } => None,
        }
    }
}

/// Whether a dive of this kind may use the web.
pub fn uses_web(kind: DiveKind) -> bool {
    kind == DiveKind::Recommend
}

fn parse_answer(v: &serde_json::Value) -> Result<(String, Vec<String>), String> {
    let text = v
        .get("text")
        .and_then(|t| t.as_str())
        .map(crate::util::sanitize_agent_text)
        .unwrap_or_default();
    if text.trim().is_empty() {
        return Err("the agent returned no answer".into());
    }
    let sources = v
        .get("sources")
        .and_then(|s| s.as_array())
        .map(|a| crate::util::clean_sources(a.iter().filter_map(|x| x.as_str())))
        .unwrap_or_default();
    Ok((text, sources))
}

/// Ask the agent one question about `unit` and send the outcome.
/// Web access is only granted for kinds that need it, and only if `web`.
#[allow(clippy::too_many_arguments)]
pub async fn run_dive(
    adapter: Arc<dyn AgentAdapter>,
    session: SessionRef,
    unit: Unit,
    file: ChangedFile,
    kind: DiveKind,
    web: bool,
    tx: UnboundedSender<DiveEvent>,
) {
    let prompt = prompts::dive_prompt(kind, &unit, &file);
    let web = web && uses_web(kind);
    let ev = match adapter
        .ask_dive(&session, &prompt, &prompts::dive_schema(), web)
        .await
    {
        Ok(v) => match parse_answer(&v) {
            Ok((text, sources)) => DiveEvent::Ready {
                id: unit.id.clone(),
                fingerprint: unit.fingerprint.clone(),
                kind,
                text,
                sources,
            },
            Err(error) => DiveEvent::Failed {
                id: unit.id.clone(),
                fingerprint: unit.fingerprint.clone(),
                kind,
                error,
            },
        },
        Err(e) => DiveEvent::Failed {
            id: unit.id.clone(),
            fingerprint: unit.fingerprint.clone(),
            kind,
            error: format!("{e:#}"),
        },
    };
    let _ = tx.send(ev);
}

impl Review {
    /// The proposed change of unit `id`, when it has one.
    pub fn proposal_mut(&mut self, id: &str) -> Option<&mut Proposal> {
        self.unit_mut(id)?
            .dive
            .results
            .get_mut(&DiveKind::Fix)?
            .proposal
            .as_mut()
    }

    /// Is `ev` about the code of its unit as it is now? An answer asked
    /// about code a re-run changed since (or about a unit it removed) is
    /// not, and is dropped.
    pub fn is_current(&self, ev: &DiveEvent) -> bool {
        ev.asked_on().is_none_or(|(id, fingerprint)| {
            self.unit(id).is_some_and(|u| u.fingerprint == fingerprint)
        })
    }

    /// Store a dive answer, or clear the pending marker when it failed.
    /// Returns whether anything changed (false for an unknown unit). An
    /// answer that isn't [current](Review::is_current) is dropped: the unit
    /// keeps no result of it, so it is asked again about the code it has.
    pub fn apply_dive(&mut self, ev: &DiveEvent) -> bool {
        if !self.is_current(ev) {
            return false;
        }
        match ev {
            DiveEvent::Ready {
                id,
                kind,
                text,
                sources,
                ..
            } => {
                let Some(u) = self.unit_mut(id) else {
                    return false;
                };
                u.dive_pending.remove(kind);
                u.dive.results.insert(
                    *kind,
                    DiveResult {
                        text: text.clone(),
                        sources: sources.clone(),
                        proposal: None,
                    },
                );
                true
            }
            DiveEvent::Proposed {
                id, text, proposal, ..
            } => {
                let Some(u) = self.unit_mut(id) else {
                    return false;
                };
                u.dive_pending.remove(&DiveKind::Fix);
                u.dive.results.insert(
                    DiveKind::Fix,
                    DiveResult {
                        text: text.clone(),
                        proposal: Some((**proposal).clone()),
                        ..Default::default()
                    },
                );
                true
            }
            DiveEvent::Failed {
                id, kind, error, ..
            } => {
                crate::log::write(&format!("dive {kind:?} for {id} failed: {error}"));
                let Some(u) = self.unit_mut(id) else {
                    return false;
                };
                u.dive_pending.remove(kind)
            }
            DiveEvent::Progress { .. } => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::review::model::{Decision, Unit};

    pub(super) fn review() -> Review {
        let u: Unit = serde_json::from_value(serde_json::json!({
            "id": "a::f", "file": "a.rs", "symbol": "f", "kind": "Function",
            "status": "Changed", "old_range": null, "new_range": null,
            "fingerprint": "x", "changes": [], "callers": [], "callees": [],
            "decision": "Investigate"
        }))
        .unwrap();
        Review {
            id: "r".into(),
            repo_root: Default::default(),
            base: String::new(),
            head: String::new(),
            head_commit: String::new(),
            agent_session: None,
            pr: None,
            intent: Default::default(),
            created_at: chrono::Utc::now(),
            files: Vec::new(),
            units: vec![u],
            skipped: Vec::new(),
            graph: Default::default(),
            questions: Vec::new(),
            version: 0,
            history: Default::default(),
            branch: None,
            cursor: None,
            severity: None,
            flow: Default::default(),
        }
    }

    #[test]
    fn ready_stores_result_and_clears_pending() {
        let mut r = review();
        r.units[0].dive_pending.insert(DiveKind::Recommend);
        let ev = DiveEvent::Ready {
            id: "a::f".into(),
            fingerprint: "x".into(),
            kind: DiveKind::Recommend,
            text: "why".into(),
            sources: vec!["a.rs:1".into()],
        };
        assert!(r.apply_dive(&ev));
        let u = &r.units[0];
        assert!(u.dive_pending.is_empty());
        assert_eq!(u.dive.results[&DiveKind::Recommend].text, "why");
        assert_eq!(u.dive.results[&DiveKind::Recommend].sources, ["a.rs:1"]);
        assert_eq!(u.decision, Decision::Investigate);
    }

    #[test]
    fn failed_clears_pending_only() {
        let mut r = review();
        r.units[0].dive_pending.insert(DiveKind::Recommend);
        let ev = DiveEvent::Failed {
            id: "a::f".into(),
            fingerprint: "x".into(),
            kind: DiveKind::Recommend,
            error: "boom".into(),
        };
        assert!(r.apply_dive(&ev));
        assert!(r.units[0].dive_pending.is_empty());
        assert!(r.units[0].dive.results.is_empty());
        // Nothing was pending any more: no change.
        assert!(!r.apply_dive(&ev));
    }

    #[test]
    fn unknown_unit_changes_nothing() {
        let mut r = review();
        let ev = DiveEvent::Ready {
            id: "nope".into(),
            fingerprint: "x".into(),
            kind: DiveKind::Recommend,
            text: String::new(),
            sources: vec![],
        };
        assert!(!r.apply_dive(&ev));
    }

    /// Asked about code a re-run changed since: the answer, or the failure,
    /// leaves the unit as the re-run made it, asked again (pending) or not.
    #[test]
    fn an_answer_about_code_that_changed_since_is_dropped() {
        let mut r = review();
        r.units[0].fingerprint = "y".into();
        r.units[0].dive_pending.insert(DiveKind::Recommend);
        let ready = DiveEvent::Ready {
            id: "a::f".into(),
            fingerprint: "x".into(),
            kind: DiveKind::Recommend,
            text: "about the old code".into(),
            sources: vec![],
        };
        let failed = DiveEvent::Failed {
            id: "a::f".into(),
            fingerprint: "x".into(),
            kind: DiveKind::Recommend,
            error: "boom".into(),
        };
        for ev in [&ready, &failed] {
            assert!(!r.is_current(ev));
            assert!(!r.apply_dive(ev));
            assert!(r.units[0].dive.results.is_empty());
            assert!(r.units[0].dive_pending.contains(&DiveKind::Recommend));
        }
    }
}

#[cfg(test)]
fn tests_review() -> Review {
    tests::review()
}

#[cfg(test)]
mod run_tests {
    use super::*;
    use crate::agent::mock::{MockAdapter, dive_responder};

    fn unit() -> Unit {
        serde_json::from_value(serde_json::json!({
            "id": "a::f", "file": "a.rs", "symbol": "f", "kind": "Function",
            "status": "Changed", "old_range": null, "new_range": null,
            "fingerprint": "x", "changes": [], "callers": [], "callees": [],
            "decision": "Investigate"
        }))
        .unwrap()
    }

    fn file() -> ChangedFile {
        ChangedFile {
            path: "a.rs".into(),
            old_path: None,
            status: crate::git::FileStatus::Modified,
            old_content: None,
            new_content: None,
        }
    }

    async fn dive(m: &MockAdapter, kind: DiveKind, web: bool) -> DiveEvent {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let session = SessionRef::fresh("mock", ".".into());
        run_dive(Arc::new(m.clone()), session, unit(), file(), kind, web, tx).await;
        rx.recv().await.unwrap()
    }

    #[tokio::test]
    async fn recommend_is_ready_and_may_use_the_web() {
        let m = MockAdapter::new(dive_responder);
        match dive(&m, DiveKind::Recommend, true).await {
            DiveEvent::Ready {
                id,
                fingerprint,
                kind,
                text,
                sources,
            } => {
                assert_eq!((id.as_str(), kind), ("a::f", DiveKind::Recommend));
                assert_eq!(fingerprint, "x", "the code it was asked about");
                assert!(text.starts_with("mock"));
                assert_eq!(sources.len(), 2);
            }
            other => panic!("{other:?}"),
        }
        // Web off stays off.
        dive(&m, DiveKind::Recommend, false).await;
        assert_eq!(*m.web_calls.lock().unwrap(), [true, false]);
    }

    #[tokio::test]
    async fn failure_and_malformed_output_fail() {
        let m = MockAdapter::new(|_, _| anyhow::bail!("boom"));
        assert!(matches!(
            dive(&m, DiveKind::Recommend, false).await,
            DiveEvent::Failed { error, .. } if error.contains("boom")
        ));
        let m = MockAdapter::new(|_, _| Ok(serde_json::json!({"text": 5})));
        assert!(matches!(
            dive(&m, DiveKind::Recommend, false).await,
            DiveEvent::Failed { .. }
        ));
    }

    #[tokio::test]
    async fn output_is_sanitized_and_applied() {
        let m = MockAdapter::new(|_, _| {
            Ok(serde_json::json!({
                "text": "\u{1b}[31mbad\u{1b}[0m",
                "sources": ["https://a.dev", "bad source with://", 7]
            }))
        });
        let ev = dive(&m, DiveKind::Recommend, true).await;
        let mut r = crate::review::dive::tests_review();
        r.units[0].dive_pending.insert(DiveKind::Recommend);
        assert!(r.apply_dive(&ev));
        let res = &r.units[0].dive.results[&DiveKind::Recommend];
        assert_eq!(res.text, "bad");
        assert_eq!(res.sources, ["https://a.dev"]);
        assert!(r.units[0].dive_pending.is_empty());
    }
}
