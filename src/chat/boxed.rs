//! The box around a notice about a task, or a message of another agent, and the turn that it started. The list draws one
//! entry at a time, so each entry draws its own part of the frame. A folded box shows only its head, the notices or one line
//! about the message. It is open from the start if the answer is for the user, and else once they or a need open it.
//!
//! The answer of another agent is such a line too, with nothing but itself in its box, if the message that it answers is
//! folded away.

use super::{ChatKey, ChatView, entry::is_shown};
use crate::{
    preferences::Preferences,
    theme::Theme,
    transcript::{Entry, Item, Need, Transcript, Unsure},
};
use gpui::{App, Context, Div, Global, Rems, div, prelude::*, rems};
use std::collections::HashMap;

/// How far the frame of a part goes on where another part is next to it, so that the corners aren't seen there.
const BEYOND: Rems = rems(1.);

/// The box that an entry is in, by the places of its entries.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Place {
    /// The notice or the message, which begins the box and names it.
    pub head: usize,
    /// The first entry below the head that is drawn.
    pub answer: Option<usize>,
    /// The last entry that is drawn, unless the box is folded.
    pub last: usize,
    /// What comes after the box, or the end of the chat.
    end: usize,
}

/// Finds the box of an entry, if it is in one. Hermes gives each notice about a task a turn of its own: `_kind` in
/// `gateway/session_queue_batch.py` joins it with nothing, and `queued_controls` lets nobody push it into a turn. So no
/// two of them share a box, and neither do messages of agents.
fn place(entries: &[Entry], index: usize, is_shown: impl Fn(&Item) -> bool) -> Option<Place> {
    if entries[index].item.is_alone() {
        return None;
    }
    let is_head = |index: usize| matches!(entries[index].item, Item::Task(_) | Item::Letter(_));
    let is_start = |index: usize| {
        let Entry { item, is_start, .. } = &entries[index];
        *is_start || item.is_message() || matches!(item, Item::News { .. } | Item::Ended(_))
    };
    let own = (0..=index).rev().find(|it| is_head(*it) || is_start(*it)).filter(|it| is_head(*it))?;
    let mut found = Place { head: own, answer: None, last: own, end: entries.len() };
    for (index, entry) in entries.iter().enumerate().skip(own + 1) {
        if is_head(index) || is_start(index) {
            found.end = index;
            break;
        } else if is_shown(&entry.item) && !entry.item.is_alone() {
            found.answer.get_or_insert(index);
            found.last = index;
        }
    }
    Some(found)
}

/// How a notice is drawn as the head of its box.
#[derive(Clone, Copy)]
pub(super) struct Head {
    /// Whether the answer is shown, if there is one.
    pub is_open: Option<bool>,
    /// Hermes works on the answer, and nothing else shows that.
    pub is_working: bool,
    /// The agent had nothing to say about the notice.
    pub is_silent: bool,
    /// How far what is in the box is from its edge.
    pub space: Rems,
}

/// Whether the box of this head is open from the start: what the agent writes there is for the user. The turn of a message
/// of another agent is for that agent, unless a routine sent it.
fn is_for_user(head: &Item) -> bool {
    matches!(head, Item::Task(_)) || matches!(head, Item::Letter(letter) if letter.is_from_routine)
}

/// A box that isn't as it was from the start, or that the user closed although it needed them.
#[derive(Clone)]
struct Fold {
    /// The entry of its head, if that is loaded.
    key: Option<u64>,
    row: Option<i64>,
    head: Item,
    is_open: bool,
    /// What the user closed it in spite of.
    need: Option<Need>,
    /// Whether the message of a routine is shown too, and not only its first line.
    shows_text: bool,
}

#[derive(Clone, Default)]
pub(super) struct Folds(Vec<Fold>);

/// Those of the chats that aren't open.
#[derive(Default)]
struct Left(HashMap<ChatKey, (Folds, Vec<Unsure>)>);

impl Global for Left {}

impl Folds {
    /// Those of a chat that was open before.
    pub(super) fn take(chat: &ChatKey, transcript: &mut Transcript, cx: &mut App) -> Self {
        let (mut folds, unsure) = cx.default_global::<Left>().0.remove(chat).unwrap_or_default();
        folds.forget_keys();
        transcript.unsure = unsure;
        folds
    }

    pub(super) fn leave(&mut self, chat: &ChatKey, transcript: &mut Transcript, cx: &mut App) {
        let left = (std::mem::take(self), std::mem::take(&mut transcript.unsure));
        if !left.0.0.is_empty() || !left.1.is_empty() {
            cx.default_global::<Left>().0.insert(chat.clone(), left);
        }
    }

    fn get(&self, key: u64) -> Option<&Fold> {
        self.0.iter().find(|fold| fold.key == Some(key))
    }

    fn is_open(&self, entry: &Entry) -> bool {
        self.get(entry.key).map_or_else(|| is_for_user(&entry.item), |fold| fold.is_open)
    }

    /// Whether a box opens by itself for this. What the user closed opens only for something else.
    fn opens_for(&self, key: u64, need: &Need) -> bool {
        self.get(key).is_none_or(|fold| !fold.is_open && fold.need.as_ref() != Some(need))
    }

    fn open(&mut self, entry: &Entry) {
        self.set(entry, true, None);
    }

    fn close(&mut self, entry: &Entry, need: Option<Need>) {
        self.set(entry, false, need);
    }

    fn set(&mut self, entry: &Entry, is_open: bool, need: Option<Need>) {
        self.put(entry, is_open, need, self.shows_text(entry.key));
    }

