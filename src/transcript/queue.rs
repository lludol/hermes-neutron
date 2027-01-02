//! The messages that wait for the running turn to end, as the queue of the gateway has them. One can be pushed into the turn,
//! and Hermes doesn't say when it reads that. A turn that Hermes lost holds them up.

use super::{
    Change, Entry, Event, Item, Phase, Taken, ToolState, Transcript,
    dm::waiting_letter,
    list, prompted,
    stored::{news, text_of},
    string,
};
use crate::{
    goal,
    ids::{AdmissionId, SubmissionId},
    kanban::Notice,
    refs,
};
use serde_json::Value;
use std::collections::HashSet;

/// A message that waits for the current turn to end.
#[derive(Clone, Debug, PartialEq)]
pub struct Queued {
    /// What the app that sent the message calls it.
    pub submission: SubmissionId,
    /// What the gateway calls it, once it has it.
    pub id: Option<AdmissionId>,
    /// What to show for it.
    pub item: Item,
    /// Its text as Hermes has it.
    pub raw: String,
    /// The gateway had it in its queue, so it is gone once it isn't there any more.
    pub(super) is_listed: bool,
    /// Hermes says what can be done with it while it waits. An older one doesn't.
    pub has_controls: bool,
    /// Hermes can take it into the running turn, and nothing of it gets lost.
    pub can_push: bool,
    /// Hermes can take another text in its place, and nothing of it gets lost.
    pub can_replace: bool,
    /// It was handed to the running turn, which hasn't read it yet as far as this app knows.
    pub is_pushed: bool,
    /// A tool ended since then. Hermes reads it before it goes on.
    is_due: bool,
}

impl Queued {
    pub(super) fn new(submission: &SubmissionId, text: String) -> Self {
        Self {
            submission: submission.clone(),
            id: None,
            raw: text.clone(),
            item: Item::User(text),
            is_listed: false,
            has_controls: false,
            can_push: false,
            can_replace: false,
            is_pushed: false,
            is_due: false,
        }
    }

    pub(super) fn command(submission: &SubmissionId, text: String) -> Self {
        Self { item: Item::Said(text.clone()), ..Self::new(submission, text) }
    }

    pub(super) fn parse(row: &Value) -> Self {
        let text = string(row, "text").to_owned();
        let item = if string(row, "display_kind") == "hidden" {
            Item::Notice("Setup note".into())
        } else if row["automation"] == Value::Bool(true) {
            Notice::parse(text.trim())
                .map(|notice| Item::Task(Box::new(notice)))
                .or_else(|| waiting_letter(&text))
                .unwrap_or_else(|| news(&text))
        } else if let Some(typed) = prompted::as_typed(&text).or_else(|| prompted::skill_as_typed(&text)) {
            Item::Said(typed)
        } else {
            waiting_letter(&text).unwrap_or(Item::User(text))
        };
        let is_command = matches!(item, Item::Said(_));
        // Hermes hands over only the text, and reads the files that it names only at the start of a turn.
        let raw = string(row, "text");
        let can = |control: &str| list(&row["controls"]).any(|it| it == control);
        let can_push = can("steer") && !has_files(raw) && !is_command;
        // It takes a picture only right after it was uploaded.
        let has_pictures = || refs::split_kept(raw).0.iter().any(|it| it.is_seen);
        let can_replace = can("replace") && matches!(item, Item::User(_)) && !has_pictures();
        Self {
            submission: SubmissionId::new(string(row, "input_id")),
            id: row["admission_id"].as_str().map(AdmissionId::new),
            item,
            raw: raw.to_owned(),
            is_listed: true,
            has_controls: row["controls"].is_array() && string(row, "status") == "queued",
            can_push,
            can_replace,
            is_pushed: is_pushed(row),
            is_due: false,
        }
    }

    pub fn text(&self) -> &str {
        match &self.item {
            Item::User(text) | Item::Said(text) | Item::Notice(text) | Item::News { line: text, .. } => text,
            Item::Task(notice) => &notice.line,
            _ => "",
        }
    }

    /// Whether a person wrote it.
    pub fn is_of_user(&self) -> bool {
        matches!(self.item, Item::User(_) | Item::Said(_)) && !self.submission.starts_with("kanban:")
    }

    /// Whether it can be a reply to one message. Hermes only says that by what it lets nobody do with it.
    pub(super) fn may_have_quote(&self) -> bool {
        self.is_listed && self.has_controls && self.can_replace && !self.can_push
    }

    /// Why it can't be pushed. The reasons are those of `queued_controls` in `gateway/session_queued_controls.py` of
    /// Hermes, and the first one is of this app.
    pub fn why_not_pushed(&self) -> Option<&'static str> {
        // As `get_command` of Hermes, for which a path isn't a command.
        let command = self.raw.split_whitespace().next().and_then(|it| it.strip_prefix('/'));
        let is_command = command.is_some_and(|it| !it.contains('/'));
        match self.item {
            _ if self.can_push => None,
            Item::User(_) if has_files(&self.raw) || has_files(self.text()) => Some(
                "Hermes would get only the names of its files, and not what is in them. So it waits for its turn.",
            ),
            Item::User(_) if self.can_replace && is_command => {
                Some("Hermes runs a command only in its own turn.")
            }
            Item::User(_) if self.can_replace => Some("Its quote would get lost. So it waits for its turn."),
            Item::User(_) => Some("Hermes takes this message only in its own turn."),
            Item::Said(_) => Some("Hermes runs a command only in its own turn."),
            _ => Some("Only your own messages can be pushed. This one waits for its turn."),
        }
    }

    /// Why its text can't be changed.
    pub fn why_not_changed(&self) -> Option<&'static str> {
        let has = |text: &str| refs::split_kept(text).0.iter().any(|it| it.is_seen);
        match self.item {
            _ if self.can_replace => None,
            Item::User(_) if has(&self.raw) || has(self.text()) => {
                Some("A message with a picture can't be changed, since the picture would get lost.")
            }
            Item::User(_) => Some("Hermes can't change this message."),
            Item::Said(_) => Some("A command can't be changed while it waits."),
            _ => Some("Only your own messages can be changed."),
        }
    }
}

