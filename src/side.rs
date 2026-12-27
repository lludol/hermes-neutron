//! Questions on the side: something that the user asks about a chat while Hermes goes on with its work.
//!
//! Hermes answers one at once with the id of a task, and later with an event `btw.complete`. It stores neither the
//! question nor the answer, and can't be asked for them again, so all of it is only here. Nothing is ever asked again
//! by itself, since each question costs money.

use crate::{gateway::Refusal, ids::TaskId, transcript::Event};
use serde_json::Value;
use std::collections::HashSet;

/// The event with an answer.
const ANSWER: &str = "btw.complete";

/// What the text of an answer begins with if there is none.
const ERROR: &str = "error:";

#[derive(Clone, Debug, PartialEq)]
pub enum State {
    /// It is on its way, or Hermes works on it.
    Waiting,
    /// Nobody knows whether Hermes has it.
    Unsure,
    /// Hermes had it, but its answer may have come while nobody listened.
    Missed,
    Answered(String),
    /// Hermes didn't take it, or couldn't answer it. This says why.
    Failed(String),
}

#[derive(Debug)]
pub struct Question {
    /// Its name in the app.
    pub key: u64,
    pub text: String,
    /// In seconds since the Unix epoch, by the clock of this computer.
    pub asked_at: f64,
    pub state: State,
    /// What Hermes calls it, once that is known.
    task: Option<TaskId>,
}

impl Question {
    /// Whether Hermes was asked, and didn't say yet what it calls the question.
    fn has_no_receipt(&self) -> bool {
        self.state == State::Waiting && self.task.is_none()
    }

    /// Whether an answer can still come.
    fn is_open(&self) -> bool {
        matches!(self.state, State::Waiting | State::Unsure | State::Missed)
    }
}

/// What became of asking.
pub enum Receipt {
    Taken(TaskId),
    /// Hermes surely did nothing.
    Refused(String),
    Lost,
}

#[derive(Debug)]
struct Answer {
    task: TaskId,
    question: String,
    text: String,
}

impl Answer {
    fn state(self) -> State {
        match self.text.trim().strip_prefix(ERROR) {
            Some(error) if error.trim().is_empty() => State::Failed("Hermes couldn't answer.".into()),
            Some(error) => State::Failed(format!("Hermes couldn't answer. {}", error.trim())),
            None if self.text.trim().is_empty() => State::Failed("Hermes gave no answer.".into()),
            None => State::Answered(self.text),
        }
    }
}

/// The questions of a chat that the user hasn't removed, the oldest first.
#[derive(Debug, Default)]
pub struct Questions {
    all: Vec<Question>,
    /// Answers that came before the receipt of a question that they may be for.
    early: Vec<Answer>,
    /// What Hermes calls those that the user removed. Their answers can come again after a lost connection.
    removed: HashSet<TaskId>,
    last_key: u64,
}

/// Whether this event is an answer, for this app or another one.
pub fn is_answer(event: &Event) -> bool {
    event.kind == ANSWER
}

impl Questions {
    pub fn all(&self) -> &[Question] {
        &self.all
    }

    pub fn is_empty(&self) -> bool {
        self.all.is_empty()
    }

    pub fn get(&self, key: u64) -> Option<&Question> {
        self.all.iter().find(|it| it.key == key)
    }

    /// Whether an answer is expected.
    pub fn is_waiting(&self) -> bool {
        self.all.iter().any(|it| it.state == State::Waiting)
    }

    /// Whether an answer can still come, also one that may be lost.
    pub fn can_be_answered(&self) -> bool {
        self.all.iter().any(Question::is_open)
    }

    /// Adds a question that goes out now, and returns its key.
    pub fn ask(&mut self, text: String, now: f64) -> u64 {
        self.last_key += 1;
        let key = self.last_key;
        self.all.push(Question { key, text, asked_at: now, state: State::Waiting, task: None });
        key
    }

    pub fn remove(&mut self, key: u64) {
        self.removed.extend(self.all.extract_if(.., |it| it.key == key).filter_map(|it| it.task));
        self.take_early();
    }

