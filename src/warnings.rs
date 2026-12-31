//! What Hermes says besides the chats, such as that the credits are used up or the disk is full.
//!
//! It says so to each chat that it concerns, and also takes it back for each. The user reads it once, so it is a line above
//! the message box of only one of the chats in view.

use crate::{
    chat::visible,
    ids::{ChatId, ProfileId},
    transcript::one_line,
};
use gpui::{App, AppContext, Context, Entity, Global, SharedString, Task};
use serde_json::Value;
use std::{
    collections::HashSet,
    time::{Duration, Instant},
};

const SHOW: &str = "notification.show";
const CLEAR: &str = "notification.clear";

/// The card of the failed turn says it already.
const LIMIT_REACHED: &str = "credits.window_limit";

/// How long good news stay at most.
const MOST_NEWS: Duration = Duration::from_secs(10);

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Level {
    Info,
    Success,
    Warning,
    Error,
}

/// Where Hermes said something.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Place {
    pub machine: SharedString,
    pub profile: ProfileId,
    pub chat: ChatId,
}

/// Something that Hermes says of a profile.
#[derive(Clone, Debug, PartialEq)]
pub struct Warning {
    machine: SharedString,
    profile: ProfileId,
    /// Hermes replaces it with the next one that has the same.
    key: String,
    pub level: Level,
    pub text: SharedString,
    pub detail: SharedString,
    ends: Option<Instant>,
    /// The chats that it concerns.
    chats: HashSet<ChatId>,
    is_hidden: bool,
}

impl Warning {
    fn parse(payload: &Value, place: &Place, now: Instant) -> Option<Self> {
        let string = |name: &str| payload[name].as_str().unwrap_or_default();
        let whole = visible(string("text").trim());
        // Hermes begins with a sign for the level, and the app has its own.
        let text = whole.trim_start_matches(['•', '⚠', '✕', '✗', '✓', '\u{fe0f}', ' ']);
        let text = one_line(text);
        let key = string("key");
        if text.is_empty() || key == LIMIT_REACHED {
            return None;
        }
        let level = match string("level") {
            "error" => Level::Error,
            "warn" => Level::Warning,
            "success" => Level::Success,
            _ => Level::Info,
        };
        let ttl = payload["ttl_ms"].as_u64().filter(|ttl| *ttl > 0).map(Duration::from_millis);
        let ttl = ttl.filter(|_| string("kind") == "ttl");
        let ttl = if level < Level::Warning { Some(ttl.unwrap_or(MOST_NEWS).min(MOST_NEWS)) } else { ttl };
        let detail = visible(string("detail").trim());
        Some(Self {
            machine: place.machine.clone(),
            profile: place.profile.clone(),
            // One without a key is replaced only by itself.
            key: if key.is_empty() { text.clone() } else { key.to_owned() },
            level,
            detail: if detail.is_empty() { text.clone().into() } else { detail.into() },
            text: text.into(),
            ends: ttl.and_then(|ttl| now.checked_add(ttl)),
            chats: HashSet::from([place.chat.clone()]),
            is_hidden: false,
        })
    }

    fn is_of(&self, place: &Place) -> bool {
        self.machine == place.machine && self.profile == place.profile
    }

    /// Whether the user would read the same twice, also for two profiles.
    fn says_the_same(&self, other: &Self) -> bool {
        self.machine == other.machine && self.key == other.key && self.text == other.text
    }
}

/// All that holds now, without the parts of the app around it.
#[derive(Default)]
struct Book {
    /// The newest is the last one.
    all: Vec<Warning>,
    /// The chats in view, and first the one that the user is in.
    in_view: Vec<Place>,
}

impl Book {
    /// Takes an event, and says whether something changed.
    fn hear(&mut self, kind: &str, payload: &Value, place: &Place, now: Instant) -> bool {
        match kind {
            SHOW => Warning::parse(payload, place, now).is_some_and(|new| self.show(new, place)),
            _ => self.clear(payload, place),
        }
    }

    fn show(&mut self, mut new: Warning, place: &Place) -> bool {
        let old = self.all.iter().position(|it| it.is_of(place) && it.key == new.key);
        if let Some(old) = old {
            let known = &mut self.all[old];
            new.chats.extend(known.chats.iter().cloned());
            if (known.level, &known.text, &known.detail) == (new.level, &new.text, &new.detail) {
                // Hermes repeats it, or says it to the next chat. The user may have hidden it.
                (new.is_hidden, new.ends) = (known.is_hidden, known.ends);
                let is_new = known.chats != new.chats;
                *known = new;
                return is_new;
            }
            self.all.remove(old);
        } else {
            // Another profile says the same.
            new.is_hidden = self.all.iter().any(|it| it.is_hidden && it.says_the_same(&new));
        }
        self.all.push(new);
        true
    }

