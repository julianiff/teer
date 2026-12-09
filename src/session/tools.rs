//! The questions the ask tile asks beyond what prepare wrote: whether
//! the advice may be asked now, and how an answer on its way reads.

use super::app::App;
use crate::config::Role;
use crate::review::model::{DiveKind, Unit};

/// May the agent be asked for advice on `u`: there is an agent, and it
/// hasn't answered and isn't answering.
pub fn may_advise(app: &App, u: &Unit) -> bool {
    let kind = DiveKind::Recommend;
    app.can_ask() && !u.dive.results.contains_key(&kind) && !pending(u, kind)
}

/// Is `kind`'s answer on its way?
pub fn pending(u: &Unit, kind: DiveKind) -> bool {
    u.dive_pending.contains(&kind)
}

pub const ASKING: &str = "asking the agent…";

/// What the answer to `kind` says while it is on its way: the latest
/// progress when there is one.
pub fn waiting(app: &App, u: &Unit, kind: DiveKind) -> String {
    match app.progress.get(&(u.id.clone(), kind)) {
        Some(p) => p.clone(),
        None => ASKING.to_string(),
    }
}

/// Who wrote an answer. Questions here run on the deep model (the CLI's
/// own default).
pub fn answer_label(app: &App) -> String {
    format!("agent ({})", app.cfg.model_label(Role::Deep))
}
