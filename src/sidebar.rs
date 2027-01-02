//! The list of chats.

mod export;
mod menu;
mod permanent;
mod profiles;
mod projects;
mod reading;
mod reads;
mod unsent;

pub use menu::{
    add_chat_menu, add_copies, add_copy_id, add_read_item, add_start_over_item, add_today_item,
    add_today_item_of,
};
pub use permanent::Sign;

use self::{
    profiles::Origin,
    projects::{Group, Line},
    reads::Reads,
};
use crate::{
    agents::AgentKey,
    ago::{ago, now},
    api::{Chat, ChatList, HAS_NEWS, Hit, Session},
    ask,
    chat::{ChatKey, ChatRef, Status, resend::Resends},
    config::Machine,
    gateway::Gateway,
    ids::{ChatId, ProfileId},
    origin::{self, OriginWidths},
    projects::{Home, Location, Projects},
    seen::Reading,
    snippet::Snippet,
    store,
    tags::{self, Tag},
    theme::{
        BAR_HEIGHT, BesideText, RAIL_WIDTH, Theme, archive_icon, beside_text, icon_slot, loader, profile_dot,
        profile_hue, status_dot, terminal_icon, title_tooltip,
    },
    tiles::{DragLabel, Dragged},
};
use futures::future::join_all;
use gpui::{
    AnyElement, App, AsyncApp, Context, Div, Entity, EventEmitter, FontWeight, HighlightStyle, MouseButton,
    MouseMoveEvent, Pixels, Rems, ScrollStrategy, SharedString, StyledText, Task, UniformListScrollHandle,
    WeakEntity, Window, div, prelude::*, px, rems, uniform_list,
};
use gpui_kit::component::{
    Disableable, Icon, IconName, Selectable, Sizable,
    button::{Button, ButtonVariants},
    input::{Input, InputEvent, InputState},
    menu::{ContextMenuExt, DropdownMenu, PopupMenuItem},
};
use std::{
    collections::{BTreeSet, HashMap, HashSet},
    ops::Range,
    sync::Arc,
    time::{Duration, Instant},
};
use unicode_normalization::{UnicodeNormalization, char::is_combining_mark};

const DEFAULT_WIDTH: Pixels = px(380.);
const MIN_WIDTH: Pixels = px(220.);
const MAX_WIDTH: Pixels = px(800.);
pub const ROW_HEIGHT: Rems = rems(2.25);

/// The room that the chat keeps in a narrow window.
const CHAT_WIDTH: Pixels = px(340.);

/// Chats that change at nearly the same time cause one update of the list.
const UPDATE_DELAY: Duration = Duration::from_secs(1);

/// How long the pointer rests on a chat before its messages are read ahead.
const HOVER_DELAY: Duration = Duration::from_millis(60);

/// When the tags are read after a chat changed. The plugin that sets them asks a model first.
const TAG_DELAYS: [Duration; 2] = [Duration::from_secs(6), Duration::from_secs(14)];

/// How often the times of the last updates are drawn again, and the tags are read.
const TICK: Duration = Duration::from_secs(30);

/// The user may still be typing, so the messages aren't searched at once.
const SEARCH_DELAY: Duration = Duration::from_millis(250);

/// A shorter text is in nearly every message.
const MIN_SEARCH: usize = 2;

/// Lists that were on their way when a chat was removed may still have it.
const GONE_TIME: Duration = Duration::from_secs(30);

/// What Hermes does in the chats of one profile, by their ids.
pub type Statuses = HashMap<ChatId, Status>;

pub enum SidebarEvent {
    /// The chats of the list, or their titles, may have changed.
    Listed,
    /// The user chose a chat.
    Open(ChatRef),
    /// The user wants a new chat on a machine, with a profile, and maybe in a project.
    New(SharedString, ProfileId, Option<Home>),
    /// The user wants a terminal on a machine.
    Terminal,
    /// The pointer rests on a chat, which the user may open next.
    Hovered(ChatKey),
    /// The user wants to archive a chat, or to delete it.
    Remove { chat: ChatRef, is_deleted: bool },
    /// The user wants an agent to go on without its chat so far.
    StartOver(AgentKey),
    /// The user wants to see the tasks that a chat has handed out.
    Today(ChatKey),
    /// The user took it back from the archive. It can be a result of the inbox.
    Restored(ChatKey),
    /// The chat was archived or deleted.
    Removed(ChatKey),
    /// Hermes has the chat as unread now, or as read.
    Marked { key: ChatKey, is_unread: bool },
    /// The user wants everything to be tried again now.
    Refresh,
}

/// What the user does with a chat.
#[derive(Clone, Debug, PartialEq)]
enum Action {
    Archive,
    /// Takes an archived chat back.
    Restore,
    Delete,
    /// Keeps it above the others, or not any more.
    Pin(bool),
    /// Puts it into a project, or takes it out of its project.
    Move(Option<SharedString>),
    /// Gives it another title, which has no tag.
    Rename(String),
}

/// What didn't work, which is said below the list.
enum Notice {
    Failed(SharedString),
    /// The chat, the name that it can't have, and why.
    NotRenamed(ChatRef, SharedString, SharedString),
}

impl Notice {
    /// Says why a chat wasn't changed.
    fn of(chat: ChatRef, action: Action, problem: &str) -> Self {
        let what = match &action {
            Action::Archive => "archive",
            Action::Restore => "restore",
            Action::Delete => "delete",
            Action::Pin(true) => "pin",
            Action::Pin(false) => "unpin",
            Action::Move(_) => "move",
            Action::Rename(_) => "rename",
        };
        let text = format!("Couldn't {what} “{}”. {problem}", chat.title).into();
        match action {
            Action::Rename(name) => Self::NotRenamed(chat, name.into(), text),
            _ => Self::Failed(text),
        }
    }
}

