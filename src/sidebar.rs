//! The list of chats.

use crate::{
    ago::{ago, now},
    api::{Chat, Session},
    chat::{ChatKey, ChatRef, Status},
    config::Machine,
    seen::{Reading, Seen},
    store,
    tags::{self, Tag},
    theme::{Theme, loader, profile_hue, title_tooltip},
    tiles::{DragLabel, Dragged},
};
use gpui::{
    App, ClickEvent, Context, Div, Entity, EventEmitter, FontWeight, MouseButton, MouseMoveEvent, Pixels,
    ScrollStrategy, SharedString, Task, UniformListScrollHandle, WeakEntity, Window, div, prelude::*, px,
    uniform_list,
};
use gpui_kit::component::{
    Disableable, Icon, IconName, Sizable, WindowExt,
    button::{Button, ButtonVariant, ButtonVariants},
    input::{Input, InputEvent, InputState},
    menu::{ContextMenuExt, DropdownMenu, PopupMenuItem},
};
use std::{
    collections::{HashMap, HashSet},
    ops::Range,
    time::{Duration, Instant},
};
use unicode_normalization::{UnicodeNormalization, char::is_combining_mark};

const DEFAULT_WIDTH: Pixels = px(380.);
const MIN_WIDTH: Pixels = px(220.);
const MAX_WIDTH: Pixels = px(800.);
const ROW_HEIGHT: Pixels = px(36.);

/// The room that the chat keeps in a narrow window.
const CHAT_WIDTH: Pixels = px(340.);

/// Chats that change at nearly the same time cause one update of the list.
const UPDATE_DELAY: Duration = Duration::from_secs(1);

/// How long the pointer rests on a chat before its messages are read ahead.
const HOVER_DELAY: Duration = Duration::from_millis(60);

/// When the tags are read after a chat changed. The plugin that sets them asks a model first.
const TAG_DELAYS: [Duration; 2] = [Duration::from_secs(6), Duration::from_secs(14)];

/// In a narrower list, a tag is only a dot, to leave room for the title.
const TAG_WIDTH: Pixels = px(330.);

/// How often the times of the last updates are drawn again, and the tags are read.
const TICK: Duration = Duration::from_secs(30);

/// How long an archived chat can be taken back.
const UNDO_TIME: Duration = Duration::from_secs(10);

/// Lists that were on their way when a chat was removed may still have it.
const GONE_TIME: Duration = Duration::from_secs(30);

/// What Hermes does in the chats of one profile, by their ids.
pub type Statuses = HashMap<String, Status>;

pub enum SidebarEvent {
    /// The chats of the list, or their titles, may have changed.
    Listed,
    /// The user chose a chat, or the profile for a new one.
    Open {
        chat: ChatRef,
        in_new_tab: bool,
    },
    /// The pointer rests on a chat, which the user may open next.
    Hovered(ChatKey),
    /// The chat was archived or deleted.
    Removed(ChatKey),
    OpenSettings,
    /// The user wants everything to be tried again now.
    Refresh,
}

/// What the user does with a chat.
#[derive(Clone, Copy, PartialEq)]
enum Removal {
    Archive,
    /// Takes an archived chat back.
    Restore,
    Delete,
}

/// What is said below the list.
enum Notice {
    Archived(ChatRef),
    Failed(SharedString),
}

/// The part of the list that comes from one machine.
struct Source {
    id: SharedString,
    name: SharedString,
    session: Option<Session>,
    profiles: Vec<SharedString>,
    /// What went wrong with the last load.
    error: Option<SharedString>,
    is_loading: bool,
    /// An update of the most recent chats is on its way.
    is_updating: bool,
    /// What Hermes last said about its chats, by their profile.
    statuses: HashMap<SharedString, Statuses>,
    /// The same for the chats that this app follows, which is always up to date.
    followed: HashMap<ChatKey, Status>,
    /// The tags of its chats, by their ids.
    tags: HashMap<String, Tag>,
    /// The profile that is asked for them, once one is found that has the plugin.
    tagger: Option<Option<SharedString>>,
    tagging: Task<()>,
}

