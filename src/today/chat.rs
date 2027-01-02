//! The chat that a tab Today belongs to. It knows nothing of the UI or of the connection.

use crate::ids::{ChatId, ProfileId};
use gpui::SharedString;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

/// Also as it is saved.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct OfChat {
    pub machine: SharedString,
    pub profile: ProfileId,
    /// All ids that it has had. Hermes gives a chat a new one when it compresses it, and a task keeps the one that the chat
    /// had when it handed out the task. So none is ever taken out.
    pub ids: BTreeSet<ChatId>,
    /// The first of them that the app knows. From this one on, Hermes can say all.
    pub first: ChatId,
    /// It is the one chat of an agent, whose name is the title.
    #[serde(default)]
    pub is_agent: bool,
    pub title: SharedString,
    #[serde(default)]
    pub shows_all: bool,
    /// It was deleted, or the agent started over.
    #[serde(default)]
    pub is_gone: bool,
}

impl OfChat {
    pub fn new(machine: SharedString, profile: ProfileId, id: ChatId, title: SharedString) -> Self {
        Self {
            machine,
            profile,
            ids: BTreeSet::from([id.clone()]),
            first: id,
            is_agent: false,
            title,
            shows_all: false,
            is_gone: false,
        }
    }

    pub fn has(&self, machine: &SharedString, id: &ChatId) -> bool {
        self.machine == *machine && self.ids.contains(id)
    }

    /// Whether both belong to the same chat, whatever id it had when they were opened.
    pub fn is_same(&self, other: &Self) -> bool {
        self.machine == other.machine && !self.ids.is_disjoint(&other.ids)
    }

    /// Takes over other ids of the same chat. Returns whether there are new ones.
    pub fn learn(&mut self, ids: impl IntoIterator<Item = ChatId>) -> bool {
        let count = self.ids.len();
        self.ids.extend(ids);
        self.ids.len() > count
    }

    /// All ids, beginning with the first one.
    pub fn since_first(&self) -> Vec<ChatId> {
        let others = self.ids.iter().filter(|id| **id != self.first).cloned();
        std::iter::once(self.first.clone()).chain(others).collect()
    }

    /// Without its chat, there is nothing to choose.
    pub fn is_for_all(&self) -> bool {
        self.shows_all || self.is_gone
    }

    pub fn tab_title(&self) -> SharedString {
        format!("Today: {}", self.title).into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    pub fn chat(id: &str) -> OfChat {
        OfChat::new("home".into(), "default".into(), id.into(), "Plan the garden".into())
    }

    #[test]
    fn a_compressed_chat_is_the_same_chat() {
        let mut first = chat("a");
        assert!(first.learn(["b".into(), "a".into()]) && !first.learn(["b".into()]));
        // It was opened again under its new id.
        assert!(first.is_same(&chat("b")) && !first.is_same(&chat("c")));
        assert!(
            !first.is_same(&OfChat { machine: "server".into(), ..chat("b") }),
            "ids are only of one machine"
        );
        assert!(first.has(&"home".into(), &"a".into()) && !first.has(&"server".into(), &"a".into()));
    }

    #[test]
    fn a_chat_that_is_gone_shows_all_and_keeps_what_was_chosen() {
        let mut gone = chat("a");
        assert!(!gone.is_for_all());
        gone.is_gone = true;
        assert!(gone.is_for_all() && !gone.shows_all);
        assert_eq!(gone.tab_title(), "Today: Plan the garden");
    }

    #[test]
    fn what_is_saved_is_read_again() {
        let mut saved = OfChat { is_agent: true, shows_all: true, ..chat("a") };
        saved.learn(["b".into()]);
        let text = serde_json::to_string(&saved).unwrap();
        assert_eq!(serde_json::from_str::<OfChat>(&text).unwrap(), saved);
        let least = json!({"machine": "home", "profile": "default", "ids": ["a"], "first": "a", "title": "Plan the garden"});
        assert_eq!(serde_json::from_value::<OfChat>(least).unwrap(), chat("a"));
    }
}