    fn clear(&mut self, payload: &Value, place: &Place) -> bool {
        let Some(key) = payload["key"].as_str() else { return false };
        let scope = payload["scope"].as_str();
        let mut has_changed = false;
        self.all.retain_mut(|it| {
            if !it.is_of(place) || it.key != key {
                return true;
            }
            if scope == Some("session") {
                has_changed |= it.chats.remove(&place.chat);
                return !it.chats.is_empty();
            }
            has_changed = true;
            false
        });
        has_changed
    }

    /// Hermes tells a chat nothing more once it is closed, so what it said there can be over.
    fn forget(&mut self, place: &Place) -> bool {
        let count = self.all.len();
        self.all.retain_mut(|it| !it.is_of(place) || !it.chats.remove(&place.chat) || !it.chats.is_empty());
        self.all.len() != count
    }

    fn end(&mut self, now: Instant) -> bool {
        let count = self.all.len();
        self.all.retain(|it| it.ends.is_none_or(|ends| ends > now));
        self.all.len() != count
    }

    fn hide(&mut self, warning: &Warning) {
        self.all.iter_mut().filter(|it| it.says_the_same(warning)).for_each(|it| it.is_hidden = true);
    }

    /// What stands above the message box of a chat: the worst, and of these the newest.
    fn line(&self, place: &Place) -> Option<&Warning> {
        let concerns = |it: &Warning, place: &Place| it.is_of(place) && it.chats.contains(&place.chat);
        let is_first = |warning: &Warning| {
            let same = || self.all.iter().filter(|it| it.says_the_same(warning));
            self.in_view.iter().find(|place| same().any(|it| concerns(it, place))) == Some(place)
        };
        let own = self.all.iter().filter(|it| !it.is_hidden && concerns(it, place));
        own.filter(|it| is_first(it)).max_by_key(|it| it.level)
    }
}

/// The same for all chats.
#[derive(Default)]
pub struct Warnings {
    book: Book,
    /// Takes away what Hermes says only for a while.
    ending: Option<Task<()>>,
}

struct Shared(Entity<Warnings>);

impl Global for Shared {}

/// Whether the event is only about this.
pub fn is_ours(kind: &str) -> bool {
    matches!(kind, SHOW | CLEAR)
}

impl Warnings {
    pub fn of(cx: &mut App) -> Entity<Self> {
        if !cx.has_global::<Shared>() {
            let warnings = cx.new(|_| Self::default());
            cx.set_global(Shared(warnings));
        }
        cx.global::<Shared>().0.clone()
    }

    pub fn hear(&mut self, kind: &str, payload: &Value, place: &Place, cx: &mut Context<Self>) {
        if self.book.hear(kind, payload, place, Instant::now()) {
            self.changed(cx);
        }
    }

    pub fn forget(&mut self, place: &Place, cx: &mut Context<Self>) {
        if self.book.forget(place) {
            self.changed(cx);
        }
    }

    pub fn hide(&mut self, warning: &Warning, cx: &mut Context<Self>) {
        self.book.hide(warning);
        self.changed(cx);
    }

    /// Takes the chats in view, and first the one that the user is in.
    pub fn set_in_view(&mut self, chats: Vec<Place>, cx: &mut Context<Self>) {
        if self.book.in_view != chats {
            self.book.in_view = chats;
            if !self.book.all.is_empty() {
                cx.notify();
            }
        }
    }

    pub fn line(&self, place: &Place) -> Option<&Warning> {
        self.book.line(place)
    }

