//! What the user has read, and what of it Hermes has to be told.
//!
//! Hermes is told little: once when a chat with news comes into view, once when a turn is over that the user
//! watched, and when the user leaves a chat. What it is told makes it say that the list changed, so nothing is told
//! twice for the same change.

use crate::{
    chat::ChatKey,
    seen::{Reading, Seen},
};
use gpui::SharedString;
use std::{
    collections::{HashMap, HashSet},
    time::{Duration, Instant},
};

/// The shortest time between two messages to Hermes about a chat that stays in view.
const PAUSE: Duration = Duration::from_secs(10);

/// When Hermes is told again after that failed. After the last one it isn't, until the chat has news.
const RETRIES: [Duration; 2] = [Duration::from_secs(10), Duration::from_secs(60)];

/// What the list says about a chat.
#[derive(Clone, Copy, Debug)]
pub struct Facts {
    pub updated_at: f64,
    pub reading: Reading,
    /// Hermes works in it, or waits for the user.
    pub is_busy: bool,
}

/// Where a chat is that Hermes has to be told about.
#[derive(Clone, Copy, Debug)]
pub struct Place {
    pub facts: Facts,
    pub is_in_view: bool,
    pub is_connected: bool,
}

/// How Hermes took a message.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Answer {
    Done,
    /// It would say the same again.
    Refused,
    Failed,
}

/// What to do after an answer.
#[derive(Debug, PartialEq)]
pub enum Next {
    Nothing,
    /// The user wanted something else meanwhile.
    Tell {
        is_unread: bool,
    },
    /// What the user wanted didn't work, and the list says this about the chat again.
    Undo(Reading),
}

/// The user saw something that Hermes has to be told.
#[derive(Debug, Default)]
struct Untold {
    /// It doesn't wait for the end of a turn or a pause, since the user just came or left.
    is_urgent: bool,
    failures: usize,
    /// After a failure, when to try again.
    again_at: Option<Instant>,
}

/// How a chat was before the user marked it.
#[derive(Debug)]
struct Before {
    reading: Reading,
    seen_at: Option<f64>,
    is_overruled: bool,
}

/// What Hermes is being told, or was told since the last list.
#[derive(Debug)]
struct Write {
    is_unread: bool,
    /// This is there if the user marked the chat, and not only looked at it.
    before: Option<Before>,
    /// What the user wants after it.
    next: Option<(bool, Before)>,
    failures: usize,
    /// When Hermes answered. Lists that were asked for before can be older than the write.
    known_at: Option<Instant>,
}

/// The user left a chat while a list was on its way.
#[derive(Debug)]
struct Left {
    at: Instant,
    /// That list isn't asked for yet.
    is_next: bool,
}

pub struct Reads {
    seen: Seen,
    has_changed: bool,
    /// Chats in view that stay unread until the user opens them again.
    held: HashSet<ChatKey>,
    untold: HashMap<ChatKey, Untold>,
    writes: HashMap<ChatKey, Write>,
    /// The last change of a chat that Hermes was told about, and when.
    told: HashMap<ChatKey, (f64, Instant)>,
    /// Chats that this login can't mark.
    refused: HashSet<ChatKey>,
    left: HashMap<ChatKey, Left>,
}

impl Reads {
    pub fn new(seen: Seen) -> Self {
        Self {
            seen,
            has_changed: false,
            held: HashSet::new(),
            untold: HashMap::new(),
            writes: HashMap::new(),
            told: HashMap::new(),
            refused: HashSet::new(),
            left: HashMap::new(),
        }
    }

    /// What has to be saved, if it changed since the last time.
    pub fn changed(&mut self) -> Option<Seen> {
        std::mem::take(&mut self.has_changed).then(|| self.seen.clone())
    }

    /// Takes over a machine with its first list, where `newest` is the last change in it.
    pub fn add_machine(&mut self, id: &str, newest: f64) {
        self.has_changed |= self.seen.add_machine(id, newest);
    }

