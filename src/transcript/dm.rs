//! Brings the messages between agents and their answers together. An agent sends a message with a tool, and Hermes tells
//! the chat about the answer later, in a notice of its own.

use super::{Item, Transcript, notice, stored::news, string};
use crate::{
    dm::{self, Asked, End, Letter},
    routines::saved::Call,
};
use serde_json::Value;
use std::collections::HashMap;

/// The notice about processes that ended and may have an answer, as one line like any other notice.
#[derive(Clone, Debug, PartialEq)]
pub struct Ended {
    pub line: String,
    /// The start of all that Hermes says about it.
    pub whole: String,
    ends: Vec<End>,
    /// All of it stands with the messages that it answers.
    pub is_matched: bool,
    /// The keys of the entries of these messages, once that is so.
    pub messages: Vec<u64>,
}

impl Ended {
    /// Whether it is about the same processes. All else can differ once the chat is read again.
    pub fn is_same(&self, other: &Self) -> bool {
        self.ends == other.ends
    }
}

/// What Hermes wrote for its model, as what it really is. Without a known form, it stays the `item` about it.
pub(super) fn of_hermes(item: Item, text: &str) -> Item {
    if let Some(letter) = Letter::parse(text) {
        return Item::Letter(Box::new(letter));
    }
    let (line, whole) = match &item {
        Item::Notice(line) => (line, line),
        Item::News { line, whole } => (line, whole),
        _ => return item,
    };
    let Some(ends) = dm::ends(text).filter(|ends| ends.iter().any(End::is_answer)) else { return item };
    let (line, whole) = (line.clone(), whole.clone());
    Item::Ended(Box::new(Ended { line, whole, ends, is_matched: false, messages: Vec::new() }))
}

/// A stored row of the user about which Hermes says nothing at all, although it wrote it: exactly its notice about
/// processes that ended. What a person wrote has the name under which it was sent.
pub(super) fn unnamed_notice(row: &Value, text: &str) -> Option<Item> {
    let known = &row["display_metadata"];
    let is_unnamed = known.is_null() || known.as_object().is_some_and(serde_json::Map::is_empty);
    let is_notice = is_unnamed && string(row, "role") == "user" && dm::ends(text).is_some();
    is_notice.then(|| of_hermes(news(text), text))
}

impl Transcript {
    /// Gives the answers to the messages that they are for, by the process that waited. What doesn't belong to exactly
    /// one message for certain stays a notice. Returns the places of the entries that changed.
    pub(super) fn match_answers(&mut self) -> Vec<usize> {
        let mut asked: HashMap<String, Vec<usize>> = HashMap::new();
        for (index, entry) in self.entries.iter().enumerate() {
            if let Some(process) = entry.item.asked().and_then(Asked::process) {
                asked.entry(process.to_owned()).or_default().push(index);
            }
        }
        if asked.is_empty() {
            return Vec::new();
        }
        let mut changed = self.look_for_looks(&asked);
        for index in 0..self.entries.len() {
            let Item::Ended(ended) = &self.entries[index].item else { continue };
            if ended.is_matched {
                continue;
            }
            let ends = ended.ends.clone();
            let mut is_matched = true;
            let mut messages = Vec::new();
            for end in ends {
                let place = match asked.get(&end.process).map(Vec::as_slice) {
                    Some([place]) => *place,
                    _ => {
                        is_matched = false;
                        continue;
                    }
                };
                let Some(message) = self.entries[place].item.asked_mut() else { continue };
                let before = message.clone();
                is_matched &= message.take(&end);
                if *message != before {
                    changed.push(place);
                }
                messages.push(self.entries[place].key);
            }
            if let Item::Ended(ended) = &mut self.entries[index].item
                && is_matched
            {
                (ended.is_matched, ended.messages) = (true, messages);
                changed.push(index);
            }
        }
        changed
    }

    /// The turns before a notice with messages that it may answer, the nearest first, as the rows to ask Hermes with. It
    /// isn't known yet which processes waited for these messages.
    pub fn maybe_answered(&self, index: usize) -> impl Iterator<Item = i64> {
        let is_open = matches!(&self.entries[index].item, Item::Ended(ended) if !ended.is_matched);
        let before = self.entries[..index].iter().rev().filter(move |_| is_open);
        before.filter_map(|entry| match &entry.item {
            Item::Tool(tool) => match tool.call.as_deref()? {
                Call::Unanswered { question, asked: Some(_), .. } => *question,
                _ => None,
            },
            _ => None,
        })
    }

