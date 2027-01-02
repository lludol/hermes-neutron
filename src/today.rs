//! The tab Today, beside a chat that hands out tasks: what needs the user, what the agents work on, and what was done today.
//! There is one for each chat at most, and it belongs to that chat: `src/today/chat.rs`.
//!
//! It asks Hermes about no board itself. It says what it needs to the page Kanban, which reads the boards for both, and only
//! while one of them is in view: `src/board/viewers.rs`.

pub mod chat;
mod page;
pub mod rows;
pub mod text;

use self::{
    chat::OfChat,
    rows::{Clock, Item, Key, Of, Row, sections, with_gaps, with_kept},
};
use crate::{
    ago::{today, user_zone},
    api::Session,
    board::{Kanban, Open, Rows, TaskPanel, known::Section},
    chat::{
        ChatRef,
        kanban::{Fold, TaskView},
        task_answer::{AnswerPlace, PlaceEvent, TaskAnswer},
    },
    files::Files,
    ids::ChatId,
    kanban::answer::Place,
    page::Space,
    theme::Theme,
};
use gpui::{
    AnyElement, App, Context, Entity, EventEmitter, FocusHandle, Hsla, IntoElement, Pixels, SharedString,
    Subscription, Task, Window, prelude::*, px,
};
use jiff::Timestamp;
use std::{
    collections::HashMap,
    sync::Arc,
    time::{Duration, Instant},
};

/// How often the times are right again. At midnight, it is at once.
const TICK: Duration = Duration::from_secs(30);

/// What isn't known after this is drawn without waiting for the rest.
const PATIENCE: Duration = Duration::from_secs(2);

/// How long a box stays that was answered, with what Hermes said to it.
const STAY: Duration = Duration::from_secs(6);

pub enum TodayEvent {
    OpenChat(ChatRef),
    /// The user wants a new chat about this task, with the answer that is written here.
    AskAboutTask(Entity<TaskAnswer>),
    /// Something is different that is saved with the tab.
    Changed,
}

/// A box in which the user answers.
struct Answering {
    place: Entity<AnswerPlace>,
    /// As it was while the task was blocked.
    item: Arc<Item>,
    /// Since when it isn't any more.
    over: Option<Instant>,
    _heard: [Subscription; 2],
}

pub struct Today {
    kanban: Entity<Kanban>,
    of: OfChat,
    is_in_view: bool,
    /// The sections that can be folded, and that the user opened.
    unfolded: Vec<Section>,
    list: Rows<Row>,
    answering: HashMap<Key, Answering>,
    /// The box in which the cursor was when the tab was drawn last.
    writing: Option<Key>,
    open: Option<Open>,
    /// Where the open task is listed, and what it belongs to.
    listed: Option<(Section, Option<SharedString>)>,
    /// How often its board had been read when Hermes was asked about it.
    reads: u64,
    /// The boards were known once, or it took too long.
    has_looked: bool,
    /// The connection on which Hermes said which ids the chat has.
    asked: Option<Session>,
    asking: Task<()>,
    ticking: Task<()>,
    /// The size of the text that the rows were measured with.
    measured_with: Pixels,
    focus: FocusHandle,
    /// The tile that it is drawn in next.
    space: Space,
}

impl EventEmitter<TodayEvent> for Today {}

impl Today {
    pub fn new(of: OfChat, kanban: Entity<Kanban>, cx: &mut Context<Self>) -> Self {
        cx.observe(&kanban, |this, _, cx| this.arrange(cx)).detach();
        let id = cx.entity_id();
        cx.on_release(move |this, cx| this.kanban.update(cx, |kanban, cx| kanban.set_viewer(id, None, cx)))
            .detach();
        Self {
            kanban,
            of,
            is_in_view: false,
            unfolded: Vec::new(),
            list: Rows::default(),
            answering: HashMap::new(),
            writing: None,
            open: None,
            listed: None,
            reads: 0,
            has_looked: false,
            asked: None,
            asking: Task::ready(()),
            ticking: Task::ready(()),
            measured_with: px(0.),
            focus: cx.focus_handle(),
            space: Space::default(),
        }
    }

    pub fn of(&self) -> &OfChat {
        &self.of
    }

    pub fn title(&self) -> SharedString {
        self.of.tab_title()
    }

    /// Takes over its tile, which comes with each frame.
    pub fn set_space(&mut self, space: Space) {
        self.space = space;
    }

    pub fn focus(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.focus.focus(window, cx);
    }

