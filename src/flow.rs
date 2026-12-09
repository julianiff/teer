//! The fix rounds of a review: the reviewer flags what is wrong (`f`),
//! `M` sends what is flagged to their agent, teer waits for its changes
//! and checks the change again. What the agent changed comes back to be
//! reviewed; what it left as it was is marked *not fixed* in the queue.
//!
//! Nothing is sent without the key, and the severity (`zp`, see
//! [`crate::severity`]) limits what goes out: only what is listed. What
//! is kept with the review is here: the round, and what went out last.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

/// The fix rounds of a review so far. Kept with the review.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Flow {
    /// Fix rounds so far: how often flagged units went to the agent.
    pub round: u32,
    /// A round is out: the agent has the units of `sent`, and the next
    /// re-run ends it.
    pub fixing: bool,
    /// The units that went out last, by id.
    pub sent: Vec<String>,
    /// Of those, once the round ended: the ones the agent changed, for
    /// the reviewer to check.
    pub fixed: Vec<String>,
    /// And the ones it left as they were.
    pub not_fixed: Vec<String>,
    /// Who started the round that went out last: the round the loop
    /// without a human (`server::fixloop`) started last, as `round`
    /// counted it; 0 when it started none. A round after it is the
    /// reviewer's own.
    #[serde(skip_serializing_if = "is_zero")]
    pub auto_round: u32,
    /// Rounds the loop started one after the other: the agent's stop
    /// that ends one may start the next. `[loop] max_rounds` bounds them.
    #[serde(skip_serializing_if = "is_zero")]
    pub auto_rounds: u32,
    /// What the loop told the agent, by unit id: the finding that started
    /// a round. The same finding on the same code never goes out twice.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub told: BTreeMap<String, Told>,
}

fn is_zero(n: &u32) -> bool {
    *n == 0
}

/// A finding the loop without a human sent to the agent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Told {
    /// What it said about the unit.
    pub finding: String,
    /// The unit's code then (`Unit::fingerprint`): another one now means
    /// the agent changed it.
    pub fingerprint: String,
}

impl Flow {
    /// The round that went out last was started by the loop without a
    /// human, not by the reviewer.
    pub fn by_loop(&self) -> bool {
        self.round > 0 && self.auto_round == self.round
    }

    /// Nothing went out yet: not worth keeping.
    pub fn is_fresh(&self) -> bool {
        *self == Flow::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_flow_with_a_round_is_kept_and_a_fresh_one_is_not() {
        assert!(Flow::default().is_fresh());
        let f = Flow {
            round: 1,
            ..Flow::default()
        };
        assert!(!f.is_fresh());
        let back: Flow = serde_json::from_str(&serde_json::to_string(&f).unwrap()).unwrap();
        assert_eq!(back, f);
    }

    #[test]
    fn the_last_round_is_the_loops_until_the_reviewer_sends_one() {
        let mut f = Flow::default();
        assert!(!f.by_loop(), "no round yet");
        f.round = 1;
        assert!(!f.by_loop(), "the reviewer's");
        f.round = 2;
        f.auto_round = 2;
        assert!(f.by_loop());
        f.round = 3;
        assert!(!f.by_loop(), "the reviewer sent one after it");
        // A flow the loop never touched is saved as it was before.
        let plain = Flow {
            round: 1,
            ..Flow::default()
        };
        let saved = serde_json::to_string(&plain).unwrap();
        assert!(
            !saved.contains("auto") && !saved.contains("told"),
            "{saved}"
        );
    }
}
