//! What the app asks before chats lose the access to the computer while they aren't done. To close the window,
//! or to archive or delete a chat, ends its access, and with it all that the chat still runs here.

use super::Workspace;
use crate::{ask, chat::ChatRef};
use gpui::{App, Context, Window};
use std::rc::{Rc, Weak};

/// Whether the dialog is open that asks whether to close the window.
#[derive(Default)]
pub(super) struct Question(Weak<()>);

impl Question {
    fn is_open(&self) -> bool {
        self.0.strong_count() > 0
    }

    /// The question is open as long as somebody holds the result.
    fn open(&mut self) -> Rc<()> {
        let held = Rc::new(());
        self.0 = Rc::downgrade(&held);
        held
    }
}

impl Workspace {
    /// Hears when the window manager or the system wants to close the window.
    pub(super) fn listen_to_close(window: &mut Window, cx: &mut Context<Self>) {
        let this = cx.weak_entity();
        window.on_window_should_close(cx, move |window, cx| {
            this.update(cx, |this, cx| this.may_close(window, cx)).unwrap_or(true)
        });
    }

    /// Whether the window can close at once. If not, this asks the user, but never twice.
    fn may_close(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        // Chats that are only kept have no access.
        let chats = self.tiles.read(cx).chats().into_iter().map(|chat| chat.read(cx));
        let chats = chats.filter(|chat| chat.is_using_computer()).map(|chat| chat.title().clone());
        let titles = chats.collect::<Vec<_>>();
        if titles.is_empty() {
            return true;
        }
        // It may be behind others, such as when it is closed from an overview of all windows.
        window.activate_window();
        if self.closing.is_open() {
            return false;
        }
        let (held, handle) = (self.closing.open(), window.window_handle());
        ask::confirm("Close the app?", ask::what_ends(&titles), "Close", window, cx, move |cx| {
            // The dialog has this closure as long as it is open.
            let _ = &held;
            // The window is still busy with the click.
            cx.defer(move |cx| _ = handle.update(cx, |_, window, _| window.remove_window()));
        });
        false
    }

    /// Archives or deletes a chat. The user is asked before anything is lost.
    pub(super) fn remove_chat(
        &mut self,
        chat: &ChatRef,
        is_deleted: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let is_using_computer = self.find(&chat.key, cx).is_some_and(|it| it.read(cx).is_using_computer());
        let ends = is_using_computer.then(|| ask::what_ends(std::slice::from_ref(&chat.title)));
        let (sidebar, removed) = (self.sidebar.clone(), chat.clone());
        let remove = move |cx: &mut App| {
            sidebar.update(cx, |sidebar, cx| match is_deleted {
                true => sidebar.delete(removed.clone(), cx),
                false => sidebar.archive(removed.clone(), cx),
            });
        };
        if is_deleted {
            let mut text = format!("This will permanently delete “{}”. This cannot be undone.", chat.title);
            if let Some(ends) = ends {
                text += &format!("\n\n{ends}");
            }
            ask::confirm("Delete chat?", text, "Delete", window, cx, remove);
        } else if let Some(ends) = ends {
            ask::confirm("Archive chat?", ends, "Archive", window, cx, remove);
        } else {
            remove(cx);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::Question;

    #[test]
    fn a_question_is_open_as_long_as_its_dialog() {
        let mut question = Question::default();
        assert!(!question.is_open());
        let dialog = question.open();
        let copy = dialog.clone();
        drop(dialog);
        assert!(question.is_open());
        drop(copy);
        assert!(!question.is_open());
    }
}
