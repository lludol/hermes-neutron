//! Whether the agent had nothing to say to a notice about a task. The stored rows have only that no answer is there: Hermes
//! leaves out what it hides, and says nothing of a turn that was stopped. So the app remembers what it knows better.

use super::{Entry, Item, Phase, Transcript};

/// A notice that has no answer for another reason, such as a stop.
#[derive(Clone, Debug)]
pub struct Unsure {
    /// The entry of the notice, if that is loaded.
    pub(super) key: Option<u64>,
    pub(super) row: Option<i64>,
    pub(super) notice: Item,
}

impl Transcript {
    /// Whether the turn of the notice at `index` is over without a word for the user, and neither failed nor was stopped.
    pub fn is_silent(&self, index: usize) -> bool {
        let Some(Entry { key, item: Item::Task(_), .. }) = self.entries.get(index) else { return false };
        let may_run = self.phase == Phase::Working && self.may_run == Some(*key);
        if index >= self.last_end() || may_run || self.unsure.iter().any(|it| it.key == Some(*key)) {
            return false;
        }
        // What came of something in the background can stand in the middle of a turn, and is no part of it.
        let is_part = |entry: &&Entry| !self.is_result(entry) && !entry.item.is_alone();
        let later = self.entries[index + 1..].iter().filter(is_part);
        let mut turn = later.take_while(|entry| !entry.is_start);
        turn.all(|entry| matches!(entry.item, Item::Tool(_) | Item::Thinking(_)))
    }

    /// The notice that began the last turn, if one did.
    pub(super) fn last_notice(&self) -> Option<&Entry> {
        let mut starts = self.entries.iter().rev().filter(|entry| entry.is_start && !self.is_result(entry));
        starts.next().filter(|entry| matches!(entry.item, Item::Task(_)))
    }

    /// The turn that is over now didn't end as it should. `row` is that of its message, if Hermes says it.
    pub(super) fn doubt_last(&mut self, row: Option<i64>) {
        // Nothing of the turn that runs is here yet.
        let is_other = self.phase == Phase::Working && self.begins;
        let Some(entry) = self.last_notice().filter(|_| !is_other) else { return };
        let unsure = Unsure { key: Some(entry.key), row: entry.row.or(row), notice: entry.item.clone() };
        if self.unsure.iter().all(|it| it.key != unsure.key) {
            self.unsure.push(unsure);
        }
    }

