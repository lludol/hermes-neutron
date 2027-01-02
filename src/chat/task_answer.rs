//! The place where the user answers a task of the kanban board that is blocked: below the chat of its worker, in the box of
//! a task in any chat, and in the panel of the board. All places of a task show the same words, and do the same step.
//!
//! What the steps ask Hermes is in `src/kanban/answer.rs`. The words stay until Hermes has them as a comment, and a second
//! click finds the first one at work, so no comment goes out twice.

use super::{ChatKey, ChatRef};
use crate::{
    agents::{AgentKey, Faces},
    api::Session,
    aside::About,
    attachment,
    drafts::{Drafts, For},
    ids::{KanbanId, ProfileId},
    kanban::{
        Details, State,
        answer::{self, Commented, Place, Unblocked, Unsure},
    },
    routines::calls::send,
    theme::{Theme, icon_slot, loader, message_box, title_tooltip},
};
use futures::channel::oneshot;
use gpui::{
    App, ClipboardItem, Context, Div, Entity, EventEmitter, Focusable, Global, SharedString, Task, Window,
    div, prelude::*, rems,
};
use gpui_kit::component::{
    Disableable, Icon, IconName, Sizable,
    button::{Button, ButtonVariants},
    input::{InputEvent, TextareaState},
};
use std::{collections::HashMap, time::Duration};

/// How long it takes until the app asks once more whether the task has a new worker. Hermes looks for work from time to time,
/// and after two minutes nobody waits here any more.
const PAUSES: [u64; 8] = [2, 4, 6, 8, 12, 18, 25, 40];

/// A view that is in sight has been drawn again after this.
const FRAME: Duration = Duration::from_millis(300);

const NO_FILES: &str = "An answer to a task can't have files. They can go to a new chat.";
const LOST: &str = "The app couldn't wait for Hermes.";
const TOO_LATE: &str = "Nobody waits for this answer any more, so it wasn't sent.";

/// How far an answer is.
#[derive(Clone, Debug, PartialEq)]
pub enum Stage {
    /// The user writes it. The last try can have failed.
    Writing(Option<SharedString>),
    Commenting,
    Unblocking,
    /// Hermes has the comment, and the task is still blocked, for this reason.
    Stuck(SharedString),
    /// The task goes on. This event had stopped it before.
    Answered {
        stop: Option<i64>,
    },
}

impl Stage {
    fn is_busy(&self) -> bool {
        matches!(self, Self::Commenting | Self::Unblocking)
    }

    /// Whether the user can write an answer. So while one is on its way, a second click finds nothing to send.
    fn takes_words(&self, task: &Details) -> bool {
        matches!(self, Self::Writing(_)) && task.is_blocked
    }

    /// Takes over how the task is now. An answer of Hermes from before the last step says nothing.
    fn follow(self, task: &Details) -> Self {
        match self {
            Self::Answered { stop } if task.is_blocked && task.stop <= stop => self,
            // It is blocked again, or over.
            Self::Answered { .. } if task.is_blocked => Self::Writing(None),
            Self::Answered { .. } => match task.state {
                Some(State::Working | State::Waiting) | None => self,
                _ => Self::Writing(None),
            },
            // Somebody else has done it.
            Self::Stuck(_) if !task.is_blocked => Self::Answered { stop: task.stop },
            _ => self,
        }
    }
}

/// A task that the user may answer, which is the same for all places that show it.
pub struct TaskAnswer {
    machine: SharedString,
    place: Place,
    session: Option<Session>,
    /// As it was when Hermes was asked last.
    task: Option<Details>,
    stage: Stage,
    /// A place has drawn it since this was unset.
    is_drawn: bool,
    asking: Task<()>,
    going: Task<()>,
    waiting: Task<()>,
}

#[derive(Default)]
struct All(HashMap<(SharedString, KanbanId), Entity<TaskAnswer>>);

impl Global for All {}

