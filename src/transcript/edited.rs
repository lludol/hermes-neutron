//! A message of the queue that the user changes. Hermes cancels it and puts the new one at the end of the queue, in one
//! step. It says so with its queue, with the end of the old one, with the start of the new one and with the answer to
//! the call, and each of them can come first. So this keeps what the new one is, and shows one of the two at any time.

use super::{Change, Queued, Transcript, string};
use crate::ids::{AdmissionId, SubmissionId};
use serde_json::{Value, json};
use std::borrow::Cow;

/// What became of the message, as it was before the user changed it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Fate {
    Waits {
        /// No other one waits behind it.
        is_last: bool,
    },
    /// A turn answers it.
    Sent,
    /// Another app cancelled it.
    TakenOut,
    /// It doesn't wait any more, and nobody said why.
    Unknown,
}

pub(super) struct Edited {
    /// What the gateway calls it.
    id: AdmissionId,
    /// Why it doesn't wait any more, if it doesn't.
    end: Option<Fate>,
    /// What comes in its place, once Hermes is asked for that.
    new: Option<Queued>,
    /// Hermes has listed the new one, so its queue is right from here on.
    is_told: bool,
}

impl Transcript {
    /// The user begins to change this message.
    pub fn start_edit(&mut self, id: &AdmissionId) {
        self.edited = Some(Edited { id: id.clone(), end: None, new: None, is_told: false });
    }

    pub fn end_edit(&mut self) {
        self.edited = None;
    }

    /// What became of the message that the user changes.
    pub fn fate(&self) -> Fate {
        let Some(edited) = &self.edited else { return Fate::Unknown };
        let mut waiting = self.queued.iter().filter(|it| !it.is_pushed);
        let is_there = waiting.any(|it| it.id.as_ref() == Some(&edited.id));
        match edited.end {
            Some(end) => end,
            None if is_there => Fate::Waits { is_last: waiting.next().is_none() },
            None => Fate::Unknown,
        }
    }

    /// Hermes is asked to take a message with this text instead of the one that it calls `id`.
    pub fn start_replacing(&mut self, id: &AdmissionId, submission: &SubmissionId, text: String) {
        if self.edited.as_ref().is_none_or(|it| it.id != *id) {
            self.start_edit(id);
        }
        if let Some(edited) = &mut self.edited {
            edited.new = Some(Queued::new(submission, text));
        }
    }

    /// Whether Hermes has listed the new message.
    pub fn has_new(&self) -> bool {
        self.edited.as_ref().is_some_and(|it| it.is_told)
    }

    /// Hermes has the new message, and calls it `id`.
    pub fn replaced(&mut self, submission: &SubmissionId, id: &AdmissionId) -> Vec<Change> {
        let is_it = |it: &mut Edited| it.new.as_ref().is_some_and(|new| new.submission == *submission);
        let Some(Edited { id: old, new: Some(mut new), is_told, .. }) = self.edited.take_if(is_it) else {
            return Vec::new();
        };
        new.id = Some(id.clone());
        if !is_told {
            self.swap(&old, &new);
        }
        // What was read before can still have the old one.
        self.replaced.push((old, new));
        self.accepted(submission, id)
    }

    /// Hermes didn't take the new message. If it `is_over`, the old one doesn't wait any more.
    pub fn not_replaced(&mut self, is_over: bool) {
        let Some(edited) = &mut self.edited else { return };
        let Some(new) = edited.new.take().filter(|_| !edited.is_told) else { return };
        let count = self.queued.len();
        self.queued.retain(|it| it.submission != new.submission || it.is_listed);
        if self.queued.len() < count {
            // It was here because somebody cancelled the old one.
            edited.end = Some(Fate::TakenOut);
        } else if is_over {
            edited.end.get_or_insert(Fate::Unknown);
        }
    }

    fn swap(&mut self, old: &AdmissionId, new: &Queued) {
        if let Some(place) = self.queued.iter().position(|it| it.id.as_ref() == Some(old)) {
            self.queued.remove(place);
            self.queued.push_back(new.clone());
        }
    }