    pub(super) fn shows_text(&self, key: u64) -> bool {
        self.get(key).is_some_and(|fold| fold.shows_text)
    }

    fn toggle_text(&mut self, entry: &Entry) {
        let need = self.get(entry.key).and_then(|fold| fold.need.clone());
        self.put(entry, self.is_open(entry), need, !self.shows_text(entry.key));
    }

    fn put(&mut self, entry: &Entry, is_open: bool, need: Option<Need>, shows_text: bool) {
        self.0.retain(|fold| fold.key != Some(entry.key));
        let is_head = matches!(entry.item, Item::Task(_) | Item::Letter(_) | Item::Ended(_));
        if is_head && (is_open != is_for_user(&entry.item) || need.is_some() || shows_text) {
            let (key, head) = (Some(entry.key), entry.item.clone());
            self.0.push(Fold { key, row: entry.row, head, is_open, need, shows_text });
        }
    }

    /// The chat is read again, which gives its entries other keys.
    pub(super) fn forget_keys(&mut self) {
        self.0.iter_mut().for_each(|fold| fold.key = None);
    }

    /// Finds the heads among the entries. What came live gets the number of its row only now.
    pub(super) fn find(&mut self, entries: &[Entry]) {
        for index in 0..self.0.len() {
            let fold = &self.0[index];
            let is_same = |entry: &&Entry| {
                let is_head = match (&entry.item, &fold.head) {
                    (Item::Ended(ended), Item::Ended(known)) => ended.is_same(known),
                    (item, head) => item == head,
                };
                is_head && (fold.row.is_none() || fold.row == entry.row) && self.get(entry.key).is_none()
            };
            if fold.key.is_none()
                && let Some(entry) = entries.iter().rev().find(is_same)
            {
                (self.0[index].key, self.0[index].row) = (Some(entry.key), entry.row);
            }
        }
    }
}

impl ChatView {
    /// The box that an entry is in, and whether it is folded.
    pub(super) fn boxed(&self, index: usize, cx: &App) -> Option<(Place, bool)> {
        let shows_steps = Preferences::of(cx).shows_steps;
        let entries = self.transcript.entries();
        if matches!(entries[index].item, Item::Ended(_)) {
            let place = Place { head: index, answer: None, last: index, end: index + 1 };
            let is_line = self.folded_messages(index, cx).next().is_some();
            return is_line.then(|| (place, !self.folds.is_open(&entries[index])));
        }
        let place = place(entries, index, |item| is_shown(item, shows_steps))?;
        let head = &entries[place.head];
        // Of a message of another agent, only one line shows, also without an answer.
        let can_fold = place.answer.is_some() || !is_for_user(&head.item);
        Some((place, can_fold && !self.folds.is_open(head)))
    }

    /// The messages to other agents whose answers the notice at `index` has, as far as nobody sees these messages because
    /// they are folded away with the message of an agent.
    pub(super) fn folded_messages(&self, index: usize, cx: &App) -> impl Iterator<Item = usize> {
        let entries = self.transcript.entries();
        let keys = match &entries[index].item {
            Item::Ended(ended) => &*ended.messages,
            _ => &[],
        };
        let places = keys.iter().filter_map(|key| entries.iter().position(|entry| entry.key == *key));
        places.filter(move |place| {
            let found = self.boxed(*place, cx);
            found.is_some_and(|(it, is_folded)| is_folded && matches!(entries[it.head].item, Item::Letter(_)))
        })
    }

    /// Whether there is something of an entry, unless its box is folded.
    pub(super) fn is_shown(&self, index: usize, cx: &App) -> bool {
        let item = &self.transcript.entries()[index].item;
        is_shown(item, Preferences::of(cx).shows_steps) || self.folded_messages(index, cx).next().is_some()
    }

    /// Whether an entry stands in a frame. A line about agents has none.
    pub(super) fn is_framed(&self, (place, is_folded): (Place, bool)) -> bool {
        !is_folded || matches!(self.transcript.entries()[place.head].item, Item::Task(_))
    }

    /// Opens the box that an entry is in. It stays so once it has an answer, if there is none yet.
    pub(super) fn open_box(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some((place, _)) = self.boxed(index, cx) else { return };
        let head = &self.transcript.entries()[place.head];
        if !self.folds.is_open(head) {
            self.folds.open(head);
            self.box_folded(place, cx);
        }
    }

    /// Whether all of a message of another agent is shown once its box is open. One of a routine is a line, since the user
    /// only waits for the answer.
    pub(super) fn shows_letter(&self, index: usize) -> bool {
        let Entry { key, item, .. } = &self.transcript.entries()[index];
        !matches!(item, Item::Letter(letter) if letter.is_from_routine) || self.folds.shows_text(*key)
    }

    pub(super) fn toggle_letter(&mut self, key: u64, cx: &mut Context<Self>) {
        if let Some(entry) = self.transcript.entries().iter().find(|entry| entry.key == key) {
            self.folds.toggle_text(entry);
            self.box_changed(key, cx);
        }
    }

    /// Opens all that hides the text of an entry, which something leads to.
    pub(super) fn reveal(&mut self, index: usize, cx: &mut Context<Self>) {
        self.open_box(index, cx);
        if !self.shows_letter(index) {
            self.toggle_letter(self.transcript.entries()[index].key, cx);
        }
    }

    /// Opens the box of the last turn if that needs the user, unless they closed it in spite of that.
    pub(super) fn open_needed_box(&mut self, cx: &mut Context<Self>) {
        if let Some((index, need)) = self.transcript.need()
            // Nothing of the turn is in the line about an answer.
            && !matches!(self.transcript.entries()[index].item, Item::Ended(_))
            && let Some((place, _)) = self.boxed(index, cx)
            && self.folds.opens_for(self.transcript.entries()[place.head].key, &need)
        {
            self.open_box(index, cx);
        }
    }