    /// Takes over what became of asking. Returns the questions that have their answer with this.
    pub fn settle(&mut self, key: u64, receipt: Receipt) -> Vec<u64> {
        if self.get(key).is_none() {
            if let Receipt::Taken(task) = receipt {
                self.removed.insert(task);
            }
        } else if let Some(question) = self.all.iter_mut().find(|it| it.key == key && it.has_no_receipt()) {
            match receipt {
                Receipt::Taken(task) => question.task = Some(task),
                Receipt::Refused(why) => question.state = State::Failed(why),
                Receipt::Lost => question.state = State::Unsure,
            }
        }
        self.take_early()
    }

    /// Takes an answer. Returns the questions that have theirs with this. The same event can come twice.
    pub fn hear(&mut self, event: &Event) -> Vec<u64> {
        let text = |name: &str| event.payload[name].as_str().unwrap_or_default().to_owned();
        let answer =
            Answer { task: TaskId::new(text("task_id")), question: text("question"), text: text("text") };
        if is_answer(event) && !answer.task.is_empty() {
            self.early.push(answer);
        }
        self.take_early()
    }

    /// Events were missed, and an answer can have been among them.
    pub fn missed_events(&mut self) {
        // What isn't confirmed yet hears from its own request what became of it.
        for question in self.all.iter_mut().filter(|it| it.state == State::Waiting && it.task.is_some()) {
            question.state = State::Missed;
        }
    }

    /// Gives the answers to their questions. Only the id says for sure which one is meant, so an answer waits as long as
    /// the id of a question isn't known. If that was lost, the words of the question have to do, which Hermes repeats.
    fn take_early(&mut self) -> Vec<u64> {
        let mut answered = Vec::new();
        for answer in std::mem::take(&mut self.early) {
            if self.removed.contains(&answer.task) {
                continue;
            }
            let named = self.all.iter().position(|it| it.task.as_ref() == Some(&answer.task));
            let is_unclear = self.all.iter().any(Question::has_no_receipt);
            let index = match named {
                Some(index) => Some(index),
                None if is_unclear => {
                    self.early.push(answer);
                    continue;
                }
                None => {
                    self.all.iter().position(|it| it.state == State::Unsure && it.text == answer.question)
                }
            };
            // The others are for another app.
            if let Some(question) = index.map(|index| &mut self.all[index]).filter(|it| it.is_open()) {
                question.task = Some(answer.task.clone());
                question.state = answer.state();
                answered.push(question.key);
            }
        }
        answered
    }
}

/// Why Hermes didn't take a question, for the user.
pub fn why(refusal: &Refusal) -> String {
    let detail = refusal.data["detail"].as_str().unwrap_or_default();
    match refusal.message.as_str() {
        "session_read_only" => "Not asked. This chat can only be read.".into(),
        "runtime_draining" => "Not asked. Hermes is about to restart.".into(),
        reason if detail.is_empty() => format!("Not asked. Hermes refused it: {reason}"),
        reason => format!("Not asked. Hermes refused it: {reason} ({detail})"),
    }
}

/// Whether Hermes can answer questions on the side in a chat, by its answer to one without words. All versions that know
/// them refuse that one before they look at anything else, so it costs nothing.
pub fn is_offered(answer: &anyhow::Result<Value>) -> bool {
    let refusal = answer.as_ref().err().and_then(|error| error.downcast_ref::<Refusal>());
    refusal.is_some_and(|it| !it.is_unknown_method() && !ends_offer(it))
}

/// Whether no other question can go to this chat either.
pub fn ends_offer(refusal: &Refusal) -> bool {
    refusal.is_final() || refusal.message == "session_read_only"
}

#[cfg(test)]
mod tests {
    use super::*;
    use anyhow::anyhow;
    use serde_json::json;

    fn event(task: &str, question: &str, text: &str) -> Event {
        let payload = json!({"task_id": task, "question": question, "text": text});
        Event { kind: ANSWER.into(), payload, ..Event::default() }
    }

    fn taken(task: &str) -> Receipt {
        Receipt::Taken(task.into())
    }

    fn state(questions: &Questions, key: u64) -> &State {
        &questions.get(key).unwrap().state
    }

