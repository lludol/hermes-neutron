//! The chat of a kanban worker. Hermes takes a message there only while the task runs in this chat: after that, it accepts
//! one and refuses its turn before anybody reads it. So as soon as the task doesn't run here any more, there is no message
//! box. The user answers the task itself, or goes on in a new chat.

use super::{
    ChatEvent, ChatView, Unsent,
    cards::{Asking, card_button, card_buttons, card_title},
    joined,
    task_answer::{AnswerPlace, PlaceEvent, TaskAnswer, frame, goes_along, running_chat, saying, with_task},
};
use crate::{
    aside::About,
    drafts::{Drafts, For},
    gateway::Gateway,
    ids::{ChatId, KanbanId, SubmissionId},
    kanban::{Standing, State, answer, task_of},
    refs::{self, Kept},
    routines::calls::send,
    theme::{Theme, selectable},
    transcript::{Lost, list, string},
    voice::Dictates,
};
use gpui::{
    AnyElement, AppContext, Context, Entity, FocusHandle, Focusable, SharedString, Task, Window, div,
    prelude::*, rems,
};
use gpui_kit::component::{
    Disableable, Sizable,
    button::{Button, ButtonVariants},
};
use serde_json::{Value, json};
use std::{
    collections::HashSet,
    time::{Duration, Instant},
};

/// Hermes isn't asked twice for the same moment, such as when a chat is read and comes into view.
const PACE: Duration = Duration::from_secs(1);

/// The first rows of a chat can be something else than its first message.
const FIRST: usize = 4;

pub(super) struct Worker {
    /// Hermes says that a worker began this chat.
    is_one: bool,
    answer: Option<Entity<TaskAnswer>>,
    /// Where the user answers the task here.
    place: Option<Entity<AnswerPlace>>,
    /// What this chat is for its task, as far as that is known.
    standing: Option<Standing>,
    finding: Option<Task<()>>,
    asked_at: Option<Instant>,
    is_in_view: bool,
    /// It has the cursor while there is no field.
    focus: FocusHandle,
    /// The messages that nobody read and that are in a better place already.
    moved: HashSet<SubmissionId>,
    /// The user wants them in a new chat, which isn't open yet.
    is_moving: bool,
    saving: bool,
    /// The message box of this new chat is about a task, and is kept on the disk.
    is_kept: bool,
}

impl Worker {
    pub fn new(cx: &gpui::App) -> Self {
        Self {
            is_one: false,
            answer: None,
            place: None,
            standing: None,
            finding: None,
            asked_at: None,
            is_in_view: false,
            focus: cx.focus_handle(),
            moved: HashSet::new(),
            is_moving: false,
            saving: false,
            is_kept: false,
        }
    }
}

/// Hermes says who began a chat each time it is read.
fn is_of_worker(snapshot: &Value) -> bool {
    snapshot["info"]["source"] == "kanban"
}

/// What stands where the message box was.
fn says(standing: &Standing) -> &'static str {
    match standing {
        Standing::Here | Standing::Blocked => "",
        Standing::Elsewhere(_) => "This task runs in another chat now.",
        Standing::Rests(State::Done) => "This task is done, so nobody reads messages here.",
        Standing::Rests(State::Archived) => "This task is archived, so nobody reads messages here.",
        Standing::Rests(State::InReview) => "This task is in review, so nobody reads messages here.",
        Standing::Rests(State::NeedsUser) => "This task waits in triage, so nobody reads messages here.",
        Standing::Rests(_) => "This task is still to do, and nobody works on it now.",
    }
}

impl ChatView {
    /// Whether nobody would read a message here. As long as that isn't sure, the chat is like any other.
    pub(super) fn is_closed(&self) -> bool {
        self.worker.standing.as_ref().is_some_and(|it| *it != Standing::Here)
    }

    /// Whether the bar is there instead of the message box. A question that waits still needs its answer.
    pub(super) fn has_bar(&self) -> bool {
        self.is_closed() && self.transcript.prompts.is_empty()
    }

    fn own_ids(&self) -> [&ChatId; 2] {
        [&self.key.id, &self.session_id]
    }

