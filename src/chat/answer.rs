//! What the message box is for while Hermes asks a question. If it is empty, it takes the answer, and looks like
//! the card. What was there before stays a message until the user puts it aside, so that no draft goes out as an
//! answer. In the same way, an answer that comes too late never goes out as a message without a word about it. One
//! that Hermes may have already stays out of the box, so that it isn't sent twice.

use super::{ChatView, follow::Correction, guard::LOOK, rewrite::Editing, side};
use crate::{
    attachment::Attachment,
    goal::Kind,
    ids::RequestId,
    quote::Quote,
    refs::Kept,
    theme::{Theme, title_tooltip},
    transcript::Prompt,
    voice::{Dictates, Meant, dictate::Said},
};
use gpui::{Context, Div, SharedString, Window, div, prelude::*};
use gpui_kit::component::{
    Disableable, Sizable,
    button::{Button, ButtonVariants},
};
use std::time::Instant;

pub(super) const NO_FILES: &str = "An answer can't have files. Attach them once you have answered.";

#[derive(Default)]
pub(super) struct AnswerBox {
    /// The question that the box takes the answer for. Without one, it takes a message.
    question: Option<RequestId>,
    /// The question that was there when the chat was drawn last.
    asked: Option<RequestId>,
    /// What was in the box before, which comes back after the answer.
    draft: Option<Draft>,
    /// The question that the user answered from the box, and the words of the answer until Hermes has it.
    sent: Option<(RequestId, Option<String>)>,
    /// The question and the words of one that Hermes didn't take, which go back into the box.
    returned: Option<(RequestId, String)>,
    /// The question whose answer Hermes may have, since no confirmation came.
    unsure: Option<RequestId>,
    /// The words of answers that Hermes may have, for questions that are over. They wait for the user.
    kept: String,
    /// What to know about the words in the box.
    note: Option<Note>,
}

/// What became of an answer.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum Receipt {
    Taken,
    /// Hermes did nothing with it.
    Refused,
    /// Nobody knows whether it arrived.
    Lost,
}

/// What the user wrote and didn't send, for when the chat is left.
#[derive(Default)]
pub struct Unsent {
    /// How the chat is called.
    pub title: SharedString,
    pub text: SharedString,
    /// Answers that Hermes may have.
    pub answers: String,
    /// The files that go with the text.
    pub attachments: Vec<Attachment>,
    /// The message that it answers.
    pub quote: Option<Quote>,
    /// The questions on the side, with their answers. Hermes has none of it.
    pub side: side::Kept,
    /// What the user wrote to subagents.
    pub corrections: Vec<Correction>,
    /// The words of a goal or loop that didn't start.
    pub goal: Option<(Kind, String)>,
    /// What the user said, and isn't written down yet.
    pub said: Option<Said>,
}

impl Unsent {
    pub fn is_empty(&self) -> bool {
        let is_empty = self.text.is_empty() && self.answers.is_empty() && self.attachments.is_empty();
        let has_more = self.quote.is_some() || self.said.is_some() || self.goal.is_some();
        is_empty && !has_more && self.side.is_empty() && self.corrections.is_empty()
    }

    /// What belongs to the user's next message in any chat, and what only makes sense in the chat where it was.
    pub fn split(self) -> (Self, Self) {
        let Self { title, text, answers, attachments, quote: _, side, corrections, goal, said } = self;
        let words = Self { title: title.clone(), text, attachments, said, ..Self::default() };
        (words, Self { title, answers, side, corrections, goal, ..Self::default() })
    }

    /// The title of the chat, if something that the user said there is only in this.
    pub fn title_if_said(&self) -> Option<SharedString> {
        self.said.as_ref().map(|_| self.title.clone())
    }
}

#[derive(Debug, PartialEq)]
enum Note {
    /// They were meant for a question that is over since then.
    Late(Instant),
    /// They are an answer that may not have arrived.
    Returned,
    /// The box has a change of a waiting message again, so they come back after it.
    Behind,
    /// They were said for a change that the user has ended since then.
    Ended(Instant),
    /// They were said for something else than the change that is in the box, so they come back after it.
    Waits,
}

/// A message that isn't finished.
#[derive(Default)]
struct Draft {
    text: String,
    attachments: Vec<Attachment>,
    kept: Vec<Kept>,
    quote: Option<Quote>,
    editing: Option<Editing>,
}

