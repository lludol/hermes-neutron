//! What the app asks before chats lose the access to the computer while they aren't done. To close the window,
//! to archive or delete a chat, or to remove its machine, ends its access, and with it all that the chat still runs here.
//! The same goes for a message that is still on its way to Hermes, for one that only the app has, since it couldn't be
//! saved, for a question on the side without an answer, and for notes of a group that aren't saved. It also asks before
//! results are deleted from the inbox, and before a program in a terminal may end.

use super::{Section, Workspace, rooms::draft_key};
use crate::{
    ask,
    chat::{
        ChatKey, ChatRef, ChatView,
        resend::{Resend, Resends, Stage},
    },
    config::Machine,
    device,
    groups::Unfinished,
    inbox::clean::{Question as Cleaning, What},
    store,
    voice::Dictates,
};
use futures::{FutureExt, select_biased};
use gpui::{App, Context, Task, Window};
use gpui_kit::component::WindowExt;
use std::{
    rc::{Rc, Weak},
    time::Duration,
};

/// How long the disk gets to save what isn't there yet, before the user is asked.
const PATIENCE: Duration = Duration::from_secs(2);

/// Whether the dialog is open that asks whether to close the window.
#[derive(Default)]
pub(super) struct Question {
    dialog: Weak<()>,
    /// Finds out what the disk has, before the question.
    looking: Option<Task<()>>,
}

/// What the disk has of the messages that Hermes may not have.
#[derive(Default)]
struct OnDisk {
    groups: Unfinished,
    resends: Vec<Resend>,
    /// Why it isn't all, for the end of a sentence.
    why: String,
}

impl Question {
    fn is_open(&self) -> bool {
        self.dialog.strong_count() > 0
    }

