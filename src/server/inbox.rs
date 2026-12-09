//! The inbox: the items that wait, each keyed by its change, and whose
//! turn each is. An event on a change that has an item updates that item;
//! it never makes a second one.

use std::collections::BTreeMap;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use super::reviews::Source;
use crate::proto::{AgentRef, Counts, Item, ItemKey, ItemKind, PrRef, Prepared, Turn};
use crate::util::hash_hex;

/// An item with what the server alone knows about it. Saved in
/// `inbox.json`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Entry {
    pub item: Item,
    /// What the item's review is built from.
    pub source: Source,
    /// What an agent said it did, by unit id (`Action::Answer`).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub answers: BTreeMap<String, String>,
}

/// Why a change arrives.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cause {
    /// An agent stopped, or the tree went quiet: their work is in.
    Work,
    /// A review is requested from the user.
    Requested,
    /// Someone reviewed the user's pull request.
    Received,
    /// The user asked for it (a client opened it, or its review is read
    /// again): no turn changes.
    User,
}

/// A change as it stands now, to put into the inbox.
#[derive(Debug, Clone)]
pub struct Arrival {
    pub key: ItemKey,
    pub source: Source,
    pub cause: Cause,
    pub title: String,
    pub repo: PathBuf,
    pub branch: Option<String>,
    pub pr: Option<PrRef>,
    pub counts: Counts,
    pub fix_rounds: u32,
    /// The code is not what the item had: what the model said is old.
    pub changed: bool,
    pub agent: Option<AgentRef>,
    pub problem: Option<String>,
}

#[derive(Debug, Default)]
pub struct Inbox {
    entries: Vec<Entry>,
}

/// The id of the item with `key`: the same change, the same id.
pub fn id_of(key: &ItemKey) -> String {
    let bytes = serde_json::to_vec(key).unwrap_or_default();
    hash_hex(&[&bytes])[..12].to_string()
}

impl Inbox {
    pub fn new(entries: Vec<Entry>) -> Inbox {
        Inbox { entries }
    }

    pub fn entries(&self) -> &[Entry] {
        &self.entries
    }

    /// The items as clients list them: the user's turn first, then the
    /// newest first.
    pub fn items(&self) -> Vec<Item> {
        let mut items: Vec<Item> = self.entries.iter().map(|e| e.item.clone()).collect();
        crate::proto::sort_items(&mut items);
        items
    }

    pub fn get(&self, id: &str) -> Option<&Entry> {
        self.entries.iter().find(|e| e.item.id == id)
    }

    pub fn get_mut(&mut self, id: &str) -> Option<&mut Entry> {
        self.entries.iter_mut().find(|e| e.item.id == id)
    }

    pub fn remove(&mut self, id: &str) -> Option<Entry> {
        let at = self.entries.iter().position(|e| e.item.id == id)?;
        Some(self.entries.remove(at))
    }

