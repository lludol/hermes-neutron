//! The box around a notice about a task and the turn that it started. The list draws one entry at a time, so each entry
//! draws its own part of the frame. The box can be folded to its head, the notices.

use super::{ChatKey, ChatView, entry::is_shown};
use crate::{
    kanban::Notice,
    preferences::Preferences,
    theme::{Theme, beside_text, fold_icon, unfold_icon},
    transcript::{Entry, Item},
};
use gpui::{App, Context, Div, Global, Rems, div, prelude::*, px, rems};
use gpui_kit::component::{
    Disableable, Sizable,
    button::{Button, ButtonVariants},
};
use std::collections::HashMap;

/// How far the frame of a part goes on where another part is next to it, so that the corners aren't seen there.
const BEYOND: Rems = rems(1.);

/// The box that an entry is in, by the places of its entries.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Place {
    pub first: usize,
    /// The last notice, which names the box.
    pub head: usize,
    /// The first entry below the notices that is drawn.
    pub answer: Option<usize>,
    /// The last entry that is drawn, unless the box is folded.
    pub last: usize,
    /// What comes after the box, or the end of the chat.
    end: usize,
}

/// Finds the box of an entry, if it is in one. Notices that nothing stands between share a box.
fn place(entries: &[Entry], index: usize, is_shown: impl Fn(&Item) -> bool) -> Option<Place> {
    let is_task = |index: usize| matches!(entries[index].item, Item::Task(_));
    let is_start = |index: usize| {
        let Entry { item, is_start, .. } = &entries[index];
        *is_start || item.is_message() || matches!(item, Item::News { .. } | Item::Ended(_))
    };
    let own = (0..=index).rev().find(|it| is_task(*it) || is_start(*it)).filter(|it| is_task(*it))?;
    let mut found = Place { first: own, head: own, answer: None, last: own, end: entries.len() };
    for index in (0..own).rev() {
        if is_task(index) {
            found.first = index;
        } else if is_start(index) || is_shown(&entries[index].item) {
            break;
        }
    }
    for (index, entry) in entries.iter().enumerate().skip(own + 1) {
        if is_task(index) && found.answer.is_none() {
            (found.head, found.last) = (index, index);
        } else if is_task(index) || is_start(index) {
            found.end = index;
            break;
        } else if is_shown(&entry.item) {
            found.answer.get_or_insert(index);
            found.last = index;
        }
    }
    Some(found)
}

/// A box that the user folded.
#[derive(Clone)]
struct Fold {
    /// The entry of its last notice, if that is loaded.
    key: Option<u64>,
    row: Option<i64>,
    notice: Notice,
}

#[derive(Clone, Default)]
pub(super) struct Folds(Vec<Fold>);

/// Those of the chats that aren't open.
#[derive(Default)]
struct Left(HashMap<ChatKey, Folds>);

impl Global for Left {}

impl Folds {
    /// Those of a chat that was open before.
    pub(super) fn take(chat: &ChatKey, cx: &mut App) -> Self {
        let mut folds = cx.default_global::<Left>().0.remove(chat).unwrap_or_default();
        folds.forget_keys();
        folds
    }

    pub(super) fn leave(&mut self, chat: &ChatKey, cx: &mut App) {
        let folds = std::mem::take(self);
        if !folds.0.is_empty() {
            cx.default_global::<Left>().0.insert(chat.clone(), folds);
        }
    }

    fn has(&self, key: u64) -> bool {
        self.0.iter().any(|fold| fold.key == Some(key))
    }

    fn set(&mut self, entry: &Entry, is_folded: bool) {
        self.0.retain(|fold| fold.key != Some(entry.key));
        if let Item::Task(notice) = &entry.item
            && is_folded
        {
            self.0.push(Fold { key: Some(entry.key), row: entry.row, notice: (**notice).clone() });
        }
    }

    /// The chat is read again, which gives its entries other keys.
    pub(super) fn forget_keys(&mut self) {
        self.0.iter_mut().for_each(|fold| fold.key = None);
    }