    /// The question is open as long as somebody holds the result.
    fn open(&mut self) -> Rc<()> {
        let held = Rc::new(());
        self.dialog = Rc::downgrade(&held);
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

    /// Whether the window can close at once. If not, it closes a moment later, or this asks the user.
    fn may_close(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(saving) = self.save_again(cx) else { return self.ask_to_close(None, window, cx) };
        let timer = cx.background_executor().timer(PATIENCE);
        self.closing.looking = Some(cx.spawn_in(window, async move |this, cx| {
            let disk = select_biased! {
                disk = saving.fuse() => disk,
                _ = timer.fuse() => OnDisk { why: "the disk doesn't answer".into(), ..OnDisk::default() },
            };
            this.update_in(cx, |this, window, cx| {
                if this.ask_to_close(Some(&disk), window, cx) {
                    window.remove_window();
                }
            })
            .ok();
        }));
        false
    }

    /// Tries once more to save the messages that Hermes may not have, and reads what the disk has of them then. There is
    /// nothing to wait for if there are none.
    fn save_again(&self, cx: &mut Context<Self>) -> Option<impl Future<Output = OnDisk> + Unpin + use<>> {
        let groups = self.groups.update(cx, |groups, _| groups.save_again());
        // A change that was only begun is saved once the app ends, so it matters whether that works.
        let has_resends =
            !Resends::all(cx).is_empty() || self.chats_with(ChatView::has_begun_edit, cx).count() > 0;
        let resends = has_resends.then(|| Resends::save_again(cx));
        (groups.is_some() || resends.is_some()).then(|| {
            Box::pin(async move {
                let mut why = String::new();
                if let Some(saving) = groups {
                    why = saving.await.err().unwrap_or_default();
                }
                if let Some(saving) = resends
                    && let Err(error) = saving.await
                {
                    why = store::why_resends_unsaved(&error);
                }
                let (groups, resends) = (store::groups_on_disk().await, store::resends_on_disk().await);
                OnDisk { groups, resends, why }
            })
        })
    }

    /// Asks the user before anything is lost with the window, but never twice. Returns whether there is nothing to ask.
    fn ask_to_close(&mut self, disk: Option<&OnDisk>, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let act = "close the app";
        let unsaved = disk.and_then(|disk| self.what_isnt_saved(disk, act, cx));
        let notes = self.what_notes_go(None, act, cx);
        let shells = self.what_shells_end(None, act, cx);
        let lost = self.what_ends(|_| true, act, cx).into_iter().chain(unsaved).chain(notes).chain(shells);
        let lost = lost.collect::<Vec<_>>();
        if lost.is_empty() {
            return true;
        }
        let ends = lost.join("\n\n");
        // It may be behind others, such as when it is closed from an overview of all windows.
        window.activate_window();
        if self.closing.is_open() {
            return false;
        }
        let (held, handle, this) = (self.closing.open(), window.window_handle(), cx.weak_entity());
        ask::confirm("Close the app?", ends, "Close", window, cx, move |cx| {
            // The dialog has this closure as long as it is open.
            let _ = &held;
            // The disk may work again by now. The app waits for it before it ends.
            this.update(cx, |this, cx| drop(this.save_again(cx))).ok();
            // The window is still busy with the click.
            cx.defer(move |cx| _ = handle.update(cx, |_, window, _| window.remove_window()));
        });
        false
    }

    /// Says which messages only the app has, and not the disk.
    fn what_isnt_saved(&self, disk: &OnDisk, act: &str, cx: &App) -> Option<String> {
        let [mut words, files] = self.groups.read(cx).only_here(&disk.groups);
        // What is said about a message that is on its way is enough.
        let sending = self.chats_with(is_only_here, cx).map(|chat| &chat.key).collect::<Vec<_>>();
        let chats = Resends::only_here(&disk.resends, cx).filter(|copy| !sending.contains(&&copy.chat));
        words.extend(chats.map(|copy| copy.title.clone()));
        if !disk.why.is_empty() {
            words.extend(self.chats_with(ChatView::has_begun_edit, cx).map(|chat| chat.title().clone()));
        }
        let words = (!words.is_empty()).then(|| ask::what_isnt_saved(&words, &disk.why, act));
        let files = (!files.is_empty()).then(|| ask::what_files_go(&files, act));
        let lost = words.into_iter().chain(files).collect::<Vec<_>>();
        (!lost.is_empty()).then(|| lost.join("\n\n"))
    }

    /// Says which groups have a purpose or notes that only the app has, and that go with it or with this machine.
    fn what_notes_go(&self, machine: Option<&Machine>, act: &str, cx: &App) -> Option<String> {
        let titles = self.groups.read(cx).notes_only_here(machine.map(|it| &it.id), cx);
        (!titles.is_empty()).then(|| ask::what_notes_go(&titles, act))
    }

    /// The chats that the app has in memory, of which this is true.
    fn chats_with<'a>(
        &'a self,
        does: fn(&ChatView, &App) -> bool,
        cx: &'a App,
    ) -> impl Iterator<Item = &'a ChatView> {
        // Chats that are only kept have no access, but can still be sending.
        let chats = self.tiles.read(cx).chats().into_iter().chain(self.kept.iter().cloned());
        chats.map(|chat| chat.read(cx)).filter(move |chat| does(chat, cx))
    }

    /// Says what is lost if the user does this to these chats now, such as “close the app”: what they do on the computer,
    /// messages that are being sent, answers to questions on the side, and what the user said.
    fn what_ends(&self, is_it: impl Fn(&ChatKey) -> bool, act: &str, cx: &App) -> Option<String> {
        let titles = |does: fn(&ChatView, &App) -> bool| {
            let chats = self.chats_with(does, cx).filter(|chat| is_it(&chat.key));
            let titles = chats.map(|chat| chat.title().clone()).collect::<Vec<_>>();
            Some(titles).filter(|titles| !titles.is_empty())
        };
        let ends = titles(|chat, _| chat.is_using_computer()).map(|titles| ask::what_ends(&titles));
        let sends = titles(|chat, cx| is_only_here(chat, cx) && !chat.is_starting_goal());
        let sends = sends.map(|titles| ask::what_may_not_arrive(&titles, act));
        let starts =
            titles(|chat, _| chat.is_starting_goal()).map(|titles| ask::what_may_start(&titles, act));
        let asks = titles(|chat, _| chat.is_asked_aside());
        let asks = asks.map(|titles| ask::what_is_not_answered(&titles, act));
        // A new chat, or one that was closed long ago, isn't kept, but what was said there still is.
        let left = self.drafts.iter().filter(|(key, _)| is_it(key)).filter_map(|(_, it)| it.title_if_said());
        let rooms = self.tiles.read(cx).rooms().into_iter().map(|room| room.read(cx));
        let rooms = rooms.filter(|room| room.has_words() && is_it(&draft_key(&room.key)));
        let rooms = rooms.map(|room| room.title().clone());
        let said = titles(|chat, _| chat.has_words()).into_iter().flatten().chain(rooms).chain(left);
        let said = said.collect::<Vec<_>>();
        let said = (!said.is_empty()).then(|| ask::what_was_said(&said));
        let lost = ends.into_iter().chain(sends).chain(starts).chain(asks).chain(said).collect::<Vec<_>>();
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
        if self.section != Section::Inbox || self.is_covered(cx) || window.has_active_dialog(cx) {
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

    /// Archives results of routines without a question, since that can be undone and their tabs stay open.
    pub(super) fn archive_results(&mut self, what: &What, cx: &mut Context<Self>) {
        // To archive a chat ends its access to the computer, and this would end what still runs without a question.
        if let What::One(key) = what
            && let Some(chat) = self.find(key, cx).filter(|chat| chat.read(cx).is_using_computer())
        {
            let title = chat.read(cx).title().clone();
            let why =
                format!("“{title}” wasn't archived. Hermes still uses your computer there. End that first.");
            return self.inbox.update(cx, |inbox, cx| inbox.tell_user(why, cx));
        }
        let this = cx.weak_entity();
        // Without an answer, nothing is known, and so the result stays.
        let has_draft =
            move |key: &ChatKey, cx: &App| this.upgrade().is_none_or(|it| it.read(cx).has_draft(key, cx));
        self.inbox.update(cx, |inbox, cx| inbox.archive(what, has_draft, cx));
    }

    /// Hermes has archived these results, or brought them back.
    pub(super) fn results_moved(&mut self, keys: &[ChatKey], is_archived: bool, cx: &mut Context<Self>) {
        for key in keys.iter().filter(|_| is_archived) {
            if let Some(chat) = self.find(key, cx) {
                chat.update(cx, |chat, cx| chat.end_access(device::NOT_LET, cx));
            }
        }
        self.sidebar.update(cx, |sidebar, cx| sidebar.results_moved(keys, is_archived, cx));
    }

    /// Saves a new address or login of a machine, if the user agrees to what that ends. Without anything to lose, it is
    /// saved at once.
    pub(super) fn ask_to_move(
        &self,
        machine: &Machine,
        skip_check: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(settings) = &self.settings else { return };
        let settings = settings.downgrade();
        let save = move |cx: &mut App| {
            settings.update(cx, |settings, cx| settings.save(skip_check, true, cx)).ok();
        };
        let chats = self.chats_with(|chat, _| chat.is_using_computer(), cx);
        let chats = chats.filter(|chat| chat.key.machine == machine.id);
        let titles = chats.map(|chat| chat.title().clone()).collect::<Vec<_>>();
        let ends = (!titles.is_empty()).then(|| ask::what_ends(&titles));
        let shells = self.what_shells_end(Some(&machine.id), "change the address or login", cx);
        let lost = ends.into_iter().chain(shells).collect::<Vec<_>>();
        if lost.is_empty() {
            save(cx);
        } else {
            ask::confirm("Change machine?", lost.join("\n\n"), "Change", window, cx, save);
        }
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
        let act = "remove the machine";
        let ends = self.what_ends(|key| key.machine == machine.id, act, cx);
        let shells = self.what_shells_end(Some(&machine.id), act, cx);
        for lost in ends.into_iter().chain(self.what_notes_go(Some(machine), act, cx)).chain(shells) {
            text += &format!("\n\n{lost}");
        }
        let (settings, id) = (self.settings.as_ref().map(|it| it.downgrade()), machine.id.clone());
        ask::confirm("Remove machine?", text, "Remove", window, cx, move |cx| {
            settings.as_ref().and_then(|it| it.update(cx, |settings, cx| settings.remove(&id, cx)).ok());
        });
    }
}

/// Whether what the user sent is on its way, and nothing else has it.
fn is_only_here(chat: &ChatView, cx: &App) -> bool {
    chat.is_sending() || chat.is_sending_edit(cx)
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
