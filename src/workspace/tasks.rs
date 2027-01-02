//! What the chats of kanban workers need of the rest of the app: a new chat about a task, and to know when they come into
//! view.

use super::Workspace;
use crate::{
    chat::{ChatView, task_answer::TaskAnswer},
    drafts::Drafts,
    tiles::Tab,
};
use gpui::{Context, Entity, Window};

impl Workspace {
    /// Opens the new chat of the profile that works on a task, and puts into its message box what it is about and what the
    /// user wrote `from` the chat of a worker or for the task. Nothing is sent. The words leave their place only once they
    /// are in the new one.
    pub(super) fn ask_about_task(
        &mut self,
        task: &Entity<TaskAnswer>,
        from: Option<&Entity<ChatView>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let from = from.filter(|chat| chat.read(cx).works_on(task));
        let profile = match from {
            Some(chat) => Some(chat.read(cx).key.profile.clone()),
            None => task.read(cx).profile().cloned(),
        };
        let (Some(profile), Some(introduction)) = (profile, task.read(cx).introduction()) else { return };
        let machine = task.read(cx).machine().clone();
        let Some(new) = self.open_new(machine, profile, window, cx) else { return };
        let answer = task.update(cx, |task, cx| task.take_words(cx));
        let (unsent, files) = match from {
            Some(chat) => chat.update(cx, |chat, cx| chat.take_for_new_chat(window, cx)),
            None => Default::default(),
        };
        new.update(cx, |new, cx| new.take_task(&introduction, &answer, unsent, files, window, cx));
        let saving = Drafts::save(cx);
        let Some(from) = from.cloned() else { return };
        cx.spawn(async move |_, cx| {
            let saved = saving.await;
            from.update(cx, |from, cx| from.unread_was_moved(saved, cx));
        })
        .detach();
    }

    /// The chats of workers ask how their task is when they come into view.
    pub(super) fn look_at_workers(&self, cx: &mut Context<Self>) {
        let on_screen = self.on_screen(cx).filter_map(Tab::chat).cloned().collect::<Vec<_>>();
        for chat in self.tiles.read(cx).chats() {
            let is_in_view = on_screen.contains(&chat);
            chat.update(cx, |chat, cx| chat.set_in_view(is_in_view, cx));
        }
    }
}
