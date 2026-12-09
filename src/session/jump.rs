//! The jump list: `/` finds a unit by file or name, and `enter` goes to
//! the one picked.

use super::app::{App, Effect, Overlay, typed};
use crate::keymap::{Edit, Key};

/// Longest query, in characters.
const QUERY_MAX: usize = 200;

impl App {
    /// Open the jump list. With nothing listed it doesn't open; the status
    /// line says why.
    pub fn open_jump(&mut self) -> Vec<Effect> {
        if self.found("").is_empty() {
            self.status = "Nothing is listed to find.".into();
            return Vec::new();
        }
        self.overlay = Overlay::Jump {
            query: String::new(),
            sel: 0,
        };
        Vec::new()
    }

    /// The units the jump list shows, by index into `review.units`, best
    /// match first.
    pub fn jump_items(&self) -> Vec<usize> {
        match &self.overlay {
            Overlay::Jump { query, .. } => self.found(query),
            _ => Vec::new(),
        }
    }

    /// A key while the jump list is open: the query is a text input
    /// ([`crate::keymap::Keymap::edit`]) and `↑ ↓` move the selection.
    pub(crate) fn jump_key(&mut self, k: Key) -> Vec<Effect> {
        let Overlay::Jump { mut query, sel } = self.overlay.clone() else {
            return Vec::new();
        };
        let items = self.found(&query);
        let last = items.len().saturating_sub(1);
        let mut sel = sel.min(last);
        match self.keys.edit(k) {
            Edit::Submit => {
                // Nothing matches: nothing to go to, the query stays.
                let Some(&i) = items.get(sel) else {
                    return Vec::new();
                };
                return self.jump_to(i);
            }
            Edit::Cancel => {
                self.overlay = Overlay::None;
                return Vec::new();
            }
            Edit::Down => sel = (sel + 1).min(last),
            Edit::Up => sel = sel.saturating_sub(1),
            e => {
                if typed(&mut query, e, QUERY_MAX) {
                    let n = self.found(&query).len();
                    sel = sel.min(n.saturating_sub(1));
                }
            }
        }
        self.overlay = Overlay::Jump { query, sel };
        Vec::new()
    }

    /// Close the list and go to unit `i` (an index into `review.units`).
    fn jump_to(&mut self, i: usize) -> Vec<Effect> {
        let id = self.review.units[i].id.clone();
        self.overlay = Overlay::None;
        self.go_to_unit(&id).unwrap_or_default()
    }

    /// Listed units whose file and symbol match `query`, ignoring case:
    /// those that hold it as it is typed first, then those that hold its
    /// letters in order, each in list order. Every listed unit for an empty
    /// query.
    fn found(&self, query: &str) -> Vec<usize> {
        let query = query.to_lowercase();
        let mut ranked: Vec<(bool, usize)> = self
            .order
            .iter()
            .filter_map(|&i| {
                let u = &self.review.units[i];
                let text = format!("{} {}", u.file.display(), u.symbol).to_lowercase();
                if text.contains(&query) {
                    Some((false, i))
                } else if in_order(&query, &text) {
                    Some((true, i))
                } else {
                    None
                }
            })
            .collect();
        // Stable: list order within each kind of match.
        ranked.sort_by_key(|&(loose, _)| loose);
        ranked.into_iter().map(|(_, i)| i).collect()
    }
}