impl Draft {
    /// Adds words that were dictated to what they were `meant` for: the change that is in it, or the message behind that.
    fn add(&mut self, meant: &Meant, words: &str) {
        match self.editing.as_mut().filter(|editing| editing.meant() != *meant) {
            Some(editing) => editing.draft = joined(&editing.draft, words).into(),
            None => self.text = joined(&self.text, words),
        }
    }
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
fn next(current: Option<&RequestId>, asked: Option<&RequestId>, is_empty: bool) -> Step {
    match (current, asked) {
        (current, asked) if current == asked => Step::Stay,
        (_, Some(_)) if is_empty => Step::Take,
        (Some(_), _) => Step::End,
        (None, _) => Step::Stay,
    }
}

/// Where words go that the user dictated.
#[derive(Debug, PartialEq)]
enum Place {
    Box,
    /// Into the box, but the question or the change that they were meant for is over.
    Late,
    /// To what comes back after the answer or the change.
    Aside,
}

/// Finds the place for words that are `meant` for something, if the box is for `current`, and the question `asked` waits
/// now.
fn place(meant: &Meant, current: &Meant, asked: Option<&RequestId>) -> Place {
    match (meant, current) {
        _ if meant == current => Place::Box,
        // The user took the box back for a message.
        (Meant::Answer(question), Meant::Message) if Some(question) == asked => Place::Box,
        (_, Meant::Message) => Place::Late,
        _ => Place::Aside,
    }
}

/// Two texts of the user as one, with an empty line between them.
pub fn joined(first: &str, second: &str) -> String {
    [first.trim(), second.trim()].into_iter().filter(|it| !it.is_empty()).collect::<Vec<_>>().join("\n\n")
}

impl AnswerBox {
    /// Whether the box takes an answer.
    pub fn is_open(&self) -> bool {
        self.question.is_some()
    }

    /// The edit that waits behind the answer.
    pub fn put_aside_edit(&self) -> Option<&Editing> {
        self.draft.as_ref()?.editing.as_ref()
    }

    /// Its words and files, and what it answers.
    pub fn put_aside_words(&self) -> Option<(String, Vec<Kept>, Option<Quote>)> {
        let draft = self.draft.as_ref().filter(|it| it.editing.is_some())?;
        Some((draft.text.clone(), draft.kept.clone(), draft.quote.clone()))
    }

    /// What was typed for a question before is back in the box.
    pub fn edit_ended(&mut self) {
        match self.note {
            Some(Note::Behind) => self.note = Some(Note::Late(Instant::now())),
            Some(Note::Waits) => self.note = None,
            _ => {}
        }
    }

    /// Whether what the user typed was meant for something else a moment ago.
    fn has_just_changed(&self) -> bool {
        matches!(self.note, Some(Note::Late(since) | Note::Ended(since)) if since.elapsed() < LOOK)
    }

    /// The user answered this question from the box.
    pub fn send(&mut self, question: &RequestId, words: &str) {
        self.sent = Some((question.clone(), (!words.is_empty()).then(|| words.to_owned())));
        self.note = None;
    }

    /// Hermes took the answer to this question, or not. Then its words go back to the user.
    pub fn settle(&mut self, question: &RequestId, receipt: Receipt) {
        match receipt {
            Receipt::Taken => _ = self.unsure.take_if(|id| *id == *question),
            // Another try may be refused only because the one before arrived.
            Receipt::Refused => {}
            Receipt::Lost => self.unsure = Some(question.clone()),
        }
        let Some((_, words)) = self.sent.as_mut().filter(|(id, _)| *id == *question) else { return };
        let words = words.take();
        if receipt != Receipt::Taken {
            (self.sent, self.returned) = (None, words.map(|words| (question.clone(), words)));
        }
    }

    fn may_have(&self, question: &RequestId) -> bool {
        self.unsure.as_ref() == Some(question)
    }

    fn keep(&mut self, words: &str) {
        self.kept = joined(&self.kept, words);
    }

    /// The words that go back into the box now, while the question `asked` waits. Those that Hermes may have don't,
    /// if they would go out as a message, and none becomes the answer to another question.
    fn take_returned(&mut self, asked: Option<&RequestId>) -> Option<String> {
        let (question, words) = self.returned.take()?;
        let is_waiting = asked == Some(&question);
        let is_for_other = self.question.as_ref().is_some_and(|id| *id != question);
        if is_for_other || !is_waiting && self.may_have(&question) {
            self.keep(&words);
            return None;
        }
        let is_answer = is_waiting && self.is_open();
        self.note = Some(if is_answer { Note::Returned } else { Note::Late(Instant::now()) });
        Some(words)
    }