impl Source {
    /// The tag in the title is newer if both have one, since the user may have just typed it.
    fn tag(&self, row: &Row) -> Option<Tag> {
        let mut ids = std::iter::once(row.key.id.as_str()).chain(row.other_ids.iter().map(String::as_str));
        row.tag.or_else(|| ids.find_map(|id| self.tags.get(id)).copied())
    }

    fn status(&self, row: &Row) -> Status {
        if let Some(status) = self.followed.get(&row.key) {
            return *status;
        }
        let Some(statuses) = self.statuses.get(&row.key.profile) else { return Status::Idle };
        let ids = std::iter::once(row.key.id.as_str()).chain(row.other_ids.iter().map(String::as_str));
        ids.filter_map(|id| statuses.get(id)).copied().find(|it| *it != Status::Idle).unwrap_or(Status::Idle)
    }
}

/// A chat as it is drawn, so that scrolling makes no strings.
struct Row {
    key: ChatKey,
    /// Without its tag.
    title: SharedString,
    tag: Option<Tag>,
    /// What a search looks in.
    text: String,
    hue: f32,
    updated_at: Option<f64>,
    reading: Reading,
    other_ids: Box<[String]>,
}

impl Row {
    fn new(machine: &SharedString, chat: &Chat) -> Self {
        let profile = chat.profile().to_owned().into();
        let title = chat.title();
        let (title, tag) = tags::split(&title);
        Self {
            key: ChatKey { machine: machine.clone(), profile, id: chat.id.clone().into() },
            title: title.to_owned().into(),
            tag,
            text: simplified(&format!("{title} {}", chat.profile())),
            hue: profile_hue(chat.profile()),
            updated_at: chat.updated_at(),
            reading: chat.reading(),
            other_ids: chat.other_ids().cloned().collect(),
        }
    }
}

pub struct Sidebar {
    sources: Vec<Source>,
    /// The chats of all machines, the most recent first.
    rows: Vec<Row>,
    search: Entity<InputState>,
    /// The indices of the rows that the search finds, unless there is no search.
    found: Option<Vec<usize>>,
    scroll: UniformListScrollHandle,
    selected: Option<ChatKey>,
    /// The chats that the user sees now.
    in_view: Vec<ChatKey>,
    seen: Seen,
    width: Pixels,
    is_resizing: bool,
    hovering: Task<()>,
    /// The chat whose menu was opened last. Its tooltip would cover the menu.
    menu: Option<ChatKey>,
    notice: Option<Notice>,
    /// Ends the time to take an archived chat back.
    forgetting: Task<()>,
    /// Chats that Hermes archives or deletes now.
    leaving: HashSet<ChatKey>,
    /// Chats that are archived or deleted, and since when.
    gone: HashMap<ChatKey, Instant>,
}