    /// Hermes said who began this chat.
    pub(super) fn follow_source(&mut self, snapshot: &Value, cx: &mut Context<Self>) {
        self.worker.is_one |= is_of_worker(snapshot);
        self.ask_standing(true, cx);
    }

    /// The chat came into view, or isn't any more.
    pub fn set_in_view(&mut self, is_in_view: bool, cx: &mut Context<Self>) {
        if std::mem::replace(&mut self.worker.is_in_view, is_in_view) != is_in_view && is_in_view {
            self.ask_standing(false, cx);
        }
    }

    /// Asks Hermes what this chat is for its task, if it is the one of a worker. It `is_news` if something happened.
    pub(super) fn ask_standing(&mut self, is_news: bool, cx: &mut Context<Self>) {
        let is_soon = self.worker.asked_at.is_some_and(|at| at.elapsed() < PACE) && !is_news;
        let (Some(gateway), Some(session)) = (self.gateway.clone(), self.session.clone()) else { return };
        if !self.worker.is_one || is_soon || self.key.is_new() {
            return;
        }
        self.worker.asked_at = Some(Instant::now());
        if let Some(answer) = &self.worker.answer {
            return answer.update(cx, |answer, cx| {
                answer.set_session(session);
                answer.ask(cx);
            });
        }
        let first = self.params(json!({"order": "oldest", "limit": FIRST, "inline_images": false}));
        let chats = self.own_ids().map(ChatId::clone);
        let machine = self.key.machine.clone();
        self.worker.finding = Some(cx.spawn(async move |this, cx| {
            let Some(id) = first_task(&gateway, first).await else { return };
            let finding = session.aside(About::Kanban, move |session| {
                answer::find(&id, &chats, |request| send(session, &request))
            });
            let Ok(Some((place, task))) = finding.await else { return };
            this.update(cx, |this, cx| {
                let answer = TaskAnswer::of(&machine, place, cx);
                answer.update(cx, |answer, cx| {
                    answer.set_session(session);
                    answer.learn(task, cx);
                });
                cx.observe(&answer, |this, _, cx| this.standing_changed(cx)).detach();
                let place = this.place_for(answer.clone(), true, cx);
                (this.worker.answer, this.worker.place) = (Some(answer), Some(place));
                this.standing_changed(cx);
            })
            .ok();
        }));
    }

    /// A place to answer a task, here or in the box of a row.
    pub(super) fn place_for(
        &self,
        answer: Entity<TaskAnswer>,
        is_bar: bool,
        cx: &mut Context<Self>,
    ) -> Entity<AnswerPlace> {
        let place = cx.new(|cx| AnswerPlace::new(answer, is_bar, cx));
        cx.subscribe(&place, |_, _, event, cx| match event {
            PlaceEvent::OpenChat(chat) => cx.emit(ChatEvent::OpenChat(chat.clone())),
            PlaceEvent::AskInNew(answer) => cx.emit(ChatEvent::AskAboutTask(answer.clone())),
        })
        .detach();
        place
    }

    fn standing_changed(&mut self, cx: &mut Context<Self>) {
        let task = self.worker.answer.as_ref().and_then(|answer| answer.read(cx).task());
        // What isn't clear changes nothing.
        let Some(standing) = task.and_then(|task| task.standing(&self.own_ids())) else { return };
        if self.worker.standing.as_ref() != Some(&standing) {
            self.worker.standing = Some(standing);
            if self.is_closed() {
                self.stop_listening("Stopped, as the task doesn't run here any more", cx);
                self.files_at.close();
                self.commands.close();
            }
            // The buttons beside the messages come and go too.
            self.redraw(cx);
        }
        cx.notify();
    }

    /// Takes the cursor and the words out of a message box that isn't there any more. This comes before each drawing, since
    /// words can also come back into the box, such as those of a message that wasn't sent.
    pub(super) fn follow_bar(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.has_bar() {
            return;
        }
        let rows = self.rows;
        if let Some(place) = &self.worker.place {
            place.update(cx, |place, cx| place.set_rows(rows, cx));
        }
        if self.editing.is_some() {
            self.end_edit(window, cx);
        }
        let answer = self.worker.answer.as_ref().filter(|it| it.read(cx).takes_words()).cloned();
        let typed = self.composer.read(cx).value();
        if let Some(answer) = answer.filter(|_| !typed.trim().is_empty() && !self.is_preparing) {
            answer.update(cx, |answer, cx| answer.set_words(&joined(answer.words(cx), &typed), cx));
            self.set_draft(SharedString::default(), window, cx);
        }
        if self.composer.focus_handle(cx).is_focused(window) {
            self.focus(window, cx);
        }
    }