    /// Keeps what is in the box out of it, if that is an answer to this question that Hermes may have.
    fn holds_back(&mut self, question: &RequestId, typed: &str) -> bool {
        let is_held = self.note == Some(Note::Returned) && self.may_have(question);
        if is_held {
            self.keep(typed);
            self.note = None;
        }
        is_held
    }
}

impl ChatView {
    /// What the box says while it is empty, and where there is little space.
    pub(super) fn placeholders(&self) -> (SharedString, SharedString) {
        match self.answer_box.is_open() {
            true => ("Type your answer…".into(), "Answer…".into()),
            false if self.is_changing_queued() => ("Change the waiting message…".into(), "Change…".into()),
            false if self.is_permanent => (format!("Message {}", self.title).into(), "Message".into()),
            false => (format!("Message {}", self.key.profile).into(), "Message".into()),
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
        let has_draft =
            self.has_files() || self.attaching > 0 || self.editing.is_some() || self.quote.is_some();
        !has_draft && !self.is_preparing && self.composer.read(cx).value().is_empty()
    }

    /// Follows the question that waits.
    pub(super) fn update_answer_box(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.drop_returned(window, cx);
        let asked = self.question().map(|prompt| prompt.id.clone());
        if self.answer_box.asked != asked {
            // They are places in the list of the other question.
            self.picks.clear();
            self.answer_box.asked = asked.clone();
        }
        if let Some(words) = self.answer_box.take_returned(asked.as_ref()) {
            let text = joined(&words, &self.composer.read(cx).value());
            self.write(text, window, cx);
        }
        let is_empty = self.is_box_empty(cx);
        match next(self.answer_box.question.as_ref(), asked.as_ref(), is_empty) {
            Step::Stay => {}
            Step::Take => self.answer_box.question = asked,
            Step::End => self.end_answer(window, cx),
        }
        if self.composer.read(cx).value().is_empty() {
            self.answer_box.note = None;
        }
    }

    /// Fills the box, with the cursor at the end.
    pub(super) fn write(&mut self, text: String, window: &mut Window, cx: &mut Context<Self>) {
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
            quote: self.quote.take(),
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
        let mut typed = self.composer.read(cx).value();
        if self.answer_box.holds_back(&question, &typed) {
            typed = SharedString::default();
            self.write(String::new(), window, cx);
        }
        // What was typed after the answer went out is a new message. Its words stay until Hermes says that it has them.
        let is_new = self.answer_box.sent.as_ref().is_some_and(|(id, _)| *id == question);
        if !is_new && !typed.trim().is_empty() {
            self.answer_box.note = Some(Note::Late(Instant::now()));
        }
        self.attach_error.take_if(|error| **error == *NO_FILES);
        let Some(mut draft) = self.answer_box.draft.take() else { return };
        if let Some(editing) = draft.editing.as_mut().filter(|it| it.waiting().is_some())
            && !typed.trim().is_empty()
        {
            // An answer never becomes a part of the change.
            editing.draft = joined(&editing.draft, &typed).into();
            typed = SharedString::default();
            self.answer_box.note = Some(Note::Behind);
        }
        self.attachments.splice(0..0, draft.attachments);
        self.kept.splice(0..0, draft.kept);
        self.quote = self.quote.take().or(draft.quote);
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
        let (editing, attachments) = match self.answer_box.is_open() {
            true => {
                let draft = self.answer_box.draft.get_or_insert_default();
                (&mut draft.editing, &mut draft.attachments)
            }
            false => (&mut self.editing, &mut self.attachments),
        };
        let changed = editing.as_mut().filter(|it| it.waiting().is_some());
        changed.map_or(attachments, |editing| &mut editing.attachments)
    }

    /// Takes a message back that wasn't sent, if the box is for an answer or for a change of a waiting message now. It
    /// comes after that.
    pub(super) fn put_aside(&mut self, text: &str, kept: &[Kept], quote: &Option<Quote>) -> bool {
        let put_aside = self.answer_box.draft.as_mut().and_then(|it| it.editing.as_mut());
        let mut editing = self.editing.as_mut().or(put_aside);
        if let Some(editing) = editing.take_if(|it| it.waiting().is_some()) {
            editing.draft = joined(text, &editing.draft).into();
            editing.kept.splice(0..0, kept.iter().cloned());
            editing.quote = editing.quote.take().or(quote.clone());
            return true;
        }
        if self.answer_box.is_open() {
            let draft = self.answer_box.draft.get_or_insert_default();
            draft.text = joined(text, &draft.text);
            draft.kept.splice(0..0, kept.iter().cloned());
            draft.quote = draft.quote.take().or(quote.clone());
        }
        self.answer_box.is_open()
    }

    /// What the text in the box is for now.
    pub(super) fn composer_is_for(&self) -> Meant {
        match &self.answer_box.question {
            Some(question) => Meant::Answer(question.clone()),
            None => self.editing.as_ref().map(Editing::meant).unwrap_or_default(),
        }
    }

    /// Whether words that were dictated go into the box now. They never become a part of something else than what they
    /// were said for, and never go out as a message without a word about it. If not, this keeps them.
    pub(super) fn takes_dictated(&mut self, meant: &Meant, words: &str) -> bool {
        let asked = self.question().map(|prompt| &prompt.id);
        let current = self.composer_is_for();
        match place(meant, &current, asked) {
            Place::Box => return true,
            Place::Late => {
                let now = Instant::now();
                let is_answer = matches!(meant, Meant::Answer(_));
                self.answer_box.note = Some(if is_answer { Note::Late(now) } else { Note::Ended(now) });
                return true;
            }
            Place::Aside => {}
        }
        if let (Meant::Change(_) | Meant::Rewrite(_), Some(editing)) = (&current, &mut self.editing) {
            editing.draft = joined(&editing.draft, words).into();
            let is_answer = matches!(meant, Meant::Answer(_));
            self.answer_box.note = Some(if is_answer { Note::Behind } else { Note::Waits });
        } else {
            self.answer_box.draft.get_or_insert_default().add(meant, words);
        }
        false
    }

    /// All words that weren't sent, for when the chat is left.
    pub(super) fn take_draft(&mut self, cx: &gpui::App) -> Unsent {
        let mut typed = self.composer.read(cx).value();
        let mut answers = std::mem::take(&mut self.answer_box);
        if answers.question.clone().is_some_and(|question| answers.holds_back(&question, &typed)) {
            typed = SharedString::default();
        }
        // An answer that is on its way may arrive.
        let sent = answers.sent.take().and_then(|(_, words)| words);
        if let Some(words) = sent.or(answers.returned.take().map(|(_, words)| words)) {
            answers.keep(&words);
        }
        let Draft { text, editing, attachments, quote, .. } = answers.draft.unwrap_or_default();
        let put_aside = (text.into(), attachments, quote);
        let (before, mut files, first) = editing.map_or(put_aside, Editing::into_draft);
        let typed = (typed, std::mem::take(&mut self.attachments), self.quote.take());
        let (now, others, quote) = self.editing.take().map_or(typed, Editing::into_draft);
        files.extend(others);
        let text = if before.is_empty() { now } else { joined(&before, &now).into() };
        let (said, dictated) = self.speech.dictation.take();
        let text = dictated.map_or(text.clone(), |dictated| joined(&text, &dictated).into());
        let (quote, side, corrections) = (quote.or(first), self.take_side(cx), self.follow.take(cx));
        let (title, answers, goal) = (self.title.clone(), answers.kept, self.goal_draft(cx));
        Unsent { title, text, answers, attachments: files, quote, side, corrections, goal, said }
    }

    /// Files of an earlier message that go with the next one.
    pub fn take_kept_files(&mut self) -> Vec<Kept> {
        std::mem::take(&mut self.kept)
    }

    /// The user goes on with what was written in another chat, and with these files.
    pub fn go_on_with(&mut self, files: Vec<Kept>, window: &mut Window, cx: &mut Context<Self>) {
        self.kept = files;
        let text = self.composer.read(cx).value().to_string();
        self.write(text, window, cx);
    }

    /// Whether the user wrote or added something here that Hermes doesn't have for sure.
    pub fn has_unsent(&self, cx: &gpui::App) -> bool {
        let answers = &self.answer_box;
        let has_files = !self.attachments.is_empty() || !self.kept.is_empty();
        let has_answer = answers.draft.is_some() || answers.sent.is_some() || answers.returned.is_some();
        let has_text = !self.composer.read(cx).value().trim().is_empty() || !answers.kept.is_empty();
        has_text
            || has_files
            || has_answer
            || self.has_words()
            || self.editing.is_some()
            || self.is_sending()
            || self.has_side_draft(cx)
            || self.has_side_questions()
            || self.follow.has_words(cx)
            || self.goal_draft(cx).is_some()
    }

    /// Takes back what wasn't sent the last time.
    pub fn set_unsent(&mut self, unsent: Unsent, window: &mut Window, cx: &mut Context<Self>) {
        self.set_draft(unsent.text, window, cx);
        self.answer_box.kept = unsent.answers;
        self.attachments = unsent.attachments;
        self.quote = unsent.quote;
        self.speech.dictation.put_back(unsent.said);
        self.set_side(unsent.side, window, cx);
        self.restore_corrections(unsent.corrections, window, cx);
        self.set_goal_draft(unsent.goal, window, cx);
    }

    /// Puts words that were meant for something else before the message that the user writes.
    pub(super) fn take_words(&mut self, words: &str, window: &mut Window, cx: &mut Context<Self>) {
        if !self.put_aside(words, &[], &None) {
            let text = joined(words, &self.composer.read(cx).value());
            self.write(text, window, cx);
        }
        self.focus(window, cx);
        cx.notify();
    }

    /// The answers that Hermes may have. They go into the box only by a click, so that Enter alone sends none twice.
    pub(super) fn kept_line(&self, theme: Theme, cx: &mut Context<Self>) -> Option<Div> {
        let words = &self.answer_box.kept;
        if words.is_empty() {
            return None;
        }
        let line = words.split_whitespace().collect::<Vec<_>>().join(" ");
        let reuse = Button::new("reuse-answer").outline().xsmall().label("Use again");
        let reuse = reuse.tooltip("Put it into the message box").disabled(self.is_preparing).on_click(
            cx.listener(|this, _, window, cx| {
                let words = std::mem::take(&mut this.answer_box.kept);
                let text = joined(&words, &this.composer.read(cx).value());
                this.write(text, window, cx);
                this.focus(window, cx);
                cx.notify();
            }),
        );
        let dismiss = Button::new("dismiss-answer").ghost().xsmall().label("Dismiss");
        let dismiss = dismiss.on_click(cx.listener(|this, _, _, cx| {
            this.answer_box.kept.clear();
            cx.notify();
        }));
        let answer = div().id("kept-answer").flex_1().min_w_0().truncate().text_color(theme.text);
        let answer = answer.tooltip(title_tooltip(words.clone().into())).child(line);
        let row = div().flex().items_center().gap_2().child(answer).child(reuse).child(dismiss);
        let lines = div().px_2().flex().flex_col().gap_1().text_xs().text_color(theme.muted);
        Some(lines.child("Hermes may have this answer already:").child(row))
    }

    /// The line in the box about words that are there, or that will come back.
    pub(super) fn answer_line(&self, theme: Theme) -> Option<Div> {
        let text = match (&self.answer_box.note, &self.answer_box.draft) {
            (Some(Note::Returned), _) => "Your answer may not have arrived. Send it again.",
            (Some(Note::Late(_)), _) => "The question is over. What you typed goes out as a message now.",
            (Some(Note::Behind), _) => "The question is over. What you typed comes back after this change.",
            (Some(Note::Ended(_)), _) => "The change is over. What you said goes out as a message now.",
            (Some(Note::Waits), _) => "What you said comes back after this change.",
            (None, Some(draft)) if draft.editing.is_some() => {
                "Your change comes back once you have answered."
            }
            (None, Some(_)) => "Your draft comes back once you have answered.",
            (None, None) => return None,
        };
        Some(div().px_2().text_xs().text_color(theme.muted).child(text))
    }
}

#[cfg(test)]
mod tests {
    use super::{super::rewrite::Target, *};

