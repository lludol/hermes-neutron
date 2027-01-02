//! All about one task, at the side of the board, or in place of what a tab Today lists. What is in it is drawn as in a
//! chat: `src/chat/kanban.rs`.

use super::{
    Kanban, KanbanEvent,
    cards::{Card, Column},
    list::View,
};
use crate::{
    api::Session,
    aside::About,
    chat::{
        ChatKey, ChatRef, Reply,
        kanban::{self, Answer, Fold, TaskView, Unfolded, comments, formatted, has_no_task, until_formatted},
        task_answer::{AnswerPlace, PlaceEvent, TaskAnswer},
    },
    files::Files,
    ids::{ChatId, ProfileId},
    kanban::{Details, Row, State, answer::Place},
    theme::{Theme, status_dot},
};
use gpui::{
    AnyElement, App, Context, Entity, Hsla, ScrollHandle, SharedString, Task, Window, div, prelude::*, rems,
};
use gpui_kit::{
    base::ElementExt,
    component::{
        IconName, Sizable,
        button::{Button, ButtonVariants},
    },
};
use std::{sync::Arc, time::Duration};

/// Only a longer wait shows a loader.
const SLOW: Duration = Duration::from_millis(500);

/// The task in the panel.
pub struct Open {
    key: u64,
    pub machine: SharedString,
    /// What Hermes calls its board.
    pub board: String,
    /// As it was on the board last. It can be gone since.
    pub card: Arc<Card>,
    unfolded: Unfolded,
    files: Entity<Files>,
    asking: Task<()>,
    scroll: ScrollHandle,
}

impl Open {
    pub fn files(&self) -> &Entity<Files> {
        &self.files
    }

    /// Opens or closes a part, if `key` still is the one of this task.
    pub fn toggle<V: 'static>(&mut self, key: u64, fold: Fold, cx: &mut Context<V>) {
        if self.key == key {
            self.unfolded.toggle(fold, cx);
            cx.notify();
        }
    }
}

/// The texts of an answer as they are drawn.
pub struct Texts {
    why: Reply,
    result: Reply,
    body: Option<Reply>,
    comments: Option<Vec<Reply>>,
}

impl Texts {
    /// A text that is the same stays as it is, so that nothing flickers. So does a part that the user closed.
    fn new<V: 'static>(task: &Details, before: &Unfolded, cx: &mut Context<V>) -> Self {
        let old = before.answer.as_ref().and_then(|answer| answer.as_deref().ok());
        let text = |new: &str, old: Option<(&str, &Reply)>, cx: &mut Context<V>| match old {
            Some((text, reply)) if text == new => reply.clone(),
            _ => formatted(new, cx),
        };
        let why = text(&task.why, old.map(|old| (&*old.why, &before.why)), cx);
        let result = text(&task.result, old.map(|old| (&*old.result, &before.result)), cx);
        let (body, notes) = match old {
            None => (Some(formatted(&task.body, cx)), Some(comments(task, cx))),
            Some(old) => {
                let body = before.body.as_ref().map(|it| text(&task.body, Some((&old.body, it)), cx));
                let notes = before.comments.as_ref().map(|it| match task.comments == old.comments {
                    true => it.clone(),
                    false => comments(task, cx),
                });
                (body, notes)
            }
        };
        Self { why, result, body, comments: notes }
    }

    fn all(&self) -> Vec<Reply> {
        let texts = [&self.why, &self.result].into_iter().chain(&self.body);
        texts.chain(self.comments.iter().flatten()).cloned().collect()
    }
}

/// Whether an answer takes the place of the one before. What is known stays as long as Hermes only can't be reached.
fn is_news(old: Option<&Answer>, new: &Answer) -> bool {
    match old {
        Some(Ok(_)) if new.is_err() => has_no_task(new),
        Some(old) => old != new,
        None => true,
    }
}

/// Where the files of a task come from: Hermes hands them out to the chat that made them.
fn owner(machine: &SharedString, task: Option<&Details>) -> ChatKey {
    let (profile, id) =
        task.and_then(|task| task.chat.clone()).unwrap_or_else(|| (ProfileId::default(), ChatId::default()));
    ChatKey { machine: machine.clone(), profile, id }
}