impl TaskAnswer {
    pub fn of(machine: &SharedString, place: Place, cx: &mut App) -> Entity<Self> {
        let key = (machine.clone(), place.id.clone());
        if let Some(known) = cx.default_global::<All>().0.get(&key) {
            return known.clone();
        }
        let new = cx.new(|_| Self {
            machine: machine.clone(),
            place,
            session: None,
            task: None,
            stage: Stage::Writing(None),
            is_drawn: false,
            asking: Task::ready(()),
            going: Task::ready(()),
            waiting: Task::ready(()),
        });
        cx.default_global::<All>().0.insert(key, new.clone());
        new
    }

    pub fn machine(&self) -> &SharedString {
        &self.machine
    }

    pub fn id(&self) -> &KanbanId {
        &self.place.id
    }

    pub fn task(&self) -> Option<&Details> {
        self.task.as_ref()
    }

    /// Whether the user can write an answer now.
    pub fn takes_words(&self) -> bool {
        self.task.as_ref().is_some_and(|task| self.stage.takes_words(task))
    }

    /// Whether the steps of an answer say more than the task does.
    pub fn is_under_way(&self) -> bool {
        !matches!(self.stage, Stage::Writing(_))
    }

    fn of_draft(&self) -> For {
        For::Task(self.place.id.clone())
    }

