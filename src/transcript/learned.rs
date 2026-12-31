//! What Hermes learned from a turn, such as a new skill or something about the user. It says so once the turn is over, and
//! doesn't store it. The next turn can run by then.

use super::{
    BackgroundResult, Change, Event, Item, Phase, Transcript, now, one_line, stored::notice, string,
};

/// The kind of the event that says it.
pub(super) const LEARNED: &str = "review.summary";

impl Transcript {
    /// Adds a line about it at the end of its turn, unless it is there already.
    pub(super) fn learn(&mut self, event: &Event) -> Vec<Change> {
        let Some(line) = lesson(event) else { return Vec::new() };
        let place = self.last_end();
        let above = self.entries[..place].iter().rev().find(|entry| !entry.item.is_notice());
        let after = above.and_then(|entry| entry.row);
        let id = id(event, &line);
        let is_known =
            |it: &BackgroundResult| it.id == id || it.after.is_some() && it.after == after && it.is(&line);
        if self.dropped.contains(&id) || self.results.iter().any(is_known) {
            return Vec::new();
        }
        let item = notice(&line);
        let change = match place < self.entries.len() {
            true => self.insert(place, item.clone()),
            // It belongs to the turn before it, whatever comes next.
            false => {
                let begins = std::mem::take(&mut self.begins);
                let change = self.push(item.clone());
                self.begins = begins;
                change
            }
        };
        let (at, shown) = (now(), Some(self.next_key));
        let index = self.results.partition_point(|it| it.at <= at);
        self.results
            .insert(index, BackgroundResult { id, at, after, items: vec![item], shown, is_part: true });
        vec![change]
    }

    /// The same if the event came without a connection, at the end of the turn before `at`.
    pub(super) fn learned_before(&mut self, event: &Event, at: f64) {
        if let Some(line) = lesson(event)
            && !self.results.iter().any(|it| it.is(&line) && it.at == at)
        {
            self.add_part(id(event, &line), notice(&line), at);
        }
    }

    /// Where the last turn that is over ends, among the entries.
    pub(super) fn last_end(&self) -> usize {
        let len = self.entries.len();
        match self.phase {
            Phase::Idle => len,
            Phase::Sending => {
                let key = self.sending.as_ref().map(|(_, key)| *key);
                self.entries.iter().rposition(|entry| Some(entry.key) == key).unwrap_or(len)
            }
            // Nothing of the running turn is here yet.
            Phase::Working if self.begins => len,
            Phase::Working => {
                let is_taken = |key: u64| self.taken.iter().any(|it| it.entry == Some(key));
                let begins = |entry: &super::Entry| {
                    (entry.is_start || entry.item.is_message())
                        && !is_taken(entry.key)
                        && !self.is_result(entry)
                };
                let Some(mut first) = self.entries.iter().rposition(begins) else { return 0 };
                // What it answers is before it, which can be several messages.
                let is_answered = |item: &Item| item.is_message() || matches!(item, Item::News { .. });
                while first > 0 && is_answered(&self.entries[first - 1].item) {
                    first -= 1;
                }
                first
            }
        }
    }
}

impl BackgroundResult {
    /// Whether it is this line.
    fn is(&self, line: &str) -> bool {
        self.is_part && matches!(&self.items[..], [Item::Notice(text)] if *text == *line)
    }
}

/// Hermes repeats its events, with the same numbers.
fn id(event: &Event, line: &str) -> String {
    format!("learned {} {line}", event.seq)
}

