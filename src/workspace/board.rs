//! The tab with the kanban boards: what it wants from the rest of the app, and which machines it asks.

use super::Workspace;
use crate::{
    board::{Kanban, KanbanEvent, Source},
    chat::ChatRef,
    tiles::PageKind,
};
use gpui::{Context, Entity, Window};

impl Workspace {
    pub(super) fn kanban_event(
        &mut self,
        _: &Entity<Kanban>,
        event: &KanbanEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            KanbanEvent::Refresh => self.wake_all(),
            KanbanEvent::Full => self.toggle_full(PageKind::Kanban, window, cx),
            KanbanEvent::OpenChat(chat) => self.open_from_page(chat, window, cx),
            KanbanEvent::AskAboutTask(task) => self.ask_about_task(task, None, window, cx),
        }
    }

    /// Opens a chat that is named in the board or in Today, which stays in view, also if the chat is open behind it.
    pub(super) fn open_from_page(&mut self, chat: &ChatRef, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(open) = self.find(&chat.key, cx) {
            self.tiles.update(cx, |tiles, cx| tiles.take_from_behind(&open.into(), window, cx));
        }
        self.open(chat, window, cx);
    }

    /// Tells it about all machines, also those without a connection, whose cards can be old.
    pub(super) fn update_kanban(&self, cx: &mut Context<Self>) {
        let sidebar = self.sidebar.read(cx);
        let sources = self.hosts.iter().map(|host| Source {
            id: host.machine.id.clone(),
            name: host.machine.name.clone(),
            session: host.connection.as_ref().map(|(_, session)| session.clone()),
            hidden: sidebar.hidden_profiles(&host.machine.id),
        });
        let sources = sources.collect();
        self.kanban.update(cx, |kanban, cx| kanban.set_sources(sources, cx));
    }
}