    #[test]
    fn an_empty_box_takes_the_answer() {
        assert_eq!(next(None, None, true), Step::Stay);
        assert_eq!(next(None, Some(&"a".into()), true), Step::Take);
        assert_eq!(next(Some(&"a".into()), Some(&"a".into()), true), Step::Stay);
        assert_eq!(next(Some(&"a".into()), Some(&"a".into()), false), Step::Stay, "while the user types");
        assert_eq!(next(Some(&"a".into()), None, true), Step::End);
        assert_eq!(next(Some(&"a".into()), Some(&"b".into()), true), Step::Take, "the next question");
    }

    #[test]
    fn a_draft_leaves_its_chat_without_what_belongs_there() {
        let file = Attachment {
            key: "k".into(),
            name: "plan.txt".into(),
            bytes: Default::default(),
            image_type: None,
            picture: None,
            path: None,
        };
        let goal = Some((Kind::Goal, "Sort the shed".to_owned()));
        let draft = Unsent {
            text: "Bring the ladder".into(),
            answers: "Yes".into(),
            attachments: vec![file],
            goal,
            ..Unsent::default()
        };
        let (words, rest) = draft.split();
        assert_eq!((&*words.text, &*words.attachments[0].name), ("Bring the ladder", "plan.txt"));
        assert!(words.answers.is_empty() && words.goal.is_none());
        assert_eq!((&*rest.answers, rest.goal.unwrap().1.as_str()), ("Yes", "Sort the shed"));
        assert!(rest.text.is_empty() && rest.attachments.is_empty(), "nothing is in two places");
        let (words, rest) = Unsent::default().split();
        assert!(words.is_empty() && rest.is_empty());
    }

