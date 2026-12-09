//! What is written into a unit's code change, under the rows it cites: a
//! [`Comment`] each. They answer what the change does, and whether it is
//! right: each statement under its risk; then what is expensive to undo
//! and what the author didn't mention.
//!
//! Only data the review already holds: no agent is asked.

use super::model::{Change, LineRef, Marker, Risk, Unit};

/// What kind of finding a comment is: who said it, and as what.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Source {
    /// A statement of the agent about what the change does.
    Statement,
    /// The agent's word that undoing the change would be costly.
    Cost,
    /// The agent's word that the author left a behavior change out.
    Unmentioned,
}

impl Source {
    pub const ALL: [Source; 3] = [Source::Statement, Source::Cost, Source::Unmentioned];

    /// `statement`, `expensive to undo`, `not mentioned`.
    pub fn word(self) -> &'static str {
        match self {
            Source::Statement => "statement",
            Source::Cost => "expensive to undo",
            Source::Unmentioned => "not mentioned",
        }
    }
}

/// One card in the code: a finding.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Comment {
    pub source: Source,
    /// What tells it from the unit's other findings while it says the
    /// same: a short hash of its source and its words.
    pub key: String,
    /// The reviewer's mark (`+` `-`): useful, not useful, or none.
    pub useful: Option<bool>,
    /// On the card's top border: `medium`, `sink · injection · high`.
    pub title: String,
    /// How much it weighs, when it says so: the title's colour.
    pub risk: Option<Risk>,
    /// A statement's `+ ~ −`; nothing for the rest.
    pub marker: Option<Marker>,
    /// The card's text, a paragraph each. Never empty.
    pub text: Vec<String>,
    /// The lines it is about: it is written under the last one shown.
    pub evidence: Vec<LineRef>,
}

/// The comments of `u`, in the order they are written in where several
/// sit under one row: the statements under their risk, then everything
/// else there is to judge about the unit that has lines.
pub fn comments(u: &Unit) -> Vec<Comment> {
    let mut out = Vec::new();
    statements(u, &mut out);
    if let Some(cost) = &u.checks.cost {
        out.push(Comment {
            source: Source::Cost,
            key: key(Source::Cost, &cost.why),
            useful: None,
            title: "expensive to undo".into(),
            risk: Some(Risk::High),
            marker: None,
            text: vec![cost.why.clone()],
            evidence: cost.evidence.clone(),
        });
    }
    if let Some(un) = &u.checks.unmentioned {
        out.push(Comment {
            source: Source::Unmentioned,
            key: key(Source::Unmentioned, &un.text),
            useful: None,
            title: "not mentioned".into(),
            risk: Some(Risk::Medium),
            marker: None,
            text: vec![
                un.text.clone(),
                "The commits and the description don't say so.".into(),
            ],
            evidence: un.evidence.clone(),
        });
    }
    for c in &mut out {
        c.useful = u.dive.useful.get(&c.key).copied();
    }
    out
}

/// A finding's key: 12 hex digits from its source and its words.
fn key(source: Source, text: &str) -> String {
    let mut hash = crate::util::hash_hex(&[source.word().as_bytes(), text.as_bytes()]);
    hash.truncate(12);
    hash
}

/// The agent's statements, once it has made them, each under its risk.
fn statements(u: &Unit, out: &mut Vec<Comment>) {
    if u.prep != super::model::Prep::Ready {
        return;
    }
    out.extend(u.changes.iter().map(statement));
}

fn statement(c: &Change) -> Comment {
    Comment {
        source: Source::Statement,
        key: key(Source::Statement, &c.statement),
        useful: None,
        title: c.risk.word().to_string(),
        risk: Some(c.risk),
        marker: Some(c.marker),
        text: vec![c.statement.clone()],
        evidence: c.evidence.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::review::model::{Checks, Cost, Prep, Side};

    fn unit() -> Unit {
        let mut u: Unit = serde_json::from_value(serde_json::json!({
            "id": "a.rs::f", "file": "a.rs", "symbol": "f", "kind": "Function",
            "status": "Changed", "old_range": {"start": 10, "end": 30},
            "new_range": {"start": 10, "end": 30},
            "fingerprint": "x", "changes": [], "callers": [], "callees": [],
            "decision": "Pending"
        }))
        .unwrap();
        u.prep = Prep::Ready;
        u.changes = vec![Change {
            marker: Marker::Changed,
            statement: "Loads the asset before the permission test".into(),
            evidence: vec![LineRef {
                side: Side::New,
                line: 12,
            }],
            risk: Risk::Medium,
        }];
        u
    }

    fn titles(u: &Unit) -> Vec<String> {
        comments(u).into_iter().map(|c| c.title).collect()
    }

    #[test]
    fn review_has_the_statements_with_their_marker() {
        let got = comments(&unit());
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].text, ["Loads the asset before the permission test"]);
        assert_eq!(got[0].marker, Some(Marker::Changed));
    }

    #[test]
    fn nothing_is_said_before_the_agent_has() {
        let mut u = unit();
        u.prep = Prep::Pending;
        assert!(comments(&u).is_empty());
    }

    #[test]
    fn review_titles_a_statement_with_its_risk() {
        let mut u = unit();
        assert_eq!(titles(&u), ["medium"]);
        u.checks = Checks {
            cost: Some(Cost {
                why: "Rollback deletes the workflows.".into(),
                evidence: vec![LineRef {
                    side: Side::New,
                    line: 25,
                }],
            }),
            ..Checks::default()
        };
        let got = comments(&u);
        assert_eq!(
            got.iter().map(|c| c.title.as_str()).collect::<Vec<_>>(),
            ["medium", "expensive to undo"]
        );
        assert_eq!(got[1].marker, None);
    }
}
