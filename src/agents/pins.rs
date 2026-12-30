//! The agents that the user pinned to the bar at the left.

use super::AgentKey;
use gpui::SharedString;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Pin {
    #[serde(flatten)]
    pub key: AgentKey,
    /// How the agent was called last, for a machine that isn't there.
    #[serde(default)]
    pub name: SharedString,
}

/// From the first one at the top.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Pins(Vec<Pin>);

impl Pins {
    pub fn iter(&self) -> impl Iterator<Item = &Pin> {
        self.0.iter()
    }

    fn place(&self, key: &AgentKey) -> Option<usize> {
        self.0.iter().position(|pin| pin.key == *key)
    }

    pub fn has(&self, key: &AgentKey) -> bool {
        self.place(key).is_some()
    }

    /// A new one comes below the others.
    pub fn add(&mut self, key: AgentKey, name: SharedString) {
        if !self.has(&key) {
            self.0.push(Pin { key, name });
        }
    }

    pub fn remove(&mut self, key: &AgentKey) {
        self.0.retain(|pin| pin.key != *key);
    }

    pub fn remove_machine(&mut self, id: &SharedString) {
        self.0.retain(|pin| pin.key.machine != *id);
    }

    pub fn can_move(&self, key: &AgentKey, is_up: bool) -> bool {
        self.place(key).is_some_and(|place| if is_up { place > 0 } else { place + 1 < self.0.len() })
    }

    /// Moves one by one place.
    pub fn shift(&mut self, key: &AgentKey, is_up: bool) {
        if let Some(place) = self.place(key).filter(|_| self.can_move(key, is_up)) {
            self.0.swap(place, if is_up { place - 1 } else { place + 1 });
        }
    }

    /// Takes over the name of an agent. Returns whether that is new.
    pub fn rename(&mut self, key: &AgentKey, name: &SharedString) -> bool {
        let pin = self.0.iter_mut().find(|pin| pin.key == *key && pin.name != *name);
        pin.map(|pin| pin.name = name.clone()).is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(profile: &str) -> AgentKey {
        AgentKey { machine: "m".into(), profile: profile.into() }
    }

    fn pins(names: &[&str]) -> Pins {
        let mut pins = Pins::default();
        names.iter().for_each(|name| pins.add(key(name), name.to_string().into()));
        pins
    }

    fn names(pins: &Pins) -> Vec<&str> {
        pins.iter().map(|pin| &*pin.key.profile).collect()
    }

    #[test]
    fn nobody_is_pinned_twice() {
        let mut pins = pins(&["a", "b", "a"]);
        assert_eq!(names(&pins), ["a", "b"]);
        // The same profile of another machine is another agent.
        pins.add(AgentKey { machine: "other".into(), profile: "a".into() }, "a".into());
        pins.remove(&key("a"));
        assert_eq!(names(&pins), ["b", "a"]);
        pins.remove_machine(&"other".into());
        assert_eq!(names(&pins), ["b"]);
    }

    #[test]
    fn moves_by_one_place_and_not_over_an_end() {
        let mut pins = pins(&["a", "b", "c"]);
        assert!(!pins.can_move(&key("a"), true) && !pins.can_move(&key("c"), false));
        pins.shift(&key("a"), true);
        pins.shift(&key("c"), false);
        assert_eq!(names(&pins), ["a", "b", "c"]);
        pins.shift(&key("c"), true);
        pins.shift(&key("a"), false);
        assert_eq!(names(&pins), ["c", "a", "b"]);
        assert!(!pins.can_move(&key("x"), true));
        pins.shift(&key("x"), true);
        assert_eq!(names(&pins), ["c", "a", "b"]);
    }

    #[test]
    fn keeps_the_last_name() {
        let mut pins = pins(&["a"]);
        assert!(pins.rename(&key("a"), &"Moss".into()) && !pins.rename(&key("a"), &"Moss".into()));
        assert!(!pins.rename(&key("b"), &"Moss".into()));
        let text = serde_json::to_string(&pins).unwrap();
        assert_eq!(text, r#"[{"machine":"m","profile":"a","name":"Moss"}]"#);
        assert_eq!(serde_json::from_str::<Pins>(&text).unwrap(), pins);
        // The name can be missing.
        assert_eq!(
            serde_json::from_str::<Pins>(r#"[{"machine":"m","profile":"a"}]"#).unwrap().iter().count(),
            1
        );
    }
}