    #[test]
    fn words_never_change_what_they_are_for() {
        // A draft doesn't become an answer.
        assert_eq!(next(None, Some(&"a".into()), false), Step::Stay);
        // An answer doesn't go to the next question.
        assert_eq!(next(Some(&"a".into()), Some(&"b".into()), false), Step::End);
        assert_eq!(next(Some(&"a".into()), None, false), Step::End);
    }

    #[test]
    fn dictated_words_stay_with_what_they_were_said_for() {
        let (id_a, message) = (RequestId::from("a"), Meant::Message);
        let (a, b) = (Meant::Answer(id_a.clone()), Meant::Answer("b".into()));
        let (change, rewrite) = (Meant::Change("one".into()), Meant::Rewrite(7));
        let (asks_a, asks_b) = (Some(&id_a), Some(&RequestId::from("b")));
        for same in [&message, &a, &change, &rewrite] {
            assert_eq!(place(same, same, None), Place::Box);
        }
        assert_eq!(place(&message, &a, asks_a), Place::Aside, "a message, and Hermes asked meanwhile");
        assert_eq!(
            place(&a, &b, asks_b),
            Place::Aside,
            "Hermes gave up on the question, and asks another one"
        );
        assert_eq!(place(&a, &message, None), Place::Late, "the question is over");
        assert_eq!(place(&a, &message, asks_b), Place::Late, "and the box has a draft");
        assert_eq!(place(&a, &message, asks_a), Place::Box, "the user wants the box for a message");
        for edit in [&change, &rewrite] {
            assert_eq!(place(&message, edit, None), Place::Aside, "the user began a change meanwhile");
            assert_eq!(place(edit, &message, None), Place::Late, "the user ended the change");
            assert_eq!(place(edit, &a, asks_a), Place::Aside, "the change waits behind an answer");
        }
        assert_eq!(place(&change, &Meant::Change("two".into()), None), Place::Aside);
    }