    /// Put `a` into the inbox: a new item, or the item of the same change
    /// brought up to date. Their work on an item that was their turn is a
    /// fix returned, and the turn is the user's again. The item's id, and
    /// whether a turn came to the user with this.
    pub fn arrive(&mut self, a: Arrival) -> (String, bool) {
        let id = id_of(&a.key);
        let now = chrono::Utc::now();
        let Some(e) = self.get_mut(&id) else {
            let kind = match a.cause {
                Cause::Work | Cause::User => ItemKind::AgentWork,
                Cause::Requested => ItemKind::ReviewRequested,
                Cause::Received => ItemKind::ReviewReceived,
            };
            self.entries.push(Entry {
                item: Item {
                    id: id.clone(),
                    kind,
                    key: a.key,
                    title: a.title,
                    repo: a.repo,
                    branch: a.branch,
                    pr: a.pr,
                    turn: Turn::Yours,
                    counts: a.counts,
                    prepared: Prepared::Levels,
                    fix_rounds: a.fix_rounds,
                    agent: a.agent,
                    problem: a.problem,
                    sent: None,
                    editor: None,
                    summary: None,
                    description: None,
                    updated_at: now,
                    auto_fix: None,
                },
                source: a.source,
                answers: BTreeMap::new(),
            });
            return (id, a.cause != Cause::User);
        };
        let theirs = e.item.turn == Turn::Theirs;
        match a.cause {
            Cause::Work if theirs => e.item.kind = ItemKind::FixReturned,
            Cause::Requested => e.item.kind = ItemKind::ReviewRequested,
            Cause::Received => e.item.kind = ItemKind::ReviewReceived,
            Cause::Work | Cause::User => {}
        }
        let came = theirs && a.cause != Cause::User;
        if came {
            e.item.turn = Turn::Yours;
            e.item.sent = None;
        }
        if a.changed {
            e.item.prepared = Prepared::Levels;
        }
        if a.changed || came || a.cause != Cause::User {
            e.item.updated_at = now;
        }
        e.item.title = a.title;
        e.item.repo = a.repo;
        e.item.branch = a.branch;
        e.item.pr = a.pr;
        e.item.counts = a.counts;
        e.item.fix_rounds = a.fix_rounds;
        e.item.problem = a.problem;
        if let Some(mut agent) = a.agent {
            // A stop that names no session keeps the one the item knows.
            if agent.session_id.is_none()
                && let Some(old) = e.item.agent.as_ref().filter(|o| o.agent == agent.agent)
            {
                agent.session_id = old.session_id.clone();
            }
            e.item.agent = Some(agent);
        }
        e.source = a.source;
        (id, came)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn arrival(branch: &str, cause: Cause) -> Arrival {
        Arrival {
            key: ItemKey::Change {
                repo: "/r".into(),
                worktree: "/r".into(),
                branch: Some(branch.into()),
            },
            source: Source::Repo {
                dir: "/r".into(),
                base: None,
            },
            cause,
            title: branch.into(),
            repo: "/r".into(),
            branch: Some(branch.into()),
            pr: None,
            counts: Counts::default(),
            fix_rounds: 0,
            changed: true,
            agent: None,
            problem: None,
        }
    }

    #[test]
    fn an_event_on_the_same_change_updates_its_item() {
        let mut inbox = Inbox::default();
        let (a, came) = inbox.arrive(arrival("feat", Cause::Work));
        assert!(came, "a new item is the user's turn");
        let mut again = arrival("feat", Cause::Work);
        again.counts.close = 2;
        let (b, came) = inbox.arrive(again);
        assert_eq!(a, b);
        assert!(!came, "it was the user's turn already");
        assert_eq!(inbox.entries().len(), 1);
        assert_eq!(inbox.get(&a).unwrap().item.counts.close, 2);
        let (c, _) = inbox.arrive(arrival("other", Cause::Work));
        assert_ne!(a, c, "another branch is another item");
        assert_eq!(inbox.entries().len(), 2);
    }

    #[test]
    fn their_work_on_their_turn_is_a_fix_returned_and_the_turn_comes_back() {
        let mut inbox = Inbox::default();
        let (id, _) = inbox.arrive(arrival("feat", Cause::User));
        inbox.get_mut(&id).unwrap().item.turn = Turn::Theirs;
        inbox.get_mut(&id).unwrap().item.sent = Some("sent to Codex session 1".into());
        // Reading the review again gives no turn back.
        let (_, came) = inbox.arrive(arrival("feat", Cause::User));
        assert!(!came);
        assert_eq!(inbox.get(&id).unwrap().item.turn, Turn::Theirs);
        let (_, came) = inbox.arrive(arrival("feat", Cause::Work));
        assert!(came);
        let item = &inbox.get(&id).unwrap().item;
        assert_eq!((item.kind, item.turn), (ItemKind::FixReturned, Turn::Yours));
        assert_eq!(item.sent, None, "what was sent is back");
    }

    #[test]
    fn the_users_turn_is_listed_first() {
        let mut inbox = Inbox::default();
        let (a, _) = inbox.arrive(arrival("a", Cause::Work));
        let (b, _) = inbox.arrive(arrival("b", Cause::Work));
        inbox.get_mut(&b).unwrap().item.turn = Turn::Theirs;
        let ids: Vec<String> = inbox.items().into_iter().map(|i| i.id).collect();
        assert_eq!(ids, [a, b]);
    }
}