    /// An agent can read the answer from its process itself, and then Hermes doesn't tell the chat about it.
    fn look_for_looks(&mut self, asked: &HashMap<String, Vec<usize>>) -> Vec<usize> {
        let mut seen = Vec::new();
        for entry in &self.entries {
            if let Item::Tool(tool) = &entry.item
                && let Some(process) = tool.detail.lines().find_map(|line| line.strip_prefix("session_id: "))
            {
                seen.extend(asked.get(process.trim()).into_iter().flatten().copied());
            }
        }
        seen.retain(|place| {
            let Some(message) = self.entries[*place].item.asked_mut() else { return false };
            let before = message.state();
            message.is_looked_at();
            message.state() != before
        });
        seen
    }
}

impl Item {
    /// The text that is formatted before it is shown.
    pub fn formatted(&self) -> Option<&str> {
        match self {
            Self::Assistant(text) => Some(text),
            Self::Letter(letter) => Some(&letter.text),
            _ => None,
        }
    }

    /// Whether a turn stopped at it.
    pub fn is_failure(&self) -> bool {
        matches!(self, Self::Failure(_) | Self::Error(_) | Self::Refused { .. })
    }

    /// Whether it began a turn, whoever wrote it.
    pub fn is_message(&self) -> bool {
        matches!(self, Self::User(_) | Self::Said(_) | Self::Letter(_))
    }

    /// Whether it is a line about what happened.
    pub fn is_notice(&self) -> bool {
        matches!(
            self,
            Self::Notice(_) | Self::News { .. } | Self::Task(_) | Self::Ended(_) | Self::Continued(_)
        )
    }

    /// Whether it stands alone, and neither begins a turn nor belongs to one.
    pub fn is_alone(&self) -> bool {
        matches!(self, Self::Continued(_))
    }

    /// The message to other agents that was sent here. As long as the answer of the tool isn't known, Hermes can still
    /// turn out to have refused it.
    pub fn asked(&self) -> Option<&Asked> {
        match self {
            Self::Tool(tool) => match tool.call.as_deref()? {
                Call::Asked(asked) => Some(asked),
                Call::Unanswered { asked, .. } => asked.as_ref(),
                Call::Known(_) | Call::Handed(_) => None,
            },
            _ => None,
        }
    }

    fn asked_mut(&mut self) -> Option<&mut Asked> {
        match self {
            Self::Tool(tool) => match tool.call.as_deref_mut()? {
                Call::Asked(asked) => Some(asked),
                _ => None,
            },
            _ => None,
        }
    }
}

