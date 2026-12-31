//! An open group chat: what its agents and the user said, what the agents do now, and the composer.
//!
//! It never gets access to this computer. The agents of a group work in chats of their own that nobody opens,
//! so what they ask of this computer finds no chat here, and the workspace refuses it.

mod files;
mod find;
mod log;
mod mention;
pub mod outbox;
mod send;
pub mod state;
mod view;
mod voice;

use self::{
    files::RoomFiles,
    log::{Item, Kind, Log, PAGE},
    mention::Picker,
    outbox::{Mark, Message, Stage},
    state::{Asked, Decision, State},
};
use crate::files::Sounds as _;
use crate::{
    ago::now,
    api::Session,
    attachment::Attachment,
    chat::{Reply, Status, Unsent},
    find::{Finder, Searched},
    gateway::{self, Gateway},
    groups::{
        Groups, GroupsEvent, is_final, reason,
        rooms::{Member, Room, RoomKey, RoomRef},
    },
    highlight,
    ids::MemberId,
    preferences::Preferences,
    refs::{self, Part},
    theme::Theme,
    voice::{ReadsAloud, Speech, Voice},
};
use anyhow::{Error, Result, bail};
use futures::{FutureExt, select_biased};
use gpui::{AsyncApp, Context, Entity, EventEmitter, SharedString, Task, WeakEntity, Window, prelude::*};
use gpui_kit::component::{
    input::{InputEvent, TextareaState},
    message_scroller::MessageScrollerState,
};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet},
    ops::Range,
    sync::Arc,
    time::Duration,
};

/// How often Hermes is asked about a room in view, although it says when something changes, and if it doesn't.
const BACKSTOP: Duration = Duration::from_secs(15);
const POLL: Duration = Duration::from_secs(2);

/// How often an older Hermes is asked about a room that isn't in view.
const SLOW_POLL: Duration = Duration::from_secs(20);

/// Many changes at nearly the same time ask once.
const ASK_DELAY: Duration = Duration::from_millis(150);

/// The most events that Hermes gives for one question.
const LARGE_PAGE: u64 = 500;

/// If more events than this were missed, the room is read from its end again.
const MAX_MISSED: u64 = 5 * PAGE;

/// Older events are read when the user is this close to the oldest entry.
const NEAR_START: usize = 3;

pub enum RoomEvent {
    /// Its name or its status changed.
    Changed,
    /// No agent works any more.
    Finished,
    /// An agent waits for the user.
    Asks,
}

pub struct RoomView {
    pub key: RoomKey,
    title: SharedString,
    groups: Entity<Groups>,
    gateway: Option<Arc<Gateway>>,
    /// The login at the same machine.
    session: Option<Session>,
    /// Why there is no connection.
    problem: Option<SharedString>,
    /// Who takes part, once that is known.
    room: Option<Room>,
    /// The agents that left it, as far as the log says who they were.
    former: Vec<Member>,
    state: State,
    log: Log,
    items: Vec<Item>,
    /// Formatted messages of agents, by their entry's key.
    replies: HashMap<u64, Reply>,
    files: Entity<RoomFiles>,
    /// The room was read since the last connection.
    is_read: bool,
    /// Why it couldn't be read.
    error: Option<SharedString>,
    /// The room doesn't exist any more, and why.
    gone: Option<SharedString>,
    /// Asks Hermes now.
    ask: async_channel::Sender<()>,
    following: Task<()>,
    is_in_view: bool,
    is_reading_older: bool,
    older_error: Option<SharedString>,
    scroller: Entity<MessageScrollerState>,
    messages: Entity<view::Messages>,
    composer: Entity<TextareaState>,
    picker: Picker,
    attachments: Vec<Attachment>,
    /// How many times files are being read to be attached.
    attaching: usize,
    /// Why the last thing that the user did didn't work.
    act_error: Option<SharedString>,
    is_stopping: bool,
    is_continuing: bool,
    /// The question whose answer is on its way.
    answering: Option<String>,
    /// The agents of other machines that the room is being connected to, or why that didn't work.
    seating: HashMap<MemberId, Option<SharedString>>,
    ticking: Option<Task<()>>,
    finder: Option<Finder>,
    /// What the user dictates, and what is read aloud.
    speech: Speech,
}

impl EventEmitter<RoomEvent> for RoomView {}