/// The line about it. Hermes begins with a sign and what this is, in the language of the user, up to a colon.
fn lesson(event: &Event) -> Option<String> {
    let text = one_line(string(&event.payload, "text"));
    let has_sign = text.chars().next().is_some_and(|first| !first.is_alphanumeric());
    let words = match text.split_once([':', '：']).filter(|_| has_sign) {
        Some((_, words)) => words,
        None => text.trim_start_matches(|it: char| !it.is_alphanumeric()),
    };
    let words = words.trim();
    let line = |words| match notice(&format!("Learned: {words}")) {
        Item::Notice(line) => Some(line),
        _ => None,
    };
    if words.is_empty() { None } else { line(words) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        random,
        transcript::tests::{assistant, delta, event, items},
    };
    use proptest::prelude::*;
    use serde_json::{Value, json};

    const TEXT: &str = "💾 Self-improvement review: Skill 'tea' created · Memory updated";
    const LINE: &str = "Learned: Skill 'tea' created · Memory updated";

    fn learned(seq: u64, text: &str) -> Event {
        Event { seq, generation: None, ..event(LEARNED, json!({"text": text})) }
    }

    fn line() -> Item {
        Item::Notice(LINE.into())
    }

    fn user(text: &str) -> Item {
        Item::User(text.into())
    }

    fn rows() -> [Value; 4] {
        [
            json!({"role": "user", "text": "One", "row_id": 1, "timestamp": 1.}),
            json!({"role": "assistant", "text": "First", "row_id": 2, "timestamp": 2.}),
            json!({"role": "user", "text": "Two", "row_id": 3, "timestamp": 3.}),
            json!({"role": "assistant", "text": "Second", "row_id": 4, "timestamp": 4.}),
        ]
    }

    /// A chat in which the first turn just ended.
    fn first_turn() -> Transcript {
        let mut chat = Transcript::default();
        chat.send(&"one".into(), "One".into(), 1.);
        chat.apply(&event("message.start", json!({"turn_id": "t"})));
        chat.apply(&delta(0, 0, "First"));
        let stored = json!({"user_row_id": 1, "final_assistant_row_id": 2, "row_ids": [1, 2]});
        chat.apply(&event(
            "message.complete",
            json!({"turn_id": "t", "text": "First", "status": "complete", "persisted_turn": stored}),
        ));
        chat
    }

    #[test]
    fn says_only_what_was_learned() {
        let says = |text: &str| lesson(&learned(1, text));
        assert_eq!(says(TEXT).as_deref(), Some(LINE));
        assert_eq!(says("💾 Revue : Mémoire : à jour\n").as_deref(), Some("Learned: Mémoire : à jour"));
        assert_eq!(says("💾 自我改进：完成").as_deref(), Some("Learned: 完成"));
        assert_eq!(says("Memory: updated").as_deref(), Some("Learned: Memory: updated"));
        assert_eq!(says("💾 Memory updated").as_deref(), Some("Learned: Memory updated"));
        for nothing in ["", " \n", "💾", "💾 Review: "] {
            assert_eq!(says(nothing), None, "{nothing}");
        }
    }

    #[test]
    fn what_was_learned_stands_once_at_the_end_of_its_turn() {
        let mut chat = first_turn();
        assert_eq!(chat.apply(&learned(9, TEXT)), [Change::Added]);
        // Hermes can repeat it, also with another number.
        assert_eq!((chat.apply(&learned(9, TEXT)), chat.apply(&learned(12, TEXT))), (vec![], vec![]));
        assert_eq!(items(&chat), [user("One"), assistant("First"), line()]);
        let last = chat.entries().last().unwrap();
        assert!(!last.is_start && chat.need().is_none() && !chat.has_failed());
        assert_eq!((chat.phase, chat.last_reply().map(String::as_str)), (Phase::Idle, Some("First")));
        // It stays there if the chat is read again, whatever the clock of the machine says.
        chat.take_missed(&[learned(9, TEXT)], &rows());
        chat.replace(&rows());
        assert_eq!(items(&chat), [user("One"), assistant("First"), line(), user("Two"), assistant("Second")]);
        chat.replace(&rows());
        assert_eq!(items(&chat).iter().filter(|it| **it == line()).count(), 1);
        // The same can be learned again in a later turn.
        chat.apply(&learned(20, TEXT));
        assert_eq!(items(&chat)[4..], [assistant("Second"), line()]);
    }

    #[test]
    fn what_was_learned_stays_before_the_turn_that_runs_already() {
        let expected = [user("One"), assistant("First"), line(), user("Two")];
        // The next message is on its way.
        let mut chat = first_turn();
        chat.send(&"two".into(), "Two".into(), 3.);
        assert_eq!(chat.apply(&learned(9, TEXT)), [Change::Inserted(2)]);
        assert_eq!(items(&chat), expected);
        chat.apply(&event("message.start", json!({"turn_id": "u"})));
        chat.apply(&Event { generation: Some(8), ..delta(0, 0, "Sec") });
        assert_eq!(items(&chat)[3..], [user("Two"), assistant("Sec")]);
        // Hermes writes already.
        let mut chat = first_turn();
        chat.send(&"two".into(), "Two".into(), 3.);
        chat.apply(&event("message.start", json!({"turn_id": "u"})));
        chat.apply(&delta(0, 0, "Sec"));
        assert_eq!(chat.apply(&learned(9, TEXT)), [Change::Inserted(2)]);
        chat.apply(&delta(0, 3, "ond"));
        assert_eq!(items(&chat), [&expected[..], &[assistant("Second")]].concat());
        assert_eq!(chat.phase, Phase::Working);
    }

    #[test]
    fn what_was_learned_without_a_connection_is_at_its_turn() {
        let start = || event("message.start", json!({}));
        let complete = || event("message.complete", json!({"text": "", "status": "complete"}));
        let expected = [user("One"), assistant("First"), line(), user("Two"), assistant("Second")];
        for events in [
            vec![start(), complete(), learned(3, TEXT), start(), complete()],
            // The second turn ran already.
            vec![start(), complete(), start(), learned(4, TEXT), complete()],
        ] {
            let mut chat = Transcript::default();
            for _ in 0..2 {
                chat.take_missed(&events, &rows());
                chat.replace(&rows());
                assert_eq!(items(&chat), expected);
            }
        }
    }

    #[test]
    fn what_was_learned_goes_with_a_message_that_is_taken_back() {
        let mut chat = first_turn();
        chat.apply(&learned(9, TEXT));
        chat.rewind();
        assert!(chat.entries().is_empty());
        chat.apply(&learned(9, TEXT));
        assert!(chat.entries().is_empty(), "Hermes repeats what it said about it");
    }

    proptest! {
        #[test]
        fn any_lesson_is_one_line(text in random::text(&["💾", ": ", "："])) {
            if let Some(line) = lesson(&learned(1, &text)) {
                prop_assert!(line.starts_with("Learned: ") && !line.contains('\n'));
                prop_assert!(one_line(&text).ends_with(line.trim_start_matches("Learned: ")));
            }
        }
    }
}