/// What the chats do that this app follows, and what to say about those that stopped at an error.
pub type Followed = HashMap<ChatKey, (Status, Option<&'static str>)>;

/// The part of the list that comes from one machine.
struct Source {
    id: SharedString,
    name: SharedString,
    session: Option<Session>,
    profiles: Vec<ProfileId>,
    /// Whether Hermes said which profiles it has, once it answered.
    is_listed: Option<bool>,
    /// What went wrong with the last load.
    error: Option<SharedString>,
    is_loading: bool,
    /// An update of the most recent chats is on its way.
    is_updating: bool,
    /// How many of these updates Hermes is being asked for.
    asking: usize,
    /// The profiles and ids of the chats that changed since the last one.
    changed: HashSet<(ProfileId, ChatId)>,
    /// What Hermes last said about its chats, by their profile.
    statuses: HashMap<ProfileId, Statuses>,
    /// What goes on in them besides the turns.
    work: HashMap<ProfileId, Statuses>,
    /// The same for the chats that this app follows, which is always up to date.
    followed: Followed,
    /// The tags of its chats, by their ids.
    tags: HashMap<ChatId, Tag>,
    /// The profile that is asked for them, once one is found that has the plugin.
    tagger: Option<Option<ProfileId>>,
    tagging: Task<()>,
    projects: Projects,
    /// There is none while the machine isn't connected.
    gateway: Option<Arc<Gateway>>,
}

impl Source {
    /// The tag in the title is newer if both have one, since the user may have just typed it.
    fn tag(&self, row: &Row) -> Option<Tag> {
        let mut ids = std::iter::once(&row.key.id).chain(&row.other_ids);
        row.tag.or_else(|| ids.find_map(|id| self.tags.get(id)).copied())
    }

    fn status(&self, row: &Row) -> Status {
        if let Some((status, _)) = self.followed.get(&row.key) {
            return *status;
        }
        let known = [&self.statuses, &self.work].into_iter().filter_map(|it| it.get(&row.key.profile));
        let ids = std::iter::once(&row.key.id).chain(&row.other_ids);
        ids.flat_map(|id| known.clone().filter_map(move |it| it.get(id)))
            .copied()
            .max()
            .unwrap_or(Status::Idle)
    }
}

/// A chat as it is drawn, so that scrolling makes no strings.
struct Row {
    key: ChatKey,
    /// Without its tag.
    title: SharedString,
    /// Otherwise, the title is the start of the first message.
    is_named: bool,
    is_pinned: bool,
    tag: Option<Tag>,
    /// What a search looks in.
    text: String,
    hue: f32,
    updated_at: Option<f64>,
    reading: Reading,
    other_ids: Box<[ChatId]>,
    location: Location,
    /// What a search found in its messages.
    snippet: Option<Snippet>,
}

impl Row {
    fn new(machine: &SharedString, chat: &Chat) -> Self {
        let profile = chat.profile();
        let title = chat.title();
        let (title, tag) = tags::split(&title);
        Self {
            key: ChatKey { machine: machine.clone(), profile, id: chat.id.clone() },
            title: title.to_owned().into(),
            is_named: chat.is_named(),
            is_pinned: chat.pinned,
            tag,
            text: simplified(&format!("{title} {}", chat.profile())),
            hue: profile_hue(&chat.profile()),
            updated_at: chat.updated_at(),
            reading: chat.reading(),
            other_ids: chat.other_ids().cloned().collect(),
            location: chat.location(),
            snippet: None,
        }
    }

    fn of_hit(machine: &SharedString, hit: &Hit) -> Self {
        let snippet = hit.snippet.as_deref().map(Snippet::parse).filter(|it| !it.text.is_empty());
        Self { snippet, ..Self::new(machine, &hit.chat) }
    }

    fn chat(&self) -> ChatRef {
        ChatRef { key: self.key.clone(), title: self.title.clone() }
    }
}

pub struct Sidebar {
    sources: Vec<Source>,
    /// The chats of all machines, the most recent first.
    rows: Vec<Row>,
    /// The archived chats, if they are shown instead of the others.
    archived: Option<Vec<Row>>,
    /// The machines whose archived chats are being read.
    reading_archived: HashSet<SharedString>,
    search: Entity<InputState>,
    is_searching: bool,
    /// The chats of the agents, which are never in this list.
    permanent: permanent::Permanents,
    /// The indices of the chats in the list, which are those that the search finds, if there is one.
    shown: Vec<usize>,
    /// How many chats there are of the profiles that are shown.
    total: usize,
    /// The indices of the pinned chats, which are above the others. A search finds them with the others.
    pins: Vec<usize>,
    are_pins_closed: bool,
    /// The projects, the one that was used last first. Their chats are in the list too.
    groups: Vec<Group>,
    open_projects: HashSet<(SharedString, SharedString)>,
    shows_all_projects: bool,
    /// What is above the list.
    lines: Vec<Line>,
    /// The chats with a message that wasn't sent, if they aren't in the list.
    unsent: Vec<Row>,
    /// The machines and profiles whose chats the user doesn't want to see.
    hidden: HashSet<Origin>,
    /// The machines and profiles that have chats.
    origins: HashSet<Origin>,
    /// Chats that the search finds only in their messages.
    hits: Vec<Row>,
    /// Hermes searches in the messages, or why it can't.
    searching: Option<Result<Task<()>, SharedString>>,
    scroll: UniformListScrollHandle,
    /// That of the pinned chats and projects, which stays while the list isn't drawn.
    above_scroll: UniformListScrollHandle,
    selected: Option<ChatKey>,
    /// The chats that the user sees now.
    in_view: Vec<ChatKey>,
    /// Those whose messages the user really sees now.
    on_screen: Vec<ChatKey>,
    reads: Reads,
    /// The titles of the chats that the user marked while Hermes was being told something else.
    wanted: HashMap<ChatKey, SharedString>,
    /// Waits until Hermes can be told more of what the user read.
    telling: Task<()>,
    width: Pixels,
    is_resizing: bool,
    hovering: Task<()>,
    /// The chat whose menu was opened last. Its tooltip would cover the menu.
    menu: Option<ChatKey>,
    notice: Option<Notice>,
    exports: export::Exports,
    /// Chats that Hermes archives or deletes now.
    leaving: HashSet<ChatKey>,
    /// Chats that are archived or deleted, and since when.
    gone: HashMap<ChatKey, Instant>,
    /// The machines whose Hermes has a kanban board.
    boards: Vec<SharedString>,
}

impl Sidebar {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("Search chats"));
        cx.observe_global::<Resends>(|this, cx| this.find(cx)).detach();
        cx.subscribe(&search, |this, _, event, cx| {
            if let InputEvent::Change = event {
                this.scroll.scroll_to_item(0, ScrollStrategy::Top);
                this.find(cx);
                this.search_messages(cx);
            }
        })
        .detach();
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(TICK).await;
                let ticked = this.update(cx, |this, cx| {
                    let ids: Vec<_> = this.sources.iter().map(|source| source.id.clone()).collect();
                    ids.iter().for_each(|id| this.read_tags(id, false, cx).detach());
                    cx.notify();
                });
                if ticked.is_err() {
                    return;
                }
            }
        })
        .detach();
        Self {
            sources: Vec::new(),
            rows: Vec::new(),
            archived: None,
            reading_archived: HashSet::new(),
            search,
            is_searching: false,
            permanent: Default::default(),
            shown: Vec::new(),
            total: 0,
            pins: Vec::new(),
            are_pins_closed: store::are_pins_closed(),
            groups: Vec::new(),
            open_projects: store::open_projects().into_iter().collect(),
            shows_all_projects: false,
            lines: Vec::new(),
            unsent: Vec::new(),
            hidden: store::hidden_profiles().into_iter().collect(),
            origins: HashSet::new(),
            hits: Vec::new(),
            searching: None,
            scroll: UniformListScrollHandle::new(),
            above_scroll: UniformListScrollHandle::new(),
            selected: None,
            in_view: Vec::new(),
            on_screen: Vec::new(),
            reads: Reads::new(store::seen().unwrap_or_default()),
            wanted: HashMap::new(),
            telling: Task::ready(()),
            width: store::sidebar_width().map_or(DEFAULT_WIDTH, px).clamp(MIN_WIDTH, MAX_WIDTH),
            is_resizing: false,
            hovering: Task::ready(()),
            menu: None,
            notice: None,
            exports: Default::default(),
            leaving: HashSet::new(),
            gone: HashMap::new(),
            boards: Vec::new(),
        }
    }

    /// Adds a machine, or takes over its new name. Its chats come when there is a session.
    pub fn set_machine(&mut self, machine: &Machine, cx: &mut Context<Self>) {
        match self.source(&machine.id) {
            Some(source) => source.name = machine.name.clone(),
            None => self.sources.push(Source {
                id: machine.id.clone(),
                name: machine.name.clone(),
                session: None,
                profiles: Vec::new(),
                is_listed: None,
                error: None,
                is_loading: false,
                is_updating: false,
                asking: 0,
                changed: HashSet::new(),
                statuses: HashMap::new(),
                work: HashMap::new(),
                followed: HashMap::new(),
                tags: HashMap::new(),
                tagger: None,
                tagging: Task::ready(()),
                projects: Projects::default(),
                gateway: None,
            }),
        }
        cx.notify();
    }

    pub fn remove_machine(&mut self, id: &SharedString, cx: &mut Context<Self>) {
        self.sources.retain(|source| source.id != *id);
        self.retain(|row| row.key.machine != *id);
        self.permanent.remove_machine(id);
        self.reading_archived.remove(id);
        self.reads.remove_machine(id);
        self.save_seen();
        self.find(cx);
    }

    pub fn set_session(&mut self, id: &SharedString, session: Session, cx: &mut Context<Self>) {
        if let Some(source) = self.source(id) {
            source.session = Some(session);
            source.is_loading = false;
            source.is_listed = None;
            self.load(id, cx);
        }
    }

    pub fn set_error(&mut self, id: &SharedString, error: SharedString, cx: &mut Context<Self>) {
        if let Some(source) = self.source(id) {
            source.error = Some(error);
            cx.notify();
        }
    }

    fn source(&mut self, id: &SharedString) -> Option<&mut Source> {
        self.sources.iter_mut().find(|source| source.id == *id)
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        let ids: Vec<_> = self.sources.iter().map(|source| source.id.clone()).collect();
        for id in ids {
            self.load(&id, cx);
        }
        self.load_archived(cx);
        cx.emit(SidebarEvent::Refresh);
    }

    /// The chats that are shown, unless there is a search.
    fn listed(&self) -> &[Row] {
        self.archived.as_deref().unwrap_or(&self.rows)
    }

    /// All chats that this app knows, some of them more than once.
    fn known(&self) -> impl Iterator<Item = &Row> {
        self.rows.iter().chain(self.archived.iter().flatten()).chain(&self.hits)
    }

    fn retain(&mut self, mut is_kept: impl FnMut(&Row) -> bool) {
        self.rows.retain(&mut is_kept);
        self.archived.iter_mut().for_each(|rows| rows.retain(&mut is_kept));
        self.hits.retain(is_kept);
    }

    /// Shows the archived chats, or the others again.
    fn toggle_archived(&mut self, cx: &mut Context<Self>) {
        self.notice = None;
        self.archived = match self.archived {
            Some(_) => None,
            None => Some(Vec::new()),
        };
        self.scroll.scroll_to_item(0, ScrollStrategy::Top);
        self.load_archived(cx);
        self.find(cx);
        self.search_messages(cx);
    }

    /// Reads the archived chats if they are shown.
    pub fn load_archived(&mut self, cx: &mut Context<Self>) {
        if self.archived.is_none() {
            return;
        }
        for source in &self.sources {
            let Some(session) = source.session.clone() else { continue };
            let id = source.id.clone();
            self.reading_archived.insert(id.clone());
            cx.spawn(async move |this, cx| {
                let chats =
                    cx.background_spawn(async move { session.run(|client| client.archived_chats()) }).await;
                this.update(cx, |this, cx| {
                    this.reading_archived.remove(&id);
                    cx.notify();
                    if this.source(&id).is_none() {
                        return;
                    }
                    let Some(rows) = &mut this.archived else { return };
                    match chats {
                        Ok(list) => {
                            rows.retain(|row| row.key.machine != id);
                            rows.extend(list.chats.iter().map(|chat| Row::new(&id, chat)));
                            sort(rows);
                            this.find(cx);
                        }
                        Err(error) => {
                            let text = format!("Couldn't read the archived chats. {error}");
                            this.notice = Some(Notice::Failed(text.into()));
                        }
                    }
                })
                .ok();
            })
            .detach();
        }
    }

    /// Asks Hermes for the chats that have the search in their messages.
    fn search_messages(&mut self, cx: &mut Context<Self>) {
        self.hits.clear();
        self.searching = None;
        cx.notify();
        let text = self.search.read(cx).value().trim().to_owned();
        // A tag is in no message.
        if text.chars().count() < MIN_SEARCH || text.starts_with('#') {
            return;
        }
        let mut requests = Vec::new();
        for source in &self.sources {
            let Some(session) = &source.session else { continue };
            let is_shown = |profile: &ProfileId| !self.hidden.contains(&(source.id.clone(), profile.clone()));
            for profile in self.profiles_of(source).into_iter().filter(is_shown) {
                requests.push((source.id.clone(), session.clone(), profile));
            }
        }
        if requests.is_empty() {
            return;
        }
        let task = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(SEARCH_DELAY).await;
            let answers = requests.into_iter().map(|(id, session, profile)| {
                let text = text.clone();
                cx.background_spawn(async move {
                    let hits = session.run(|client| client.search(&profile, &text))?;
                    anyhow::Ok(
                        hits.iter().map(|hit| (hit.chat.archived, Row::of_hit(&id, hit))).collect::<Vec<_>>(),
                    )
                })
            });
            let answers = join_all(answers.collect::<Vec<_>>()).await;
            this.update(cx, |this, cx| {
                // The other profiles still count if one can't be searched.
                let error = match answers.iter().all(Result::is_err) {
                    true => answers.iter().find_map(|answer| answer.as_ref().err()).map(ToString::to_string),
                    false => None,
                };
                this.searching = error.map(|error| Err(error.into()));
                let hits = answers.into_iter().flatten().flatten();
                let is_archived = this.archived.is_some();
                let hits = hits.filter(|(is_in_archive, _)| *is_in_archive == is_archived);
                this.hits = hits
                    .map(|(_, row)| row)
                    .filter(|row| this.sources.iter().any(|it| it.id == row.key.machine))
                    .collect();
                sort(&mut this.hits);
                this.update_hits();
                cx.notify();
            })
            .ok();
        });
        self.searching = Some(Ok(task));
    }

    /// The hits whose chats the search doesn't find by their titles.
    fn new_hits(&self) -> Vec<usize> {
        if self.hits.is_empty() {
            return Vec::new();
        }
        let listed = self.listed();
        let found: HashSet<_> = self.shown.iter().map(|index| &listed[*index].key).collect();
        (0..self.hits.len()).filter(|index| !found.contains(&self.hits[*index].key)).collect()
    }

    /// Reads all chats and profiles of a machine.
    fn load(&mut self, id: &SharedString, cx: &mut Context<Self>) {
        let Some(source) = self.source(id).filter(|source| !source.is_loading) else { return };
        let Some(session) = source.session.clone() else { return };
        source.is_loading = true;
        cx.notify();
        let retrying = session.retry(cx);
        let (id, asked_at) = (id.clone(), Instant::now());
        cx.spawn(async move |this, cx| {
            retrying.await;
            let (chats, profiles) = (session.clone(), session.clone());
            let chats = cx.background_spawn(async move { chats.run(|client| client.chats()) });
            let profiles = cx.background_spawn(async move { profiles.run(|client| client.profiles()) });
            let chats = chats.await;
            this.update(cx, |this, cx| {
                // The machine may have got another session meanwhile.
                let Some(source) = this.source(&id).filter(|it| it.session.as_ref() == Some(&session)) else {
                    return;
                };
                source.is_loading = false;
                match chats {
                    Ok(list) => {
                        let failed = list.failed_profiles.join(", ");
                        source.error =
                            (!failed.is_empty()).then(|| format!("Hermes couldn't read: {failed}").into());
                        this.reads.add_machine(&id, newest(&list));
                        this.rows.retain(|row| row.key.machine != id);
                        let rows = list.chats.iter().map(|chat| Row::new(&id, chat)).collect();
                        this.merge(&id, rows, asked_at, cx);
                    }
                    Err(error) => {
                        source.error = Some(error.to_string().into());
                        this.reads.list_failed(&id);
                    }
                }
                cx.notify();
            })
            .ok();
            let profiles = profiles.await;
            this.update(cx, |this, cx| {
                if let Some(source) = this.source(&id) {
                    match profiles {
                        Ok(profiles) => {
                            source.profiles = profiles;
                            source.is_listed = Some(true);
                        }
                        // The profiles that have chats can still be chosen.
                        Err(_) => _ = source.is_listed.get_or_insert(false),
                    }
                    cx.notify();
                }
                this.read_tags(&id, true, cx).detach();
                this.read_projects(&id, cx);
            })
            .ok();
        })
        .detach();
    }

    /// Reads the tags of a machine's chats. One profile that has the plugin knows those of all, and
    /// `is_search` looks for one.
    fn read_tags(&mut self, id: &SharedString, is_search: bool, cx: &mut Context<Self>) -> Task<()> {
        let Some(source) = self.sources.iter().find(|source| source.id == *id) else {
            return Task::ready(());
        };
        let Some(session) = source.session.clone() else { return Task::ready(()) };
        let mut taggers: Vec<_> = source.tagger.iter().cloned().collect();
        if is_search {
            taggers.push(None);
            taggers.extend(self.profiles_of(source).into_iter().map(Some));
        }
        if taggers.is_empty() {
            return Task::ready(());
        }
        let id = id.clone();
        cx.spawn(async move |this, cx| {
            let reading = cx.background_spawn(async move {
                for tagger in taggers {
                    // After a failure, the tags stay as they are.
                    if let Some(tags) = session.run(|client| client.tags(tagger.as_ref())).ok()? {
                        return Some((Some(tagger), tags));
                    }
                }
                Some((None, HashMap::new()))
            });
            let Some((tagger, tags)) = reading.await else { return };
            this.update(cx, |this, cx| {
                let Some(source) = this.source(&id) else { return };
                source.tagger = tagger;
                if source.tags != tags {
                    source.tags = tags;
                    this.find(cx);
                }
            })
            .ok();
        })
    }

    /// Reads the most recent chats of a machine again after a short while.
    pub fn update_soon(&mut self, id: &SharedString, cx: &mut Context<Self>) {
        let Some(source) = self.source(id).filter(|source| !source.is_updating) else { return };
        let Some(session) = source.session.clone() else { return };
        source.is_updating = true;
        let id = id.clone();
        source.tagging = cx.spawn({
            let id = id.clone();
            async move |this, cx| {
                for delay in TAG_DELAYS {
                    cx.background_executor().timer(delay).await;
                    let Ok(reading) = this.update(cx, |this, cx| this.read_tags(&id, false, cx)) else {
                        return;
                    };
                    reading.await;
                }
            }
        });
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(UPDATE_DELAY).await;
            let changed = this.update(cx, |this, _| {
                // What changes from here on needs another update.
                let source = this.source(&id)?;
                (source.is_updating, source.asking) = (false, source.asking + 1);
                Some(std::mem::take(&mut source.changed))
            });
            let Ok(Some(changed)) = changed else { return };
            let ask = |cx: &mut AsyncApp| {
                let asking = session.clone();
                cx.background_spawn(async move { asking.run(|client| client.recent_chats()) })
            };
            let (mut asked_at, mut recent) = (Instant::now(), ask(cx).await);
            if recent.is_err() {
                // Maybe nothing else asks for the list that is needed after a lost connection.
                this.update(cx, |this, _| this.reads.list_failed(&id)).ok();
                cx.background_executor().timer(UPDATE_DELAY).await;
                (asked_at, recent) = (Instant::now(), ask(cx).await);
            }
            this.update(cx, |this, cx| {
                let Some(source) = this.source(&id) else { return };
                source.asking = source.asking.saturating_sub(1);
                // A failure leaves the list as it is, and the chat says when the connection is lost.
                if recent.is_err() {
                    this.reads.list_failed(&id);
                }
                if let Ok(recent) = recent {
                    // All pinned ones are among these.
                    this.rows
                        .iter_mut()
                        .filter(|row| row.key.machine == id)
                        .for_each(|row| row.is_pinned = false);
                    this.merge(&id, recent.iter().map(|chat| Row::new(&id, chat)).collect(), asked_at, cx);
                    this.read_older(&id, session, changed, &recent, cx);
                }
            })
            .ok();
        })
        .detach();
    }

    /// Adds chats of a list that a machine was asked for at `asked_at`, which replace their older versions.
    fn merge(&mut self, id: &SharedString, mut new: Vec<Row>, asked_at: Instant, cx: &mut Context<Self>) {
        self.gone.retain(|_, since| since.elapsed() < GONE_TIME);
        new.retain(|row| !self.gone.contains_key(&row.key));
        for row in &mut new {
            row.reading = self.reads.correct(&row.key, row.reading, asked_at);
        }
        let known: HashSet<_> = new.iter().map(|row| row.key.clone()).collect();
        self.rows.retain(|row| !known.contains(&row.key));
        self.rows.splice(0..0, new);
        self.watch(id, asked_at, cx);
        sort(&mut self.rows);
        self.find(cx);
        cx.emit(SidebarEvent::Listed);
    }

    /// Finds the chats that have all words of the search in their title, profile, or machine. A word like
    /// "#waiting" finds the chats with that tag.
    fn find(&mut self, cx: &mut Context<Self>) {
        let search = simplified(&self.search.read(cx).value());
        let words: Vec<_> = search.split_whitespace().collect();
        let machines: Vec<_> = self.sources.iter().map(|it| (&it.id, simplified(&it.name))).collect();
        let listed = self.listed();
        let is_found = |row: &Row| {
            // With one machine, its name is not shown, so it would only confuse.
            let machine = machines.iter().find(|(id, _)| machines.len() > 1 && **id == row.key.machine);
            let machine = machine.map_or("", |(_, name)| name);
            let tag = self.tag(row).map(Tag::name);
            // A part of a tag needs the sign, or else "do" would find all that is done.
            let has_tag = |word: &str| match word.strip_prefix('#') {
                Some(start) => tag.is_some_and(|tag| tag.starts_with(start)),
                None => tag == Some(word),
            };
            words.iter().all(|word| row.text.contains(word) || machine.contains(word) || has_tag(word))
        };
        let is_searching = !words.is_empty();
        let has_groups = !is_searching && self.archived.is_none();
        let visible: Vec<_> = (0..listed.len()).filter(|index| self.is_shown(&listed[*index].key)).collect();
        let total = visible.len();
        let rows = visible.iter().map(|index| &listed[*index]);
        let origins: HashSet<_> = rows.map(|row| (&row.key.machine, &row.key.profile)).collect();
        let origins = origins.into_iter().map(|(id, profile)| (id.clone(), profile.clone())).collect();
        let found = visible.into_iter().filter(|index| is_found(&listed[*index]));
        let (pins, shown) = found.partition(|index| has_groups && listed[*index].is_pinned);
        self.origins = origins;
        self.is_searching = is_searching;
        (self.pins, self.shown, self.total) = (pins, shown, total);
        if has_groups {
            self.group();
            self.list_unsent(cx);
        }
        self.arrange();
        cx.notify();
    }

    fn tag(&self, row: &Row) -> Option<Tag> {
        self.sources.iter().find(|source| source.id == row.key.machine)?.tag(row)
    }

    /// The profiles whose chats Hermes can be asked about.
    pub fn profiles(&self, machine: &SharedString) -> Vec<ProfileId> {
        self.sources.iter().find(|it| it.id == *machine).map_or(Vec::new(), |it| self.profiles_of(it))
    }

    /// Whether these are all profiles of a machine, or only those that have chats. It isn't known before Hermes answered.
    pub fn is_listed(&self, machine: &SharedString) -> Option<bool> {
        self.sources.iter().find(|it| it.id == *machine)?.is_listed
    }

    fn profiles_of(&self, source: &Source) -> Vec<ProfileId> {
        if !source.profiles.is_empty() {
            return source.profiles.clone();
        }
        let mut seen = HashSet::new();
        let keys = self.rows.iter().map(|row| &row.key).filter(|key| key.machine == source.id);
        keys.map(|key| &key.profile).filter(|name| seen.insert(*name)).cloned().collect()
    }

    /// Takes over what Hermes says about the chats of some profiles.
    pub fn set_statuses(
        &mut self,
        machine: &SharedString,
        new: Vec<(ProfileId, Statuses)>,
        cx: &mut Context<Self>,
    ) {
        let Some(source) = self.source(machine) else { return };
        let mut has_changed = false;
        for (profile, statuses) in new {
            has_changed |= source.statuses.get(&profile) != Some(&statuses);
            source.statuses.insert(profile, statuses);
        }
        if has_changed {
            self.tell(cx);
            cx.notify();
        }
    }

    /// Takes what goes on besides the turns in all chats of a machine.
    pub fn set_work(
        &mut self,
        machine: &SharedString,
        work: HashMap<ProfileId, Statuses>,
        cx: &mut Context<Self>,
    ) {
        if let Some(source) = self.source(machine).filter(|source| source.work != work) {
            source.work = work;
            self.tell(cx);
            cx.notify();
        }
    }

    pub fn set_followed(&mut self, machine: &SharedString, followed: Followed, cx: &mut Context<Self>) {
        if let Some(source) = self.source(machine).filter(|source| source.followed != followed) {
            source.followed = followed;
            self.tell(cx);
            cx.notify();
        }
    }

    /// Forgets what Hermes does, since nobody says when it ends.
    pub fn clear_statuses(&mut self, machine: &SharedString, cx: &mut Context<Self>) {
        if let Some(source) = self.source(machine) {
            source.statuses.clear();
            source.work.clear();
            source.followed.clear();
            cx.notify();
        }
    }

    /// Whether Hermes works in any chat of a machine. A command in the background can run forever, so it
    /// doesn't count.
    pub fn is_busy(&self, machine: &SharedString) -> bool {
        self.sources.iter().filter(|source| source.id == *machine).any(|source| {
            let listed = source.statuses.values().chain(source.work.values()).flat_map(HashMap::values);
            let mut all = listed.chain(source.followed.values().map(|(status, _)| status));
            all.any(|status| *status > Status::Running)
        })
    }

    /// The machines and their profiles that are shown, which are those that a new chat can have.
    pub fn choices(&self) -> Vec<(SharedString, SharedString, Vec<ProfileId>)> {
        let choices = self.sources.iter().map(|source| {
            let mut profiles = self.profiles_of(source);
            // The chat would not be in the list.
            profiles.retain(|profile| !self.hidden.contains(&(source.id.clone(), profile.clone())));
            (source.id.clone(), source.name.clone(), profiles)
        });
        choices.filter(|(_, _, profiles)| !profiles.is_empty()).collect()
    }

    /// The chats of a machine that changed last.
    pub fn recent(&self, machine: &SharedString, count: usize) -> Vec<ChatKey> {
        let keys =
            self.rows.iter().map(|row| &row.key).filter(|key| key.machine == *machine && self.is_shown(key));
        keys.take(count).cloned().collect()
    }

    /// Whether a chat is in the list. The archive has results of routines too, which are none of the chats.
    pub fn has_chat(&self, key: &ChatKey) -> bool {
        self.rows.iter().any(|row| row.key == *key)
    }

    pub fn updated_at(&self, key: &ChatKey) -> Option<f64> {
        self.known().find(|row| row.key == *key)?.updated_at
    }

    /// Whether something happened in a chat that the user hasn't seen.
    fn is_missed(&self, row: &Row) -> bool {
        let is_on_screen = self.on_screen.contains(&row.key);
        self.reads.is_missed(&row.key, row.updated_at.unwrap_or(0.), row.reading, is_on_screen)
    }

    /// How many chats have the dot for that in the list.
    pub fn missed(&self) -> usize {
        let has_dot = |row: &Row| {
            let source = self.sources.iter().find(|source| source.id == row.key.machine);
            Self::has_dot(source.map_or(Status::Idle, |source| source.status(row)), self.is_missed(row))
        };
        self.rows.iter().filter(|row| self.is_shown(&row.key) && has_dot(row)).count()
    }

    pub fn has_machines(&self) -> bool {
        self.sources.len() > 1
    }

    pub fn machine_name(&self, id: &SharedString) -> Option<SharedString> {
        self.sources.iter().find(|source| source.id == *id).map(|source| source.name.clone())
    }

    fn hover(&mut self, key: Option<ChatKey>, cx: &mut Context<Self>) {
        if key.is_some() && self.menu.take().is_some() {
            cx.notify();
        }
        self.hovering = match key {
            Some(key) => cx.spawn(async move |this, cx| {
                // A pointer that only passes over a chat doesn't mean it.
                cx.background_executor().timer(HOVER_DELAY).await;
                this.update(cx, |_, cx| cx.emit(SidebarEvent::Hovered(key))).ok();
            }),
            None => Task::ready(()),
        };
    }

    pub fn title(&self, key: &ChatKey) -> Option<SharedString> {
        self.known().find(|row| row.key == *key).map(|row| row.title.clone())
    }

    /// The title of the chat that has one of these ids, or had it before, with all ids that it has had.
    pub fn same_chat(
        &self,
        machine: &SharedString,
        ids: &BTreeSet<ChatId>,
    ) -> Option<(SharedString, Vec<ChatId>)> {
        let all = |row: &Row| std::iter::once(&row.key.id).chain(&row.other_ids).cloned().collect::<Vec<_>>();
        let is_it = |row: &&Row| row.key.machine == *machine && all(row).iter().any(|id| ids.contains(id));
        self.known().find(is_it).map(|row| (row.title.clone(), all(row)))
    }

    /// Takes over which machines have a kanban board. Only the next menu shows it.
    pub fn set_boards(&mut self, machines: Vec<SharedString>) {
        self.boards = machines;
    }

    pub fn is_resizing(&self) -> bool {
        self.is_resizing
    }

    /// The machine and the profile of the chat that changed last, or else the first ones.
    pub fn usual_profile(&self) -> Option<(SharedString, ProfileId)> {
        let row = self
            .rows
            .iter()
            .find(|row| self.is_shown(&row.key))
            .map(|row| (row.key.machine.clone(), row.key.profile.clone()));
        row.or_else(|| {
            let (machine, _, profiles) = self.choices().into_iter().next()?;
            Some((machine, profiles.into_iter().next()?))
        })
    }

    /// Gives the chat another name, and asks for it if there is none.
    pub fn rename(&mut self, chat: ChatRef, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        let name = name.split_whitespace().collect::<Vec<_>>().join(" ");
        if name.is_empty() {
            let old = chat.title.clone();
            ask_for_name(cx.weak_entity(), chat, old, window, cx);
        } else if *name != *chat.title {
            self.change(chat, Action::Rename(name), cx);
        }
    }

    /// Asks Hermes to change a chat.
    fn change(&mut self, chat: ChatRef, action: Action, cx: &mut Context<Self>) {
        self.notice = None;
        cx.notify();
        let Some(session) = self.source(&chat.key.machine).and_then(|source| source.session.clone()) else {
            return;
        };
        if !self.leaving.insert(chat.key.clone()) {
            let problem = "Hermes still does something else with this chat. Try again in a moment.";
            self.notice = Some(Notice::of(chat, action, problem));
            return;
        }
        // The plugin that sets the tags looks for them in the titles.
        let tag = self.known().find(|row| row.key == chat.key).and_then(|row| row.tag);
        cx.spawn(async move |this, cx| {
            let (key, act) = (chat.key.clone(), action.clone());
            let request = cx.background_spawn(async move {
                session.run(|client| match &act {
                    Action::Archive => client.archive(&key.profile, &key.id, true),
                    Action::Restore => client.archive(&key.profile, &key.id, false),
                    Action::Delete => client.delete(&key.profile, &key.id),
                    Action::Move(project) => client.assign(&key.profile, &key.id, project.as_deref()),
                    Action::Pin(is_pinned) => client.pin(&key.profile, &key.id, *is_pinned),
                    Action::Rename(name) => client.rename(&key.profile, &key.id, &tags::join(name, tag)),
                })
            });
            let result = request.await;
            this.update(cx, |this, cx| {
                this.leaving.remove(&chat.key);
                let problem = match result {
                    Ok(Ok(())) => return this.done(chat, action, tag, cx),
                    Ok(Err(refusal)) => reason(&refusal),
                    Err(error) => error.to_string(),
                };
                this.notice = Some(Notice::of(chat, action, &problem));
                this.tell(cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Hermes has changed a chat.
    fn done(&mut self, chat: ChatRef, action: Action, tag: Option<Tag>, cx: &mut Context<Self>) {
        let is_restored = action == Action::Restore;
        if action == Action::Delete {
            return self.deleted(&[chat.key], cx);
        }
        if let Action::Rename(name) = action {
            return self.renamed(&chat.key, &tags::join(&name, tag), cx);
        }
        if let Action::Pin(is_pinned) = action {
            for row in self.rows.iter_mut().chain(&mut self.hits).filter(|row| row.key == chat.key) {
                row.is_pinned = is_pinned;
            }
            self.find(cx);
            return self.update_soon(&chat.key.machine, cx);
        }
        if let Action::Move(project) = action {
            for row in self.rows.iter_mut().chain(&mut self.hits).filter(|row| row.key == chat.key) {
                row.location.project = Some(project.clone().unwrap_or_default());
            }
            self.find(cx);
            return self.update_soon(&chat.key.machine, cx);
        }
        self.retain(|row| row.key != chat.key);
        self.find(cx);
        if is_restored {
            self.gone.remove(&chat.key);
            cx.emit(SidebarEvent::Restored(chat.key.clone()));
            // An older chat isn't among the most recent ones.
            return self.load(&chat.key.machine, cx);
        }
        self.gone.insert(chat.key.clone(), Instant::now());
        self.load_archived(cx);
        cx.emit(SidebarEvent::Removed(chat.key));
    }

    /// Hermes has deleted these chats, so nothing of them stays here.
    pub fn deleted(&mut self, keys: &[ChatKey], cx: &mut Context<Self>) {
        self.retain(|row| !keys.contains(&row.key));
        self.find(cx);
        self.gone.extend(keys.iter().map(|key| (key.clone(), Instant::now())));
        self.load_archived(cx);
        Resends::retain(cx, |copy| !keys.contains(&copy.chat));
        for key in keys {
            cx.emit(SidebarEvent::Removed(key.clone()));
        }
    }

    /// The inbox has put these results into the archive, or brought them back. The user can have gone on with one, which is
    /// a chat of the list then. Its tab stays open.
    pub fn results_moved(&mut self, keys: &[ChatKey], is_archived: bool, cx: &mut Context<Self>) {
        self.retain(|row| !keys.contains(&row.key));
        self.find(cx);
        if is_archived {
            self.gone.extend(keys.iter().map(|key| (key.clone(), Instant::now())));
        } else {
            self.gone.retain(|key, _| !keys.contains(key));
            let machines = keys.iter().map(|key| &key.machine).collect::<HashSet<_>>();
            machines.into_iter().for_each(|id| self.load(id, cx));
        }
        self.load_archived(cx);
    }

    pub fn renamed(&mut self, key: &ChatKey, title: &str, cx: &mut Context<Self>) {
        let (title, tag) = tags::split(title);
        let archived = self.archived.iter_mut().flatten();
        let rows = self.rows.iter_mut().chain(archived).chain(&mut self.hits);
        for row in rows.filter(|row| row.key == *key) {
            row.title = title.to_owned().into();
            row.is_named = true;
            row.tag = tag;
            row.text = simplified(&format!("{title} {}", key.profile));
        }
        self.find(cx);
        cx.emit(SidebarEvent::Listed);
        self.update_soon(&key.machine, cx);
    }

    /// Says below the list what didn't work with a chat.
    pub fn tell_user(&mut self, text: String, cx: &mut Context<Self>) {
        self.notice = Some(Notice::Failed(text.into()));
        cx.notify();
    }

    /// The messages below the list.
    pub fn notice(&self, theme: Theme, cx: &mut Context<Self>) -> Option<Div> {
        let mut notices = self.export_notices(theme, cx);
        notices.extend(self.failure(theme, cx));
        (!notices.is_empty()).then(|| div().flex().flex_none().flex_col().children(notices))
    }

    fn failure(&self, theme: Theme, cx: &mut Context<Self>) -> Option<Div> {
        let button = |id: &'static str, label: &'static str| Button::new(id).small().label(label);
        let close = |label| {
            button("close-notice", label).outline().on_click(cx.listener(|this, _, _, cx| {
                this.notice = None;
                cx.notify();
            }))
        };
        let (text, buttons): (SharedString, _) = match self.notice.as_ref()? {
            Notice::Failed(text) => (text.clone(), vec![close("OK")]),
            Notice::NotRenamed(chat, name, text) => {
                let (chat, name) = (chat.clone(), name.clone());
                let again = button("rename-again", "Change the name").outline();
                let again = again.on_click(cx.listener(move |_, _, window, cx| {
                    ask_for_name(cx.weak_entity(), chat.clone(), name.clone(), window, cx);
                }));
                (text.clone(), vec![close("Cancel"), again])
            }
        };
        let text = div().line_clamp(4).text_ellipsis().text_color(theme.error).child(text);
        Some(notice_box(theme, text, buttons))
    }

    /// Marks the active chat.
    pub fn select(&mut self, key: Option<ChatKey>, cx: &mut Context<Self>) {
        if self.selected != key {
            // The user came back to its tile.
            if let Some(key) = &key {
                self.opened(key, cx);
            }
            self.selected = key;
            cx.notify();
        }
    }

    /// The width that the user chose, which decides what a row has space for.
    pub fn chosen_width(&self) -> Pixels {
        self.width
    }

    pub fn width(&self, window: &Window) -> Pixels {
        let rail = RAIL_WIDTH.to_pixels(window.rem_size());
        self.width.min(window.viewport_size().width - rail - CHAT_WIDTH).max(MIN_WIDTH)
    }

    /// Follows the pointer while the edge is held.
    pub fn resize(&mut self, event: &MouseMoveEvent, window: &Window, cx: &mut Context<Self>) {
        if !self.is_resizing {
            return;
        }
        if event.pressed_button == Some(MouseButton::Left) {
            // The sidebar starts at the right side of the rail.
            let start = RAIL_WIDTH.to_pixels(window.rem_size());
            self.width = (event.position.x - start).clamp(MIN_WIDTH, MAX_WIDTH);
        } else {
            // The button was released where we got no event.
            self.is_resizing = false;
        }
        cx.notify();
    }

    pub fn stop_resizing(&mut self, cx: &mut Context<Self>) {
        if self.is_resizing {
            self.is_resizing = false;
            store::save_sidebar_width(self.width.into());
            cx.notify();
        }
    }

    /// The right edge of what is in the sidebar's place, which is wider to grab than it looks.
    pub fn edge(&self, theme: Theme, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        div()
            .id("edge")
            .group("edge")
            .absolute()
            .top_0()
            .right_0()
            .h_full()
            .w(px(7.))
            .flex()
            .justify_end()
            .cursor_col_resize()
            .occlude()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    this.is_resizing = true;
                    cx.notify();
                }),
            )
            .child(
                div()
                    .id("line")
                    .h_full()
                    .w(px(if self.is_resizing { 2. } else { 1. }))
                    .bg(if self.is_resizing { theme.accent } else { theme.border })
                    .group_hover("edge", |style| style.w(px(2.)).bg(theme.accent)),
            )
    }

    fn header(&self, theme: Theme, cx: &mut Context<Self>) -> impl IntoElement {
        let is_archive = self.archived.is_some();
        let is_loading = match is_archive {
            true => !self.reading_archived.is_empty(),
            false => self.sources.iter().any(|source| source.is_loading),
        };
        let status = match (is_loading, self.is_searching, self.total) {
            (true, ..) => "Loading…".to_owned(),
            (false, true, count) => format!("{} of {count}", self.shown.len()),
            (false, false, 0) => String::new(),
            (false, false, count) => count.to_string(),
        };
        let button = |id, icon, tooltip| Button::new(id).ghost().small().icon(icon).tooltip(tooltip);
        div()
            .flex()
            .flex_none()
            .items_center()
            .gap_1()
            .pl_4()
            .pr_2()
            .h(BAR_HEIGHT)
            .child(div().font_weight(FontWeight::SEMIBOLD).child(if is_archive {
                "Archived"
            } else {
                "Chats"
            }))
            .child(div().flex_1().min_w_0().truncate().pl_1().text_xs().text_color(theme.muted).child(status))
            .children(self.profiles_button(theme, cx))
            .child(
                Button::new("archived")
                    .ghost()
                    .small()
                    .icon(archive_icon())
                    .selected(is_archive)
                    .tooltip(if is_archive { "Back to all chats" } else { "Archived chats" })
                    .on_click(cx.listener(|this, _, _, cx| this.toggle_archived(cx))),
            )
            .child(
                button("refresh", IconName::RefreshCw, "Refresh")
                    .on_click(cx.listener(|this, _, _, cx| this.refresh(cx))),
            )
            .child(self.new_chat_button(cx))
    }

    /// A button that opens a list of profiles, where a click starts a new chat. A terminal is for now and then, so it is
    /// below them.
    fn new_chat_button(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let choices = self.choices();
        let this = cx.weak_entity();
        let button = Button::new("new-chat").ghost().small().icon(IconName::Plus).tooltip("New chat");
        button.disabled(choices.is_empty()).dropdown_menu(move |menu, _, _| {
            let mut menu = menu.min_w(px(180.)).max_h(px(420.)).scrollable(true);
            for (machine, machine_name, profiles) in &choices {
                menu = menu.label(match choices.len() {
                    1 => "New chat with".into(),
                    _ => machine_name.clone(),
                });
                for profile in profiles {
                    let item = profile_item(profile.clone());
                    let this = this.clone();
                    let (machine, profile) = (machine.clone(), profile.clone());
                    menu = menu.item(item.on_click(move |_, _, cx| {
                        let event = SidebarEvent::New(machine.clone(), profile.clone(), None);
                        this.update(cx, |_, cx| cx.emit(event)).ok();
                    }));
                }
            }
            let is_one = matches!(&choices[..], [(_, _, profiles)] if profiles.len() == 1);
            let this = this.clone();
            menu.separator().item(terminal_item(is_one).on_click(move |_, _, cx| {
                this.update(cx, |_, cx| cx.emit(SidebarEvent::Terminal)).ok();
            }))
        })
    }

    fn origin_widths(&self, window: &Window) -> OriginWidths {
        let shown = self.sources.iter().filter(|source| self.origins.iter().any(|(id, _)| *id == source.id));
        let machines = self.has_machines().then(|| shown.map(|source| &source.name));
        OriginWidths::new(machines, self.origins.iter().map(|(_, profile)| profile), self.width, window)
    }

    /// Whether a row shows the dot for something new. Where Hermes works or waits, another sign is there. A
    /// command in the background can run forever, and must not hide it.
    pub fn has_dot(status: Status, is_missed: bool) -> bool {
        is_missed && status <= Status::Running
    }

    /// What the row shows before the title.
    pub fn mark(status: Status, is_missed: bool, theme: Theme) -> BesideText {
        let mark = icon_slot();
        if Self::has_dot(status, is_missed) {
            return mark.child(status_dot(theme.success));
        }
        match status {
            Status::Working => mark.child(loader(12., theme.accent)),
            Status::Waiting => mark.child(Icon::new(IconName::Bell).xsmall().text_color(theme.warning)),
            Status::Running => mark.child(terminal_icon().xsmall().text_color(theme.accent)),
            Status::Idle => mark,
        }
    }

    /// The line above the chats that have the search in their messages.
    fn hits_title(&self, theme: Theme) -> Div {
        // It is closer to what is below.
        let title = div().h(ROW_HEIGHT).w_full().px_4().pt_2().flex().items_center().gap_2();
        let title = title.text_xs().text_color(theme.muted);
        match &self.searching {
            Some(Err(error)) => {
                let text = format!("Couldn't search in the messages. {error}");
                let short = div().id("search-error").min_w_0().truncate().child(text.clone());
                title.text_color(theme.error).child(short.tooltip(title_tooltip(text.into())))
            }
            Some(Ok(_)) => title.child("In messages").child(loader(12., theme.accent)),
            None => title.child("In messages"),
        }
    }

    fn row(
        &self,
        index: usize,
        row: &Row,
        widths: OriginWidths,
        now: f64,
        theme: Theme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let is_archive = self.archived.is_some();
        let source = self.sources.iter().find(|source| source.id == row.key.machine);
        let status = source.map_or(Status::Idle, |source| source.status(row));
        let is_missed = !is_archive && self.is_missed(row);
        // Hermes' lists don't say it, so it is only known for the chats that this app follows.
        let stopped = source.and_then(|source| source.followed.get(&row.key)?.1);
        let stopped = Resends::of(&row.key, cx).and_then(|copy| copy.mark()).or(stopped);
        let mark = match stopped {
            Some(_) if Self::has_dot(status, is_missed) => icon_slot().child(status_dot(theme.warning)),
            _ => Self::mark(status, is_missed, theme),
        };
        let is_selected = self.selected.as_ref() == Some(&row.key);
        let is_narrow = origin::is_narrow(self.width, cx);
        let tag = self.tag(row).map(|tag| {
            let color = theme.tag(tag.hue());
            match is_narrow {
                true => beside_text().child(status_dot(color)).into_any_element(),
                false => div()
                    .flex_none()
                    .px_1p5()
                    .rounded_sm()
                    .line_height(rems(1.25))
                    .text_xs()
                    .text_color(color)
                    .bg(color.opacity(0.15))
                    .child(tag.name())
                    .into_any_element(),
            }
        });
        let machine = source.filter(|_| self.has_machines()).map(|source| source.name.clone());
        let tooltip = origin::full_title(&row.title, machine.as_ref(), &row.key.profile, is_narrow);
        let origin = widths.draw(machine, &row.key.profile, row.hue, is_narrow, theme);
        let dragged = Dragged::Chat(row.chat());
        let title = row.title.clone();
        let chat = row.chat();
        let snippet = row.snippet.as_ref().map(|snippet| {
            let hit = HighlightStyle {
                color: Some(theme.text),
                background_color: Some(theme.hit()),
                ..HighlightStyle::default()
            };
            let hits = snippet.hits.iter().map(|range| (range.clone(), hit));
            let text = StyledText::new(snippet.text.clone()).with_highlights(hits);
            div().truncate().text_xs().line_height(rems(0.9375)).text_color(theme.muted).child(text)
        });
        let title_line = div().truncate().child(row.title.clone());
        let title_line = if snippet.is_some() { title_line.line_height(rems(1.0625)) } else { title_line };
        let is_leaving = self.leaving.contains(&row.key);
        let this = cx.weak_entity();
        let item = div()
            .id(index)
            .h(ROW_HEIGHT)
            .w_full()
            .px_2()
            .cursor_pointer()
            .on_hover(cx.listener({
                let key = row.key.clone();
                move |this, is_hovered: &bool, _, cx| this.hover(is_hovered.then(|| key.clone()), cx)
            }))
            .on_click(cx.listener({
                let chat = chat.clone();
                move |_, _, _, cx| cx.emit(SidebarEvent::Open(chat.clone()))
            }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener({
                    let key = row.key.clone();
                    move |this, _, _, cx| {
                        this.menu = Some(key.clone());
                        cx.notify();
                    }
                }),
            )
            .on_drag(dragged, move |_, _, _, cx| {
                let title = title.clone();
                cx.new(|_| DragLabel(title))
            });
        item.child(
            div()
                // Without an id, GPUI doesn't draw again when the pointer enters or leaves.
                .id("row")
                .size_full()
                .px_2()
                .rounded_md()
                .when(is_leaving, |row| row.opacity(0.4))
                .map(|row| match is_selected {
                    true => row.bg(theme.accent.opacity(0.14)),
                    false => row.hover(|style| style.bg(theme.hover)),
                })
                .child(
                    div()
                        // The tooltip belongs to the chat, and must go when another one moves here.
                        .id(gpui::ElementId::Name(row.key.id.text()))
                        .when(self.menu.as_ref() != Some(&row.key), |it| it.tooltip(title_tooltip(tooltip)))
                        .size_full()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(mark)
                        .child(origin)
                        .child(div().flex_1().min_w_0().child(title_line).children(snippet))
                        .children(tag)
                        .child(
                            // One width for all times, so that the tags line up.
                            div().flex().flex_none().justify_end().min_w(rems(1.875)).text_xs().map(|end| {
                                match status {
                                    Status::Working => end.text_color(theme.accent).child("Working"),
                                    Status::Waiting => end.text_color(theme.warning).child("Waiting"),
                                    Status::Running => end.text_color(theme.accent).child("Running"),
                                    Status::Idle if let Some(stopped) = stopped => {
                                        end.text_color(theme.warning).child(stopped)
                                    }
                                    Status::Idle => end
                                        .text_color(theme.muted)
                                        .children(row.updated_at.map(|then| ago(then, now))),
                                }
                            }),
                        ),
                ),
        )
        .context_menu(move |menu, window, cx| {
            let menu = add_read_item(menu, &this, &chat, cx);
            add_chat_menu(menu, &this, &chat, status, window, cx)
        })
    }
}

impl EventEmitter<SidebarEvent> for Sidebar {}

impl Render for Sidebar {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::of(cx);
        let width = self.width(window);
        let count = self.shown.len();
        let hits = self.new_hits();
        let widths = self.origin_widths(window);
        let has_title = self.searching.is_some() || !hits.is_empty();
        let nothing = match (count, &self.archived) {
            _ if count > 0 || has_title => None,
            _ if self.is_searching && self.hides_profiles() => Some("No chat found in the profiles shown"),
            _ if self.is_searching => Some("No chat found"),
            (_, Some(_)) if self.reading_archived.is_empty() => Some("No archived chats"),
            _ => None,
        };
        let nothing = nothing.map(|text| div().flex_none().px_4().py_2().text_color(theme.muted).child(text));
        let rows = uniform_list(
            "chats",
            count + usize::from(has_title) + hits.len(),
            cx.processor(move |this, range: Range<usize>, _, cx| {
                let now = now();
                let item = |index: usize| -> AnyElement {
                    let row = match index.checked_sub(count) {
                        None => this.shown.get(index).and_then(|index| this.listed().get(*index)),
                        Some(0) => return this.hits_title(theme).into_any_element(),
                        Some(place) => hits.get(place - 1).and_then(|index| this.hits.get(*index)),
                    };
                    row.map_or_else(
                        || div().into_any_element(),
                        |row| this.row(index, row, widths, now, theme, cx).into_any_element(),
                    )
                };
                range.map(item).collect::<Vec<_>>()
            }),
        );
        div()
            .relative()
            .flex()
            .flex_none()
            .flex_col()
            .h_full()
            .w(width)
            .bg(theme.panel)
            .child(self.header(theme, cx))
            .child(
                div().flex_none().px_2().pb_2().child(
                    Input::new(&self.search)
                        .small()
                        .cleanable(true)
                        .prefix(Icon::new(IconName::Search).small().text_color(theme.muted)),
                ),
            )
            .children(self.sources.iter().filter_map(|source| {
                let error = source.error.as_ref()?;
                let error = match self.sources.len() {
                    1 => error.clone(),
                    _ => format!("{}: {error}", source.name).into(),
                };
                Some(div().flex_none().px_4().pb_2().text_xs().text_color(theme.error).child(error))
            }))
            .children(self.above(widths, window, theme, cx))
            .children(nothing)
            .child(rows.track_scroll(&self.scroll).flex_1().min_h_0().pb_2())
            .children(self.notice(theme, cx))
    }
}

/// A profile in a menu, which asks for its color each time, since the colors can change while it is open.
fn profile_item(profile: ProfileId) -> PopupMenuItem {
    PopupMenuItem::element(move |_, cx| profile_line(&profile, cx))
}

/// The name of a profile after its dot, for where the user chooses one.
pub fn profile_line(profile: &ProfileId, cx: &App) -> Div {
    let dot = profile_dot(Theme::of(cx).tag(profile_hue(profile)));
    let name = div().min_w_0().truncate().child(profile.text());
    div().flex().items_center().gap_2().child(beside_text().child(dot)).child(name)
}

/// Opens a terminal. If there `is_one` place for it, it does so without a question.
fn terminal_item(is_one: bool) -> PopupMenuItem {
    PopupMenuItem::element(move |_, cx| {
        let sign = terminal_icon().xsmall().flex_none().text_color(Theme::of(cx).muted);
        // As wide as the dot of a profile, so that the texts line up.
        let sign = beside_text().child(div().w(rems(0.5)).flex().justify_center().child(sign));
        let label = if is_one { "Open a terminal" } else { "Open a terminal…" };
        div().flex().items_center().gap_2().child(sign).child(label)
    })
}

fn ask_for_name(
    sidebar: WeakEntity<Sidebar>,
    chat: ChatRef,
    old: SharedString,
    window: &mut Window,
    cx: &mut App,
) {
    ask::name("Rename chat", old, "Rename", window, cx, move |name, cx| {
        if *name != *chat.title {
            sidebar.update(cx, |this, cx| this.change(chat.clone(), Action::Rename(name), cx)).ok();
        }
    });
}

/// The most recent first. Rows with the same time keep the order of the gateway.
fn sort(rows: &mut [Row]) {
    rows.sort_by(|a, b| b.updated_at.unwrap_or(0.).total_cmp(&a.updated_at.unwrap_or(0.)));
}

/// A box below the list, with its buttons at the end.
pub fn notice_box(theme: Theme, text: impl IntoElement, buttons: Vec<Button>) -> Div {
    div()
        .flex()
        .flex_none()
        .flex_col()
        .gap_2()
        .px_4()
        .py_3()
        .border_t_1()
        .border_color(theme.border)
        .text_xs()
        .child(text)
        .child(div().flex().justify_end().gap_2().children(buttons))
}

/// Why the gateway refuses to change a chat.
pub fn reason(refusal: &str) -> String {
    match refusal {
        HAS_NEWS => "It has something new.".into(),
        "session_busy" => "Hermes works in it. Stop it first.".into(),
        "revision_conflict" | "stale_generation" => "It just changed. Look at it, and then try again.".into(),
        "invalid_project" => "Hermes doesn't have this project any more.".into(),
        "permission_denied" => "Another login owns it.".into(),
        "not_found" | "Not Found" => "Hermes can't find it, or is too old for this.".into(),
        other if other.starts_with("Title too long") => {
            "A name can have 100 characters at most, with its tag.".into()
        }
        other if other.contains("is already in use") => "Another chat has this name.".into(),
        other => format!("Hermes says: {other}"),
    }
}

/// Text without case and accents, so that "asuncion" finds "Asunción".
fn simplified(text: &str) -> String {
    text.nfd().filter(|it| !is_combining_mark(*it)).flat_map(char::to_lowercase).collect()
}

/// The last change in the first list of a machine, if it has the chats of all profiles.
fn newest(list: &ChatList) -> Option<f64> {
    let times = list.chats.iter().filter_map(Chat::updated_at);
    list.failed_profiles.is_empty().then(|| times.fold(0., f64::max))
}

#[cfg(test)]
mod tests {
    use super::{Action, ChatList, ChatRef, Notice, Sidebar, Status, newest, reason, simplified};

    #[test]
    fn a_first_list_with_gaps_does_not_say_what_is_old() {
        let chat = serde_json::from_str(r#"{"id":"1","last_active":20.5}"#).unwrap();
        let mut list = ChatList { chats: vec![chat], failed_profiles: Vec::new() };
        assert_eq!(newest(&list), Some(20.5));
        list.failed_profiles.push("work".into());
        assert_eq!(newest(&list), None);
        assert_eq!(newest(&ChatList::default()), Some(0.));
    }

    #[test]
    fn a_command_in_the_background_does_not_hide_what_is_new() {
        let all = [Status::Idle, Status::Running, Status::Working, Status::Waiting];
        assert_eq!(all.map(|status| Sidebar::has_dot(status, true)), [true, true, false, false]);
        assert!(!all.iter().any(|status| Sidebar::has_dot(*status, false)));
    }

    #[test]
    fn a_name_that_a_chat_did_not_get_can_be_used_again() {
        let chat = r#"{"key":{"machine":"m","profile":"p","id":"c"},"title":"Roof"}"#;
        let chat: ChatRef = serde_json::from_str(chat).unwrap();
        let Notice::NotRenamed(of, name, text) =
            Notice::of(chat.clone(), Action::Rename("Tour".into()), "Why.")
        else {
            panic!("the name is lost");
        };
        assert_eq!((of, &*name, &*text), (chat.clone(), "Tour", "Couldn't rename “Roof”. Why."));
        let moved = Notice::of(chat, Action::Move(None), "Why.");
        assert!(matches!(moved, Notice::Failed(text) if *text == *"Couldn't move “Roof”. Why."));
    }

    #[test]
    fn says_why_a_name_is_refused() {
        let used = "Title 'A' is already in use by session 20261222_100000_abc0";
        assert_eq!(reason(used), "Another chat has this name.");
        assert!(reason("Title too long (101 chars, max 100)").contains("100 characters"));
    }

    #[test]
    fn search_ignores_case_and_accents() {
        assert_eq!(simplified("Déjà ASUNCIÓN 日本"), "deja asuncion 日本");
    }
}
