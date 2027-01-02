//! What is in the inbox: the results of routines, and which of them the user has read.

use crate::{
    chat::{ChatKey, ChatRef, Status},
    ids::{ChatId, ProfileId, RoutineId},
    theme::profile_hue,
    transcript::one_line,
};
use gpui::SharedString;
use serde_json::Value;
use std::{
    collections::HashMap,
    time::{Duration, Instant},
};

/// A run of a routine, as it is drawn.
#[derive(Clone, Debug, PartialEq)]
pub struct Item {
    pub key: ChatKey,
    /// The name of the routine.
    pub name: SharedString,
    /// The routine itself.
    pub job: RoutineId,
    /// The start of what Hermes wrote. It can be empty.
    pub preview: SharedString,
    /// In seconds since the Unix epoch.
    pub delivered_at: f64,
    pub is_unread: bool,
    pub is_running: bool,
    /// Whether the run failed and the user hasn't replied. Hermes says it since 1.1.3.
    pub has_failed: bool,
    pub hue: f32,
}

impl Item {
    pub fn chat(&self) -> ChatRef {
        ChatRef { key: self.key.clone(), title: self.name.clone() }
    }

    pub fn status(&self) -> Status {
        if self.is_running { Status::Working } else { Status::Idle }
    }
}

/// The items of a profile, from the answer of `inbox.list`. What can't be read is left out.
pub fn parse(machine: &SharedString, profile: &ProfileId, answer: &Value) -> Vec<Item> {
    let hue = profile_hue(profile);
    let item = |item: &Value| {
        let text = |name: &str| one_line(item[name].as_str().unwrap_or_default());
        let id = ChatId::new(item["session_id"].as_str().filter(|id| !id.is_empty())?);
        let name = [text("job_name"), text("job_id")].into_iter().find(|name| !name.is_empty());
        Some(Item {
            key: ChatKey { machine: machine.clone(), profile: profile.clone(), id },
            name: name.unwrap_or_else(|| "Untitled".into()).into(),
            job: RoutineId::new(text("job_id")),
            preview: text("preview").into(),
            delivered_at: item["delivered_at"].as_f64().unwrap_or(0.),
            is_unread: item["unread"] == true,
            is_running: item["running"] == true,
            has_failed: item["failed"] == true && item["running"] != true,
            hue,
        })
    };
    answer["items"].as_array().into_iter().flatten().filter_map(item).collect()
}

/// Whether a result that the user archives leaves the list, from the same answer. An older Hermes keeps listing it.
pub fn can_archive(answer: &Value) -> bool {
    answer["archive"] == true
}

/// The items of all profiles, the newest first.
pub fn merge<'a>(boxes: impl Iterator<Item = &'a [Item]>) -> Vec<Item> {
    let mut all: Vec<_> = boxes.flatten().cloned().collect();
    all.sort_by(|a, b| b.delivered_at.total_cmp(&a.delivered_at));
    all
}

/// The unread items that were still running in the last list.
pub fn just_finished(old: &[Item], new: &[Item]) -> Vec<ChatKey> {
    let was_running = |item: &&Item| old.iter().any(|it| it.key == item.key && it.is_running);
    let finished = new.iter().filter(|item| item.is_unread && !item.is_running).filter(was_running);
    finished.map(|item| item.key.clone()).collect()
}

/// Whether something was marked as unread here or as read, and when Hermes knew it, if it does already.
struct Mark {
    is_unread: bool,
    known_at: Option<Instant>,
}

/// What the user has read here, or marked as unread. A list that was asked for before Hermes knew it may still have it
/// the other way.
#[derive(Default)]
pub struct Reads(HashMap<ChatKey, Mark>);

impl Reads {
    /// Hermes is being told, unless it still is about the same item. Then this does nothing, since the two calls could
    /// overtake each other, and returns false.
    pub fn start(&mut self, key: &ChatKey, is_unread: bool) -> bool {
        let is_new = !self.is_pending(key);
        if is_new {
            self.0.insert(key.clone(), Mark { is_unread, known_at: None });
        }
        is_new
    }