    #[test]
    fn dictated_words_find_the_change_or_the_message_behind_it() {
        let editing = Editing {
            of: Target::Last { row: 7, last: None },
            draft: "New".into(),
            attachments: Vec::new(),
            kept: Vec::new(),
            quote: None,
        };
        let mut draft = Draft { text: "Old".into(), editing: Some(editing), ..Draft::default() };
        draft.add(&Meant::Rewrite(7), "and more");
        draft.add(&Meant::Message, "words");
        assert_eq!(draft.text, "Old\n\nand more");
        assert_eq!(draft.editing.unwrap().draft, "New\n\nwords");
        let mut draft = Draft::default();
        draft.add(&Meant::Change("one".into()), "words");
        assert_eq!(draft.text, "words", "the change is over");
    }

    #[test]
    fn an_answer_that_hermes_did_not_take_comes_back() {
        let mut answers = waiting("a");
        answers.send(&"a".into(), "Friday");
        answers.settle(&"b".into(), Receipt::Refused);
        assert_eq!(answers.take_returned(Some(&"a".into())), None, "that was another question");
        answers.settle(&"a".into(), Receipt::Refused);
        assert_eq!(answers.take_returned(Some(&"a".into())), Some("Friday".into()));
        assert_eq!((answers.sent.take(), &answers.note), (None, &Some(Note::Returned)));
        answers.send(&"a".into(), "Friday");
        answers.settle(&"a".into(), Receipt::Taken);
        assert_eq!((answers.sent.take(), answers.take_returned(None)), (Some(("a".into(), None)), None));
        // Choices have no words.
        answers.send(&"a".into(), "");
        answers.settle(&"a".into(), Receipt::Refused);
        assert_eq!(answers.take_returned(Some(&"a".into())), None);
        // Somebody else answered first, so Hermes surely doesn't have it.
        answers.send(&"a".into(), "Friday");
        answers.settle(&"a".into(), Receipt::Refused);
        assert_eq!(answers.take_returned(None), Some("Friday".into()));
        assert!(matches!(answers.note, Some(Note::Late(_))) && answers.kept.is_empty());
    }

