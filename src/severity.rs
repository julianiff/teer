//! How much a thing found in the change matters: one scale for a unit's
//! level and a statement's risk.
//!
//! A review keeps one severity as a setting (`Review::severity`).

use serde::{Deserialize, Serialize};

use crate::review::attention::Level;
use crate::review::model::Risk;

#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default, Serialize, Deserialize,
)]
#[serde(rename_all = "lowercase")]
pub enum Severity {
    /// As a setting: everything.
    #[default]
    Low,
    Medium,
    High,
}

impl From<Level> for Severity {
    fn from(l: Level) -> Severity {
        match l {
            Level::Attention => Severity::High,
            Level::Look => Severity::Medium,
            Level::Routine | Level::Same => Severity::Low,
        }
    }
}

impl From<Risk> for Severity {
    fn from(r: Risk) -> Severity {
        match r {
            Risk::High => Severity::High,
            Risk::Medium => Severity::Medium,
            Risk::Low => Severity::Low,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn levels_and_risks_are_on_one_scale() {
        assert_eq!(Severity::from(Level::Attention), Severity::High);
        assert_eq!(Severity::from(Level::Look), Severity::Medium);
        assert_eq!(Severity::from(Level::Same), Severity::Low);
        assert_eq!(Severity::from(Risk::Medium), Severity::Medium);
    }
}