impl Sidebar {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("Search chats"));
        cx.subscribe(&search, |this, _, event, cx| {
            if let InputEvent::Change = event {
                this.scroll.scroll_to_item(0, ScrollStrategy::Top);
                this.find(cx);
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
            search,
            found: None,
            scroll: UniformListScrollHandle::new(),
            selected: None,
            in_view: Vec::new(),
            seen: store::seen().unwrap_or_default(),
            width: store::sidebar_width().map_or(DEFAULT_WIDTH, px).clamp(MIN_WIDTH, MAX_WIDTH),
            is_resizing: false,
            hovering: Task::ready(()),
            menu: None,
            notice: None,
            forgetting: Task::ready(()),
            leaving: HashSet::new(),
            gone: HashMap::new(),
        }
    }

    /// Adds a machine, or takes over its new name. Its chats come when there is a session.
    pub fn set_machine(&mut self, machine: &Machine, cx: &mut Context<Self>) {
        if self.seen.add_machine(&machine.id, now()) {
            store::save_seen(self.seen.clone());
        }
        match self.source(&machine.id) {
            Some(source) => source.name = machine.name.clone(),
            None => self.sources.push(Source {
                id: machine.id.clone(),
                name: machine.name.clone(),
                session: None,
                profiles: Vec::new(),
                error: None,
                is_loading: false,
                is_updating: false,
                statuses: HashMap::new(),
                followed: HashMap::new(),
                tags: HashMap::new(),
                tagger: None,
                tagging: Task::ready(()),
            }),
        }
        cx.notify();
    }

    pub fn remove_machine(&mut self, id: &SharedString, cx: &mut Context<Self>) {
        self.sources.retain(|source| source.id != *id);
        self.rows.retain(|row| row.key.machine != *id);
        self.seen.remove_machine(id);
        store::save_seen(self.seen.clone());
        self.find(cx);
    }

    pub fn set_session(&mut self, id: &SharedString, session: Session, cx: &mut Context<Self>) {
        if let Some(source) = self.source(id) {
            source.session = Some(session);
            source.is_loading = false;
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
        cx.emit(SidebarEvent::Refresh);
    }

    /// Reads all chats and profiles of a machine.
    fn load(&mut self, id: &SharedString, cx: &mut Context<Self>) {
        let Some(source) = self.source(id).filter(|source| !source.is_loading) else { return };
        let Some(session) = source.session.clone() else { return };
        source.is_loading = true;
        cx.notify();
        session.retry();
        let id = id.clone();
        cx.spawn(async move |this, cx| {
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
                        this.rows.retain(|row| row.key.machine != id);
                        this.merge(list.chats.iter().map(|chat| Row::new(&id, chat)).collect(), cx);
                    }
                    Err(error) => source.error = Some(error.to_string().into()),
                }
                cx.notify();
            })
            .ok();
            let profiles = profiles.await;
            this.update(cx, |this, cx| {
                // After a failure, the profiles that have chats can still be chosen.
                if let Ok(profiles) = profiles
                    && let Some(source) = this.source(&id)
                {
                    source.profiles = profiles.into_iter().map(SharedString::from).collect();
                    cx.notify();
                }
                this.read_tags(&id, true, cx).detach();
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
                    if let Some(tags) = session.run(|client| client.tags(tagger.as_deref())).ok()? {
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
            this.update(cx, |this, _| {
                // What changes from here on needs another update.
                if let Some(source) = this.source(&id) {
                    source.is_updating = false;
                }
            })
            .ok();
            let recent =
                cx.background_spawn(async move { session.run(|client| client.recent_chats()) }).await;
            this.update(cx, |this, cx| {
                // A failure leaves the list as it is, and the chat says when the connection is lost.
                if let Ok(recent) = recent
                    && this.source(&id).is_some()
                {
                    this.merge(recent.iter().map(|chat| Row::new(&id, chat)).collect(), cx);
                }
            })
            .ok();
        })
        .detach();
    }

    /// Adds chats, which replace their older versions.
    fn merge(&mut self, mut new: Vec<Row>, cx: &mut Context<Self>) {
        self.gone.retain(|_, since| since.elapsed() < GONE_TIME);
        new.retain(|row| !self.gone.contains_key(&row.key));
        let known: HashSet<_> = new.iter().map(|row| row.key.clone()).collect();
        self.rows.retain(|row| !known.contains(&row.key));
        self.rows.splice(0..0, new);
        // What happens in front of the user is no news later.
        self.mark_seen(self.in_view.clone());
        // Rows with the same time keep the order of the gateway.
        self.rows.sort_by(|a, b| b.updated_at.unwrap_or(0.).total_cmp(&a.updated_at.unwrap_or(0.)));
        self.find(cx);
        cx.emit(SidebarEvent::Listed);
    }

    /// Finds the chats that have all words of the search in their title, profile, or machine. A word like
    /// "#waiting" finds the chats with that tag.
    fn find(&mut self, cx: &mut Context<Self>) {
        let search = simplified(&self.search.read(cx).value());
        let words: Vec<_> = search.split_whitespace().collect();
        let machines: Vec<_> = self.sources.iter().map(|it| (&it.id, simplified(&it.name))).collect();
        let is_found = |row: &Row| {
            // With one machine, its name is not shown, so it would only confuse.
            let machine = machines.iter().find(|(id, _)| machines.len() > 1 && **id == row.key.machine);
            let machine = machine.map_or("", |(_, name)| name);
            let tag = self.tag(row).map_or("", Tag::label);
            let has_tag = |word: &str| word.starts_with('#') && tag.starts_with(word);
            words.iter().all(|word| row.text.contains(word) || machine.contains(word) || has_tag(word))
        };
        self.found = (!words.is_empty())
            .then(|| (0..self.rows.len()).filter(|index| is_found(&self.rows[*index])).collect());
        cx.notify();
    }

    fn tag(&self, row: &Row) -> Option<Tag> {
        self.sources.iter().find(|source| source.id == row.key.machine)?.tag(row)
    }

    /// Remembers that the user saw all there is in these chats.
    fn mark_seen(&mut self, keys: Vec<ChatKey>) {
        let keys: Vec<_> = keys.into_iter().filter(|key| !key.is_new()).collect();
        if keys.is_empty() {
            return;
        }
        let mut has_changed = false;
        for row in self.rows.iter().filter(|row| keys.contains(&row.key)) {
            let updated_at = row.updated_at.unwrap_or(0.);
            if self.seen.is_missed(&row.key, updated_at, row.reading) {
                self.seen.mark(&row.key, updated_at.max(now()));
                has_changed = true;
            }
        }
        if has_changed {
            store::save_seen(self.seen.clone());
        }
    }

    /// Takes over which chats the user sees now.
    pub fn set_in_view(&mut self, keys: Vec<ChatKey>, cx: &mut Context<Self>) {
        if self.in_view == keys {
            return;
        }
        // The list can be a little behind, so a chat that the user leaves counts as seen up to now.
        let left = std::mem::replace(&mut self.in_view, keys);
        for key in left.iter().chain(&self.in_view) {
            self.seen.mark(key, now());
        }
        store::save_seen(self.seen.clone());
        self.mark_seen(self.in_view.clone());
        cx.notify();
    }

    /// The profiles whose chats Hermes can be asked about.
    pub fn profiles(&self, machine: &SharedString) -> Vec<SharedString> {
        self.sources.iter().find(|it| it.id == *machine).map_or(Vec::new(), |it| self.profiles_of(it))
    }

    fn profiles_of(&self, source: &Source) -> Vec<SharedString> {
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
        new: Vec<(SharedString, Statuses)>,
        cx: &mut Context<Self>,
    ) {
        let Some(source) = self.source(machine) else { return };
        let mut has_changed = false;
        for (profile, statuses) in new {
            has_changed |= source.statuses.get(&profile) != Some(&statuses);
            source.statuses.insert(profile, statuses);
        }
        if has_changed {
            cx.notify();
        }
    }

    pub fn set_followed(
        &mut self,
        machine: &SharedString,
        followed: HashMap<ChatKey, Status>,
        cx: &mut Context<Self>,
    ) {
        if let Some(source) = self.source(machine).filter(|source| source.followed != followed) {
            source.followed = followed;
            cx.notify();
        }
    }

    /// Forgets what Hermes does, since nobody says when it ends.
    pub fn clear_statuses(&mut self, machine: &SharedString, cx: &mut Context<Self>) {
        if let Some(source) = self.source(machine) {
            source.statuses.clear();
            source.followed.clear();
            cx.notify();
        }
    }

    /// Whether Hermes works in any chat of a machine.
    pub fn is_busy(&self, machine: &SharedString) -> bool {
        self.sources.iter().filter(|source| source.id == *machine).any(|source| {
            let mut all = source.statuses.values().flat_map(HashMap::values).chain(source.followed.values());
            all.any(|status| *status != Status::Idle)
        })
    }

    /// The machines and the profiles that a new chat can have.
    fn choices(&self) -> Vec<(SharedString, SharedString, Vec<SharedString>)> {
        let choices = self.sources.iter().map(|it| (it.id.clone(), it.name.clone(), self.profiles_of(it)));
        choices.filter(|(_, _, profiles)| !profiles.is_empty()).collect()
    }

    /// The chats of a machine that changed last.
    pub fn recent(&self, machine: &SharedString, count: usize) -> Vec<ChatKey> {
        let keys = self.rows.iter().map(|row| &row.key).filter(|key| key.machine == *machine);
        keys.take(count).cloned().collect()
    }

    pub fn updated_at(&self, key: &ChatKey) -> Option<f64> {
        self.rows.iter().find(|row| row.key == *key)?.updated_at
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
        self.rows.iter().find(|row| row.key == *key).map(|row| row.title.clone())
    }

    pub fn is_resizing(&self) -> bool {
        self.is_resizing
    }

    fn open(&mut self, index: usize, in_new_tab: bool, cx: &mut Context<Self>) {
        let Some(row) = self.rows.get(index) else { return };
        let chat = ChatRef { key: row.key.clone(), title: row.title.clone() };
        cx.emit(SidebarEvent::Open { chat, in_new_tab });
    }

    /// Asks Hermes to archive or delete a chat, or to take it back.
    fn remove(&mut self, chat: ChatRef, removal: Removal, cx: &mut Context<Self>) {
        self.notice = None;
        cx.notify();
        let Some(session) = self.source(&chat.key.machine).and_then(|source| source.session.clone()) else {
            return;
        };
        if !self.leaving.insert(chat.key.clone()) {
            return;
        }
        cx.spawn(async move |this, cx| {
            let key = chat.key.clone();
            let request = cx.background_spawn(async move {
                session.run(|client| match removal {
                    Removal::Archive => client.archive(&key.profile, &key.id, true),
                    Removal::Restore => client.archive(&key.profile, &key.id, false),
                    Removal::Delete => client.delete(&key.profile, &key.id),
                })
            });
            let result = request.await;
            this.update(cx, |this, cx| {
                this.leaving.remove(&chat.key);
                let problem = match result {
                    Ok(Ok(())) => return this.removed(chat, removal, cx),
                    Ok(Err(refusal)) => reason(&refusal),
                    Err(error) => error.to_string(),
                };
                let what = match removal {
                    Removal::Archive => "archive",
                    Removal::Restore => "take back",
                    Removal::Delete => "delete",
                };
                let text = format!("Couldn't {what} “{}”. {problem}", chat.title);
                this.notice = Some(Notice::Failed(text.into()));
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn removed(&mut self, chat: ChatRef, removal: Removal, cx: &mut Context<Self>) {
        if removal == Removal::Restore {
            self.gone.remove(&chat.key);
            // An older chat isn't among the most recent ones.
            return self.load(&chat.key.machine, cx);
        }
        self.gone.insert(chat.key.clone(), Instant::now());
        self.rows.retain(|row| row.key != chat.key);
        self.find(cx);
        cx.emit(SidebarEvent::Removed(chat.key.clone()));
        if removal == Removal::Archive {
            self.notice = Some(Notice::Archived(chat));
            self.forgetting = cx.spawn(async move |this, cx| {
                cx.background_executor().timer(UNDO_TIME).await;
                this.update(cx, |this, cx| {
                    if let Some(Notice::Archived(_)) = this.notice {
                        this.notice = None;
                        cx.notify();
                    }
                })
                .ok();
            });
        }
    }

    /// The question or the message below the list.
    fn notice(&self, theme: Theme, cx: &mut Context<Self>) -> Option<Div> {
        let button = |id: &'static str, label: &'static str| Button::new(id).small().label(label);
        let close = |label| {
            button("close-notice", label).outline().on_click(cx.listener(|this, _, _, cx| {
                this.notice = None;
                cx.notify();
            }))
        };
        let act = |id, label, chat: &ChatRef, removal| {
            let chat = chat.clone();
            button(id, label)
                .on_click(cx.listener(move |this, _, _, cx| this.remove(chat.clone(), removal, cx)))
        };
        let (text, buttons): (SharedString, _) = match self.notice.as_ref()? {
            Notice::Archived(chat) => (
                format!("Archived “{}”", chat.title).into(),
                vec![act("undo", "Undo", chat, Removal::Restore).outline()],
            ),
            Notice::Failed(text) => (text.clone(), vec![close("OK")]),
        };
        let is_failure = matches!(self.notice, Some(Notice::Failed(_)));
        Some(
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
                .child(
                    div()
                        .line_clamp(4)
                        .text_ellipsis()
                        .when(is_failure, |text| text.text_color(theme.error))
                        .child(text),
                )
                .child(div().flex().justify_end().gap_2().children(buttons)),
        )
    }

    /// Marks the active chat.
    pub fn select(&mut self, key: Option<ChatKey>, cx: &mut Context<Self>) {
        if self.selected != key {
            self.selected = key;
            cx.notify();
        }
    }

    pub fn width(&self, window: &Window) -> Pixels {
        self.width.min(window.viewport_size().width - CHAT_WIDTH).max(MIN_WIDTH)
    }

    /// Follows the pointer while the edge is held.
    pub fn resize(&mut self, event: &MouseMoveEvent, cx: &mut Context<Self>) {
        if !self.is_resizing {
            return;
        }
        if event.pressed_button == Some(MouseButton::Left) {
            // The sidebar starts at the window's left side.
            self.width = event.position.x.clamp(MIN_WIDTH, MAX_WIDTH);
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

    /// The sidebar's right edge, which is wider to grab than it looks.
    fn edge(&self, theme: Theme, cx: &mut Context<Self>) -> impl IntoElement {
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
        let is_loading = self.sources.iter().any(|source| source.is_loading);
        let status = match (is_loading, &self.found, self.rows.len()) {
            (true, ..) => "Loading…".to_owned(),
            (false, Some(found), count) => format!("{} of {count}", found.len()),
            (false, None, 0) => String::new(),
            (false, None, count) => count.to_string(),
        };
        let button = |id, icon, tooltip| Button::new(id).ghost().small().icon(icon).tooltip(tooltip);
        div()
            .flex()
            .flex_none()
            .items_center()
            .gap_1()
            .pl_4()
            .pr_3()
            .h(px(45.))
            .child(div().font_weight(FontWeight::SEMIBOLD).child("Chats"))
            .child(div().flex_1().min_w_0().truncate().pl_1().text_xs().text_color(theme.muted).child(status))
            .child(
                button("settings", IconName::Settings, "Settings")
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(SidebarEvent::OpenSettings))),
            )
            .child(
                button("refresh", IconName::RefreshCw, "Refresh")
                    .on_click(cx.listener(|this, _, _, cx| this.refresh(cx))),
            )
            .child(self.new_chat_button(theme, cx))
    }

    /// A button that opens a list of profiles, where a click starts a new chat.
    fn new_chat_button(&self, theme: Theme, cx: &mut Context<Self>) -> impl IntoElement + use<> {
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
                    let label = profile.clone();
                    let color = theme.tag(profile_hue(profile));
                    let item = PopupMenuItem::element(move |_, _| {
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(div().size(px(8.)).flex_none().rounded_full().bg(color))
                            .child(label.clone())
                    });
                    let this = this.clone();
                    let (machine, profile) = (machine.clone(), profile.clone());
                    menu = menu.item(item.on_click(move |_, _, cx| {
                        let key = ChatKey {
                            machine: machine.clone(),
                            profile: profile.clone(),
                            id: SharedString::default(),
                        };
                        let chat = ChatRef { key, title: "New chat".into() };
                        // A new chat doesn't take the place of the one that is shown.
                        this.update(cx, |_, cx| cx.emit(SidebarEvent::Open { chat, in_new_tab: true })).ok();
                    }));
                }
            }
            menu
        })
    }

    /// What the row shows before the title.
    fn mark(status: Status, is_missed: bool, theme: Theme) -> Div {
        let mark = div().flex().flex_none().items_center().justify_center().size(px(13.));
        match status {
            Status::Working => mark.child(loader(13., theme.accent)),
            Status::Waiting => mark.child(Icon::new(IconName::Bell).xsmall().text_color(theme.warning)),
            Status::Idle => {
                mark.when(is_missed, |mark| mark.child(div().size(px(7.)).rounded_full().bg(theme.success)))
            }
        }
    }

    fn row(&self, index: usize, now: f64, theme: Theme, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let row = &self.rows[index];
        let source = self.sources.iter().find(|source| source.id == row.key.machine);
        let status = source.map_or(Status::Idle, |source| source.status(row));
        let is_missed = self.seen.is_missed(&row.key, row.updated_at.unwrap_or(0.), row.reading)
            && !self.in_view.contains(&row.key);
        let mark = Self::mark(status, is_missed, theme);
        let is_selected = self.selected.as_ref() == Some(&row.key);
        let color = theme.tag(row.hue);
        let is_narrow = self.width < TAG_WIDTH;
        let tag = self.tag(row).map(|tag| {
            let color = theme.tag(tag.hue());
            let badge = div().flex_none().border_1().border_color(color.opacity(0.4)).text_color(color);
            match is_narrow {
                true => badge.size(px(8.)).rounded_full().bg(color),
                false => badge.px_1().rounded_md().text_xs().child(tag.label()),
            }
        });
        let machine = (self.sources.len() > 1)
            .then(|| self.sources.iter().find(|source| source.id == row.key.machine))
            .flatten()
            .map(|source| source.name.clone());
        let dragged = Dragged::Chat(ChatRef { key: row.key.clone(), title: row.title.clone() });
        let title = row.title.clone();
        let chat = ChatRef { key: row.key.clone(), title: row.title.clone() };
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
            .on_click(cx.listener(move |this, _, _, cx| this.open(index, false, cx)))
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
            .on_aux_click(cx.listener(move |this, event: &ClickEvent, _, cx| {
                if event.is_middle_click() {
                    this.open(index, true, cx);
                }
            }))
            .on_drag(dragged, move |_, _, _, cx| {
                let title = title.clone();
                cx.new(|_| DragLabel(title))
            });
        item.child(
            div()
                // Without an id, GPUI doesn't draw again when the pointer enters or leaves.
                .id("row")
                .when(self.menu.as_ref() != Some(&row.key), |it| it.tooltip(title_tooltip(row.title.clone())))
                .size_full()
                .flex()
                .items_center()
                .gap_2()
                .pl_1()
                .pr_2()
                .rounded_md()
                .when(is_leaving, |row| row.opacity(0.4))
                .map(|row| match is_selected {
                    true => row.bg(theme.accent.opacity(0.18)),
                    false => row.hover(|style| style.bg(theme.hover)),
                })
                .child(mark)
                .child(div().flex_1().min_w_0().truncate().child(row.title.clone()))
                .children(tag)
                .children(machine.map(|name| {
                    let name = div().max_w(px(90.)).truncate().child(name);
                    div().flex_none().text_xs().text_color(theme.muted).child(name)
                }))
                .child(
                    div()
                        .flex_none()
                        .max_w(px(120.))
                        .truncate()
                        .px_2()
                        .rounded_full()
                        .text_xs()
                        .text_color(color)
                        .bg(color.opacity(0.15))
                        .child(row.key.profile.clone()),
                )
                .child(
                    // One width for all times, so that the tags line up.
                    div().flex().flex_none().justify_end().min_w(px(30.)).text_xs().map(|end| match status {
                        Status::Working => end.text_color(theme.accent).child("Working"),
                        Status::Waiting => end.text_color(theme.warning).child("Waiting"),
                        Status::Idle => {
                            end.text_color(theme.muted).children(row.updated_at.map(|then| ago(then, now)))
                        }
                    }),
                ),
        )
        .context_menu(move |menu, _, _| {
            let archive = PopupMenuItem::new("Archive").on_click({
                let (this, chat) = (this.clone(), chat.clone());
                move |_, _, cx| {
                    this.update(cx, |this, cx| this.remove(chat.clone(), Removal::Archive, cx)).ok();
                }
            });
            let delete = PopupMenuItem::new("Delete…").danger().on_click({
                let (this, chat) = (this.clone(), chat.clone());
                move |_, window, cx| {
                    ask_to_delete(this.clone(), chat.clone(), window, cx);
                }
            });
            // Hermes doesn't delete a chat that it works in.
            menu.item(archive.disabled(is_leaving))
                .item(delete.disabled(is_leaving || status != Status::Idle))
        })
    }
}

impl EventEmitter<SidebarEvent> for Sidebar {}

impl Render for Sidebar {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::of(window.appearance());
        let width = self.width(window);
        let rows = uniform_list(
            "chats",
            self.found.as_ref().map_or(self.rows.len(), Vec::len),
            cx.processor(move |this, range: Range<usize>, _, cx| {
                let now = now();
                let index = |index| this.found.as_ref().map_or(index, |found| found[index]);
                let rows: Vec<_> = range.map(index).collect();
                rows.into_iter().map(|index| this.row(index, now, theme, cx)).collect::<Vec<_>>()
            }),
        );
        let nothing = self
            .found
            .as_ref()
            .is_some_and(Vec::is_empty)
            .then(|| div().flex_none().px_4().py_2().text_color(theme.muted).child("No chat found"));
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
                div().flex_none().px_3().pb_2().child(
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
                Some(div().flex_none().px_4().pb_3().text_xs().text_color(theme.error).child(error))
            }))
            .children(nothing)
            .child(rows.track_scroll(&self.scroll).flex_1().min_h_0().pb_2())
            .children(self.notice(theme, cx))
            .child(self.edge(theme, cx))
    }
}