    fn changed(&mut self, cx: &mut Context<Self>) {
        cx.notify();
        let next = self.book.all.iter().filter_map(|it| it.ends).min();
        self.ending = next.map(|next| {
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(next.saturating_duration_since(Instant::now())).await;
                this.update(cx, |this, cx| {
                    this.book.end(Instant::now().max(next));
                    this.changed(cx);
                })
                .ok();
            })
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn place(profile: &str, chat: &str) -> Place {
        Place { machine: "m".into(), profile: ProfileId::new(profile), chat: ChatId::new(chat) }
    }

    fn low(text: &str) -> Value {
        json!({"text": text, "level": "warn", "kind": "sticky", "key": "credits.usage", "ttl_ms": null})
    }

    /// Two chats of a profile and one of another, all in view.
    fn book() -> (Book, [Place; 3]) {
        let places = [place("a", "1"), place("a", "2"), place("b", "3")];
        (Book { in_view: places.to_vec(), ..Book::default() }, places)
    }

    fn lines(book: &Book) -> Vec<Option<&str>> {
        book.in_view.iter().map(|place| book.line(place).map(|it| &*it.text)).collect()
    }

    #[test]
    fn the_same_key_replaces() {
        let (mut book, [one, ..]) = book();
        let now = Instant::now();
        assert!(book.hear(SHOW, &low("⚠ Credits 75% used"), &one, now));
        assert!(!book.hear(SHOW, &low("⚠\u{fe0f} Credits 75% used"), &one, now), "a repeated event");
        assert!(book.hear(SHOW, &low("⚠ Credits 90% used"), &one, now));
        assert_eq!((lines(&book), book.all.len()), (vec![Some("Credits 90% used"), None, None], 1));
        // The worst comes first.
        let paused =
            json!({"text": "✕ Paused", "level": "error", "kind": "sticky", "key": "credits.depleted"});
        assert!(book.hear(SHOW, &paused, &one, now) && book.hear(SHOW, &low("Credits 95% used"), &one, now));
        assert_eq!(lines(&book)[0], Some("Paused"));
        assert!(book.hear(CLEAR, &json!({"key": "credits.depleted"}), &one, now));
        assert_eq!(lines(&book)[0], Some("Credits 95% used"));
    }

    #[test]
    fn one_for_all_is_in_one_chat() {
        let (mut book, places) = book();
        let now = Instant::now();
        for place in &places {
            assert!(book.hear(SHOW, &low("Low"), place, now));
        }
        assert_eq!(lines(&book), [Some("Low"), None, None]);
        // The user goes to another one.
        book.in_view.rotate_left(2);
        assert_eq!(lines(&book), [Some("Low"), None, None]);
        // Once hidden, it doesn't come back in the next, or with the next profile.
        let warning = book.line(&places[2]).cloned().unwrap();
        book.hide(&warning);
        assert_eq!(lines(&book), [None; 3]);
        assert!(!book.hear(SHOW, &low("Low"), &places[0], now));
        assert!(book.hear(SHOW, &low("Low"), &place("c", "4"), now));
        book.in_view.push(place("c", "4"));
        assert_eq!(lines(&book), [None; 4]);
        // Only something new does.
        assert!(book.hear(SHOW, &low("Lower"), &places[1], now));
        assert_eq!(lines(&book), [None, Some("Lower"), None, None]);
        // A chat that isn't in view shows nothing, and takes nothing from another.
        book.in_view = vec![places[2].clone()];
        assert_eq!(lines(&book), [None]);
    }

    #[test]
    fn is_taken_back_by_its_scope() {
        let now = Instant::now();
        let clear = |scope: Value| json!({"key": "credits.usage", "scope": scope});
        let cleared = |scope: Value, by: usize| {
            let (mut book, places) = book();
            places.iter().for_each(|place| _ = book.hear(SHOW, &low("Low"), place, now));
            assert!(!book.hear(CLEAR, &json!({"key": "credits.other"}), &places[by], now));
            assert!(book.hear(CLEAR, &clear(scope), &places[by], now));
            (lines(&book).iter().position(Option::is_some), book.all.len())
        };
        assert_eq!(cleared(json!("session"), 0), (Some(1), 2), "the other chat still has it");
        assert_eq!(cleared(json!("session"), 2), (Some(0), 1));
        assert_eq!(cleared(json!("account"), 0), (Some(2), 1), "another profile can have another account");
        assert_eq!(cleared(Value::Null, 1), (Some(2), 1));
        // The last chat that needed it closed.
        let (mut book, places) = book();
        book.hear(SHOW, &low("Low"), &places[0], now);
        assert!(!book.forget(&places[1]) && book.forget(&places[0]) && book.all.is_empty());
    }

    #[test]
    fn ends_after_its_time() {
        let now = Instant::now();
        let stays = |level: &str, kind: &str, ttl: Value| {
            let (mut book, [one, ..]) = book();
            book.hear(SHOW, &json!({"text": "A", "level": level, "kind": kind, "ttl_ms": ttl}), &one, now);
            let mut is_there = |seconds: &u64| {
                book.end(now + Duration::from_secs(*seconds));
                !book.all.is_empty()
            };
            [2, 9, 14, 100].iter().take_while(|it| is_there(it)).count()
        };
        assert_eq!(stays("warn", "sticky", Value::Null), 4);
        assert_eq!(stays("warn", "ttl", json!(15000)), 3);
        assert_eq!(stays("error", "ttl", json!(3000)), 1);
        // Good news never stay.
        assert_eq!(stays("success", "ttl", json!(8000)), 1);
        assert_eq!(stays("info", "ttl", json!(60000)), 2);
        assert_eq!(stays("info", "sticky", Value::Null), 2);
        assert_eq!(stays("news", "agent", Value::Null), 2);
    }

    #[test]
    fn shows_only_what_says_something() {
        let read = |payload: Value| Warning::parse(&payload, &place("a", "1"), Instant::now());
        assert_eq!(read(json!({"text": " ⚠ ", "level": "warn"})), None);
        assert_eq!(read(json!({"level": "warn", "key": "a"})), None);
        assert_eq!(read(json!({"text": "Limit reached", "level": "error", "key": LIMIT_REACHED})), None);
        let disk = json!({"text": "⚠ Low disk\n(3 GB free)", "level": "warn", "detail": "Old chats:\n/autoprune on"});
        let disk = read(disk).unwrap();
        assert_eq!((&*disk.text, &*disk.detail), ("Low disk (3 GB free)", "Old chats:\n/autoprune on"));
        assert_eq!(&*read(json!({"text": "✓ Restored", "level": "success"})).unwrap().detail, "Restored");
    }
}
