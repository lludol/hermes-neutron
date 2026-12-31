//! What the search needs to know of a chat.

use super::ChatView;
use crate::{
    chat::Reply,
    find::{Finder, Searched, Written},
    refs,
    transcript::Item,
};
use gpui::{Context, ListOffset, Window};
use std::collections::HashMap;

impl Searched for ChatView {
    const PLACEHOLDER: &'static str = "Find in this chat";

    /// It searches the messages, which a subagent hides.
    fn show_messages(&mut self, cx: &mut Context<Self>) {
        self.close_subagent(cx);
    }

    fn finder(&self) -> Option<&Finder> {
        self.finder.as_ref()
    }

    fn finder_mut(&mut self) -> &mut Option<Finder> {
        &mut self.finder
    }

    fn count(&self) -> usize {
        self.transcript.entries().len()
    }

    fn key(&self, index: usize) -> u64 {
        self.transcript.entries()[index].key
    }

    fn written(&self, index: usize) -> Option<Written<'_>> {
        match &self.transcript.entries()[index].item {
            Item::User(text) | Item::Said(text) => Some(Written::User(text)),
            item => item.formatted().map(Written::Reply),
        }
    }

    fn words(text: &str) -> String {
        refs::split_message(text).1
    }

    fn replies(&self) -> &HashMap<u64, Reply> {
        &self.replies
    }

    fn format_reply(&mut self, key: u64, text: &str, cx: &mut Context<Self>) {
        self.format(key, text, cx);
    }

    fn has_older(&self) -> bool {
        self.older.is_some()
    }

    fn read_older(&mut self, cx: &mut Context<Self>) -> bool {
        let can_read = self.has_older() && self.older_error.is_none() && self.is_live();
        if can_read {
            self.load_older(cx);
        }
        can_read
    }

    fn scroll_to(&mut self, place: ListOffset, cx: &mut Context<Self>) {
        self.open_box(place.item_ix, cx);
        self.scroller.update(cx, |scroller, cx| scroller.scroll_to_offset(place, cx));
    }

    fn draw_again(&self, cx: &mut Context<Self>) {
        self.redraw(cx);
    }

    fn focus_box(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.focus(window, cx);
    }
}