    /// Whether Hermes is being told about an item.
    pub fn is_pending(&self, key: &ChatKey) -> bool {
        self.0.get(key).is_some_and(|mark| mark.known_at.is_none())
    }

    pub fn known(&mut self, key: &ChatKey, is_unread: bool, now: Instant) {
        self.0.insert(key.clone(), Mark { is_unread, known_at: Some(now) });
    }

    /// Hermes refused it.
    pub fn forget(&mut self, key: &ChatKey) {
        self.0.remove(key);
    }

    /// Corrects the list of a profile, which was asked for at `asked_at`.
    pub fn correct(&mut self, machine: &str, profile: &ProfileId, items: &mut [Item], asked_at: Instant) {
        self.0.retain(|key, mark| {
            let is_other = *key.machine != *machine || key.profile != *profile;
            is_other || mark.known_at.is_none_or(|known_at| known_at > asked_at)
        });
        self.apply(items, asked_at);
    }

    /// Corrects items without forgetting anything, since an earlier list may still come.
    pub fn apply(&self, items: &mut [Item], asked_at: Instant) {
        for item in items {
            let mark = self.0.get(&item.key);
            let mark = mark.filter(|mark| mark.known_at.is_none_or(|known_at| known_at > asked_at));
            item.is_unread = mark.map_or(item.is_unread, |mark| mark.is_unread);
        }
    }
}

/// The shortest time between two questions about a profile, unless the user asks.
const PAUSE: Duration = Duration::from_secs(5);

/// The longest one. It is how late a result can come while something else keeps Hermes busy.
const LONGEST_PAUSE: Duration = Duration::from_secs(30);

/// When a question that failed is asked again, each time after the last answer.
const RETRIES: [Duration; 3] = [Duration::from_secs(5), Duration::from_secs(30), Duration::from_secs(120)];

/// How long to wait before Hermes is asked about a profile again.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Pace {
    /// The time after the last answer in which there is no other question.
    pub pause: Duration,
    /// How long after that the question is asked again without a reason, because it failed.
    pub retry: Option<Duration>,
    failures: usize,
}

impl Default for Pace {
    fn default() -> Self {
        Self { pause: PAUSE, retry: None, failures: 0 }
    }
}

impl Pace {
    /// Hermes answered. Subagents look like runs until then, so what brings nothing new is asked less often.
    pub fn answered(&mut self, is_new: bool) {
        *self = match is_new {
            true => Self::default(),
            false => Self { pause: self.longer(), ..Self::default() },
        };
    }

    /// There was no answer, or a refusal that `can_pass`.
    pub fn failed(&mut self, can_pass: bool) {
        let retry = RETRIES.get(self.failures).filter(|_| can_pass);
        // The first retry comes soon, also if Hermes had nothing new for long.
        let pause = if self.failures == 0 { PAUSE } else { self.longer() };
        let retry = retry.map(|retry| retry.saturating_sub(pause));
        *self = Self { pause, retry, failures: self.failures + 1 };
    }

    fn longer(self) -> Duration {
        (self.pause * 2).min(LONGEST_PAUSE)
    }
}

/// The profiles whose inbox may have changed.
#[derive(Debug, PartialEq)]
pub enum Changed {
    /// Hermes doesn't say which.
    All,
    Only(Vec<ProfileId>),
}