    /// A message was cancelled. Returns whether that is because the new one takes its place.
    pub(super) fn edited_was_cancelled(&mut self, id: &AdmissionId) -> bool {
        let is_it = |it: &&mut Edited| it.id == *id && it.end != Some(Fate::Sent);
        let Some(edited) = self.edited.as_mut().filter(is_it) else { return false };
        let new = edited.new.clone().filter(|_| !edited.is_told);
        if new.is_none() {
            edited.end = Some(Fate::TakenOut);
        }
        new.map(|new| self.swap(id, &new)).is_some()
    }

    /// A turn starts, which answers the message that the gateway calls `id`, and the app that sent it `submission`.
    pub(super) fn edited_starts(&mut self, id: Option<&AdmissionId>, submission: Option<&SubmissionId>) {
        let new = self.edited.as_ref().filter(|it| !it.is_told).and_then(|it| it.new.as_ref());
        if new.is_some_and(|new| Some(&new.submission) == submission) {
            self.new_is_told();
        }
        if let Some(edited) = self.edited.as_mut().filter(|it| Some(&it.id) == id) {
            edited.end = Some(Fate::Sent);
        }
    }

    /// Whether this is the new message, while only the rows of Hermes say whether it has it.
    pub(super) fn is_replacement(&self, message: &Queued) -> bool {
        let new = self.edited.as_ref().and_then(|it| it.new.as_ref());
        new.is_some_and(|new| new.submission == message.submission)
    }

    /// Learns from the queue of Hermes what became of the message.
    pub(super) fn follow_edited(&mut self, rows: &[Value]) {
        let Some(edited) = &mut self.edited else { return };
        if let Some(row) = rows.iter().find(|row| string(row, "admission_id") == &*edited.id) {
            edited.end = (string(row, "status") != "queued").then_some(Fate::Sent);
        }
        let is_new =
            |row: &Value| edited.new.as_ref().is_some_and(|new| string(row, "input_id") == &*new.submission);
        if edited.is_told || !rows.iter().any(is_new) {
            return;
        }
        self.new_is_told();
    }

    /// Hermes has the new message. Its turn may start right now, and finds it in the place of the old one.
    fn new_is_told(&mut self) {
        let Some(edited) = &mut self.edited else { return };
        edited.is_told = true;
        if let (old, Some(new)) = (edited.id.clone(), edited.new.clone()) {
            self.swap(&old, &new);
        }
    }

