//! What the message box is for while Hermes asks a question. If it is empty, it takes the answer, and looks like
//! the card. What was there before stays a message until the user puts it aside, so that no draft goes out as an
//! answer. In the same way, an answer that comes too late never goes out as a message without a word about it.

use super::{ChatView, access::LOOK, rewrite::Editing};
use crate::{attachment::Attachment, refs::Kept, theme::Theme, transcript::Prompt};
use gpui::{Context, Div, SharedString, Window, div, prelude::*};
use std::time::Instant;

pub(super) const NO_FILES: &str = "An answer can't have files. Attach them once you have answered.";

#[derive(Default)]
pub(super) struct AnswerBox {
    /// The question that the box takes the answer for. Without one, it takes a message.
    question: Option<String>,
    /// The question that was there when the chat was drawn last.
    asked: Option<String>,
    /// What was in the box before, which comes back after the answer.
    draft: Option<Draft>,
    /// The question that the user answered from the box, and the words of the answer until Hermes has it.
    sent: Option<(String, Option<String>)>,
    /// Those of one that Hermes didn't take, which go back into the box.
    returned: Option<String>,
    /// What to know about the words in the box.
    note: Option<Note>,
    /// Whether the empty box asks for an answer.
    is_marked: bool,
}

#[derive(Debug, PartialEq)]
enum Note {
    /// They were meant for a question that is over since then.
    Late(Instant),
    /// They are an answer that may not have arrived.
    Returned,
}

/// A message that isn't finished.
#[derive(Default)]
struct Draft {
    text: String,
    attachments: Vec<Attachment>,
    kept: Vec<Kept>,
    editing: Option<Editing>,
}

#[derive(Debug, PartialEq)]
enum Step {
    Stay,
    /// The box takes the answer for the question that waits now.
    Take,
    /// It takes messages again.
    End,
}

/// What the box does if it is for the question `current`, and the question `asked` waits now.
fn next(current: Option<&str>, asked: Option<&str>, is_empty: bool) -> Step {
    match (current, asked) {
        (current, asked) if current == asked => Step::Stay,
        (_, Some(_)) if is_empty => Step::Take,
        (Some(_), _) => Step::End,
        (None, _) => Step::Stay,
    }
}

fn joined(first: &str, second: &str) -> String {
    [first.trim(), second.trim()].into_iter().filter(|it| !it.is_empty()).collect::<Vec<_>>().join("\n\n")
}

impl AnswerBox {
    /// Whether the box takes an answer.
    pub fn is_open(&self) -> bool {
        self.question.is_some()
    }

    /// Whether what the user typed was meant for something else a moment ago.
    fn has_just_changed(&self) -> bool {
        matches!(self.note, Some(Note::Late(since)) if since.elapsed() < LOOK)
    }

    /// The user answered this question from the box.
    pub fn send(&mut self, question: &str, words: &str) {
        self.sent = Some((question.to_owned(), (!words.is_empty()).then(|| words.to_owned())));
        self.note = None;
    }

    /// Hermes took the answer to this question, or not. Then its words go back to the user.
    pub fn settle(&mut self, question: &str, is_taken: bool) {
        let Some((_, words)) = self.sent.as_mut().filter(|(id, _)| id == question) else { return };
        let words = words.take();
        if !is_taken {
            (self.sent, self.returned) = (None, words);
        }
    }
}

impl ChatView {
    /// What the box says while it is empty.
    pub(super) fn placeholder(&self) -> String {
        match self.answer_box.is_open() {
            true => "Type your answer…".into(),
            false => format!("Message {}", self.key.profile),
        }
    }

    /// The question that the box takes the answer for, unless it is over by now.
    pub(super) fn answered_question(&self) -> Option<&Prompt> {
        self.question().filter(|prompt| self.answer_box.question.as_ref() == Some(&prompt.id))
    }

