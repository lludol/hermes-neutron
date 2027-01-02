//! The tasks on the kanban board of Hermes, as rows that unfold: one where the chat hands out a task, and one for the
//! notice about its end. The notice stays what happened then, and Hermes is asked about it only when it is unfolded. The
//! other row says how the task is now, and asks for that while it is drawn.

use super::{
    ChatEvent, ChatKey, ChatRef, ChatView, Reply,
    boxed::Head,
    elapsed,
    entry::{MAX_FORMATTING, step_row, text_column, texts_with_state},
    task_answer::{AnswerPlace, TaskAnswer},
};
use crate::{
    agents::{AgentKey, Faces},
    ago::{user_zone, when},
    api::{NO_TASK, Session},
    attachment::readable_size,
    files::Files,
    highlight,
    ids::{KanbanId, ProfileId},
    kanban::{Comment, Details, Handed, Notice, Row, State, answer},
    refs::{self, Part},
    theme::{
        Theme, beside_text, clock_icon, icon_slot, loader, pencil_icon, profile_hue, retry_icon, selectable,
        title_tooltip, todo_icon,
    },
    transcript::{Entry, Item},
};
use gpui::{
    AnyElement, AsyncApp, Context, Div, Entity, FontWeight, Hsla, SharedString, Stateful, Task, div,
    prelude::*, relative, rems,
};
use gpui_kit::component::{
    Icon, IconName, Sizable,
    button::{Button, ButtonVariants},
};
use jiff::Timestamp;
use std::{
    collections::HashMap,
    time::{Duration, Instant},
};

/// Only a longer wait shows a loader.
const SLOW: Duration = Duration::from_millis(500);

/// Hermes doesn't say when a task starts, so it is asked again after this, as long as the task goes on.
const PAUSE: Duration = Duration::from_secs(30);

pub const OFFLINE: &str = "There is no connection to Hermes, so there is no more about this task now.";
const NOT_READABLE: &str = "Hermes said something about this task that this app can't read.";

/// What is known of the tasks that have a row.
#[derive(Default)]
pub(super) struct Tasks {
    /// The rows that are unfolded, by their entry's key.
    unfolded: HashMap<u64, Unfolded>,
    /// How many times Hermes was asked, which names the question.
    asked: u64,
    /// How those are now that the chat has handed out.
    known: HashMap<KanbanId, Known>,
    /// The question that no click asked. There is one at a time.
    asking: Option<u64>,
    /// Draws the rows again when it is time to ask, and when that is.
    timer: Option<(Instant, Task<()>)>,
}

#[derive(Default)]
struct Known {
    state: Option<State>,
    /// When Hermes was asked last. It is missing if it has to be asked, also after news.
    asked_at: Option<Instant>,
    /// The newest question that was answered. The answer to an older one says nothing any more.
    request: u64,
    /// The last answer said nothing about the state.
    is_unsure: bool,
    /// Hermes doesn't have the task, or has no board.
    is_gone: bool,
}

/// When Hermes is asked about a task by itself.
#[derive(Debug, PartialEq)]
enum Due {
    /// With this question.
    Now(u64),
    At(Instant),
    /// Not before something else happens.
    No,
}

impl Known {
    fn is_over(&self) -> bool {
        matches!(self.state, Some(State::Archived | State::Done))
    }

    /// How long nobody has to ask, if anybody has to at all. `is_in_use` says whether the user looks at the window.
    fn pause(&self, is_in_use: bool, now: Instant) -> Option<Duration> {
        let waits_for_user = self.state == Some(State::NeedsUser) && !self.is_unsure;
        match self.asked_at {
            _ if self.is_gone => None,
            None => Some(Duration::ZERO),
            Some(_) if !is_in_use || self.is_over() || waits_for_user => None,
            Some(at) => Some(PAUSE.saturating_sub(now.saturating_duration_since(at))),
        }
    }
}

pub type Answer = Result<Box<Details>, SharedString>;

#[derive(Default)]
pub struct Unfolded {
    request: u64,
    pub is_slow: bool,
    /// It is missing while Hermes is asked.
    pub answer: Option<Answer>,
    pub result: Reply,
    /// The task, if the row says how that is now. Then the box does too.
    follows: Option<KanbanId>,
    /// Why it is blocked, in the panel of the board.
    pub why: Reply,
    /// What the task is, once the user wants to see it.
    pub body: Option<Reply>,
    pub comments: Option<Vec<Reply>>,
    /// Where the user answers the task.
    pub place: Option<Entity<AnswerPlace>>,
}

/// A part of the box that is closed at first.
#[derive(Clone, Copy, PartialEq)]
pub enum Fold {
    Task,
    Comments,
}

/// An unfolded row while the chat is read again, which gives it another key.
pub(super) struct Kept {
    row: Option<i64>,
    item: Item,
    unfolded: Unfolded,
}

impl Tasks {
    /// Unfolds a row, and names the question about its task. `result` is what the notice says itself.
    fn open(&mut self, key: u64, result: Reply) -> u64 {
        self.asked += 1;
        self.unfolded.insert(key, Unfolded { request: self.asked, result, ..Default::default() });
        self.asked
    }

    /// The row that waits for the answer to this question, if it wasn't closed since.
    fn waiting(&mut self, request: u64) -> Option<(u64, &mut Unfolded)> {
        let mut rows = self.unfolded.iter_mut();
        let (key, row) = rows.find(|(_, row)| row.request == request && row.answer.is_none())?;
        Some((*key, row))
    }

