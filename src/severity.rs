//! How much a thing found in the change matters: one scale for a unit's
//! level and a statement's risk.
//!
//! The reviewer sets one severity for the review (`zp`; `1zp` high, `2zp`
//! medium and up, `3zp` all). What is below it is not listed. It is kept
//! with the review.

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

impl Severity {
    /// The settings in the order their numbers name them: `1` high, `2`
    /// medium and up, `3` all.
    pub const SETTINGS: [Severity; 3] = [Severity::High, Severity::Medium, Severity::Low];

    /// `low`, `medium`, `high`.
    pub fn word(self) -> &'static str {
        match self {
            Severity::Low => "low",
            Severity::Medium => "medium",
            Severity::High => "high",
        }
    }

    /// Its name as a setting: what is listed with it.
    pub fn setting(self) -> &'static str {
        match self {
            Severity::Low => "all",
            Severity::Medium => "medium+",
            Severity::High => "high",
        }
    }

    /// The setting a number names (`1`, `2`, `3`).
    pub fn from_number(n: u32) -> Option<Severity> {
        Severity::SETTINGS.get(n.checked_sub(1)? as usize).copied()
    }

    /// The setting after this one: all, medium and up, high, all again.
    pub fn next(self) -> Severity {
        match self {
            Severity::Low => Severity::Medium,
            Severity::Medium => Severity::High,
            Severity::High => Severity::Low,
        }
    }

    /// With this as the setting, is something of severity `s` listed?
    pub fn lists(self, s: Severity) -> bool {
        s >= self
    }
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
    fn a_setting_lists_its_severity_and_up() {
        assert!(Severity::Low.lists(Severity::Low));
        assert!(Severity::Medium.lists(Severity::High));
        assert!(Severity::Medium.lists(Severity::Medium));
        assert!(!Severity::Medium.lists(Severity::Low));
        assert!(!Severity::High.lists(Severity::Medium));
    }

    #[test]
    fn the_numbers_name_high_medium_and_all() {
        assert_eq!(Severity::from_number(1), Some(Severity::High));
        assert_eq!(Severity::from_number(2), Some(Severity::Medium));
        assert_eq!(Severity::from_number(3), Some(Severity::Low));
        assert_eq!(Severity::from_number(0), None);
        assert_eq!(Severity::from_number(4), None);
    }

    #[test]
    fn levels_and_risks_are_on_one_scale() {
        assert_eq!(Severity::from(Level::Attention), Severity::High);
        assert_eq!(Severity::from(Level::Look), Severity::Medium);
        assert_eq!(Severity::from(Level::Same), Severity::Low);
        assert_eq!(Severity::from(Risk::Medium), Severity::Medium);
    }

    #[test]
    fn next_goes_round_from_all_to_high() {
        assert_eq!(Severity::Low.next(), Severity::Medium);
        assert_eq!(Severity::Medium.next(), Severity::High);
        assert_eq!(Severity::High.next(), Severity::Low);
    }
}