    #[test]
    fn an_answer_that_hermes_may_have_stays_out_of_the_box() {
        // Its confirmation is lost, and the question still seems to wait.
        let mut answers = waiting("a");
        answers.send(&"a".into(), "Friday");
        answers.settle(&"a".into(), Receipt::Lost);
        assert_eq!(answers.take_returned(Some(&"a".into())), Some("Friday".into()));
        assert!(answers.note == Some(Note::Returned) && answers.kept.is_empty());
        // It is sent again, and Hermes says that it is answered.
        answers.send(&"a".into(), "Friday");
        answers.settle(&"a".into(), Receipt::Refused);
        assert_eq!((answers.take_returned(None), &*answers.kept), (None, "Friday"));

        // The question is over, or another one waits, before the user sends it again.
        let mut answers = waiting("a");
        answers.send(&"a".into(), "Friday");
        answers.settle(&"a".into(), Receipt::Lost);
        answers.take_returned(Some(&"a".into())).unwrap();
        assert!(answers.holds_back(&"a".into(), "Friday night"));
        assert_eq!((&*answers.kept, &answers.note), ("Friday night", &None));

        // That is known before the words are back.
        let mut answers = waiting("a");
        answers.send(&"a".into(), "Friday");
        answers.settle(&"a".into(), Receipt::Lost);
        answers.question = Some("b".into());
        assert_eq!((answers.take_returned(Some(&"b".into())), &*answers.kept), (None, "Friday"));

        // A choice was lost, and then words are typed.
        let mut answers = waiting("a");
        answers.settle(&"a".into(), Receipt::Lost);
        answers.send(&"a".into(), "Friday");
        answers.settle(&"a".into(), Receipt::Refused);
        assert_eq!((answers.take_returned(None), &*answers.kept), (None, "Friday"));
    }

    #[test]
    fn only_words_that_hermes_may_have_are_held_back() {
        let mut answers = waiting("a");
        assert!(!answers.holds_back(&"a".into(), "Friday"), "it never went out");
        answers.send(&"a".into(), "Friday");
        answers.settle(&"a".into(), Receipt::Refused);
        answers.take_returned(Some(&"a".into())).unwrap();
        assert!(!answers.holds_back(&"a".into(), "Friday"), "Hermes refused it");
        // It arrived the second time, and what is typed after that is new.
        answers.settle(&"a".into(), Receipt::Lost);
        answers.settle(&"a".into(), Receipt::Taken);
        answers.note = Some(Note::Returned);
        assert!(!answers.holds_back(&"a".into(), "Thanks") && answers.kept.is_empty());
        // The answer to one question never becomes that to the next one.
        answers.send(&"a".into(), "Friday");
        answers.settle(&"a".into(), Receipt::Refused);
        answers.question = Some("b".into());
        assert_eq!((answers.take_returned(Some(&"b".into())), &*answers.kept), (None, "Friday"));
    }

    fn waiting(question: &str) -> AnswerBox {
        AnswerBox { question: Some(question.into()), ..Default::default() }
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

    #[test]
    fn says_what_a_late_answer_is_once_it_is_back() {
        let mut answers = waiting("a");
        answers.note = Some(Note::Behind);
        answers.edit_ended();
        // Enter was meant for the change a moment ago.
        assert!(matches!(answers.note, Some(Note::Late(_))) && answers.has_just_changed());
        answers.note = None;
        answers.edit_ended();
        assert_eq!(answers.note, None);
    }
}
