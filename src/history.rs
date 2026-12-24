//! What the user typed before. Hermes keeps it for each profile, over all chats and all of its apps, and only
//! the owner may read it. The app holds it in memory, and never puts it on the disk or into a log. A Hermes
//! that is too old or refuses it has none, and the app says nothing about that.

use crate::gateway::{Gateway, Refusal};
use gpui::{App, BorrowAppContext, Global, SharedString};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    rc::Rc,
    sync::{Arc, Weak},
    time::{Duration, Instant},
};

/// After this long, another app may well have added to it.
const OLD: Duration = Duration::from_secs(60);

/// Hermes gives no more entries, and none that is longer.
const MOST: usize = 1000;
const LONGEST: usize = 2000;

/// The messages, the newest first.
pub type Entries = Rc<[SharedString]>;

#[derive(Default)]
struct Profile {
    /// The connection that it belongs to. Another one may be for another user.
    gateway: Weak<Gateway>,
    entries: Option<Entries>,
    read_at: Option<Instant>,
    is_reading: bool,
    is_refused: bool,
    /// What Hermes took while the list was read, which may not have it yet.
    added: Vec<SharedString>,
}

#[derive(Default)]
pub struct History(HashMap<(SharedString, SharedString), Profile>);

impl Global for History {}

/// The machine and the profile.
type Key = (SharedString, SharedString);

impl History {
    /// The list, if it was read.
    pub fn of(gateway: &Arc<Gateway>, key: &Key, cx: &App) -> Option<Entries> {
        let profile = cx.try_global::<Self>()?.0.get(key)?;
        profile.entries.clone().filter(|_| profile.gateway.as_ptr() == Arc::as_ptr(gateway))
    }

    pub fn is_reading(key: &Key, cx: &App) -> bool {
        cx.try_global::<Self>().and_then(|it| it.0.get(key)).is_some_and(|it| it.is_reading)
    }

    /// Reads the list, unless it is here and not old.
    pub fn load(gateway: &Arc<Gateway>, key: Key, cx: &mut App) {
        let known = cx.try_global::<Self>().and_then(|it| it.0.get(&key));
        let known = known.filter(|it| it.gateway.as_ptr() == Arc::as_ptr(gateway));
        let is_fresh = |it: &Profile| it.read_at.is_some_and(|at| at.elapsed() < OLD);
        if known.is_some_and(|it| it.is_reading || it.is_refused || is_fresh(it)) {
            return;
        }
        let profile = cx.default_global::<Self>().0.entry(key.clone()).or_default();
        if profile.gateway.as_ptr() != Arc::as_ptr(gateway) {
            *profile = Profile { gateway: Arc::downgrade(gateway), ..Default::default() };
        }
        profile.is_reading = true;
        profile.added.clear();
        let gateway = gateway.clone();
        cx.spawn(async move |cx| {
            let params = json!({"profile": key.1.as_str()});
            let answer = gateway.call("prompt.history.list", params).await;
            cx.update(|cx| {
                cx.update_global::<Self, _>(|this, _| {
                    // There may be a new connection meanwhile, with its own question.
                    if let Some(profile) = this.0.get_mut(&key)
                        && profile.gateway.as_ptr() == Arc::as_ptr(&gateway)
                    {
                        profile.read(answer);
                    }
                })
            });
        })
        .detach();
    }

    /// Adds a message that Hermes has taken. If that fails, the user has nothing to know about it.
    pub fn add(gateway: &Arc<Gateway>, key: Key, text: &str, cx: &mut App) {
        let text = SharedString::from(text.trim().to_owned());
        // A late answer of an old connection must not take the place of what a new one has.
        let known = cx.try_global::<Self>().and_then(|it| it.0.get(&key));
        let known = known.filter(|it| it.gateway.as_ptr() == Arc::as_ptr(gateway));
        if text.is_empty() || known.is_some_and(|it| it.is_refused) {
            return;
        }
        let gateway = gateway.clone();
        cx.spawn(async move |cx| {
            let params = json!({"profile": key.1.as_str(), "text": text.as_str()});
            let Ok(answer) = gateway.call("prompt.history.add", params).await else { return };
            cx.update(|cx| {
                cx.update_default_global::<Self, _>(|this, _| {
                    if let Some(profile) = this.0.get_mut(&key)
                        && profile.gateway.as_ptr() == Arc::as_ptr(&gateway)
                    {
                        profile.added(text, answer["remembered"] != Value::Bool(false));
                    }
                })
            });
        })
        .detach();
    }
}