    /// Whether what is in the box can't go out right now, since nobody knows what it was meant for.
    pub(super) fn is_box_unsure(&self) -> bool {
        self.answer_box.has_just_changed() || self.answer_box.is_open() && self.answered_question().is_none()
    }

    /// Nothing is in the box, or on its way there.
    fn is_box_empty(&self, cx: &gpui::App) -> bool {
        let has_draft = self.has_files() || self.attaching > 0 || self.editing.is_some();
        !has_draft && !self.is_preparing && self.composer.read(cx).value().is_empty()
    }

    /// Follows the question that waits.
    pub(super) fn update_answer_box(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let asked = self.question().map(|prompt| prompt.id.clone());
        if self.answer_box.asked != asked {
            // They are places in the list of the other question.
            self.picks.clear();
            self.answer_box.asked = asked.clone();
        }
        if let Some(words) = self.answer_box.returned.take() {
            let text = joined(&words, &self.composer.read(cx).value());
            self.write(text, window, cx);
            let is_open = self.answer_box.is_open();
            self.answer_box.note = Some(if is_open { Note::Returned } else { Note::Late(Instant::now()) });
        }
        let is_empty = self.is_box_empty(cx);
        match next(self.answer_box.question.as_deref(), asked.as_deref(), is_empty) {
            Step::Stay => {}
            Step::Take => self.answer_box.question = asked,
            Step::End => self.end_answer(window, cx),
        }
        if self.composer.read(cx).value().is_empty() {
            self.answer_box.note = None;
        }
        if self.answer_box.is_marked != self.answer_box.is_open() {
            self.answer_box.is_marked = self.answer_box.is_open();
            let placeholder = self.placeholder();
            self.composer.update(cx, |composer, cx| composer.set_placeholder(placeholder, window, cx));
        }
    }

    /// Fills the box, with the cursor at the end.
    fn write(&mut self, text: String, window: &mut Window, cx: &mut Context<Self>) {
        self.composer.update(cx, |composer, cx| {
            let end = text.len();
            composer.set_value(text, window, cx);
            composer.set_selected_range(end..end, cx);
        });
    }

    /// Puts the draft aside, so that the box takes the answer.
    pub(super) fn answer_instead(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let asked = self.question().map(|prompt| prompt.id.clone());
        if asked.is_none() || self.answer_box.is_open() || self.is_preparing {
            return;
        }
        self.answer_box.draft = Some(Draft {
            text: self.composer.read(cx).value().to_string(),
            attachments: std::mem::take(&mut self.attachments),
            kept: std::mem::take(&mut self.kept),
            editing: self.editing.take(),
        });
        self.answer_box.question = asked;
        self.write(String::new(), window, cx);
        self.focus(window, cx);
        cx.notify();
    }

