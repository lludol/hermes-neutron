//! What a chat knows of the routines that Hermes changed in it, and of the tasks that it handed out. Hermes sends the
//! answers of its tools, but its stored messages have the calls only.

use super::{Item, Transcript, list, string};
use crate::{
    ids::RoutineId,
    kanban::{Handed, Row},
    routines::saved::{Call, Saved},
};
use serde_json::Value;
use std::collections::{HashMap, HashSet};

/// Goes through stored rows, to know which message each call belongs to.
#[derive(Default)]
pub(super) struct Calls {
    /// The answers that are here already, by the id of the call.
    pub known: HashMap<String, Box<Call>>,
    /// Those of which nothing came.
    pub refused: HashSet<String>,
    pub question: Option<i64>,
}

impl Calls {
    pub fn follow(&mut self, row: &Value) {
        // Hermes finds a turn only by a message of the user.
        let is_message = matches!(string(row, "display_kind"), "" | "skill_invocation" | "content_refused")
            && string(row, "row_kind") != "compaction";
        if string(row, "role") == "user" && is_message {
            self.question = row["row_id"].as_i64().or(self.question);
        }
    }

    pub fn place(&mut self, mut item: Item) -> Item {
        if let Item::Tool(tool) = &mut item
            && tool.call.is_some()
        {
            if let Some(known) = self.known.remove(&tool.id) {
                tool.call = Some(known);
            } else if self.refused.contains(&tool.id) {
                tool.call = None;
            }
        }
        self.ask(&mut item);
        item
    }

    /// Says which message to ask with, if that isn't known yet.
    pub fn ask(&self, item: &mut Item) {
        if let Item::Tool(tool) = item
            && let Some(Call::Unanswered { question: question @ None, .. }) = tool.call.as_deref_mut()
        {
            *question = self.question;
        }
    }
}

impl Transcript {
    pub(super) fn known_calls(&self) -> HashMap<String, Box<Call>> {
        let tools = self.entries.iter().filter_map(|entry| match &entry.item {
            Item::Tool(tool) => Some(tool),
            _ => None,
        });
        let calls = tools.filter_map(|tool| Some((tool.id.clone(), tool.call.clone()?)));
        calls.filter(|(id, call)| !id.is_empty() && !matches!(**call, Call::Unanswered { .. })).collect()
    }

    /// The routines that Hermes changed here, each with the key of its entry.
    pub fn saved_routines(&self) -> impl Iterator<Item = (u64, &Saved)> {
        self.entries.iter().filter_map(|entry| Some((entry.key, entry.item.saved()?)))
    }

    /// What Hermes did in this chat when it made the routine.
    pub fn new_routine(&self, id: &RoutineId) -> Option<&Saved> {
        self.saved_routines().map(|(_, saved)| saved).find(|saved| saved.is_unasked && saved.id == *id)
    }

    /// Takes the answers of calls from stored messages that have them. Returns the keys of the entries that changed.
    pub fn answer_calls(&mut self, messages: &Value) -> Vec<u64> {
        let answers: HashMap<_, _> =
            list(messages).map(|it| (string(it, "tool_call_id"), &it["content"])).collect();
        let mut changed = Vec::new();
        for entry in &mut self.entries {
            if let Item::Tool(tool) = &mut entry.item
                && let Some(Call::Unanswered { name, args, asked, .. }) = tool.call.as_deref()
                && let Some(answer) = answers.get(&*tool.id).filter(|it| !it.is_null())
            {
                let call = Call::parse(name, args, answer).map(Box::new);
                if call.is_none() && asked.is_some() {
                    self.refused.insert(tool.id.to_string());
                }
                tool.call = call;
                changed.push(entry.key);
            }
        }
        let matched = self.match_answers();
        changed.extend(matched.into_iter().map(|index| self.entries[index].key));
        changed
    }
}

impl Item {
    /// What Hermes did to a routine here, once that is known.
    pub fn saved(&self) -> Option<&Saved> {
        match self {
            Self::Tool(tool) => match tool.call.as_deref()? {
                Call::Known(saved) => Some(saved),
                Call::Handed(_) | Call::Asked(_) | Call::Unanswered { .. } => None,
            },
            _ => None,
        }
    }

    /// The task that Hermes handed out here. As long as the answer isn't known, it can still turn out to have failed.
    pub fn handed(&self) -> Option<&Handed> {
        match self {
            Self::Tool(tool) => match tool.call.as_deref()? {
                Call::Handed(task) => Some(task),
                Call::Unanswered { task, .. } => task.as_ref(),
                Call::Known(_) | Call::Asked(_) => None,
            },
            _ => None,
        }
    }

    /// What this says of a task on the kanban board, if it is a row about one.
    pub fn task(&self) -> Option<Row<'_>> {
        match self {
            Self::Task(notice) => Some(notice.row()),
            _ => self.handed().map(Handed::row),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        kanban::tests as kanban,
        routines::saved::tests::{answer, args},
        transcript::tests::event,
    };
    use serde_json::json;

    fn user(row: i64) -> Value {
        json!({"role": "user", "row_id": row, "text": "Watch the prices"})
    }

    /// Hermes stores the call like this, without its answer.
    fn call(id: &str) -> Value {
        json!({"role": "tool", "name": "cronjob_manage", "tool_call_id": id, "args": args("Look")})
    }