    /// What the user wrote, and Hermes doesn't have for sure.
    pub fn words<'a>(&self, cx: &'a App) -> &'a str {
        Drafts::text(&self.machine, &self.of_draft(), cx)
    }

    pub fn set_words(&self, text: &str, cx: &mut Context<Self>) {
        if self.words(cx) != text {
            Drafts::write(&self.machine, &self.of_draft(), text, cx);
            cx.notify();
        }
    }

    /// The words go somewhere else. Until then, they are here too.
    pub fn take_words(&mut self, cx: &mut Context<Self>) -> String {
        let words = self.words(cx).to_owned();
        if !self.stage.is_busy() {
            Drafts::set_unsure(&self.machine, &self.of_draft(), None, cx);
            self.set_words("", cx);
            if let Stage::Writing(why) = &mut self.stage {
                *why = None;
            }
            return words;
        }
        String::new()
    }

    pub fn set_session(&mut self, session: Session) {
        self.session = Some(session);
    }

    pub fn learn(&mut self, task: Details, cx: &mut Context<Self>) {
        let stage = self.stage.clone().follow(&task);
        // While a step goes on, or for an answer from before it, the newer one comes later.
        let is_old = matches!(stage, Stage::Answered { .. }) && task.is_blocked;
        if !is_old && (self.task.as_ref() != Some(&task) || self.stage != stage) {
            (self.task, self.stage) = (Some(task), stage);
            cx.notify();
        }
    }

    fn question(&self) -> Option<oneshot::Receiver<Result<Details, String>>> {
        let place = self.place.clone();
        let session = self.session.as_ref()?;
        Some(session.aside(About::Kanban, move |session| {
            answer::read(&place, &mut |request| send(session, &request))
        }))
    }

    /// Asks Hermes how the task is now. Without an answer, all stays as it is.
    pub fn ask(&mut self, cx: &mut Context<Self>) {
        let Some(question) = self.question() else { return };
        self.asking = cx.spawn(async move |this, cx| {
            if let Ok(Ok(task)) = question.await {
                this.update(cx, |this, cx| this.learn(task, cx)).ok();
            }
        });
    }

    /// Hands the words to Hermes, and then gives the task back to the workers.
    pub fn answer(&mut self, cx: &mut Context<Self>) {
        let words = self.words(cx).trim().to_owned();
        let (Some(task), Some(session)) = (&self.task, &self.session) else { return };
        if words.is_empty() || !self.takes_words() {
            return;
        }
        let (machine, draft) = (self.machine.clone(), self.of_draft());
        let before = Drafts::unsure(&machine, &draft, cx);
        let unsure = before.clone().unwrap_or_else(|| Unsure::new(&words, task));
        Drafts::set_unsure(&machine, &draft, Some(unsure), cx);
        let saving = Drafts::save(cx);
        let (session, place) = (session.clone(), self.place.clone());
        self.stage = Stage::Commenting;
        cx.notify();
        self.going = cx.spawn(async move |this, cx| {
            // If the disk doesn't take it, it is still here.
            saving.await.ok();
            let said = session.aside(About::Kanban, move |session| {
                answer::comment(&place, &words, before.as_ref(), |request| send(session, &request))
            });
            let said = said.await.unwrap_or_else(|_| Commented::Refused(LOST.into()));
            this.update(cx, |this, cx| {
                let unsure =
                    if let Commented::Unsure(unsure, _) = &said { Some(unsure.clone()) } else { None };
                Drafts::set_unsure(&machine, &draft, unsure, cx);
                this.stage = match said {
                    Commented::Done => {
                        this.set_words("", cx);
                        drop(Drafts::save(cx));
                        return this.unblock(cx);
                    }
                    Commented::Refused(why) | Commented::Unsure(_, why) => Stage::Writing(Some(why.into())),
                    Commented::TooLate(task) => {
                        this.task = Some(*task);
                        Stage::Writing(Some(TOO_LATE.into()))
                    }
                };
                drop(Drafts::save(cx));
                cx.notify();
            })
            .ok();
        });
    }

    fn try_again(&mut self, cx: &mut Context<Self>) {
        if matches!(self.stage, Stage::Stuck(_)) {
            self.unblock(cx);
        }
    }

    fn unblock(&mut self, cx: &mut Context<Self>) {
        let place = self.place.clone();
        let Some(session) = &self.session else { return };
        let unblocking = session
            .aside(About::Kanban, move |session| answer::unblock(&place, |request| send(session, &request)));
        self.stage = Stage::Unblocking;
        cx.notify();
        self.going = cx.spawn(async move |this, cx| {
            let unblocked = unblocking.await.unwrap_or_else(|_| Unblocked::Refused(LOST.into()));
            this.update(cx, |this, cx| {
                this.stage = match unblocked {
                    Unblocked::Done => Stage::Answered { stop: this.task.as_ref().and_then(|it| it.stop) },
                    Unblocked::Refused(why) => Stage::Stuck(why.into()),
                };
                if this.is_waiting() {
                    this.ask(cx);
                    this.wait_for_worker(cx);
                }
                cx.notify();
            })
            .ok();
        });
    }

    /// Whether the task goes on, and its new chat isn't known yet.
    fn is_waiting(&self) -> bool {
        matches!(self.stage, Stage::Answered { .. }) && self.new_chat().is_none()
    }

    /// The chat in which the task goes on.
    fn new_chat(&self) -> Option<ChatRef> {
        self.task.as_ref().and_then(|task| running_chat(&self.machine, task))
    }

    /// Asks a few times whether the task has a new worker, as long as a place that shows it is in sight.
    fn wait_for_worker(&mut self, cx: &mut Context<Self>) {
        self.waiting = cx.spawn(async move |this, cx| {
            for pause in PAUSES {
                cx.background_executor().timer(Duration::from_secs(pause)).await;
                // What nobody sees isn't drawn.
                let drawing = this.update(cx, |this, cx| {
                    this.is_drawn = false;
                    cx.notify();
                    this.is_waiting()
                });
                if !matches!(drawing, Ok(true)) {
                    return;
                }
                cx.background_executor().timer(FRAME).await;
                let question = this.update(cx, |this, _| this.question().filter(|_| this.is_drawn));
                let Ok(Some(question)) = question else { continue };
                if let Ok(Ok(task)) = question.await {
                    this.update(cx, |this, cx| this.learn(task, cx)).ok();
                }
            }
        });
    }

    /// The profile that the task belongs to, and a new chat about it too.
    pub fn profile(&self) -> Option<&ProfileId> {
        self.task.as_ref()?.worker()
    }

    /// What a new chat about the task begins with.
    pub fn introduction(&self) -> Option<String> {
        Some(introduction(&self.place.id, &self.task.as_ref()?.title))
    }
}

