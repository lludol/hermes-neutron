//! What the user has read, and what of it Hermes has to be told.
//!
//! Hermes is told little: once when a chat with news comes on the screen, once when a turn is over that the user
//! watched, and when the user leaves a chat. What it is told makes it say that the list changed, so nothing is told
//! twice for the same change.
//!
//! A chat only counts as read if its newest messages were on the screen, and up to what was there. Where the app isn't
//! sure, the chat stays unread: a dot too many costs a look, but one too few loses an answer.

use crate::{
    chat::ChatKey,
    ids::ChatId,
    seen::{NEVER, Reading, Seen},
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
    pub is_on_screen: bool,
}

/// How Hermes took a message.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Answer {
    Done,
    /// It would say the same again.
    Refused,
    Failed,
    /// It has something that the user hasn't seen.
    Outdated,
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
    /// Machines with a connection, and since when if there was no list after that.
    connected: HashMap<SharedString, Option<Instant>>,
    /// Chats that the user opened, until they are on the screen.
    opened: HashSet<ChatKey>,
    /// Chats in view that stay unread until the user opens them again.
    held: HashSet<ChatKey>,
    untold: HashMap<ChatKey, Untold>,
    writes: HashMap<ChatKey, Write>,
    /// The last change of a chat that Hermes was told about, and when, unless it has something newer.
    told: HashMap<ChatKey, (f64, Option<Instant>)>,
    /// Chats that this login can't mark.
    refused: HashSet<ChatKey>,
    left: HashMap<ChatKey, Left>,
}