/// The state of a card, until Hermes says all about the task.
fn state(card: &Card) -> Option<State> {
    match (card.column, &card.word) {
        (Column::Blocked, _) => Some(State::NeedsUser),
        (Column::Running, None) => Some(State::Working),
        (Column::ToDo, None) => Some(State::Waiting),
        (Column::Done, _) => Some(State::Done),
        _ => None,
    }
}

impl TaskView for Kanban {
    const IS_PANEL: bool = true;

    fn task_files(&self) -> Option<&Entity<Files>> {
        self.open.as_ref().map(Open::files)
    }

    fn task_machine(&self) -> Option<&SharedString> {
        self.open.as_ref().map(|open| &open.machine)
    }

    fn open_task_chat(chat: ChatRef, cx: &mut Context<Self>) {
        cx.emit(KanbanEvent::OpenChat(chat));
    }

    fn toggle_task_fold(&mut self, key: u64, fold: Fold, cx: &mut Context<Self>) {
        if let Some(open) = &mut self.open {
            open.toggle(key, fold, cx);
        }
    }
}

impl TaskPanel for Kanban {
    fn back(&self) -> &'static str {
        match self.view {
            View::List => "Back to the list",
            View::Board => "Back to the board",
        }
    }

    fn open(&self) -> Option<&Open> {
        self.open.as_ref()
    }

    fn open_mut(&mut self) -> &mut Option<Open> {
        &mut self.open
    }

    fn session(&self, machine: &SharedString, _: &App) -> Option<Session> {
        self.source(machine)?.session.clone()
    }

    fn ask_in_new(task: Entity<TaskAnswer>, cx: &mut Context<Self>) {
        cx.emit(KanbanEvent::AskAboutTask(task));
    }

    fn is_tight(&self) -> bool {
        self.has_tight_cards()
    }

    fn place(&self, open: &Open, _: &App) -> Option<SharedString> {
        self.machine_name(&open.machine)
    }
}

impl Kanban {
    /// Shows all about a task, in place of the one before.
    pub(super) fn open_task(
        &mut self,
        machine: SharedString,
        card: Arc<Card>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Escape closes it.
        self.focus(window, cx);
        if self.is_open(&machine, &card.id) {
            return;
        }
        let Some(it) = self.of(&machine) else { return };
        let board = it.slug();
        self.show_task(machine, board, card, cx);
    }
}

/// A view that shows all about one task at a time.
pub trait TaskPanel: TaskView {
    /// What the button says that leads back from a task.
    fn back(&self) -> &'static str;

    fn open(&self) -> Option<&Open>;

    fn open_mut(&mut self) -> &mut Option<Open>;

    /// The connection to a machine, if there is one.
    fn session(&self, machine: &SharedString, cx: &App) -> Option<Session>;

    /// The user wants a new chat about a task.
    fn ask_in_new(task: Entity<TaskAnswer>, cx: &mut Context<Self>);

    /// Whether there is no space for the words on the button back.
    fn is_tight(&self) -> bool;

    /// The names of the machine and the board, as far as they are needed.
    fn place(&self, open: &Open, cx: &App) -> Option<SharedString>;

    /// How the task is, with its color.
    fn state(&self, card: &Card, theme: Theme) -> (Hsla, SharedString) {
        let label = card.word.clone().unwrap_or(card.column.label().into());
        (super::page::color(card.column, theme), label)
    }

    /// What else is in the line above the task.
    fn badge(&self, _: Theme, _: &App) -> Option<AnyElement> {
        None
    }