    /// The box takes messages again, and has the draft that was there before.
    fn end_answer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(question) = self.answer_box.question.take() else { return };
        let typed = self.composer.read(cx).value();
        // What was typed after the answer went out is a new message.
        let is_new = self.answer_box.sent.take_if(|(id, _)| *id == question).is_some();
        if !is_new && !typed.trim().is_empty() {
            self.answer_box.note = Some(Note::Late(Instant::now()));
        }
        self.attach_error.take_if(|error| **error == *NO_FILES);
        let Some(draft) = self.answer_box.draft.take() else { return };
        self.attachments.splice(0..0, draft.attachments);
        self.kept.splice(0..0, draft.kept);
        self.editing = draft.editing;
        let text = if typed.trim().is_empty() { draft.text } else { joined(&draft.text, &typed) };
        self.write(text, window, cx);
    }

    /// The user wants the box for a message, although the question still waits.
    pub(super) fn leave_answer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.end_answer(window, cx);
        self.answer_box.note = None;
    }

    /// Where the files of the message are that the user writes.
    pub(super) fn draft_files(&mut self) -> &mut Vec<Attachment> {
        match self.answer_box.is_open() {
            true => &mut self.answer_box.draft.get_or_insert_default().attachments,
            false => &mut self.attachments,
        }
    }

    /// Takes a message back that wasn't sent, if the box is for an answer now. It comes after that.
    pub(super) fn put_aside(&mut self, text: &str, kept: &[Kept]) -> bool {
        if self.answer_box.is_open() {
            let draft = self.answer_box.draft.get_or_insert_default();
            draft.text = joined(text, &draft.text);
            draft.kept.splice(0..0, kept.iter().cloned());
        }
        self.answer_box.is_open()
    }

    /// All words that weren't sent, for when the chat is left.
    pub(super) fn take_draft(&mut self, cx: &gpui::App) -> SharedString {
        let typed = self.composer.read(cx).value();
        let AnswerBox { draft, sent, returned, .. } = std::mem::take(&mut self.answer_box);
        let Draft { text, editing, .. } = draft.unwrap_or_default();
        let before = editing.map_or(text.into(), Editing::into_draft);
        let now = self.editing.take().map_or(typed, Editing::into_draft);
        let answer = sent.and_then(|(_, words)| words).or(returned).unwrap_or_default();
        match before.is_empty() && answer.is_empty() {
            true => now,
            false => joined(&joined(&before, &answer), &now).into(),
        }
    }

    /// The line in the box about words that are there, or that will come back.
    pub(super) fn answer_line(&self, theme: Theme) -> Option<Div> {
        let text = match (&self.answer_box.note, &self.answer_box.draft) {
            (Some(Note::Returned), _) => "Your answer may not have arrived. Send it again.",
            (Some(Note::Late(_)), _) => "The question is over. What you typed goes out as a message now.",
            (None, Some(_)) => "Your draft comes back once you have answered.",
            (None, None) => return None,
        };
        Some(div().px_2().text_xs().text_color(theme.muted).child(text))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_empty_box_takes_the_answer() {
        assert_eq!(next(None, None, true), Step::Stay);
        assert_eq!(next(None, Some("a"), true), Step::Take);
        assert_eq!(next(Some("a"), Some("a"), true), Step::Stay);
        assert_eq!(next(Some("a"), Some("a"), false), Step::Stay, "while the user types");
        assert_eq!(next(Some("a"), None, true), Step::End);
        assert_eq!(next(Some("a"), Some("b"), true), Step::Take, "the next question");
    }

    #[test]
    fn words_never_change_what_they_are_for() {
        // A draft doesn't become an answer.
        assert_eq!(next(None, Some("a"), false), Step::Stay);
        // An answer doesn't go to the next question.
        assert_eq!(next(Some("a"), Some("b"), false), Step::End);
        assert_eq!(next(Some("a"), None, false), Step::End);
    }

    #[test]
    fn an_answer_that_hermes_did_not_take_comes_back() {
        let mut answers = AnswerBox::default();
        answers.send("a", "Friday");
        answers.settle("b", false);
        assert_eq!(answers.returned, None, "that was another question");
        answers.settle("a", false);
        assert_eq!((answers.sent.take(), answers.returned.take()), (None, Some("Friday".into())));
        answers.send("a", "Friday");
        answers.settle("a", true);
        assert_eq!((answers.sent.take(), answers.returned.take()), (Some(("a".into(), None)), None));
        // Choices have no words.
        answers.send("a", "");
        answers.settle("a", false);
        assert_eq!(answers.returned, None);
    }

    #[test]
    fn enter_waits_after_the_box_changed() {
        let mut answers = AnswerBox::default();
        assert!(!answers.has_just_changed());
        answers.note = Some(Note::Late(Instant::now()));
        assert!(answers.has_just_changed());
        answers.note = Some(Note::Late(Instant::now() - LOOK * 2));
        assert!(!answers.has_just_changed());
        answers.note = Some(Note::Returned);
        assert!(!answers.has_just_changed());
    }

    #[test]
    fn joins_what_is_there() {
        assert_eq!(joined("one\n", "two"), "one\n\ntwo");
        assert_eq!((joined("", "two"), joined("one", " ")), ("two".into(), "one".into()));
    }
}
