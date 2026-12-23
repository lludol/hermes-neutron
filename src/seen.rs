//! Which chats have something that the user hasn't seen.
//!
//! Hermes knows when a chat was last read, or that somebody marked it as unread, once any app told it so. This app
//! does, and follows what the others say. But it also keeps by itself what the user saw here, since Hermes says
//! nothing about most chats, can be too old for it or not be there, and knows nothing about groups.
//!
//! All times are in seconds since the Unix epoch, by the clock of the machine with the chats. That of this computer
//! can be minutes off, so it is never compared with them.

use crate::chat::ChatKey;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};

/// For a machine that never gave a list with all chats, so that nobody knows which ones are old. It is a number, since
/// earlier versions read the file too.
pub const NEVER: f64 = 1e15;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Seen(HashMap<String, Machine>);

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Machine {
    /// When the app got to know the machine. What happened before is not news.
    since: f64,
    /// The last change of a chat that the user saw, by its profile and id.
    chats: HashMap<String, HashMap<String, f64>>,
    /// The chats that the user saw after they were marked as unread, as long as Hermes doesn't know that.
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    overruled: HashMap<String, HashSet<String>>,
}

/// What Hermes says about a chat.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Reading {
    /// It is too old to say anything.
    #[default]
    Unknown,
    /// No app has said anything yet.
    Untracked,
    /// Somebody marked it as unread, and nobody has read it since.
    Unread,
    /// Somebody read all that it had at this time.
    ReadAt(f64),
}

impl Reading {
    pub fn new(is_unread: Option<bool>, read_at: Option<f64>) -> Self {
        match (is_unread, read_at) {
            (_, Some(time)) if time > 0. => Self::ReadAt(time),
            (Some(true), _) => Self::Unread,
            (Some(false), _) => Self::Untracked,
            (None, _) => Self::Unknown,
        }
    }
}

impl Machine {
    fn seen_at(&self, key: &ChatKey) -> Option<f64> {
        self.chats.get(&*key.profile)?.get(&*key.id).copied()
    }

    fn is_overruled(&self, key: &ChatKey) -> bool {
        self.overruled.get(&*key.profile).is_some_and(|chats| chats.contains(&*key.id))
    }
}

impl Seen {
    /// Returns whether the machine is new, or was only known since `NEVER`.
    pub fn add_machine(&mut self, id: &str, since: f64) -> bool {
        if let Some(machine) = self.0.get_mut(id).filter(|machine| machine.since == NEVER && since < NEVER) {
            machine.since = since;
            return true;
        }
        let is_new = !self.0.contains_key(id);
        if is_new {
            let machine = Machine { since, chats: HashMap::new(), overruled: HashMap::new() };
            self.0.insert(id.to_owned(), machine);
        }
        is_new
    }

    pub fn remove_machine(&mut self, id: &str) {
        self.0.remove(id);
    }

    /// Whether the chat changed at `updated_at` without the user seeing it, or was marked as unread.
    pub fn is_missed(&self, key: &ChatKey, updated_at: f64, reading: Reading) -> bool {
        let Some(machine) = self.0.get(&*key.machine) else { return false };
        let seen_at = machine.seen_at(key);
        match reading {
            // Nobody knows when it was marked, but the user saw it later if it is overruled.
            Reading::Unread => !machine.is_overruled(key) || seen_at.is_none_or(|time| updated_at > time),
            Reading::ReadAt(read_at) => updated_at > seen_at.map_or(read_at, |time| time.max(read_at)),
            Reading::Unknown | Reading::Untracked => updated_at > seen_at.unwrap_or(machine.since),
        }
    }

    /// The last change of a chat that the user saw here.
    pub fn seen_at(&self, key: &ChatKey) -> Option<f64> {
        self.0.get(&*key.machine)?.seen_at(key)
    }

    /// Remembers that the user saw all that the chat had at `time`. Returns whether that is new.
    pub fn mark(&mut self, key: &ChatKey, time: f64) -> bool {
        let Some(machine) = self.0.get_mut(&*key.machine).filter(|_| !key.is_new()) else { return false };
        if machine.seen_at(key).is_some_and(|seen_at| seen_at >= time) {
            return false;
        }
        machine.chats.entry(key.profile.to_string()).or_default().insert(key.id.to_string(), time);
        true
    }

    /// Takes a mark back. Nothing means that the user never saw the chat here.
    pub fn restore(&mut self, key: &ChatKey, seen_at: Option<f64>) {
        let Some(machine) = self.0.get_mut(&*key.machine) else { return };
        let chats = machine.chats.entry(key.profile.to_string()).or_default();
        match seen_at {
            Some(time) => _ = chats.insert(key.id.to_string(), time),
            None => _ = chats.remove(&*key.id),
        }
    }