    /// Finds the notices among the entries. What came live gets the number of its row only now.
    pub(super) fn find(&mut self, entries: &[Entry]) {
        for index in 0..self.0.len() {
            let fold = &self.0[index];
            let is_same = |entry: &&Entry| {
                let is_notice = matches!(&entry.item, Item::Task(notice) if **notice == fold.notice);
                is_notice && (fold.row.is_none() || fold.row == entry.row) && !self.has(entry.key)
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
        let place = place(entries, index, |item| is_shown(item, shows_steps))?;
        let is_folded = place.answer.is_some() && self.folds.has(entries[place.head].key);
        Some((place, is_folded))
    }

    /// Whether nothing of a box may be hidden: Hermes still writes in it, or it needs the user.
    fn stays_open(&self, place: Place) -> bool {
        place.end == self.transcript.entries().len() && self.transcript.needs_last()
    }

    /// Opens the box that an entry is in, if it is folded.
    pub(super) fn open_box(&mut self, index: usize, cx: &mut Context<Self>) {
        if let Some((place, true)) = self.boxed(index, cx) {
            self.fold_box(place, false, cx);
        }
    }

    /// Opens the last box if something in it must be seen.
    pub(super) fn open_needed_box(&mut self, cx: &mut Context<Self>) {
        if self.transcript.needs_last()
            && let Some(last) = self.transcript.entries().len().checked_sub(1)
        {
            self.open_box(last, cx);
        }
    }

    fn fold_box(&mut self, place: Place, is_folded: bool, cx: &mut Context<Self>) {
        self.folds.set(&self.transcript.entries()[place.head], is_folded);
        self.scroller.update(cx, |scroller, cx| scroller.remeasure_items(place.head..place.end, cx));
        self.redraw(cx);
    }

    /// All of the box that an entry is in has another height now.
    pub(super) fn remeasure_box(&self, index: usize, cx: &mut Context<Self>) {
        let place = (index < self.transcript.entries().len()).then(|| self.boxed(index, cx)).flatten();
        if let Some((place, _)) = place {
            self.scroller.update(cx, |scroller, cx| scroller.remeasure_items(place.first..place.end, cx));
        }
    }

    /// The end of a box is higher than its middle. So the entry above one that came, changed or went is measured again.
    pub(super) fn remeasure_box_above(&self, index: usize, cx: &mut Context<Self>) {
        let shows_steps = Preferences::of(cx).shows_steps;
        let above =
            self.transcript.entries().iter().take(index).rposition(|it| is_shown(&it.item, shows_steps));
        if let Some(above) = above.filter(|above| self.boxed(*above, cx).is_some()) {
            self.scroller.update(cx, |scroller, cx| scroller.remeasure_items(above..above + 1, cx));
        }
    }

    /// The place at the right end of a notice for the button that folds its box. It stays empty as long as there is no
    /// answer, so that nothing moves once there is one.
    pub(super) fn fold_button(&self, index: usize, theme: Theme, cx: &mut Context<Self>) -> Div {
        let slot = div().flex_none().size_5();
        let Some((place, is_folded)) = self.boxed(index, cx) else { return slot };
        if index != place.first || place.answer.is_none() {
            return slot;
        }
        let key = self.transcript.entries()[place.head].key;
        let stays_open = self.stays_open(place);
        let icon = if is_folded { unfold_icon() } else { fold_icon() };
        let button = Button::new(("fold-box", key))
            .xsmall()
            .ghost()
            // Without a color, it gets that of a button that can't be pressed.
            .icon(icon.when(!stays_open, |icon| icon.text_color(theme.muted)))
            .tooltip(match () {
                _ if stays_open => "It stays open while Hermes works on it or needs you",
                _ if is_folded => "Show the answer",
                _ => "Hide the answer",
            })
            .disabled(stays_open)
            .on_click(cx.listener(move |this, _, _, cx| {
                let index = this.transcript.entries().iter().position(|entry| entry.key == key);
                let Some((place, is_folded)) = index.and_then(|index| this.boxed(index, cx)) else { return };
                // What the user looks at stays where it is, also at the end of the chat.
                let top = this.scroller.read(cx).logical_scroll_top();
                this.fold_box(place, !is_folded, cx);
                this.scroller.update(cx, |scroller, cx| scroller.scroll_to_offset(top, cx));
            }));
        slot.child(beside_text().child(button))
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
    let frame = div().absolute().left_0().right_0().top(end(index == place.first)).bottom(end(index == last));
    let frame = frame.rounded_md().border_1().border_color(theme.border).bg(theme.panel);
    // It can't be a border, which would take space.
    let line = div().absolute().left_0().right_0().top_0().h(px(1.)).bg(theme.border);
    div()
        .relative()
        .child(div().absolute().inset_0().overflow_hidden().child(frame))
        .when(place.answer == Some(index), |it| it.child(line))
        .child(content.relative())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        kanban::tests::message,
        transcript::{Event, Transcript},
    };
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
                let start = if it.first == index { "|" } else { "" };
                format!("{start}{}", if index <= it.head { "H" } else { "a" })
            }
            None => ".".into(),
        };
        (0..entries.len()).map(sign).collect()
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
        assert_eq!((place.first, place.head, place.answer, place.last, place.end), (2, 2, Some(3), 5, 6));
    }

    #[test]
    fn notices_without_an_answer_share_a_box() {
        assert_eq!(drawn(&chat(&[task("One"), task("Two"), reply("Both")]), true), "|HHa");
        assert_eq!(drawn(&chat(&[task("One"), reply("Yes"), task("Two"), reply("Yes")]), true), "|Ha|Ha");
        assert_eq!(drawn(&chat(&[user("Hi"), task("One"), task("Two"), user("Ok")]), true), ".|HH.");
        // Without the steps, nothing stands between the two.
        let hidden = chat(&[task("One"), tool(), task("Two"), reply("Yes")]);
        assert_eq!((drawn(&hidden, true), drawn(&hidden, false)), ("|Ha|Ha".into(), "|HHHa".into()));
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
        assert_eq!(drawn(&chat(&[task("One"), reply("Yes"), letter, reply("Yes")]), true), "|Ha..");
        let news = json!({"role": "user", "text": "[A command ended]", "display_kind": "process_complete"});
        assert_eq!(drawn(&chat(&[task("One"), reply("Yes"), news, reply("Yes")]), true), "|Ha..");
    }

    #[test]
    fn a_failure_is_in_the_box() {
        let failed = json!({"role": "assistant", "text": "It failed.", "display_kind": "failed_turn"});
        assert_eq!(drawn(&chat(&[task("One"), tool(), failed, user("Hi")]), true), "|Haa.");
    }

    #[test]
    fn a_live_box_grows() {
        let mut chat = chat(&[user("Hi"), reply("Yes")]);
        starts(&mut chat, "One");
        assert_eq!((drawn(&chat, true), chat.needs_last()), ("..|H".into(), true));
        writes(&mut chat, "t", "It is");
        assert_eq!((drawn(&chat, true), chat.needs_last()), ("..|Ha".into(), true));
        ends(&mut chat, "It is green");
        assert_eq!((drawn(&chat, true), chat.needs_last()), ("..|Ha".into(), false));
        // The start of the next turn was lost, or it says nothing of its message.
        let start = |chat: &mut Transcript| live(chat, "message.start", json!({}));
        start(&mut chat);
        assert!(!chat.needs_last());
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
        assert_eq!((drawn(&open, true), open.needs_last()), (".|Ha".into(), true));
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
        let ask = json!({"id": "p", "method": "sudo", "params": {}});
        live(&mut open, crate::transcript::REQUEST, ask);
        assert!(open.needs_last());
        live(&mut open, "error", json!({"message": "No"}));
        assert_eq!((drawn(&open, true), open.needs_last()), ("|Haa".into(), true));
        // It is over once something else came.
        open.send(&"a".into(), "Go on".into(), 1.);
        assert_eq!(drawn(&open, true), "|Haa.");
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
        folds.set(&open.entries()[3], true);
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
            chat.entries().iter().map(|entry| folds.has(entry.key)).collect::<Vec<_>>()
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
        folds.set(&paged.entries()[3], false);
        assert!(folds.0.is_empty());
    }

    proptest! {
        /// Whatever comes in whatever order: all entries of a box name the same one, it has no gaps, begins with a
        /// notice, and has nothing of the user.
        #[test]
        fn boxes_are_whole(kinds in prop::collection::vec(0..8, 0..24), split in 0..24usize, shows_steps: bool) {
            let rows = kinds.iter().map(|kind| match kind {
                0 => user("Hi"),
                1 | 2 => task("One"),
                3 => tool(),
                4 => json!({"role": "user", "text": "And red?", "display_kind": "steer"}),
                5 => json!({"role": "user", "text": "Setup", "display_kind": "hidden"}),
                _ => reply("Yes"),
            });
            let rows = rows.collect::<Vec<_>>();
            let split = split.min(rows.len());
            let mut open = chat(&rows[split..]);
            open.prepend(&rows[..split]);
            let entries = open.entries();
            let is_seen = |item: &Item| is_shown(item, shows_steps);
            for index in 0..entries.len() {
                let is_task = matches!(entries[index].item, Item::Task(_));
                let Some(found) = place(entries, index, is_seen) else {
                    prop_assert!(!is_task);
                    continue;
                };
                prop_assert!((found.first..found.end).contains(&index) && !entries[index].item.is_message());
                prop_assert!(found.first <= found.head && found.head <= found.last && found.last < found.end);
                prop_assert_eq!(found.answer.is_none(), found.last == found.head);
                for other in found.first..found.end {
                    prop_assert_eq!(place(entries, other, is_seen), Some(found));
                }
                if found.end < entries.len() {
                    prop_assert_ne!(place(entries, found.end, is_seen).map(|it| it.first), Some(found.first));
                }
            }
        }
    }
}
