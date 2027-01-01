//! A reply to a run of a routine that isn't in the inbox. Since 1.1.3, Hermes answers it in a new chat, and the chat of the
//! run only says which one that is: with the end of a turn, and with a stored row. The message is stored in the new chat only.

use super::{Change, Item, Phase, Transcript, stored::said, string};
use crate::ids::{AdmissionId, ChatId, SubmissionId};
use serde_json::Value;
use std::collections::HashSet;

/// The messages that are in another chat now, as the gateway and the apps that sent them call them.
#[derive(Default)]
pub(super) struct Moved {
    admissions: HashSet<AdmissionId>,
    submissions: HashSet<SubmissionId>,
}

/// The chat that Hermes goes on in, if it names one. Its words say the same in the language of the user.
pub(super) fn next_chat(known: &Value) -> Option<ChatId> {
    Some(string(known, "continued_session_id").trim()).filter(|id| !id.is_empty()).map(ChatId::new)
}

/// The same for a stored row.
pub(super) fn pointer(row: &Value) -> Option<ChatId> {
    let is_notice = string(row, "display_kind") == "internal_notification";
    next_chat(&row["display_metadata"]).filter(|_| is_notice)
}

impl Transcript {
    /// The turn of this message ends, since Hermes goes on in `chat`. Nothing may send the message again from here.
    pub(super) fn go_on_in(&mut self, chat: ChatId, message: Option<&AdmissionId>) -> Vec<Change> {
        let mut changes = Vec::new();
        let is_other = |id: &Option<AdmissionId>| id.as_ref().zip(message).is_some_and(|(id, it)| id != it);
        let sent = self.sending.take_if(|it| self.phase == Phase::Sending && !is_other(&it.0.id));
        let waiting = self.queued.iter().position(|it| message.is_some() && it.id.as_ref() == message);
        let mut key = None;
        if let Some((sent, entry)) = sent {
            // Hermes didn't say that its turn started.
            self.moved.submissions.insert(sent.submission);
            key = Some(entry);
        } else if let Some(begun) = &mut self.begun {
            // The rows don't have the message, so there is nothing to read.
            begun.is_told = true;
            key = begun.last.filter(|_| begun.is_shown);
            let asked = self.asked.as_ref().filter(|it| Some(it.1) == key);
            self.moved.submissions.extend(asked.map(|it| it.0.clone()));
        } else if let Some(waiting) = waiting.and_then(|index| self.queued.remove(index)) {
            self.moved.submissions.insert(waiting.submission);
            self.begins = true;
            changes.push(self.push(waiting.item));
            key = Some(self.next_key);
        }
        self.moved.admissions.extend(message.cloned());
        let index = self.entries.iter().position(|entry| Some(entry.key) == key);
        let line = Item::Continued(chat);
        if self.entries.iter().any(|entry| entry.item == line) {
            // The rows were read already, which never have the message.
            changes.extend(index.map(|index| self.remove(index)));
            return changes;
        }
        if let Some(index) = index {
            self.entries[index].item = said(self.entries[index].item.clone());
            changes.push(Change::Updated(index));
        }
        // It begins nothing, whatever comes next.
        let begins = std::mem::take(&mut self.begins);
        changes.push(self.push(line));
        self.begins = begins;
        changes
    }

    /// Learns from the stored rows which messages went to another chat. The end of such a turn can have been missed.
    pub(super) fn read_moved(&mut self, rows: &[Value]) {
        for row in rows.iter().filter(|row| pointer(row).is_some()) {
            let id = string(&row["display_metadata"], "completion_admission");
            if id.is_empty() {
                continue;
            }
            let id = AdmissionId::new(id);
            let asked = self.asked.as_ref().filter(|_| self.turn.as_ref() == Some(&id));
            self.moved.submissions.extend(asked.map(|it| it.0.clone()));
            self.moved.admissions.insert(id);
        }
    }