    /// Takes over what the chat is called now, and other ids of it.
    pub fn learn(&mut self, title: SharedString, ids: Vec<ChatId>, cx: &mut Context<Self>) {
        let has_title = self.of.title != title;
        self.of.title = title;
        if self.of.learn(ids) {
            // The chat can have had others in between.
            self.asked = None;
            self.arrange(cx);
        } else if !has_title {
            return;
        }
        cx.emit(TodayEvent::Changed);
        cx.notify();
    }

    /// The chat isn't in the list any more. Hermes says whether it was deleted.
    pub fn look_for_chat(&mut self, cx: &mut Context<Self>) {
        self.asked = None;
        self.arrange(cx);
    }

    /// The chat was deleted, or its agent started over.
    pub fn lose_chat(&mut self, cx: &mut Context<Self>) {
        if !self.of.is_gone {
            self.of.is_gone = true;
            self.arrange(cx);
            cx.emit(TodayEvent::Changed);
            cx.notify();
        }
    }

    fn show_all(&mut self, shows_all: bool, cx: &mut Context<Self>) {
        if self.of.shows_all != shows_all {
            self.of.shows_all = shows_all;
            self.arrange(cx);
            cx.emit(TodayEvent::Changed);
            cx.notify();
        }
    }

    /// Takes over whether the user sees it: its tab is shown in its tile, and nothing covers it.
    pub fn set_in_view(&mut self, is_in_view: bool, cx: &mut Context<Self>) {
        if std::mem::replace(&mut self.is_in_view, is_in_view) == is_in_view {
            return;
        }
        self.tell_kanban(cx);
        self.set_panel_in_view(is_in_view, cx);
        self.ticking = Task::ready(());
        if !is_in_view {
            return;
        }
        self.reads = 0;
        self.ticking = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(PATIENCE).await;
            let look = |this: &mut Self, cx: &mut Context<Self>| {
                this.has_looked = true;
                this.arrange(cx);
                cx.notify();
            };
            let mut is_there = this.update(cx, look).is_ok();
            while is_there {
                cx.background_executor().timer(until_tick(Timestamp::now())).await;
                is_there = this.update(cx, look).is_ok();
            }
        });
        self.arrange(cx);
        cx.notify();
    }

    /// Says what it needs. The details of the waiting tasks are only for a section that is open.
    fn tell_kanban(&self, cx: &mut Context<Self>) {
        let (id, shows_waiting) = (cx.entity_id(), self.unfolded.contains(&Section::Waiting));
        let needs = self.is_in_view.then_some(shows_waiting);
        self.kanban.update(cx, |kanban, cx| kanban.set_viewer(id, needs, cx));
    }

    fn toggle(&mut self, section: Section, cx: &mut Context<Self>) {
        match self.unfolded.iter().position(|it| *it == section) {
            Some(index) => _ = self.unfolded.remove(index),
            None => self.unfolded.push(section),
        }
        self.tell_kanban(cx);
        self.arrange(cx);
        cx.notify();
    }

    /// Lists the tasks as they are now. What the user reads or writes stays where it is.
    fn arrange(&mut self, cx: &mut Context<Self>) {
        if !self.is_in_view {
            return;
        }
        self.ask_for_ids(cx);
        let (now, zone) = (Timestamp::now(), user_zone());
        let clock = Clock { now, today: today(now, &zone), zone };
        let kanban = self.kanban.read(cx);
        self.has_looked |= !kanban.is_first_look();
        let of = Of { machine: &self.of.machine, ids: &self.of.ids };
        let of = (!self.of.is_for_all()).then_some(of);
        let sections = sections(&kanban.sources(), of, &clock);
        let open = self.open.as_ref().and_then(|open| {
            let known = kanban.known();
            let known = known.iter().find(|it| it.machine == open.machine && it.slug == open.board)?;
            let found = known.tasks().find(|it| it.brief.card.id == open.card.id)?;
            Some((known.reads, (found.section, found.brief.tenant.clone())))
        });
        let kept = self.keep_answered(&sections[0], cx);
        let rows = rows::rows(with_kept(sections, kept), |section| self.unfolded.contains(&section));
        let rows = match self.writes_at() {
            Some(place) => {
                let height = |index| {
                    let bounds = self.list.state.bounds_for_item(index)?;
                    Some(f32::from(bounds.size.height))
                };
                with_gaps(&self.list.rows, rows, place, height)
            }
            None => rows,
        };
        self.list.set(rows);
        if let Some((reads, listed)) = open {
            self.listed = Some(listed);
            if self.reads != reads {
                self.reads = reads;
                self.ask_about_open(None, cx);
            }
        }
        cx.notify();
    }

    /// The row with the box in which the user writes.
    fn writes_at(&self) -> Option<usize> {
        let key = self.writing.as_ref()?;
        self.list.rows.iter().position(|row| matches!(row, Row::Item(_, item) if item.key == *key))
    }

    /// The boxes that stay although their tasks aren't blocked any more: for a while with what Hermes said, and as long as
    /// there are words that it didn't take.
    fn keep_answered(&mut self, needs: &[Arc<Item>], cx: &mut Context<Self>) -> Vec<Arc<Item>> {
        let (mut kept, mut is_waiting) = (Vec::new(), false);
        let kanban = self.kanban.clone();
        self.answering.retain(|key, it| {
            let answer = it.place.read(cx).answer().clone();
            let session = kanban.read(cx).source(&key.machine).and_then(|source| source.session.clone());
            let now = needs.iter().find(|item| item.key == *key);
            answer.update(cx, |answer, cx| {
                if let Some(session) = session {
                    answer.set_session(session);
                }
                // The agent can have another question by now.
                if now.map_or(it.over.is_none(), |now| *now != it.item) {
                    answer.ask(cx);
                }
            });
            if let Some(now) = now {
                (it.item, it.over) = (now.clone(), None);
                return true;
            }
            let over = *it.over.get_or_insert_with(Instant::now);
            let answer = answer.read(cx);
            let is_fresh = answer.is_under_way() && over.elapsed() < STAY;
            is_waiting |= is_fresh;
            let stays = is_fresh || !answer.words(cx).trim().is_empty();
            if stays {
                kept.push(it.item.clone());
            }
            stays
        });
        if is_waiting {
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(STAY).await;
                this.update(cx, |this, cx| this.arrange(cx)).ok();
            })
            .detach();
        }
        kept
    }

    /// Shows the field for an answer in the box of a task, and puts the cursor there.
    fn open_answer(&mut self, item: &Arc<Item>, cx: &mut Context<Self>) {
        let key = item.key.clone();
        if let Some(open) = self.answering.get(&key) {
            return open.place.update(cx, |place, cx| place.focus(cx));
        }
        let place = Place { id: key.id.clone(), board: key.board.clone() };
        let answer = TaskAnswer::of(&key.machine, place, cx);
        let kanban = self.kanban.read(cx);
        let session = kanban.source(&key.machine).and_then(|source| source.session.clone());
        let known = kanban.known().into_iter().find(|it| it.machine == key.machine && it.slug == key.board);
        let task = known.and_then(|known| {
            let found = known.tasks().find(|it| it.brief.card.id == key.id)?;
            found.task.cloned()
        });
        answer.update(cx, |answer, cx| {
            if let Some(session) = session {
                answer.set_session(session);
            }
            if let Some(task) = task.filter(|_| answer.task().is_none()) {
                answer.learn(task, cx);
            }
            answer.ask(cx);
        });
        let place = cx.new(|cx| AnswerPlace::plain(answer.clone(), cx));
        place.update(cx, |place, cx| place.focus(cx));
        let said = cx.subscribe(&place, |_, _, event, cx| match event {
            PlaceEvent::OpenChat(chat) => Self::open_task_chat(chat.clone(), cx),
            PlaceEvent::AskInNew(answer) => Self::ask_in_new(answer.clone(), cx),
        });
        // A box that nobody needs any more goes.
        let changed = cx.observe(&answer, |this, _, cx| {
            if this.answering.values().any(|it| it.over.is_some()) {
                this.arrange(cx);
            }
            cx.notify();
        });
        let answering = Answering { place, item: item.clone(), over: None, _heard: [said, changed] };
        self.answering.insert(key, answering);
        cx.notify();
    }

    /// Takes over where the cursor is, which comes with each frame.
    fn look_for_cursor(&mut self, window: &Window, cx: &App) {
        let has_cursor = |it: &Answering| it.place.read(cx).has_focus(window, cx);
        self.writing = self.answering.iter().find(|(_, it)| has_cursor(it)).map(|(key, _)| key.clone());
    }

    /// Takes the field away again in which the user wrote nothing. Returns whether there was one.
    fn close_answer(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let is_idle = |it: &Answering| {
            let place = it.place.read(cx);
            let answer = place.answer().read(cx);
            place.has_focus(window, cx) && !answer.is_under_way() && answer.words(cx).trim().is_empty()
        };
        let key = self.answering.iter().find(|(_, it)| is_idle(it)).map(|(key, _)| key.clone());
        let was_open = key.is_some_and(|key| self.answering.remove(&key).is_some());
        if was_open {
            self.focus(window, cx);
            cx.notify();
        }
        was_open
    }

    fn open_task(&mut self, item: &Item, section: Section, window: &mut Window, cx: &mut Context<Self>) {
        // Escape leads back.
        self.focus(window, cx);
        let Key { machine, board, .. } = item.key.clone();
        self.listed = Some((section, item.tenant.clone()));
        let known = self.kanban.read(cx).known();
        let known = known.iter().find(|it| it.machine == machine && it.slug == board);
        self.reads = known.map_or(0, |it| it.reads);
        self.show_task(machine, board, item.card.clone(), cx);
    }

    /// Asks once on each connection which ids the chat has had. It can have been compressed or deleted while the app was
    /// closed, or be too old for the list of chats.
    fn ask_for_ids(&mut self, cx: &mut Context<Self>) {
        let session = self.kanban.read(cx).source(&self.of.machine).and_then(|it| it.session.clone());
        let Some(session) = session.filter(|_| !self.of.is_gone) else { return };
        if self.asked.as_ref() == Some(&session) {
            return;
        }
        self.asked = Some(session.clone());
        // Hermes can have deleted the first part of it, and still have the rest.
        let (profile, ids) = (self.of.profile.clone(), self.of.since_first());
        let asking = cx.background_spawn(async move {
            for id in ids {
                if let Some(ids) = session.run(|client| client.lineage(&profile, &id))? {
                    return Ok(Some(ids));
                }
            }
            anyhow::Ok(None)
        });
        self.asking = cx.spawn(async move |this, cx| {
            // Without an answer, the ids that are known have to do.
            let Ok(ids) = asking.await else { return };
            this.update(cx, |this, cx| match ids {
                Some(ids) => {
                    if this.of.learn(ids) {
                        this.arrange(cx);
                        cx.emit(TodayEvent::Changed);
                    }
                }
                None => this.lose_chat(cx),
            })
            .ok();
        });
    }
}