    /// Finds these notices among entries that were read again, or that an older page brought.
    pub(super) fn find_unsure(&mut self) {
        for index in (0..self.unsure.len()).rev() {
            let Unsure { key, row, notice } = &self.unsure[index];
            let is_same = |entry: &&Entry| {
                let is_free = self.unsure.iter().all(|it| it.key != Some(entry.key));
                entry.item == *notice && (row.is_none() || *row == entry.row) && is_free
            };
            if key.is_none()
                && let Some(entry) = self.entries.iter().rev().find(is_same)
            {
                (self.unsure[index].key, self.unsure[index].row) = (Some(entry.key), entry.row);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        kanban::tests::message,
        transcript::{Event, tests::event},
    };
    use serde_json::{Value, json};

    const LEARNED: &str = "💾 Self-improvement review: Memory updated";

    fn wake(title: &str) -> String {
        message("completed", title, "work", "\nResult: It is green.")
    }

    fn row(id: i64, role: &str, text: &str) -> Value {
        json!({"row_id": id, "role": role, "text": text})
    }

    fn task(id: i64, title: &str) -> Value {
        json!({"row_id": id, "role": "user", "text": wake(title), "display_kind": "internal_notification"})
    }

    fn tool() -> Value {
        json!({"role": "tool", "name": "terminal", "tool_call_id": "a", "content": "ok"})
    }

    fn chat(rows: &[Value]) -> Transcript {
        let mut chat = Transcript::default();
        chat.replace(rows);
        chat
    }

    /// The titles of the notices that have “No comment”.
    fn silent(chat: &Transcript) -> Vec<&str> {
        let entries = chat.entries().iter().enumerate();
        let silent = entries.filter(|(index, _)| chat.is_silent(*index));
        silent.filter_map(|(_, entry)| Some(entry.item.task()?.title)).collect()
    }

    fn live(chat: &mut Transcript, kind: &str, payload: Value) {
        chat.apply(&event(kind, payload));
    }

    fn start(title: &str) -> Event {
        let card =
            json!({"text": wake(title), "display_text": "[kanban]", "display_kind": "internal_notification"});
        event("message.start", card)
    }

    fn uses_tool(chat: &mut Transcript) {
        live(chat, "tool.start", json!({"tool_id": "a", "name": "terminal"}));
        live(chat, "tool.complete", json!({"tool_id": "a", "name": "terminal", "result": "ok"}));
    }

    fn ends(chat: &mut Transcript, status: &str, text: &str) {
        live(chat, "message.complete", json!({"text": text, "status": status}));
    }

    #[test]
    fn a_stored_turn_without_a_word_is_silent() {
        let answer = || row(9, "assistant", "It is green");
        let of = |rows: &[Value]| silent(&chat(rows)).join(" ");
        assert_eq!(of(&[task(1, "One"), tool(), task(2, "Two"), answer()]), "One");
        assert_eq!(of(&[task(1, "One"), answer(), task(2, "Two"), tool()]), "Two");
        assert_eq!(of(&[task(1, "One"), task(2, "Two")]), "One Two");
        assert_eq!(of(&[task(1, "One"), tool(), row(2, "user", "Hi"), answer()]), "One");
        // What a hidden message began is another turn.
        let hidden = json!({"role": "user", "text": "Setup", "display_kind": "hidden"});
        assert_eq!(of(&[task(1, "One"), hidden, answer()]), "One");
        let steer = json!({"role": "user", "text": "And red?", "display_kind": "steer"});
        assert_eq!(of(&[task(1, "One"), tool(), steer, answer()]), "");
        let failed = json!({"role": "assistant", "text": "It failed.", "display_kind": "failed_turn", "display_metadata": {"error": "No"}});
        assert_eq!(of(&[task(1, "One"), tool(), failed, row(2, "user", "Hi")]), "");
        // Hermes only wrote it down, and asked no agent.
        let mut noted = task(1, "One");
        noted["display_metadata"] = json!({"completion_note": ["x"]});
        assert_eq!(of(&[noted.clone(), task(2, "Two")]), "Two");
        let mut open = chat(&[task(2, "Two")]);
        open.prepend(&[noted]);
        assert_eq!(silent(&open), ["Two"]);
    }

    #[test]
    fn an_older_page_can_bring_the_notice() {
        let mut open = chat(&[tool(), task(5, "Two"), row(6, "assistant", "Yes")]);
        open.prepend(&[task(1, "One"), tool()]);
        assert_eq!(silent(&open), ["One"]);
        let mut open = chat(&[row(3, "assistant", "Yes")]);
        open.prepend(&[task(1, "One"), tool()]);
        assert!(silent(&open).is_empty());
    }

    #[test]
    fn a_live_turn_is_silent_only_once_it_is_over() {
        let mut open = chat(&[row(1, "user", "Hi"), row(2, "assistant", "Yes")]);
        open.apply(&start("One"));
        uses_tool(&mut open);
        assert!(silent(&open).is_empty());
        ends(&mut open, "complete", "");
        assert_eq!(silent(&open), ["One"]);
        open.apply(&start("Two"));
        assert_eq!(silent(&open), ["One"]);
        live(&mut open, "message.delta", json!({"turn_id": "t", "segment": 1, "offset": 0, "text": "It is"}));
        ends(&mut open, "complete", "It is green");
        assert_eq!(silent(&open), ["One"]);
        // The other way round. What Hermes learned is no word of the agent, and neither is what the user sends next.
        open.apply(&start("Three"));
        ends(&mut open, "complete", "");
        live(&mut open, crate::transcript::learned::LEARNED, json!({"text": LEARNED}));
        assert_eq!(silent(&open), ["One", "Three"]);
        open.send(&"a".into(), "Hi".into(), 1.);
        assert_eq!(silent(&open), ["One", "Three"]);
        live(&mut open, "message.start", json!({}));
        assert_eq!(silent(&open), ["One", "Three"]);
    }

    #[test]
    fn a_result_from_the_background_ends_no_turn() {
        let mut open = Transcript::default();
        open.apply(&start("One"));
        uses_tool(&mut open);
        live(&mut open, crate::transcript::RESULT, json!({"task_id": "b", "text": "Built"}));
        assert_eq!((open.entries().len(), silent(&open).len()), (4, 0));
        let mut answered = open;
        live(
            &mut answered,
            "message.delta",
            json!({"turn_id": "t", "segment": 1, "offset": 0, "text": "Yes"}),
        );
        ends(&mut answered, "complete", "Yes");
        assert!(silent(&answered).is_empty());
    }

    #[test]
    fn notices_from_the_queue_are_silent_each_on_its_own() {
        let mut open = Transcript::default();
        open.send(&"a".into(), "Hi".into(), 1.);
        live(&mut open, "message.start", json!({}));
        let waits = |id: &str| json!({"admission_id": format!("id-{id}"), "input_id": id, "text": wake(id), "status": "queued", "automation": true});
        let pending = [waits("One"), waits("Two")];
        live(&mut open, "session.info", json!({"running": true, "pending": pending}));
        ends(&mut open, "complete", "Yes");
        for id in ["One", "Two"] {
            let message = Some(format!("id-{id}").as_str().into());
            open.apply(&Event { message, ..event("message.start", json!({"display_text": "[kanban]"})) });
            ends(&mut open, "complete", "");
        }
        assert_eq!(silent(&open), ["One", "Two"]);
    }

    #[test]
    fn a_turn_that_failed_or_was_stopped_is_never_silent() {
        let mut open = Transcript::default();
        open.apply(&start("One"));
        live(&mut open, "error", json!({"message": "No"}));
        assert!(silent(&open).is_empty());
        for row in [json!(3), Value::Null] {
            let mut open = chat(&[task(1, "One"), tool()]);
            open.apply(&start("One"));
            let stopped =
                json!({"text": "", "status": "interrupted", "persisted_turn": {"user_row_id": row}});
            live(&mut open, "message.complete", stopped);
            assert_eq!(silent(&open).len(), 1);
            // The stored rows say nothing of the stop, and the two look the same.
            for _ in 0..2 {
                open.replace(&[task(1, "One"), tool(), task(3, "One")]);
                assert_eq!((open.is_silent(0), open.is_silent(2)), (true, false));
            }
            // Only an older page has it.
            open.replace(&[self::row(4, "user", "Hi")]);
            open.prepend(&[task(1, "One"), tool(), task(3, "One")]);
            assert_eq!((open.is_silent(0), open.is_silent(2)), (true, false));
        }
    }

    #[test]
    fn a_lost_turn_is_never_silent() {
        let mut open = chat(&[task(1, "One"), task(2, "Two"), tool()]);
        let lost = json!({"admission_id": "x", "input_id": "x", "text": "", "status": "unknown", "execution_generation": 3});
        live(&mut open, "session.info", json!({"running": false, "pending": [lost]}));
        assert_eq!(silent(&open), ["One"]);
        // The user dismissed it.
        live(&mut open, "session.info", json!({"running": false, "pending": []}));
        assert_eq!(silent(&open), ["One"]);
    }

    #[test]
    fn a_chat_that_is_opened_while_hermes_works_waits_for_the_end() {
        let rows = [task(1, "One"), task(2, "Two"), tool()];
        let runs = json!({"running": true, "pending": []});
        let calls = event("tool.start", json!({"tool_id": "b", "name": "terminal"}));
        // Hermes may not have the start of the turn any more.
        for events in [vec![start("Two"), calls.clone()], vec![calls], Vec::new()] {
            let mut open = chat(&rows);
            open.join(&runs, &events, None);
            assert_eq!(silent(&open), ["One"]);
            ends(&mut open, "complete", "");
            open.replace(&rows);
            assert_eq!(silent(&open), ["One", "Two"]);
        }
        // Another turn runs for sure.
        let mut open = chat(&rows);
        let other = event("message.start", json!({"user_text": "And red?", "user_submission_id": "x"}));
        open.join(&runs, &[other], None);
        assert_eq!(silent(&open), ["One", "Two"]);
    }
}