    /// Whether Hermes has taken the message that the gateway calls `id` to another chat.
    pub(super) fn has_moved(&self, id: &AdmissionId) -> bool {
        self.moved.admissions.contains(id)
    }

    /// The same by what the app that sent the message calls it. It has surely arrived then.
    pub fn is_elsewhere(&self, submission: &SubmissionId) -> bool {
        self.moved.submissions.contains(submission)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        kanban::tests::message,
        quote::Quote,
        transcript::{
            Event, has_only_failed, last_user_message, questions,
            stored::begins_turn,
            tests::{assistant, event, items, limit, question, queue, reply, stored_failure},
        },
    };
    use serde_json::json;

    const WORDS: &str =
        "↪️ Continuing in a new chat, with this job's output carried over — your message is running there.";

    fn line() -> Item {
        Item::Continued("new".into())
    }

    fn ends(next: Value) -> Event {
        let end = json!({"text": WORDS, "status": "complete", "continued_session_id": next});
        Event { message: Some("id-one".into()), ..event("message.complete", end) }
    }

    fn starts() -> Event {
        let start = json!({"user_submission_id": "one", "user_text": "And today?"});
        Event { message: Some("id-one".into()), ..event("message.start", start) }
    }

    fn stored(next: Value) -> Value {
        json!({"role": "user", "row_id": 3, "timestamp": 9., "text": WORDS, "display_kind": "internal_notification",
            "display_metadata": {"continued_session_id": next, "completion_admission": "id-one"}})
    }

    fn rows() -> [Value; 3] {
        [question(1, "Check the shop"), reply(2, "All is well."), stored("new".into())]
    }

    /// The chat of a run, in which the user sends a message.
    fn sending() -> Transcript {
        let mut chat = Transcript::default();
        chat.replace(&rows()[..2]);
        chat.join(&json!({"running": false, "pending": []}), &[], None);
        chat.send(&"one".into(), "And today?".into(), 1.);
        chat
    }

    /// Only the line is there, and nothing brings the message back.
    fn has_only_the_line(chat: &Transcript) {
        let run = [Item::User("Check the shop".into()), assistant("All is well."), line()];
        assert_eq!(items(chat), run);
        assert!(chat.queued.is_empty() && chat.phase == Phase::Idle);
    }

    fn read(chat: &mut Transcript) {
        chat.replace(&rows());
        chat.join(&json!({"running": false, "pending": []}), &[], None);
    }

    #[test]
    fn the_end_of_the_turn_says_where_hermes_goes_on() {
        for has_start in [true, false] {
            let mut chat = sending();
            if has_start {
                chat.apply(&starts());
            }
            chat.accepted(&"one".into(), &"id-one".into());
            chat.apply(&ends("new".into()));
            assert_eq!(items(&chat)[2..], [Item::Said("And today?".into()), line()]);
            assert!(chat.phase == Phase::Idle && !chat.is_stale && !chat.has_failed());
            // Nothing sends it twice: no Edit, no Restore checkpoint and no Retry.
            assert!(chat.last_question().is_none() && !chat.can_restore(2) && chat.open_failure().is_none());
            // The same event can come twice, and the rows have the line too.
            for _ in 0..2 {
                read(&mut chat);
                has_only_the_line(&chat);
                chat.apply(&ends("new".into()));
                has_only_the_line(&chat);
            }
        }
    }

    #[test]
    fn a_message_that_went_on_is_not_called_unsent() {
        // The answer to the app got lost after the end of the turn.
        for has_start in [true, false] {
            let mut chat = sending();
            if has_start {
                chat.apply(&starts());
            }
            chat.apply(&ends("new".into()));
            assert!(chat.is_elsewhere(&"one".into()));
            assert_eq!(chat.send_failed(&"one".into(), "The connection is lost.".into()), []);
            read(&mut chat);
            has_only_the_line(&chat);
            // So it leaves the message box if it came back there.
            assert!(chat.has(&"one".into()) && !chat.has(&"two".into()));
        }
        // The end of the turn got lost too, and only the rows say it.
        let mut chat = sending();
        chat.apply(&starts());
        read(&mut chat);
        has_only_the_line(&chat);
        assert!(chat.has(&"one".into()));
    }