/// The pause until the times are wrong, or another day begins.
fn until_tick(now: Timestamp) -> Duration {
    let midnight = today(now, &user_zone()).end;
    let left = midnight - now.as_millisecond() as f64 / 1000.;
    // A little later, so that it is surely tomorrow then.
    Duration::try_from_secs_f64(left + 0.1).map_or(TICK, |left| left.min(TICK))
}

impl TaskView for Today {
    const IS_PANEL: bool = true;

    fn task_files(&self) -> Option<&Entity<Files>> {
        self.open.as_ref().map(Open::files)
    }

    fn task_machine(&self) -> Option<&SharedString> {
        self.open.as_ref().map(|open| &open.machine)
    }

    fn open_task_chat(chat: ChatRef, cx: &mut Context<Self>) {
        cx.emit(TodayEvent::OpenChat(chat));
    }

    fn toggle_task_fold(&mut self, key: u64, fold: Fold, cx: &mut Context<Self>) {
        if let Some(open) = &mut self.open {
            open.toggle(key, fold, cx);
        }
    }
}

impl TaskPanel for Today {
    fn back(&self) -> &'static str {
        "Back"
    }

    fn open(&self) -> Option<&Open> {
        self.open.as_ref()
    }

    fn open_mut(&mut self) -> &mut Option<Open> {
        &mut self.open
    }

    fn session(&self, machine: &SharedString, cx: &App) -> Option<Session> {
        self.kanban.read(cx).source(machine)?.session.clone()
    }

    fn ask_in_new(task: Entity<TaskAnswer>, cx: &mut Context<Self>) {
        cx.emit(TodayEvent::AskAboutTask(task));
    }

    fn is_tight(&self) -> bool {
        false
    }

    fn place(&self, open: &Open, cx: &App) -> Option<SharedString> {
        self.kanban.read(cx).place_name(&open.machine, &open.board)
    }

    fn state(&self, card: &crate::board::Card, theme: Theme) -> (Hsla, SharedString) {
        let section = self.listed.as_ref().map(|(section, _)| *section);
        let label = match section {
            Some(Section::Needs) => Some(Section::Needs.label()),
            Some(Section::Done) => Some("Done"),
            _ => None,
        };
        let label = label.map(SharedString::from).or_else(|| card.word.clone());
        let section = section.unwrap_or(Section::Waiting);
        (page::color(section, theme), label.unwrap_or_else(|| section.label().into()))
    }

    fn badge(&self, theme: Theme, _: &App) -> Option<AnyElement> {
        let (_, tenant) = self.listed.as_ref()?;
        Some(page::pill(tenant.as_ref()?, theme).into_any_element())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn another_day_begins_without_a_click() {
        let now = Timestamp::now();
        let pause = until_tick(now);
        assert!(pause <= TICK && pause > Duration::ZERO);
        let end = Timestamp::from_second(today(now, &user_zone()).end as i64).unwrap();
        // Ten seconds before midnight, in the zone of this computer.
        let before = Timestamp::from_second(end.as_second() - 10).unwrap();
        assert_eq!(until_tick(before).as_millis(), 10_100);
        assert_eq!(until_tick(end), TICK);
    }
}