    /// Takes an answer, and returns the key of its row.
    fn answered(&mut self, request: u64, answer: Answer, result: Option<Reply>) -> Option<u64> {
        let (key, row) = self.waiting(request)?;
        row.answer = Some(answer);
        if let Some(result) = result {
            row.result = result;
        }
        Some(key)
    }

    pub(super) fn keep(&mut self, entries: &[Entry]) -> Vec<Kept> {
        let kept = entries.iter().rev().filter_map(|entry| {
            let unfolded = self.unfolded.remove(&entry.key)?;
            Some(Kept { row: entry.row, item: entry.item.clone(), unfolded })
        });
        let kept = kept.collect();
        self.unfolded.clear();
        kept
    }

    /// Finds the rows again. What came live gets the number of its row only now.
    pub(super) fn restore(&mut self, kept: Vec<Kept>, entries: &[Entry]) {
        for Kept { row, item, unfolded } in kept {
            let is_same = |entry: &&Entry| {
                let is_row = row.is_none() || entry.row.is_none() || row == entry.row;
                is_row && entry.item.task() == item.task()
            };
            let mut same = entries.iter().rev().filter(is_same).map(|entry| entry.key);
            if let Some(key) = same.find(|key| !self.unfolded.contains_key(key)) {
                self.unfolded.insert(key, unfolded);
            }
        }
    }

    pub(super) fn is_unfolded(&self, key: u64) -> bool {
        self.unfolded.contains_key(&key)
    }

    /// The chat is read again, or has a new connection, so anything can have happened. What is over stays so.
    pub(super) fn outdate(&mut self) {
        self.known.values_mut().filter(|it| !it.is_over()).for_each(|it| it.asked_at = None);
    }

    /// Hermes says that something happened to a task. For one that is known to be done, the news can be just that.
    pub(super) fn heard(&mut self, notice: &Notice) {
        let known = self.known.get_mut(&notice.task);
        if let Some(known) = known.filter(|it| !it.is_over() || notice.state != State::Done) {
            known.asked_at = None;
        }
    }

    /// Whether Hermes is asked about the task of a row that is drawn.
    fn look(&mut self, id: &KanbanId, is_in_use: bool, now: Instant) -> Due {
        let known = self.known.entry(id.clone()).or_default();
        match known.pause(is_in_use, now) {
            None => Due::No,
            Some(pause) if !pause.is_zero() => Due::At(now + pause),
            // The answer draws the rows again.
            Some(_) if self.asking.is_some() => Due::No,
            Some(_) => {
                known.asked_at = Some(now);
                self.asked += 1;
                self.asking = Some(self.asked);
                Due::Now(self.asked)
            }
        }
    }

    /// Takes over how a task is now, if the chat has handed it out. What isn't clear changes nothing. Returns whether
    /// this is the newest answer about it.
    fn learn(&mut self, id: &KanbanId, request: u64, answer: &Answer, now: Instant) -> bool {
        self.asking.take_if(|it| *it == request);
        let Some(known) = self.known.get_mut(id).filter(|it| it.request < request) else { return false };
        known.request = request;
        // Unless there was news since.
        known.asked_at = known.asked_at.map(|_| now);
        let state = answer.as_ref().ok().and_then(|task| task.state);
        known.is_gone = has_no_task(answer);
        known.is_unsure = state.is_none();
        if state.is_some() || known.is_gone {
            known.state = state;
        }
        true
    }

    /// The unfolded rows that show something else than this answer, although they say how the task is now.
    fn outdated(&self, id: &KanbanId, answer: &Answer) -> Vec<u64> {
        let is_clear = answer.is_ok() || has_no_task(answer);
        let is_old = |row: &Unfolded| {
            row.follows.as_ref() == Some(id) && row.answer.as_ref().is_some_and(|old| old != answer)
        };
        let old = self.unfolded.iter().filter(|(_, row)| is_clear && is_old(row));
        old.map(|(key, _)| *key).collect()
    }

    /// The text may have another size.
    pub(super) fn forget_heights(&self) {
        for row in self.unfolded.values() {
            let replies =
                [&row.result, &row.why].into_iter().chain(&row.body).chain(row.comments.iter().flatten());
            replies.for_each(|reply| reply.heights.borrow_mut().forget_all());
        }
    }
}