    pub fn is_overruled(&self, key: &ChatKey) -> bool {
        self.0.get(&*key.machine).is_some_and(|machine| machine.is_overruled(key))
    }

    /// Remembers whether the user saw the chat after it was marked as unread. Returns whether that is new.
    pub fn overrule(&mut self, key: &ChatKey, is_overruled: bool) -> bool {
        let Some(machine) = self.0.get_mut(&*key.machine).filter(|_| !key.is_new()) else { return false };
        if machine.is_overruled(key) == is_overruled {
            return false;
        }
        let chats = machine.overruled.entry(key.profile.to_string()).or_default();
        match is_overruled {
            true => _ = chats.insert(key.id.to_string()),
            false => _ = chats.remove(&*key.id),
        }
        machine.overruled.retain(|_, chats| !chats.is_empty());
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(id: &'static str) -> ChatKey {
        ChatKey { machine: "m".into(), profile: "p".into(), id: id.into() }
    }

    #[test]
    fn finds_missed_changes() {
        let mut seen = Seen::default();
        assert!(!seen.is_missed(&key("a"), 200., Reading::Unread));
        assert!(seen.add_machine("m", 100.));
        assert!(!seen.add_machine("m", 500.));

        for reading in [Reading::Unknown, Reading::Untracked] {
            assert!(!seen.is_missed(&key("a"), 90., reading));
            assert!(seen.is_missed(&key("a"), 110., reading));
        }
        // Before the app knew the machine, only what Hermes says counts.
        assert!(seen.is_missed(&key("a"), 90., Reading::Unread));
        assert!(seen.is_missed(&key("a"), 90., Reading::ReadAt(80.)));
        // It was read in another app.
        assert!(!seen.is_missed(&key("a"), 110., Reading::ReadAt(120.)));

        assert!(seen.mark(&key("a"), 150.));
        assert!(!seen.mark(&key("a"), 140.));
        assert!(!seen.is_missed(&key("a"), 150., Reading::Untracked));
        assert!(!seen.is_missed(&key("a"), 150., Reading::ReadAt(120.)));
        assert!(seen.is_missed(&key("a"), 151., Reading::ReadAt(120.)));
        assert!(!seen.is_missed(&key("a"), 151., Reading::ReadAt(152.)));
        assert!(!seen.is_missed(&key("b"), 90., Reading::Untracked));

        seen.remove_machine("m");
        assert!(!seen.is_missed(&key("a"), 999., Reading::Unread));
    }

    #[test]
    fn a_mark_as_unread_counts_until_the_user_sees_the_chat_again() {
        let mut seen = Seen::default();
        seen.add_machine("m", 100.);
        seen.mark(&key("a"), 150.);
        assert!(seen.is_missed(&key("a"), 150., Reading::Unread));
        assert!(seen.overrule(&key("a"), true));
        assert!(!seen.overrule(&key("a"), true));
        assert!(!seen.is_missed(&key("a"), 150., Reading::Unread));
        assert!(seen.is_missed(&key("a"), 151., Reading::Unread));
        assert!(seen.overrule(&key("a"), false));
        assert!(seen.is_missed(&key("a"), 150., Reading::Unread));
    }

    #[test]
    fn reads_what_hermes_says() {
        assert_eq!(Reading::new(None, None), Reading::Unknown);
        assert_eq!(Reading::new(Some(false), None), Reading::Untracked);
        assert_eq!(Reading::new(Some(true), Some(0.)), Reading::Unread);
        assert_eq!(Reading::new(Some(true), Some(5.)), Reading::ReadAt(5.));
        assert_eq!(Reading::new(Some(false), Some(5.)), Reading::ReadAt(5.));
    }

    #[test]
    fn keeps_the_file_of_earlier_versions() {
        let old = r#"{"m":{"since":100.0,"chats":{"p":{"a":150.0}}}}"#;
        let mut seen: Seen = serde_json::from_str(old).unwrap();
        assert_eq!(seen.seen_at(&key("a")), Some(150.));
        assert_eq!(serde_json::to_string(&seen).unwrap(), old);
        seen.overrule(&key("a"), true);
        let copy: Seen = serde_json::from_str(&serde_json::to_string(&seen).unwrap()).unwrap();
        assert_eq!(copy, seen);
        seen.restore(&key("a"), None);
        assert_eq!(seen.seen_at(&key("a")), None);
    }
}