/// The chat in which a task runs now.
pub fn running_chat(machine: &SharedString, task: &Details) -> Option<ChatRef> {
    let (profile, id) = task.running_chat()?;
    Some(ChatRef { key: ChatKey { machine: machine.clone(), profile, id }, title: task.title.clone().into() })
}

/// The title can come from anywhere. So nothing in it hides, and it names no file that Hermes would read for the message.
fn introduction(id: &KanbanId, title: &str) -> String {
    let title = super::visible(title).replace('@', "");
    format!(
        "About the kanban task {id}, “{}”. Read the task and its comments first, and keep its card up to date.",
        title.trim()
    )
}

/// The text of a message box after something about a task came into it. What is there already stays, and the introduction is
/// there once.
pub fn with_task(before: &str, introduction: &str, words: &str) -> String {
    let words = words.trim();
    let end = if words.is_empty() { String::new() } else { format!("\n\n{words}") };
    if before.contains(introduction) {
        return format!("{}{end}", if words.is_empty() { before } else { before.trim_end() });
    }
    let start = if before.trim().is_empty() { String::new() } else { format!("{}\n\n", before.trim()) };
    format!("{start}{introduction}{}", if words.is_empty() { "\n\n" } else { &end })
}

pub enum PlaceEvent {
    OpenChat(ChatRef),
    /// The user wants a new chat about the task, with what is written here.
    AskInNew(Entity<TaskAnswer>),
}

/// One of the places that show it, with a field of its own.
pub struct AnswerPlace {
    answer: Entity<TaskAnswer>,
    field: Option<Entity<TextareaState>>,
    /// It has the place of the message box.
    is_bar: bool,
    /// What is around it says already that the task waits.
    is_plain: bool,
    rows: usize,
    note: Option<&'static str>,
    wants_focus: bool,
}

impl EventEmitter<PlaceEvent> for AnswerPlace {}

impl AnswerPlace {
    pub fn new(answer: Entity<TaskAnswer>, is_bar: bool, cx: &mut Context<Self>) -> Self {
        cx.observe(&answer, |_, _, cx| cx.notify()).detach();
        Self {
            answer,
            field: None,
            is_bar,
            is_plain: false,
            rows: super::space::MOST_ROWS,
            note: None,
            wants_focus: false,
        }
    }

    /// For a box that says itself that the task waits for the user.
    pub fn plain(answer: Entity<TaskAnswer>, cx: &mut Context<Self>) -> Self {
        Self { is_plain: true, ..Self::new(answer, false, cx) }
    }

    pub fn answer(&self) -> &Entity<TaskAnswer> {
        &self.answer
    }

    /// Whether the cursor is in the field.
    pub fn has_focus(&self, window: &Window, cx: &App) -> bool {
        self.field.as_ref().is_some_and(|field| field.focus_handle(cx).is_focused(window))
    }

    /// Whether there is something for the user here.
    pub fn is_needed(&self, cx: &App) -> bool {
        let answer = self.answer.read(cx);
        answer.is_under_way() || answer.takes_words() || !answer.words(cx).trim().is_empty()
    }

    /// The cursor goes into the field as soon as that is there.
    pub fn focus(&mut self, cx: &mut Context<Self>) {
        self.wants_focus = true;
        cx.notify();
    }

    /// In a low tile, the field has less space.
    pub fn set_rows(&mut self, rows: usize, cx: &mut Context<Self>) {
        if self.rows != rows {
            self.rows = rows;
            if let Some(field) = &self.field {
                field.update(cx, |field, cx| field.set_auto_grow(1, rows, cx));
            }
        }
    }

