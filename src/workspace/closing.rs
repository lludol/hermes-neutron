//! What the app asks before chats lose the access to the computer while they aren't done. To close the window,
//! to archive or delete a chat, or to remove its machine, ends its access, and with it all that the chat still runs here.
//! The same goes for a message that is still on its way to Hermes. It also asks before results are deleted from the inbox.

use super::{Section, Workspace};
use crate::{
    ask,
    chat::{
        ChatKey, ChatRef, ChatView,
        resend::{Resends, Stage},
    },
    config::Machine,
    inbox::clean::Question as Cleaning,
};
use gpui::{App, Context, Window};
use gpui_kit::component::WindowExt;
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
        let Some(ends) = self.what_ends(|_| true, "close the app", cx) else { return true };
        // It may be behind others, such as when it is closed from an overview of all windows.
        window.activate_window();
        if self.closing.is_open() {
            return false;
        }
        let (held, handle) = (self.closing.open(), window.window_handle());
        ask::confirm("Close the app?", ends, "Close", window, cx, move |cx| {
            // The dialog has this closure as long as it is open.
            let _ = &held;
            // The window is still busy with the click.
            cx.defer(move |cx| _ = handle.update(cx, |_, window, _| window.remove_window()));
        });
        false
    }

    /// Says what is lost if the user does this to these chats now, such as “close the app”: what they do on the computer,
    /// and messages that are being sent.
    fn what_ends(&self, is_it: impl Fn(&ChatKey) -> bool, act: &str, cx: &App) -> Option<String> {
        let open = self.tiles.read(cx).chats();
        // Chats that are only kept have no access, but can still be sending.
        let chats = open.iter().chain(&self.kept).map(|chat| chat.read(cx)).filter(|chat| is_it(&chat.key));
        let chats = chats.collect::<Vec<_>>();
        let titles = |does: fn(&ChatView) -> bool| {
            let titles = chats.iter().filter(|chat| does(chat)).map(|chat| chat.title().clone());
            Some(titles.collect::<Vec<_>>()).filter(|titles| !titles.is_empty())
        };
        let ends = titles(ChatView::is_using_computer).map(|titles| ask::what_ends(&titles));
        let sends = titles(ChatView::is_sending).map(|titles| ask::what_may_not_arrive(&titles, act));
        // A new chat, or one that was closed long ago, isn't kept, but what was said there still is.
        let left = self.drafts.iter().filter(|(key, _)| is_it(key)).filter_map(|(_, it)| it.title_if_said());
        let said = titles(ChatView::has_words).into_iter().flatten().chain(left).collect::<Vec<_>>();
        let said = (!said.is_empty()).then(|| ask::what_was_said(&said));
        let lost = ends.into_iter().chain(sends).chain(said).collect::<Vec<_>>();
        (!lost.is_empty()).then(|| lost.join("\n\n"))
    }

    /// Archives or deletes a chat. The user is asked before anything is lost.
    pub(super) fn remove_chat(
        &mut self,
        chat: &ChatRef,
        is_deleted: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let act = if is_deleted { "delete the chat" } else { "archive the chat" };
        let ends = self.what_ends(|key| *key == chat.key, act, cx);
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

    /// Whether the user wrote something in a chat that Hermes doesn't have.
    fn has_draft(&self, key: &ChatKey, cx: &App) -> bool {
        let open = self.tiles.read(cx).chats();
        let mut views = open.iter().chain(&self.kept).map(|chat| chat.read(cx)).filter(|it| it.key == *key);
        views.any(|chat| chat.has_unsent(cx))
            || self.drafts.contains_key(key)
            || Resends::of(key, cx).is_some()
    }

    /// Asks before results of routines are deleted. The app looked first what there is to say, and the user can have
    /// gone on to something else since then.
    pub(super) fn ask_to_clean(&mut self, question: &Cleaning, window: &mut Window, cx: &mut Context<Self>) {
        if self.section != Section::Inbox || self.is_covered() || window.has_active_dialog(cx) {
            return;
        }
        let open = question.one().and_then(|item| self.find(&item.key, cx));
        let ends = open.map(|chat| chat.read(cx)).filter(|chat| chat.is_using_computer());
        let ends = ends.map(|chat| ask::what_ends(std::slice::from_ref(chat.title())));
        let (title, mut text, plan) = match question.ask(|key| self.has_draft(key, cx)) {
            Ok(question) => question,
            Err(why) => return self.inbox.update(cx, |inbox, cx| inbox.tell_user(why, cx)),
        };
        if let Some(ends) = ends {
            text += &format!("\n\n{ends}");
        }
        let (inbox, this) = (self.inbox.clone(), cx.weak_entity());
        ask::confirm(title, text, "Delete", window, cx, move |cx| {
            let this = this.clone();
            // Without an answer, nothing is known, and so the result stays.
            let has_draft =
                move |key: &ChatKey, cx: &App| this.upgrade().is_none_or(|it| it.read(cx).has_draft(key, cx));
            inbox.update(cx, |inbox, cx| inbox.delete(plan.clone(), has_draft, cx));
        });
    }

    /// Removes a machine from the app, if the user agrees.
    pub(super) fn remove_machine(&self, machine: &Machine, window: &mut Window, cx: &mut Context<Self>) {
        let mut text =
            format!("This will remove “{}” from this app. Its chats stay on the machine.", machine.name);
        let copies = Resends::all(cx).iter().filter(|copy| copy.chat.machine == machine.id);
        // Those that the app is just sending may not arrive any more.
        let copies = copies.filter(|copy| copy.mark().is_some() || copy.stage == Stage::Going);
        let copies = copies.collect::<Vec<_>>();
        let are_sure = copies.iter().all(|copy| copy.mark() == Some("Not sent"));
        let open = self.tiles.read(cx).routines();
        let forms = open.iter().chain(&self.unsaved).map(|routine| routine.read(cx));
        let forms = forms.filter(|it| it.key.machine == machine.id && it.is_dirty(cx)).count();
        if let Some(lost) = what_is_lost(copies.len(), are_sure, forms) {
            text += &format!("\n\n{lost}");
        }
        if let Some(ends) = self.what_ends(|key| key.machine == machine.id, "remove the machine", cx) {
            text += &format!("\n\n{ends}");
        }
        let (settings, id) = (self.settings.as_ref().map(|it| it.downgrade()), machine.id.clone());
        ask::confirm("Remove machine?", text, "Remove", window, cx, move |cx| {
            settings.as_ref().and_then(|it| it.update(cx, |settings, cx| settings.remove(&id, cx)).ok());
        });
    }
}