    /// Opens or closes the box that a notice or a message of an agent is in, for the user.
    pub(super) fn toggle_box(&mut self, key: u64, cx: &mut Context<Self>) {
        let index = self.transcript.entries().iter().position(|entry| entry.key == key);
        let Some((place, is_folded)) = index.and_then(|index| self.boxed(index, cx)) else { return };
        // What the user looks at stays where it is, also at the end of the chat.
        let top = self.scroller.read(cx).logical_scroll_top();
        if is_folded {
            self.open_box(place.head, cx);
        } else {
            let need = self.transcript.need();
            let need = need.filter(|(index, _)| (place.head..place.end).contains(index));
            self.folds.close(&self.transcript.entries()[place.head], need.map(|(_, need)| need));
            self.box_folded(place, cx);
        }
        self.scroller.update(cx, |scroller, cx| scroller.scroll_to_offset(top, cx));
    }

    /// If the user reads what a closed box hides now, its head comes there instead.
    pub(super) fn show_head(&self, cx: &mut Context<Self>) {
        let scroller = self.scroller.read(cx);
        let index = scroller.logical_scroll_top().item_ix;
        let is_there = scroller.is_scrolled_up() && index < self.transcript.entries().len();
        if let Some((place, true)) = is_there.then(|| self.boxed(index, cx)).flatten()
            && index > place.head
        {
            self.scroller.update(cx, |scroller, cx| scroller.scroll_to_item(place.head, cx));
        }
    }

    fn box_folded(&mut self, place: Place, cx: &mut Context<Self>) {
        self.scroller.update(cx, |scroller, cx| scroller.remeasure_items(place.head..place.end, cx));
        self.remeasure_answers(place, cx);
        self.redraw(cx);
    }

    /// The answers to messages in this box are lines of their own only while it is folded.
    fn remeasure_answers(&self, place: Place, cx: &mut Context<Self>) {
        let entries = self.transcript.entries();
        let keys: Vec<_> = entries[place.head..place.end].iter().map(|entry| entry.key).collect();
        let is_answer =
            |item: &Item| matches!(item, Item::Ended(it) if it.messages.iter().any(|key| keys.contains(key)));
        let answers = entries[place.end..].iter().filter(|entry| is_answer(&entry.item));
        let answers: Vec<_> = answers.map(|entry| entry.key).collect();
        if !answers.is_empty() {
            self.remeasure_all(&answers, cx);
        }
    }

    /// All of the box that an entry is in has another height now.
    pub(super) fn remeasure_box(&self, index: usize, cx: &mut Context<Self>) {
        let place = (index < self.transcript.entries().len()).then(|| self.boxed(index, cx)).flatten();
        if let Some((place, _)) = place {
            self.scroller.update(cx, |scroller, cx| scroller.remeasure_items(place.head..place.end, cx));
            self.remeasure_answers(place, cx);
        }
    }

    /// The end of a box is higher than its middle. So the entry above one that came, changed or went is measured again.
    pub(super) fn remeasure_box_above(&self, index: usize, cx: &mut Context<Self>) {
        let above = (0..index.min(self.transcript.entries().len())).rfind(|it| self.is_shown(*it, cx));
        if let Some(above) = above.filter(|above| self.boxed(*above, cx).is_some()) {
            self.scroller.update(cx, |scroller, cx| scroller.remeasure_items(above..above + 1, cx));
        }
    }

    /// How the notice or the message at `index` is drawn.
    pub(super) fn head(&self, index: usize, space: Rems, cx: &App) -> Head {
        let Some((place, is_folded)) = self.boxed(index, cx) else {
            return Head { is_open: None, is_working: false, is_silent: false, space };
        };
        let is_last = index == place.head && place.end == self.transcript.entries().len();
        let is_closed = is_folded || place.answer.is_none();
        Head {
            is_open: place.answer.map(|_| !is_folded),
            is_working: is_last && is_closed && self.transcript.works_on_last(),
            is_silent: self.transcript.is_silent(index),
            space,
        }
    }
}

/// How far what is in a box is from its edge.
pub(super) fn padding(is_narrow: bool) -> Rems {
    if is_narrow { rems(0.5) } else { rems(0.75) }
}

