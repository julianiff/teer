//! The agent's answers about a unit, as the ask tile shows them: the
//! advice. (The agent questions keep the `Dive*` names: `DiveKind`, `DiveEvent`.) Everything
//! the agent wrote is untrusted and drawn as plain text.

use ratatui::text::Line;

use super::app::App;
use crate::review::model::{DiveKind, Unit};
use crate::session::tools::{self, pending};
use crate::util::wrap;

/// The advice tile's name.
pub(super) const ADVICE: &str = "Advice";

/// The ask tile's other offer, after its key.
pub(super) const ASK_ANYTHING: &str = "ask anything about it, in your own words";

/// What the answer to `kind` says: the answer, that it is on its way, or
/// that there is none and how to ask again.
pub(super) fn section_body(app: &App, u: &Unit, kind: DiveKind, w: usize) -> Vec<Line<'static>> {
    let t = &app.theme;
    let mut lines = Vec::new();
    if let Some(res) = u.dive.results.get(&kind) {
        for l in wrap(&res.text, w) {
            lines.push(Line::raw(format!(" {l}")));
        }
        if !res.sources.is_empty() {
            lines.push(Line::default());
            lines.push(Line::styled(" Sources", t.bold()));
            for s in &res.sources {
                for (k, l) in wrap(s, w.saturating_sub(2)).into_iter().enumerate() {
                    let lead = if k == 0 { " - " } else { "   " };
                    lines.push(Line::styled(format!("{lead}{l}"), t.muted()));
                }
            }
        }
    }
    if pending(u, kind) {
        if !lines.is_empty() {
            lines.push(Line::default());
        }
        let wait = tools::waiting(app, u, kind);
        for (k, l) in wrap(&wait, w.saturating_sub(2)).into_iter().enumerate() {
            let lead = if k == 0 { app.spinner() } else { " " };
            lines.push(Line::styled(format!(" {lead} {l}"), t.muted()));
        }
    }
    if lines.is_empty() {
        lines.push(Line::styled(
            " No answer. Opening the unit again asks again.",
            t.muted(),
        ));
    }
    lines
}