/// Says what is only here, and goes with a machine. If the messages aren't all `are_sure`, Hermes may have some.
fn what_is_lost(messages: usize, are_sure: bool, forms: usize) -> Option<String> {
    let about = match (messages, are_sure) {
        (1, true) => "that wasn't sent",
        (_, true) => "that weren't sent",
        (_, false) => "that may not have arrived",
    };
    let noun = if messages == 1 { "message" } else { "messages" };
    let messages = (messages > 0).then(|| format!("{messages} {noun} {about} will be lost."));
    let noun = if forms == 1 { "routine" } else { "routines" };
    let forms =
        (forms > 0).then(|| format!("What you changed in {forms} {noun} isn't saved, and will be lost."));
    let lost = messages.into_iter().chain(forms).collect::<Vec<_>>();
    (!lost.is_empty()).then(|| lost.join(" "))
}

#[cfg(test)]
mod tests {
    use super::{Question, what_is_lost};

    #[test]
    fn says_what_is_lost_with_a_machine() {
        let lost = |messages, are_sure, forms| what_is_lost(messages, are_sure, forms).unwrap_or_default();
        assert_eq!(what_is_lost(0, true, 0), None);
        assert_eq!(lost(1, true, 0), "1 message that wasn't sent will be lost.");
        assert_eq!(lost(2, true, 0), "2 messages that weren't sent will be lost.");
        assert_eq!(lost(1, false, 0), "1 message that may not have arrived will be lost.");
        assert_eq!(lost(0, true, 1), "What you changed in 1 routine isn't saved, and will be lost.");
        let both = "3 messages that may not have arrived will be lost. What you changed in 2 routines isn't \
                    saved, and will be lost.";
        assert_eq!(lost(3, false, 2), both);
    }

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