    pub fn remove_machine(&mut self, id: &SharedString) {
        self.seen.remove_machine(id);
        self.has_changed = true;
        self.held.retain(|key| key.machine != *id);
        self.untold.retain(|key, _| key.machine != *id);
        self.writes.retain(|key, _| key.machine != *id);
        self.told.retain(|key, _| key.machine != *id);
        self.refused.retain(|key| key.machine != *id);
        self.left.retain(|key, _| key.machine != *id);
    }

    /// Whether the chat has something new for the user, or is marked as unread.
    pub fn is_missed(&self, key: &ChatKey, updated_at: f64, reading: Reading, is_in_view: bool) -> bool {
        self.held.contains(key) || !is_in_view && self.seen.is_missed(key, updated_at, reading)
    }

    /// Whether the chat is in view and stays unread nevertheless.
    pub fn is_held(&self, key: &ChatKey) -> bool {
        self.held.contains(key)
    }

    /// Whether Hermes is being told what the user wants.
    pub fn is_marking(&self, key: &ChatKey) -> bool {
        let is_wanted =
            |write: &Write| write.known_at.is_none() && write.before.is_some() || write.next.is_some();
        self.writes.get(key).is_some_and(is_wanted)
    }

    /// The chats that Hermes may have to be told about.
    pub fn untold(&self) -> impl Iterator<Item = &ChatKey> {
        self.untold.keys()
    }

    /// Corrects what a list says about a chat, which was asked for at `asked_at`.
    pub fn correct(&mut self, key: &ChatKey, reading: Reading, asked_at: Instant) -> Reading {
        if let Some(write) = self.writes.get_mut(key) {
            if write.known_at.is_none_or(|known_at| asked_at < known_at) {
                let wanted = write.next.as_mut().map(|(is_unread, before)| (*is_unread, before));
                let before = write.before.as_mut().map(|before| (write.is_unread, before));
                let Some((true, before)) = wanted.or(before) else { return reading };
                before.reading = reading;
                return Reading::Unread;
            }
            let is_unread = write.is_unread;
            self.writes.remove(key);
            if !is_unread {
                // Hermes had it as read, so a mark is a new one.
                self.has_changed |= self.seen.overrule(key, false);
            }
        }
        if reading != Reading::Unread {
            self.has_changed |= self.seen.overrule(key, false);
        } else if !self.seen.is_overruled(key) {
            self.told.remove(key);
        }
        reading
    }

    fn see(&mut self, key: &ChatKey, facts: Facts, is_urgent: bool) {
        let Facts { updated_at, reading, .. } = facts;
        let is_news = match reading {
            Reading::Unknown => false,
            // Hermes takes it for read, but this app on another computer doesn't.
            Reading::Untracked => self.seen.is_missed(key, updated_at, reading),
            Reading::Unread => true,
            Reading::ReadAt(time) => updated_at > time,
        };
        let is_told = self.told.get(key).is_some_and(|(time, _)| updated_at <= *time);
        if is_news && !is_told && !self.refused.contains(key) {
            self.untold.entry(key.clone()).or_default().is_urgent |= is_urgent;
        }
        self.has_changed |= self.seen.mark(key, updated_at);
        if reading == Reading::Unread {
            self.has_changed |= self.seen.overrule(key, true);
        }
    }

    /// The user opened a chat, which may have been in view before.
    pub fn opened(&mut self, key: &ChatKey, facts: Option<Facts>) {
        self.held.remove(key);
        self.left.remove(key);
        if let Some(facts) = facts {
            self.see(key, facts, true);
        }
    }

    /// A list came while the chat was in view.
    pub fn watched(&mut self, key: &ChatKey, facts: Facts) {
        if facts.reading == Reading::Unread && !self.seen.is_overruled(key) {
            // Somebody wants to come back to it, which must not be undone because it is still open here.
            self.held.insert(key.clone());
            self.untold.remove(key);
            return;
        }
        self.held.remove(key);
        self.see(key, facts, false);
    }

