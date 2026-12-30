//! The notice about a task on the kanban board of Hermes, as a row that unfolds. The notice stays what happened then.
//! How the task is now is asked for each time that the row is unfolded, and at no other time.

use super::{
    ChatEvent, ChatKey, ChatRef, ChatView, Reply, elapsed,
    entry::{MAX_FORMATTING, step_row, text_column},
};
use crate::{
    ago::{user_zone, when},
    attachment::readable_size,
    highlight,
    ids::ProfileId,
    kanban::{Comment, Details, Notice, State},
    refs::{self, Part},
    theme::{
        Theme, clock_icon, icon_slot, loader, pencil_icon, profile_hue, retry_icon, selectable, title_tooltip,
    },
    transcript::{Entry, Item},
};
use gpui::{
    AnyElement, Context, Div, FontWeight, Hsla, SharedString, Stateful, div, prelude::*, relative, rems,
};
use gpui_kit::component::{Icon, IconName, Sizable, button::Button};
use jiff::Timestamp;
use std::{collections::HashMap, time::Duration};

/// Only a longer wait shows a loader.
const SLOW: Duration = Duration::from_millis(500);

const OFFLINE: &str = "There is no connection to Hermes, so there is no more about this task now.";
const NOT_READABLE: &str = "Hermes said something about this task that this app can't read.";

/// The rows that are unfolded, by their entry's key.
#[derive(Default)]
pub(super) struct Tasks {
    unfolded: HashMap<u64, Unfolded>,
    /// How many times one was unfolded, which names the question about it.
    asked: u64,
}

type Answer = Result<Box<Details>, SharedString>;

#[derive(Default)]
struct Unfolded {
    request: u64,
    is_slow: bool,
    /// It is missing while Hermes is asked.
    answer: Option<Answer>,
    result: Reply,
    /// What the task is, once the user wants to see it.
    body: Option<Reply>,
    comments: Option<Vec<Reply>>,
}

/// A part of the box that is closed at first.
#[derive(Clone, Copy, PartialEq)]
enum Fold {
    Task,
    Comments,
}

/// An unfolded row while the chat is read again, which gives it another key.
pub(super) struct Kept {
    row: Option<i64>,
    notice: Notice,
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
            let Item::Task(notice) = &entry.item else { return None };
            let unfolded = self.unfolded.remove(&entry.key)?;
            Some(Kept { row: entry.row, notice: (**notice).clone(), unfolded })
        });
        let kept = kept.collect();
        self.unfolded.clear();
        kept
    }

    /// Finds the rows again, and returns their new keys. What came live gets the number of its row only now.
    pub(super) fn restore(&mut self, kept: Vec<Kept>, entries: &[Entry]) -> Vec<u64> {
        let mut keys = Vec::new();
        for Kept { row, notice, unfolded } in kept {
            let is_same = |entry: &&Entry| {
                let is_row = row.is_none() || entry.row.is_none() || row == entry.row;
                is_row && matches!(&entry.item, Item::Task(it) if **it == notice)
            };
            let mut same = entries.iter().rev().filter(is_same).map(|entry| entry.key);
            if let Some(key) = same.find(|key| !keys.contains(key)) {
                self.unfolded.insert(key, unfolded);
                keys.push(key);
            }
        }
        keys
    }

    /// The text may have another size.
    pub(super) fn forget_heights(&self) {
        for row in self.unfolded.values() {
            let replies = [&row.result].into_iter().chain(&row.body).chain(row.comments.iter().flatten());
            replies.for_each(|reply| reply.heights.borrow_mut().forget_all());
        }
    }
}