    /// The queue of Hermes, which can be from before a message was replaced. That one never waits again, so the new
    /// one is in its place.
    pub(super) fn without_replaced<'a>(&self, rows: &'a [Value]) -> Cow<'a, [Value]> {
        let new = |row: &Value| self.replaced.iter().find(|it| &*it.0 == string(row, "admission_id"));
        if rows.iter().all(|row| new(row).is_none()) {
            return Cow::Borrowed(rows);
        }
        let is_there = |new: &Queued| rows.iter().any(|row| string(row, "input_id") == &*new.submission);
        let rows = rows.iter().filter_map(|row| match new(row) {
            Some((_, new)) => (!is_there(new)).then(|| {
                json!({"admission_id": new.id, "input_id": new.submission, "status": "queued", "text": new.raw})
            }),
            None => Some(row.clone()),
        });
        Cow::Owned(rows.collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transcript::{Event, Item, Phase};

    fn event(kind: &str, payload: Value) -> Event {
        Event { kind: kind.into(), generation: Some(1), payload, ..Event::default() }
    }

    fn row(id: &str, text: &str, status: &str) -> Value {
        let controls = if status == "queued" { json!(["steer", "replace"]) } else { json!([]) };
        json!({"admission_id": id, "input_id": format!("app-{id}"), "status": status, "text": text, "controls": controls})
    }

    fn info(rows: &[Value]) -> Event {
        event("session.info", json!({"running": true, "pending": rows}))
    }

    fn starts(id: &str) -> Event {
        Event { message: Some(id.into()), ..event("message.start", json!({})) }
    }

    fn cancelled(id: &str) -> Event {
        let end = json!({"text": "", "admission_id": id, "outcome": "cancelled"});
        Event { generation: None, ..event("message.complete", end) }
    }

    fn turn_ends() -> Event {
        event("message.complete", json!({"text": "Done", "status": "complete"}))
    }

    /// A turn answers `first`, and `old` waits, and `other` too if there `is_other`.
    fn waiting(is_other: bool) -> Transcript {
        let mut chat = Transcript::default();
        chat.join(&json!({"running": false, "pending": []}), &[], None);
        chat.send(&"app-first".into(), "first".into(), 1.);
        let mut rows = vec![row("first", "first", "started"), row("old", "old", "queued")];
        rows.extend(is_other.then(|| row("other", "other", "queued")));
        for event in [info(&[row("first", "first", "queued")]), starts("first"), info(&rows)] {
            chat.apply(&event);
        }
        chat
    }

    /// How often these words are in the chat and in the queue.
    fn count(chat: &Transcript, words: &str) -> usize {
        let has = |text: &str| text.lines().any(|line| line == words);
        let shown = chat.entries().iter().filter(|it| matches!(&it.item, Item::User(text) if has(text)));
        shown.count() + chat.queued.iter().filter(|it| has(it.text())).count()
    }

    fn orders<T: Clone>(all: &[T]) -> Vec<Vec<T>> {
        if all.is_empty() {
            return vec![Vec::new()];
        }
        let with = |index: usize| {
            let mut rest = all.to_vec();
            let first = rest.remove(index);
            orders(&rest).into_iter().map(move |rest| [vec![first.clone()], rest].concat())
        };
        (0..all.len()).flat_map(with).collect()
    }

    #[derive(Clone, Debug)]
    enum Step {
        Event(Event),
        Answer,
        /// The chat is read, with a queue from before the change.
        OldQueue,
    }

    fn follow(chat: &mut Transcript, step: &Step, is_other: bool) {
        match step {
            Step::Event(event) => _ = chat.apply(event),
            Step::Answer => _ = chat.replaced(&"app-new".into(), &"new".into()),
            Step::OldQueue => {
                let mut rows = vec![row("first", "first", "started"), row("old", "old", "queued")];
                rows.extend(is_other.then(|| row("other", "other", "queued")));
                chat.apply(&info(&rows));
            }
        }
    }

    #[test]
    fn one_of_the_two_is_there_in_every_order() {
        for is_other in [false, true] {
            let mut rows = vec![row("first", "first", "started")];
            rows.extend(is_other.then(|| row("other", "other", "queued")));
            rows.push(row("new", "new", "queued"));
            let steps = [Step::Event(info(&rows)), Step::Event(cancelled("old")), Step::Answer];
            for order in orders(&steps) {
                let mut chat = waiting(is_other);
                chat.start_edit(&"old".into());
                assert_eq!(chat.fate(), Fate::Waits { is_last: !is_other });
                chat.start_replacing(&"old".into(), &"app-new".into(), "new".into());
                for step in &order {
                    follow(&mut chat, step, is_other);
                    assert_eq!(count(&chat, "old") + count(&chat, "new"), 1, "{step:?} of {order:?}");
                }
                assert_eq!((count(&chat, "new"), count(&chat, "first")), (1, 1), "{order:?}");
                let last = chat.queued.back().unwrap();
                assert_eq!((last.text(), last.id.as_deref()), ("new", Some("new")));
                // Its turn starts like any other.
                chat.apply(&turn_ends());
                chat.queued.retain(|it| it.id.as_deref() == Some("new"));
                chat.apply(&starts("new"));
                assert_eq!((count(&chat, "new"), chat.queued.len()), (1, 0), "{order:?}");
            }
        }
    }

    /// The turn before it ends right then.
    #[test]
    fn the_new_one_can_start_before_anything_else_is_said() {
        let steps = |start| {
            let info = info(&[row("new", "new", "started")]);
            [Step::Event(start), Step::Event(info), Step::Event(cancelled("old")), Step::Answer]
        };
        // Since 1.1.1, the start has the message too.
        let mut live = starts("new");
        live.payload = json!({"user_submission_id": "app-new", "user_text": "new"});
        for order in [starts("new"), live].map(|start| orders(&steps(start))).into_iter().flatten() {
            let mut chat = waiting(false);
            chat.start_replacing(&"old".into(), &"app-new".into(), "new".into());
            chat.apply(&turn_ends());
            for step in &order {
                follow(&mut chat, step, false);
                assert!(count(&chat, "old") + count(&chat, "new") <= 1, "{step:?} of {order:?}");
                // Hermes says that it has started, but not that it starts: the rows of the chat have it then.
                let is_shown = count(&chat, "old") + count(&chat, "new") == 1;
                assert!(is_shown || chat.is_stale || chat.phase != Phase::Working, "{step:?} of {order:?}");
            }
            assert_eq!((count(&chat, "old"), chat.queued.len()), (0, 0), "{order:?}");
            assert_eq!(count(&chat, "new"), 1, "{order:?}");
        }
    }

    #[test]
    fn a_queue_from_before_does_not_bring_the_old_one_back() {
        let mut chat = waiting(true);
        chat.start_replacing(&"old".into(), &"app-new".into(), "new".into());
        chat.replaced(&"app-new".into(), &"new".into());
        follow(&mut chat, &Step::OldQueue, true);
        assert_eq!((count(&chat, "old"), count(&chat, "new")), (0, 1));
        // The chat was being read meanwhile.
        let rows = [row("first", "first", "started"), row("old", "old", "queued")];
        chat.join(&json!({"running": true, "pending": rows}), &[], None);
        assert_eq!((count(&chat, "old"), count(&chat, "new")), (0, 1));
        let new = [row("first", "first", "started"), row("new", "new", "queued")];
        chat.apply(&info(&new));
        assert_eq!((count(&chat, "old"), count(&chat, "new")), (0, 1));
        chat.join(&json!({"running": true, "pending": new}), &[], None);
        assert_eq!((count(&chat, "old"), count(&chat, "new"), chat.queued.len()), (0, 1, 1));
    }

    #[test]
    fn the_old_one_starts_first() {
        let mut chat = waiting(false);
        chat.start_edit(&"old".into());
        chat.start_replacing(&"old".into(), &"app-new".into(), "new".into());
        for event in [turn_ends(), starts("old"), info(&[row("old", "old", "started")])] {
            chat.apply(&event);
            assert_eq!((count(&chat, "old"), count(&chat, "new")), (1, 0));
        }
        chat.not_replaced(true);
        assert_eq!((count(&chat, "old"), count(&chat, "new"), chat.fate()), (1, 0, Fate::Sent));
        // The refusal comes before the start.
        let mut chat = waiting(false);
        chat.start_replacing(&"old".into(), &"app-new".into(), "new".into());
        chat.not_replaced(true);
        assert_eq!((count(&chat, "old"), chat.fate()), (1, Fate::Unknown));
        chat.apply(&turn_ends());
        chat.apply(&starts("old"));
        assert_eq!((count(&chat, "old"), chat.fate()), (1, Fate::Sent));
        // One turn answers it together with another one.
        let mut chat = waiting(false);
        chat.start_edit(&"old".into());
        chat.apply(&info(&[row("first", "first", "started"), row("old", "old", "started")]));
        assert_eq!(chat.fate(), Fate::Sent);
    }

    #[test]
    fn another_app_takes_it_out_or_pushes_it() {
        let gone = info(&[row("first", "first", "started")]);
        for order in orders(&[cancelled("old"), gone.clone()]) {
            let mut chat = waiting(false);
            chat.start_edit(&"old".into());
            order.iter().for_each(|event| _ = chat.apply(event));
            assert_eq!((chat.fate(), chat.queued.len()), (Fate::TakenOut, 0));
        }
        // The user saves at the same time, and Hermes refuses.
        let mut chat = waiting(false);
        chat.start_replacing(&"old".into(), &"app-new".into(), "new".into());
        chat.apply(&cancelled("old"));
        chat.not_replaced(true);
        assert_eq!((chat.fate(), chat.queued.len()), (Fate::TakenOut, 0));
        // The turn didn't read it after all, so it waits again.
        let mut chat = waiting(false);
        chat.start_edit(&"old".into());
        let mut pushed = row("old", "old", "started");
        pushed["steering"] = true.into();
        chat.apply(&info(&[row("first", "first", "started"), pushed]));
        assert_eq!(chat.fate(), Fate::Sent);
        chat.apply(&info(&[row("first", "first", "started"), row("old", "old", "queued")]));
        assert_eq!(chat.fate(), Fate::Waits { is_last: true });
    }

    #[test]
    fn an_edit_stays_open_if_a_message_comes_behind() {
        let rows = |is_other: bool| {
            let mut rows = vec![row("first", "first", "started"), row("old", "old", "queued")];
            rows.extend(is_other.then(|| row("other", "other", "queued")));
            info(&rows)
        };
        let mut chat = waiting(false);
        chat.start_edit(&"old".into());
        assert_eq!(chat.fate(), Fate::Waits { is_last: true });
        // One of this app is behind before Hermes has it.
        chat.send(&"app-other".into(), "other".into(), 2.);
        assert_eq!(chat.fate(), Fate::Waits { is_last: false });
        for is_other in [false, true] {
            chat.apply(&rows(is_other));
            assert_eq!(chat.fate(), Fate::Waits { is_last: false });
        }
        // After a start, it is opened from the disk, wherever it is.
        let mut chat = waiting(true);
        assert_eq!(chat.last().unwrap().text(), "other");
        chat.start_edit(&"old".into());
        assert_eq!(chat.fate(), Fate::Waits { is_last: false });
        chat.start_replacing(&"old".into(), &"app-new".into(), "new".into());
        chat.replaced(&"app-new".into(), &"new".into());
        assert_eq!((count(&chat, "old"), chat.last().unwrap().text()), (0, "new"));
    }

    #[test]
    fn a_refusal_leaves_it_as_it_was() {
        let mut chat = waiting(true);
        chat.start_edit(&"old".into());
        chat.start_replacing(&"old".into(), &"app-new".into(), "new".into());
        chat.not_replaced(false);
        assert_eq!((count(&chat, "old"), chat.fate()), (1, Fate::Waits { is_last: false }));
        // Hermes says nothing of it, since the connection is lost, and has it.
        chat.start_replacing(&"old".into(), &"app-new".into(), "new".into());
        let rows = [row("first", "first", "started"), row("new", "new", "queued")];
        assert!(!chat.has_new());
        chat.join(&json!({"running": true, "pending": rows}), &[], None);
        assert!(chat.has_new());
        assert_eq!((count(&chat, "old"), count(&chat, "new")), (0, 1));
        // The answer comes late.
        chat.replaced(&"app-new".into(), &"new".into());
        assert_eq!((count(&chat, "old"), count(&chat, "new")), (0, 1));
    }

    #[test]
    fn only_what_loses_nothing_can_be_changed() {
        let can = |change: &dyn Fn(&mut Value)| {
            let mut row = row("old", "old", "queued");
            change(&mut row);
            Queued::parse(&row).can_replace
        };
        assert!(can(&|_| {}) && can(&|row| row["controls"] = json!(["replace"])));
        assert!(can(&|row| row["text"] = "@file:/srv/a.txt\nold".into()), "its name stays in the text");
        assert!(!can(&|row| row["controls"] = json!(["steer"])));
        assert!(!can(&|row| row["controls"] = Value::Null), "an older Hermes");
        assert!(!can(&|row| row["text"] = "@image:/srv/a.png\nold".into()));
        assert!(!can(&|row| row["automation"] = true.into()));
    }
}
