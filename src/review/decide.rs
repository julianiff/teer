//! Decisions and notes on a review, with no screen around them: what
//! the teer server applies for its clients.

use super::history::{Change, Note, NoteChange, Step};
use super::model::{Decision, Review};

/// Set each unit to its decision as one undo step. With `archive`, a unit
/// this accepts puts away its note when the code changed since it was
/// written ([`super::model::Unit::archive_note`]); the step holds that.
/// How many changed.
pub fn decide(review: &mut Review, each: &[(String, Decision)], archive: bool) -> usize {
    let mut changes = Vec::new();
    let mut notes = Vec::new();
    for (id, d) in each {
        let Some(u) = review.unit_mut(id) else {
            continue;
        };
        let before = std::mem::replace(&mut u.decision, *d);
        let accepts = *d == Decision::Accepted && before != Decision::Accepted;
        if archive && accepts && u.note_is_stale() {
            let note = Note {
                text: u.dive.note.clone(),
                on: u.dive.note_on.clone(),
            };
            u.archive_note();
            notes.push(NoteChange {
                id: id.clone(),
                before: note,
                after: Note::default(),
            });
        }
        changes.push(Change {
            id: id.clone(),
            before,
            after: *d,
        });
    }
    let n = changes.iter().filter(|c| c.before != c.after).count();
    review.history.record(Step {
        changes,
        notes,
        marks: Vec::new(),
    });
    n
}

/// Put `text` as the note on unit `id`, written on its code as it is now;
/// an empty text deletes the note. Whether the unit is there.
pub fn write_note(review: &mut Review, id: &str, text: &str) -> bool {
    let Some(u) = review.unit_mut(id) else {
        return false;
    };
    u.dive.note_on = (!text.is_empty()).then(|| u.fingerprint.clone());
    u.dive.note = text.to_string();
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::review::model::Unit;

    fn review() -> Review {
        let unit = |id: &str| -> Unit {
            serde_json::from_value(serde_json::json!({
                "id": id, "file": "a.rs", "symbol": id, "kind": "Function",
                "status": "Changed", "old_range": null, "new_range": null,
                "fingerprint": "now", "changes": [], "callers": [], "callees": [],
                "decision": "Pending"
            }))
            .unwrap()
        };
        let mut r: Review = serde_json::from_value(serde_json::json!({
            "id": "r", "repo_root": "/r", "base": "b", "head": "h", "head_commit": "c",
            "agent_session": null, "created_at": "2026-01-01T00:00:00Z",
            "files": [], "units": [], "graph": {"nodes": [], "edges": []}
        }))
        .unwrap();
        r.units = vec![unit("a"), unit("b")];
        r
    }

    #[test]
    fn a_decision_is_one_step() {
        let mut r = review();
        let each = [
            ("a".to_string(), Decision::Accepted),
            ("b".to_string(), Decision::Accepted),
        ];
        assert_eq!(decide(&mut r, &each, true), 2);
        assert_eq!(decide(&mut r, &each, true), 0, "nothing changed");
        assert_eq!(r.history.undo.len(), 1);
    }

    #[test]
    fn accepting_puts_a_note_on_changed_code_away() {
        let mut r = review();
        assert!(write_note(&mut r, "a", "why this?"));
        assert_eq!(r.units[0].dive.note_on.as_deref(), Some("now"));
        r.units[0].dive.note_on = Some("before".into());
        decide(&mut r, &[("a".to_string(), Decision::Accepted)], true);
        assert!(r.units[0].dive.note.is_empty());
        assert_eq!(r.units[0].dive.archived.len(), 1);
        assert!(write_note(&mut r, "a", ""));
        assert_eq!(r.units[0].dive.note_on, None);
        assert!(!write_note(&mut r, "none", "x"));
    }
}
