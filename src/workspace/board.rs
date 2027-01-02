//! The page of the kanban boards, which is in the place of the list and the tiles, and which machines it asks.

use super::Workspace;
use crate::board::{Kanban, KanbanEvent, Source};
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
            KanbanEvent::Closed => self.leave_page(window, cx, |this, cx| this.show_kanban(false, cx)),
            KanbanEvent::OpenChat(chat) => self.open(chat, window, cx),
            KanbanEvent::AskAboutTask(task) => self.ask_about_task(task, None, window, cx),
        }
    }

    pub(super) fn show_kanban(&mut self, is_shown: bool, cx: &mut Context<Self>) {
        if self.is_in_kanban == is_shown {
            return;
        }
        if is_shown {
            self.settings = None;
            self.show_usage(false, cx);
        }
        self.is_in_kanban = is_shown;
        self.kanban.update(cx, |kanban, cx| kanban.set_in_view(is_shown, cx));
        self.update_list(cx);
        cx.notify();
    }

    /// Tells the page about all machines, also those without a connection, whose cards can be old.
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
