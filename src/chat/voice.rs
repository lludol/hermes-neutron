//! Dictating a message or an answer to Hermes, and having a reply read aloud, for a chat: where the words go, and with
//! which profile. All else is the same in a group: `src/voice/`.

use super::{ChatEvent, ChatView};
use crate::{
    api::Session,
    transcript::Item,
    voice::{Key, Meant, Speaks, Speech, insert, words::insertion},
};
use gpui::{App, Context, Window};

impl Speaks for ChatView {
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
        self.session.as_ref().filter(|_| self.is_connected())
    }

    fn can_listen(&self, _: &App) -> bool {
        self.voice_session().is_some() && !self.is_closed()
    }

    fn answer_in(&self, entry: u64) -> Option<&str> {
        let entry = self.transcript.entries().iter().find(|it| it.key == entry);
        match entry.map(|entry| &entry.item) {
            Some(Item::Assistant(text)) => Some(text),
            _ => None,
        }
    }

    fn is_unfinished(&self, entry: u64) -> bool {
        self.open_reply == Some(entry)
    }

    fn box_is_for(&self) -> Meant {
        self.composer_is_for()
    }

    fn is_typing_aside(&self, window: &Window, cx: &App) -> bool {
        self.is_in_side_field(window, cx)
    }

    fn focus_field(&mut self, is_aside: bool, window: &mut Window, cx: &mut Context<Self>) {
        match is_aside {
            true => self.open_side(window, cx),
            false => self.focus(window, cx),
        }
    }

    /// The words wait while the text of the box is being sent or saved.
    fn has_place_for(&self, meant: &Meant) -> bool {
        !self.is_preparing || *meant == Meant::Aside
    }

    /// Words for a question on the side bring its card back if the user has closed it.
    fn place_words(&mut self, meant: &Meant, words: &str, window: &mut Window, cx: &mut Context<Self>) {
        if *meant == Meant::Aside {
            let field = self.show_side(window, cx);
            insert(&field, words, insertion, window, cx);
        } else if self.takes_dictated(meant, words) {
            insert(&self.composer.clone(), words, insertion, window, cx);
        }
    }

    fn answers_changed(&mut self, cx: &mut Context<Self>) {
        self.scroller.update(cx, |scroller, cx| scroller.remeasure(cx));
        self.redraw(cx);
    }

    fn voice_changed(&mut self, cx: &mut Context<Self>) {
        self.redraw(cx);
        cx.emit(ChatEvent::Changed);
    }
}