/// A turn that Hermes may not have finished. New messages wait until the user has seen it.
#[derive(Clone, Debug, PartialEq)]
pub struct Lost {
    pub id: AdmissionId,
    /// The turn's own, which can differ from the chat's current one.
    pub generation: Option<u64>,
    /// The user can't dismiss it yet, since it may still run.
    pub is_held: bool,
    /// Why it couldn't be dismissed.
    pub error: Option<String>,
    /// What the app that sent its message calls that.
    pub submission: SubmissionId,
    /// What the user wrote, if Hermes still says it.
    pub words: Option<String>,
    /// Hermes began it itself, such as the work on a task.
    pub is_automatic: bool,
}

impl Lost {
    fn parse(row: &Value) -> Self {
        let generation = row["execution_generation"].as_u64();
        let (submission, text) = (string(row, "input_id"), string(row, "text").trim());
        let is_automatic = is_automatic(row);
        Self {
            id: AdmissionId::new(string(row, "admission_id")),
            generation,
            is_held: generation.is_none() || !row["detached_hold"].is_null(),
            error: None,
            submission: SubmissionId::new(submission),
            words: (!is_automatic && !text.is_empty()).then(|| text.to_owned()),
            is_automatic,
        }
    }
}

/// Whether Hermes sent this message itself. Its first words to a worker don't say so, but have a name of their own.
fn is_automatic(row: &Value) -> bool {
    let id = string(row, "input_id");
    row["automation"] == true || id.starts_with("kanban:") || goal::is_own_turn(id)
}

impl Transcript {
    /// What the user wrote and a chat without readers will never read, in its order: the message of the lost turn, and
    /// those behind it. The first is missing if nobody knows its words any more.
    pub fn unread(&self) -> Vec<(SubmissionId, String)> {
        let Some(lost) = &self.lost else { return Vec::new() };
        let first = lost.words.as_deref().or_else(|| self.asked_text(&lost.submission));
        let first = first.map(|words| (lost.submission.clone(), words.to_owned()));
        let others = self.queued.iter().filter(|it| it.is_of_user());
        let others = others.map(|it| (it.submission.clone(), it.raw.clone()));
        first.into_iter().chain(others).filter(|(_, words)| !words.trim().is_empty()).collect()
    }

    /// The gateway has the message, and calls it `id`.
    pub fn accepted(&mut self, submission: &SubmissionId, id: &AdmissionId) -> Vec<Change> {
        if let Some(index) = self.queued.iter().position(|it| it.submission == *submission) {
            if self.has_moved(id) {
                self.queued.remove(index);
                return Vec::new();
            }
            self.queued[index].id = Some(id.clone());
            if self.turn.as_ref() == Some(id)
                && let Some(queued) = self.queued.remove(index)
            {
                // Its turn has started already, and nobody could tell that it was this one's.
                self.is_stale = true;
                let change = self.insert(self.reply_place(), queued.item);
                self.quote_newest(submission);
                if let Some(begun) = &mut self.begun {
                    (begun.last, begun.is_shown) = (Some(self.next_key), true);
                }
                return vec![change];
            }
        } else if let Some((sending, _)) = self.sending.as_mut().filter(|it| it.0.submission == *submission) {
            sending.id = Some(id.clone());
        }
        Vec::new()
    }

    /// Takes a message out of the queue that will never run on its own.
    pub fn cancelled(&mut self, id: &AdmissionId) -> Vec<Change> {
        if self.edited_was_cancelled(id) {
            return Vec::new();
        }
        let pushed = self.queued.iter().position(|it| it.is_pushed && it.id.as_ref() == Some(id));
        if let Some(message) = pushed.and_then(|index| self.queued.remove(index)) {
            // The turn read it, and has ended.
            self.is_stale = true;
            return self.take(&[message]).into_iter().collect();
        }
        self.queued.retain(|it| it.id.as_ref() != Some(id));
        if self.phase == Phase::Sending
            && self.sending.as_ref().is_some_and(|it| it.0.id.as_ref() == Some(id))
        {
            self.finish(ToolState::Stopped);
            return vec![self.push(Item::Notice("Cancelled".into()))];
        }
        Vec::new()
    }

    /// A message starts the next turn as soon as this one ends.
    pub fn has_next(&self) -> bool {
        self.queued.iter().any(|it| !it.is_pushed) && !self.is_paused
    }

    /// The only message that can be pushed, so that none is read before an earlier one: the first that the turn doesn't
    /// have, nor gets right now, as those `pushing` do.
    pub fn top(&self, pushing: &HashSet<AdmissionId>) -> Option<&Queued> {
        let is_pushing = |it: &Queued| it.id.as_ref().is_some_and(|id| pushing.contains(id));
        self.queued.iter().find(|it| !it.is_pushed && !is_pushing(it))
    }

    /// The only message that the user can begin to change, since Hermes puts it at the end. One that is still on its
    /// way to Hermes is behind the others.
    pub fn last(&self) -> Option<&Queued> {
        self.queued.back().filter(|it| !it.is_pushed)
    }

    /// Remembers which messages that were pushed are in the stored rows of the last turn, and shows only those there.
    pub(super) fn read_stored(&mut self, rows: &[Value]) {
        self.stored.clear();
        for row in rows.iter().filter(|row| string(row, "role") == "user") {
            match string(row, "display_kind") {
                "steer" => self.stored.push(format!("\n{}\n", text_of(row))),
                "hidden" => {}
                _ => self.stored.clear(),
            }
        }
        // The entries are gone, so the rows alone say what the turn has read.
        for taken in std::mem::take(&mut self.taken).into_iter().rev() {
            self.queued.push_front(taken.message);
        }
        for message in std::mem::take(&mut self.queued) {
            if message.is_pushed && self.is_stored(&message) {
                self.taken.push(Taken { message, entry: None });
            } else {
                self.queued.push_back(message);
            }
        }
    }

    /// Whether the stored rows have a message that was pushed. Each place there is for one message only. Hermes stores
    /// those as one that it read at the same time.
    fn is_stored(&mut self, message: &Queued) -> bool {
        let words = format!("\n{}\n", message.text().trim());
        let Some(row) = self.stored.iter_mut().find(|it| it.contains(&words)) else { return false };
        *row = row.replacen(&words, "\n", 1);
        true
    }

