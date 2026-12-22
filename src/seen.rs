//! Which chats have something that the user hasn't seen.
//!
//! Hermes only knows this for the few chats that were marked as read or unread, so the app keeps it itself.

use crate::chat::ChatKey;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

/// All times are in seconds since the Unix epoch.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Seen(HashMap<String, Machine>);

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Machine {
    /// When the app got to know the machine. What happened before is not news.
    since: f64,
    /// When the user last saw a chat, by its profile and id.
    chats: HashMap<String, HashMap<String, f64>>,
}

/// What Hermes says about a chat.
#[derive(Clone, Copy, Default)]
pub struct Reading {
    /// The chat was marked as unread, or changed after it was read.
    pub is_unread: bool,
    pub read_at: f64,
}

impl Seen {
    /// Returns whether the machine is new.
    pub fn add_machine(&mut self, id: &str, now: f64) -> bool {
        let is_new = !self.0.contains_key(id);
        if is_new {
            self.0.insert(id.to_owned(), Machine { since: now, chats: HashMap::new() });
        }
        is_new
    }

    pub fn remove_machine(&mut self, id: &str) {
        self.0.remove(id);
    }

    /// Whether the chat changed at `updated_at` without the user seeing it.
    pub fn is_missed(&self, key: &ChatKey, updated_at: f64, reading: Reading) -> bool {
        let Some(machine) = self.0.get(&*key.machine) else { return false };
        match machine.chats.get(&*key.profile).and_then(|chats| chats.get(&*key.id)) {
            Some(seen_at) => updated_at > seen_at.max(reading.read_at),
            None => reading.is_unread || updated_at > machine.since.max(reading.read_at),
        }
    }

    /// Remembers that the user saw all that the chat had at `time`.
    pub fn mark(&mut self, key: &ChatKey, time: f64) {
        if let Some(machine) = self.0.get_mut(&*key.machine).filter(|_| !key.is_new()) {
            let chats = machine.chats.entry(key.profile.to_string()).or_default();
            let seen_at = chats.entry(key.id.to_string()).or_insert(time);
            *seen_at = seen_at.max(time);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_missed_changes() {
        let key = |id: &'static str| ChatKey { machine: "m".into(), profile: "p".into(), id: id.into() };
        let unread = Reading { is_unread: true, read_at: 0. };
        let mut seen = Seen::default();
        assert!(!seen.is_missed(&key("a"), 200., unread));
        assert!(seen.add_machine("m", 100.));
        assert!(!seen.add_machine("m", 500.));

        // Before the app knew the machine, only what Hermes says counts.
        assert!(!seen.is_missed(&key("a"), 90., Reading::default()));
        assert!(seen.is_missed(&key("a"), 90., unread));
        assert!(seen.is_missed(&key("a"), 110., Reading::default()));
        // It was read in another app.
        assert!(!seen.is_missed(&key("a"), 110., Reading { is_unread: false, read_at: 120. }));

        seen.mark(&key("a"), 150.);
        seen.mark(&key("a"), 140.);
        assert!(!seen.is_missed(&key("a"), 150., unread));
        assert!(seen.is_missed(&key("a"), 151., Reading::default()));
        assert!(!seen.is_missed(&key("b"), 90., Reading::default()));

        let copy: Seen = serde_json::from_str(&serde_json::to_string(&seen).unwrap()).unwrap();
        assert_eq!(copy, seen);
        seen.remove_machine("m");
        assert!(!seen.is_missed(&key("a"), 999., unread));
    }
}