    /// The field with the words as they are now, which another place may have changed.
    fn field(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Entity<TextareaState> {
        let words = self.answer.read(cx).words(cx).to_owned();
        let field = self.field.clone().unwrap_or_else(|| {
            let rows = self.rows;
            let field = cx.new(|cx| TextareaState::new(window, cx).auto_grow(1, rows).submit_on_enter(true));
            cx.subscribe_in(&field, window, |this, field, event, _, cx| match event {
                InputEvent::PressEnter { secondary, shift } if *secondary || !shift => this.send(cx),
                InputEvent::Change => {
                    this.note = None;
                    let text = field.read(cx).value();
                    this.answer.update(cx, |answer, cx| answer.set_words(&text, cx));
                    cx.notify();
                }
                InputEvent::Focus | InputEvent::Blur => cx.notify(),
                _ => {}
            })
            .detach();
            self.field = Some(field.clone());
            field
        });
        if field.read(cx).value() != words.as_str() {
            field.update(cx, |field, cx| {
                let end = words.len();
                field.set_value(words, window, cx);
                field.set_selected_range(end..end, cx);
            });
        }
        if std::mem::take(&mut self.wants_focus) {
            field.update(cx, |field, cx| field.focus(window, cx));
        }
        field
    }

    fn send(&mut self, cx: &mut Context<Self>) {
        self.answer.update(cx, |answer, cx| answer.answer(cx));
    }

    fn ask_in_new(&self, label: &'static str, cx: &mut Context<Self>) -> Button {
        Button::new("task-in-new-chat")
            .small()
            .max_w_full()
            .label(label)
            .on_click(cx.listener(|this, _, _, cx| cx.emit(PlaceEvent::AskInNew(this.answer.clone()))))
    }

    /// Where the user writes the answer, and the buttons below it.
    fn form(&mut self, theme: Theme, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let field = self.field(window, cx);
        let answer = self.answer.read(cx);
        let (is_busy, can_send) = (answer.stage.is_busy(), answer.takes_words() && answer.session.is_some());
        let error = match &answer.stage {
            Stage::Writing(why) => why.clone().or(self.note.map(SharedString::from)),
            _ => None,
        };
        let is_empty = answer.words(cx).trim().is_empty();
        let this = cx.weak_entity();
        let paste = move |item: &ClipboardItem, _: &mut Window, cx: &mut App| {
            let has_files = attachment::from_clipboard(item).is_some();
            if has_files {
                this.update(cx, |this, cx| {
                    this.note = Some(NO_FILES);
                    cx.notify();
                })
                .ok();
            }
            has_files
        };
        let placeholder = ("Answer the task".into(), "Answer".into());
        let text = message_box(&field, placeholder, paste, is_busy, theme);
        let button = Button::new("answer-task")
            .primary()
            .small()
            .label("Answer")
            .tooltip("Send your answer (Enter). The task goes on with it.")
            .disabled(is_empty || !can_send)
            .on_click(cx.listener(|this, _, _, cx| this.send(cx)));
        let instead = self.ask_in_new("Open a new chat instead", cx).ghost().disabled(is_busy);
        let instead = instead.tooltip("For what needs your permission, such as publishing");
        let end = div().flex().items_center().gap_2().ml_auto();
        let end = end.children(is_busy.then(|| loader(12., theme.accent))).child(button);
        let waits = (!self.is_plain).then(|| {
            line(theme)
                .child(icon_slot().child(Icon::new(IconName::Bell).xsmall().text_color(theme.warning)))
                .child(div().min_w_0().child("This task waits for your answer."))
        });
        div()
            .flex()
            .flex_col()
            .gap_2()
            .children(waits)
            .child(text)
            .children(error.map(|error| div().px_1().text_xs().text_color(theme.error).child(error)))
            .child(div().flex().flex_wrap().items_center().gap_2().child(instead).child(end))
    }

    /// The task is still blocked, although Hermes has the answer.
    fn stuck(&self, why: SharedString, theme: Theme, cx: &mut Context<Self>) -> Div {
        let again = Button::new("unblock-task").primary().small().label("Try again");
        let again = again.tooltip("Your answer isn't sent again").on_click(
            cx.listener(|this, _, _, cx| this.answer.update(cx, |answer, cx| answer.try_again(cx))),
        );
        let instead = self.ask_in_new("Open a new chat instead", cx).ghost();
        let instead = instead.tooltip("For what needs your permission, such as publishing");
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(div().px_1().child("Hermes has your answer, but the task is still blocked."))
            .child(div().px_1().text_xs().text_color(theme.error).child(why))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .child(instead)
                    .child(div().ml_auto().child(again)),
            )
    }