    #[test]
    fn an_answer_goes_to_its_question() {
        let mut questions = Questions::default();
        let (one, two) = (questions.ask("One?".into(), 1.), questions.ask("Two?".into(), 2.));
        questions.settle(one, taken("btw_1"));
        questions.settle(two, taken("btw_2"));
        assert_eq!(questions.hear(&event("btw_2", "Two?", "**Second**")), [two]);
        assert_eq!(state(&questions, two), &State::Answered("**Second**".into()));
        assert!(questions.is_waiting() && *state(&questions, one) == State::Waiting);
        assert_eq!(questions.hear(&event("btw_1", "One?", "First")), [one]);
        assert!(!questions.is_waiting());
        // It is replayed after a lost connection.
        assert!(questions.hear(&event("btw_1", "One?", "First")).is_empty());
        // Another app asked this one.
        assert!(questions.hear(&event("btw_9", "One?", "Other")).is_empty());
        assert_eq!(state(&questions, one), &State::Answered("First".into()));
        // Other events are none of its business.
        let other = Event { kind: "background.complete".into(), ..event("btw_1", "", "x") };
        assert!(questions.hear(&other).is_empty() && questions.early.is_empty());
    }

    #[test]
    fn an_answer_can_come_before_the_receipt() {
        let mut questions = Questions::default();
        // The same words twice, and the second one is answered first.
        let (one, two) = (questions.ask("Why?".into(), 1.), questions.ask("Why?".into(), 2.));
        assert!(questions.hear(&event("btw_2", "Why?", "Two")).is_empty());
        assert!(questions.settle(one, taken("btw_1")).is_empty());
        assert_eq!(questions.settle(two, taken("btw_2")), [two]);
        assert_eq!(questions.hear(&event("btw_1", "Why?", "One")), [one]);
        assert_eq!(state(&questions, two), &State::Answered("Two".into()));
        assert!(questions.early.is_empty());
    }

    #[test]
    fn without_a_receipt_the_words_have_to_do() {
        let mut questions = Questions::default();
        let one = questions.ask("Why?".into(), 1.);
        assert!(questions.hear(&event("btw_1", "Why?", "So")).is_empty());
        assert_eq!(questions.settle(one, Receipt::Lost), [one]);
        assert_eq!(state(&questions, one), &State::Answered("So".into()));
        // The answer comes later, and the one to other words isn't it.
        let two = questions.ask("How?".into(), 2.);
        questions.settle(two, Receipt::Lost);
        assert_eq!(state(&questions, two), &State::Unsure);
        assert!(questions.hear(&event("btw_8", "When?", "Now")).is_empty());
        assert_eq!(questions.hear(&event("btw_9", "How?", "Thus")), [two]);
        // It is the same event again, and no answer to another question with these words.
        let three = questions.ask("How?".into(), 3.);
        questions.settle(three, Receipt::Lost);
        assert!(questions.hear(&event("btw_9", "How?", "Thus")).is_empty());
        assert_eq!(state(&questions, three), &State::Unsure);
    }