/// How the queue shows a message of another agent that waits.
pub(super) fn waiting_letter(text: &str) -> Option<Item> {
    let letter = Letter::parse(text)?;
    Some(notice(&format!("{}: {}", letter.name, letter.text)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        dm::{
            State,
            tests::{ack, args, notice as ended, peer_notice, replied},
        },
        random,
        transcript::tests::{event, items, reply},
    };
    use proptest::prelude::*;
    use serde_json::json;

    /// What Hermes stores of a message to `garden`.
    fn sent(id: &str) -> Value {
        json!({"role": "tool", "name": "message_agent", "tool_call_id": id, "args": args("garden", "Dry?")})
    }

    /// What its tool said, which comes later: `process` waits for the answer.
    fn acks(all: &[(&str, &str)]) -> Value {
        let answer = |(id, process): &(&str, &str)| json!({"role": "tool", "tool_call_id": id, "content": ack(process).to_string()});
        all.iter().map(answer).collect()
    }

    fn told(text: &str) -> Value {
        json!({"role": "user", "text": text, "display_kind": "process_complete"})
    }

    /// A chat with a message for each of `asked`, and then the `rows`.
    fn chat(asked: &[(&str, &str)], rows: &[Value]) -> Transcript {
        let mut chat = Transcript::default();
        let rows = asked.iter().map(|(id, _)| sent(id)).chain(rows.iter().cloned());
        chat.replace(&rows.collect::<Vec<_>>());
        chat.answer_calls(&acks(asked));
        chat
    }

    fn states(chat: &Transcript) -> Vec<Option<State>> {
        chat.entries().iter().filter_map(|entry| entry.item.asked()).map(Asked::state).collect()
    }

    /// Whether each notice about a process is only shown with the message that it answers.
    fn matched(chat: &Transcript) -> Vec<bool> {
        let notices = chat.entries().iter().filter_map(|entry| match &entry.item {
            Item::Ended(ended) => Some(ended.is_matched),
            Item::Notice(_) | Item::News { .. } => Some(false),
            _ => None,
        });
        notices.collect()
    }

    #[test]
    fn an_answer_goes_to_its_message() {
        let asked = [("c1", "p1"), ("c2", "p2")];
        assert_eq!(states(&chat(&asked, &[])), [Some(State::Waiting); 2]);
        // The answers come in another order.
        let rows = [told(&ended("p2", &replied("Yes"))), told(&ended("p1", &replied("No")))];
        assert_eq!(states(&chat(&asked, &rows[..1])), [Some(State::Waiting), Some(State::Answered(1, 1))]);
        let chat = chat(&asked, &rows);
        assert_eq!((states(&chat), matched(&chat)), (vec![Some(State::Answered(1, 1)); 2], vec![true; 2]));
        let texts = chat.entries().iter().filter_map(|entry| entry.item.asked());
        let texts = texts.map(|asked| asked.answers()[0].text.clone()).collect::<Vec<_>>();
        assert_eq!(texts, ["No", "Yes"]);
    }

    #[test]
    fn what_is_not_certain_stays_a_notice() {
        let answer = |process: &str| told(&ended(process, &replied("Yes")));
        let waiting = vec![Some(State::Waiting)];
        // Nobody asked, or it is the end of another command, or the start of it is missing.
        let cut = ended("p1", "...(first 200 chars omitted)\nDry");
        for last in [answer("p2"), told(&ended("p1", "Yes")), told(&cut)] {
            let chat = chat(&[("c1", "p1")], &[last]);
            assert_eq!((states(&chat), matched(&chat)), (waiting.clone(), vec![false]));
        }
        // Two messages can't have the same process, so one of them is wrong.
        let twice = chat(&[("c1", "p1"), ("c2", "p1")], &[answer("p1")]);
        assert_eq!((states(&twice), matched(&twice)), (waiting.repeat(2), vec![false]));
        // A notice about several is hidden only if all of it is shown elsewhere.
        let both = format!(
            "[IMPORTANT: 2 background processes completed. Look.]\n\n{}\n\n{}",
            ended("p1", &replied("Yes")),
            ended("p9", "Built")
        );
        let chat = chat(&[("c1", "p1")], &[told(&both)]);
        assert_eq!((states(&chat), matched(&chat)), (vec![Some(State::Answered(1, 1))], vec![false]));
    }

    const DONE: &str = "completed normally (exit code 0)";

    /// How the app stores what nobody says anything about.
    fn unnamed(text: &str) -> Value {
        json!({"role": "user", "text": text})
    }

    #[test]
    fn a_reply_in_plain_words_goes_to_its_message() {
        let row = unnamed(&peer_notice("p1", DONE, "Yes, it arrived.\n"));
        let one = chat(&[("c1", "p1")], std::slice::from_ref(&row));
        assert_eq!((states(&one), matched(&one)), (vec![Some(State::Answered(1, 1))], vec![true]));
        assert_eq!(one.entries()[0].item.asked().unwrap().answers()[0].text, "Yes, it arrived.");
        let Item::Ended(ended) = &one.entries()[1].item else { panic!() };
        assert_eq!(ended.messages, [one.entries()[0].key]);
        let failed = unnamed(&peer_notice("p1", "exited (exit code 1)", "Peer 'shed': No route"));
        assert_eq!(states(&chat(&[("c1", "p1")], &[failed])), [Some(State::Answered(0, 1))]);
        // No message is for it, or two are.
        for asked in [&[("c1", "p2")][..], &[("c1", "p1"), ("c2", "p1")], &[]] {
            let chat = chat(asked, std::slice::from_ref(&row));
            assert_eq!(
                (states(&chat), matched(&chat)),
                (vec![Some(State::Waiting); asked.len()], vec![false])
            );
        }
    }

    #[test]
    fn a_notice_without_a_name_is_not_the_users() {
        let build = ended("p1", "Built").replace("python dm_delivery.py --run", "make");
        let is_users = |row: Value| {
            let chat = chat(&[], &[row]);
            let is_question = chat.last_question().is_some();
            assert_eq!(is_question, chat.count_questions() == 1);
            is_question
        };
        for text in [&build, &peer_notice("p1", DONE, "Yes"), &format!("{build}\n")] {
            assert!(!is_users(unnamed(text)), "{text}");
            assert!(!is_users(json!({"role": "user", "text": text, "display_metadata": {}})));
            // A person has pasted it.
            let known = json!({"submission_id": "a"});
            assert!(is_users(json!({"role": "user", "text": text, "display_metadata": known})), "{text}");
            assert!(
                is_users(unnamed(&format!("Look:\n{text}"))) && is_users(unnamed(&format!("{text}\nWhy?")))
            );
        }
        // It looks the same while it is live.
        let start = |id: Value| {
            let mut chat = Transcript::default();
            chat.apply(&event("message.start", json!({"user_text": build, "user_submission_id": id})));
            items(&chat)
        };
        assert_eq!(start(Value::Null), items(&chat(&[], &[unnamed(&build)])));
        assert_eq!(start(json!("a")), [Item::Said(build.clone())]);
    }

    #[test]
    fn a_late_answer_changes_the_row() {
        let mut chat = chat(&[("c1", "p1")], &[]);
        let text = ended("p1", &replied("Yes"));
        let wakes = json!({"turn_id": "t", "display_kind": "process_complete", "display_text": "It ended", "text": text});
        let changes = chat.apply(&event("message.start", wakes));
        assert!(changes.len() > 1, "the row is another one now, besides the new entry");
        assert_eq!((states(&chat), matched(&chat)), (vec![Some(State::Answered(1, 1))], vec![true]));
    }

    #[test]
    fn a_refused_message_is_no_row() {
        let mut chat = chat(&[], &[sent("c1")]);
        assert_eq!(states(&chat), [None]);
        let refused = json!({"error": "No teammate named 'garden'."}).to_string();
        chat.answer_calls(&json!([{"role": "tool", "tool_call_id": "c1", "content": refused}]));
        assert!(states(&chat).is_empty());
        // The chat is read again.
        chat.replace(&[sent("c1"), reply(2, "Nobody is there")]);
        assert!(states(&chat).is_empty());
    }

    #[test]
    fn a_notice_says_which_turns_to_ask_about() {
        let user = |row: i64| json!({"role": "user", "text": "Ask", "row_id": row});
        let notice = told(&ended("p1", &replied("Yes")));
        let mut chat = Transcript::default();
        chat.replace(&[user(3), sent("c1"), user(5), reply(6, "No"), user(7), sent("c2"), notice]);
        assert_eq!(chat.maybe_answered(6).collect::<Vec<_>>(), [7, 3]);
        assert_eq!(chat.maybe_answered(5).count(), 0);
        chat.answer_calls(&acks(&[("c1", "p1")]));
        assert_eq!((matched(&chat), chat.maybe_answered(6).count()), (vec![true], 0));
    }

    #[test]
    fn an_answer_waits_for_its_message() {
        // The message is on an earlier page, and what its tool said comes even later.
        let mut chat = chat(&[], &[told(&ended("p1", &replied("Yes")))]);
        chat.prepend(&[sent("c1")]);
        assert_eq!((states(&chat), matched(&chat)), (vec![None], vec![false]));
        chat.answer_calls(&acks(&[("c1", "p1")]));
        assert_eq!((states(&chat), matched(&chat)), (vec![Some(State::Answered(1, 1))], vec![true]));
    }

    #[test]
    fn a_message_of_another_agent_is_not_the_users() {
        let rows = [
            json!({"role": "user", "text": "Message from 🤖 Moss (@garden): Are the\nbeds dry?"}),
            reply(2, "Yes"),
        ];
        let chat = chat(&[], &rows);
        let Item::Letter(letter) = &items(&chat)[0] else { panic!("{:?}", items(&chat)) };
        assert_eq!((&*letter.name, &*letter.handle, &*letter.text), ("Moss", "garden", "Are the\nbeds dry?"));
        assert!(items(&chat)[0].is_message() && !matches!(items(&chat)[0], Item::User(_)));
    }

    proptest! {
        /// Only a notice that is read whole, and names its process, is hidden.
        #[test]
        fn a_text_is_never_taken_for_an_answer_of_another(text in random::text(&["Message from 🤖 ", " (@", "): ",
            "[IMPORTANT: Background process ", "p2 completed (exit code 0).\n", "Command: ", "\nOutput:\n", "Reply from @"]),
            is_told: bool) {
            prop_assume!(!text.trim().is_empty());
            let row = if is_told { told(&text) } else { unnamed(&text) };
            let chat = chat(&[("c1", "p1")], &[row]);
            prop_assert_eq!(states(&chat), vec![Some(State::Waiting)]);
            prop_assert!(!matched(&chat).contains(&true));
        }
    }
}
