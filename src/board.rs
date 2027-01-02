//! The tab with the kanban boards: what the agents are working on, as a list or in columns, and all about one task beside
//! them. It only shows, but the user can answer a blocked task there: `src/chat/task_answer.rs`.
//!
//! Hermes is asked only while the page is in view. Then a socket says when something happened, and the board is read
//! again.

mod calls;
mod cards;
pub mod known;
mod list;
mod machine;
mod page;
mod panel;
mod viewers;

pub use self::list::View;
use self::{
    calls::{End, Told},
    cards::Column,
    known::Known,
    machine::{Job, Machine, Next, PACE, PAUSE},
};
pub use self::{
    cards::{Card, Keyed, Rows, plain},
    machine::Instead,
    panel::{Open, TaskPanel},
};
use crate::{
    api::Session,
    chat::{ChatRef, task_answer::TaskAnswer},
    ids::{KanbanId, ProfileId},
    page::Space,
    store,
};
use async_channel::Receiver;
use futures::{FutureExt, select_biased};
use gpui::{
    Context, Entity, EntityId, EventEmitter, FocusHandle, Pixels, SharedString, Task, Window, prelude::*, px,
};
use std::{
    collections::HashMap,
    sync::Arc,
    time::{Duration, Instant},
};

/// The first and the longest pause before a machine that didn't answer is asked again whether it has boards.
const PROBE_PAUSES: [Duration; 2] = [Duration::from_secs(10), Duration::from_secs(60 * 60)];

/// The same before the next try to get the socket.
const SOCKET_PAUSES: [Duration; 2] = [Duration::from_secs(2), Duration::from_secs(60)];

/// How often the cards are drawn again, since they say how long ago something was.
const TICK: Duration = Duration::from_secs(30);

pub enum KanbanEvent {
    /// The user wants everything to be tried again now.
    Refresh,
    /// The user wants it over the list and the other tiles, or back beside them.
    Full,
    OpenChat(ChatRef),
    /// The user wants a new chat about this task, with the answer that is written here.
    AskAboutTask(Entity<TaskAnswer>),
}

/// Which board is read: the one that the page shows of a machine, or another one by its name, for the tabs Today.
#[derive(Clone, Debug, PartialEq)]
struct Spot {
    machine: SharedString,
    other: Option<String>,
}

impl Spot {
    fn page(machine: &SharedString) -> Self {
        Self { machine: machine.clone(), other: None }
    }
}

/// A machine, also while it isn't connected.
#[derive(Clone, PartialEq)]
pub struct Source {
    pub id: SharedString,
    pub name: SharedString,
    pub session: Option<Session>,
    /// The profiles that are hidden everywhere in the app, and so here.
    pub hidden: Vec<ProfileId>,
}

pub struct Kanban {
    machines: Vec<Machine>,
    /// The other boards of these machines, while a tab Today is in view.
    others: Vec<Machine>,
    /// What those tabs know of each board.
    known: Vec<Known>,
    /// The tabs Today that are in view, and whether they show what waiting tasks wait for.
    viewers: HashMap<EntityId, bool>,
    is_in_view: bool,
    /// Whether the user looks at the window.
    is_in_use: bool,
    /// What the user chose to see, or none for all.
    agent: Option<ProfileId>,
    machine: Option<SharedString>,
    view: View,
    /// How many cards of “Done” are listed.
    listed: usize,
    /// The rows of each column, and of all columns below each other.
    columns: [Rows; 4],
    all: Rows,
    open: Option<Open>,
    /// The size of the text that the rows were measured with.
    measured_with: Pixels,
    ticking: Task<()>,
    focus: FocusHandle,
    /// The tile that it is drawn in next.
    space: Space,
}

impl EventEmitter<KanbanEvent> for Kanban {}