    #[test]
    fn says_what_went_wrong() {
        let failed = |text: &str| {
            let mut questions = Questions::default();
            let key = questions.ask("Why?".into(), 1.);
            questions.settle(key, taken("btw_1"));
            questions.hear(&event("btw_1", "Why?", text));
            match state(&questions, key) {
                State::Failed(why) => why.clone(),
                state => format!("{state:?}"),
            }
        };
        assert_eq!(failed("error: Out of credits"), "Hermes couldn't answer. Out of credits");
        assert_eq!(
            (failed("error:"), failed("  ")),
            ("Hermes couldn't answer.".into(), "Hermes gave no answer.".into())
        );
        assert_eq!(failed("An error: that"), r#"Answered("An error: that")"#);
        let mut questions = Questions::default();
        let key = questions.ask("Why?".into(), 1.);
        questions.settle(key, Receipt::Refused("Not asked.".into()));
        assert_eq!(state(&questions, key), &State::Failed("Not asked.".into()));
        // A late event changes nothing any more.
        assert!(questions.hear(&event("btw_1", "Why?", "So")).is_empty());
    }

    #[test]
    fn a_missed_answer_can_still_come() {
        let mut questions = Questions::default();
        let (one, two) = (questions.ask("One?".into(), 1.), questions.ask("Two?".into(), 2.));
        questions.settle(one, taken("btw_1"));
        questions.missed_events();
        assert_eq!((state(&questions, one), state(&questions, two)), (&State::Missed, &State::Waiting));
        questions.settle(two, taken("btw_2"));
        assert_eq!(questions.hear(&event("btw_1", "One?", "First")), [one]);
        // What is answered stays.
        questions.missed_events();
        assert_eq!(state(&questions, one), &State::Answered("First".into()));
    }

    #[test]
    fn what_the_user_removed_stays_away() {
        let mut questions = Questions::default();
        let one = questions.ask("One?".into(), 1.);
        questions.hear(&event("btw_1", "One?", "First"));
        questions.remove(one);
        assert!(questions.is_empty() && questions.early.is_empty());
        assert!(questions.settle(one, taken("btw_1")).is_empty());
        assert!(questions.hear(&event("btw_1", "One?", "First")).is_empty() && questions.is_empty());
        // Its key isn't given again, or a late receipt would be for another question.
        assert_ne!(questions.ask("Two?".into(), 2.), one);
    }

    #[test]
    fn an_old_answer_is_not_for_the_same_words() {
        let mut questions = Questions::default();
        let one = questions.ask("Why?".into(), 1.);
        questions.settle(one, taken("btw_1"));
        questions.hear(&event("btw_1", "Why?", "error: Busy"));
        questions.remove(one);
        // This one is removed before Hermes says what it calls it.
        let two = questions.ask("Why?".into(), 2.);
        questions.remove(two);
        questions.settle(two, taken("btw_2"));
        let three = questions.ask("Why?".into(), 3.);
        questions.settle(three, Receipt::Lost);
        // All are replayed after a lost connection.
        assert!(questions.hear(&event("btw_1", "Why?", "error: Busy")).is_empty());
        assert!(questions.hear(&event("btw_2", "Why?", "Old")).is_empty());
        assert_eq!(questions.hear(&event("btw_3", "Why?", "So")), [three]);
        assert_eq!(state(&questions, three), &State::Answered("So".into()));
    }

    #[test]
    fn a_chat_is_followed_as_long_as_an_answer_can_come() {
        let mut questions = Questions::default();
        assert!(!questions.can_be_answered());
        let one = questions.ask("One?".into(), 1.);
        assert!(questions.can_be_answered());
        questions.settle(one, Receipt::Lost);
        assert!(questions.can_be_answered() && !questions.is_waiting(), "it may have arrived");
        questions.hear(&event("btw_1", "One?", "First"));
        assert!(!questions.can_be_answered());
        let two = questions.ask("Two?".into(), 2.);
        questions.settle(two, taken("btw_2"));
        questions.missed_events();
        assert!(questions.can_be_answered() && !questions.is_waiting(), "it can still come");
        questions.remove(two);
        assert!(!questions.can_be_answered());
    }

    #[test]
    fn is_offered_where_it_can_work() {
        let refused = |code, message: &str| {
            let refusal = Refusal { code, message: message.into(), data: Value::Null };
            is_offered(&Err(refusal.into()))
        };
        assert!(refused(4001, "invalid_params") && refused(4012, "text required"));
        assert!(!refused(-32601, "unknown method: prompt.btw"));
        assert!(!refused(4001, "session_read_only") && !refused(4001, "permission_denied"));
        // Nobody knows.
        assert!(!is_offered(&Err(anyhow!("Hermes doesn't answer."))) && !is_offered(&Ok(Value::Null)));
    }

    #[test]
    fn says_why_a_question_was_refused() {
        let refusal = |message: &str, data| Refusal { code: 4001, message: message.into(), data };
        assert_eq!(
            why(&refusal("session_read_only", json!({"detail": "x"}))),
            "Not asked. This chat can only be read."
        );
        assert_eq!(
            why(&refusal("invalid_params", Value::Null)),
            "Not asked. Hermes refused it: invalid_params"
        );
        let detail = json!({"field": "text", "detail": "no such file"});
        assert_eq!(
            why(&refusal("invalid_params", detail)),
            "Not asked. Hermes refused it: invalid_params (no such file)"
        );
    }
}
