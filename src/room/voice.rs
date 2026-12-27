//! Dictating a message to a group, and having an answer of an agent read aloud. All of it goes to the machine that has the
//! group, with the profile that stores it, whoever wrote the answer. The rest is the same in a chat: `src/voice/`.
//!
//! An `@` in a message asks an agent, which costs money, so none comes from words that were only said.

use super::{Kind, RoomEvent, RoomView, state::is_in_handle};
use crate::{
    api::Session,
    chat::joined,
    voice::{Dictates, Key, Meant, Speaks, Speech, dictate::Said, insert, words},
};
use gpui::{App, Context, SharedString, Window};
use std::ops::Range;

impl Speaks for RoomView {
    const UNSEEN: &'static str = "Stopped, as this group wasn't in view";

    fn speech(&self) -> &Speech {
        &self.speech
    }

    fn speech_mut(&mut self) -> &mut Speech {
        &mut self.speech
    }

    fn voice_key(&self) -> Key {
        (self.key.machine.clone(), self.key.profile.clone())
    }

    fn voice_session(&self) -> Option<&Session> {
        self.session.as_ref()
    }

    fn voice_machine(&self, cx: &App) -> Option<SharedString> {
        let has_peers = self.room.as_ref().is_some_and(|room| room.has_peers());
        self.groups.read(cx).name_among_others(&self.key.machine, has_peers, cx)
    }

    /// Nobody would be asked about what is said after the question whether to delete the group.
    fn can_listen(&self, cx: &App) -> bool {
        self.session.is_some() && !self.groups.read(cx).is_deleting(&self.key.id)
    }

    fn answer_in(&self, entry: u64) -> Option<&str> {
        let item = self.items.iter().find(|item| item.key == entry);
        match item.map(|item| &item.kind) {
            Some(Kind::Member(message)) => Some(&message.text),
            _ => None,
        }
    }

    fn focus_field(&mut self, _: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.focus(window, cx);
    }

    /// The words wait while the user chooses an agent, and go behind it then.
    fn has_place_for(&self, _: &Meant) -> bool {
        !self.is_picking()
    }

    fn place_words(&mut self, _: &Meant, words: &str, window: &mut Window, cx: &mut Context<Self>) {
        insert(&self.composer.clone(), words, insertion, window, cx);
    }

    fn answers_changed(&mut self, cx: &mut Context<Self>) {
        self.scroller.update(cx, |scroller, cx| scroller.remeasure(cx));
        self.redraw(cx);
    }

    fn voice_changed(&mut self, cx: &mut Context<Self>) {
        self.redraw(cx);
        cx.emit(RoomEvent::Changed);
    }
}

impl RoomView {
    /// What was said, and the text of the message box with the words that didn't get there yet.
    pub(super) fn take_words(&mut self, cx: &mut Context<Self>) -> (Option<Said>, SharedString) {
        let is_listening = self.is_listening();
        let (said, words) = self.speech.dictation.take();
        if is_listening {
            self.voice_changed(cx);
        }
        let text = self.composer.read(cx).value();
        let words = words.map(|words| joined(&text, &without_mentions(&words)).into());
        (said, words.unwrap_or(text))
    }
}

/// What to replace in a message, and with what, for words that were said there. They never cut the name after an `@` in
/// two, which could ask somebody else, so they go behind it.
fn insertion(text: &str, cursor: usize, said: &str) -> (Range<usize>, String) {
    let is_after = |it: char| !is_in_handle(it);
    let (before, after) = text.split_at(text.floor_char_boundary(cursor));
    let cursor = match before.trim_end_matches(is_in_handle).ends_with('@') {
        true => before.len() + after.find(is_after).unwrap_or(after.len()),
        false => before.len(),
    };
    let (range, mut new) = words::insertion(text, cursor, &without_mentions(said));
    // The user typed this `@`, but not who it is for.
    if text[..range.start].ends_with('@') {
        new.insert(0, ' ');
    }
    (range, new)
}

