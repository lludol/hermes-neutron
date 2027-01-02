//! The permanent chats of the agents. They have a list of their own, and are never among the chats here nor in their
//! number. But what Hermes does in them, and whether they were read, is found out in the same way.

use super::{Row, Sidebar, Source};
use crate::{
    agents::{AgentKey, Permanent},
    chat::{ChatKey, Status, resend::Resends},
    ids::ProfileId,
    projects::Location,
    seen::Reading,
    theme::profile_hue,
};
use gpui::{App, Context, SharedString};
use std::collections::{HashMap, HashSet};

/// What the row of an agent says about its chat, besides the last message.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Sign {
    pub status: Status,
    /// The user hasn't seen all of it.
    pub is_missed: bool,
    /// What the user has to look at, such as a limit.
    pub stopped: Option<&'static str>,
    pub updated_at: Option<f64>,
}

impl Sign {
    pub fn has_dot(&self) -> bool {
        Sidebar::has_dot(self.status, self.is_missed)
    }
}

/// The chats of the agents, with the time of the last message that their list says.
#[derive(Default)]
pub(super) struct Permanents {
    pub rows: Vec<Row>,
    listed_at: HashMap<ChatKey, Option<f64>>,
}

impl Row {
    /// Whether it was read isn't known yet. Until then, it has no time and so no dot.
    fn permanent(machine: &SharedString, profile: ProfileId, name: SharedString, chat: Permanent) -> Self {
        let other_ids = if chat.owner == chat.id { Box::default() } else { Box::from([chat.owner]) };
        Self {
            hue: profile_hue(&profile),
            key: ChatKey { machine: machine.clone(), profile, id: chat.id },
            title: name,
            is_named: true,
            is_pinned: false,
            tag: None,
            text: String::new(),
            updated_at: None,
            reading: Reading::default(),
            other_ids,
            location: Location::default(),
            snippet: None,
        }
    }

    pub(super) fn has_id(&self, id: &str) -> bool {
        *self.key.id == *id || self.other_ids.iter().any(|other| **other == *id)
    }
}

impl Permanents {
    /// Takes the list of a machine. Returns the chats that have something new, and those whose id is another one now,
    /// with the old one.
    fn take(
        &mut self,
        id: &SharedString,
        new: Vec<Row>,
        times: Vec<Option<f64>>,
    ) -> (Vec<ChatKey>, Vec<[ChatKey; 2]>) {
        let (mut changed, mut moved) = (Vec::new(), Vec::new());
        let mut rows = Vec::new();
        for (mut row, time) in new.into_iter().zip(times) {
            let is_it = |old: &&Row| {
                let is_same_agent = old.key.machine == *id && old.key.profile == row.key.profile;
                is_same_agent && (old.has_id(&row.key.id) || row.other_ids.iter().any(|it| old.has_id(it)))
            };
            let old = self.rows.iter().find(is_it);
            let was_at = old.and_then(|old| self.listed_at.get(&old.key)).copied();
            if let Some(old) = old {
                (row.reading, row.updated_at) = (old.reading, old.updated_at);
                if old.key != row.key {
                    moved.push([old.key.clone(), row.key.clone()]);
                }
            }
            if was_at != Some(time) {
                changed.push(row.key.clone());
            }
            rows.push((row, time));
        }
        self.remove_machine(id);
        for (row, time) in rows {
            self.listed_at.insert(row.key.clone(), time);
            self.rows.push(row);
        }
        (changed, moved)
    }

    fn of(&self, agent: &AgentKey) -> Option<&Row> {
        self.rows.iter().find(|row| row.key.machine == agent.machine && row.key.profile == agent.profile)
    }

    fn can_start_over(
        &self,
        agent: &AgentKey,
        is_connected: bool,
        leaving: &HashSet<ChatKey>,
    ) -> Option<bool> {
        self.of(agent).filter(|_| is_connected).map(|row| leaving.contains(&row.key))
    }

    pub fn remove_machine(&mut self, id: &SharedString) {
        self.rows.retain(|row| row.key.machine != *id);
        self.listed_at.retain(|key, _| key.machine != *id);
    }

    /// If Hermes didn't say whether these were read, the time of the list has to do.
    pub fn asked(&mut self, keys: &[ChatKey]) {
        for row in self.rows.iter_mut().filter(|row| row.updated_at.is_none() && keys.contains(&row.key)) {
            row.updated_at = self.listed_at.get(&row.key).copied().flatten();
        }
    }
}

impl Sidebar {
    /// Takes over the permanent chats of a machine, with the names of their agents.
    pub fn set_permanent(
        &mut self,
        id: &SharedString,
        chats: Vec<(ProfileId, SharedString, Permanent)>,
        cx: &mut Context<Self>,
    ) {
        let times = chats.iter().map(|(_, _, chat)| chat.updated_at).collect();
        let rows = chats.into_iter().map(|(profile, name, chat)| Row::permanent(id, profile, name, chat));
        let (changed, moved) = self.permanent.take(id, rows.collect(), times);
        for [old, new] in &moved {
            self.reads.moved(old, new);
        }
        self.save_seen();
        let session = self.source(id).and_then(|source| source.session.clone());
        if let Some(session) = session.filter(|_| !changed.is_empty()) {
            self.read_these(id, session, changed, cx);
        }
        if !moved.is_empty() {
            cx.notify();
        }
    }