impl ChatView {
    /// Asks about the task of a row that is drawn, if it is time to, and sees to it that somebody does later.
    pub(super) fn look_at_task(
        &mut self,
        id: KanbanId,
        board: String,
        is_in_use: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(session) = self.session.clone().filter(|_| self.is_live()) else { return };
        let now = Instant::now();
        match self.tasks.look(&id, is_in_use, now) {
            Due::Now(request) => self.ask_about_task(session, id, board, request, cx),
            Due::At(at) if self.tasks.timer.as_ref().is_none_or(|(before, _)| at < *before) => {
                let timer = cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(at - now).await;
                    this.update(cx, |this, cx| {
                        this.tasks.timer = None;
                        this.redraw(cx);
                    })
                    .ok();
                });
                self.tasks.timer = Some((at, timer));
            }
            Due::At(_) | Due::No => {}
        }
    }

    /// Unfolds a row and asks about its task, or closes it and forgets what it showed.
    fn toggle_task(&mut self, key: u64, cx: &mut Context<Self>) {
        if self.tasks.unfolded.remove(&key).is_some() {
            return self.box_changed(key, cx);
        }
        let item = self.transcript.entries().iter().find(|entry| entry.key == key).map(|entry| &entry.item);
        let Some(row) = item.and_then(Item::task) else { return };
        let Some(id) = row.task.cloned() else { return };
        let follows = matches!(item, Some(Item::Tool(_))).then(|| id.clone());
        let board = row.board.to_owned();
        let result = formatted(row.result.unwrap_or_default(), cx);
        let request = self.tasks.open(key, result);
        if let Some(row) = self.tasks.unfolded.get_mut(&key) {
            row.follows = follows;
        }
        self.box_changed(key, cx);
        let Some(session) = self.session.clone() else {
            self.tasks.answered(request, Err(OFFLINE.into()), None);
            return;
        };
        if let Some(known) = self.tasks.known.get_mut(&id) {
            // This asks for the row too.
            known.asked_at = Some(Instant::now());
        }
        self.ask_about_task(session, id, board, request, cx);
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(SLOW).await;
            this.update(cx, |this, cx| {
                if let Some((key, row)) = this.tasks.waiting(request) {
                    row.is_slow = true;
                    this.box_changed(key, cx);
                }
            })
            .ok();
        })
        .detach();
    }

    fn ask_about_task(
        &mut self,
        session: Session,
        id: KanbanId,
        board: String,
        request: u64,
        cx: &mut Context<Self>,
    ) {
        let asked = id.clone();
        let asking = cx.background_spawn(async move { ask(&session, &asked, &board) });
        cx.spawn(async move |this, cx| {
            let answer = asking.await;
            let result = this.update(cx, |this, cx| {
                let is_shown =
                    this.tasks.waiting(request).is_some() || !this.tasks.outdated(&id, &answer).is_empty();
                Some(formatted(&answer.as_ref().ok().filter(|_| is_shown)?.result, cx))
            });
            let Ok(result) = result else { return };
            until_formatted(result.as_slice(), cx).await;
            this.update(cx, |this, cx| {
                if this.tasks.learn(&id, request, &answer, Instant::now()) {
                    for key in this.tasks.outdated(&id, &answer) {
                        this.renew_task(key, answer.clone(), result.clone(), cx);
                    }
                }
                if let Some(key) = this.tasks.answered(request, answer, result) {
                    this.update_place(key, &id, cx);
                    this.box_changed(key, cx);
                }
                // The rows have the height that they had, and the next one can be asked about.
                this.redraw(cx);
            })
            .ok();
        })
        .detach();
    }

    /// The box of a row shows a newer answer, with the same parts open.
    fn renew_task(&mut self, key: u64, answer: Answer, result: Option<Reply>, cx: &mut Context<Self>) {
        let Some(row) = self.tasks.unfolded.get_mut(&key) else { return };
        let task = answer.as_ref().ok();
        row.result = result.unwrap_or_default();
        row.body = row.body.take().and(task).map(|task| formatted(&task.body, cx));
        row.comments = row.comments.take().and(task).map(|task| comments(task, cx));
        row.answer = Some(answer);
        if let Some(id) = row.place.as_ref().map(|it| it.read(cx).answer().read(cx).id().clone()) {
            self.update_place(key, &id, cx);
        }
        self.box_changed(key, cx);
    }

    /// Gives the box of a row the place where the user answers the task, and tells that how the task is now.
    fn update_place(&mut self, key: u64, id: &KanbanId, cx: &mut Context<Self>) {
        let Some(row) = self.tasks.unfolded.get(&key) else { return };
        let (Some(Ok(task)), Some(session)) = (&row.answer, self.session.clone()) else { return };
        let task = (**task).clone();
        let known = row.place.as_ref().map(|it| it.read(cx).answer().clone());
        let answer = known.clone().unwrap_or_else(|| {
            let item = self.transcript.entries().iter().find(|entry| entry.key == key).map(|it| &it.item);
            let board = item.and_then(Item::task).map(|row| row.board.to_owned()).unwrap_or_default();
            TaskAnswer::of(&self.key.machine, answer::Place { id: id.clone(), board }, cx)
        });
        answer.update(cx, |answer, cx| {
            answer.set_session(session);
            answer.learn(task, cx);
        });
        if known.is_some() {
            return;
        }
        let place = self.place_for(answer.clone(), false, cx);
        cx.observe(&answer, move |this, answer, cx| this.answer_changed(key, &answer, cx)).detach();
        if let Some(row) = self.tasks.unfolded.get_mut(&key) {
            row.place = Some(place);
        }
    }

    /// The place to answer a task has another height, or the task itself is another than the box says.
    fn answer_changed(&mut self, key: u64, answer: &Entity<TaskAnswer>, cx: &mut Context<Self>) {
        let Some(row) = self.tasks.unfolded.get(&key).filter(|it| it.place.is_some()) else { return };
        let task = answer.read(cx).task().cloned();
        let is_news = task.as_ref().is_some_and(|new| !matches!(&row.answer, Some(Ok(old)) if **old == *new));
        if let Some(task) = task.filter(|_| is_news) {
            let id = answer.read(cx).id().clone();
            if let Some(known) = self.tasks.known.get_mut(&id) {
                // The row says it too.
                known.asked_at = None;
            }
            let result = formatted(&task.result, cx);
            self.renew_task(key, Ok(Box::new(task)), Some(result), cx);
        }
        self.box_changed(key, cx);
    }

    /// The box of a row has another height now. What the user looks at stays where it is, also at the end of the chat,
    /// where the list would follow its end and take the row away.
    pub(super) fn box_changed(&mut self, key: u64, cx: &mut Context<Self>) {
        if let Some(index) = self.transcript.entries().iter().position(|entry| entry.key == key) {
            self.scroller.update(cx, |scroller, cx| {
                let top = scroller.logical_scroll_top();
                scroller.remeasure_items(index..index + 1, cx);
                scroller.scroll_to_offset(top, cx);
            });
        }
        cx.notify();
    }

    /// Draws the row of a task that the chat has handed out, with how that is now.
    pub(super) fn handed(
        &self,
        key: u64,
        handed: &Handed,
        theme: Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let row = handed.row();
        let state = row.task.and_then(|id| self.tasks.known.get(id)?.state);
        self.task(key, Row { state, ..row }, None, theme, cx)
    }

    /// Draws the row of a task, and all about it below if it is unfolded. As the head of a box, it opens the answer, and a
    /// button at its end unfolds the task.
    pub(super) fn task(
        &self,
        key: u64,
        task: Row,
        head: Option<Head>,
        theme: Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let unfolded = self.tasks.unfolded.get(&key);
        let color = task.state.map_or(theme.muted, |state| color(state, theme));
        let has_answer = head.is_some_and(|head| head.is_open.is_some());
        let toggle = cx.listener(move |this, _: &gpui::ClickEvent, _, cx| match has_answer {
            true => this.toggle_box(key, cx),
            false => this.toggle_task(key, cx),
        });
        let title = SharedString::from(task.title.to_owned());
        let title = div()
            .id("title")
            .flex_1()
            .min_w_0()
            // Where it is too narrow for both, the name gives way.
            .when(head.is_some(), |it| it.min_w(rems(2.5)))
            .truncate()
            .child(title.clone())
            .tooltip(title_tooltip(title));
        let name = task.assignee.map(|it| profile(it, theme).text_xs().max_w(relative(0.33)));
        let state = task.state.map(|it| div().flex_none().text_xs().text_color(color).child(it.name()));
        let is_silent = head.is_some_and(|head| head.is_silent);
        let comment = is_silent.then(|| {
            let agent = AgentKey { machine: self.key.machine.clone(), profile: self.key.profile.clone() };
            let agent = Faces::name(&agent, cx).unwrap_or_else(|| agent.profile.text());
            let more = if has_answer { "" } else { " Click for the result of the task." };
            let whole = format!("{agent} had nothing to add.{more}");
            let comment = div().id("comment").flex_none().text_xs().text_color(theme.muted);
            comment.child("No comment").tooltip(title_tooltip(whole.into())).into_any_element()
        });
        let states = state.map(IntoElement::into_any_element).into_iter().chain(comment);
        let texts = texts_with_state(title, name, states);
        let sign = match task.state {
            _ if head.is_some_and(|head| head.is_working) => loader(12., theme.accent).into_any_element(),
            Some(State::Working) => loader(12., color).into_any_element(),
            state => state.map_or_else(todo_icon, sign).xsmall().text_color(color).into_any_element(),
        };
        // There is nothing to unfold before Hermes said what it calls the task.
        let can_click = task.task.is_some();
        let is_open = match head {
            // Without an answer, the row unfolds the task.
            Some(head) => head.is_open.or((is_silent && can_click).then_some(unfolded.is_some())),
            None => can_click.then_some(unfolded.is_some()),
        };
        let row = step_row(("task", key), sign, [texts], is_open, theme)
            .text_sm()
            // As long as an answer can come, it has no chevron, but still shows the task.
            .when(can_click && is_open.is_none(), |row| {
                row.cursor_pointer().hover(|style| style.bg(theme.hover))
            })
            .when(can_click, |row| row.on_click(toggle));
        let details = unfolded.map(|it| self.task_details(key, task, it, theme, cx));
        let Some(Head { space, .. }) = head else {
            return div()
                .child(row)
                .children(details.map(|it| box_below(theme).child(it)))
                .into_any_element();
        };
        let button = Button::new(("task-details", key))
            .xsmall()
            .ghost()
            .icon(Icon::new(IconName::Info).text_color(theme.muted))
            .tooltip("Task details")
            .on_click(cx.listener(move |this, _, _, cx| this.toggle_task(key, cx)));
        // The row has a space of its own around it.
        let row = div().px(space - rems(0.5)).flex().items_center().gap_1().child(row.flex_1().min_w_0());
        // It is in a box already, so it only has a line above it.
        let details = details
            .map(|it| div().mt_1().px(space).pt_3().pb_2().border_t_1().border_color(theme.border).child(it));
        div().child(row.child(beside_text().child(button))).children(details).into_any_element()
    }
}

