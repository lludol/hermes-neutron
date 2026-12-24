//! The to-do list that Hermes keeps while it works. It knows nothing of the UI or of the connection.
//!
//! Hermes always sends the whole list, so the one that came last is right. Its `revision` says nothing about that:
//! it starts again from a lower number once Hermes has forgotten a message or summed up the chat.
//!
//! It says `todo.updated` only for turns that were begun in an app of its own. For those from a messenger or in a
//! worker, only the result of the tool has the list.

use crate::transcript::{Event, one_line};
use serde_json::Value;
use std::{collections::HashMap, rc::Rc};

/// The names of the tool that keeps the list. Hermes used the second one before, and still takes it.
const TOOLS: [&str; 2] = ["todo_list", "todo"];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    /// Also what Hermes calls by a name that the app doesn't know, since then nobody said that it is done.
    Open,
    Doing,
    Done,
    Cancelled,
}

impl State {
    fn parse(name: &Value) -> Self {
        match name.as_str() {
            Some("in_progress") => Self::Doing,
            Some("completed") => Self::Done,
            Some("cancelled") => Self::Cancelled,
            _ => Self::Open,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Open => "Not started",
            Self::Doing => "In progress",
            Self::Done => "Done",
            Self::Cancelled => "Cancelled",
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Item {
    pub text: String,
    pub state: State,
    /// How many others it is a part of.
    pub depth: usize,
}

/// The whole list, with the parts of an item right below it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Todos {
    items: Rc<[Item]>,
}

impl Todos {
    /// The list of a chat that was just read. `events` are those of its running turn, which can be newer than what
    /// Hermes has stored.
    pub fn read(snapshot: &Value, events: &[Event]) -> Self {
        // Hermes also keeps events of earlier turns, and may have forgotten these turns since.
        let start = events.iter().rposition(|event| event.kind == "message.start").unwrap_or(0);
        let mut todos = Self::parse(&snapshot["todo_state"]).unwrap_or_default();
        for event in &events[start..] {
            todos.follow(event);
        }
        // Nobody saw it when there was something to do.
        if todos.is_over() { Self::default() } else { todos }
    }

    /// Takes an event of the chat, and returns whether the list is another one now.
    pub fn follow(&mut self, event: &Event) -> bool {
        let operation = event.payload["operation"].as_str().unwrap_or_default();
        let new = match event.kind.as_str() {
            "todo.updated" => Self::parse(&event.payload),
            // What a subagent does comes with other names, or in the chat of the subagent.
            "tool.complete" => Self::parse_result(&event.payload),
            // Hermes goes back to the list of before, and doesn't say which one that is.
            "session.updated" if matches!(operation, "rewind" | "reset") => Some(Self::default()),
            "message.start" if self.is_over() => Some(Self::default()),
            _ => None,
        };
        match new.filter(|new| new != self) {
            Some(new) => {
                *self = new;
                true
            }
            None => false,
        }
    }

    /// The list in the result of a tool, if this is the one that keeps it. Hermes cuts a result that is too long, and
    /// then there is none in it.
    fn parse_result(payload: &Value) -> Option<Self> {
        let is_todo = payload["name"].as_str().is_some_and(|name| TOOLS.contains(&name));
        let result = payload["result"].as_str().filter(|_| is_todo)?;
        Self::parse(&serde_json::from_str(result).ok()?)
    }

    /// There is none if this isn't a list at all, or one that was never used, which Hermes gives the revision 0.
    fn parse(value: &Value) -> Option<Self> {
        let rows = value["todos"].as_array()?;
        if rows.is_empty() && value["revision"].as_u64().unwrap_or(0) == 0 {
            return None;
        }
        let rows = rows.iter();
        let rows: Vec<_> = rows.filter_map(|row| Some((row, words(&row["content"])?))).collect();
        let mut places = HashMap::new();
        for (index, (row, _)) in rows.iter().enumerate() {
            places.entry(words(&row["id"])).or_insert(index);
        }
        let mut parts = vec![Vec::new(); rows.len()];
        let mut starts = Vec::new();
        for (index, (row, _)) in rows.iter().enumerate() {
            let parent = words(&row["parent"]).and_then(|parent| places.get(&Some(parent)));
            match parent.filter(|parent| **parent != index) {
                Some(parent) => parts[*parent].push(index),
                None => starts.push(index),
            }
        }
        let mut items = Vec::with_capacity(rows.len());
        let mut is_placed = vec![false; rows.len()];
        // Those that are only parts of each other come last, so that none is lost.
        for start in starts.into_iter().chain(0..rows.len()) {
            let mut next = vec![(start, 0)];
            while let Some((index, depth)) = next.pop() {
                if std::mem::replace(&mut is_placed[index], true) {
                    continue;
                }
                let (row, text) = &rows[index];
                items.push(Item { text: text.clone(), state: State::parse(&row["status"]), depth });
                next.extend(parts[index].iter().rev().map(|part| (*part, depth + 1)));
            }
        }
        Some(Self { items: items.into() })
    }

    pub fn items(&self) -> &Rc<[Item]> {
        &self.items
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    /// Whether nothing is left to do.
    pub fn is_over(&self) -> bool {
        self.items.iter().all(|item| matches!(item.state, State::Done | State::Cancelled))
    }

    /// How many are done, and of how many. What was cancelled is no longer a part of the work.
    pub fn progress(&self) -> (usize, usize) {
        let count = |state| self.items.iter().filter(|item| item.state == state).count();
        (count(State::Done), self.items.len() - count(State::Cancelled))
    }

    /// What Hermes does now, in one line. A part says more than what it belongs to.
    pub fn current(&self) -> Option<String> {
        let doing = self.items.iter().filter(|item| item.state == State::Doing);
        // The first one of the deepest.
        let item = doing.reduce(|best, item| if item.depth > best.depth { item } else { best })?;
        Some(one_line(&item.text))
    }
}

/// Whether the event is only about this, and not about the messages.
pub fn is_ours(event: &Event) -> bool {
    event.kind == "todo.updated"
}

/// A text or a number, unless it is empty.
fn words(value: &Value) -> Option<String> {
    let text = match value {
        Value::String(text) => text.trim().to_owned(),
        Value::Number(number) => number.to_string(),
        _ => return None,
    };
    (!text.is_empty()).then_some(text)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn event(kind: &str, payload: Value) -> Event {
        Event { kind: kind.into(), payload, ..Event::default() }
    }

    fn updated(revision: u64, todos: Value) -> Event {
        event("todo.updated", json!({"todos": todos, "revision": revision}))
    }

    fn one(text: &str, status: &str) -> Value {
        json!([{"id": "1", "content": text, "status": status}])
    }

    fn texts(todos: &Todos) -> Vec<(&str, usize)> {
        todos.items.iter().map(|item| (item.text.as_str(), item.depth)).collect()
    }

    fn list(todos: Value) -> Todos {
        Todos::parse(&json!({"todos": todos, "revision": 1})).unwrap()
    }

    #[test]
    fn parts_are_below_what_they_belong_to() {
        let todos = list(json!([
            {"id": "a", "content": "Build", "status": "in_progress"},
            {"id": "b", "content": "Test", "status": "pending"},
            {"id": "a2", "content": "Link", "status": "in_progress", "parent": "a"},
            {"id": "a1", "content": "Compile", "status": "completed", "parent": "a"},
            {"id": "a2x", "content": "Find the\nlibrary", "status": "in_progress", "parent": "a2"},
        ]));
        let expected = [("Build", 0), ("Link", 1), ("Find the\nlibrary", 2), ("Compile", 1), ("Test", 0)];
        assert_eq!(texts(&todos), expected);
        assert_eq!(todos.current().as_deref(), Some("Find the library"));
        assert_eq!(todos.progress(), (1, 5));
    }

    #[test]
    fn odd_items_do_not_break_the_list() {
        let todos = list(json!([
            "no item",
            {"id": "x"},
            {"content": "  ", "status": "pending"},
            {"id": 7, "content": "Has a number", "status": "blocked"},
            {"id": "own", "content": "Part of itself", "parent": "own", "status": null},
            {"id": "gone", "content": "Part of nothing", "parent": "nobody", "status": "completed"},
            {"id": "one", "content": "One", "parent": "two", "status": "pending"},
            {"id": "two", "content": "Two", "parent": "one", "status": "pending"},
            {"content": "Part of a number", "parent": 7},
            {"id": "gone", "content": "Same name", "status": "pending"},
        ]));
        let expected = [
            ("Has a number", 0),
            ("Part of a number", 1),
            ("Part of itself", 0),
            ("Part of nothing", 0),
            ("Same name", 0),
            ("One", 0),
            ("Two", 1),
        ];
        assert_eq!(texts(&todos), expected);
        assert_eq!(todos.items[0].state, State::Open);
        assert_eq!(todos.progress(), (1, 7));
        assert!(!todos.is_over());
        for odd in [json!(null), json!({"todos": null}), json!({"todos": {"id": "1"}}), json!([])] {
            assert_eq!(Todos::parse(&odd), None);
        }
    }

    #[test]
    fn what_was_cancelled_does_not_count() {
        let mut todos = list(json!([
            {"id": "1", "content": "One", "status": "completed"},
            {"id": "2", "content": "Two", "status": "cancelled"},
            {"id": "3", "content": "Three", "status": "pending"},
        ]));
        assert_eq!((todos.progress(), todos.is_over(), todos.current()), ((1, 2), false, None));
        assert!(todos.follow(&updated(2, one("Two", "cancelled"))));
        assert_eq!((todos.progress(), todos.is_over()), ((0, 0), true));
    }

    #[test]
    fn the_last_list_wins_whatever_its_revision_is() {
        let mut todos = Todos::default();
        assert!(todos.follow(&updated(8, one("Old", "pending"))));
        assert!(!todos.follow(&updated(9, one("Old", "pending"))), "nothing to draw");
        assert!(todos.follow(&updated(1, one("New", "pending"))));
        assert!(!todos.follow(&event("todo.updated", json!({"todos": "broken"}))));
        assert_eq!(texts(&todos), [("New", 0)]);
        assert!(todos.follow(&updated(2, json!([]))));
        assert!(todos.is_empty());
    }

    fn finished(name: &str, result: &str) -> Event {
        event("tool.complete", json!({"tool_id": "t", "name": name, "is_error": false, "result": result}))
    }

    fn result(revision: u64, todos: Value) -> String {
        json!({"todos": todos, "revision": revision, "summary": {"total": 1}}).to_string()
    }

    #[test]
    fn the_result_of_the_tool_has_the_list_too() {
        let mut todos = Todos::default();
        assert!(todos.follow(&finished("todo_list", &result(1, one("One", "pending")))));
        assert_eq!(texts(&todos), [("One", 0)]);
        // Both come in a turn that an app of Hermes began.
        assert!(!todos.follow(&updated(1, one("One", "pending"))), "nothing to draw");
        assert!(todos.follow(&finished("todo", &result(2, one("Two", "in_progress")))));
        assert_eq!(todos.current().as_deref(), Some("Two"));
        assert!(!is_ours(&finished("todo_list", "")), "the row of the tool changes too");

        // An empty list with a revision was emptied. Without one, it was never used.
        assert!(!todos.follow(&finished("todo_list", &result(0, json!([])))));
        assert_eq!(texts(&todos), [("Two", 0)]);
        assert!(todos.follow(&finished("todo_list", &result(3, json!([])))));
        assert!(todos.is_empty());
    }

    #[test]
    fn a_result_without_a_list_changes_nothing() {
        let mut todos = list(one("Mine", "pending"));
        let whole = result(2, one("Other", "pending"));
        let cut = json!({"output": &whole[..20], "truncated": true}).to_string();
        for odd in ["", "null", "[]", &whole[..20], &cut, r#"{"error": "todos must be a list"}"#] {
            assert!(!todos.follow(&finished("todo_list", odd)), "{odd}");
        }
        assert!(!todos.follow(&event("tool.complete", json!({"name": "todo_list"}))));
        assert!(!todos.follow(&finished("read_file", &whole)), "a file can look like a list");
        // As Hermes tells the chat about its subagents.
        for kind in ["subagent.tool", "subagent.progress", "subagent.complete"] {
            let payload = json!({"name": "todo_list", "tool_name": "todo_list", "result": whole});
            assert!(!todos.follow(&event(kind, payload)), "{kind}");
        }
        assert_eq!(texts(&todos), [("Mine", 0)]);
    }

    #[test]
    fn a_chat_that_was_read_has_its_newest_list() {
        let snapshot = json!({"todo_state": {"todos": one("Stored", "pending"), "revision": 3}});
        assert_eq!(texts(&Todos::read(&snapshot, &[])), [("Stored", 0)]);
        // An older Hermes has no such field, and this one says null if there is no list.
        assert!(Todos::read(&json!({}), &[]).is_empty());
        assert!(Todos::read(&json!({"todo_state": null}), &[]).is_empty());

        let start = || event("message.start", json!({}));
        let events = [start(), updated(4, one("Live", "in_progress"))];
        assert_eq!(texts(&Todos::read(&snapshot, &events)), [("Live", 0)]);
        let events = [start(), finished("todo_list", &result(4, one("Live", "in_progress")))];
        assert_eq!(texts(&Todos::read(&snapshot, &events)), [("Live", 0)]);
        // That was an earlier turn, which Hermes may have forgotten.
        let events = [start(), updated(4, one("Before", "in_progress")), start()];
        assert_eq!(texts(&Todos::read(&snapshot, &events)), [("Stored", 0)]);
        // Nothing appears only to say that it is over.
        let events = [start(), updated(4, one("Live", "completed"))];
        assert!(Todos::read(&snapshot, &events).is_empty());
    }

    #[test]
    fn a_list_ends_with_what_it_was_for() {
        let mut todos = list(one("One", "completed"));
        assert!(!todos.follow(&event("message.complete", json!({}))), "the chat decides when it goes");
        assert!(todos.follow(&event("message.start", json!({}))));
        assert!(todos.is_empty());

        let mut todos = list(one("One", "pending"));
        assert!(!todos.follow(&event("message.start", json!({}))), "it can go on with it");
        assert!(!todos.follow(&event("session.updated", json!({"operation": "model"}))));
        assert!(todos.follow(&event("session.updated", json!({"operation": "rewind"}))));
        assert!(todos.is_empty());
    }
}