    fn answered(&self, cx: &mut Context<Self>) -> Div {
        let answer = self.answer.read(cx);
        let agent = answer.profile().map(|profile| {
            let agent = AgentKey { machine: answer.machine.clone(), profile: profile.clone() };
            Faces::name(&agent, cx).unwrap_or_else(|| agent.profile.text())
        });
        let text = format!("Answered. {} goes on in a new chat.", agent.unwrap_or("Hermes".into()));
        let open = answer.new_chat().map(|chat| {
            let open = Button::new("open-new-worker").outline().small().label("Open chat");
            open.on_click(cx.listener(move |_, _, _, cx| cx.emit(PlaceEvent::OpenChat(chat.clone()))))
        });
        saying(text.into()).children(open)
    }

    /// The words of an answer that nobody waits for any more.
    fn left(&self, theme: Theme, cx: &mut Context<Self>) -> Div {
        let button = self.ask_in_new("Ask in a new chat", cx).outline();
        let words = self.answer.read(cx).words(cx).to_owned();
        saying(TOO_LATE.into()).child(button).child(goes_along(&words, theme))
    }
}

fn line(theme: Theme) -> Div {
    div().flex().items_center().gap_2().px_1().text_xs().text_color(theme.muted)
}

/// A line that says something, with a button at its end, or below it where it is too narrow.
pub(super) fn saying(text: SharedString) -> Div {
    let text = div().flex_1().flex_basis(rems(12.)).min_w_0().px_1().child(text);
    div().flex().flex_wrap().items_center().gap_2().child(text)
}

/// What the user wrote before, and doesn't see anywhere else.
pub(super) fn goes_along(words: &str, theme: Theme) -> Div {
    let words = SharedString::from(words.split_whitespace().collect::<Vec<_>>().join(" "));
    let text = div().id("goes-along").min_w_0().truncate().child(format!("With it goes: “{words}”"));
    line(theme).w_full().child(text.tooltip(title_tooltip(words)))
}

/// The frame of a message box.
pub(super) fn frame(theme: Theme) -> Div {
    div().w_full().rounded_md().border_1().border_color(theme.border).p_2()
}

impl Render for AnswerPlace {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::of(cx);
        self.answer.update(cx, |answer, _| answer.is_drawn = true);
        let content = match self.answer.read(cx).stage.clone() {
            Stage::Stuck(why) => self.stuck(why, theme, cx),
            Stage::Answered { .. } => self.answered(cx),
            stage if stage.is_busy() || self.answer.read(cx).takes_words() => self.form(theme, window, cx),
            _ => self.left(theme, cx),
        };
        frame(theme).bg(if self.is_bar { theme.panel } else { theme.background }).child(content)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kanban::tests::answer as task;
    use serde_json::{Value, json};

    fn details(status: &str, stop: i64) -> Details {
        let mut answer = task(status);
        answer["events"] = json!([{"id": stop, "kind": "blocked", "payload": Value::Null, "run_id": 2}]);
        Details::parse(&answer, &"t_1a2b3c4d".into()).unwrap()
    }

    #[test]
    fn an_answered_task_waits_again_only_for_a_new_reason() {
        let answered = Stage::Answered { stop: Some(4) };
        // This was asked before the answer.
        assert_eq!(answered.clone().follow(&details("blocked", 4)), answered);
        for status in ["ready", "running", "todo"] {
            assert_eq!(answered.clone().follow(&details(status, 4)), answered, "{status}");
        }
        assert_eq!(answered.clone().follow(&details("blocked", 9)), Stage::Writing(None));
        for status in ["done", "archived", "review", "triage"] {
            assert_eq!(answered.clone().follow(&details(status, 4)), Stage::Writing(None), "{status}");
        }
    }

