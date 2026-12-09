//! Preparing a review: ask the agent about each changed unit, a few
//! requests at a time, validating every claim as it arrives.

use std::sync::Arc;

use futures::StreamExt;
use tokio::sync::mpsc::UnboundedSender;

use super::intent::Brief;
use super::model::{Change, Cost, SessionRef, Unit, Unmentioned};
use super::prompts;
use super::validate::{
    Dropped, log_dropped, validate_changes, validate_cost, validate_explain, validate_summary,
    validate_unmentioned,
};
use crate::agent::AgentAdapter;
use crate::git::ChangedFile;

// Events are short-lived and moved once; boxing would only add noise.
#[allow(clippy::large_enum_variant)]
/// What came back about unit `id`. `fingerprint` is the unit's code as it
/// was asked about: the answer holds for that code only (see
/// `Review::apply`).
#[derive(Debug, Clone)]
pub enum PrepareEvent {
    Ready {
        id: String,
        fingerprint: String,
        changes: Vec<Change>,
        summary: Option<String>,
        /// The unit in a glance (`Unit::explain`).
        explain: Option<String>,
        /// Undoing it would be costly, with the lines that show it.
        cost: Option<Cost>,
        /// A change the commit messages and the PR description don't mention.
        unmentioned: Option<Unmentioned>,
        dropped: Vec<Dropped>,
    },
    Failed {
        id: String,
        fingerprint: String,
        error: String,
    },
}

/// Units up to this many lines share a request with others.
const SMALL_UNIT: u32 = 40;
const BATCH_LINES: u32 = 160;
const BATCH_UNITS: usize = 6;

/// The unit's own lines: its nested units go folded to one line each.
fn unit_lines(u: &Unit) -> u32 {
    use crate::review::model::Side;
    u.own_len(Side::Old).max(u.own_len(Side::New))
}

/// Group units into requests: large units alone, small ones together
/// (same file first, in source order).
pub fn batches(units: &[(Unit, ChangedFile)]) -> Vec<Vec<usize>> {
    let mut order: Vec<usize> = (0..units.len()).collect();
    order.sort_by_key(|&i| (units[i].0.file.clone(), units[i].0.display_line()));
    let mut out: Vec<Vec<usize>> = Vec::new();
    let mut cur: Vec<usize> = Vec::new();
    let mut cur_lines = 0;
    for i in order {
        let lines = unit_lines(&units[i].0);
        if lines > SMALL_UNIT {
            out.push(vec![i]);
            continue;
        }
        if !cur.is_empty() && (cur_lines + lines > BATCH_LINES || cur.len() >= BATCH_UNITS) {
            out.push(std::mem::take(&mut cur));
            cur_lines = 0;
        }
        cur.push(i);
        cur_lines += lines;
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

async fn run_batch(
    adapter: Arc<dyn AgentAdapter>,
    session: SessionRef,
    units: Vec<(Unit, ChangedFile)>,
    brief: Arc<Brief>,
    tx: UnboundedSender<PrepareEvent>,
) {
    // Nobody listens any more (teer quit): ask nothing new.
    if tx.is_closed() {
        return;
    }
    let refs: Vec<(&Unit, &ChangedFile)> = units.iter().map(|(u, f)| (u, f)).collect();
    let prompt = prompts::units_prompt(&refs, &brief);
    let intent = prompts::has_intent(&refs, &brief);
    let answer = adapter
        .ask_prepare(&session, &prompt, &prompts::units_schema(intent))
        .await;
    let answer = match answer {
        Ok(a) => a,
        Err(e) => {
            for (u, _) in &units {
                let _ = tx.send(PrepareEvent::Failed {
                    id: u.id.clone(),
                    fingerprint: u.fingerprint.clone(),
                    error: format!("{e:#}"),
                });
            }
            return;
        }
    };
    let items = answer["units"].as_array().cloned().unwrap_or_default();
    for (u, _) in &units {
        let Some(item) = items
            .iter()
            .find(|i| i["id"].as_str() == Some(u.id.as_str()))
        else {
            let _ = tx.send(PrepareEvent::Failed {
                id: u.id.clone(),
                fingerprint: u.fingerprint.clone(),
                error: "agent returned nothing for this unit".into(),
            });
            continue;
        };
        let (changes, mut dropped) = validate_changes(u, &item["changes"]);
        let (cost, cost_dropped) = validate_cost(u, &item["undo"]);
        dropped.extend(cost_dropped);
        // Only where the author said something about the unit.
        let (unmentioned, gap_dropped) = if intent && brief.covers(&u.id) {
            validate_unmentioned(u, &item["unmentioned"])
        } else {
            (None, None)
        };
        dropped.extend(gap_dropped);
        log_dropped("claim for", &dropped);
        let summary = validate_summary(&item["summary"]);
        let explain = validate_explain(&item["explain"]);
        let _ = tx.send(PrepareEvent::Ready {
            id: u.id.clone(),
            fingerprint: u.fingerprint.clone(),
            changes,
            summary,
            explain,
            cost,
            unmentioned,
            dropped,
        });
    }
}

/// Prepare `units`, sending one event per unit as soon as its batch is
/// done. `brief` is what the author said the change is for
/// (`Review::brief`): the agent may then name a change they don't mention.
pub async fn prepare(
    adapter: Arc<dyn AgentAdapter>,
    session: SessionRef,
    units: Vec<(Unit, ChangedFile)>,
    concurrency: usize,
    brief: Arc<Brief>,
    tx: UnboundedSender<PrepareEvent>,
) {
    let groups = batches(&units);
    let jobs = groups.into_iter().map(|g| {
        let batch: Vec<(Unit, ChangedFile)> = g.iter().map(|&i| units[i].clone()).collect();
        run_batch(
            adapter.clone(),
            session.clone(),
            batch,
            brief.clone(),
            tx.clone(),
        )
    });
    futures::stream::iter(jobs)
        .buffer_unordered(concurrency.max(1))
        .for_each(|()| async {})
        .await;
}