impl TaskView for ChatView {
    const IS_PANEL: bool = false;

    fn task_files(&self) -> Option<&Entity<Files>> {
        Some(&self.files)
    }

    fn task_machine(&self) -> Option<&SharedString> {
        Some(&self.key.machine)
    }

    fn open_task_chat(chat: ChatRef, cx: &mut Context<Self>) {
        cx.emit(ChatEvent::OpenChat(chat));
    }

    fn toggle_task_fold(&mut self, key: u64, fold: Fold, cx: &mut Context<Self>) {
        let Some(row) = self.tasks.unfolded.get_mut(&key) else { return };
        row.toggle(fold, cx);
        self.box_changed(key, cx);
    }
}

impl Unfolded {
    pub fn toggle<V: 'static>(&mut self, fold: Fold, cx: &mut Context<V>) {
        let Some(Ok(task)) = &self.answer else { return };
        match fold {
            Fold::Task => self.body = self.body.is_none().then(|| formatted(&task.body, cx)),
            Fold::Comments => self.comments = self.comments.is_none().then(|| comments(task, cx)),
        }
    }
}

/// A view that shows all about a task: a chat in the box below a row, and the board in its panel.
pub trait TaskView: Sized + 'static {
    /// It has the space for all that is known, and not only for what the row leaves out.
    const IS_PANEL: bool;

    /// The files of the chat that the task belongs to.
    fn task_files(&self) -> Option<&Entity<Files>>;

    /// Where the task is.
    fn task_machine(&self) -> Option<&SharedString>;

    fn open_task_chat(chat: ChatRef, cx: &mut Context<Self>);

    fn toggle_task_fold(&mut self, key: u64, fold: Fold, cx: &mut Context<Self>);

    /// All about the task as it is now, or as the row has it as long as Hermes says no more.
    fn task_details(
        &self,
        key: u64,
        row: Row,
        unfolded: &Unfolded,
        theme: Theme,
        cx: &mut Context<Self>,
    ) -> Div {
        let task = unfolded.answer.as_ref().and_then(|answer| answer.as_deref().ok());
        let state = task.map_or(row.state, |task| task.state);
        let title = task.map_or(row.title, |task| &task.title).to_owned();
        let has_why = !unfolded.why.parts.is_empty();
        let why =
            has_why.then(|| section("Why it is blocked", theme).child(text_column(&unfolded.why, theme)));
        // What the last run said is mostly the same.
        let is_same = has_why && task.is_some_and(|task| task.result == task.why);
        let has_result = !unfolded.result.parts.is_empty() && !is_same;
        let result = has_result.then(|| {
            let label = state.or(row.state).filter(|_| !has_why).map_or("Result", State::heading);
            section(label, theme).child(text_column(&unfolded.result, theme))
        });
        let note = match &unfolded.answer {
            None if unfolded.is_slow => Some(
                note(theme)
                    .child(icon_slot().child(loader(12., theme.accent)))
                    .child("Hermes is asked about the task"),
            ),
            Some(Err(why)) => {
                Some(note(theme).child(div().min_w_0().child(selectable(("task-note", key), why.clone()))))
            }
            _ => None,
        };
        let since = task.filter(|_| Self::IS_PANEL).and_then(since);
        let place = unfolded.place.clone().filter(|it| it.read(cx).is_needed(cx));
        div()
            .flex()
            .flex_col()
            .gap_3()
            .child(div().font_weight(FontWeight::SEMIBOLD).child(selectable(("task-title", key), title)))
            .child(facts(key, row, state, task, since, theme))
            .children(why)
            .children(result)
            .children(place)
            .children(task.map(|task| self.task_rest(key, task, unfolded, theme, cx)).into_iter().flatten())
            .children(note)
    }

    /// What only Hermes knows: the files, what came before, the chat, and the closed parts.
    fn task_rest(
        &self,
        key: u64,
        task: &Details,
        unfolded: &Unfolded,
        theme: Theme,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let mut parts = Vec::new();
        if let Some(drawn) = self.task_files().cloned().filter(|_| !task.files.is_empty()) {
            let files = task.files.iter().enumerate().map(|(index, file)| {
                let size = file.size.map(|size| {
                    div().flex_none().text_xs().text_color(theme.muted).child(readable_size(size))
                });
                let file =
                    drawn.update(cx, |files, cx| files.element((key, index), &file.path, false, theme, cx));
                div().flex().items_center().gap_2().child(div().min_w_0().child(file)).children(size)
            });
            parts
                .push(div().flex().flex_col().gap_2().children(files.collect::<Vec<_>>()).into_any_element());
        }
        if !task.parents.is_empty() {
            let titles = selectable(("task-parents", key), task.parents.join("\n"));
            parts.push(section("Comes after:", theme).child(titles).into_any_element());
        }
        if let Some(((profile, id), machine)) = task.chat.clone().zip(self.task_machine().cloned()) {
            let chat = ChatRef { key: ChatKey { machine, profile, id }, title: task.title.clone().into() };
            let button = Button::new(("task-chat", key)).small().outline().label(if Self::IS_PANEL {
                "Open chat"
            } else {
                "Open its chat"
            });
            let button =
                button.on_click(cx.listener(move |_, _, _, cx| Self::open_task_chat(chat.clone(), cx)));
            parts.push(div().flex().child(button).into_any_element());
        }
        if !task.body.is_empty() {
            let body = unfolded.body.as_ref();
            let line = fold(("task-body", key), "Task".into(), body.is_some(), theme)
                .on_click(cx.listener(move |this, _, _, cx| this.toggle_task_fold(key, Fold::Task, cx)));
            parts.push(
                below(theme).child(line).children(body.map(|it| text_column(it, theme))).into_any_element(),
            );
        }
        if !task.comments.is_empty() {
            let texts = unfolded.comments.as_ref();
            let count = match task.comments.len() {
                1 => "1 comment".to_owned(),
                count => format!("{count} comments"),
            };
            let line = fold(("task-comments", key), count.into(), texts.is_some(), theme)
                .on_click(cx.listener(move |this, _, _, cx| this.toggle_task_fold(key, Fold::Comments, cx)));
            let comments = task.comments.iter().zip(texts.into_iter().flatten());
            let comments = comments.map(|(comment, text)| {
                div().flex().flex_col().gap_1().child(author(comment, theme)).child(text_column(text, theme))
            });
            parts.push(below(theme).child(line).children(comments).into_any_element());
        }
        if Self::IS_PANEL && !task.history.is_empty() {
            parts.push(below(theme).child(history(key, task, theme)).into_any_element());
        }
        parts
    }
}