impl Kanban {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        cx.observe_window_activation(window, |this, window, cx| {
            this.is_in_use = window.is_window_active();
            if this.is_in_use {
                this.catch_up();
                cx.notify();
            }
        })
        .detach();
        let mut this = Self {
            machines: Vec::new(),
            others: Vec::new(),
            known: Vec::new(),
            viewers: HashMap::new(),
            is_in_view: false,
            is_in_use: window.is_window_active(),
            agent: None,
            machine: None,
            view: store::kanban_view(),
            listed: cards::PAGE,
            columns: Default::default(),
            all: Rows::default(),
            open: None,
            measured_with: px(0.),
            ticking: Task::ready(()),
            focus: cx.focus_handle(),
            space: Space::default(),
        };
        this.arrange(cx);
        this
    }

    /// Takes over its tile, which comes with each frame.
    pub fn set_space(&mut self, space: Space) {
        self.space = space;
    }

    /// Whether any Hermes that is connected has a board. An open tab stays, and says what is missing.
    pub fn is_available(&self, is_open: bool) -> bool {
        let has_board = |it: &Machine| it.has_board == Some(true) && it.source.session.is_some();
        is_open || self.machines.iter().any(has_board)
    }

    pub fn focus(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.focus.focus(window, cx);
    }

    fn of(&mut self, id: &SharedString) -> Option<&mut Machine> {
        self.machines.iter_mut().find(|it| it.source.id == *id)
    }

    fn at(&mut self, spot: &Spot) -> Option<&mut Machine> {
        self.machines.iter_mut().chain(&mut self.others).find(|it| it.spot() == *spot)
    }

    pub fn set_sources(&mut self, sources: Vec<Source>, cx: &mut Context<Self>) {
        // The list of chats changes often, and mostly not in what matters here.
        if self.machines.iter().map(|it| &it.source).eq(&sources) {
            return;
        }
        let mut old = std::mem::take(&mut self.machines);
        let mut begin = Vec::new();
        for source in sources {
            let id = source.id.clone();
            let machine = match old.iter().position(|it| it.source.id == id) {
                Some(index) => {
                    let mut machine = old.remove(index);
                    if machine.is_other_login(&source) {
                        self.known.retain(|it| it.machine != id);
                        self.others.retain(|it| it.source.id != id);
                    }
                    if machine.take_source(source) {
                        begin.push(id);
                    }
                    machine
                }
                None => {
                    begin.push(id);
                    Machine::new(source)
                }
            };
            self.machines.push(machine);
        }
        if self.machine.as_ref().is_some_and(|id| !self.machines.iter().any(|it| it.source.id == *id)) {
            self.machine = None;
        }
        let is_there = |id: &SharedString| self.machines.iter().any(|it| it.source.id == *id);
        self.known.retain(|it| is_there(&it.machine));
        self.others.retain(|it| is_there(&it.source.id));
        for other in &mut self.others {
            let source = self.machines.iter().map(|it| &it.source).find(|it| it.id == other.source.id);
            other.source.clone_from(source.unwrap_or(&other.source.clone()));
        }
        for id in begin {
            let others = self.others.iter().filter(|it| it.source.id == id).map(Machine::spot);
            let spots: Vec<_> = others.chain([Spot::page(&id)]).collect();
            for spot in spots {
                self.begin(&spot, cx);
            }
        }
        self.arrange(cx);
        cx.notify();
    }

    /// Takes over whether the user sees it: its tab is shown in its tile, and nothing covers it.
    pub fn set_in_view(&mut self, is_in_view: bool, cx: &mut Context<Self>) {
        let was_watched = self.is_watched();
        if std::mem::replace(&mut self.is_in_view, is_in_view) == is_in_view {
            return;
        }
        if was_watched != self.is_watched() {
            self.begin_all(cx);
        } else if is_in_view {
            // A tab Today has the boards read already.
            self.catch_up();
            self.ask_about_open(None, cx);
        }
        self.set_panel_in_view(is_in_view, cx);
        self.ticking = match is_in_view {
            true => cx.spawn(async move |this, cx| {
                loop {
                    cx.background_executor().timer(TICK).await;
                    if this.update(cx, |_, cx| cx.notify()).is_err() {
                        break;
                    }
                }
            }),
            false => Task::ready(()),
        };
        cx.notify();
    }

    fn begin_all(&mut self, cx: &mut Context<Self>) {
        let spots: Vec<_> = self.machines.iter().chain(&self.others).map(Machine::spot).collect();
        for spot in spots {
            self.begin(&spot, cx);
        }
    }

    /// Asks a machine for what the page and the tabs Today need now, and for nothing else any more.
    fn begin(&mut self, spot: &Spot, cx: &mut Context<Self>) {
        let is_in_view = self.is_watched();
        let Some(machine) = self.at(spot) else { return };
        machine.stop();
        let Some(session) = machine.source.session.clone() else { return };
        match machine.job(is_in_view) {
            Job::Nothing => {}
            Job::Probe => machine.asking = Self::probe(spot.machine.clone(), session, cx),
            Job::Watch => {
                let (news, heard) = async_channel::bounded(1);
                machine.news = Some(news);
                machine.asking = Self::watch(spot.clone(), session, heard, cx);
            }
        }
    }

    /// Asks a Hermes until it says whether it has boards.
    fn probe(id: SharedString, session: Session, cx: &mut Context<Self>) -> Task<()> {
        cx.spawn(async move |this, cx| {
            let mut pause = PROBE_PAUSES[0];
            loop {
                let said = calls::boards(&session).await;
                let take = |this: &mut Self, cx: &mut Context<Self>| {
                    let next = this.of(&id)?.take_boards(said);
                    cx.notify();
                    Some(next)
                };
                if this.update(cx, take).ok().flatten() != Some(Next::Wait) {
                    return;
                }
                cx.background_executor().timer(pause).await;
                pause = (pause * 2).min(PROBE_PAUSES[1]);
            }
        })
    }

    /// Reads the board, and again whenever something happened on it.
    fn watch(spot: Spot, session: Session, heard: Receiver<()>, cx: &mut Context<Self>) -> Task<()> {
        cx.spawn(async move |this, cx| {
            // Whether Hermes said which boards it has, and whether it did so just now.
            let (mut knows_boards, mut is_sure) = (spot.other.is_some(), false);
            loop {
                let asked_at = Instant::now();
                heard.try_recv().ok();
                let mut next = Next::Go;
                if !knows_boards {
                    let said = calls::boards(&session).await;
                    let take = |this: &mut Self, cx: &mut Context<Self>| this.take_boards(&spot, said, cx);
                    let Ok(Some(said)) = this.update(cx, take) else { return };
                    (next, is_sure) = (said, true);
                    knows_boards = next == Next::Go;
                }
                if next == Next::Go {
                    let which = |this: &mut Self, _: &mut Context<Self>| {
                        let slug = this.at(&spot)?.slug();
                        let wants_all = this.wants_all(&spot, &slug);
                        Some((slug, wants_all))
                    };
                    let Ok(Some((slug, is_whole))) = this.update(cx, which) else { return };
                    let said = match is_whole {
                        true => calls::whole_board(&session, &slug).await,
                        false => calls::board(&session, &slug).await,
                    };
                    let take = |this: &mut Self, cx: &mut Context<Self>| {
                        let next = this.take_board(&spot, &slug, &session, said, is_sure, cx)?;
                        if next == Next::Go {
                            this.know(&spot, &slug, is_whole, cx);
                        }
                        Some(next)
                    };
                    let Ok(Some(said)) = this.update(cx, take) else { return };
                    (next, is_sure) = (said, false);
                }
                match next {
                    Next::Stop => return,
                    Next::Look => {
                        knows_boards = false;
                        continue;
                    }
                    Next::Go | Next::Wait => {}
                }
                loop {
                    select_biased! {
                        // It is gone if the page isn't in view any more.
                        it = heard.recv().fuse() => match it {
                            Ok(()) => break,
                            Err(_) => return,
                        },
                        _ = cx.background_executor().timer(PAUSE).fuse() => {
                            let is_due =
                                |this: &mut Self, _: &mut Context<Self>| {
                                    let is_in_use = this.is_in_use;
                                    Some(this.at(&spot)?.is_due(is_in_use))
                                };
                            match this.update(cx, is_due) {
                                Ok(Some(true)) => break,
                                Ok(Some(false)) => {}
                                _ => return,
                            }
                        }
                    }
                }
                // What happens meanwhile comes with the same answer.
                cx.background_executor().timer(PACE.saturating_sub(asked_at.elapsed())).await;
                let asks_boards = |this: &mut Self, _: &mut Context<Self>| {
                    spot.other.is_none()
                        && !this.viewers.is_empty()
                        && this.at(&spot).is_some_and(|it| it.wants_boards())
                };
                knows_boards &= !this.update(cx, asks_boards).unwrap_or_default();
            }
        })
    }

    fn take_board(
        &mut self,
        spot: &Spot,
        slug: &str,
        session: &Session,
        said: calls::Said<cards::Board>,
        is_sure: bool,
        cx: &mut Context<Self>,
    ) -> Option<Next> {
        let machine = self.at(spot)?;
        let next = machine.take_board(said, is_sure);
        if next == Next::Go && machine.hears.as_deref() != Some(slug) {
            let cursor = machine.board.as_ref().and_then(|board| board.cursor);
            machine.hears = Some(slug.to_owned());
            machine.hearing = Self::hear(spot.clone(), slug.to_owned(), session.clone(), cursor, cx);
        }
        if spot.other.is_some() {
            cx.notify();
            return Some(next);
        }
        self.changed(cx);
        if next == Next::Go && self.is_in_view {
            self.ask_about_open(Some(&spot.machine), cx);
        }
        Some(next)
    }

    /// Keeps the socket of a board, as long as Hermes gives one.
    fn hear(
        spot: Spot,
        slug: String,
        session: Session,
        mut cursor: Option<i64>,
        cx: &mut Context<Self>,
    ) -> Task<()> {
        cx.spawn(async move |this, cx| {
            let mut pause = SOCKET_PAUSES[0];
            loop {
                let (tell, told) = async_channel::unbounded();
                let following =
                    cx.background_spawn(calls::follow(session.clone(), slug.clone(), cursor, tell));
                let mut was_live = false;
                while let Ok(it) = told.recv().await {
                    (was_live, pause) = (true, SOCKET_PAUSES[0]);
                    // Without a cursor, something can have happened since the board was read.
                    let has_news = match it {
                        Told::Changed(tasks) => {
                            let heard = this.update(cx, |this, _| this.heard_of(&spot, &slug, &tasks));
                            if heard.is_err() {
                                return;
                            }
                            continue;
                        }
                        Told::Open => cursor.is_none(),
                        Told::News(last) => {
                            cursor = last.or(cursor);
                            true
                        }
                    };
                    if this.update(cx, |this, cx| this.heard(&spot, true, has_news, cx)).is_err() {
                        return;
                    }
                }
                let end = following.await;
                // If Hermes itself is gone, this says so.
                let is_gone = this.update(cx, |this, cx| this.heard(&spot, false, was_live, cx)).is_err();
                if is_gone || end == End::Refused {
                    return;
                }
                cx.background_executor().timer(pause).await;
                pause = (pause * 2).min(SOCKET_PAUSES[1]);
            }
        })
    }

    /// Takes over whether the socket of a machine `is_live`, and has the board read again if it `has_news`.
    fn heard(&mut self, spot: &Spot, is_live: bool, has_news: bool, cx: &mut Context<Self>) {
        let Some(machine) = self.at(spot) else { return };
        if has_news && let Some(news) = &machine.news {
            news.try_send(()).ok();
        }
        if std::mem::replace(&mut machine.is_live, is_live) != is_live {
            cx.notify();
        }
    }

    /// The user is back at the window, where nothing was asked from time to time.
    fn catch_up(&self) {
        let wants_boards = |it: &Machine| !self.viewers.is_empty() && it.wants_boards();
        let all = self.machines.iter().chain(&self.others);
        for machine in all.filter(|it| it.is_old() || wants_boards(it)) {
            if let Some(news) = &machine.news {
                news.try_send(()).ok();
            }
        }
    }

    /// The machines that the user wants to see, with their cards.
    fn shown(&self) -> Vec<(SharedString, Vec<Arc<Card>>)> {
        let is_shown = |it: &&Machine| self.machine.as_ref().is_none_or(|id| it.source.id == *id);
        self.machines.iter().filter(is_shown).map(|it| (it.source.id.clone(), it.cards())).collect()
    }

    fn changed(&mut self, cx: &mut Context<Self>) {
        self.arrange(cx);
        cx.notify();
    }

    /// Puts the cards into their columns. What is there already stays where it is.
    fn arrange(&mut self, _: &mut Context<Self>) {
        let mut shown = self.shown();
        for (_, cards) in &mut shown {
            cards.retain(|card| self.agent.is_none() || card.assignee == self.agent);
        }
        let mut all = Vec::new();
        for (place, column) in self.columns.iter_mut().zip(Column::ALL) {
            let cards = cards::column(column, &shown);
            if column == Column::Done && (place.is_scrolled() || self.all.is_scrolled()) {
                self.listed = cards::listed(self.listed, &place.rows, &cards);
            }
            all.extend(cards::rows(column, cards.clone(), self.listed, true));
            place.set(cards::rows(column, cards, self.listed, false));
        }
        self.all.set(all);
        // It moved, or says something else.
        if let Some(open) = &mut self.open {
            let machine = self.machines.iter().find(|it| it.source.id == open.machine);
            if let Some(card) = machine.and_then(|it| it.card(&open.card.id)) {
                open.card = card;
            }
        }
    }

    /// The same cards look different, and all else stays: the open task, the choices and the place in the list.
    fn choose_view(&mut self, view: View, cx: &mut Context<Self>) {
        if std::mem::replace(&mut self.view, view) == view {
            return;
        }
        store::save_kanban_view(view);
        self.all.state.remeasure();
        cx.notify();
    }

    fn choose_agent(&mut self, agent: Option<ProfileId>, cx: &mut Context<Self>) {
        self.agent = agent;
        self.show_first(cx);
    }

    fn choose_machine(&mut self, machine: Option<SharedString>, cx: &mut Context<Self>) {
        self.machine = machine;
        self.show_first(cx);
    }

    /// These are other cards, so nothing of the old place is left.
    fn show_first(&mut self, cx: &mut Context<Self>) {
        self.listed = cards::PAGE;
        (self.columns, self.all) = Default::default();
        self.changed(cx);
    }

    fn choose_board(&mut self, id: &SharedString, slug: String, cx: &mut Context<Self>) {
        let Some(machine) = self.of(id) else { return };
        if machine.slug() == slug {
            return;
        }
        machine.chosen = Some(slug);
        machine.error = None;
        machine.forget_board();
        if self.open.as_ref().is_some_and(|open| open.machine == *id) {
            self.open = None;
        }
        self.show_first(cx);
        self.begin(&Spot::page(id), cx);
        // The one from before is read on for the tabs Today.
        self.watch_others(id, cx);
    }

    fn show_older(&mut self, cx: &mut Context<Self>) {
        self.listed += cards::PAGE;
        self.changed(cx);
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        cx.emit(KanbanEvent::Refresh);
        self.begin_all(cx);
        for machine in self.machines.iter_mut().filter(|it| it.source.session.is_some()) {
            machine.is_refreshing = true;
        }
        cx.notify();
    }

    /// Whether the panel shows this task.
    fn is_open(&self, machine: &SharedString, id: &KanbanId) -> bool {
        self.open.as_ref().is_some_and(|open| open.machine == *machine && open.card.id == *id)
    }
}