impl Reads {
    pub fn new(seen: Seen) -> Self {
        Self {
            seen,
            has_changed: false,
            connected: HashMap::new(),
            opened: HashSet::new(),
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

    /// Takes over a machine with its first list, where `newest` is the last change in it. Nothing means that the list
    /// doesn't have all chats.
    pub fn add_machine(&mut self, id: &str, newest: Option<f64>) {
        self.has_changed |= self.seen.add_machine(id, newest.unwrap_or(NEVER));
    }

    pub fn remove_machine(&mut self, id: &SharedString) {
        self.seen.remove_machine(id);
        self.has_changed = true;
        self.connected.remove(id);
        self.opened.retain(|key| key.machine != *id);
        self.held.retain(|key| key.machine != *id);
        self.untold.retain(|key, _| key.machine != *id);
        self.writes.retain(|key, _| key.machine != *id);
        self.told.retain(|key, _| key.machine != *id);
        self.refused.retain(|key| key.machine != *id);
        self.left.retain(|key, _| key.machine != *id);
    }

    /// A chat has another id now, and the user saw what was in it before.
    pub fn moved(&mut self, old: &ChatKey, new: &ChatKey) {
        if let Some(time) = self.seen.seen_at(old) {
            self.has_changed |= self.seen.mark(new, time);
        }
    }

    pub fn connected(&mut self, machine: &SharedString, now: Instant) {
        self.connected.insert(machine.clone(), Some(now));
    }

    pub fn disconnected(&mut self, machine: &SharedString) {
        self.connected.remove(machine);
        // Nobody hears any more what comes for them.
        self.left.retain(|key, _| key.machine != *machine);
    }

    /// A list came that the machine was asked for at `asked_at`.
    pub fn listed(&mut self, machine: &SharedString, asked_at: Instant) {
        if let Some(since) = self.connected.get_mut(machine) {
            *since = since.filter(|since| asked_at < *since);
        }
    }

    /// Whether the chat has something new for the user, or is marked as unread.
    pub fn is_missed(&self, key: &ChatKey, updated_at: f64, reading: Reading, is_on_screen: bool) -> bool {
        self.held.contains(key) || !is_on_screen && self.seen.is_missed(key, updated_at, reading)
    }

    /// Whether Hermes is told that the user read the chat, or was since the last list.
    pub fn is_telling(&self, key: &ChatKey) -> bool {
        self.untold.contains_key(key) || self.writes.get(key).is_some_and(|write| !write.is_unread)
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
            self.held.remove(key);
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

    /// The user opened a chat, which may have been in view before. It counts once it is on the screen.
    pub fn opened(&mut self, key: &ChatKey) {
        self.opened.insert(key.clone());
    }

    /// The chat came on the screen, also because something that hid it is gone.
    pub fn shown(&mut self, key: &ChatKey, facts: Facts) {
        self.left.remove(key);
        if self.opened.remove(key) {
            self.held.remove(key);
            self.see(key, facts, true);
        } else {
            self.watched(key, facts);
        }
    }

    /// The chat is in no tile any more.
    pub fn closed(&mut self, key: &ChatKey) {
        self.held.remove(key);
        self.opened.remove(key);
    }

    /// A list came while the chat was on the screen.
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

    /// The chat isn't on the screen any more. If `is_open`, it is only hidden. If `is_behind`, the list doesn't have all
    /// yet that the user saw, and `is_next` says that it isn't asked for yet.
    pub fn left(
        &mut self,
        key: &ChatKey,
        facts: Option<Facts>,
        is_open: bool,
        is_behind: bool,
        is_next: bool,
        now: Instant,
    ) {
        if self.held.contains(key) {
            return;
        }
        let Some(facts) = facts else { return };
        self.see(key, facts, false);
        if let Some(untold) = self.untold.get_mut(key) {
            untold.is_urgent |= !is_open;
        }
        // The end of a turn that goes on is news, and so is what came while there was no connection.
        let is_sure = !facts.is_busy && self.is_up_to_date(&key.machine);
        if is_behind && is_sure {
            self.left.insert(key.clone(), Left { at: now, is_next });
        }
    }

    /// Something came for a chat that the user may have left.
    pub fn heard(&mut self, machine: &SharedString, id: &ChatId) {
        self.left.retain(|key, _| key.machine != *machine || key.id != *id);
    }

    /// Whether the list has what happened before the connection was there.
    fn is_up_to_date(&self, machine: &SharedString) -> bool {
        self.connected.get(machine) == Some(&None)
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
        find: impl Fn(&ChatKey) -> Option<Place>,
    ) -> (Vec<ChatKey>, Option<Duration>) {
        let (mut due, mut wait) = (Vec::new(), None::<Duration>);
        let (seen, told, writes, connected) = (&self.seen, &self.told, &self.writes, &self.connected);
        let left = &self.left;
        self.untold.retain(|key, untold| {
            let Some(Place { facts, is_on_screen }) = find(key) else { return false };
            let is_known = matches!(facts.reading, Reading::ReadAt(time) if facts.updated_at <= time);
            // Hermes would take what the user hasn't seen for read too.
            let has_news = !is_on_screen && seen.is_missed(key, facts.updated_at, facts.reading);
            if is_known || has_news {
                return false;
            }
            let is_waiting = is_on_screen && !untold.is_urgent && facts.is_busy;
            // The chat may have been marked or gone on while there was no connection.
            let is_up_to_date = connected.get(&key.machine) == Some(&None);
            let is_writing = writes.get(key).is_some_and(|write| write.known_at.is_none());
            // The next list has what the user saw last.
            let is_behind = left.contains_key(key);
            if !is_up_to_date || is_waiting || is_writing || is_behind {
                return true;
            }
            let pause = told.get(key).filter(|_| !untold.is_urgent).and_then(|(_, at)| Some((*at)? + PAUSE));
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
        self.told.insert(key.clone(), (updated_at, Some(now)));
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
        self.opened.remove(key);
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
            self.told.insert(key.clone(), (facts.updated_at, Some(now)));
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
        if answer == Answer::Outdated {
            // Nobody knows whether the news came before the user left.
            self.left.remove(key);
            // It took nothing, so there is no need for a pause.
            if let Some((_, at)) = self.told.get_mut(key) {
                *at = None;
            }
        }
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
        } else if answer == Answer::Failed
            && let Some(pause) = RETRIES.get(write.failures)
        {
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
        is_on_screen: bool,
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

        /// The app says that the user read it, as `Client::mark_read` does.
        fn mark_read(&mut self, facts: Facts) -> Answer {
            let is_marked = self.reading() == Reading::Unread && facts.reading != Reading::Unread;
            if self.updated_at > facts.updated_at || is_marked {
                return Answer::Outdated;
            }
            self.mark(false);
            Answer::Done
        }
    }

    impl App {
        /// An app that is connected and has the first list.
        fn new(hermes: &Hermes) -> Self {
            let facts = Facts { updated_at: hermes.updated_at, reading: hermes.reading(), is_busy: false };
            let mut reads = Reads::new(Seen::default());
            reads.add_machine("m", Some(hermes.updated_at));
            let start = Instant::now();
            reads.connected(&"m".into(), start);
            reads.listed(&"m".into(), start);
            Self { reads, start, seconds: 0, is_in_view: false, is_on_screen: false, facts, writes: 0 }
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
            self.reads.listed(&"m".into(), asked_at);
            if self.is_on_screen {
                self.reads.watched(&key(), self.facts);
            }
            self.reads.listed_after(&key(), Some(self.facts), asked_at);
        }

        fn list(&mut self, hermes: &Hermes) {
            self.wait(1);
            self.take(hermes.updated_at, hermes.reading(), self.now());
        }

        /// The user opens the chat, whose messages aren't there yet.
        fn click(&mut self) {
            self.is_in_view = true;
            self.reads.opened(&key());
        }

        fn show(&mut self) {
            self.is_on_screen = true;
            self.reads.shown(&key(), self.facts);
        }

        fn open(&mut self) {
            self.click();
            self.show();
        }

        /// Something is in front of the chat, or it isn't connected any more.
        fn hide(&mut self) {
            if std::mem::take(&mut self.is_on_screen) {
                self.reads.left(&key(), Some(self.facts), self.is_in_view, false, false, self.now());
            }
        }

        fn leave(&mut self) {
            self.is_in_view = false;
            self.hide();
            self.reads.closed(&key());
        }

        /// The user goes to another chat before the list has what was on the screen.
        fn leave_before_the_list(&mut self) {
            (self.is_in_view, self.is_on_screen) = (false, false);
            self.reads.left(&key(), Some(self.facts), false, true, true, self.now());
            self.reads.closed(&key());
        }

        fn disconnect(&mut self) {
            self.reads.disconnected(&"m".into());
            self.hide();
        }

        fn connect(&mut self) {
            self.wait(1);
            self.reads.connected(&"m".into(), self.now());
        }

        /// Whether Hermes is told something now.
        fn is_due(&mut self) -> bool {
            let (facts, is_on_screen) = (self.facts, self.is_on_screen);
            let place = |_: &ChatKey| Some(Place { facts, is_on_screen });
            let due = !self.reads.due(self.now(), place).0.is_empty();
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
                let answer = hermes.mark_read(self.facts);
                assert_eq!(self.reads.answered(&key(), answer, self.now()), Next::Nothing);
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
            self.reads.is_missed(&key(), updated_at, reading, self.is_on_screen)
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
        app.leave_before_the_list();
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
            app.leave_before_the_list();
            app.facts.is_busy = !is_busy_before;
            hermes.news();
            app.list(&hermes);
            assert!(app.has_dot() && !app.is_due());
        }
    }

    #[test]
    fn what_hermes_refused_as_news_does_not_count_as_seen_after_the_user_left() {
        let mut hermes = Hermes::new(Some(900.));
        let mut app = App::new(&hermes);
        hermes.news();
        app.list(&hermes);
        app.open();
        assert!(app.is_due());
        // It has news that this app hasn't heard of, and the user leaves before the answer.
        let before = app.facts;
        hermes.news();
        app.leave_before_the_list();
        assert_eq!(app.reads.answered(&key(), hermes.mark_read(before), app.now()), Next::Nothing);
        app.list(&hermes);
        assert!(app.has_dot() && !app.is_due());
    }

    #[test]
    fn waits_for_the_list_that_has_what_the_user_saw_last() {
        let mut hermes = Hermes::new(Some(900.));
        let mut app = App::new(&hermes);
        hermes.news();
        app.list(&hermes);
        app.open();
        hermes.news();
        app.leave_before_the_list();
        // What it would say now is outdated, and Hermes would refuse it.
        assert!(!app.is_due());
        app.list(&hermes);
        assert!(!app.has_dot() && app.sync(&mut hermes));
        assert_eq!(hermes.reading(), Reading::ReadAt(hermes.time));
    }

    #[test]
    fn news_that_hermes_refused_are_told_with_the_next_list() {
        let mut hermes = Hermes::new(Some(900.));
        let mut app = App::new(&hermes);
        app.open();
        app.facts.is_busy = true;
        hermes.news();
        app.list(&hermes);
        assert!(!app.is_due());
        // The turn is over, but the list doesn't have its last message yet.
        hermes.news();
        app.facts.is_busy = false;
        assert!(app.sync(&mut hermes));
        assert!(app.sync(&mut hermes));
        assert_eq!(hermes.reading(), Reading::ReadAt(hermes.time));
        // Without news, it isn't tried again.
        assert!(!app.sync(&mut hermes));
        assert_eq!(app.writes, 2);
    }

    #[test]
    fn a_machine_with_a_profile_that_fails_shows_what_hermes_says() {
        let mut hermes = Hermes::new(None);
        let mut app = App::new(&hermes);
        app.reads.seen = Seen::default();
        app.reads.add_machine("m", None);
        // Nobody knows whether this is old.
        assert!(!app.has_dot());
        hermes.read_at = Some(100.);
        app.list(&hermes);
        assert!(app.has_dot());
        app.open();
        assert!(app.sync(&mut hermes));
        app.leave();
        assert!(!app.has_dot());

        // The user marks it, and takes that back, which shows at once.
        assert!(app.mark(true) && app.has_dot());
        hermes.mark(true);
        app.reads.answered(&key(), Answer::Done, app.now());
        app.list(&hermes);
        assert!(app.has_dot());
        assert!(app.mark(false) && !app.has_dot());

        // Once all profiles can be read, it is a machine like any other.
        let mut app = App::new(&hermes);
        app.reads.seen = Seen::default();
        app.reads.add_machine("m", None);
        app.reads.add_machine("m", Some(500.));
        app.reads.add_machine("m", None);
        for (updated_at, has_dot) in [(500., false), (501., true)] {
            app.facts = Facts { updated_at, reading: Reading::Untracked, is_busy: false };
            assert_eq!(app.has_dot(), has_dot);
        }
    }

    #[test]
    fn what_comes_while_the_chat_is_hidden_is_not_read() {
        // Behind the settings or a dialog, or in a window that isn't in use.
        let mut hermes = Hermes::new(Some(900.));
        let mut app = App::new(&hermes);
        app.open();
        app.hide();
        hermes.news();
        app.list(&hermes);
        assert!(app.has_dot() && !app.is_due());
        app.show();
        assert!(!app.has_dot() && app.is_due());

        // The user goes to another chat instead.
        let mut app = App::new(&hermes);
        app.open();
        app.hide();
        hermes.news();
        app.list(&hermes);
        app.leave();
        app.list(&hermes);
        assert!(app.has_dot() && !app.is_due());
    }

    #[test]
    fn a_marked_chat_in_a_window_that_is_not_in_use_can_be_read_elsewhere() {
        let mut hermes = Hermes::new(Some(900.));
        let mut app = App::new(&hermes);
        app.open();
        hermes.mark(true);
        app.list(&hermes);
        app.hide();
        app.list(&hermes);
        assert!(app.has_dot());
        hermes.mark(false);
        app.list(&hermes);
        assert!(!app.has_dot() && !app.is_due());
    }

    #[test]
    fn a_mark_stays_when_a_hidden_chat_comes_back() {
        let mut hermes = Hermes::new(Some(900.));
        let mut app = App::new(&hermes);
        app.open();
        app.hide();
        hermes.mark(true);
        app.list(&hermes);
        app.show();
        assert!(app.has_dot() && !app.is_due());
        app.hide();
        app.show();
        assert!(app.has_dot() && !app.is_due());
        // The user clicks its row while the settings are in front of it.
        app.hide();
        app.click();
        assert!(app.has_dot());
        app.show();
        assert!(!app.has_dot() && app.is_due());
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
                assert!(app.has_dot() && !app.is_due());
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
    fn tells_after_a_lost_connection_what_was_read_before() {
        let mut hermes = Hermes::new(Some(900.));
        let mut app = App::new(&hermes);
        hermes.news();
        app.list(&hermes);
        app.open();
        app.disconnect();
        assert!(!app.is_due() && !app.has_dot());
        app.leave();
        app.connect();
        assert!(!app.is_due());
        app.list(&hermes);
        assert!(app.sync(&mut hermes) && !app.has_dot());
        assert_eq!(hermes.reading(), Reading::ReadAt(hermes.time));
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

    #[test]
    fn after_a_lost_connection_the_list_comes_before_what_is_told() {
        for is_marked in [false, true] {
            let mut hermes = Hermes::new(Some(900.));
            let mut app = App::new(&hermes);
            hermes.news();
            app.list(&hermes);
            app.open();
            app.disconnect();
            app.leave();
            if is_marked {
                hermes.mark(true);
            } else {
                hermes.news();
            }
            // Hermes says at once what it does in its chats, but the list needs a while.
            app.connect();
            assert!(!app.is_due());
            // Neither does one count that Hermes was asked for before.
            app.reads.listed(&"m".into(), app.start);
            assert!(!app.is_due());
            app.list(&hermes);
            assert!(app.has_dot() && !app.is_due());
        }
    }

    #[test]
    fn a_chat_that_was_not_shown_stays_unread() {
        let mut hermes = Hermes::new(Some(900.));
        let mut app = App::new(&hermes);
        hermes.news();
        app.list(&hermes);
        // The user goes to another chat before this one is there.
        app.click();
        assert!(app.has_dot() && !app.is_due());
        app.leave();
        app.list(&hermes);
        assert!(app.has_dot() && !app.is_due());
    }

    #[test]
    fn news_after_the_user_left_stay_unread() {
        // The list has the answer that the user saw, and also what came right after the user left.
        let mut hermes = Hermes::new(Some(900.));
        let mut app = App::new(&hermes);
        app.open();
        hermes.news();
        app.leave_before_the_list();
        hermes.news();
        app.reads.heard(&"m".into(), &"a".into());
        app.list(&hermes);
        assert!(app.has_dot() && !app.is_due());
    }

    #[test]
    fn news_during_a_write_stay_unread() {
        let mut hermes = Hermes::new(Some(900.));
        let mut app = App::new(&hermes);
        hermes.news();
        app.list(&hermes);
        app.open();
        app.leave();
        // Something comes after the last list, or somebody marks it.
        hermes.news();
        assert!(app.sync(&mut hermes));
        assert!(app.has_dot() && !app.is_due());
        app.open();
        app.leave();
        hermes.mark(true);
        assert!(app.sync(&mut hermes));
        assert!(app.has_dot() && !app.is_due() && hermes.reading() == Reading::Unread);
    }

    #[test]
    fn writing_in_a_marked_chat_reads_it() {
        let mut hermes = Hermes::new(Some(900.));
        let mut app = App::new(&hermes);
        app.open();
        hermes.mark(true);
        app.list(&hermes);
        assert!(app.has_dot());
        app.reads.opened(&key());
        app.reads.shown(&key(), app.facts);
        assert!(!app.has_dot() && app.sync(&mut hermes));
        app.leave();
        assert!(!app.has_dot());
    }
}