    /// Hermes says nothing when it reads what was pushed. But it does so once its tools have ended, and before it
    /// writes again.
    pub(super) fn take_due(&mut self, event: &Event) -> Vec<Change> {
        let is_running =
            |entry: &Entry| matches!(&entry.item, Item::Tool(tool) if tool.state == ToolState::Running);
        match event.kind.as_str() {
            "tool.complete" => {
                self.queued.iter_mut().filter(|it| it.is_pushed).for_each(|it| it.is_due = true);
                Vec::new()
            }
            "message.delta"
            | "message.interim"
            | "reasoning.delta"
            | "reasoning.available"
            | "tool.generating"
                if self.queued.iter().any(|it| it.is_due) && !self.entries.iter().any(is_running) =>
            {
                let (due, others) =
                    std::mem::take(&mut self.queued).into_iter().partition::<Vec<_>, _>(|it| it.is_due);
                self.queued = others.into();
                let change = self.take(&due);
                let entry = Some(self.next_key);
                self.taken.extend(due.into_iter().map(|message| Taken { message, entry }));
                change.into_iter().collect()
            }
            _ => Vec::new(),
        }
    }

    /// Shows messages that the turn read at the same time, where Hermes stores them: as one, after its last tool.
    fn take(&mut self, messages: &[Queued]) -> Option<Change> {
        if messages.is_empty() {
            return None;
        }
        // Without the message, the turn can't be tried again.
        self.is_question = false;
        let text = messages.iter().map(|it| it.text().trim()).collect::<Vec<_>>().join("\n");
        let is_before = |entry: &Entry| matches!(entry.item, Item::Tool(_) | Item::User(_) | Item::Said(_));
        let place = self.entries.iter().rposition(is_before).map_or(self.entries.len(), |index| index + 1);
        Some(self.insert(place, Item::User(text)))
    }

    /// Takes a message out of the chat that the turn didn't read after all, and returns it.
    pub(super) fn give_back(&mut self, id: &AdmissionId, changes: &mut Vec<Change>) -> Option<Queued> {
        let index = self.taken.iter().position(|it| it.message.id.as_ref() == Some(id))?;
        let Taken { mut message, entry } = self.taken.remove(index);
        (message.is_pushed, message.is_due) = (false, false);
        let place = entry.and_then(|key| self.entries.iter().position(|it| it.key == key));
        if let Some(place) = place {
            let others = self.taken.iter().filter(|it| it.entry == entry);
            let texts = others.map(|it| it.message.text().trim()).collect::<Vec<_>>();
            if texts.is_empty() {
                changes.push(self.remove(place));
            } else {
                self.entries[place].item = Item::User(texts.join("\n"));
                changes.push(Change::Updated(place));
            }
        }
        Some(message)
    }

    /// Takes over the gateway's queue, if `state` has it.
    pub(super) fn follow_queue(&mut self, state: &Value, waits_for_start: bool) -> Vec<Change> {
        let mut changes = Vec::new();
        let Some(rows) = state["pending"].as_array() else { return changes };
        let rows = &*self.without_replaced(rows);
        self.has_queue = true;
        self.follow_edited(rows);
        let mut started = rows.iter().filter(|row| string(row, "status") == "started" && !is_pushed(row));
        let is_run = |row: &Value| goal::is_run(string(row, "input_id"));
        self.is_run = started.next().is_some_and(is_run) && started.all(is_run);
        self.is_paused = state["queue_held"].as_bool().unwrap_or(false);
        let before = self.lost.take();
        self.lost = rows.iter().find(|row| string(row, "status") == "unknown").map(Lost::parse);
        if let (Some(lost), Some(before)) = (&mut self.lost, before)
            && lost.id == before.id
            && !lost.is_held
        {
            lost.error = before.error;
        }
        if self.lost.is_some() {
            self.doubt_last(None);
        }
        let mut known = std::mem::take(&mut self.queued);
        for row in rows.iter().filter(|row| !is_pushed(row)) {
            known.extend(self.give_back(&AdmissionId::new(string(row, "admission_id")), &mut changes));
        }
        self.taken
            .retain(|it| rows.iter().any(|row| row["admission_id"].as_str() == it.message.id.as_deref()));
        // Hermes can answer several messages in one turn, whose start names only the first. The others are
        // among the stored rows.
        let has_started = |it: &Queued| {
            rows.iter()
                .any(|row| string(row, "input_id") == &*it.submission && string(row, "status") == "started")
        };
        self.is_stale |= known.iter().any(has_started);
        // Hermes can say that it took a message right before it starts the turn. Until then, the message waits here.
        let is_early = |row: &Value| {
            waits_for_start
                && string(row, "status") == "started"
                && !is_pushed(row)
                && known.iter().any(|it| &*it.submission == string(row, "input_id"))
        };
        let is_waiting = |row: &&Value| string(row, "status") == "queued" || is_pushed(row) || is_early(row);
        for row in rows.iter().filter(is_waiting) {
            // This can be from before the start of the turn that answers it.
            if self.phase == Phase::Working && self.has_asked(&SubmissionId::new(string(row, "input_id"))) {
                continue;
            }
            let mut queued = Queued::parse(row);
            if self.taken.iter().any(|it| it.message.id == queued.id) {
                continue;
            }
            if let Some((sending, _)) =
                self.sending.as_mut().filter(|it| it.0.submission == queued.submission)
            {
                sending.id = queued.id;
                continue;
            }
            // What the user sent here also names its files.
            if let Some(own) = known.iter().find(|it| it.submission == queued.submission) {
                queued.item = own.item.clone();
                queued.is_due = own.is_due && queued.is_pushed;
            }
            if queued.is_pushed && self.is_stored(&queued) {
                self.taken.push(Taken { message: queued, entry: None });
                continue;
            }
            self.queued.push_back(queued);
        }
        let is_known = |it: &Queued| rows.iter().any(|row| string(row, "input_id") == &*it.submission);
        let (read, others) =
            known.into_iter().filter(|it| !is_known(it)).partition::<Vec<_>, _>(|it| it.is_pushed);
        self.queued.extend(others.into_iter().filter(|it| !it.is_listed));
        // The turn has ended and read them, and nobody could tell when.
        self.is_stale |= !read.is_empty();
        changes.extend(self.take(&read));
        changes
    }

    /// The user has seen that this turn is lost, so what waits can run.
    pub fn dismissed(&mut self, id: &AdmissionId) {
        self.lost.take_if(|it| it.id == *id);
    }

    /// The gateway didn't let the user dismiss this turn.
    pub fn dismiss_failed(&mut self, id: &AdmissionId, error: String) {
        if let Some(lost) = self.lost.as_mut().filter(|it| it.id == *id && !it.is_held) {
            lost.error = Some(error);
        }
    }