/// Asks Hermes about a task, which blocks.
pub fn ask(session: &Session, id: &KanbanId, board: &str) -> Answer {
    match session.run(|client| client.task(id, board)) {
        Ok(Ok(answer)) => Details::parse(&answer, id).map(Box::new).ok_or(NOT_READABLE.into()),
        Ok(Err(why)) => Err(SharedString::from(why)),
        Err(error) => Err(error.to_string().into()),
    }
}

/// A long text is formatted in the background, and would change its height once it is shown. So this waits for it, but
/// not for long.
pub async fn until_formatted(replies: &[Reply], cx: &mut AsyncApp) {
    let step = Duration::from_millis(10);
    for _ in 0..MAX_FORMATTING.as_millis() / step.as_millis() {
        if !cx.update(|cx| replies.iter().any(|it| it.is_parsing(cx))) {
            break;
        }
        cx.background_executor().timer(step).await;
    }
}

/// Formats a text of a task. Files that it names are drawn only if Hermes lists them for the task.
pub fn formatted<V: 'static>(text: &str, cx: &mut Context<V>) -> Reply {
    let text = refs::without_files(text);
    let mut reply = Reply::default();
    if !text.trim().is_empty() {
        highlight::prepare(&text, cx);
        reply.set(vec![Part::Text(text)], cx);
    }
    reply
}

