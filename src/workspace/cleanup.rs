//! What the clean-up of the chats needs from the rest of the app: which chats have to stay, and what goes with those that
//! are gone.

use super::Workspace;
use crate::{
    chat::{ChatKey, Status},
    cleanup::{Cleanup, CleanupEvent, Found, Guard, Kept, Source},
};
use gpui::{App, Context, Entity, WeakEntity};
use std::rc::Rc;

impl Workspace {
    pub(super) fn cleanup_guard(this: WeakEntity<Self>) -> Guard {
        // Without the window, nothing is known, and so the chat stays.
        Rc::new(move |chat, cx| match this.upgrade() {
            Some(this) => this.read(cx).keeps(chat, cx),
            None => Some(Kept::Open),
        })
    }

    /// Why a chat has to stay. Hermes may know it by another id now than when it was opened here.
    fn keeps(&self, chat: &Found, cx: &App) -> Option<Kept> {
        let sidebar = self.sidebar.read(cx);
        let keys = chat.keys().collect::<Vec<_>>();
        let is_open = |key: &ChatKey| self.tiles.read(cx).chats().iter().any(|it| it.read(cx).key == *key);
        let is_using = |key: &ChatKey| {
            let mut kept = self.kept.iter().map(|it| it.read(cx)).filter(|it| it.key == *key);
            kept.any(|it| it.is_using_computer())
        };
        if keys.iter().any(is_open) {
            Some(Kept::Open)
        } else if keys.iter().any(|key| self.has_draft(key, cx)) {
            Some(Kept::Unsent)
        } else if keys.iter().any(|key| sidebar.status_of(key) > Status::Idle || is_using(key)) {
            Some(Kept::Working)
        } else if sidebar.is_unread(&chat.key, chat.used_at, chat.reading) {
            Some(Kept::Unread)
        } else {
            None
        }
    }

    /// Tells the clean-up which machines and profiles there are.
    pub(super) fn update_cleanup(&self, cx: &mut Context<Self>) {
        let choices = self.sidebar.read(cx).choices().into_iter();
        let sources = choices.map(|(machine, name, profiles)| {
            let connection = self.host(&machine).and_then(|host| host.connection.clone());
            Source { machine, name, connection, profiles }
        });
        let sources = sources.collect();
        self.cleanup.update(cx, |cleanup, cx| cleanup.set_sources(sources, cx));
    }

    pub(super) fn cleanup_event(&mut self, _: Entity<Cleanup>, event: &CleanupEvent, cx: &mut Context<Self>) {
        match event {
            CleanupEvent::Deleted(keys) => self.sidebar.update(cx, |sidebar, cx| sidebar.deleted(keys, cx)),
            // The page says it too, if it is there.
            CleanupEvent::Ended(Some(rest)) if self.settings.is_none() => {
                self.sidebar.update(cx, |sidebar, cx| sidebar.tell_user(rest.clone(), cx));
            }
            CleanupEvent::Ended(_) => {}
        }
    }
}