    /// Takes back a message that the gateway didn't accept.
    pub fn send_failed(&mut self, submission: &SubmissionId, error: String) -> Vec<Change> {
        if self.is_elsewhere(submission) {
            return Vec::new();
        }
        if let Some(index) = self.queued.iter().rposition(|it| it.submission == *submission) {
            self.queued.remove(index);
        } else if self.phase == Phase::Sending {
            self.sending = None;
            self.phase = Phase::Idle;
            self.started_at = None;
        }
        vec![self.push(Item::Error(error))]
    }
}

/// Whether a message of the queue was handed to the running turn. It goes back if the turn doesn't read it.
pub(super) fn is_pushed(row: &Value) -> bool {
    row["steering"] == true
}

/// Whether Hermes would read files for a message, which it only does at the start of a turn.
fn has_files(text: &str) -> bool {
    !refs::split_message(text).0.is_empty() || refs::names_files(text)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::quote::Quote;
    use crate::transcript::tests::{
        assistant, delta, event, follow, info, items, queue, running, sending, starts, stops_at_limit,
        turn_ends, waiting, working,
    };
    use serde_json::json;

    #[test]
    fn queued_messages_come_after_the_turn() {
        let mut chat = Transcript::default();
        chat.send(&"one".into(), "one".into(), 1.);
        chat.apply(&event("message.start", json!({})));
        assert_eq!(chat.send(&"two".into(), "two".into(), 2.), []);
        chat.apply(&event("message.complete", json!({"text": "1", "status": "complete"})));
        assert_eq!(items(&chat).len(), 2);
        chat.apply(&event("message.start", json!({})));
        assert_eq!(items(&chat)[2], Item::User("two".into()));
        assert!(chat.queued.is_empty() && !chat.is_stale);
        chat.apply(&event("message.complete", json!({"text": "2", "status": "complete"})));
        // Nobody here sent this one.
        chat.apply(&event("message.start", json!({})));
        assert!(chat.is_stale);
    }

    fn quote_of_row(row: i64) -> Quote {
        let quote = json!({"author": "assistant", "excerpt": "Hello.", "message_id": "m", "row_id": row});
        Quote::parse(&quote).unwrap()
    }

    fn quotes(chat: &Transcript) -> Vec<Option<Quote>> {
        chat.entries().iter().map(|entry| entry.quote.clone()).collect()
    }

    /// A quote stays with its message, whether that is sent at once, waits here or waits in the queue of Hermes.
    #[test]
    fn a_message_keeps_what_it_answers() {
        let (one, two) = (quote_of_row(1), quote_of_row(2));
        let mut chat = Transcript::default();
        chat.set_quote(&"one".into(), Some(one.clone()));
        chat.send(&"one".into(), "one".into(), 1.);
        assert_eq!(quotes(&chat), [Some(one.clone())]);
        chat.apply(&event(
            "message.start",
            json!({"user_submission_id": "one", "user_prompt_deferred": true}),
        ));
        chat.set_quote(&"two".into(), Some(two.clone()));
        chat.send(&"two".into(), "two".into(), 2.);
        let mut row = waiting("two", "queued");
        row["controls"] = json!(["replace"]);
        chat.apply(&event("session.info", json!({"running": true, "pending": [row]})));
        assert_eq!(chat.quote_of(&"two".into()), Some(&two));
        let stored = json!({"user_row_id": 5, "final_assistant_row_id": 6});
        let end = json!({"text": "1", "status": "complete", "persisted_turn": stored});
        chat.apply(&event("message.complete", end));
        // The rows of the turn are known without reading the chat again.
        assert_eq!(chat.entries().iter().map(|it| it.row).collect::<Vec<_>>(), [Some(5), Some(6)]);
        let start = json!({"user_submission_id": "two", "user_prompt_deferred": true});
        chat.apply(&Event { message: Some("id-two".into()), ..event("message.start", start) });
        assert_eq!(quotes(&chat), [Some(one), None, Some(two)]);
        assert!(!chat.is_stale);
        // It was taken away.
        chat.set_quote(&"two".into(), None);
        assert_eq!(chat.quote_of(&"two".into()), None);
    }

    /// The queue doesn't tell what a message of another app answers. So the rows have to be read.
    #[test]
    fn asks_for_the_quote_of_another_app() {
        for (controls, is_quoted) in [(json!(["replace"]), true), (json!(["steer", "replace"]), false)] {
            let mut chat = Transcript::default();
            let mut row = waiting("other", "queued");
            row["controls"] = controls;
            chat.apply(&event("session.info", json!({"running": true, "pending": [row]})));
            let start = event("message.start", json!({}));
            chat.apply(&Event { message: Some("id-other".into()), ..start });
            assert_eq!(chat.is_stale, is_quoted);
        }
    }

    #[test]
    fn follows_the_queue_of_the_gateway() {
        let mut chat = working();
        chat.send(&"two".into(), "@file:a two".into(), 2.);
        assert_eq!(queue(&chat), [("@file:a two", None)]);
        // Another app was faster, and the gateway doesn't have ours yet.
        chat.apply(&event("session.info", json!({"running": true, "pending": [waiting("other", "queued")]})));
        assert_eq!(queue(&chat), [("other", Some("id-other")), ("@file:a two", None)]);
        let pending =
            json!([waiting("one", "started"), waiting("other", "queued"), waiting("two", "queued")]);
        chat.apply(&event("session.info", json!({"running": true, "pending": pending, "queue_held": true})));
        assert_eq!(queue(&chat), [("other", Some("id-other")), ("@file:a two", Some("id-two"))]);
        assert!(chat.is_paused && !chat.has_next());
        // News about something else leaves it as it is.
        chat.apply(&event("session.info", json!({"running": true})));
        assert_eq!(chat.queued.len(), 2);
        chat.apply(&event("session.info", json!({"running": true, "pending": []})));
        assert!(chat.queued.is_empty() && !chat.is_paused);
    }

    #[test]
    fn a_cancelled_message_does_not_end_the_turn() {
        let mut chat = working();
        chat.send(&"two".into(), "two".into(), 2.);
        chat.accepted(&"two".into(), &"id-two".into());
        chat.send(&"three".into(), "three".into(), 2.);
        let end = json!({"text": "", "admission_id": "id-two", "outcome": "cancelled"});
        chat.apply(&Event { generation: None, ..event("message.complete", end) });
        assert_eq!((chat.phase, queue(&chat)), (Phase::Working, vec![("three", None)]));
        // The message that is sent right now can be cancelled too.
        let mut chat = Transcript::default();
        chat.send(&"one".into(), "one".into(), 1.);
        chat.apply(&event("session.info", json!({"pending": [waiting("one", "queued")]})));
        assert!(chat.queued.is_empty());
        chat.accepted(&"one".into(), &"id-one".into());
        chat.cancelled(&"id-one".into());
        assert_eq!((chat.phase, items(&chat).len()), (Phase::Idle, 2));
    }

    #[test]
    fn the_message_that_starts_leaves_the_queue() {
        let mut chat = working();
        let mut wake = waiting("wake", "queued");
        wake["automation"] = true.into();
        let pending = json!([waiting("two", "queued"), wake]);
        chat.apply(&event("session.info", json!({"running": true, "pending": pending})));
        chat.apply(&event("message.complete", json!({"text": "1", "status": "complete"})));
        assert!(chat.has_next());
        let start = |id: &str| Event { message: Some(id.into()), ..event("message.start", json!({})) };
        chat.apply(&start("id-wake"));
        assert_eq!((items(&chat).pop(), queue(&chat).len()), (Some(news("wake")), 1));
        chat.apply(&event("message.complete", json!({"text": "", "status": "complete"})));
        chat.apply(&start("id-two"));
        assert_eq!((items(&chat).pop(), queue(&chat).len()), (Some(Item::User("two".into())), 0));
    }

    /// A message that Hermes can take into the running turn, or that it was handed to.
    fn pushable(name: &str, is_pushed: bool) -> Value {
        let mut row = waiting(name, if is_pushed { "started" } else { "queued" });
        row["controls"] = if is_pushed { json!([]) } else { json!(["steer", "replace"]) };
        row["steering"] = is_pushed.into();
        row
    }

    /// A tool runs, and the messages with these names are handed to the turn meanwhile.
    fn pushing(names: &[&str]) -> Transcript {
        let mut chat = working();
        chat.apply(&event("tool.start", json!({"tool_id": "a", "name": "x"})));
        let rows = |is_pushed| {
            let rows = names.iter().map(|name| pushable(name, is_pushed));
            running([vec![waiting("one", "started")], rows.collect()].concat().into())
        };
        chat.apply(&rows(false));
        assert!(chat.queued.iter().all(|it| it.can_push && !it.is_pushed));
        assert_eq!(chat.apply(&rows(true)), []);
        assert!(chat.queued.iter().all(|it| !it.can_push && it.is_pushed));
        assert_eq!(chat.queued.len(), names.len());
        chat
    }

    fn tool_ends(id: &str) -> Event {
        event("tool.complete", json!({"tool_id": id, "name": "x"}))
    }

    /// What Hermes says of a message that was in its queue and had no turn.
    fn settles(name: &str, outcome: &str) -> Event {
        let end = json!({"text": "", "admission_id": format!("id-{name}"), "outcome": outcome});
        Event { generation: None, ..event("message.complete", end) }
    }

    /// How often the user sees these words, in the chat and in the queue.
    fn places(chat: &Transcript, words: &str) -> (usize, usize) {
        let has = |text: &str| text.lines().any(|line| line == words);
        let shown = chat.entries().iter().filter(|it| matches!(&it.item, Item::User(text) if has(text)));
        (shown.count(), chat.queued.iter().filter(|it| has(it.text())).count())
    }

    /// The rows of a turn that read `text` after its first tool.
    fn steered(text: &str) -> Vec<Value> {
        vec![
            json!({"role": "user", "text": "one", "row_id": 1}),
            json!({"role": "tool", "name": "x", "tool_call_id": "a", "content": "", "row_id": 3}),
            json!({"role": "user", "text": text, "row_id": 4, "display_kind": "steer"}),
            json!({"role": "assistant", "text": "Done", "row_id": 5}),
        ]
    }

    #[test]
    fn a_pushed_message_joins_the_turn_after_its_tools() {
        let mut chat = pushing(&["two", "three"]);
        chat.apply(&event("tool.start", json!({"tool_id": "b", "name": "x"})));
        chat.apply(&tool_ends("a"));
        // Hermes reads it only when all of its tools have ended.
        chat.apply(&event("tool.generating", json!({"name": "x"})));
        assert_eq!((places(&chat, "two"), places(&chat, "three")), ((0, 1), (0, 1)));
        chat.apply(&tool_ends("b"));
        assert_eq!(places(&chat, "two"), (0, 1));
        follow(&mut chat, &[delta(1, 0, "Do"), delta(1, 2, "ne")]);
        let shown = items(&chat);
        assert_eq!((places(&chat, "two"), places(&chat, "three")), ((1, 0), (1, 0)));
        assert_eq!(shown[shown.len() - 2..], [Item::User("two\nthree".into()), assistant("Done")]);
        // It is still listed until the turn ends, and then no more.
        let listed = json!([waiting("one", "started"), pushable("two", true), pushable("three", true)]);
        follow(&mut chat, &[running(listed), turn_ends()]);
        assert!(chat.is_stale && !chat.has_next());
        let end = event("session.info", json!({"running": false, "pending": []}));
        follow(&mut chat, &[end.clone(), settles("two", "steered"), settles("three", "steered"), end]);
        assert_eq!(items(&chat), shown);
    }

    #[test]
    fn a_pushed_message_is_where_it_is_stored() {
        let mut chat = pushing(&["two", "three"]);
        chat.apply(&tool_ends("a"));
        chat.apply(&delta(1, 0, "Done"));
        chat.apply(&turn_ends());
        let live = items(&chat);
        let mut stored = Transcript::default();
        stored.replace(&steered("two\nthree"));
        let words = |items: Vec<Item>| {
            let is_tool = |item: &Item| matches!(item, Item::Tool(_));
            items.into_iter().map(|it| (!is_tool(&it)).then_some(it)).collect::<Vec<_>>()
        };
        assert_eq!(words(live), words(items(&stored)));
    }

    /// Without a word of Hermes between the tools and its end, the app only learns at the end that it was read.
    #[test]
    fn a_pushed_message_that_nobody_saw_joining() {
        for outcome in ["steered", "cancelled"] {
            // Hermes says it with the queue and with the message, and either of them can come first.
            let info = event("session.info", json!({"running": false, "pending": []}));
            for order in [[info.clone(), settles("two", outcome)], [settles("two", outcome), info]] {
                let mut chat = pushing(&["two"]);
                follow(&mut chat, &[tool_ends("a"), turn_ends()]);
                assert_eq!((places(&chat, "two"), chat.has_next()), ((0, 1), false));
                follow(&mut chat, &order);
                assert_eq!(places(&chat, "two"), (1, 0));
                assert_eq!(items(&chat)[2..], [Item::User("two".into()), assistant("Done")]);
                assert!(chat.is_stale);
                // The rows are read after that.
                chat.replace(&steered("two"));
                assert_eq!(places(&chat, "two"), (1, 0));
            }
        }
    }

    /// The rows can be read while Hermes still lists the message as pushed.
    #[test]
    fn a_pushed_message_is_not_shown_twice_when_the_chat_is_read() {
        let listed = json!({"running": false, "pending": [pushable("two", true)]});
        let gone = event("session.info", json!({"running": false, "pending": []}));
        for is_seen in [false, true] {
            let mut chat = pushing(&["two"]);
            chat.apply(&tool_ends("a"));
            if is_seen {
                chat.apply(&delta(1, 0, "Done"));
            }
            chat.apply(&turn_ends());
            chat.replace(&steered("two"));
            assert_eq!(places(&chat, "two"), (1, 0));
            chat.join(&listed, &[], None);
            assert_eq!(places(&chat, "two"), (1, 0));
            follow(&mut chat, &[gone.clone(), settles("two", "steered")]);
            assert_eq!((places(&chat, "two"), chat.entries().len()), ((1, 0), 4));
        }
        // The app was started meanwhile. The same words can also wait once more.
        let mut chat = Transcript::default();
        chat.replace(&steered("two\nand more"));
        let mut again = pushable("again", true);
        again["text"] = "two".into();
        let running =
            json!({"running": true, "pending": [waiting("one", "started"), pushable("two", true), again]});
        chat.join(&running, &[], None);
        assert_eq!(places(&chat, "two"), (1, 1));
        // It has the words of an earlier turn, and wasn't read in this one.
        let mut chat = Transcript::default();
        let next = json!({"role": "user", "text": "one", "row_id": 6});
        chat.replace(&[steered("two"), vec![next]].concat());
        chat.join(&running, &[], None);
        assert_eq!(places(&chat, "two"), (1, 2));
    }

    #[test]
    fn a_pushed_message_that_was_not_read_goes_back() {
        let back =
            running(json!([waiting("one", "started"), pushable("zero", false), pushable("two", false)]));
        // The turn wrote its answer without another tool.
        let mut chat = pushing(&["two"]);
        follow(&mut chat, &[turn_ends(), back.clone()]);
        assert_eq!(queue(&chat), [("zero", Some("id-zero")), ("two", Some("id-two"))]);
        assert!(chat.queued.iter().all(|it| it.can_push && !it.is_pushed) && chat.has_next());
        // Here, the app took it for read.
        let mut chat = pushing(&["two"]);
        follow(&mut chat, &[tool_ends("a"), delta(1, 0, "Do")]);
        assert_eq!(places(&chat, "two"), (1, 0));
        follow(&mut chat, &[back, delta(1, 2, "ne")]);
        assert_eq!((places(&chat, "two"), items(&chat).pop()), ((0, 1), Some(assistant("Done"))));
        follow(&mut chat, &[turn_ends()]);
        // Its own turn starts at once.
        chat.queued.pop_front();
        follow(&mut chat, &[starts("id-two", "")]);
        assert_eq!((places(&chat, "two"), items(&chat).pop()), ((1, 0), Some(Item::User("two".into()))));
        // The same, but its start is the first that the app hears of it.
        let mut chat = pushing(&["two"]);
        follow(&mut chat, &[tool_ends("a"), delta(1, 0, "Done"), turn_ends(), starts("id-two", "")]);
        assert_eq!((places(&chat, "two"), items(&chat).pop()), ((1, 0), Some(Item::User("two".into()))));
    }

    #[test]
    fn only_what_loses_nothing_can_be_pushed() {
        let parse = |change: &dyn Fn(&mut Value)| {
            let mut row = pushable("two", false);
            change(&mut row);
            Queued::parse(&row).can_push
        };
        assert!(parse(&|_| {}));
        assert!(!parse(&|row| row["text"] = "@file:/srv/a.txt\ntwo".into()));
        assert!(!parse(&|row| row["text"] = "compare @file:src/a.rs with this".into()));
        assert!(!parse(&|row| row["text"] = "look into @folder:docs/".into()));
        assert!(!parse(&|row| row["controls"] = json!(["replace"])));
        // An older Hermes doesn't say it.
        assert!(!parse(&|row| row["controls"] = Value::Null));
    }

    #[test]
    fn only_the_top_message_can_be_pushed_and_only_the_last_one_changed() {
        let mut chat = working();
        let rows = |rows: Vec<Value>| running([vec![waiting("one", "started")], rows].concat().into());
        let names = |chat: &Transcript, pushing: &[&str]| {
            let pushing = pushing.iter().map(|it| AdmissionId::new(format!("id-{it}"))).collect();
            let name = |it: Option<&Queued>| it.map(|it| it.text().to_owned()).unwrap_or_default();
            (name(chat.top(&pushing)), name(chat.last()))
        };
        let are = |top: &str, last: &str| (top.to_owned(), last.to_owned());
        chat.apply(&rows(["a", "b", "c"].map(|it| pushable(it, false)).into()));
        assert_eq!(names(&chat, &[]), are("a", "c"));
        // The app has asked for the first one, and then Hermes has it.
        assert_eq!(names(&chat, &["a"]), are("b", "c"));
        chat.apply(&rows(vec![pushable("a", true), pushable("b", false), pushable("c", false)]));
        assert_eq!(names(&chat, &[]), are("b", "c"));
        assert_eq!(names(&chat, &["b", "c"]), are("", "c"));
        // One that can't be pushed keeps the others from it.
        let mut file = pushable("b", false);
        file["text"] = "@file:/srv/a.txt".into();
        chat.apply(&rows(vec![file, pushable("c", false)]));
        assert!(!chat.top(&HashSet::new()).unwrap().can_push);
        // One that Hermes doesn't have yet is behind, and can't be changed.
        chat.send(&"app-d".into(), "d".into(), 2.);
        assert_eq!(names(&chat, &[]).1, "d");
        assert!(!chat.last().unwrap().has_controls);
        chat.apply(&rows(vec![pushable("c", true)]));
        chat.queued.retain(|it| it.is_pushed);
        assert_eq!(names(&chat, &[]), are("", ""));
    }

    #[test]
    fn says_why_a_message_cannot_be_pushed_or_changed() {
        let why = |change: &dyn Fn(&mut Value)| {
            let mut row = pushable("two", false);
            change(&mut row);
            let it = Queued::parse(&row);
            assert_eq!(
                (it.can_push, it.can_replace),
                (it.why_not_pushed().is_none(), it.why_not_changed().is_none())
            );
            let has = |why: Option<&'static str>, word: &str| why.is_some_and(|it| it.contains(word));
            move |push: &str, edit: &str| {
                let is = |why: Option<&'static str>, word: &str| {
                    if word.is_empty() { why.is_none() } else { has(why, word) }
                };
                is(it.why_not_pushed(), push) && is(it.why_not_changed(), edit)
            }
        };
        let only_replace = |row: &mut Value| row["controls"] = json!(["replace"]);
        assert!(why(&|_| {})("", ""));
        assert!(why(&|row| row["text"] = "@file:/srv/a.txt\ntwo".into())("names of its files", ""));
        assert!(why(&|row| row["text"] = "read @file:a.txt first".into())("names of its files", ""));
        assert!(why(&only_replace)("quote", ""));
        let command = |text: &'static str| {
            why(&move |row| {
                only_replace(row);
                row["text"] = text.into();
            })
        };
        assert!(command("/compact now")("command", "") && command("/srv/a.txt is wrong")("quote", ""));
        let none = |row: &mut Value| row["controls"] = json!([]);
        assert!(why(&none)("its own turn", "can't change"));
        let picture = |row: &mut Value| (none(row), row["text"] = "@image:/srv/a.png\ntwo".into()).1;
        assert!(why(&picture)("names of its files", "picture"));
        let automation = |row: &mut Value| (none(row), row["automation"] = true.into()).1;
        assert!(why(&automation)("Only your own", "Only your own"));
        // An older Hermes offers nothing, and one that has started has nothing to offer.
        let has = |controls: Value, status: &str| {
            let mut row = waiting("two", status);
            row["controls"] = controls;
            Queued::parse(&row).has_controls
        };
        assert!(has(json!([]), "queued") && !has(Value::Null, "queued") && !has(json!([]), "started"));
    }

    /// Hermes would forget the pushed message together with the one that is sent again.
    #[test]
    fn a_failed_turn_with_a_pushed_message_is_not_tried_again() {
        for is_seen in [false, true] {
            let mut chat = pushing(&["two"]);
            chat.apply(&tool_ends("a"));
            if is_seen {
                chat.apply(&delta(1, 0, "Do"));
            }
            chat.apply(&stops_at_limit(9));
            let turn = &chat.open_failure().unwrap().1.turn;
            assert!(!turn.is_question && turn.has_worked);
        }
    }

    #[test]
    fn a_message_that_waits_can_be_refused_or_cancelled() {
        let mut chat = sending();
        chat.apply(&starts("id-wake", "Finished"));
        chat.send_failed(&"one".into(), "No".into());
        let failed = [Item::Notice("Finished".into()), Item::Error("No".into())];
        assert_eq!((chat.phase, items(&chat), chat.queued.len()), (Phase::Working, failed.to_vec(), 0));
        let mut chat = sending();
        chat.apply(&starts("id-wake", "Finished"));
        chat.accepted(&"one".into(), &"id-one".into());
        chat.cancelled(&"id-one".into());
        assert_eq!((chat.phase, items(&chat).len(), chat.queued.len()), (Phase::Working, 1, 0));
    }

    /// A turn that the gateway lost.
    fn lost(name: &str, generation: Option<u64>) -> Value {
        let mut row = waiting(name, "unknown");
        row["execution_generation"] = generation.into();
        row
    }

    #[test]
    fn follows_a_lost_turn() {
        let mut chat = Transcript::default();
        let pending = json!([waiting("old", "terminal"), lost("one", Some(3)), lost("two", Some(4))]);
        chat.join(&json!({"execution_generation": 9, "pending": pending}), &[], None);
        // It has the turn's own generation, and not the one of the chat.
        let one = Lost {
            id: "id-one".into(),
            generation: Some(3),
            is_held: false,
            error: None,
            submission: "one".into(),
            words: Some("one".into()),
            is_automatic: false,
        };
        assert_eq!((chat.generation, chat.lost.as_ref()), (Some(9), Some(&one)));
        assert!(chat.queued.is_empty());
        // News about something else leaves it as it is.
        chat.apply(&event("session.info", json!({"running": false})));
        assert_eq!(chat.lost, Some(one));
        chat.apply(&info(json!([lost("two", Some(4))])));
        assert_eq!(chat.lost.as_ref().unwrap().generation, Some(4));
        // The answer about the first one comes late.
        chat.dismissed(&"id-one".into());
        assert!(chat.lost.is_some());
        chat.dismissed(&"id-two".into());
        assert_eq!(chat.lost, None);
        chat.apply(&info(json!([lost("three", Some(5))])));
        assert!(chat.lost.is_some());
        chat.apply(&info(json!([])));
        assert_eq!(chat.lost, None);
        // A snapshot without a queue has no lost turn either.
        chat.apply(&info(json!([lost("four", Some(6))])));
        chat.join(&json!({"running": false}), &[], None);
        assert_eq!(chat.lost, None);
    }

    #[test]
    fn knows_whose_words_a_lost_turn_had() {
        let lost = |input: &str, text: Value, automation: bool| {
            let mut row = lost("one", Some(3));
            (row["input_id"], row["text"], row["automation"]) = (input.into(), text, automation.into());
            let mut chat = Transcript::default();
            chat.apply(&info(json!([row])));
            let lost = chat.lost.unwrap();
            (lost.words, lost.is_automatic)
        };
        assert_eq!(lost("a", "Clay, please.\n".into(), false), (Some("Clay, please.".into()), false));
        assert_eq!(lost("a", Value::Null, false), (None, false));
        // What Hermes says to a worker or to itself isn't from the user.
        assert_eq!(lost("kanban:t_1:2", "work kanban task t_1".into(), false), (None, true));
        assert_eq!(lost("a", "[kanban] Task t_1 completed.".into(), true), (None, true));
        assert_eq!(lost("[\"loop-tick\",1]", "Look again".into(), false), (None, true));
    }

    #[test]
    fn keeps_all_that_nobody_read_in_its_order() {
        let unread = |chat: &Transcript| {
            let words = chat.unread().into_iter().map(|(id, words)| (id.to_string(), words));
            words.collect::<Vec<_>>()
        };
        let mine = |name: &str| (name.to_owned(), name.to_owned());
        let mut chat = Transcript::default();
        chat.apply(&info(json!([waiting("two", "queued")])));
        assert_eq!(unread(&chat), [], "it only waits");

        let notice =
            json!({"admission_id": "id-k", "input_id": "kanban:t_1:2", "status": "queued", "text": "work"});
        let rows =
            json!([lost("one", Some(3)), waiting("two", "queued"), notice, waiting("three", "queued")]);
        chat.apply(&info(rows));
        assert_eq!(unread(&chat), ["one", "two", "three"].map(mine));

        // Hermes doesn't say the words of the first one.
        let mut bare = lost("one", Some(3));
        bare["text"] = Value::Null;
        let mut chat = Transcript::default();
        chat.apply(&info(json!([bare])));
        assert_eq!(unread(&chat), []);
        // This app knows them if it sent them itself.
        let mut chat = sending();
        chat.apply(&event("message.start", json!({"user_submission_id": "one", "user_text": "one"})));
        chat.apply(&info(json!([bare])));
        assert_eq!(unread(&chat), [mine("one")]);
    }

    #[test]
    fn a_lost_turn_can_be_held() {
        let mut chat = Transcript::default();
        let mut row = lost("one", Some(3));
        row["detached_hold"] = json!({"first_detected_at": 1., "check_deadline_at": 2., "remaining_s": 1.});
        chat.apply(&info(json!([row, waiting("two", "queued")])));
        assert!(chat.lost.as_ref().unwrap().is_held);
        assert_eq!(chat.activity(true).unwrap(), "Waiting");
        chat.apply(&info(json!([lost("one", Some(3)), waiting("two", "queued")])));
        assert!(!chat.lost.as_ref().unwrap().is_held);
        assert_eq!(chat.activity(true).unwrap(), "Waiting for you");
        // Hermes can't be told about a turn without its generation.
        chat.apply(&info(json!([lost("one", None)])));
        assert!(chat.lost.as_ref().unwrap().is_held);
    }

    #[test]
    fn a_message_behind_a_lost_turn_runs_once() {
        let start = Event { message: Some("id-two".into()), ..event("message.start", json!({})) };
        let two = vec![Item::User("two".into())];
        let behind = info(json!([lost("one", Some(3)), waiting("two", "queued")]));
        // The app knows about the lost turn when the user sends the message.
        let mut chat = Transcript::default();
        chat.apply(&info(json!([lost("one", Some(3))])));
        assert_eq!(chat.activity(true), None);
        assert_eq!(chat.send(&"two".into(), "two".into(), 1.), []);
        assert_eq!((chat.phase, chat.activity(true).unwrap().as_str()), (Phase::Idle, "Waiting for you"));
        chat.accepted(&"two".into(), &"id-two".into());
        chat.apply(&behind);
        assert_eq!(queue(&chat), [("two", Some("id-two"))]);
        chat.dismissed(&"id-one".into());
        chat.apply(&info(json!([waiting("two", "queued")])));
        assert_eq!(chat.apply(&start), [Change::Added]);
        assert_eq!((chat.phase, items(&chat), chat.queued.len()), (Phase::Working, two.clone(), 0));
        // It learns of it only later.
        let mut chat = Transcript::default();
        chat.send(&"two".into(), "two".into(), 1.);
        chat.accepted(&"two".into(), &"id-two".into());
        chat.apply(&behind);
        assert_eq!((chat.phase, chat.activity(true).unwrap().as_str()), (Phase::Sending, "Waiting for you"));
        chat.dismissed(&"id-one".into());
        assert_eq!(chat.apply(&start), []);
        assert_eq!((chat.phase, items(&chat), chat.queued.len()), (Phase::Working, two, 0));
    }

    #[test]
    fn messages_that_run_as_one_turn_do_not_vanish() {
        let mut chat = Transcript::default();
        chat.apply(&info(json!([lost("one", Some(3))])));
        for name in ["two", "three"] {
            chat.send(&name.into(), name.into(), 1.);
            chat.accepted(&name.into(), &AdmissionId::new(format!("id-{name}")));
        }
        chat.apply(&info(json!([
            lost("one", Some(3)),
            waiting("two", "queued"),
            waiting("three", "queued")
        ])));
        chat.dismissed(&"id-one".into());
        chat.apply(&info(json!([waiting("two", "queued"), waiting("three", "queued")])));
        chat.apply(&Event { message: Some("id-two".into()), ..event("message.start", json!({})) });
        // The first one is shown already, and is no reason to read the chat again.
        let running = |pending: Value| event("session.info", json!({"running": true, "pending": pending}));
        chat.apply(&running(json!([waiting("two", "started"), waiting("three", "queued")])));
        assert_eq!((chat.is_stale, queue(&chat)), (false, vec![("three", Some("id-three"))]));
        chat.apply(&running(json!([waiting("two", "started"), waiting("three", "started")])));
        // It is there at once, in the same entry, as Hermes stores it.
        assert_eq!((items(&chat), chat.queued.len()), (vec![Item::User("two\n\nthree".into())], 0));
        chat.apply(&event("message.complete", json!({"text": "", "status": "complete"})));
        assert_eq!((chat.phase, chat.is_stale), (Phase::Idle, true));
    }

    #[test]
    fn an_error_belongs_to_one_lost_turn() {
        let error = |chat: &Transcript| chat.lost.as_ref().and_then(|it| it.error.clone());
        let one = json!([lost("one", Some(3))]);
        let mut held = one.clone();
        held[0]["detached_hold"] = json!({"remaining_s": 1.});
        let mut chat = Transcript::default();
        chat.apply(&info(one.clone()));
        chat.dismiss_failed(&"id-one".into(), "No.".into());
        // The chat is read again after an error.
        chat.join(&json!({"pending": one}), &[], None);
        assert_eq!(error(&chat).unwrap(), "No.");
        chat.apply(&info(json!([lost("two", Some(4))])));
        assert_eq!(error(&chat), None);
        chat.dismiss_failed(&"id-one".into(), "No.".into());
        assert_eq!(error(&chat), None);
        // It is over once the turn was held.
        chat.apply(&info(one.clone()));
        chat.dismiss_failed(&"id-one".into(), "No.".into());
        chat.apply(&info(held));
        chat.dismiss_failed(&"id-one".into(), "No.".into());
        assert_eq!(error(&chat), None);
        chat.apply(&info(one));
        assert_eq!(error(&chat), None);
    }
}