fn ask_to_delete(sidebar: WeakEntity<Sidebar>, chat: ChatRef, window: &mut Window, cx: &mut App) {
    window.open_alert_dialog(cx, move |dialog, _, _| {
        let (sidebar, chat) = (sidebar.clone(), chat.clone());
        dialog
            .confirm()
            .centered()
            .p_6()
            .title(div().text_xl().child("Delete chat?"))
            .description(format!("This will permanently delete “{}”. This cannot be undone.", chat.title))
            .ok_text("Delete")
            .ok_variant(ButtonVariant::Danger)
            .on_ok(move |_, _, cx| {
                sidebar.update(cx, |this, cx| this.remove(chat.clone(), Removal::Delete, cx)).ok();
                true
            })
    });
}

/// Why the gateway refuses to change a chat.
fn reason(refusal: &str) -> String {
    match refusal {
        "session_busy" => "Hermes works in it. Stop it first.".into(),
        "revision_conflict" | "stale_generation" => "It just changed. Look at it, and then try again.".into(),
        "permission_denied" => "Another login owns it.".into(),
        "not_found" | "Not Found" => "Hermes can't find it, or is too old for this.".into(),
        other => format!("Hermes says: {other}"),
    }
}

/// Text without case and accents, so that "asuncion" finds "Asunción".
fn simplified(text: &str) -> String {
    text.nfd().filter(|it| !is_combining_mark(*it)).flat_map(char::to_lowercase).collect()
}

#[cfg(test)]
mod tests {
    use super::simplified;

    #[test]
    fn search_ignores_case_and_accents() {
        assert_eq!(simplified("Déjà ASUNCIÓN 日本"), "deja asuncion 日本");
    }
}