pub fn comments<V: 'static>(task: &Details, cx: &mut Context<V>) -> Vec<Reply> {
    task.comments.iter().map(|it| formatted(&it.text, cx)).collect()
}

/// Hermes doesn't have the task, or has no board, and won't say anything else later.
pub fn has_no_task(answer: &Answer) -> bool {
    matches!(answer, Err(why) if why == NO_TASK)
}

fn color(state: State, theme: Theme) -> Hsla {
    match state {
        State::Done => theme.success,
        State::Working => theme.accent,
        State::Retries | State::ChangesAsked | State::NeedsUser => theme.warning,
        State::Archived | State::Waiting | State::InReview => theme.muted,
    }
}

fn sign(state: State) -> Icon {
    match state {
        State::Done => Icon::new(IconName::Check),
        State::NeedsUser => Icon::new(IconName::Bell),
        State::ChangesAsked => pencil_icon(),
        State::Retries => retry_icon(),
        _ => clock_icon(),
    }
}

pub fn profile(name: &ProfileId, theme: Theme) -> Div {
    let color = theme.tag(profile_hue(name));
    div().min_w_0().truncate().font_weight(FontWeight::SEMIBOLD).text_color(color).child(name.text())
}

/// The line below the title. What isn't known isn't there.
fn facts(
    key: u64,
    row: Row,
    state: Option<State>,
    task: Option<&Details>,
    since: Option<Div>,
    theme: Theme,
) -> Div {
    let state = state.map(|state| {
        let took = task.and_then(|task| task.took).map(|took| format!(" after {}", elapsed(took)));
        div()
            .max_w_full()
            .text_color(color(state, theme))
            .child(state.name().to_owned() + &took.unwrap_or_default())
    });
    let assignee = task.map_or(row.assignee, |task| task.assignee.as_ref());
    let from = task.map(|task| &task.from).filter(|from| !from.is_empty());
    let priority = task.map(|task| task.priority).filter(|it| *it != 0);
    div()
        .flex()
        .flex_wrap()
        .gap_x_3()
        .gap_y_1()
        .text_xs()
        .text_color(theme.muted)
        .children(state)
        .children(since)
        .children(assignee.map(|it| profile(it, theme)))
        .children(from.map(|from| div().min_w_0().truncate().child(format!("from {from}"))))
        .children(priority.map(|priority| div().child(format!("Priority {priority}"))))
        .children(row.task.map(|id| selectable(("task-id", key), id.to_string())))
}

/// Since when it is like this, in the line of the facts.
fn since(task: &Details) -> Option<Div> {
    let at = at(task.since?)?;
    let is_over = matches!(task.state, Some(State::Done | State::Archived));
    Some(div().max_w_full().child(if is_over { at } else { format!("Since: {at}") }))
}

/// A time of Hermes for a person.
fn at(seconds: f64) -> Option<String> {
    Some(when(Timestamp::from_second(seconds as i64).ok()?, Timestamp::now(), &user_zone()))
}

/// How many of the things that happened are listed, besides the first one.
const MOST_HAPPENED: usize = 8;

/// The first thing that happened and the last ones, each in a line of its own.
fn history(key: u64, task: &Details, theme: Theme) -> Div {
    let count = task.history.len();
    let skipped = count.saturating_sub(MOST_HAPPENED + 1);
    let mut lines = Vec::new();
    for (index, it) in task.history.iter().enumerate() {
        match index {
            _ if index == 1 && skipped > 0 => lines.push(format!("… {skipped} more")),
            _ if index > 0 && index <= skipped => {}
            _ => lines.extend(at(it.at).map(|at| format!("{at} · {}", it.what))),
        }
    }
    section("What happened", theme).child(selectable(("task-history", key), lines.join("\n")))
}

fn section(label: &'static str, theme: Theme) -> Div {
    let label = div().text_xs().text_color(theme.muted).child(label);
    div().flex().flex_col().gap_1().child(label)
}

fn note(theme: Theme) -> Div {
    div().flex().items_center().gap_2().text_xs().text_color(theme.muted)
}

/// The box below a row that is unfolded.
pub(super) fn box_below(theme: Theme) -> Div {
    let content = div().mt_1().p_3().flex().flex_col().gap_3();
    content.rounded_md().border_1().border_color(theme.border).bg(theme.panel)
}

/// A part of the box with a line above it.
pub(super) fn below(theme: Theme) -> Div {
    div().flex().flex_col().gap_3().pt_3().border_t_1().border_color(theme.border)
}

