//! Decisions, notes and undo on a review, with no screen around them: what
//! the teer server applies for its clients. The same steps the terminal
//! session makes (`session::App::decide_each`, `write_note`, `undo`), so a
//! review decided through the server undoes and restores as one decided on
//! the screen.

use super::history::{Change, Note, NoteChange, Step};
use super::model::{Decision, Review};

/// Set each unit to its decision as one undo step. With `archive`, a unit
/// this accepts puts away its note when the code changed since it was
/// written ([`super::model::Unit::archive_note`]); the step holds that, so
/// [`undo`] brings the note back. How many changed.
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

/// Put back what the last step changed: the decisions, and the notes it
/// put away or wrote. The step taken back, or `None` with nothing to undo.
pub fn undo(review: &mut Review) -> Option<Step> {
    let step = review.history.undo()?;
    for n in step.notes.iter().rev() {
        let Some(u) = review.unit_mut(&n.id) else {
            continue;
        };
        if archives(&step, n) {
            u.unarchive_note(&n.before.text, n.before.on.as_deref());
        } else {
            u.dive.note = n.before.text.clone();
            u.dive.note_on = n.before.on.clone();
        }
    }
    for c in step.changes.iter().rev() {
        if let Some(u) = review.unit_mut(&c.id) {
            u.decision = c.before;
        }
    }
    // A useful mark goes back as it was, and the log says so.
    for m in step.marks.iter().rev() {
        review.set_useful(&m.id, &m.finding, m.before);
    }
    Some(step)
}

/// Whether note change `n` of `step` put a note away: the step accepted its
/// unit and the note went.
fn archives(step: &Step, n: &NoteChange) -> bool {
    n.after == Note::default()
        && step.changes.iter().any(|c| {
            c.id == n.id && c.after == Decision::Accepted && c.before != Decision::Accepted
        })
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
    fn a_decision_is_one_step_and_undo_takes_it_back() {
        let mut r = review();
        let each = [
            ("a".to_string(), Decision::Accepted),
            ("b".to_string(), Decision::Accepted),
        ];
        assert_eq!(decide(&mut r, &each, true), 2);
        assert_eq!(decide(&mut r, &each, true), 0, "nothing changed");
        assert_eq!(r.history.undo.len(), 1);
        assert!(undo(&mut r).is_some());
        assert!(r.units.iter().all(|u| u.decision == Decision::Pending));
        assert!(undo(&mut r).is_none());
    }

    #[test]
    fn accepting_puts_a_note_on_changed_code_away_and_undo_brings_it_back() {
        let mut r = review();
        assert!(write_note(&mut r, "a", "why this?"));
        assert_eq!(r.units[0].dive.note_on.as_deref(), Some("now"));
        r.units[0].dive.note_on = Some("before".into());
        decide(&mut r, &[("a".to_string(), Decision::Accepted)], true);
        assert!(r.units[0].dive.note.is_empty());
        assert_eq!(r.units[0].dive.archived.len(), 1);
        undo(&mut r);
        assert_eq!(r.units[0].dive.note, "why this?");
        assert!(r.units[0].dive.archived.is_empty());
        assert!(write_note(&mut r, "a", ""));
        assert_eq!(r.units[0].dive.note_on, None);
        assert!(!write_note(&mut r, "none", "x"));
    }
}