/// Whether `text` holds the characters of `query` in order, gaps allowed.
fn in_order(query: &str, text: &str) -> bool {
    let mut rest = text.chars();
    query.chars().all(|q| rest.any(|c| c == q))
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;
    use crate::config::Config;
    use crate::keymap::{Keymap, parse_keys};
    use crate::review::model::{Decision, Prep, Review, Unit, UnitKind, UnitStatus};

    fn unit(file: &str, symbol: &str) -> Unit {
        Unit {
            id: format!("{file}::{symbol}"),
            file: PathBuf::from(file),
            symbol: symbol.into(),
            kind: UnitKind::Function,
            status: UnitStatus::Changed,
            old_range: None,
            new_range: None,
            nested: Vec::new(),
            renamed_from: None,
            fingerprint: String::new(),
            changes: Vec::new(),
            prep: Prep::Skipped,
            callers: Vec::new(),
            callees: Vec::new(),
            decision: Decision::Pending,
            summary: None,
            explain: None,
            nbc_reason: None,
            dive: Default::default(),
            accepted_by: None,
            reasons: Vec::new(),
            dive_pending: Default::default(),
            checks: Default::default(),
            security: Vec::new(),
            signature: None,
        }
    }

    fn app(units: Vec<Unit>) -> App {
        let review = Review {
            id: "t".into(),
            repo_root: PathBuf::new(),
            base: String::new(),
            head: String::new(),
            head_commit: String::new(),
            agent_session: None,
            pr: None,
            intent: Default::default(),
            created_at: chrono::Utc::now(),
            files: Vec::new(),
            units,
            skipped: Vec::new(),
            graph: Default::default(),
            questions: Vec::new(),
            version: 0,
            history: Default::default(),
            branch: None,
            cursor: None,
            severity: None,
            flow: Default::default(),
        };
        App::new(review, Config::default(), Keymap::default())
    }

    /// `app.rs::charge`, `app.rs::refund`, `cart.rs::add`,
    /// `checkout.rs::pay`.
    fn shop() -> App {
        app(vec![
            unit("app.rs", "charge"),
            unit("app.rs", "refund"),
            unit("cart.rs", "add"),
            unit("checkout.rs", "pay"),
        ])
    }

    fn press(a: &mut App, keys: &str) -> Vec<Effect> {
        let mut out = Vec::new();
        for k in parse_keys(keys).unwrap() {
            out.extend(a.on_key(k));
        }
        out
    }

    fn ids(a: &App, items: &[usize]) -> Vec<String> {
        items
            .iter()
            .map(|&i| a.review.units[i].id.clone())
            .collect()
    }

    fn selected(a: &App) -> String {
        a.selected_id().unwrap()
    }

    fn query(a: &mut App, q: &str) -> Vec<String> {
        if let Overlay::Jump { query, .. } = &mut a.overlay {
            *query = q.into();
        }
        ids(a, &a.jump_items())
    }

    #[test]
    fn find_ranks_substrings_before_letters_in_order() {
        let mut a = shop();
        a.open_jump();
        let listed: Vec<String> = ids(&a, &a.order.clone());
        // Empty: every listed unit, in list order.
        assert_eq!(query(&mut a, ""), listed);
        assert_eq!(
            query(&mut a, "CART"),
            vec!["cart.rs::add".to_string()],
            "case is ignored"
        );
        // `ar` is in `charge` and `cart`, and only its letters in order
        // in `app.rs refund`; `checkout.rs pay` has no `r` after an `a`.
        let whole: Vec<String> = listed
            .iter()
            .filter(|id| ["app.rs::charge", "cart.rs::add"].contains(&id.as_str()))
            .cloned()
            .collect();
        let r = query(&mut a, "ar");
        assert_eq!(r[..2], whole[..], "{r:?}");
        assert_eq!(r[2..], ["app.rs::refund".to_string()], "{r:?}");
        assert_eq!(query(&mut a, "zzz"), Vec::<String>::new());
    }

    #[test]
    fn an_empty_list_does_not_open_and_says_why() {
        let mut empty = app(Vec::new());
        empty.open_jump();
        assert_eq!(empty.overlay, Overlay::None);
        assert!(!empty.status.is_empty());
    }

    #[test]
    fn typing_narrows_and_keeps_the_selection_on_the_list() {
        let mut a = shop();
        a.open_jump();
        press(&mut a, "<down><down><down><down>");
        assert!(matches!(a.overlay, Overlay::Jump { sel: 3, .. }));
        // Three units hold a `p`: the selection stays on the last.
        press(&mut a, "p");
        assert!(matches!(a.overlay, Overlay::Jump { sel: 2, .. }));
        press(&mut a, "ay");
        assert!(matches!(a.overlay, Overlay::Jump { sel: 0, .. }));
        // `j` and `q` are text here; `<up>` stays at the top.
        press(&mut a, "jq<up>");
        assert!(matches!(&a.overlay, Overlay::Jump { query, sel: 0, .. } if query == "payjq"));
        assert!(a.jump_items().is_empty());
        // ⏎ with nothing found keeps the list open.
        press(&mut a, "<cr>");
        assert!(matches!(a.overlay, Overlay::Jump { .. }));
        press(&mut a, "<bs><bs><c-u>");
        assert!(matches!(&a.overlay, Overlay::Jump { query, .. } if query.is_empty()));
        press(&mut a, "<esc>");
        assert_eq!(a.overlay, Overlay::None);
    }

    #[test]
    fn enter_goes_to_the_unit_in_the_list() {
        let mut a = shop();
        a.sel = 0;
        a.open_jump();
        press(&mut a, "refund<cr>");
        assert_eq!(a.overlay, Overlay::None);
        assert_eq!(selected(&a), "app.rs::refund");
    }
}