    /// The user left a chat. If `is_behind`, the list doesn't have all yet that the user saw, and `is_next`
    /// says that it isn't asked for yet.
    pub fn left(
        &mut self,
        key: &ChatKey,
        facts: Option<Facts>,
        is_behind: bool,
        is_next: bool,
        now: Instant,
    ) {
        if self.held.remove(key) {
            return;
        }
        let Some(facts) = facts else { return };
        self.see(key, facts, true);
        if let Some(untold) = self.untold.get_mut(key) {
            untold.is_urgent = true;
        }
        // The end of a turn that goes on is news.
        if is_behind && !facts.is_busy {
            self.left.insert(key.clone(), Left { at: now, is_next });
        }
    }

    /// Chats of a machine whose last changes the user saw, but the list didn't have them.
    pub fn just_left(&self, machine: &SharedString) -> Vec<ChatKey> {
        self.left.keys().filter(|key| key.machine == *machine).cloned().collect()
    }

    /// A list came that was asked for at `asked_at`, after the user left the chat.
    pub fn listed_after(&mut self, key: &ChatKey, facts: Option<Facts>, asked_at: Instant) {
        let Some(left) = self.left.get(key) else { return };
        let is_after = asked_at > left.at;
        let is_last = is_after || !left.is_next;
        let is_seen = |facts: &Facts| {
            let is_marked = facts.reading == Reading::Unread && !self.seen.is_overruled(key);
            !is_marked && !(is_after && facts.is_busy)
        };
        let seen = facts.filter(is_seen);
        if is_last || seen.is_none() {
            self.left.remove(key);
        }
        if let Some(facts) = seen {
            self.see(key, facts, true);
        }
    }

    /// The list couldn't be read, so nobody knows what the user saw last.
    pub fn list_failed(&mut self, machine: &SharedString) {
        self.left.retain(|key, _| key.machine != *machine);
    }

    /// Takes the chats that Hermes has to be told are read now, and how long to wait until there may be others.
    pub fn due(
        &mut self,
        now: Instant,
        is_window_active: bool,
        find: impl Fn(&ChatKey) -> Option<Place>,
    ) -> (Vec<ChatKey>, Option<Duration>) {
        let (mut due, mut wait) = (Vec::new(), None::<Duration>);
        let (seen, told, writes) = (&self.seen, &self.told, &self.writes);
        self.untold.retain(|key, untold| {
            let Some(Place { facts, is_in_view, is_connected }) = find(key) else { return false };
            let is_known = matches!(facts.reading, Reading::ReadAt(time) if facts.updated_at <= time);
            // Hermes would take what the user hasn't seen for read too.
            let has_news = !is_in_view && seen.is_missed(key, facts.updated_at, facts.reading);
            if is_known || has_news {
                return false;
            }
            let is_waiting = is_in_view && !untold.is_urgent && facts.is_busy;
            // Who isn't at this window may be at another computer, and miss it there.
            let is_away = is_in_view && !is_window_active;
            let is_writing = writes.get(key).is_some_and(|write| write.known_at.is_none());
            if !is_connected || is_waiting || is_away || is_writing {
                return true;
            }
            let pause = told.get(key).filter(|_| !untold.is_urgent).map(|(_, at)| *at + PAUSE);
            match pause.max(untold.again_at).filter(|at| *at > now) {
                Some(at) => {
                    let rest = at - now;
                    wait = Some(wait.map_or(rest, |wait| wait.min(rest)));
                }
                None => due.push(key.clone()),
            }
            true
        });
        (due, wait)
    }

    /// Hermes is being told that the user read a chat.
    pub fn tell_read(&mut self, key: &ChatKey, updated_at: f64, now: Instant) {
        let failures = self.untold.remove(key).map_or(0, |untold| untold.failures);
        self.told.insert(key.clone(), (updated_at, now));
        let write = Write { is_unread: false, before: None, next: None, failures, known_at: None };
        self.writes.insert(key.clone(), write);
    }