    /// Whether the app is already starting over with an agent. There is nothing if that isn't possible, since the agent
    /// has no chat or its machine isn't connected.
    pub(super) fn chat_of(&self, agent: &AgentKey) -> Option<ChatKey> {
        self.permanent.of(agent).map(|row| row.key.clone())
    }

    pub(super) fn can_start_over(&self, agent: &AgentKey) -> Option<bool> {
        let is_connected = |source: &Source| source.id == agent.machine && source.gateway.is_some();
        self.permanent.can_start_over(agent, self.sources.iter().any(is_connected), &self.leaving)
    }

    /// Whether Hermes is changing this chat.
    pub fn is_leaving(&self, key: &ChatKey) -> bool {
        self.leaving.contains(key)
    }

    /// The app begins to archive the chat of an agent, or is done with that. Returns whether this is new.
    pub fn set_leaving(&mut self, key: &ChatKey, is_leaving: bool) -> bool {
        match is_leaving {
            true => self.leaving.insert(key.clone()),
            false => self.leaving.remove(key),
        }
    }

    /// What is known of the permanent chat of an agent. There is nothing if it has none.
    pub fn sign(&self, agent: &AgentKey, cx: &App) -> Option<Sign> {
        let row = self.permanent.of(agent)?;
        let source = self.sources.iter().find(|source| source.id == agent.machine)?;
        let stopped = source.followed.get(&row.key).and_then(|followed| followed.1);
        let stopped = Resends::of(&row.key, cx).and_then(|copy| copy.mark()).or(stopped);
        let is_missed = self.is_missed(row);
        Some(Sign { status: source.status(row), is_missed, stopped, updated_at: row.updated_at })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(id: &str, owner: &str) -> Row {
        let chat = Permanent {
            owner: owner.into(),
            id: id.into(),
            preview: SharedString::default(),
            updated_at: Some(1.),
        };
        Row::permanent(&"m".into(), "garden".into(), "Moss".into(), chat)
    }

    fn key(id: &str) -> ChatKey {
        ChatKey { machine: "m".into(), profile: "garden".into(), id: id.into() }
    }

    #[test]
    fn asks_only_about_what_is_new() {
        let mut all = Permanents::default();
        let mut take =
            |id: &str, owner: &str, time| all.take(&"m".into(), vec![row(id, owner)], vec![Some(time)]);
        assert_eq!(take("a", "a", 1.), (vec![key("a")], vec![]));
        assert_eq!(take("a", "a", 1.), (vec![], vec![]));
        assert_eq!(take("a", "a", 2.), (vec![key("a")], vec![]));
        // Hermes compressed it.
        assert_eq!(take("b", "a", 2.), (vec![], vec![[key("a"), key("b")]]));
        assert_eq!(take("c", "a", 3.), (vec![key("c")], vec![[key("b"), key("c")]]));
        // It was deleted, and there is another one now.
        assert_eq!(take("x", "x", 3.), (vec![key("x")], vec![]));
    }

    #[test]
    fn starting_over_needs_a_chat_and_a_connection() {
        let mut all = Permanents::default();
        let agent = AgentKey { machine: "m".into(), profile: "garden".into() };
        let other = AgentKey { profile: "shed".into(), ..agent.clone() };
        assert_eq!(all.can_start_over(&agent, true, &HashSet::new()), None);
        all.take(&"m".into(), vec![row("b", "a")], vec![Some(5.)]);
        assert_eq!(all.can_start_over(&agent, true, &HashSet::new()), Some(false));
        assert_eq!(all.can_start_over(&agent, false, &HashSet::new()), None);
        assert_eq!(all.can_start_over(&other, true, &HashSet::new()), None);
        // It is on its way already.
        assert_eq!(all.can_start_over(&agent, true, &HashSet::from([key("b")])), Some(true));
    }

    #[test]
    fn has_no_time_before_it_is_known_whether_it_was_read() {
        let mut all = Permanents::default();
        all.take(&"m".into(), vec![row("b", "a")], vec![Some(5.)]);
        assert_eq!(all.rows[0].updated_at, None);
        all.asked(&[key("other")]);
        assert_eq!(all.rows[0].updated_at, None);
        all.asked(&[key("b")]);
        assert_eq!(all.rows[0].updated_at, Some(5.));
        assert!(all.rows[0].has_id("a") && all.rows[0].has_id("b") && !all.rows[0].has_id("c"));
        all.remove_machine(&"m".into());
        assert!(all.rows.is_empty() && all.listed_at.is_empty());
    }
}
