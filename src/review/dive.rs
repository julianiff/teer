//! Agent questions asked about a unit (the "dive" naming is kept here): the
//! ask tile's recommendation and tools.

use super::model::{DiveKind, Review};
use crate::fix::Proposal;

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
}