impl Profile {
    /// Takes the answer to the question for the list.
    fn read(&mut self, answer: anyhow::Result<Value>) {
        self.is_reading = false;
        let added = std::mem::take(&mut self.added);
        match answer {
            Ok(answer) => {
                let entries = answer["entries"].as_array().into_iter().flatten().filter_map(Value::as_str);
                let entries = entries.filter(|it| !it.is_empty()).map(|it| SharedString::from(it.to_owned()));
                let entries = entries.filter(|it| !added.contains(it));
                let all = added.iter().rev().cloned().chain(entries);
                self.entries = Some(all.take(MOST).collect());
                self.read_at = Some(Instant::now());
            }
            Err(error) => {
                if error.downcast_ref::<Refusal>().is_some_and(is_final) {
                    self.is_refused = true;
                    self.entries = None;
                }
            }
        }
    }

    /// Hermes was given this message. It says whether it kept it.
    fn added(&mut self, text: SharedString, is_remembered: bool) {
        // Hermes doesn't list one that is longer, so it would be gone after the next reading.
        let is_kept = is_remembered && text.chars().count() <= LONGEST;
        self.added.retain(|it| *it != text);
        if let Some(entries) = &self.entries {
            let others = entries.iter().filter(|it| **it != text).cloned();
            let newest = is_kept.then(|| text.clone());
            self.entries = Some(newest.into_iter().chain(others).take(MOST).collect());
        }
        if is_kept && self.is_reading {
            self.added.push(text);
        }
    }
}

/// Whether Hermes will say the same each time.
fn is_final(refusal: &Refusal) -> bool {
    let message = refusal.message.as_str();
    refusal.is_unknown_method() || matches!(message, "permission_denied" | "profile_mismatch")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entries(profile: &Profile) -> Vec<&str> {
        profile.entries.iter().flat_map(|it| it.iter()).map(|it| it.as_ref()).collect()
    }

    fn refusal(code: i64, message: &str) -> anyhow::Error {
        Refusal { code, message: message.into(), data: Value::Null }.into()
    }

    #[test]
    fn what_was_sent_is_the_newest() {
        let mut profile = Profile::default();
        profile.read(Ok(json!({"entries": ["two", "one"]})));
        profile.added("one".into(), true);
        assert_eq!(entries(&profile), ["one", "two"], "and there only once");
        profile.added("my secret".into(), false);
        assert_eq!(entries(&profile), ["one", "two"]);
        profile.added("two".into(), false);
        assert_eq!(entries(&profile), ["one"], "what Hermes leaves out is forgotten");
        profile.added("x".repeat(LONGEST + 1).into(), true);
        assert_eq!(entries(&profile), ["one"], "Hermes doesn't list it");
    }

    #[test]
    fn a_reading_keeps_what_was_sent_meanwhile() {
        let mut profile = Profile { is_reading: true, ..Default::default() };
        profile.added("three".into(), true);
        profile.added("four".into(), true);
        assert!(profile.entries.is_none(), "there is no list yet");
        profile.read(Ok(json!({"entries": ["three", "two"]})));
        assert_eq!(entries(&profile), ["four", "three", "two"]);
    }

    #[test]
    fn a_refusal_is_the_end_of_it_and_a_lost_answer_is_not() {
        let mut profile = Profile::default();
        profile.read(Ok(json!({"entries": ["one"]})));
        profile.read(Err(anyhow::anyhow!("The connection is lost.")));
        assert!(!profile.is_refused);
        assert_eq!(entries(&profile), ["one"]);
        profile.read(Err(refusal(4001, "runtime_draining")));
        assert!(!profile.is_refused, "the profile is still starting");
        for error in [refusal(4001, "permission_denied"), refusal(-32601, "unknown method")] {
            let mut profile = Profile::default();
            profile.read(Ok(json!({"entries": ["one"]})));
            profile.read(Err(error));
            assert!(profile.is_refused && profile.entries.is_none());
        }
    }
}
