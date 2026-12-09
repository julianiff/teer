//! The fix rounds of a review: the reviewer flags what is wrong, the
//! action `send` gives what is flagged to their agent, and teer checks
//! the change again when the agent is done. What the agent changed comes
//! back to be reviewed; what it left as it was is marked *not fixed*.
//! What is kept with the review is here: the round, and what went out
//! last.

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
}

impl Flow {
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
}