/// Reads the event `sessions.changed`, which comes every two seconds while Hermes writes in any chat.
/// `is_news` says whether a session of a profile may be a run of a routine.
pub fn changed(payload: &Value, is_news: impl Fn(&ProfileId, &ChatId) -> bool) -> Changed {
    let Some(changes) = payload["changes"].as_array().filter(|changes| !changes.is_empty()) else {
        let profiles = payload["profiles"].as_array().filter(|profiles| !profiles.is_empty());
        let names = |profiles: &Vec<Value>| {
            profiles.iter().filter_map(|it| it.as_str().map(ProfileId::new)).collect()
        };
        return profiles.map_or(Changed::All, |profiles| Changed::Only(names(profiles)));
    };
    let mut only = Vec::new();
    for change in changes {
        let Some(profile) = change["profile"].as_str().map(ProfileId::new) else { return Changed::All };
        let ids = ["session_ids", "deleted_ids"].map(|name| change[name].as_array());
        let mut ids = ids.into_iter().flatten().flatten().filter_map(Value::as_str).peekable();
        let is_vague = change["full_refresh"] == true || ids.peek().is_none();
        if is_vague || ids.any(|id| is_news(&profile, &ChatId::new(id))) {
            only.push(profile);
        }
    }
    Changed::Only(only)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn item(profile: &'static str, id: &'static str, delivered_at: f64) -> Item {
        let answer = json!({"items": [{"session_id": id, "job_name": "A", "delivered_at": delivered_at,
            "unread": true}]});
        parse(&"m".into(), &profile.into(), &answer).remove(0)
    }

    #[test]
    fn reads_items_and_leaves_out_broken_ones() {
        let answer = json!({"unread_count": 1, "items": [
            {"session_id": "a", "job_id": "j", "job_name": "Morning\nnews", "delivered_at": 20.5,
                "preview": "Two  things", "unread": true, "running": false, "new_field": 1},
            {"job_name": "No session"},
            "nothing",
            {"session_id": "b", "job_id": "j2", "job_name": "", "running": true},
            {"session_id": "c"},
        ]});
        let items = parse(&"m".into(), &"work".into(), &answer);
        let names: Vec<_> = items.iter().map(|it| (&*it.key.id, &*it.name, &*it.preview)).collect();
        assert_eq!(names, [("a", "Morning news", "Two things"), ("b", "j2", ""), ("c", "Untitled", "")]);
        assert_eq!((&*items[0].key.machine, &*items[0].key.profile), ("m", "work"));
        assert_eq!((items[0].delivered_at, items[0].is_unread, items[0].is_running), (20.5, true, false));
        assert_eq!((items[1].delivered_at, items[1].is_unread, items[1].is_running), (0., false, true));
        assert_eq!(parse(&"m".into(), &"work".into(), &json!(null)), []);
    }

    #[test]
    fn only_hermes_says_that_a_run_failed_and_that_it_can_archive() {
        let has_failed = |more: Value| {
            let mut item = json!({"session_id": "a", "preview": "⚠️ Cron 'A' failed: no."});
            item.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
            parse(&"m".into(), &"work".into(), &json!({"items": [item]})).remove(0).has_failed
        };
        assert!(has_failed(json!({"failed": true})));
        assert!(!has_failed(json!({})) && !has_failed(json!({"failed": false})));
        assert!(!has_failed(json!({"failed": true, "running": true})));
        assert!(can_archive(&json!({"items": [], "archive": true})));
        assert!(!can_archive(&json!({"items": []})) && !can_archive(&json!({"archive": false})));
    }

    #[test]
    fn merges_the_newest_first() {
        let (work, home) = ([item("work", "a", 30.), item("work", "b", 10.)], [item("home", "c", 20.)]);
        let all = merge([&work[..], &[], &home[..]].into_iter());
        assert_eq!(all.iter().map(|it| &*it.key.id).collect::<Vec<_>>(), ["a", "c", "b"]);
    }

    #[test]
    fn finds_what_just_finished() {
        let done = [item("work", "a", 1.), item("work", "b", 1.)];
        let mut old = done.clone();
        old[0].is_running = true;
        assert_eq!(just_finished(&old, &done), [done[0].key.clone()]);
        // It was marked as unread, or is new.
        assert_eq!(just_finished(&done, &done), []);
        assert_eq!(just_finished(&[], &done), []);
        assert_eq!(just_finished(&old, &old), []);
    }

    #[test]
    fn an_old_list_does_not_undo_what_was_read() {
        let (mut reads, start) = (Reads::default(), Instant::now());
        let at = |seconds| start + Duration::from_secs(seconds);
        let is_unread = |reads: &mut Reads, profile: &'static str, asked_at| {
            let mut items = [item(profile, "a", 1.)];
            reads.correct("m", &profile.into(), &mut items, asked_at);
            items[0].is_unread
        };
        let key = item("work", "a", 1.).key;
        assert!(is_unread(&mut reads, "work", at(0)));
        assert!(reads.start(&key, false));
        assert!(!reads.start(&key, false) && !reads.start(&key, true) && reads.is_pending(&key));
        // Hermes hasn't answered yet, and another profile can have the same id.
        assert!(!is_unread(&mut reads, "work", at(1)));
        assert!(is_unread(&mut reads, "home", at(1)));
        reads.known(&key, false, at(5));
        assert!(!reads.is_pending(&key));
        assert!(!is_unread(&mut reads, "work", at(4)));
        // From here on, Hermes knows better.
        assert!(is_unread(&mut reads, "work", at(6)));
        assert!(is_unread(&mut reads, "work", at(4)));

        reads.start(&key, false);
        reads.forget(&key);
        assert!(is_unread(&mut reads, "work", at(1)));
    }

    #[test]
    fn an_old_list_does_not_undo_a_mark() {
        let (mut reads, start) = (Reads::default(), Instant::now());
        let at = |seconds| start + Duration::from_secs(seconds);
        let mut read = item("work", "a", 1.);
        read.is_unread = false;
        let is_unread = |reads: &Reads, asked_at| {
            let mut items = [read.clone()];
            reads.apply(&mut items, asked_at);
            items[0].is_unread
        };
        assert!(reads.start(&read.key, true));
        assert!(is_unread(&reads, at(1)));
        reads.known(&read.key, true, at(5));
        assert!(is_unread(&reads, at(4)));
        // It was read elsewhere since then.
        assert!(!is_unread(&reads, at(6)));
        assert!(is_unread(&reads, at(4)), "nothing is forgotten");
    }

    #[test]
    fn asks_less_often_while_nothing_is_new() {
        let mut pace = Pace::default();
        let mut pauses = [false, false, false, false, true, false].into_iter().map(|is_new| {
            pace.answered(is_new);
            assert_eq!(pace.retry, None);
            pace.pause.as_secs()
        });
        assert!(pauses.by_ref().eq([10, 20, 30, 30, 5, 10]));
    }

    #[test]
    fn asks_again_after_a_failure_but_not_forever() {
        let mut pace = Pace::default();
        (0..4).for_each(|_| pace.answered(false));
        let mut waits = Vec::new();
        for _ in 0..5 {
            pace.failed(true);
            waits.push(pace.retry.map(|retry| (pace.pause + retry).as_secs()));
        }
        assert_eq!(waits, [Some(5), Some(30), Some(120), None, None]);
        assert_eq!(pace.pause, LONGEST_PAUSE);

        pace.answered(true);
        assert_eq!(pace, Pace::default());
        // Hermes would say the same again.
        pace.failed(false);
        assert_eq!(pace.retry, None);
    }

    #[test]
    fn finds_the_profiles_that_changed() {
        let is_news = |profile: &ProfileId, id: &ChatId| &**profile == "work" && id.starts_with("run");
        let only = |names: &[&'static str]| Changed::Only(names.iter().map(|name| (*name).into()).collect());
        // An older Hermes only says that something changed.
        assert_eq!(changed(&json!({}), is_news), Changed::All);
        assert_eq!(changed(&json!(null), is_news), Changed::All);
        assert_eq!(changed(&json!({"profiles": ["work"]}), is_news), only(&["work"]));

        let change = |profile: &str, more: Value| {
            let mut change = json!({"profile": profile, "seq": 1, "full_refresh": false});
            change.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
            json!({"profiles": [profile], "changes": [change]})
        };
        assert_eq!(changed(&change("work", json!({"session_ids": ["chat"]})), is_news), only(&[]));
        assert_eq!(
            changed(&change("work", json!({"session_ids": ["chat", "run"]})), is_news),
            only(&["work"])
        );
        assert_eq!(changed(&change("work", json!({"deleted_ids": ["run"]})), is_news), only(&["work"]));
        assert_eq!(changed(&change("home", json!({"session_ids": ["run"]})), is_news), only(&[]));
        assert_eq!(changed(&change("home", json!({"full_refresh": true})), is_news), only(&["home"]));
        assert_eq!(changed(&change("home", json!({})), is_news), only(&["home"]));
    }
}