    /// The user marks a chat, whose row says what comes back. Returns whether Hermes has to be told now, and not
    /// after what it is being told.
    pub fn mark(
        &mut self,
        key: &ChatKey,
        is_unread: bool,
        facts: Facts,
        is_in_view: bool,
        now: Instant,
    ) -> (Reading, bool) {
        let before = Before {
            reading: facts.reading,
            seen_at: self.seen.seen_at(key),
            is_overruled: self.seen.is_overruled(key),
        };
        self.untold.remove(key);
        self.left.remove(key);
        let reading = if is_unread {
            self.told.remove(key);
            self.has_changed |= self.seen.overrule(key, false);
            if is_in_view {
                self.held.insert(key.clone());
            }
            Reading::Unread
        } else {
            self.held.remove(key);
            self.see(key, facts, true);
            self.untold.remove(key);
            self.told.insert(key.clone(), (facts.updated_at, now));
            facts.reading
        };
        if let Some(write) = self.writes.get_mut(key).filter(|write| write.known_at.is_none()) {
            write.next = Some((is_unread, before));
            return (reading, false);
        }
        let write = Write { is_unread, before: Some(before), next: None, failures: 0, known_at: None };
        self.writes.insert(key.clone(), write);
        (reading, true)
    }

    /// Hermes answered, or didn't.
    pub fn answered(&mut self, key: &ChatKey, answer: Answer, now: Instant) -> Next {
        let Some(mut write) = self.writes.remove(key) else { return Next::Nothing };
        if let Some((is_unread, before)) = write.next.take() {
            let write = Write { is_unread, before: Some(before), next: None, failures: 0, known_at: None };
            self.writes.insert(key.clone(), write);
            return Next::Tell { is_unread };
        }
        if answer == Answer::Done {
            write.known_at = Some(now);
            self.writes.insert(key.clone(), write);
            return Next::Nothing;
        }
        if let Some(before) = write.before {
            if write.is_unread {
                self.held.remove(key);
            } else {
                self.told.remove(key);
                self.seen.restore(key, before.seen_at);
            }
            self.seen.overrule(key, before.is_overruled);
            self.has_changed = true;
            return Next::Undo(before.reading);
        }
        if answer == Answer::Refused {
            self.refused.insert(key.clone());
        } else if let Some(pause) = RETRIES.get(write.failures) {
            let untold = self.untold.entry(key.clone()).or_default();
            *untold = Untold { is_urgent: true, failures: write.failures + 1, again_at: Some(now + *pause) };
        }
        Next::Nothing
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A chat as Hermes has it. Its clock is ten minutes behind that of this computer, and nothing here knows.
    struct Hermes {
        time: f64,
        updated_at: f64,
        /// Nothing if no app ever said something, and 0 if it is marked as unread.
        read_at: Option<f64>,
    }

    /// An app with one chat, which gets its lists from `Hermes`.
    struct App {
        reads: Reads,
        start: Instant,
        seconds: u64,
        is_in_view: bool,
        is_active: bool,
        is_connected: bool,
        facts: Facts,
        /// How often Hermes was told something.
        writes: usize,
    }

    fn key() -> ChatKey {
        ChatKey { machine: "m".into(), profile: "p".into(), id: "a".into() }
    }

    impl Hermes {
        fn new(read_at: Option<f64>) -> Self {
            Self { time: 1000., updated_at: 500., read_at }
        }

        fn reading(&self) -> Reading {
            Reading::new(Some(self.read_at.is_some_and(|time| self.updated_at > time)), self.read_at)
        }

        fn news(&mut self) {
            self.time += 5.;
            self.updated_at = self.time;
        }

        fn mark(&mut self, is_unread: bool) {
            self.time += 1.;
            self.read_at = Some(if is_unread { 0. } else { self.time });
        }
    }

    impl App {
        /// An app that has the first list.
        fn new(hermes: &Hermes) -> Self {
            let facts = Facts { updated_at: hermes.updated_at, reading: hermes.reading(), is_busy: false };
            let mut reads = Reads::new(Seen::default());
            reads.add_machine("m", hermes.updated_at);
            let start = Instant::now();
            let (is_in_view, is_active, is_connected) = (false, true, true);
            Self { reads, start, seconds: 0, is_in_view, is_active, is_connected, facts, writes: 0 }
        }

        fn now(&self) -> Instant {
            self.start + Duration::from_secs(self.seconds)
        }

        fn wait(&mut self, seconds: u64) {
            self.seconds += seconds;
        }

        /// A list that was asked for at `asked_at`, when Hermes said this.
        fn take(&mut self, updated_at: f64, reading: Reading, asked_at: Instant) {
            let reading = self.reads.correct(&key(), reading, asked_at);
            self.facts = Facts { updated_at, reading, ..self.facts };
            if self.is_in_view {
                self.reads.watched(&key(), self.facts);
            }
            self.reads.listed_after(&key(), Some(self.facts), asked_at);
        }

        fn list(&mut self, hermes: &Hermes) {
            self.wait(1);
            self.take(hermes.updated_at, hermes.reading(), self.now());
        }

        fn open(&mut self) {
            self.is_in_view = true;
            self.reads.opened(&key(), Some(self.facts));
        }

        fn leave(&mut self) {
            self.is_in_view = false;
            self.reads.left(&key(), Some(self.facts), false, false, self.now());
        }

        /// Whether Hermes is told something now.
        fn is_due(&mut self) -> bool {
            let (facts, is_in_view, is_connected) = (self.facts, self.is_in_view, self.is_connected);
            let place = |_: &ChatKey| Some(Place { facts, is_in_view, is_connected });
            let due = !self.reads.due(self.now(), self.is_active, place).0.is_empty();
            if due {
                self.reads.tell_read(&key(), self.facts.updated_at, self.now());
                self.writes += 1;
            }
            due
        }

        /// Tells Hermes what it has to know, and takes the list that comes then.
        fn sync(&mut self, hermes: &mut Hermes) -> bool {
            let is_due = self.is_due();
            if is_due {
                hermes.mark(false);
                assert_eq!(self.reads.answered(&key(), Answer::Done, self.now()), Next::Nothing);
            }
            self.list(hermes);
            is_due
        }

        fn mark(&mut self, is_unread: bool) -> bool {
            let (reading, is_now) =
                self.reads.mark(&key(), is_unread, self.facts, self.is_in_view, self.now());
            self.facts.reading = reading;
            is_now
        }

        fn has_dot(&self) -> bool {
            let Facts { updated_at, reading, .. } = self.facts;
            self.reads.is_missed(&key(), updated_at, reading, self.is_in_view)
        }
    }

    #[test]
    fn never_tells_of_a_chat_that_nobody_looked_at() {
        for read_at in [None, Some(0.), Some(100.), Some(900.)] {
            let mut hermes = Hermes::new(read_at);
            let mut app = App::new(&hermes);
            app.list(&hermes);
            hermes.news();
            app.list(&hermes);
            assert!(app.has_dot() && !app.is_due(), "{read_at:?}");
        }
    }

    #[test]
    fn an_old_chat_that_is_opened_needs_no_word() {
        let hermes = Hermes::new(None);
        let mut app = App::new(&hermes);
        app.open();
        app.leave();
        assert!(!app.has_dot() && !app.is_due());
    }

    #[test]
    fn tells_once_what_the_user_read() {
        for read_at in [None, Some(900.)] {
            let mut hermes = Hermes::new(read_at);
            let mut app = App::new(&hermes);
            hermes.news();
            app.list(&hermes);
            assert!(app.has_dot());
            app.open();
            assert!(app.sync(&mut hermes));
            assert_eq!(hermes.reading(), Reading::ReadAt(hermes.time));
            for _ in 0..30 {
                assert!(!app.sync(&mut hermes));
            }
            app.leave();
            assert!(!app.sync(&mut hermes) && !app.has_dot());
        }
    }

    #[test]
    fn waits_for_the_end_of_a_turn_that_the_user_watches() {
        let mut hermes = Hermes::new(Some(900.));
        let mut app = App::new(&hermes);
        app.open();
        app.facts.is_busy = true;
        for _ in 0..5 {
            hermes.news();
            assert!(!app.sync(&mut hermes));
        }
        app.facts.is_busy = false;
        assert!(app.is_due());
        // The end of the turn makes the list change a few times.
        assert_eq!(app.reads.answered(&key(), Answer::Done, app.now()), Next::Nothing);
        for _ in 0..5 {
            hermes.news();
            app.list(&hermes);
            assert!(!app.is_due());
        }
        app.wait(PAUSE.as_secs());
        assert!(app.is_due());
        assert_eq!(app.writes, 2);
    }

    #[test]
    fn tells_what_was_seen_when_the_user_leaves_a_turn_that_goes_on() {
        let mut hermes = Hermes::new(Some(900.));
        let mut app = App::new(&hermes);
        app.open();
        app.facts.is_busy = true;
        hermes.news();
        app.list(&hermes);
        assert!(!app.is_due());
        app.leave();
        assert!(app.sync(&mut hermes));
        // The rest is news.
        app.facts.is_busy = false;
        hermes.news();
        app.list(&hermes);
        assert!(app.has_dot() && !app.is_due());
    }

    #[test]
    fn the_end_of_a_turn_counts_as_seen_if_the_list_comes_after_the_user_left() {
        let mut hermes = Hermes::new(Some(900.));
        let mut app = App::new(&hermes);
        app.open();
        hermes.news();
        app.is_in_view = false;
        app.reads.left(&key(), Some(app.facts), true, true, app.now());
        assert!(app.sync(&mut hermes) || app.sync(&mut hermes));
        assert!(!app.has_dot());
        hermes.news();
        app.list(&hermes);
        assert!(app.has_dot());

        // It is news if Hermes works in it again by then, or if the user left before the end.
        for is_busy_before in [false, true] {
            let mut app = App::new(&hermes);
            app.open();
            app.facts.is_busy = is_busy_before;
            app.is_in_view = false;
            app.reads.left(&key(), Some(app.facts), true, true, app.now());
            app.facts.is_busy = !is_busy_before;
            hermes.news();
            app.list(&hermes);
            assert!(app.has_dot() && !app.is_due());
        }
    }

    #[test]
    fn a_window_that_is_not_in_use_tells_nothing() {
        let mut hermes = Hermes::new(Some(900.));
        let mut app = App::new(&hermes);
        app.open();
        app.is_active = false;
        hermes.news();
        app.list(&hermes);
        assert!(!app.is_due());
        app.is_active = true;
        assert!(app.is_due());
    }

    #[test]
    fn two_computers_with_the_same_open_chat_make_no_loop() {
        let mut hermes = Hermes::new(None);
        let (mut one, mut two) = (App::new(&hermes), App::new(&hermes));
        one.open();
        two.open();
        for turn in 1..=3 {
            hermes.news();
            for app in [&mut one, &mut two] {
                app.wait(PAUSE.as_secs());
                app.list(&hermes);
            }
            for _ in 0..20 {
                one.sync(&mut hermes);
                two.sync(&mut hermes);
            }
            assert!(one.writes + two.writes <= 2 * turn);
        }
        assert!(!one.has_dot() && !two.has_dot());
    }

    #[test]
    fn a_clock_that_jumped_makes_no_loop() {
        // Hermes says that the chat changes in the future, so it stays unread there.
        let mut hermes = Hermes { time: 1000., updated_at: 5000., read_at: Some(100.) };
        let mut app = App::new(&hermes);
        app.open();
        for _ in 0..50 {
            app.sync(&mut hermes);
            app.wait(60);
        }
        assert_eq!(app.writes, 1);
    }

    #[test]
    fn read_here_and_then_marked_there() {
        let mut hermes = Hermes::new(None);
        let mut app = App::new(&hermes);
        hermes.news();
        app.list(&hermes);
        app.open();
        app.sync(&mut hermes);
        app.leave();
        hermes.mark(true);
        app.list(&hermes);
        assert!(app.has_dot() && !app.is_due());
        // Opening it again reads it, and a second mark counts too.
        app.open();
        assert!(!app.has_dot());
        assert!(app.sync(&mut hermes));
        assert!(!app.has_dot());
        app.leave();
        hermes.mark(true);
        app.list(&hermes);
        assert!(app.has_dot());
    }

    #[test]
    fn read_there_and_then_news() {
        let mut hermes = Hermes::new(None);
        let mut app = App::new(&hermes);
        hermes.news();
        app.list(&hermes);
        hermes.mark(false);
        app.list(&hermes);
        assert!(!app.has_dot());
        hermes.news();
        app.list(&hermes);
        assert!(app.has_dot());
    }

    #[test]
    fn marked_here_and_then_read_there() {
        let mut hermes = Hermes::new(Some(900.));
        let mut app = App::new(&hermes);
        assert!(app.mark(true) && app.has_dot() && app.reads.is_marking(&key()));
        hermes.mark(true);
        app.reads.answered(&key(), Answer::Done, app.now());
        app.list(&hermes);
        assert!(app.has_dot() && !app.reads.is_marking(&key()) && !app.is_due());
        hermes.mark(false);
        app.list(&hermes);
        assert!(!app.has_dot());
    }

    #[test]
    fn a_marked_chat_in_view_stays_unread_until_it_is_opened() {
        for is_marked_here in [true, false] {
            let mut hermes = Hermes::new(Some(900.));
            let mut app = App::new(&hermes);
            app.open();
            hermes.mark(true);
            if is_marked_here {
                assert!(app.mark(true) && app.has_dot());
                app.reads.answered(&key(), Answer::Done, app.now());
            }
            for _ in 0..3 {
                app.list(&hermes);
                assert!(app.has_dot() && app.reads.is_held(&key()) && !app.is_due());
                hermes.news();
            }
            app.open();
            assert!(!app.has_dot());
            assert!(app.sync(&mut hermes) && !app.has_dot());
        }
    }

    #[test]
    fn a_marked_chat_that_the_user_leaves_stays_unread() {
        let mut hermes = Hermes::new(Some(900.));
        let mut app = App::new(&hermes);
        app.open();
        app.mark(true);
        hermes.mark(true);
        app.reads.answered(&key(), Answer::Done, app.now());
        app.leave();
        app.list(&hermes);
        assert!(app.has_dot() && !app.is_due());
        app.open();
        assert!(app.is_due() && !app.has_dot());
    }

    #[test]
    fn reads_and_marks_without_a_connection() {
        // Read here, and marked there meanwhile: the mark stays, whichever was first.
        let mut hermes = Hermes::new(Some(900.));
        let mut app = App::new(&hermes);
        hermes.news();
        app.list(&hermes);
        app.is_connected = false;
        app.open();
        assert!(!app.is_due() && !app.has_dot());
        app.leave();
        hermes.mark(true);
        app.is_connected = true;
        app.list(&hermes);
        assert!(app.has_dot() && !app.is_due());

        // Nothing happened there, so Hermes learns of it later.
        let mut hermes = Hermes::new(Some(900.));
        let mut app = App::new(&hermes);
        hermes.news();
        app.list(&hermes);
        app.is_connected = false;
        app.open();
        app.leave();
        assert!(!app.is_due());
        app.is_connected = true;
        assert!(app.sync(&mut hermes) && !app.has_dot());

        // There was news that the user hasn't seen.
        let mut app = App::new(&hermes);
        hermes.news();
        app.list(&hermes);
        app.is_connected = false;
        app.open();
        app.leave();
        hermes.news();
        app.is_connected = true;
        app.list(&hermes);
        assert!(!app.is_due() && app.has_dot());
    }

    #[test]
    fn a_list_that_is_older_than_the_write_changes_nothing() {
        let mut hermes = Hermes::new(Some(900.));
        let mut app = App::new(&hermes);
        let (old, asked_at) = (hermes.reading(), app.now());
        app.wait(1);
        app.mark(true);
        app.take(hermes.updated_at, old, asked_at);
        assert!(app.has_dot());
        hermes.mark(true);
        app.wait(1);
        app.reads.answered(&key(), Answer::Done, app.now());
        app.take(hermes.updated_at, old, asked_at);
        assert!(app.has_dot());

        // The same when the user reads it, also if it is still open then.
        app.list(&hermes);
        let (old, asked_at) = (hermes.reading(), app.now());
        app.wait(1);
        app.open();
        assert!(app.is_due());
        app.take(hermes.updated_at, old, asked_at);
        assert!(!app.has_dot() && !app.is_due());
        hermes.mark(false);
        app.wait(1);
        app.reads.answered(&key(), Answer::Done, app.now());
        app.take(hermes.updated_at, old, asked_at);
        assert!(!app.has_dot() && !app.is_due());
        // From here on, Hermes knows better.
        hermes.mark(true);
        app.list(&hermes);
        assert!(app.has_dot());
    }

    #[test]
    fn takes_a_mark_back_that_hermes_refuses() {
        for (is_unread, is_in_view) in [(true, false), (true, true), (false, false)] {
            let hermes = Hermes::new(Some(if is_unread { 900. } else { 100. }));
            let mut app = App::new(&hermes);
            if is_in_view {
                app.open();
            }
            let had_dot = app.has_dot();
            assert_eq!(had_dot, !is_unread);
            app.mark(is_unread);
            assert_eq!(app.has_dot(), is_unread);
            let next = app.reads.answered(&key(), Answer::Refused, app.now());
            assert_eq!(next, Next::Undo(hermes.reading()));
            app.facts.reading = hermes.reading();
            assert_eq!(app.has_dot(), had_dot);
        }
    }

    #[test]
    fn a_mark_waits_for_what_hermes_is_being_told() {
        let mut hermes = Hermes::new(Some(900.));
        let mut app = App::new(&hermes);
        hermes.news();
        app.list(&hermes);
        app.open();
        assert!(app.is_due());
        assert!(!app.mark(true) && app.has_dot() && app.reads.is_marking(&key()));
        let next = app.reads.answered(&key(), Answer::Failed, app.now());
        assert_eq!(next, Next::Tell { is_unread: true });
        hermes.mark(true);
        assert_eq!(app.reads.answered(&key(), Answer::Done, app.now()), Next::Nothing);
        app.list(&hermes);
        assert!(app.has_dot() && !app.is_due());
    }

    #[test]
    fn gives_up_after_a_few_failures() {
        let mut hermes = Hermes::new(Some(900.));
        for (answer, count) in [(Answer::Failed, 1 + RETRIES.len()), (Answer::Refused, 1)] {
            let mut app = App::new(&hermes);
            hermes.news();
            app.list(&hermes);
            app.open();
            for _ in 0..200 {
                if app.is_due() {
                    app.reads.answered(&key(), answer, app.now());
                }
                app.list(&hermes);
            }
            assert_eq!(app.writes, count);
            // For the user, it is read.
            app.leave();
            assert!(!app.is_due() && !app.has_dot());
        }
    }

    #[test]
    fn an_older_hermes_is_told_nothing() {
        let mut app = App::new(&Hermes::new(None));
        app.take(700., Reading::Unknown, app.now());
        assert!(app.has_dot());
        app.open();
        assert!(!app.is_due());
        app.leave();
        assert!(!app.is_due() && !app.has_dot());
    }
}