/// Draws the part of the box that an entry has around its `content`.
pub(super) fn framed(content: Div, index: usize, (place, is_folded): (Place, bool), theme: Theme) -> Div {
    let last = if is_folded { place.head } else { place.last };
    let end = |is_end: bool| if is_end { rems(0.) } else { -BEYOND };
    let frame = div().absolute().left_0().right_0().top(end(index == place.head)).bottom(end(index == last));
    let frame = frame.rounded_md().border_1().border_color(theme.border).bg(theme.panel);
    div()
        .relative()
        .child(div().absolute().inset_0().overflow_hidden().child(frame))
        .child(content.relative())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{kanban::tests::message, transcript::Event};
    use proptest::prelude::*;
    use serde_json::{Value, json};

    fn wake(title: &str) -> String {
        message("completed", title, "work", "\nResult: It is green.")
    }

    fn user(text: &str) -> Value {
        json!({"role": "user", "text": text})
    }

    fn task(title: &str) -> Value {
        json!({"role": "user", "text": wake(title), "display_kind": "internal_notification"})
    }

    fn reply(text: &str) -> Value {
        json!({"role": "assistant", "text": text})
    }

    fn tool() -> Value {
        json!({"role": "tool", "name": "terminal", "tool_call_id": "a", "content": "ok"})
    }

    fn chat(rows: &[Value]) -> Transcript {
        let mut chat = Transcript::default();
        chat.replace(rows);
        chat
    }

    fn live(chat: &mut Transcript, kind: &str, payload: Value) {
        chat.apply(&Event { kind: kind.into(), generation: Some(1), payload, ..Event::default() });
    }

    fn starts(chat: &mut Transcript, title: &str) {
        let text = wake(title);
        let line = text.lines().next().unwrap().to_owned();
        let start = json!({"text": text, "display_text": line, "display_kind": "internal_notification"});
        live(chat, "message.start", start);
    }

    fn writes(chat: &mut Transcript, turn: &str, text: &str) {
        live(chat, "message.delta", json!({"turn_id": turn, "segment": 1, "offset": 0, "text": text}));
    }

    fn ends(chat: &mut Transcript, text: &str) {
        live(chat, "message.complete", json!({"text": text, "status": "complete"}));
    }

    /// Each entry as a sign: `H` for a notice, `a` for what is below it, `.` for what is outside, and `|` before a box.
    fn drawn(chat: &Transcript, shows_steps: bool) -> String {
        let entries = chat.entries();
        let sign = |index: usize| match place(entries, index, |item| is_shown(item, shows_steps)) {
            Some(it) => {
                let start = if it.head == index { "|" } else { "" };
                format!("{start}{}", if index <= it.head { "H" } else { "a" })
            }
            None => ".".into(),
        };
        (0..entries.len()).map(sign).collect()
    }

    /// Where Hermes goes on is neither folded away nor the end of a box.
    #[test]
    fn a_line_about_another_chat_is_in_no_box() {
        let line = json!({"role": "user", "text": "Goes on", "display_kind": "internal_notification",
            "display_metadata": {"continued_session_id": "new"}});
        let rows = [task("One"), reply("Done"), line.clone(), user("Hi"), line.clone()];
        assert_eq!(drawn(&chat(&rows), true), "|Ha...");
        assert_eq!(drawn(&chat(&[task("One"), line.clone(), tool(), reply("Done")]), true), "|H.aa");
        assert_eq!(drawn(&chat(&[task("One"), line, task("Two")]), true), "|H.|H");
    }

    #[test]
    fn a_box_has_the_turn_of_its_notice() {
        let one = [
            user("Hi"),
            reply("Yes"),
            task("One"),
            reply("Look"),
            tool(),
            reply("Done"),
            user("Ok"),
            reply("Yes"),
        ];
        assert_eq!(drawn(&chat(&one), true), "..|Haaa..");
        let place = place(chat(&one).entries(), 4, |_| true).unwrap();
        assert_eq!((place.head, place.answer, place.last, place.end), (2, Some(3), 5, 6));
    }

    #[test]
    fn each_notice_has_a_box_of_its_own() {
        assert_eq!(drawn(&chat(&[task("One"), task("Two"), reply("Yes")]), true), "|H|Ha");
        assert_eq!(drawn(&chat(&[task("One"), reply("Yes"), task("Two"), reply("Yes")]), true), "|Ha|Ha");
        assert_eq!(drawn(&chat(&[user("Hi"), task("One"), task("Two"), user("Ok")]), true), ".|H|H.");
        // The tools of the first stay in its box, also if they aren't shown.
        let hidden = chat(&[task("One"), tool(), task("Two"), reply("Yes")]);
        assert_eq!((drawn(&hidden, true), drawn(&hidden, false)), ("|Ha|Ha".into(), "|Ha|Ha".into()));
        let answers = |chat: &Transcript, shows_steps: bool| {
            let answer =
                |index: usize| place(chat.entries(), index, |item| is_shown(item, shows_steps))?.answer;
            (answer(0), answer(2))
        };
        assert_eq!(answers(&hidden, true), (Some(1), Some(3)));
        assert_eq!(answers(&hidden, false), (None, Some(3)));
        let mut older = chat(&[tool(), task("Two"), reply("Yes")]);
        older.prepend(&[task("One")]);
        assert_eq!((drawn(&older, true), answers(&older, false)), ("|Ha|Ha".into(), (None, Some(3))));
    }

    #[test]
    fn a_live_notice_never_joins_the_box_above() {
        let mut chat = chat(&[user("Hi")]);
        starts(&mut chat, "One");
        ends(&mut chat, "");
        let mut folds = Folds::default();
        folds.close(&chat.entries()[1], None);
        starts(&mut chat, "Two");
        assert_eq!((drawn(&chat, false), chat.works_on_last()), (".|H|H".into(), true));
        writes(&mut chat, "t", "It is green");
        ends(&mut chat, "It is green");
        assert_eq!((drawn(&chat, false), opened(&mut folds, &chat)), (".|H|Ha".into(), vec![2]));
    }

    #[test]
    fn what_the_user_wrote_is_never_in_a_box() {
        let steer = json!({"role": "user", "text": "And red?", "display_kind": "steer"});
        assert_eq!(drawn(&chat(&[task("One"), tool(), steer, reply("Yes")]), true), "|Ha..");
        // What began the next turn isn't shown.
        let hidden = json!({"role": "user", "text": "Setup", "display_kind": "hidden"});
        assert_eq!(drawn(&chat(&[task("One"), reply("Yes"), hidden, tool(), reply("Yes")]), true), "|Ha..");
        // It isn't even listed.
        assert_eq!(drawn(&chat(&[task("One"), reply("Yes"), reply("Something else")]), true), "|Ha.");
        let letter = user("Message from 🤖 Moss (@moss): Is it dry?");
        assert_eq!(drawn(&chat(&[task("One"), reply("Yes"), letter, reply("Yes")]), true), "|Ha|Ha");
        let news = json!({"role": "user", "text": "[A command ended]", "display_kind": "process_complete"});
        assert_eq!(drawn(&chat(&[task("One"), reply("Yes"), news, reply("Yes")]), true), "|Ha..");
    }

    fn letter(text: &str) -> Value {
        user(&format!("Message from 🤖 Moss (@moss): {text}"))
    }

    #[test]
    fn a_message_of_an_agent_has_the_turn_that_it_started() {
        let rows = [
            user("Hi"),
            reply("Yes"),
            letter("Dry?"),
            tool(),
            reply("Yes"),
            user("Ok"),
            tool(),
            reply("Good"),
        ];
        assert_eq!(drawn(&chat(&rows), true), "..|Haa...");
        // Each one is on its own, also without an answer, and apart from the notices.
        assert_eq!(drawn(&chat(&[letter("One"), letter("Two"), reply("Yes")]), true), "|H|Ha");
        assert_eq!(drawn(&chat(&[task("One"), letter("Two"), task("Two"), reply("Yes")]), true), "|H|H|Ha");
        // What another turn wrote, or the user added, isn't in it.
        let steer = json!({"role": "user", "text": "And red?", "display_kind": "steer"});
        assert_eq!(drawn(&chat(&[letter("One"), tool(), steer, reply("Yes")]), true), "|Ha..");
        assert_eq!(drawn(&chat(&[letter("One"), reply("Yes"), reply("Something else")]), true), "|Ha.");
        let ended = user(&crate::dm::tests::notice("p1", "Built"));
        assert_eq!(drawn(&chat(&[letter("One"), reply("Yes"), ended, reply("It is built")]), true), "|Ha..");
        let failed = json!({"role": "assistant", "text": "It failed.", "display_kind": "failed_turn", "display_metadata": {"error": "No"}});
        assert_eq!(drawn(&chat(&[letter("One"), failed, user("Hi")]), true), "|Ha.");
        let mut older = chat(&[tool(), reply("Done")]);
        older.prepend(&[letter("One"), reply("Look")]);
        assert_eq!(drawn(&older, true), "|Haaa");
    }

    #[test]
    fn a_live_message_of_an_agent_opens_only_for_a_need() {
        let mut folds = Folds::default();
        let mut open = chat(&[user("Hi"), reply("Yes")]);
        let text = "Message from 🤖 Moss (@moss): Dry?";
        live(&mut open, "message.start", json!({"user_text": text, "user_submission_id": "x"}));
        writes(&mut open, "t", "I look");
        assert_eq!((drawn(&open, true), open.works_on_last()), ("..|Ha".into(), true));
        assert!(opened(&mut folds, &open).is_empty());
        asks(&mut open, "p");
        assert_eq!(opened(&mut folds, &open), [2]);
        open.settle(&"p".into());
        ends(&mut open, "It is");
        // It stays open when the chat is read again, and only this one.
        open.replace(&[
            user("Hi"),
            reply("Yes"),
            letter("Wet?"),
            reply("No"),
            letter("Dry?"),
            reply("It is"),
        ]);
        folds.forget_keys();
        folds.find(open.entries());
        assert_eq!(opened(&mut folds, &open), [4]);
        // The app joins while that turn runs.
        let mut open = chat(&[user("Hi"), letter("Dry?")]);
        let start = Event {
            kind: "message.start".into(),
            payload: json!({"user_text": text, "user_submission_id": "x"}),
            ..Event::default()
        };
        let writes = Event {
            kind: "message.delta".into(),
            payload: json!({"turn_id": "t", "segment": 1, "offset": 0, "text": "It"}),
            ..Event::default()
        };
        open.join(&json!({"running": true, "pending": []}), &[start, writes], None);
        assert_eq!((drawn(&open, true), open.works_on_last()), (".|Ha".into(), true));
    }

    #[test]
    fn an_opened_answer_stays_open_when_the_chat_is_read_again() {
        let ended = |process: &str| {
            user(&crate::dm::tests::peer_notice(process, "completed normally (exit code 0)", "Yes"))
        };
        let rows = [ended("p1"), reply("Good"), ended("p2")];
        let (mut folds, mut open) = (Folds::default(), chat(&rows));
        folds.open(&open.entries()[0]);
        open.replace(&rows);
        folds.forget_keys();
        folds.find(open.entries());
        assert_eq!(opened(&mut folds, &open), [0]);
        folds.close(&open.entries()[0], None);
        assert!(folds.0.is_empty());
    }

    #[test]
    fn a_failure_is_in_the_box() {
        let failed = json!({"role": "assistant", "text": "It failed.", "display_kind": "failed_turn", "display_metadata": {"error": "No"}});
        assert_eq!(drawn(&chat(&[task("One"), tool(), failed, user("Hi")]), true), "|Haa.");
    }

    #[test]
    fn a_live_box_grows() {
        let mut chat = chat(&[user("Hi"), reply("Yes")]);
        starts(&mut chat, "One");
        assert_eq!((drawn(&chat, true), chat.works_on_last()), ("..|H".into(), true));
        writes(&mut chat, "t", "It is");
        assert_eq!((drawn(&chat, true), chat.works_on_last()), ("..|Ha".into(), true));
        ends(&mut chat, "It is green");
        assert_eq!((drawn(&chat, true), chat.works_on_last()), ("..|Ha".into(), false));
        // The start of the next turn was lost, or it says nothing of its message.
        let start = |chat: &mut Transcript| live(chat, "message.start", json!({}));
        start(&mut chat);
        assert!(!chat.works_on_last());
        writes(&mut chat, "u", "Something else");
        assert_eq!(drawn(&chat, true), "..|Ha.");
        ends(&mut chat, "Something else");
        starts(&mut chat, "Two");
        writes(&mut chat, "v", "Yes");
        ends(&mut chat, "Yes");
        writes(&mut chat, "w", "Nobody knows why");
        assert_eq!(drawn(&chat, true), "..|Ha.|Ha.");
    }

    #[test]
    fn a_notice_from_the_queue_begins_a_box() {
        let mut chat = Transcript::default();
        chat.send(&"a".into(), "Hi".into(), 1.);
        live(&mut chat, "message.start", json!({}));
        let waits = json!({"admission_id": "id-b", "input_id": "b", "text": wake("One"), "status": "queued", "automation": true});
        live(&mut chat, "session.info", json!({"running": true, "pending": [waits]}));
        writes(&mut chat, "t", "Yes");
        ends(&mut chat, "Yes");
        let start = Event {
            kind: "message.start".into(),
            message: Some("id-b".into()),
            payload: json!({"display_text": "[kanban]"}),
            ..Event::default()
        };
        chat.apply(&start);
        writes(&mut chat, "u", "It is green");
        assert_eq!(drawn(&chat, true), "..|Ha");
    }

    #[test]
    fn a_turn_that_runs_stays_in_the_box_that_it_belongs_to() {
        let own = wake("One");
        let start = |payload: Value| Event { kind: "message.start".into(), payload, ..Event::default() };
        let text = Event {
            kind: "message.delta".into(),
            payload: json!({"turn_id": "t", "segment": 1, "offset": 0, "text": "It"}),
            ..Event::default()
        };
        let snapshot = json!({"running": true, "pending": []});
        let own =
            start(json!({"text": own, "display_text": "[kanban]", "display_kind": "internal_notification"}));
        let mut open = chat(&[user("Hi"), task("One")]);
        open.join(&snapshot, &[own, text.clone()], None);
        assert_eq!((drawn(&open, true), open.works_on_last()), (".|Ha".into(), true));
        // The message that this turn answers isn't stored yet.
        let other = start(json!({"user_text": "And red?", "user_submission_id": "x"}));
        for events in [vec![other, text.clone()], vec![text]] {
            let mut open = chat(&[user("Hi"), task("One"), reply("Yes")]);
            open.join(&snapshot, &events, None);
            assert_eq!(drawn(&open, true), ".|Ha.");
        }
    }

    #[test]
    fn older_messages_complete_a_box() {
        let mut open = chat(&[tool(), reply("Done"), user("Ok")]);
        assert_eq!(drawn(&open, true), "...");
        open.prepend(&[user("Hi"), task("One"), reply("Look")]);
        assert_eq!(drawn(&open, true), ".|Haaa.");
        let hidden = json!({"role": "user", "text": "Setup", "display_kind": "hidden"});
        let mut open = chat(&[reply("Done")]);
        open.prepend(&[task("One"), reply("Yes"), hidden]);
        assert_eq!(drawn(&open, true), "|Ha.");
    }

    #[test]
    fn a_question_or_a_failure_needs_the_user() {
        let mut open = chat(&[]);
        starts(&mut open, "One");
        writes(&mut open, "t", "May I?");
        assert!(open.works_on_last() && open.need().is_none());
        asks(&mut open, "p");
        // Nothing says that Hermes works while it waits for the user.
        assert_eq!((open.works_on_last(), open.need()), (false, Some((1, Need::Answer("p".into())))));
        open.settle(&"p".into());
        assert!(open.works_on_last() && open.need().is_none());
        live(&mut open, "error", json!({"message": "No"}));
        assert_eq!((drawn(&open, true), open.need()), ("|Haa".into(), Some((2, Need::Failure))));
        // It is over once something else came.
        open.send(&"a".into(), "Go on".into(), 1.);
        assert_eq!((drawn(&open, true), open.need()), ("|Haa.".into(), None));
    }

    /// The boxes that are open after the last one opened for what the chat needs, if anything.
    fn opened(folds: &mut Folds, chat: &Transcript) -> Vec<usize> {
        let entries = chat.entries();
        let head = |index: usize| place(entries, index, |_| true).map(|it| it.head);
        if let Some((index, need)) = chat.need()
            && let Some(head) = head(index)
            && folds.opens_for(entries[head].key, &need)
        {
            folds.open(&entries[head]);
        }
        let is_head = |index: usize| {
            head(index).map_or_else(|| matches!(entries[index].item, Item::Ended(_)), |head| head == index)
        };
        (0..entries.len()).filter(|index| is_head(*index) && folds.is_open(&entries[*index])).collect()
    }

    fn asks(chat: &mut Transcript, id: &str) {
        live(chat, crate::transcript::REQUEST, json!({"id": id, "method": "sudo", "params": {}}));
    }

    #[test]
    fn a_box_is_open_from_the_start() {
        let mut folds = Folds::default();
        let mut open = chat(&[reply("Look"), user("Hi"), task("Two"), reply("Yes")]);
        assert_eq!(opened(&mut folds, &open), [2]);
        open.prepend(&[task("One"), reply("Yes")]);
        assert_eq!(opened(&mut folds, &open), [0, 4]);
        starts(&mut open, "Three");
        assert_eq!((opened(&mut folds, &open), open.works_on_last()), (vec![0, 4, 6], true));
        writes(&mut open, "t", "It is");
        assert_eq!((opened(&mut folds, &open), open.works_on_last()), (vec![0, 4, 6], true));
        ends(&mut open, "It is green");
        assert_eq!((opened(&mut folds, &open), open.works_on_last()), (vec![0, 4, 6], false));
        assert!(folds.0.is_empty(), "nothing is kept of a box that is as it was from the start");
    }

    #[test]
    fn a_box_from_the_queue_is_open() {
        let mut open = Transcript::default();
        open.send(&"a".into(), "Hi".into(), 1.);
        live(&mut open, "message.start", json!({}));
        let waits = |id: &str, text: &str, automation: bool| json!({"admission_id": format!("id-{id}"), "input_id": id, "text": text, "status": "queued", "automation": automation});
        let pending = [waits("b", &wake("One"), true), waits("c", &by_routine("Look"), false)];
        live(&mut open, "session.info", json!({"running": true, "pending": pending}));
        writes(&mut open, "t", "Yes");
        ends(&mut open, "Yes");
        for (id, text) in [("b", "It is green"), ("c", "All is well")] {
            let (message, payload) = (Some(format!("id-{id}").as_str().into()), json!({}));
            open.apply(&Event { kind: "message.start".into(), message, payload, ..Event::default() });
            writes(&mut open, id, text);
            ends(&mut open, text);
        }
        assert_eq!(drawn(&open, true), "..|Ha|Ha");
        assert_eq!(opened(&mut Folds::default(), &open), [2, 4]);
    }

    #[test]
    fn a_box_that_was_folded_opens_only_for_a_question_and_a_failure() {
        let mut folds = Folds::default();
        let mut open = chat(&[task("One"), reply("Yes")]);
        starts(&mut open, "Two");
        writes(&mut open, "t", "May");
        folds.close(&open.entries()[2], None);
        writes(&mut open, "t", "May I?");
        assert_eq!(opened(&mut folds, &open), [0]);
        asks(&mut open, "p");
        assert_eq!(opened(&mut folds, &open), [0, 2]);
        // It stays open once that is answered.
        open.settle(&"p".into());
        assert_eq!(opened(&mut folds, &open), [0, 2]);
        // The user folds it, and it opens for the next question, but not again for the same one.
        folds.close(&open.entries()[2], None);
        assert_eq!(opened(&mut folds, &open), [0]);
        asks(&mut open, "q");
        assert_eq!(opened(&mut folds, &open), [0, 2]);
        folds.close(&open.entries()[2], open.need().map(|it| it.1));
        assert_eq!(opened(&mut folds, &open), [0]);
        open.settle(&"q".into());
        live(&mut open, "error", json!({"message": "No"}));
        assert_eq!(opened(&mut folds, &open), [0, 2]);
        // An old failure is over, also if it was in a box.
        let failed = json!({"role": "assistant", "text": "It failed.", "display_kind": "failed_turn", "display_metadata": {"error": "No"}});
        let old = chat(&[task("One"), failed, user("Hi"), reply("Yes")]);
        folds.close(&old.entries()[0], None);
        assert!(opened(&mut folds, &old).is_empty());
    }

    fn by_routine(text: &str) -> String {
        format!("Message from 🤖 Moss (@moss), sent by a routine, nobody reads your reply here:\n\n{text}")
    }

    #[test]
    fn the_answer_to_a_routine_is_open_and_its_message_is_not() {
        let rows = [letter("Dry?"), reply("Yes"), user(&by_routine("Look")), reply("All is well")];
        let (mut folds, mut open) = (Folds::default(), chat(&rows));
        assert_eq!((drawn(&open, true), opened(&mut folds, &open)), ("|Ha|Ha".into(), vec![2]));
        let start = json!({"user_text": by_routine("Again"), "user_submission_id": "x"});
        live(&mut open, "message.start", start);
        writes(&mut open, "t", "I look");
        assert_eq!((drawn(&open, true), opened(&mut folds, &open)), ("|Ha|Ha|Ha".into(), vec![2, 4]));
        // What the user did to the box and to the message stays when the chat is read again, each on its own.
        folds.toggle_text(&open.entries()[2]);
        folds.toggle_text(&open.entries()[4]);
        folds.close(&open.entries()[4], None);
        ends(&mut open, "I looked");
        open.replace(&[&rows[..], &[user(&by_routine("Again")), reply("I looked")]].concat());
        folds.forget_keys();
        folds.find(open.entries());
        let shows =
            |folds: &Folds| open.entries().iter().map(|it| folds.shows_text(it.key)).collect::<Vec<_>>();
        assert_eq!(opened(&mut folds, &open), [2]);
        assert_eq!(shows(&folds), [false, false, true, false, true, false]);
        folds.toggle_text(&open.entries()[4]);
        assert_eq!((opened(&mut folds, &open), shows(&folds)[4]), (vec![2], false));
        folds.open(&open.entries()[4]);
        folds.toggle_text(&open.entries()[2]);
        assert!(folds.0.is_empty());
    }

    #[test]
    fn a_failure_that_the_user_closed_stays_closed() {
        let failed = json!({"role": "assistant", "text": "It failed.", "display_kind": "failed_turn", "display_metadata": {"error": "No"}});
        let rows = [task("One"), failed];
        let (mut folds, mut open) = (Folds::default(), chat(&rows));
        assert_eq!(opened(&mut folds, &open), [0]);
        folds.close(&open.entries()[0], None);
        assert_eq!(opened(&mut folds, &open), [0], "it needs the user");
        folds.close(&open.entries()[0], open.need().map(|it| it.1));
        for _ in 0..2 {
            open.replace(&rows);
            folds.forget_keys();
            folds.find(open.entries());
            assert!(opened(&mut folds, &open).is_empty());
        }
    }

    #[test]
    fn a_question_of_the_next_turn_leaves_the_last_box_folded() {
        let mut open = chat(&[task("One"), reply("Yes")]);
        let mut folds = Folds::default();
        folds.close(&open.entries()[0], None);
        live(&mut open, "message.start", json!({}));
        asks(&mut open, "p");
        assert!(opened(&mut folds, &open).is_empty());
    }

    #[test]
    fn a_box_stays_folded_when_the_chat_is_read_again() {
        let mut folds = Folds::default();
        let mut open = chat(&[user("Hi")]);
        for _ in 0..2 {
            starts(&mut open, "One");
            writes(&mut open, "t", "Yes");
            ends(&mut open, "Yes");
        }
        // The second one, which looks the same as the first.
        folds.close(&open.entries()[3], None);
        let row = |id: i64, mut row: Value| {
            row["row_id"] = id.into();
            row
        };
        let rows = [
            row(1, user("Hi")),
            row(2, task("One")),
            row(3, reply("Yes")),
            row(4, task("One")),
            row(5, reply("Yes")),
        ];
        let folded = |folds: &Folds, chat: &Transcript| {
            let is_folded = |entry: &Entry| is_for_user(&entry.item) && !folds.is_open(entry);
            chat.entries().iter().map(is_folded).collect::<Vec<_>>()
        };
        for _ in 0..2 {
            open.replace(&rows);
            folds.forget_keys();
            folds.find(open.entries());
            assert_eq!(folded(&folds, &open), [false, false, false, true, false]);
        }
        // Only an older page has it.
        let mut paged = chat(&rows[4..]);
        folds.forget_keys();
        folds.find(paged.entries());
        assert_eq!(folded(&folds, &paged), [false]);
        paged.prepend(&rows[..4]);
        folds.find(paged.entries());
        assert_eq!(folded(&folds, &paged), [false, false, false, true, false]);
        folds.open(&paged.entries()[3]);
        assert!(folds.0.is_empty());
    }

    proptest! {
        /// Whatever the user folded or opened: only that is so once the chat was read again, in pages of any size.
        #[test]
        fn folds_are_kept(kinds in prop::collection::vec((0..5, any::<bool>()), 1..16), split in 0..16usize) {
            let rows = kinds.iter().enumerate().map(|(id, (kind, _))| {
                let mut row = match kind {
                    0 => task("One"),
                    1 => letter("Dry?"),
                    2 => user(&by_routine("Look")),
                    3 => user("Hi"),
                    _ => reply("Yes"),
                };
                row["row_id"] = id.into();
                row
            });
            let rows = rows.collect::<Vec<_>>();
            let (mut folds, mut open) = (Folds::default(), chat(&rows));
            let is_head = |entry: &Entry| matches!(entry.item, Item::Task(_) | Item::Letter(_));
            for (entry, (_, changes)) in open.entries().iter().zip(&kinds) {
                match folds.is_open(entry) {
                    true if *changes => folds.close(entry, None),
                    false if *changes => folds.open(entry),
                    _ => {}
                }
                prop_assert_eq!(folds.is_open(entry), is_for_user(&entry.item) != (*changes && is_head(entry)));
            }
            let states = |folds: &Folds, chat: &Transcript| {
                chat.entries().iter().map(|entry| folds.is_open(entry)).collect::<Vec<_>>()
            };
            let before = states(&folds, &open);
            let split = split.min(rows.len());
            open.replace(&rows[split..]);
            folds.forget_keys();
            folds.find(open.entries());
            open.prepend(&rows[..split]);
            folds.find(open.entries());
            prop_assert_eq!(states(&folds, &open), before);
        }

        /// Whatever comes in whatever order: all entries of a box name the same one, it has no gaps, begins with a
        /// notice or the message of an agent, and has nothing of the user.
        #[test]
        fn boxes_are_whole(kinds in prop::collection::vec(0..11, 0..24), split in 0..24usize, shows_steps: bool) {
            let rows = kinds.iter().map(|kind| match kind {
                0 => user("Hi"),
                1 | 2 => task("One"),
                3 => tool(),
                4 => json!({"role": "user", "text": "And red?", "display_kind": "steer"}),
                5 => json!({"role": "user", "text": "Setup", "display_kind": "hidden"}),
                6 | 7 => letter("Dry?"),
                8 => user(&by_routine("Look")),
                _ => reply("Yes"),
            });
            let rows = rows.collect::<Vec<_>>();
            let split = split.min(rows.len());
            let mut open = chat(&rows[split..]);
            open.prepend(&rows[..split]);
            let entries = open.entries();
            let is_seen = |item: &Item| is_shown(item, shows_steps);
            for index in 0..entries.len() {
                let is_letter = |index: usize| matches!(entries[index].item, Item::Letter(_));
                let Some(found) = place(entries, index, is_seen) else {
                    prop_assert!(!is_letter(index) && !matches!(entries[index].item, Item::Task(_)));
                    continue;
                };
                prop_assert!((found.head..found.end).contains(&index));
                prop_assert!(!entries[index].item.is_message() || is_letter(index) && index == found.head);
                prop_assert!(found.head <= found.last && found.last < found.end);
                prop_assert_eq!(found.answer.is_none(), found.last == found.head);
                for other in found.head..found.end {
                    prop_assert_eq!(place(entries, other, is_seen), Some(found));
                }
                if found.end < entries.len() {
                    prop_assert_ne!(place(entries, found.end, is_seen).map(|it| it.head), Some(found.head));
                }
            }
        }
    }
}