    fn messages(id: &str) -> Value {
        let answer = answer("a1", "Bike prices", "Look").to_string();
        json!([{"id": 7, "role": "user", "content": "Watch"}, {"role": "tool", "tool_call_id": id, "content": answer}])
    }

    fn questions(chat: &Transcript) -> Vec<Option<i64>> {
        let calls = chat.entries.iter().filter_map(|entry| match &entry.item {
            Item::Tool(tool) => tool.call.as_deref(),
            _ => None,
        });
        let questions = calls.filter_map(|call| match call {
            Call::Unanswered { question, .. } => Some(*question),
            Call::Known(_) | Call::Handed(_) | Call::Asked(_) => None,
        });
        questions.collect()
    }

    #[test]
    fn a_stored_call_gets_its_answer() {
        let mut chat = Transcript::default();
        let steer = json!({"role": "user", "row_id": 8, "display_kind": "steer", "text": "And helmets"});
        chat.replace(&[user(7), steer, call("t1")]);
        assert_eq!(questions(&chat), [Some(7)]);
        assert!(chat.answer_calls(&messages("other")).is_empty());
        assert_eq!(chat.answer_calls(&messages("t1")).len(), 1);
        assert_eq!(chat.saved_routines().count(), 1);
        assert!(chat.new_routine(&"a1".into()).is_some() && chat.new_routine(&"b2".into()).is_none());
        // It stays when the chat is read again.
        chat.replace(&[user(7), call("t1"), call("t2")]);
        assert_eq!((chat.saved_routines().count(), questions(&chat)), (1, vec![Some(7)]));
    }

    /// The titles of the tasks, and whether Hermes said what it calls them.
    fn tasks(chat: &Transcript) -> Vec<(&str, bool)> {
        let tasks = chat.entries.iter().filter_map(|entry| entry.item.handed());
        tasks.map(|task| (task.row().title, task.row().task.is_some())).collect()
    }

    fn task_call(id: &str, title: &str) -> Value {
        json!({"role": "tool", "name": "kanban_create", "tool_call_id": id, "args": kanban::call(title)})
    }

    #[test]
    fn a_stored_task_is_there_before_its_answer() {
        let mut chat = Transcript::default();
        let rows = [user(7), task_call("t1", "One"), task_call("t2", "Two"), call("t3")];
        chat.replace(&rows);
        assert_eq!(tasks(&chat), [("One", false), ("Two", false)]);
        // One question answers all of them.
        assert_eq!(questions(&chat), [Some(7); 3]);
        let answer = |id: &str, content: Value| json!({"role": "tool", "tool_call_id": id, "content": content.to_string()});
        let failed = json!({"error": "assignee is required"});
        let answers = json!([answer("t1", kanban::created("t_1")), answer("t2", failed)]);
        assert_eq!(chat.answer_calls(&answers).len(), 2);
        assert_eq!((tasks(&chat), questions(&chat)), (vec![("One", true)], vec![Some(7)]));
        assert_eq!(chat.saved_routines().count(), 0);
        // What is known stays when the chat is read again.
        chat.replace(&rows);
        assert_eq!(tasks(&chat), [("One", true), ("Two", false)]);
        // The rest of the app takes it for the step that it was.
        assert!(chat.count_questions() == 1 && !chat.has_failed());
        assert!(chat.entries.iter().skip(1).all(|entry| crate::quote::Quote::of(entry).is_none()));
    }

    #[test]
    fn a_live_task_is_there_once_it_is_handed_out() {
        let mut chat = Transcript::default();
        let mut payload = json!({"tool_id": "t1", "name": "kanban_create", "args": kanban::call("One")});
        chat.apply(&event("tool.start", payload.clone()));
        assert!(tasks(&chat).is_empty());
        payload["result"] = kanban::created("t_1");
        chat.apply(&event("tool.complete", payload.clone()));
        assert_eq!(tasks(&chat), [("One", true)]);
        (payload["tool_id"], payload["is_error"]) = (json!("t2"), json!(true));
        payload["result"] = json!({"error": "no such board"});
        chat.apply(&event("tool.complete", payload));
        assert_eq!(tasks(&chat), [("One", true)]);
    }

    #[test]
    fn a_call_at_the_start_of_a_page_waits_for_its_message() {
        let mut chat = Transcript::default();
        chat.replace(&[call("t2"), user(9), call("t3")]);
        assert_eq!(questions(&chat), [None, Some(9)]);
        chat.prepend(&[user(3), call("t1")]);
        assert_eq!(questions(&chat), [Some(3), Some(3), Some(9)]);
    }

    #[test]
    fn a_live_call_brings_its_answer() {
        let mut chat = Transcript::default();
        let mut payload = json!({"tool_id": "t1", "name": "cronjob_manage", "args": args("Look")});
        chat.apply(&event("tool.start", payload.clone()));
        assert_eq!((chat.saved_routines().count(), questions(&chat).len()), (0, 0));
        payload["result"] = answer("a1", "Bike prices", "Look").to_string().into();
        chat.apply(&event("tool.complete", payload));
        assert!(chat.new_routine(&"a1".into()).is_some());
        // The stored row of the same call.
        chat.replace(&[user(7), call("t1")]);
        assert!(chat.new_routine(&"a1".into()).is_some());
    }
}
