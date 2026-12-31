//! What the search needs to know of a group.

use super::{RoomView, log::Kind};
use crate::{
    chat::Reply,
    find::{Finder, Searched, Written},
};
use gpui::{Context, ListOffset, Window};
use std::collections::HashMap;

impl Searched for RoomView {
    const PLACEHOLDER: &'static str = "Find in this group";

    fn finder(&self) -> Option<&Finder> {
        self.finder.as_ref()
    }

    fn finder_mut(&mut self) -> &mut Option<Finder> {
        &mut self.finder
    }

    fn count(&self) -> usize {
        self.items.len()
    }

    fn key(&self, index: usize) -> u64 {
        self.items[index].key
    }

    fn written(&self, index: usize) -> Option<Written<'_>> {
        match &self.items[index].kind {
            Kind::User { text, .. } => Some(Written::User(text)),
            Kind::Member(message) => Some(Written::Reply(&message.text)),
            Kind::Notice(_) | Kind::Error(_) => None,
        }
    }

    fn replies(&self) -> &HashMap<u64, Reply> {
        &self.replies
    }

    fn format_reply(&mut self, key: u64, text: &str, cx: &mut Context<Self>) {
        self.reply(key, text, cx);
    }

    fn has_older(&self) -> bool {
        self.log.before() > 0
    }

    fn read_older(&mut self, cx: &mut Context<Self>) -> bool {
        let can_read = self.has_older() && self.older_error.is_none() && self.is_live();
        if can_read {
            self.load_older(cx);
        }
        can_read
    }

    fn scroll_to(&mut self, place: ListOffset, cx: &mut Context<Self>) {
        self.scroller.update(cx, |scroller, cx| scroller.scroll_to_offset(place, cx));
    }

    fn draw_again(&self, cx: &mut Context<Self>) {
        self.redraw(cx);
    }

    fn focus_box(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.focus(window, cx);
    }
}