/// A room that was ended, or that Hermes doesn't have any more.
#[derive(Debug)]
struct Gone(&'static str);

impl std::fmt::Display for Gone {
    fn fmt(&self, output: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        output.write_str(self.0)
    }
}

impl std::error::Error for Gone {}

/// What was read of a room.
struct Read {
    /// The message that was in the outbox before.
    mark: Option<Mark>,
    answer: Value,
    /// The log starts anew after this event.
    start: Option<u64>,
    pages: Vec<Value>,
}

impl RoomView {
    pub fn new(room: RoomRef, groups: Entity<Groups>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let RoomRef { room: key, title } = room;
        let composer = cx.new(|cx| TextareaState::new(window, cx).auto_grow(1, 10).submit_on_enter(true));
        cx.subscribe_in(&composer, window, |this, _, event, window, cx| match event {
            InputEvent::PressEnter { secondary, shift } if *secondary || !shift => this.submit(window, cx),
            // Below it stands who the message is for.
            InputEvent::Change => {
                this.look_for_mention(true, cx);
                cx.notify();
            }
            InputEvent::Blur => this.leave_picker(window, cx),
            _ => {}
        })
        .detach();
        // It doesn't say when only the cursor moves.
        cx.observe(&composer, |this, _, cx| this.look_for_mention(false, cx)).detach();
        let scroller = cx.new(|cx| MessageScrollerState::new(0, cx));
        let this = cx.weak_entity();
        let messages = cx.new(|_| view::Messages(this));
        cx.observe(&scroller, |this, _, cx| this.messages.update(cx, |_, cx| cx.notify())).detach();
        let files = cx.new(|cx| RoomFiles::new(key.clone(), cx));
        cx.observe(&files, |this, _, cx| this.redraw(cx)).detach();
        cx.observe_global::<Preferences>(|this, cx| {
            this.replies.values().for_each(|reply| reply.heights.borrow_mut().forget_all());
            this.scroller.update(cx, |scroller, cx| scroller.remeasure(cx));
            this.redraw(cx);
        })
        .detach();
        cx.observe_global::<Theme>(|this, cx| this.mark_hits(cx)).detach();
        cx.observe_global::<Voice>(|this, cx| this.follow_offer(cx)).detach();
        cx.subscribe(&groups, |this, _, event, cx| {
            if matches!(event, GroupsEvent::Changed(room) if *room == this.key.id) {
                this.ask.try_send(()).ok();
                cx.notify();
            }
            if matches!(event, GroupsEvent::Sending(room) if *room == this.key.id) {
                this.update_items(cx);
                // The tab shows whether the user has to decide something.
                cx.emit(RoomEvent::Changed);
                cx.notify();
            }
        })
        .detach();
        Self {
            key,
            title,
            groups,
            gateway: None,
            session: None,
            problem: None,
            room: None,
            former: Vec::new(),
            state: State::default(),
            log: Log::default(),
            items: Vec::new(),
            replies: HashMap::new(),
            files,
            is_read: false,
            error: None,
            gone: None,
            ask: async_channel::bounded(1).0,
            following: Task::ready(()),
            is_in_view: false,
            is_reading_older: false,
            older_error: None,
            scroller,
            messages,
            composer,
            picker: Picker::default(),
            attachments: Vec::new(),
            attaching: 0,
            act_error: None,
            is_stopping: false,
            is_continuing: false,
            answering: None,
            seating: HashMap::new(),
            ticking: None,
            finder: None,
            speech: Speech::default(),
        }
    }

    /// Who said something here, also if this agent has left.
    fn author(&self, id: &str) -> Option<&Member> {
        let now = self.room.as_ref().and_then(|room| room.member(id));
        now.or_else(|| self.former.iter().find(|member| *member.id == *id))
    }

    pub fn groups(&self) -> &Entity<Groups> {
        &self.groups
    }

    pub fn title(&self) -> &SharedString {
        &self.title
    }

    pub fn to_ref(&self) -> RoomRef {
        RoomRef { room: self.key.clone(), title: self.title.clone() }
    }

    /// What the agents do. Nothing is known of it without a connection.
    pub fn status(&self) -> Status {
        self.state.status.filter(|_| self.is_live()).unwrap_or(Status::Idle)
    }

    /// What the tab shows. A message that waits for the user is as much as a question of an agent.
    pub fn sign(&self, cx: &gpui::App) -> Status {
        match self.sending(cx).is_some_and(Message::is_undecided) {
            true => Status::Waiting,
            false => self.status(),
        }
    }

    /// The message that is on its way, or that may not have arrived. It is there without this view too.
    fn sending<'a>(&self, cx: &'a gpui::App) -> Option<&'a Message> {
        self.groups.read(cx).outbox().get(&self.key.id)
    }

    pub fn is_live(&self) -> bool {
        self.gateway.is_some() && self.is_read
    }

    pub fn focus(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.composer.update(cx, |composer, cx| composer.focus(window, cx));
    }

    /// Ends the microphone and the voice, and returns what wasn't sent, for when the room is closed.
    pub fn leave(&mut self, cx: &mut Context<Self>) -> Unsent {
        self.stop_reading(cx);
        self.files.update(cx, |files, cx| files.stop_sound(cx));
        let (said, text) = self.take_words(cx);
        Unsent {
            title: self.title.clone(),
            text,
            attachments: self.attachments.clone(),
            said,
            ..Default::default()
        }
    }

    pub fn set_draft(&mut self, draft: Unsent, window: &mut Window, cx: &mut Context<Self>) {
        self.attachments = draft.attachments;
        self.speech.dictation.put_back(draft.said);
        self.composer.update(cx, |composer, cx| composer.set_value(draft.text, window, cx));
    }

    /// Another connection can lead to the same room, for which this one has another name.
    pub fn move_to(&mut self, key: RoomKey, cx: &mut Context<Self>) {
        if self.key != key {
            self.files = cx.new(|cx| RoomFiles::new(key.clone(), cx));
            cx.observe(&self.files, |this, _, cx| this.redraw(cx)).detach();
            self.key = key;
        }
    }

    pub fn set_in_view(&mut self, is_in_view: bool) {
        // While it is being read for the first time, nothing is old.
        if std::mem::replace(&mut self.is_in_view, is_in_view) != is_in_view && is_in_view && self.is_read {
            self.ask.try_send(()).ok();
        }
    }

    /// Nothing leads to the room any more.
    pub fn lose(&mut self, why: &'static str, cx: &mut Context<Self>) {
        self.disconnected(None, cx);
        self.gone = Some(why.into());
    }

    fn redraw(&self, cx: &mut Context<Self>) {
        self.messages.update(cx, |_, cx| cx.notify());
        cx.notify();
    }

    /// Whether the group is getting an agent of another machine back, which takes several calls.
    pub fn is_seating(&self) -> bool {
        self.seating.values().any(Option::is_none)
    }

    pub fn connected(&mut self, gateway: Arc<Gateway>, session: Session, cx: &mut Context<Self>) {
        self.problem = None;
        self.files.update(cx, |files, _| files.set_gateway(Some(gateway.clone())));
        self.gateway = Some(gateway);
        self.session = Some(session);
        self.ask_offer(cx);
        self.open(cx);
    }

    pub fn disconnected(&mut self, problem: Option<SharedString>, cx: &mut Context<Self>) {
        (self.gateway, self.session) = (None, None);
        self.problem = problem;
        self.is_read = false;
        // Why there is no connection matters more now.
        self.error = None;
        self.is_reading_older = false;
        self.following = Task::ready(());
        self.files.update(cx, |files, _| files.set_gateway(None));
        self.redraw(cx);
        cx.emit(RoomEvent::Changed);
    }

    /// Hermes says that rooms changed, and maybe which.
    pub fn receive(&self, payload: &Value) {
        let is_ours =
            payload["room_ids"].as_array().is_none_or(|ids| ids.iter().any(|id| id == &*self.key.id));
        if is_ours {
            self.ask.try_send(()).ok();
        }
    }

    /// Follows the room: there is only ever one question at a time, and at most one more waits.
    fn open(&mut self, cx: &mut Context<Self>) {
        let Some(gateway) = self.gateway.clone() else { return };
        let (ask, asked) = async_channel::bounded(1);
        self.ask = ask;
        (self.error, self.gone) = (None, None);
        self.following = cx.spawn(async move |this, cx| {
            loop {
                let result = read(&this, &gateway, cx).await;
                let is_over = result.as_ref().is_err_and(|error| error.is::<Gone>() || is_final(error));
                let is_failed = result.is_err();
                let Ok(pause) = this.update(cx, |this, cx| {
                    this.was_read(result, cx);
                    match (this.state.has_events, this.is_in_view) {
                        // The answer stays the same until Hermes says that the room changed.
                        _ if is_over => None,
                        (true, true) => Some(BACKSTOP),
                        (true, false) => None,
                        (false, true) if !is_failed => Some(POLL),
                        (false, _) => Some(SLOW_POLL),
                    }
                }) else {
                    return;
                };
                let timer = async {
                    match pause {
                        Some(pause) => cx.background_executor().timer(pause).await,
                        None => std::future::pending().await,
                    }
                };
                futures::pin_mut!(timer);
                select_biased! {
                    result = asked.recv().fuse() => {
                        if result.is_err() {
                            return;
                        }
                        cx.background_executor().timer(ASK_DELAY).await;
                        while asked.try_recv().is_ok() {}
                    }
                    _ = timer.fuse() => {}
                }
            }
        });
        cx.notify();
    }

    fn was_read(&mut self, result: Result<Read>, cx: &mut Context<Self>) {
        let read = match result {
            Ok(read) => read,
            Err(error) if error.is::<Gone>() => {
                self.gone = Some(error.to_string().into());
                (self.is_read, self.error) = (false, None);
                let key = self.key.clone();
                self.groups.update(cx, |groups, cx| groups.room_gone(&key, cx));
                cx.emit(RoomEvent::Changed);
                return self.redraw(cx);
            }
            Err(error) => {
                let text = match gateway::is_unknown(&error) {
                    true => "This Hermes is too old for groups.".to_owned(),
                    false => reason(&error),
                };
                // What is shown stays, and the next question may have an answer.
                if self.error.as_ref().is_none_or(|old| **old != *text) {
                    self.error = Some(text.into());
                    cx.notify();
                }
                return;
            }
        };
        let before = (self.status(), self.title.clone());
        let was_read = std::mem::replace(&mut self.is_read, true);
        (self.error, self.gone) = (None, None);
        self.state = State::parse(&read.answer);
        if let Some(room) = Room::parse(&self.key.machine, &self.key.profile, &read.answer["room"]) {
            self.title = room.name.clone();
            if self.room.as_ref().is_some_and(|old| old.members != room.members) {
                // The names and colors of the messages may be others now.
                self.scroller.update(cx, |scroller, cx| scroller.remeasure(cx));
                self.messages.update(cx, |_, cx| cx.notify());
            }
            self.room = Some(room);
        }
        if let Some(after) = read.start {
            if self.log.epoch != self.state.epoch {
                // The button that stops it would be below another answer.
                self.stop_reading(cx);
            }
            self.log.start(self.state.epoch, after);
            // The numbers can mean other events now.
            self.replies.clear();
            if let Some(finder) = &mut self.finder {
                finder.forget();
            }
            self.older_error = None;
        }
        // The pages were checked before they came here.
        for page in &read.pages {
            self.log.append(page).ok();
        }
        if let Some(mark) = &read.mark {
            let (id, latest) = (self.key.id.clone(), self.state.latest_seq);
            let check = |outbox: &mut outbox::Outbox| outbox.check(&id, mark, latest);
            self.groups.update(cx, |groups, cx| groups.change_outbox(&id, check, cx));
        }
        self.update_items(cx);
        if self.state.status != Some(Status::Working) && self.state.status != Some(Status::Waiting) {
            self.is_stopping = false;
        }
        let is_open = |id: &String| self.state.decisions.iter().any(|decision| decision.id() == *id);
        if self.answering.as_ref().is_some_and(|id| !is_open(id)) {
            self.answering = None;
        }
        let (key, answer) = (self.key.clone(), read.answer);
        self.groups.update(cx, |groups, cx| groups.take_state(&key, &answer, cx));
        self.tick(cx);
        // The search may have ended without a connection.
        self.search_again(cx);
        let status = self.status();
        match (before.0, status) {
            (Status::Idle | Status::Working, Status::Waiting) if was_read => cx.emit(RoomEvent::Asks),
            (Status::Working, Status::Idle) => cx.emit(RoomEvent::Finished),
            _ => {}
        }
        if before != (status, self.title.clone()) {
            cx.emit(RoomEvent::Changed);
        }
        cx.notify();
    }

    /// The discussion that waits for the user to continue it.
    fn pause(&self, cx: &gpui::App) -> Option<String> {
        let is_idle = self.state.status == Some(Status::Idle) && self.sending(cx).is_none();
        self.log.pause(self.state.most_continues).filter(|_| is_idle).map(str::to_owned)
    }

    /// Takes over what the log shows now. The user's place in it stays.
    fn update_items(&mut self, cx: &mut Context<Self>) {
        let id = self.key.id.clone();
        if self.groups.read(cx).outbox().is_in(&id, &self.log) {
            self.groups.update(cx, |groups, cx| groups.change_outbox(&id, |it| it.take(&id), cx));
        }
        let is_missing = |it: &Message| it.stage == Stage::Unknown && !it.is_covered(&self.log);
        if self.sending(cx).is_some_and(is_missing) {
            // It may be among the older ones.
            self.load_older(cx);
        }
        let Some(room) = &self.room else { return };
        let paused = self.pause(cx);
        self.former = self.log.former(room);
        let mut items = self.log.items(room, paused.as_deref());
        items.extend(self.sending(cx).and_then(Message::item));
        let (old, new) = difference(&self.items, &items);
        if old.is_empty() && new.is_empty() {
            return;
        }
        let is_first = self.items.is_empty();
        self.items = items;
        let kept: HashSet<_> = self.items.iter().map(|item| item.key).collect();
        self.replies.retain(|key, _| kept.contains(key));
        let count = self.items.len();
        self.scroller.update(cx, |scroller, cx| {
            if is_first {
                scroller.reset(count, cx);
            } else if old.len() == new.len() {
                scroller.remeasure_items(old, cx);
            } else {
                scroller.splice(old, new.len(), cx);
            }
        });
        self.messages.update(cx, |_, cx| cx.notify());
        self.search_again(cx);
        cx.notify();
    }

    /// Reads the events before those that are here. Hermes only reads forward, but its numbers have no gaps.
    fn load_older(&mut self, cx: &mut Context<Self>) {
        let before = self.log.before();
        let is_ready = self.is_live() && !self.is_reading_older && self.older_error.is_none();
        let Some(gateway) = self.gateway.clone().filter(|_| is_ready && before > 0) else { return };
        self.is_reading_older = true;
        let (key, epoch) = (self.key.clone(), self.log.epoch);
        // A search reads all of them.
        let count = if self.finder.is_some() { LARGE_PAGE } else { PAGE };
        cx.spawn(async move |this, cx| {
            let result = read_pages(&gateway, &key, epoch, before.saturating_sub(count), before).await;
            this.update(cx, |this, cx| {
                this.is_reading_older = false;
                // The log may have started anew meanwhile.
                if this.log.before() != before || this.log.epoch != epoch {
                    return;
                }
                match result.and_then(|pages| this.log.prepend(&pages)) {
                    Ok(()) => this.update_items(cx),
                    Err(error) => this.set_older_error(Some(reason(&error).into()), cx),
                }
                this.redraw(cx);
            })
            .ok();
        })
        .detach();
    }

    fn set_older_error(&mut self, error: Option<SharedString>, cx: &mut Context<Self>) {
        self.older_error = error;
        self.scroller.update(cx, |scroller, cx| scroller.remeasure_items(0..1, cx));
    }

    /// The formatted text of an entry.
    fn reply(&mut self, key: u64, text: &str, cx: &mut Context<Self>) -> &Reply {
        self.replies.entry(key).or_insert_with(|| {
            // An agent of another machine can write anything, so no text names a file here.
            let text = refs::without_files(text);
            highlight::prepare(&text, cx);
            let mut reply = Reply::default();
            reply.set(vec![Part::Text(text)], cx);
            reply
        })
    }

    /// Keeps the elapsed times right while agents work.
    fn tick(&mut self, cx: &mut Context<Self>) {
        let is_timed =
            |this: &Self| this.is_live() && this.state.activity.iter().any(|it| it.started_at.is_some());
        if self.ticking.is_some() || !is_timed(self) {
            return;
        }
        self.ticking = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(1)).await;
                let goes_on = this.update(cx, |this, cx| {
                    let goes_on = is_timed(this);
                    if !goes_on {
                        this.ticking = None;
                    }
                    cx.notify();
                    goes_on
                });
                if !matches!(goes_on, Ok(true)) {
                    return;
                }
            }
        }));
    }

    /// The parameters that name this room, and `more`.
    fn params(&self, mut more: Value) -> Value {
        more["profile"] = (*self.key.profile).into();
        more["room_id"] = (*self.key.id).into();
        more
    }

    /// Does what the user wants once, and says so if it fails. Nothing is tried again on its own.
    fn act(
        &mut self,
        method: &'static str,
        params: Value,
        failure: &'static str,
        done: impl FnOnce(&mut Self, bool) + 'static,
        cx: &mut Context<Self>,
    ) {
        let Some(gateway) = self.gateway.clone() else { return };
        self.act_error = None;
        let params = self.params(params);
        cx.spawn(async move |this, cx| {
            let result = gateway.call(method, params).await;
            this.update(cx, |this, cx| {
                done(this, result.is_ok());
                if let Err(error) = result {
                    this.act_error = Some(format!("{failure} {}", reason(&error)).into());
                }
                // What came of it is in the room.
                this.ask.try_send(()).ok();
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn stop(&mut self, cx: &mut Context<Self>) {
        self.is_stopping = true;
        let params = json!({"cancel_id": uuid::Uuid::new_v4().to_string()});
        let done = |this: &mut Self, is_right: bool| this.is_stopping &= is_right;
        self.act("groups.stop", params, "Couldn't stop the agents.", done, cx);
    }

    fn go_on(&mut self, discussion: &str, cx: &mut Context<Self>) {
        // Each time costs money, so a second click does nothing.
        if self.is_continuing || self.pause(cx).as_deref() != Some(discussion) {
            return;
        }
        self.is_continuing = true;
        let params = json!({"discussion_event_id": discussion});
        let done = |this: &mut Self, _| this.is_continuing = false;
        self.act("groups.continue", params, "Couldn't continue.", done, cx);
    }

    /// Answers a question that is still there. Hermes takes the answer only for exactly this one.
    fn answer(&mut self, id: &str, is_allowed: bool, cx: &mut Context<Self>) {
        let decision = self.state.decisions.iter().find(|decision| decision.id() == id).cloned();
        let Some(Decision { member, task, generation, kind }) = decision else { return };
        if self.answering.is_some() {
            return;
        }
        let mut params = json!({"member_id": member, "task_id": task, "execution_generation": generation});
        let method = match kind {
            Asked::Approval { request, can_allow, .. } => {
                let is_known = self.room.as_ref().is_some_and(|room| room.member(&member).is_some());
                if is_allowed && !(can_allow && is_known) {
                    return;
                }
                params["request_id"] = request.into();
                params["choice"] = if is_allowed { "once" } else { "deny" }.into();
                "groups.approve"
            }
            Asked::Retry if is_allowed => "groups.retry",
            Asked::Retry | Asked::Other => return,
        };
        self.answering = Some(id.to_owned());
        let done = |this: &mut Self, is_right: bool| {
            if !is_right {
                this.answering = None;
            }
        };
        self.act(method, params, "Hermes didn't take the answer.", done, cx);
    }

    /// Lets the room ask an agent of another machine again.
    fn seat(&mut self, member: MemberId, cx: &mut Context<Self>) {
        let Some(room) = self.room.clone() else { return };
        let is_first = room.member(&member).is_some_and(|it| self.state.route(it) == state::Route::Missing);
        self.seating.insert(member.clone(), None);
        cx.notify();
        let link = self.state.link(&member).cloned();
        let seating = self.groups.update(cx, |groups, cx| groups.seat(room, &member, is_first, link, cx));
        cx.spawn(async move |this, cx| {
            let result = seating.await;
            this.update(cx, |this, cx| {
                match result {
                    Ok(()) => _ = this.seating.remove(&member),
                    Err(error) => _ = this.seating.insert(member, Some(reason(&error).into())),
                }
                this.ask.try_send(()).ok();
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// The entries that are no notices.
    fn has_messages(&self) -> bool {
        self.items.iter().any(|item| !matches!(item.kind, Kind::Notice(_)))
    }
}

/// Which entries were replaced, and by which. What is the same before and after them stays as it is drawn.
fn difference(old: &[Item], new: &[Item]) -> (Range<usize>, Range<usize>) {
    let start = old.iter().zip(new).take_while(|(old, new)| old == new).count();
    let ends = old[start..].iter().rev().zip(new[start..].iter().rev());
    let end = ends.take_while(|(old, new)| old == new).count();
    (start..old.len() - end, start..new.len() - end)
}

/// Reads what goes on in a room, and the events that are new since the last time.
async fn read(this: &WeakEntity<RoomView>, gateway: &Gateway, cx: &mut AsyncApp) -> Result<Read> {
    let (key, epoch, cursor, is_new, mark) = this.read_with(cx, |this, cx| {
        let is_new = this.log.is_empty() && this.log.cursor() == 0;
        let mark = this.groups.read(cx).outbox().mark(&this.key.id, now());
        (this.key.clone(), this.log.epoch, this.log.cursor(), is_new, mark)
    })?;
    let params = json!({"profile": key.profile, "room_id": key.id});
    let answer = match gateway.call("groups.state", params.clone()).await {
        Ok(answer) => answer,
        Err(error) if is_final(&error) && !gateway::is_unknown(&error) => {
            return Err(why_gone(gateway, params, error).await);
        }
        Err(error) => return Err(error),
    };
    let state = State::parse(&answer);
    let latest = state.latest_seq;
    // Another owner counts anew, and so does a room that was read from an old copy.
    let is_other = is_new || state.epoch != epoch || latest < cursor || latest - cursor > MAX_MISSED;
    let start = is_other.then(|| latest.saturating_sub(PAGE));
    let pages = read_pages(gateway, &key, state.epoch, start.unwrap_or(cursor), latest).await?;
    Ok(Read { mark, answer, start, pages })
}

/// Finds out whether a room was ended. Hermes doesn't say that until it is asked for ended ones too.
async fn why_gone(gateway: &Gateway, mut params: Value, error: Error) -> Error {
    params["include_disbanded"] = true.into();
    match gateway.call("groups.state", params).await {
        Ok(answer) if answer["room"]["disbanded_at"].is_number() => Gone("This group was ended.").into(),
        Err(error) if is_missing(&error) => Gone("Hermes doesn't have this group any more.").into(),
        _ => error,
    }
}

fn is_missing(error: &Error) -> bool {
    let is_missing =
        |it: &gateway::Refusal| matches!(it.message.as_str(), "invalid_params" | "room_history_expired");
    error.downcast_ref::<gateway::Refusal>().is_some_and(is_missing)
}

/// Reads the events after `since`, up to `end`. All of them are there, or there is an error.
async fn read_pages(
    gateway: &Gateway,
    key: &RoomKey,
    epoch: u64,
    since: u64,
    end: u64,
) -> Result<Vec<Value>> {
    let mut log = Log::default();
    log.start(epoch, since);
    let mut pages = Vec::new();
    while log.cursor() < end {
        let before = log.cursor();
        let limit = LARGE_PAGE.min(end - before);
        let params = json!({"profile": key.profile, "room_id": key.id, "since_seq": before, "limit": limit});
        let page = gateway.call("groups.log", params).await?;
        if page["authority"]["epoch"].as_u64().is_some_and(|it| it != epoch) {
            bail!("The group moved to another machine.");
        }
        log.append(&page)?;
        if log.cursor() == before {
            bail!("Hermes left out a part of this group.");
        }
        pages.push(page);
    }
    Ok(pages)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn items(keys: &[u64]) -> Vec<Item> {
        let item = |key: &u64| Item { key: *key, is_first: true, kind: Kind::Notice(key.to_string().into()) };
        keys.iter().map(item).collect()
    }

    #[test]
    fn draws_only_what_changed_again() {
        let compare = |old: &[u64], new: &[u64]| difference(&items(old), &items(new));
        assert_eq!(compare(&[3, 4], &[3, 4]), (2..2, 2..2));
        assert_eq!(compare(&[], &[1, 2]), (0..0, 0..2));
        assert_eq!(compare(&[3, 4], &[3, 4, 5]), (2..2, 2..3), "a new message");
        assert_eq!(compare(&[3, 4], &[1, 2, 3, 4]), (0..0, 0..2), "older messages");
        // The message that was on its way has its number now.
        assert_eq!(compare(&[3, log::PENDING], &[3, 4]), (1..2, 1..2));
        assert_eq!(compare(&[3, 4, 5], &[3, 5]), (1..2, 1..1));
        // An entry can look like the one next to it.
        assert_eq!(compare(&[1, 1], &[1, 1, 1]), (2..2, 2..3));
    }
}