    /// A message can't be changed any more, so the words of the change are those of the next one.
    fn end_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_preparing {
            return;
        }
        let words = self.composer.read(cx).value();
        self.cancel_edit(window, cx);
        let text = joined(&self.composer.read(cx).value(), &words);
        self.set_draft(text.into(), window, cx);
    }

    /// Puts the cursor where the message box was.
    pub(super) fn focus_bar(&self, window: &mut Window, cx: &mut Context<Self>) {
        let place = self.worker.place.clone().filter(|it| it.read(cx).answer().read(cx).takes_words());
        match place {
            Some(place) => place.update(cx, |place, cx| place.focus(cx)),
            None => window.focus(&self.worker.focus, cx),
        }
    }

    /// Everything that the user wrote here as a message, as one text, if the box isn't there to show it.
    fn hidden_words(&self, cx: &gpui::App) -> String {
        let answer = self.worker.answer.as_ref().map_or("", |it| it.read(cx).words(cx));
        joined(&joined(answer, &self.composer.read(cx).value()), &self.hidden_files())
    }

    /// What is in the place of the message box.
    pub(super) fn bar(&self, theme: Theme, cx: &mut Context<Self>) -> AnyElement {
        let bar = div().track_focus(&self.worker.focus);
        let Some(standing) = self.worker.standing.clone() else { return bar.into_any_element() };
        let answer = self.worker.answer.clone();
        let has_place =
            standing == Standing::Blocked || answer.as_ref().is_some_and(|it| it.read(cx).is_under_way());
        if let Some(place) = self.worker.place.clone().filter(|_| has_place) {
            let files = self.hidden_files();
            let hidden = (!files.is_empty()).then(|| {
                let text = format!("Only a new chat can have your files: {files}");
                div().px_2().pt_1().text_xs().text_color(theme.muted).child(text)
            });
            return bar.child(place).children(hidden).into_any_element();
        }
        let task = answer.as_ref().and_then(|it| it.read(cx).task());
        let chat = task.and_then(|task| running_chat(&self.key.machine, task));
        let open = chat.map(|chat| {
            let open = Button::new("open-worker").outline().small().label("Open chat");
            open.on_click(cx.listener(move |_, _, _, cx| cx.emit(ChatEvent::OpenChat(chat.clone()))))
        });
        let ask = answer.map(|answer| {
            let ask = Button::new("ask-in-new").outline().small().label("Ask in a new chat");
            ask.on_click(cx.listener(move |_, _, _, cx| cx.emit(ChatEvent::AskAboutTask(answer.clone()))))
        });
        let words = self.hidden_words(cx);
        let words = (!words.is_empty()).then(|| goes_along(&words, theme));
        let content = saying(says(&standing).into()).children(ask).children(open).children(words);
        bar.child(frame(theme).bg(theme.panel).child(content)).into_any_element()
    }

    /// The names of files that the user added here, which an answer to a task can't have.
    fn hidden_files(&self) -> String {
        let files = self.attachments.iter().map(|it| it.name.clone());
        let kept = self.kept.iter().map(|it| refs::name(&it.path).to_owned());
        files.chain(kept).collect::<Vec<_>>().join(", ")
    }

    /// Whether a new chat about this task takes what the user wrote here, too.
    pub fn works_on(&self, answer: &Entity<TaskAnswer>) -> bool {
        self.worker.answer.as_ref() == Some(answer) && self.is_closed()
    }

    /// Hands over what the user wrote in this chat and didn't send, or what nobody read, for a new chat.
    pub fn take_for_new_chat(&mut self, window: &mut Window, cx: &mut Context<Self>) -> (Unsent, Vec<Kept>) {
        let unread = if self.worker.is_moving { self.take_unread() } else { String::new() };
        let (mut words, rest) = self.take_draft(cx).split();
        self.set_unsent(rest, window, cx);
        words.text = joined(&unread, &words.text).into();
        cx.notify();
        (words, self.take_kept_files())
    }

    /// Their new place is on the disk, or the disk didn't take it, and then nothing may be forgotten.
    pub fn unread_was_moved(&mut self, is_saved: Result<(), String>, cx: &mut Context<Self>) {
        if !std::mem::take(&mut self.worker.is_moving) {
            return;
        }
        match is_saved {
            Ok(()) => self.dismiss_unread(cx),
            Err(why) => {
                self.queue_error = Some(format!("The message stays here too, since {why}.").into());
                cx.notify();
            }
        }
    }

    /// Takes the words of these messages once.
    fn take_unread(&mut self) -> String {
        let unread = self.transcript.unread();
        let new = unread.into_iter().filter(|(id, _)| self.worker.moved.insert(id.clone()));
        new.fold(String::new(), |text, (_, words)| joined(&text, &words))
    }

    /// Puts into the message box of this new chat what the task of an old one is, and what the user wrote there.
    pub fn take_task(
        &mut self,
        introduction: &str,
        answer: &str,
        unsent: Unsent,
        files: Vec<Kept>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let words = joined(&unsent.text, answer);
        let text = with_task(&self.composer.read(cx).value(), introduction, &words);
        self.write(text, window, cx);
        self.attachments.extend(unsent.attachments);
        self.kept.extend(files);
        self.speech.dictation.put_back(unsent.said);
        self.worker.is_kept = true;
        self.keep_task(cx);
        self.focus(window, cx);
        cx.notify();
    }

    fn of_draft(&self) -> For {
        For::NewChat(self.key.profile.clone())
    }

    /// Brings back what was written about a task in this new chat before the app was closed.
    pub fn restore_task(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = Drafts::text(&self.key.machine, &self.of_draft(), cx).to_owned();
        if !self.key.is_new() || text.is_empty() {
            return;
        }
        self.worker.is_kept = true;
        if self.composer.read(cx).value().is_empty() {
            self.write(text, window, cx);
        }
    }

    /// Keeps the message about a task on the disk until it goes out.
    pub(super) fn keep_task(&mut self, cx: &mut Context<Self>) {
        if self.worker.is_kept {
            let text = self.composer.read(cx).value();
            Drafts::write(&self.key.machine, &self.of_draft(), &text, cx);
            self.worker.is_kept = self.key.is_new();
        }
    }

    fn use_as_answer(&mut self, cx: &mut Context<Self>) {
        let Some(answer) = self.worker.answer.clone().filter(|_| !self.worker.saving) else { return };
        let words = self.take_unread();
        answer.update(cx, |answer, cx| answer.set_words(&joined(&words, answer.words(cx)), cx));
        if let Some(place) = &self.worker.place {
            place.update(cx, |place, cx| place.focus(cx));
        }
        self.worker.is_moving = true;
        self.worker.saving = true;
        cx.notify();
        let saving = Drafts::save(cx);
        cx.spawn(async move |this, cx| {
            let saved = saving.await;
            this.update(cx, |this, cx| {
                this.worker.saving = false;
                this.unread_was_moved(saved, cx);
            })
            .ok();
        })
        .detach();
    }

    /// Takes the messages behind the lost turn out of the queue, or each of them would get lost in the same way, and then
    /// dismisses the turn.
    fn dismiss_unread(&mut self, cx: &mut Context<Self>) {
        let Some(lost) = self.transcript.lost.clone() else { return };
        let Some(gateway) = self.gateway.clone() else { return };
        let moved = &self.worker.moved;
        let waiting = self.transcript.queued.iter().filter(|it| moved.contains(&it.submission));
        let waiting = waiting.filter_map(|it| it.id.clone()).collect::<Vec<_>>();
        self.is_dismissing = true;
        cx.notify();
        let cancels = waiting.iter().map(|id| self.params(json!({"admission_id": id}))).collect::<Vec<_>>();
        cx.spawn(async move |this, cx| {
            let result = cancel(&gateway, cancels).await;
            this.update(cx, |this, cx| {
                this.is_dismissing = false;
                let (cancelled, error) = result;
                for id in waiting.iter().take(cancelled) {
                    let changes = this.transcript.cancelled(id);
                    this.changed(changes, cx);
                }
                match error {
                    None => this.dismiss_lost(&lost, cx),
                    Some(error) => {
                        this.transcript
                            .dismiss_failed(&lost.id, format!("Can't dismiss this. Try again. {error}"));
                        cx.notify();
                    }
                }
            })
            .ok();
        })
        .detach();
    }

    /// The card about messages that Hermes took and nobody read. There is none for a turn that Hermes began itself.
    pub(super) fn unread_card(
        &self,
        lost: &Lost,
        window: &mut Window,
        theme: Theme,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if !self.is_closed() || lost.is_held || lost.is_automatic {
            return None;
        }
        let is_busy = self.is_dismissing || self.worker.saving || !self.is_at_rest();
        let unread = self.transcript.unread();
        let answer = self.worker.answer.clone();
        let takes_words = answer.as_ref().is_some_and(|it| it.read(cx).takes_words());
        let button = match answer.filter(|_| !unread.is_empty()) {
            Some(_) if takes_words => card_button("unread-as-answer", "Use as answer")
                .tooltip("It goes into the field below, and nothing is sent yet")
                .on_click(cx.listener(|this, _, _, cx| this.use_as_answer(cx))),
            Some(answer) => card_button("unread-in-new-chat", "Ask in a new chat").on_click(cx.listener(
                move |this, _, _, cx| {
                    this.worker.is_moving = true;
                    cx.emit(ChatEvent::AskAboutTask(answer.clone()));
                },
            )),
            None => {
                let lost = lost.clone();
                card_button("dismiss-lost", "Dismiss")
                    .on_click(cx.listener(move |this, _, _, cx| this.dismiss_lost(&lost, cx)))
            }
        };
        let error = lost.error.clone();
        // The chat itself doesn't show it any more once it is read again. Those behind it are in the queue below.
        let words = unread.iter().find(|(id, _)| *id == lost.submission).map(|(_, words)| {
            div().text_color(theme.muted).child(selectable("unread-words", words.trim().to_owned()))
        });
        let content = div()
            .child("The chat of a finished task can't take messages.")
            .children(words)
            .children(error.map(|error| div().text_xs().text_color(theme.error).child(error)));
        let card = Asking {
            id: format!("unread-{}", lost.id).into(),
            color: theme.highlight,
            title: card_title("Your message wasn't read"),
            content: Some(content),
            most: rems(20.),
            answers: Some(card_buttons().child(button.primary().disabled(is_busy))),
        };
        Some(card.draw(window, cx))
    }
}