    /// Asks about a task and shows it, in place of the one before.
    fn show_task(&mut self, machine: SharedString, board: String, card: Arc<Card>, cx: &mut Context<Self>) {
        let files = cx.new(|cx| Files::new(owner(&machine, None), cx));
        let key = files.entity_id().as_u64();
        cx.observe(&files, |_, _, cx| cx.notify()).detach();
        *self.open_mut() = Some(Open {
            key,
            machine,
            board,
            card,
            unfolded: Unfolded::default(),
            files,
            asking: Task::ready(()),
            scroll: ScrollHandle::new(),
        });
        self.ask_about_open(None, cx);
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(SLOW).await;
            this.update(cx, |this, cx| {
                if let Some(open) = this.open_mut().as_mut().filter(|open| open.key == key) {
                    open.unfolded.is_slow = true;
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    /// Returns whether one was open.
    fn close_task(&mut self, cx: &mut Context<Self>) -> bool {
        let was_open = self.open_mut().take().is_some();
        if was_open {
            cx.notify();
        }
        was_open
    }

    fn set_panel_in_view(&mut self, is_in_view: bool, cx: &mut Context<Self>) {
        let Some(open) = self.open_mut() else { return };
        open.asking = Task::ready(());
        open.files.update(cx, |files, cx| files.set_closed(!is_in_view, cx));
    }

    /// Asks Hermes about the task in the panel, if it is on this machine or on any.
    fn ask_about_open(&mut self, machine: Option<&SharedString>, cx: &mut Context<Self>) {
        let Some(open) = self.open() else { return };
        if machine.is_some_and(|it| *it != open.machine) {
            return;
        }
        let Some(session) = self.session(&open.machine, cx) else {
            if open.unfolded.answer.is_none() {
                self.take_answer(Err(kanban::OFFLINE.into()), None, cx);
            }
            return;
        };
        let (id, board, login) = (open.card.id.clone(), open.board.clone(), session.clone());
        let asking = session.aside(About::Kanban, move |session| kanban::ask(session, &id, &board));
        let asking = cx.spawn(async move |this, cx| {
            let Ok(answer) = asking.await else { return };
            let texts = this.update(cx, |this, cx| {
                let open = this.open()?;
                open.files.update(cx, |files, cx| files.connected(login, cx));
                is_news(open.unfolded.answer.as_ref(), &answer).then_some(())?;
                Some(answer.as_deref().ok().map(|task| Texts::new(task, &open.unfolded, cx)))
            });
            let Ok(Some(texts)) = texts else { return };
            until_formatted(&texts.as_ref().map(Texts::all).unwrap_or_default(), cx).await;
            this.update(cx, |this, cx| this.take_answer(answer, texts, cx)).ok();
        });
        if let Some(open) = self.open_mut() {
            open.asking = asking;
        }
    }

    fn take_answer(&mut self, answer: Answer, texts: Option<Texts>, cx: &mut Context<Self>) {
        let Some(open) = self.open_mut() else { return };
        let owner = owner(&open.machine, answer.as_deref().ok());
        open.files.update(cx, |files, _| {
            files.set_chat(&owner.id);
            files.set_owner(owner);
        });
        let unfolded = &mut open.unfolded;
        let was_open = (unfolded.body.is_some(), unfolded.comments.is_some(), unfolded.answer.is_none());
        let texts = texts.unwrap_or(Texts {
            why: Reply::default(),
            result: Reply::default(),
            body: None,
            comments: None,
        });
        (unfolded.why, unfolded.result) = (texts.why, texts.result);
        // The user can have closed a part meanwhile.
        let (has_body, has_comments, is_first) = was_open;
        unfolded.body = texts.body.filter(|_| has_body || is_first);
        unfolded.comments = texts.comments.filter(|_| has_comments || is_first);
        unfolded.answer = Some(answer);
        self.update_place(cx);
        cx.notify();
    }

    /// Gives the panel the place where the user answers the task, and tells that how the task is now.
    fn update_place(&mut self, cx: &mut Context<Self>) {
        let Some(open) = self.open() else { return };
        let session = self.session(&open.machine, cx);
        let (Some(Ok(task)), Some(session)) = (&open.unfolded.answer, session) else { return };
        let task = (**task).clone();
        let known = open.unfolded.place.as_ref().map(|it| it.read(cx).answer().clone());
        let place = Place { id: open.card.id.clone(), board: open.board.clone() };
        let answer = known.clone().unwrap_or_else(|| TaskAnswer::of(&open.machine, place, cx));
        answer.update(cx, |answer, cx| {
            answer.set_session(session);
            answer.learn(task, cx);
        });
        if known.is_some() {
            return;
        }
        let place = cx.new(|cx| AnswerPlace::new(answer.clone(), false, cx));
        cx.subscribe(&place, |_, _, event, cx| match event {
            PlaceEvent::OpenChat(chat) => Self::open_task_chat(chat.clone(), cx),
            PlaceEvent::AskInNew(answer) => Self::ask_in_new(answer.clone(), cx),
        })
        .detach();
        let key = open.key;
        cx.observe(&answer, move |this, answer, cx| this.answer_changed(key, &answer, cx)).detach();
        if let Some(open) = self.open_mut() {
            open.unfolded.place = Some(place);
        }
    }

    /// The task is another than the panel says, such as right after the answer of the user.
    fn answer_changed(&mut self, key: u64, answer: &Entity<TaskAnswer>, cx: &mut Context<Self>) {
        let Some(open) = self.open().filter(|open| open.key == key) else { return };
        let old = open.unfolded.answer.as_ref().and_then(|it| it.as_deref().ok());
        if answer.read(cx).task().is_some_and(|new| old != Some(new)) {
            self.ask_about_open(None, cx);
        }
        cx.notify();
    }

    /// The panel. If it `is_alone`, it has the place of the columns, and a way back.
    fn panel(&self, is_alone: bool, theme: Theme, cx: &mut Context<Self>) -> Option<AnyElement> {
        let open = self.open()?;
        let card = &open.card;
        let task = open.unfolded.answer.as_ref().and_then(|answer| answer.as_deref().ok());
        let is_gone = open.unfolded.answer.as_ref().is_some_and(has_no_task)
            || task.is_some_and(|task| task.state == Some(State::Archived));
        let row = Row {
            task: Some(&card.id),
            board: &open.board,
            title: &card.title,
            assignee: card.assignee.as_ref(),
            // Nobody knows how one is that isn't there any more.
            state: state(card).filter(|_| !is_gone),
            result: None,
        };
        let place = (!is_gone).then(|| {
            let (color, label) = match task.is_some_and(|task| task.is_blocked) {
                // It can be in triage, where Hermes puts a task that was blocked twice.
                true => (theme.warning, Column::Blocked.label().into()),
                false => self.state(card, theme),
            };
            div().flex().flex_none().items_center().gap_2().child(status_dot(color)).child(div().child(label))
        });
        let close = cx.listener(|this, _: &gpui::ClickEvent, _, cx| _ = this.close_task(cx));
        let words = self.back();
        let back = Button::new("back").ghost().small().icon(IconName::ArrowLeft);
        let back = if self.is_tight() { back.tooltip(words) } else { back.label(words) };
        let back = back.on_click(cx.listener(|this, _, _, cx| _ = this.close_task(cx)));
        let shut = Button::new("close-task").ghost().small().icon(IconName::Close).tooltip("Close (Escape)");
        let head = div()
            .flex()
            .flex_none()
            .items_center()
            .gap_3()
            .px_3()
            .h(rems(2.5))
            .border_b_1()
            .border_color(theme.border)
            .when(is_alone, |it| it.child(back))
            .children(place)
            .children(self.badge(theme, cx))
            .children(
                self.place(open, cx)
                    .map(|name| div().min_w_0().truncate().text_xs().text_color(theme.faint).child(name)),
            )
            .child(div().flex_1())
            .when(!is_alone, |it| it.child(shut.on_click(close)));
        let content = self.task_details(open.key, row, &open.unfolded, theme, cx);
        let content = div()
            .id(("task", open.key))
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .track_scroll(&open.scroll)
            .p_3()
            .child(content);
        let panel = div()
            .flex()
            .flex_col()
            .size_full()
            .rounded_md()
            .border_1()
            .border_color(theme.border)
            .bg(theme.panel)
            .overflow_hidden()
            .child(head)
            .child(content);
        // As in a tile, a selection of text that begins in it stays in it.
        Some(panel.contain_text_selection(("task-text", open.key)).into_any_element())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::NO_TASK;
    use serde_json::json;

    fn answer(status: &str) -> Answer {
        let task = json!({"task": {"id": "t_1", "title": "Water the beds", "status": status}});
        Ok(Box::new(Details::parse(&task, &"t_1".into()).unwrap()))
    }

    #[test]
    fn an_answer_is_drawn_only_if_it_says_something_new() {
        let (todo, done) = (answer("todo"), answer("done"));
        assert!(is_news(None, &todo));
        // The task moved while its panel is open.
        assert!(is_news(Some(&todo), &done));
        assert!(!is_news(Some(&done), &answer("done")));
    }

    #[test]
    fn only_a_task_that_is_gone_takes_away_what_is_known() {
        let (known, gone, lost) = (answer("todo"), Err(NO_TASK.into()), Err("Timeout".into()));
        assert!(is_news(Some(&known), &gone));
        assert!(!is_news(Some(&known), &lost));
        // Nothing was known, so the reason is shown, and then the task.
        assert!(is_news(None, &lost) && is_news(Some(&lost), &known));
    }
}