impl ChatView {
    /// Asks about the task of a row that was just unfolded, or forgets what is known of a closed one.
    pub(super) fn follow_task(&mut self, key: u64, cx: &mut Context<Self>) {
        let entry = self.transcript.entries().iter().find(|entry| entry.key == key);
        let Some(Item::Task(notice)) = entry.map(|entry| &entry.item) else { return };
        if !self.expanded.contains(&key) {
            self.tasks.unfolded.remove(&key);
            return self.task_changed(key, cx);
        }
        let (id, board) = (notice.task.clone(), notice.board.clone());
        let result = formatted(&notice.result.clone().unwrap_or_default(), cx);
        let request = self.tasks.open(key, result);
        self.task_changed(key, cx);
        let Some(session) = self.session.clone() else {
            self.tasks.answered(request, Err(OFFLINE.into()), None);
            return;
        };
        let asking = cx.background_spawn(async move {
            match session.run(|client| client.task(&id, &board)) {
                Ok(Ok(answer)) => Details::parse(&answer, &id).map(Box::new).ok_or(NOT_READABLE.into()),
                Ok(Err(why)) => Err(SharedString::from(why)),
                Err(error) => Err(error.to_string().into()),
            }
        });
        cx.spawn(async move |this, cx| {
            let answer = asking.await;
            let result = this.update(cx, |_, cx| Some(formatted(&answer.as_ref().ok()?.result, cx)));
            let Ok(result) = result else { return };
            // A long one is formatted in the background, and would change its height once it is shown.
            let step = Duration::from_millis(10);
            for _ in 0..MAX_FORMATTING.as_millis() / step.as_millis() {
                if !result.as_ref().is_some_and(|it| cx.update(|cx| it.is_parsing(cx))) {
                    break;
                }
                cx.background_executor().timer(step).await;
            }
            this.update(cx, |this, cx| {
                if let Some(key) = this.tasks.answered(request, answer, result) {
                    this.task_changed(key, cx);
                }
            })
            .ok();
        })
        .detach();
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(SLOW).await;
            this.update(cx, |this, cx| {
                if let Some((key, row)) = this.tasks.waiting(request) {
                    row.is_slow = true;
                    this.task_changed(key, cx);
                }
            })
            .ok();
        })
        .detach();
    }

    /// The box of a row has another height now. What the user looks at stays where it is, also at the end of the chat,
    /// where the list would follow its end and take the row away.
    fn task_changed(&mut self, key: u64, cx: &mut Context<Self>) {
        if let Some(index) = self.transcript.entries().iter().position(|entry| entry.key == key) {
            self.scroller.update(cx, |scroller, cx| {
                let top = scroller.logical_scroll_top();
                scroller.remeasure_items(index..index + 1, cx);
                scroller.scroll_to_offset(top, cx);
            });
        }
        cx.notify();
    }

    fn toggle_task_fold(&mut self, key: u64, fold: Fold, cx: &mut Context<Self>) {
        let Some(row) = self.tasks.unfolded.get_mut(&key) else { return };
        let Some(Ok(task)) = &row.answer else { return };
        match fold {
            Fold::Task => row.body = row.body.is_none().then(|| formatted(&task.body, cx)),
            Fold::Comments => {
                let texts = || task.comments.iter().map(|it| formatted(&it.text, cx)).collect();
                row.comments = row.comments.is_none().then(texts);
            }
        }
        self.task_changed(key, cx);
    }

    /// Draws the notice, and the box below it if it is unfolded.
    pub(super) fn task(
        &self,
        index: usize,
        key: u64,
        notice: &Notice,
        theme: Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let unfolded = self.tasks.unfolded.get(&key).filter(|_| self.expanded.contains(&key));
        let color = color(notice.state, theme);
        let toggle = cx.listener(move |this, _: &gpui::ClickEvent, _, cx| this.toggle(index, key, cx));
        let title = SharedString::from(&notice.title);
        let title = div()
            .id("title")
            .flex_1()
            .min_w_0()
            .truncate()
            .child(title.clone())
            .tooltip(title_tooltip(title));
        let name = notice.assignee.as_ref().map(|it| profile(it, theme).text_xs().max_w(relative(0.33)));
        let height = rems(1.375);
        // In a narrow tile, the word goes below the title, where nothing is seen of it.
        let texts = div()
            .flex()
            .flex_wrap()
            .flex_1()
            .min_w_0()
            .h(height)
            .line_height(height)
            .overflow_hidden()
            .gap_x_2()
            .child(div().flex().flex_1().flex_basis(rems(14.)).min_w_0().gap_2().child(title).children(name))
            .child(div().flex_none().text_xs().text_color(color).child(notice.state.name()));
        let sign = sign(notice.state).xsmall().text_color(color).into_any_element();
        let row =
            step_row(("task", key), sign, [texts], unfolded.is_some(), theme).text_sm().on_click(toggle);
        let result = notice.result.clone().filter(|_| unfolded.is_none()).map(|result| {
            let result = SharedString::from(result);
            div()
                .id(("task-result", key))
                // It starts below the title.
                .pl_8()
                .pr_2()
                .truncate()
                .text_xs()
                .text_color(theme.muted)
                .cursor_pointer()
                .child(result.clone())
                .tooltip(title_tooltip(result))
                .on_click(cx.listener(move |this, _, _, cx| this.toggle(index, key, cx)))
        });
        let details = unfolded.map(|it| self.task_box(key, notice, it, theme, cx));
        div().child(row).children(result).children(details).into_any_element()
    }

    /// All about the task as it is now, or as the notice has it as long as Hermes says no more.
    fn task_box(
        &self,
        key: u64,
        notice: &Notice,
        unfolded: &Unfolded,
        theme: Theme,
        cx: &mut Context<Self>,
    ) -> Div {
        let task = unfolded.answer.as_ref().and_then(|answer| answer.as_deref().ok());
        let state = task.map_or(Some(notice.state), |task| task.state);
        let title = task.map_or(&notice.title, |task| &task.title);
        let has_result = !unfolded.result.parts.is_empty();
        let result = has_result.then(|| {
            let label = state.unwrap_or(notice.state).heading();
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
        div()
            .mt_1()
            .p_3()
            .flex()
            .flex_col()
            .gap_3()
            .rounded_md()
            .border_1()
            .border_color(theme.border)
            .bg(theme.panel)
            .child(
                div().font_weight(FontWeight::SEMIBOLD).child(selectable(("task-title", key), title.clone())),
            )
            .child(facts(key, notice, state, task, theme))
            .children(result)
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
        if !task.files.is_empty() {
            let files = task.files.iter().enumerate().map(|(index, file)| {
                let size = file.size.map(|size| {
                    div().flex_none().text_xs().text_color(theme.muted).child(readable_size(size))
                });
                let file = self
                    .files
                    .update(cx, |files, cx| files.element((key, index), &file.path, false, theme, cx));
                div().flex().items_center().gap_2().child(div().min_w_0().child(file)).children(size)
            });
            parts
                .push(div().flex().flex_col().gap_2().children(files.collect::<Vec<_>>()).into_any_element());
        }
        if !task.parents.is_empty() {
            let titles = selectable(("task-parents", key), task.parents.join("\n"));
            parts.push(section("Comes after:", theme).child(titles).into_any_element());
        }
        if let Some((profile, id)) = task.chat.clone() {
            let machine = self.key.machine.clone();
            let chat = ChatRef { key: ChatKey { machine, profile, id }, title: task.title.clone().into() };
            let button = Button::new(("task-chat", key)).small().outline().label("Open its chat");
            let button = button.on_click(cx.listener(move |_, _, _, cx| {
                cx.emit(ChatEvent::OpenChat(chat.clone()));
            }));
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
        parts
    }
}

/// Formats a text of a task. Files that it names are drawn only if Hermes lists them for the task.
fn formatted(text: &str, cx: &mut Context<ChatView>) -> Reply {
    let text = refs::without_files(text);
    let mut reply = Reply::default();
    if !text.trim().is_empty() {
        highlight::prepare(&text, cx);
        reply.set(vec![Part::Text(text)], cx);
    }
    reply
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

fn profile(name: &ProfileId, theme: Theme) -> Div {
    let color = theme.tag(profile_hue(name));
    div().min_w_0().truncate().font_weight(FontWeight::SEMIBOLD).text_color(color).child(name.text())
}

/// The line below the title. What isn't known isn't there.
fn facts(key: u64, notice: &Notice, state: Option<State>, task: Option<&Details>, theme: Theme) -> Div {
    let state = state.map(|state| {
        let took = task.and_then(|task| task.took).map(|took| format!(" after {}", elapsed(took)));
        div().text_color(color(state, theme)).child(state.name().to_owned() + &took.unwrap_or_default())
    });
    let assignee = task.map_or(&notice.assignee, |task| &task.assignee).as_ref();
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
        .children(assignee.map(|it| profile(it, theme)))
        .children(from.map(|from| div().min_w_0().truncate().child(format!("from {from}"))))
        .children(priority.map(|priority| div().child(format!("Priority {priority}"))))
        .child(selectable(("task-id", key), notice.task.to_string()))
}

fn section(label: &'static str, theme: Theme) -> Div {
    let label = div().text_xs().text_color(theme.muted).child(label);
    div().flex().flex_col().gap_1().child(label)
}

fn note(theme: Theme) -> Div {
    div().flex().items_center().gap_2().text_xs().text_color(theme.muted)
}

/// A part of the box with a line above it.
fn below(theme: Theme) -> Div {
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
    let at = comment.at.and_then(|at| Timestamp::from_second(at as i64).ok());
    let at = at.map(|at| when(at, Timestamp::now(), &user_zone()));
    let name = div().min_w_0().truncate().child(comment.author.clone());
    let at = at.map(|at| div().flex_none().text_color(theme.muted).child(at));
    div().flex().gap_2().text_xs().child(name).children(at)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kanban::tests::{answer, message};

    fn entry(key: u64, row: Option<i64>, title: &str) -> Entry {
        let notice = Notice::parse(&message("completed", title, "work", "")).unwrap();
        Entry { key, item: Item::Task(Box::new(notice)), row, quote: None }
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
        // One is stored, and one came live, so that its row isn't known yet.
        let before = [entry(1, Some(4), "One"), entry(2, Some(6), "Two"), entry(3, None, "One")];
        let first = tasks.open(1, Reply::default());
        tasks.answered(first, details("done"), None);
        let live = tasks.open(3, Reply::default());
        let kept = tasks.keep(&before);
        assert!(tasks.unfolded.is_empty());
        let after = [entry(11, Some(4), "One"), entry(12, Some(6), "Two"), entry(13, Some(8), "One")];
        let mut keys = tasks.restore(kept, &after);
        keys.sort();
        assert_eq!(keys, [11, 13]);
        assert_eq!(state(&tasks, 11), Some(State::Done));
        // The answer still finds its row.
        assert_eq!(tasks.answered(live, details("blocked"), None), Some(13));
        assert_eq!(state(&tasks, 13), Some(State::NeedsUser));
        // What isn't there any more is forgotten.
        let kept = tasks.keep(&after);
        assert_eq!(tasks.restore(kept, &after[1..2]), [0_u64; 0]);
        assert!(tasks.unfolded.is_empty());
    }
}