    #[test]
    fn a_task_that_somebody_else_unblocked_is_not_stuck() {
        let stuck = Stage::Stuck("No".into());
        assert_eq!(stuck.clone().follow(&details("blocked", 4)), stuck);
        assert_eq!(stuck.follow(&details("running", 4)), Stage::Answered { stop: Some(4) });
        let writing = Stage::Writing(Some("No".into()));
        assert_eq!(writing.clone().follow(&details("blocked", 9)), writing);
        assert_eq!(Stage::Commenting.follow(&details("blocked", 9)), Stage::Commenting);
    }

    #[test]
    fn only_one_answer_is_on_its_way() {
        let blocked = details("blocked", 4);
        assert!(Stage::Writing(None).takes_words(&blocked));
        assert!(Stage::Writing(Some("It failed".into())).takes_words(&blocked), "the next click tries again");
        let busy = [Stage::Commenting, Stage::Unblocking, Stage::Stuck("No".into())];
        for stage in busy.into_iter().chain([Stage::Answered { stop: Some(4) }]) {
            assert!(!stage.takes_words(&blocked), "{stage:?}");
        }
        for status in ["running", "done", "archived", "todo", "review"] {
            assert!(!Stage::Writing(None).takes_words(&details(status, 4)), "{status}");
        }
    }

    /// Hermes has put it into triage, where it waits for the same answer.
    #[test]
    fn a_task_that_was_blocked_twice_takes_an_answer() {
        let twice = |stop: i64| {
            let mut answer = task("triage");
            answer["task"]["block_kind"] = "needs_input".into();
            answer["events"] = json!([{"id": stop, "kind": "block_loop_detected", "payload": Value::Null}]);
            Details::parse(&answer, &"t_1a2b3c4d".into()).unwrap()
        };
        assert!(Stage::Writing(None).takes_words(&twice(4)));
        let answered = Stage::Answered { stop: Some(4) };
        assert_eq!(answered.clone().follow(&twice(4)), answered);
        assert_eq!(answered.follow(&twice(9)), Stage::Writing(None), "the third question");
        let stuck = Stage::Stuck("No".into());
        assert_eq!(stuck.clone().follow(&twice(4)), stuck);
        assert!(!Stage::Writing(None).takes_words(&details("triage", 4)), "a new idea asks nothing");
    }

    #[test]
    fn a_new_chat_begins_with_the_task() {
        let about = introduction(&"t_1".into(), "Paint the fence");
        assert_eq!(
            about,
            "About the kanban task t_1, “Paint the fence”. Read the task and its comments first, and keep its card up to date."
        );
        assert_eq!(with_task("", &about, " Green.\n"), format!("{about}\n\nGreen."));
        assert_eq!(with_task(" ", &about, ""), format!("{about}\n\n"), "the cursor is on a line of its own");
        // The second click finds it there.
        let once = with_task("", &about, "");
        assert_eq!(with_task(&once, &about, ""), once);
        assert_eq!(with_task(&once, &about, "Green."), format!("{about}\n\nGreen."));
        assert_eq!(
            with_task(&format!("{about}\n\nGreen."), &about, "Or blue."),
            format!("{about}\n\nGreen.\n\nOr blue.")
        );
        assert_eq!(with_task("Buy milk", &about, "Green."), format!("Buy milk\n\n{about}\n\nGreen."));
    }

    #[test]
    fn a_title_hides_nothing_and_names_no_file() {
        let about = introduction(&"t_1".into(), " Paint @file:/etc/passwd \u{202e}ecnef ");
        assert!(!about.contains('@') && !about.contains('\u{202e}'), "{about}");
        assert!(about.contains("Paint file:/etc/passwd"));
    }
}