/// Whether the `@` at this place is in the middle of an address, such as `a@b.c`.
fn is_in_address(text: &str, at: usize) -> bool {
    let name = text[at + 1..].split(|it: char| !is_in_handle(it)).next().unwrap_or_default();
    let has_host = name.trim_end_matches(['.', ':', '_', '-']).contains('.');
    has_host && text[..at].ends_with(char::is_alphanumeric) && name.starts_with(char::is_alphanumeric)
}

/// Words that were said, as they are said: Hermes can write “at” as an `@`, which would ask an agent.
fn without_mentions(said: &str) -> String {
    let mut text = String::with_capacity(said.len());
    for (index, letter) in said.char_indices() {
        if letter != '@' || is_in_address(said, index) {
            text.push(letter);
            continue;
        }
        if text.ends_with(char::is_alphanumeric) {
            text.push(' ');
        }
        text.push_str("at");
        if said[index + 1..].starts_with(|it: char| it.is_alphanumeric()) {
            text.push(' ');
        }
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{groups::rooms::tests::room, random, room::state::mentions};
    use proptest::prelude::*;

    /// The message after these words, and who it asks then.
    fn say(text: &str, cursor: usize, said: &str) -> (String, usize) {
        let (range, new) = insertion(text, cursor, said);
        let text = [&text[..range.start], &new, &text[range.end..]].concat();
        let asked = mentions(&room().members, &text).len();
        (text, asked)
    }

    fn at_end(text: &str, said: &str) -> (String, usize) {
        say(text, text.len(), said)
    }

    #[test]
    fn a_group_is_not_called_a_chat() {
        assert_eq!(<RoomView as Speaks>::UNSEEN, "Stopped, as this group wasn't in view");
    }

    #[test]
    fn what_was_said_asks_nobody() {
        assert_eq!(at_end("", "Ask @hermes and @all."), ("Ask at hermes and at all.".into(), 0));
        assert_eq!(at_end("", "Mail it to ana@example.com."), ("Mail it to ana@example.com.".into(), 0));
        assert_eq!(at_end("", "ana@all."), ("ana at all.".into(), 0), "Hermes would ask all of them");
        assert_eq!(at_end("", "We meet @ noon"), ("We meet at noon".into(), 0));
        assert_eq!(at_end("", "at hermes"), ("at hermes".into(), 0));
    }

    #[test]
    fn who_the_user_named_is_still_asked() {
        assert_eq!(at_end("@hermes ", "Look at it."), ("@hermes Look at it.".into(), 1));
        assert_eq!(at_end("@hermes", "@all look"), ("@hermes at all look".into(), 1));
        assert_eq!(say("@hermes", 0, "Hello"), ("Hello @hermes".into(), 1));
        assert_eq!(say("@hermes-server", 7, "Hello"), ("@hermes-server Hello".into(), 1));
        assert_eq!(say("@hermes, look", 3, "Hello"), ("@hermes Hello, look".into(), 1));
        assert_eq!(at_end("Hello @", "Hermes"), ("Hello @ Hermes".into(), 0), "it was only said");
    }

    proptest! {
        #[test]
        fn no_text_that_was_said_asks_anybody(
            said in random::text(&["@", "@hermes", "@all", "hermes", "all", "@@", "a@all", ".", "a@b.c"]),
            (text, cursor) in random::with_cursor(random::text(&["@", "hermes", "all", " "])),
        ) {
            let ((_, asked), before) = (say(&text, cursor, &said), mentions(&room().members, &text).len());
            prop_assert_eq!(asked, before, "the words add nobody, and take nobody away");
            prop_assert_eq!(mentions(&room().members, &without_mentions(&said)).len(), 0);
            let letters = |text: &str| random::letters(text).replace('@', "at");
            prop_assert_eq!(letters(&without_mentions(&said)), letters(&said));
        }
    }
}