fn fold(id: (&'static str, u64), label: SharedString, is_open: bool, theme: Theme) -> Stateful<Div> {
    let chevron = if is_open { IconName::ChevronDown } else { IconName::ChevronRight };
    div()
        .id(id)
        .flex()
        .items_center()
        .gap_2()
        .text_xs()
        .text_color(theme.muted)
        .cursor_pointer()
        .hover(|style| style.text_color(theme.text))
        .child(icon_slot().child(Icon::new(chevron).xsmall()))
        .child(label)
}

fn author(comment: &Comment, theme: Theme) -> Div {
    let at = comment.at.and_then(at);
    let name = div().min_w_0().truncate().child(comment.author.clone());
    let at = at.map(|at| div().flex_none().text_color(theme.muted).child(at));
    div().flex().gap_2().text_xs().child(name).children(at)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        kanban::tests::{answer, call, created, message},
        transcript::Transcript,
    };
    use serde_json::json;

    fn entry(key: u64, row: Option<i64>, title: &str) -> Entry {
        let notice = Notice::parse(&message("completed", title, "work", "")).unwrap();
        Entry { key, item: Item::Task(Box::new(notice)), row, quote: None, is_start: true }
    }

    fn details(status: &str) -> Answer {
        Ok(Box::new(Details::parse(&answer(status), &"t_1a2b3c4d".into()).unwrap()))
    }

    fn state(tasks: &Tasks, key: u64) -> Option<State> {
        tasks.unfolded[&key].answer.as_ref()?.as_ref().ok()?.state
    }

    #[test]
    fn a_late_answer_goes_only_to_its_own_row() {
        let mut tasks = Tasks::default();
        let (first, second) = (tasks.open(1, Reply::default()), tasks.open(2, Reply::default()));
        assert_eq!(tasks.answered(first, details("done"), None), Some(1));
        assert_eq!((state(&tasks, 1), state(&tasks, 2)), (Some(State::Done), None));
        // It was closed and unfolded anew meanwhile, so only the newer question counts.
        tasks.unfolded.remove(&2);
        assert_eq!(tasks.answered(second, details("blocked"), None), None);
        let third = tasks.open(2, Reply::default());
        assert_eq!(tasks.answered(second, details("blocked"), None), None);
        assert!(tasks.unfolded[&2].answer.is_none());
        assert_eq!(tasks.answered(third, Err("No".into()), None), Some(2));
        // There is only one answer, and no loader after it.
        assert_eq!(tasks.answered(third, details("done"), None), None);
        assert!(tasks.waiting(third).is_none());
    }

    #[test]
    fn a_row_stays_unfolded_when_the_chat_is_read_again() {
        let mut tasks = Tasks::default();
        let keys = |tasks: &Tasks| {
            let mut keys = tasks.unfolded.keys().copied().collect::<Vec<_>>();
            keys.sort();
            keys
        };
        // One is stored, and one came live, so that its row isn't known yet.
        let before = [
            entry(1, Some(4), "One"),
            entry(2, Some(6), "Two"),
            entry(3, None, "One"),
            handed(4, None, "t_1a2b3c4d"),
            handed(5, None, "t_2"),
        ];
        let first = tasks.open(1, Reply::default());
        tasks.answered(first, details("done"), None);
        let live = tasks.open(3, Reply::default());
        tasks.open(4, Reply::default());
        let kept = tasks.keep(&before);
        assert!(tasks.unfolded.is_empty());
        let after = [
            entry(11, Some(4), "One"),
            entry(12, Some(6), "Two"),
            entry(13, Some(8), "One"),
            handed(14, None, "t_1a2b3c4d"),
            handed(15, None, "t_2"),
        ];
        tasks.restore(kept, &after);
        assert_eq!(keys(&tasks), [11, 13, 14]);
        assert_eq!(state(&tasks, 11), Some(State::Done));
        // The answer still finds its row.
        assert_eq!(tasks.answered(live, details("blocked"), None), Some(13));
        assert_eq!(state(&tasks, 13), Some(State::NeedsUser));
        // What isn't there any more is forgotten.
        let kept = tasks.keep(&after);
        tasks.restore(kept, &after[1..2]);
        assert!(tasks.unfolded.is_empty());
    }

    /// The row of a task that the chat handed out.
    fn handed(key: u64, row: Option<i64>, id: &str) -> Entry {
        let (args, answer) = (call("One"), created(id));
        let stored = json!({"role": "tool", "name": "kanban_create", "args": args, "tool_call_id": id, "content": answer});
        let mut chat = Transcript::default();
        chat.replace(&[stored]);
        Entry { key, item: chat.entries()[0].item.clone(), row, quote: None, is_start: false }
    }

    /// Asks as a row does that is drawn at this second, and takes the answer over.
    fn ask(tasks: &mut Tasks, id: &KanbanId, start: Instant, second: u64, answer: Answer) {
        let now = start + Duration::from_secs(second);
        let Due::Now(request) = tasks.look(id, true, now) else { panic!("nobody asks at {second}") };
        assert!(tasks.learn(id, request, &answer, now));
    }

    #[test]
    fn a_task_is_asked_about_as_long_as_it_goes_on() {
        let (id, start) = (KanbanId::from("t_1a2b3c4d"), Instant::now());
        let at = |second| start + Duration::from_secs(second);
        for (column, state) in
            [("todo", State::Waiting), ("ready", State::Waiting), ("scheduled", State::Waiting)]
                .into_iter()
                .chain([("running", State::Working), ("review", State::InReview)])
        {
            let mut tasks = Tasks::default();
            ask(&mut tasks, &id, start, 0, details(column));
            assert_eq!(tasks.known[&id].state, Some(state));
            assert_eq!(tasks.look(&id, true, at(1)), Due::At(at(30)));
            assert_eq!(tasks.look(&id, true, at(29)), Due::At(at(30)));
            // Nobody looks at the window.
            assert_eq!(tasks.look(&id, false, at(500)), Due::No);
            ask(&mut tasks, &id, start, 500, details(column));
            // An answer that isn't clear changes nothing, and is asked for again.
            ask(&mut tasks, &id, start, 530, Err("Lost".into()));
            assert_eq!(tasks.known[&id].state, Some(state));
            ask(&mut tasks, &id, start, 560, details("something new"));
            assert_eq!(tasks.known[&id].state, Some(state));
            assert_eq!(tasks.look(&id, true, at(561)), Due::At(at(590)));
        }
    }

    #[test]
    fn what_is_over_is_never_asked_about_again() {
        let (id, start) = (KanbanId::from("t_1a2b3c4d"), Instant::now());
        let late = start + Duration::from_secs(90_000);
        let mut told = Notice::parse(&message("completed", "One", "work", "")).unwrap();
        for column in ["done", "archived"] {
            let mut tasks = Tasks::default();
            // The first time, nobody has to look at the window.
            assert_eq!(tasks.look(&id, false, start), Due::Now(1));
            assert!(tasks.learn(&id, 1, &details(column), start));
            tasks.outdate();
            told.state = State::Done;
            tasks.heard(&told);
            assert_eq!(tasks.look(&id, true, late), Due::No);
            // Somebody took it up again.
            told.state = State::NeedsUser;
            tasks.heard(&told);
            ask(&mut tasks, &id, start, 90_000, details("blocked"));
        }
    }

    #[test]
    fn a_notice_makes_the_row_ask_again() {
        let (id, start) = (KanbanId::from("t_1a2b3c4d"), Instant::now());
        let at = |second| start + Duration::from_secs(second);
        let told = Notice::parse(&message("completed", "One", "work", "")).unwrap();
        let mut tasks = Tasks::default();
        // It is no row of this chat.
        tasks.heard(&told);
        assert!(tasks.known.is_empty());
        ask(&mut tasks, &id, start, 0, details("blocked"));
        assert_eq!(tasks.look(&id, true, at(900)), Due::No);
        tasks.heard(&told);
        // The news come while Hermes is asked, so its answer can be from before.
        let Due::Now(request) = tasks.look(&id, true, at(900)) else { panic!() };
        tasks.heard(&told);
        assert_eq!(tasks.look(&id, true, at(900)), Due::No);
        assert!(tasks.learn(&id, request, &details("running"), at(901)));
        ask(&mut tasks, &id, start, 901, details("done"));
        assert_eq!(tasks.look(&id, true, at(999)), Due::No);
        // So does a new connection, if the task isn't over.
        ask(&mut tasks, &"t_2".into(), start, 0, details("blocked"));
        tasks.outdate();
        assert_eq!(tasks.look(&id, true, at(2)), Due::No);
        assert!(matches!(tasks.look(&"t_2".into(), true, at(2)), Due::Now(_)));
    }

    #[test]
    fn one_task_is_asked_about_after_another() {
        let (first, second, start) = (KanbanId::from("t_1"), KanbanId::from("t_2"), Instant::now());
        let mut tasks = Tasks::default();
        let Due::Now(one) = tasks.look(&first, true, start) else { panic!() };
        assert_eq!(tasks.look(&second, true, start), Due::No);
        // A click asks at once, and what was asked before comes too late.
        let click = tasks.open(1, Reply::default());
        assert!(tasks.learn(&first, click, &details("done"), start));
        assert!(!tasks.learn(&first, one, &details("running"), start));
        assert_eq!(tasks.known[&first].state, Some(State::Done));
        // It is no answer about the other row either.
        let Due::Now(two) = tasks.look(&second, true, start) else { panic!() };
        assert_eq!((tasks.known[&second].state, two > click), (None, true));
    }

    #[test]
    fn a_hermes_without_the_task_is_asked_once() {
        let (id, start) = (KanbanId::from("t_1a2b3c4d"), Instant::now());
        let mut tasks = Tasks::default();
        ask(&mut tasks, &id, start, 0, details("running"));
        ask(&mut tasks, &id, start, 30, Err(NO_TASK.into()));
        assert_eq!(tasks.known[&id].state, None);
        tasks.outdate();
        tasks.heard(&Notice::parse(&message("completed", "One", "work", "")).unwrap());
        assert_eq!(tasks.look(&id, true, start + Duration::from_secs(9000)), Due::No);
        // Only a click asks once more, and it can be there again.
        let click = tasks.open(1, Reply::default());
        assert!(tasks.learn(&id, click, &details("running"), start));
        assert_eq!(tasks.known[&id].state, Some(State::Working));
    }

    #[test]
    fn an_unfolded_row_says_the_same_as_its_box() {
        let id = KanbanId::from("t_1a2b3c4d");
        let mut tasks = Tasks::default();
        for (key, follows) in
            [(1, Some(id.clone())), (2, None), (3, Some("t_2".into())), (4, Some(id.clone()))]
        {
            let request = tasks.open(key, Reply::default());
            tasks.unfolded.get_mut(&key).unwrap().follows = follows;
            // The last one still waits for its own answer.
            if key < 4 {
                tasks.answered(request, details("running"), None);
            }
        }
        // The one of a notice stays as it was when it was unfolded.
        assert_eq!(tasks.outdated(&id, &details("done")), [1]);
        assert_eq!(tasks.outdated(&id, &Err(NO_TASK.into())), [1]);
        for nothing in [details("running"), Err("Lost".into())] {
            assert_eq!(tasks.outdated(&id, &nothing), [0_u64; 0]);
        }
    }
}