/// Cancels them one after the other, and returns how many it were before the first error.
async fn cancel(gateway: &Gateway, messages: Vec<Value>) -> (usize, Option<anyhow::Error>) {
    for (index, message) in messages.iter().enumerate() {
        if let Err(error) = gateway.call("prompt.cancel", message.clone()).await {
            return (index, Some(error));
        }
    }
    (messages.len(), None)
}

/// The task that the first message of a chat is about.
async fn first_task(gateway: &Gateway, params: Value) -> Option<KanbanId> {
    let answer = gateway.call("session.transcript", params).await.ok()?;
    let first = list(&answer["rows"]).find(|row| string(row, "role") == "user")?;
    task_of(string(first, "text"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_chat_that_a_worker_began_is_one() {
        assert!(is_of_worker(&json!({"info": {"source": "kanban"}})));
        for other in [json!({"info": {"source": "desktop"}}), json!({"info": {}}), json!({}), Value::Null] {
            assert!(!is_of_worker(&other), "{other}");
        }
    }

    #[test]
    fn says_why_nobody_reads_here() {
        let rests = [State::Done, State::Archived, State::InReview, State::NeedsUser, State::Waiting];
        let says = rests.map(|state| says(&Standing::Rests(state)));
        for (index, text) in says.iter().enumerate() {
            assert!(text.starts_with("This task ") && !says[..index].contains(text), "{text}");
        }
    }
}