    #[test]
    fn a_message_that_went_on_leaves_the_queue() {
        // The chat was read before the answer to the app came.
        let mut chat = sending();
        read(&mut chat);
        assert_eq!(queue(&chat), [("And today?", None)]);
        assert_eq!(chat.accepted(&"one".into(), &"id-one".into()), []);
        has_only_the_line(&chat);
        // It waited, and its start got lost.
        let mut chat = sending();
        chat.apply(&event("message.start", json!({"user_submission_id": "zero", "user_text": "Zero"})));
        chat.accepted(&"one".into(), &"id-one".into());
        chat.apply(&event("message.complete", json!({"text": "Yes", "status": "complete"})));
        chat.apply(&ends("new".into()));
        assert_eq!(items(&chat)[3..], [assistant("Yes"), Item::Said("And today?".into()), line()]);
        assert!(chat.queued.is_empty());
    }

    /// The rows can be newer than the events that come after them.
    #[test]
    fn the_line_is_there_once_if_the_rows_come_first() {
        let mut chat = Transcript::default();
        read(&mut chat);
        chat.apply(&starts());
        chat.apply(&ends("new".into()));
        has_only_the_line(&chat);
    }

    #[test]
    fn without_a_chat_the_words_stay() {
        for next in [Value::Null, "".into(), " ".into(), 7.into()] {
            let mut chat = sending();
            chat.apply(&starts());
            chat.apply(&ends(next.clone()));
            assert_eq!(items(&chat)[2..], [Item::User("And today?".into()), assistant(WORDS)]);
            assert!(!chat.is_elsewhere(&"one".into()));
            chat.replace(&[stored(next)]);
            assert_eq!(items(&chat), [Item::Notice(WORDS.into())]);
        }
    }

    /// Hermes 1.1.2 refuses the message.
    #[test]
    fn an_older_hermes_still_says_its_error() {
        let mut chat = sending();
        chat.apply(&starts());
        let surface = json!({"layer": "session", "code": "cron_session_read_only", "retryable": false});
        let error = json!({"text": "This is a run.", "status": "error", "error_surface": surface});
        chat.apply(&event("message.complete", error));
        let shown = [Item::User("And today?".into()), Item::Error("This is a run.".into())];
        assert_eq!(items(&chat)[2..], shown);
        assert!(chat.has_failed() && !chat.is_elsewhere(&"one".into()));
    }

    #[test]
    fn the_row_is_a_notice_that_begins_no_turn() {
        let row = stored("new".into());
        assert!(!begins_turn(&row) && questions(&row).is_empty());
        assert_eq!(last_user_message(&rows()), Some(1.));
        let mut chat = Transcript::default();
        chat.replace(&rows());
        let entry = &chat.entries()[2];
        assert!(entry.item.is_notice() && !entry.item.is_message() && !entry.is_start);
        assert!(entry.row == Some(3) && entry.item.formatted().is_none() && Quote::of(entry).is_none());
        // What a hidden message began is the turn after it.
        let hidden = json!({"role": "user", "text": "Setup", "display_kind": "hidden"});
        chat.replace(&[hidden, row.clone(), reply(4, "Yes")]);
        assert_eq!(chat.entries().iter().map(|it| it.is_start).collect::<Vec<_>>(), [false, true]);
        // The turn before it is the same as without it.
        assert!(has_only_failed(&[question(1, "Hi"), stored_failure(2, limit()), row.clone()], &[]));
        let wake = message("completed", "One", "work", "\nResult: It is green.");
        let task = json!({"role": "user", "text": wake, "display_kind": "internal_notification"});
        chat.replace(&[task, row]);
        assert!(chat.is_silent(0));
    }
}
