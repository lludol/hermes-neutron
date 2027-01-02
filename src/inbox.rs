//! The inbox: the results of routines, which Hermes calls cron jobs.

pub mod announce;
mod archive;
pub mod clean;
pub mod mail;

use self::{
    announce::Heard,
    clean::{MOMENT, Question, What, Work},
    mail::{Changed, Item, Pace, Reads},
};
use crate::{
    ago::{ago, now},
    api::Session,
    chat::{ChatKey, ChatRef},
    gateway::{Gateway, Refusal},
    ids::ProfileId,
    origin::{self, OriginWidths},
    sidebar::{Sidebar, add_copy_id, notice_box},
    theme::{BAR_HEIGHT, Theme, title_tooltip},
    tiles::{DragLabel, Dragged},
};
use anyhow::Error;
use gpui::{
    Anchor, Context, DismissEvent, Div, ElementId, Entity, EventEmitter, FontWeight, MouseButton, Rems,
    SharedString, Task, UniformListScrollHandle, WeakEntity, Window, div, prelude::*, rems, uniform_list,
};
use gpui_kit::component::{
    Disableable, IconName, Sizable,
    button::{Button, ButtonVariants},
    menu::{ContextMenuExt, DropdownMenu, PopupMenu, PopupMenuItem},
};
use serde_json::{Value, json};
use std::{
    collections::HashSet,
    ops::Range,
    sync::Arc,
    time::{Duration, Instant},
};

/// Hermes looks at no more than this many runs of a profile, and counts the unread ones among them.
const LIMIT: usize = 200;

/// A run changes a few times in a row when it ends.
const UPDATE_DELAY: Duration = Duration::from_secs(1);

/// Each row has two lines.
const ROW_HEIGHT: Rems = rems(3.);

/// How often the times are drawn again.
const TICK: Duration = Duration::from_secs(30);

pub enum InboxEvent {
    Open(ChatRef),
    /// The user wants everything to be tried again now.
    Refresh,
    /// Results that weren't there before.
    Arrived(Vec<Item>),
    /// The user wants to delete results, and has to agree first.
    Ask(Question),
    /// Hermes has deleted these results.
    Deleted(Vec<ChatKey>),
    /// The user wants to archive results.
    Archive(What),
    /// Hermes has put these results into the archive, or brought them back.
    Moved {
        keys: Vec<ChatKey>,
        is_archived: bool,
    },
}

/// What a profile has.
struct Mailbox {
    profile: ProfileId,
    items: Vec<Item>,
    /// Whether an archived result leaves the list, as the last list said.
    can_archive: bool,
    /// Why the last question failed. The items are older then.
    error: Option<SharedString>,
    /// The user waits for the answer.
    is_loading: bool,
    /// Hermes is being asked, or was a short while ago.
    is_asking: bool,
    /// Something changed since then.
    is_outdated: bool,
    pace: Pace,
    heard: Heard,
    /// When the oldest result was delivered before some were deleted from a full list. Older ones can come up now.
    oldest: Option<f64>,
    asking: Task<()>,
}

impl Mailbox {
    fn new(profile: ProfileId) -> Self {
        Self {
            profile,
            items: Vec::new(),
            can_archive: false,
            error: None,
            is_loading: false,
            is_asking: false,
            is_outdated: false,
            pace: Pace::default(),
            heard: Heard::default(),
            oldest: None,
            asking: Task::ready(()),
        }
    }
}

struct Machine {
    id: SharedString,
    name: SharedString,
    /// There is none while the machine isn't connected.
    gateway: Option<Arc<Gateway>>,
    session: Option<Session>,
    /// Whether its Hermes has an inbox, once that is known.
    has_inbox: Option<bool>,
    /// Whether it can delete results, once that is known.
    can_delete: Option<bool>,
    /// Whether this connection was asked for that.
    is_probed: bool,
    probing: Task<()>,
    /// Those of the profiles that are shown.
    boxes: Vec<Mailbox>,
}

pub struct Inbox {
    /// It knows how wide the list is.
    sidebar: Entity<Sidebar>,
    machines: Vec<Machine>,
    /// The items of all profiles, the newest first.
    rows: Vec<Item>,
    reads: Reads,
    selected: Option<ChatKey>,
    /// Items that the user opened or that ended in view, until the user sees them.
    unseen: HashSet<ChatKey>,
    /// The item whose menu was opened last. Its tooltip would cover the menu.
    menu: Option<ChatKey>,
    /// The item whose menu is open, and that menu. Its row is marked.
    open_menu: Option<(ChatKey, WeakEntity<PopupMenu>)>,
    /// What the app does with several results now, and since when.
    work: Option<(Work, Instant)>,
    /// What didn't work, or what to know, which is said below the list. The first ones are errors.
    notices: Vec<(SharedString, bool)>,
    /// The archived results that “Undo” beside the notices brings back.
    undo: Vec<Item>,
    scroll: UniformListScrollHandle,
}

impl Inbox {
    pub fn new(sidebar: Entity<Sidebar>, cx: &mut Context<Self>) -> Self {
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(TICK).await;
                if this.update(cx, |_, cx| cx.notify()).is_err() {
                    return;
                }
            }
        })
        .detach();
        Self {
            sidebar,
            machines: Vec::new(),
            rows: Vec::new(),
            reads: Reads::default(),
            selected: None,
            unseen: HashSet::new(),
            menu: None,
            open_menu: None,
            work: None,
            notices: Vec::new(),
            undo: Vec::new(),
            scroll: UniformListScrollHandle::new(),
        }
    }

    /// Whether any Hermes that is connected has an inbox. If the inbox `is_open`, it stays while a connection
    /// is lost.
    pub fn is_available(&self, is_open: bool) -> bool {
        let has_inbox = |machine: &Machine| machine.has_inbox == Some(true);
        self.machines.iter().any(|it| has_inbox(it) && (is_open || it.gateway.is_some()))
    }

    /// How many items have the dot for that in the list.
    pub fn unread(&self) -> usize {
        self.rows.iter().filter(|item| Sidebar::has_dot(item.status(), item.is_unread)).count()
    }

    /// Whether several results are being changed or deleted.
    pub fn is_working(&self) -> bool {
        self.work.is_some()
    }

    /// Whether the user waits for the items of any profile.
    pub fn is_loading(&self) -> bool {
        self.machines.iter().flat_map(|machine| &machine.boxes).any(|mailbox| mailbox.is_loading)
    }

    pub fn is_unread(&self, key: &ChatKey) -> bool {
        self.rows.iter().any(|item| item.key == *key && item.is_unread)
    }

    /// Whether the Hermes of a machine is known to have an inbox.
    pub fn is_on(&self, id: &SharedString) -> bool {
        self.machines.iter().any(|machine| machine.id == *id && machine.has_inbox == Some(true))
    }

    fn machine(&mut self, id: &SharedString) -> Option<&mut Machine> {
        self.machines.iter_mut().find(|machine| machine.id == *id)
    }

    fn mailbox(&mut self, id: &SharedString, profile: &ProfileId) -> Option<&mut Mailbox> {
        self.machine(id)?.boxes.iter_mut().find(|mailbox| mailbox.profile == *profile)
    }

    fn known_machine(&mut self, id: &SharedString) -> &mut Machine {
        let index = self.machines.iter().position(|machine| machine.id == *id).unwrap_or_else(|| {
            let (id, name) = (id.clone(), SharedString::default());
            self.machines.push(Machine {
                id,
                name,
                gateway: None,
                session: None,
                has_inbox: None,
                can_delete: None,
                is_probed: false,
                probing: Task::ready(()),
                boxes: Vec::new(),
            });
            self.machines.len() - 1
        });
        &mut self.machines[index]
    }

    /// Takes over the machines and their profiles that are shown, and asks for those that are new.
    pub fn set_profiles(
        &mut self,
        shown: Vec<(SharedString, SharedString, Vec<ProfileId>)>,
        cx: &mut Context<Self>,
    ) {
        let mut has_changed = false;
        for machine in &mut self.machines {
            if !shown.iter().any(|(id, ..)| *id == machine.id) && !machine.boxes.is_empty() {
                machine.boxes.clear();
                has_changed = true;
            }
        }
        for (id, name, profiles) in shown {
            let machine = self.known_machine(&id);
            has_changed |= machine.name != name;
            machine.name = name;
            let old = machine.boxes.len();
            machine.boxes.retain(|mailbox| profiles.contains(&mailbox.profile));
            has_changed |= machine.boxes.len() != old;
            let is_new = |profile: &ProfileId| !machine.boxes.iter().any(|it| it.profile == *profile);
            let new: Vec<_> = profiles.into_iter().filter(is_new).collect();
            machine.boxes.extend(new.iter().cloned().map(Mailbox::new));
            for profile in new {
                self.load(&id, &profile, cx);
            }
        }
        if has_changed {
            self.arrange(cx);
        }
    }

    /// Takes over the connection to a machine, or that there is none.
    pub fn set_connection(
        &mut self,
        id: &SharedString,
        connection: Option<(Arc<Gateway>, Session)>,
        cx: &mut Context<Self>,
    ) {
        let machine = self.known_machine(id);
        (machine.gateway, machine.session) = connection.unzip();
        // It can be another Hermes by now.
        (machine.is_probed, machine.probing) = (false, Task::ready(()));
        for mailbox in &mut machine.boxes {
            mailbox.asking = Task::ready(());
            (mailbox.is_asking, mailbox.is_loading) = (false, false);
        }
        self.load_machine(id, cx);
        cx.notify();
    }

    pub fn remove_machine(&mut self, id: &SharedString, cx: &mut Context<Self>) {
        self.machines.retain(|machine| machine.id != *id);
        self.undo.retain(|item| item.key.machine != *id);
        self.arrange(cx);
    }

    /// Marks the active chat.
    pub fn select(&mut self, key: Option<ChatKey>, cx: &mut Context<Self>) {
        if self.selected != key {
            self.selected = key;
            cx.notify();
        }
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        self.forget_notices();
        let ids: Vec<_> = self.machines.iter().map(|machine| machine.id.clone()).collect();
        ids.iter().for_each(|id| self.load_machine(id, cx));
        cx.emit(InboxEvent::Refresh);
        cx.notify();
    }

    fn load_machine(&mut self, id: &SharedString, cx: &mut Context<Self>) {
        let boxes = self.machine(id).map(|machine| &machine.boxes).into_iter().flatten();
        let profiles: Vec<_> = boxes.map(|mailbox| mailbox.profile.clone()).collect();
        profiles.iter().for_each(|profile| self.load(id, profile, cx));
    }

    /// Asks for the items of a profile now.
    fn load(&mut self, id: &SharedString, profile: &ProfileId, cx: &mut Context<Self>) {
        if self.ask(id, profile, Duration::ZERO, cx)
            && let Some(mailbox) = self.mailbox(id, profile)
        {
            mailbox.is_loading = true;
            mailbox.pace = Pace::default();
            cx.notify();
        }
    }

    /// Hermes says that chats of a machine changed, and maybe which.
    pub fn update_soon(&mut self, id: &SharedString, payload: &Value, cx: &mut Context<Self>) {
        let Some(machine) = self.machines.iter().find(|machine| machine.id == *id) else { return };
        if machine.has_inbox == Some(false) {
            return;
        }
        let sidebar = self.sidebar.read(cx);
        // A run is never among the chats, unless the user went on with it. It can be in the archive.
        let changed = mail::changed(payload, |profile, session| {
            let key = ChatKey { machine: id.clone(), profile: profile.clone(), id: session.clone() };
            self.rows.iter().any(|item| item.key == key) || !sidebar.has_chat(&key)
        });
        let profiles = machine.boxes.iter().map(|mailbox| mailbox.profile.clone());
        let profiles: Vec<_> = match changed {
            Changed::All => profiles.collect(),
            Changed::Only(only) => profiles.filter(|profile| only.contains(profile)).collect(),
        };
        for profile in profiles {
            match self.mailbox(id, &profile) {
                Some(mailbox) if mailbox.is_asking => mailbox.is_outdated = true,
                _ => _ = self.ask(id, &profile, UPDATE_DELAY, cx),
            }
        }
    }

    /// Asks for the items of a profile after a while, and again for as long as they change or if that failed.
    /// Returns whether there is a connection.
    fn ask(
        &mut self,
        id: &SharedString,
        profile: &ProfileId,
        delay: Duration,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(gateway) = self.machine(id).and_then(|machine| machine.gateway.clone()) else {
            return false;
        };
        let Some(mailbox) = self.mailbox(id, profile) else { return false };
        mailbox.is_asking = true;
        let (id, profile) = (id.clone(), profile.clone());
        mailbox.asking = cx.spawn(async move |this, cx| {
            if !delay.is_zero() {
                cx.background_executor().timer(delay).await;
            }
            loop {
                let start = this.update(cx, |this, _| {
                    if let Some(mailbox) = this.mailbox(&id, &profile) {
                        (mailbox.is_asking, mailbox.is_outdated) = (true, false);
                    }
                });
                if start.is_err() {
                    return;
                }
                let asked_at = Instant::now();
                let params = json!({"profile": profile, "limit": LIMIT});
                let answer = gateway.call("inbox.list", params).await;
                let answered = this.update(cx, |this, cx| this.answered(&id, &profile, answer, asked_at, cx));
                let Ok(Some(pause)) = answered else { return };
                cx.background_executor().timer(pause).await;
                let wait = this.update(cx, |this, _| {
                    let mailbox = this.mailbox(&id, &profile)?;
                    // While it waits for a retry, a change is a reason to ask at once, which ends this task.
                    mailbox.is_asking = mailbox.is_outdated;
                    if mailbox.is_outdated { Some(Duration::ZERO) } else { mailbox.pace.retry }
                });
                let Ok(Some(wait)) = wait else { return };
                if !wait.is_zero() {
                    cx.background_executor().timer(wait).await;
                }
            }
        });
        true
    }

    /// Takes over the items of a profile, or why there are none. Returns for how long not to ask again.
    fn answered(
        &mut self,
        id: &SharedString,
        profile: &ProfileId,
        answer: Result<Value, Error>,
        asked_at: Instant,
        cx: &mut Context<Self>,
    ) -> Option<Duration> {
        let machine = self.machines.iter_mut().find(|machine| machine.id == *id)?;
        let mailbox = machine.boxes.iter_mut().find(|it| it.profile == *profile)?;
        mailbox.is_loading = false;
        mailbox.error = None;
        let mut watched = Vec::new();
        let mut new = Vec::new();
        let mut older = 0;
        match answer {
            Ok(answer) => {
                machine.has_inbox = Some(true);
                mailbox.can_archive = mail::can_archive(&answer);
                let mut items = mail::parse(id, profile, &answer);
                self.reads.correct(id, profile, &mut items, asked_at);
                mailbox.pace.answered(mailbox.items != items);
                watched = mail::just_finished(&mailbox.items, &items);
                new = mailbox.heard.take(&items);
                let oldest = mailbox.oldest.take().unwrap_or(f64::NEG_INFINITY);
                older = items.iter().filter(|item| item.delivered_at < oldest).count();
                mailbox.items = items;
            }
            Err(error) => {
                let refusal = error.downcast_ref::<Refusal>();
                mailbox.pace.failed(can_pass(refusal));
                if refusal.is_some_and(Refusal::is_unknown_method) {
                    machine.has_inbox = Some(false);
                    mailbox.items.clear();
                } else if refusal.is_some_and(is_not_served) {
                    // The profile has no inbox here, which says nothing about the others.
                    mailbox.items.clear();
                } else {
                    // Who refuses it knows it. If all profiles fail, the user should learn why.
                    if refusal.is_some() {
                        machine.has_inbox.get_or_insert(true);
                    }
                    mailbox.error = Some(reason(&error).into());
                }
            }
        }
        let pause = mailbox.pace.pause;
        self.arrange(cx);
        self.probe(id, cx);
        if older > 0 {
            let results = if older == 1 { "result" } else { "results" };
            let place = self.place(id, profile, cx);
            let text =
                format!("{older} older {results} of {place} came up. Hermes lists only the newest {LIMIT}.");
            self.say(text, false);
        }
        self.unseen.extend(watched);
        self.read_seen(cx);
        if !new.is_empty() {
            cx.emit(InboxEvent::Arrived(new));
        }
        Some(pause)
    }

    /// Puts the items of all profiles into one list.
    fn arrange(&mut self, cx: &mut Context<Self>) {
        let boxes = self.machines.iter().flat_map(|machine| &machine.boxes);
        self.rows = mail::merge(boxes.map(|mailbox| &mailbox.items[..]));
        cx.notify();
    }

    fn set_unread(&mut self, keys: &[ChatKey], is_unread: bool, cx: &mut Context<Self>) {
        let items = self.machines.iter_mut().flat_map(|it| &mut it.boxes).flat_map(|it| &mut it.items);
        items.filter(|item| keys.contains(&item.key)).for_each(|item| item.is_unread = is_unread);
        self.arrange(cx);
    }

    /// Says something below the list.
    fn say(&mut self, text: String, is_error: bool) {
        self.notices.push((text.into(), is_error));
        self.notices.sort_by_key(|(_, is_error)| !is_error);
    }

    fn forget_notices(&mut self) {
        self.notices.clear();
        self.undo.clear();
    }

    /// The list of chats told Hermes that one of them is read, or unread. It can be a run that the user went on with.
    pub fn marked(&mut self, key: &ChatKey, is_unread: bool, cx: &mut Context<Self>) {
        if self.rows.iter().any(|item| item.key == *key) {
            self.reads.known(key, is_unread, Instant::now());
            self.set_unread(std::slice::from_ref(key), is_unread, cx);
        }
    }

    /// Marks an item as read that the user opens, as soon as it is there.
    pub fn read_item(&mut self, key: &ChatKey) {
        self.unseen.insert(key.clone());
    }

    /// Marks the items as read that the user sees by now.
    pub fn read_seen(&mut self, cx: &mut Context<Self>) {
        let sidebar = self.sidebar.read(cx);
        self.unseen.retain(|key| sidebar.is_in_view(key));
        // While Hermes is told that one is unread, it waits for the answer.
        let is_seen = |key: &ChatKey| sidebar.is_on_screen(key) && !self.reads.is_pending(key);
        let seen: Vec<_> = self.unseen.extract_if(|key| is_seen(key)).collect();
        // Hermes learns it from the list of chats if the item is there too.
        let (listed, others) = seen.into_iter().partition::<Vec<_>, _>(|key| sidebar.is_telling(key));
        if !listed.is_empty() {
            self.set_unread(&listed, false, cx);
        }
        others.iter().for_each(|key| self.tell(key, false, cx));
    }

    /// The user marks a result.
    fn mark(&mut self, chat: ChatRef, is_unread: bool, cx: &mut Context<Self>) {
        // It would be read again at once if the user had just opened it.
        self.unseen.remove(&chat.key);
        // If the user went on with a run, the list of chats can have it too, and tells Hermes.
        match self.sidebar.read(cx).can_mark(&chat.key) {
            Some(_) => self.sidebar.update(cx, |sidebar, cx| sidebar.mark_chat(chat, is_unread, cx)),
            None => self.tell(&chat.key, is_unread, cx),
        }
    }

    /// Tells Hermes that an item is read, or unread.
    fn tell(&mut self, key: &ChatKey, is_unread: bool, cx: &mut Context<Self>) {
        let is_it = |item: &&Item| item.key == *key && item.is_unread != is_unread;
        let Some(item) = self.rows.iter().find(is_it) else { return };
        let name = item.name.clone();
        let Some(gateway) = self.machine(&key.machine).and_then(|machine| machine.gateway.clone()) else {
            return;
        };
        if !self.reads.start(key, is_unread) {
            return;
        }
        // To open another result must not take “Undo” away.
        if self.undo.is_empty() {
            self.notices.clear();
        }
        self.set_unread(std::slice::from_ref(key), is_unread, cx);
        let key = key.clone();
        cx.spawn(async move |this, cx| {
            let params = json!({"profile": key.profile, "session_id": key.id, "read": !is_unread});
            let answer = gateway.call("inbox.read", params).await;
            this.update(cx, |this, cx| {
                let Err(error) = answer else {
                    this.reads.known(&key, is_unread, Instant::now());
                    return this.read_seen(cx);
                };
                this.reads.forget(&key);
                this.set_unread(std::slice::from_ref(&key), !is_unread, cx);
                let mark = if is_unread { "unread" } else { "read" };
                this.say(format!("Couldn't mark “{name}” as {mark}. {}", reason(&error)), true);
                // It may have changed meanwhile, or be gone.
                this.ask(&key.machine, &key.profile, UPDATE_DELAY, cx);
            })
            .ok();
        })
        .detach();
    }

    /// Why some of the items are missing or old, a line for each reason.
    fn problems(&self, has_machines: bool) -> Vec<String> {
        let mut problems = Vec::new();
        for machine in self.machines.iter().filter(|machine| machine.has_inbox == Some(true)) {
            let of_machine = |text: String| match has_machines {
                true => format!("{}: {text}", machine.name),
                false => text,
            };
            if machine.gateway.is_none() {
                problems
                    .push(of_machine("Not connected. New results come when the connection is back.".into()));
                continue;
            }
            let mut reasons: Vec<(&SharedString, Vec<&str>)> = Vec::new();
            for mailbox in &machine.boxes {
                let Some(error) = &mailbox.error else { continue };
                match reasons.iter_mut().find(|(reason, _)| *reason == error) {
                    Some((_, profiles)) => profiles.push(&mailbox.profile),
                    None => reasons.push((error, vec![&mailbox.profile])),
                }
            }
            problems.extend(reasons.into_iter().map(|(reason, profiles)| {
                of_machine(format!("Couldn't read the results of {}. {reason}", profiles.join(", ")))
            }));
        }
        problems
    }

    fn header(&self, theme: Theme, cx: &mut Context<Self>) -> Div {
        let mut boxes = self.machines.iter().flat_map(|machine| &machine.boxes);
        let work = self.work.filter(|(_, since)| since.elapsed() >= MOMENT).map(|(work, _)| work.words());
        // It may not fit into a narrow list.
        let about = work.clone().map(SharedString::from);
        let status = match (boxes.any(|mailbox| mailbox.is_loading), self.rows.len()) {
            _ if work.is_some() => work.unwrap_or_default(),
            (true, _) => "Loading…".to_owned(),
            (false, 0) => String::new(),
            (false, count) => count.to_string(),
        };
        let status = div().id("status").flex_1().min_w_0().truncate().pl_1().child(status);
        let status = status.when_some(about, |it, about| it.tooltip(title_tooltip(about)));
        let refresh = Button::new("refresh").ghost().small().icon(IconName::RefreshCw).tooltip("Refresh");
        div()
            .flex()
            .flex_none()
            .items_center()
            .gap_1()
            .pl_4()
            .pr_2()
            .h(BAR_HEIGHT)
            .child(div().font_weight(FontWeight::SEMIBOLD).child("Inbox"))
            .child(status.text_xs().text_color(theme.muted))
            .children((!self.rows.is_empty()).then(|| self.clean_button(cx)))
            .child(refresh.on_click(cx.listener(|this, _, _, cx| this.refresh(cx))))
    }

    /// The button with what can be done with all results.
    fn clean_button(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let this = cx.weak_entity();
        let button = Button::new("clean-inbox").ghost().small().icon(IconName::Ellipsis);
        let has_archiver = self.rows.iter().any(|item| self.can_archive(&item.key));
        let tooltip = if has_archiver {
            "Mark all as read, archive, and delete"
        } else {
            "Mark all as read, and delete"
        };
        let button = button.tooltip(tooltip).disabled(self.work.is_some());
        button.dropdown_menu_with_anchor(Anchor::TopRight, move |menu, _, cx| {
            let Some(this) = this.upgrade() else { return menu };
            let inbox = this.read(cx);
            let (can_mark, can_delete) = (inbox.markable().next().is_some(), inbox.can_delete_any());
            let has_deleter = inbox.rows.iter().any(|item| inbox.can_delete(&item.key.machine));
            let is_connected = inbox.rows.iter().any(|item| inbox.is_connected(&item.key.machine));
            let mark = PopupMenuItem::new("Mark all as read").disabled(!can_mark);
            let entity = this.clone();
            let menu = menu.item(mark.on_click(move |_, _, cx| entity.update(cx, |it, cx| it.mark_all(cx))));
            let menu = match inbox.rows.iter().any(|item| inbox.can_archive(&item.key)) {
                true => {
                    let archive =
                        PopupMenuItem::new("Archive read results").disabled(!inbox.can_archive_any());
                    let entity = this.clone();
                    menu.item(archive.on_click(move |_, _, cx| {
                        entity.update(cx, |_, cx| cx.emit(InboxEvent::Archive(What::Read)));
                    }))
                }
                false => menu,
            };
            let menu = match has_deleter {
                true => {
                    let delete = PopupMenuItem::new("Delete read results…").danger().disabled(!can_delete);
                    menu.item(delete.on_click(move |_, _, cx| {
                        this.update(cx, |this, cx| this.look(What::Read, cx));
                    }))
                }
                false => menu,
            };
            let why = match (can_mark, can_delete) {
                _ if !is_connected => Some("Not connected"),
                (false, _) => Some("Nothing is unread"),
                (true, false) if has_deleter => Some("Nothing is read yet"),
                (true, _) => None,
            };
            why.into_iter().fold(menu, |menu, why| menu.separator().label(why))
        })
    }

    /// Whether there is a read result that can be deleted now.
    fn can_delete_any(&self) -> bool {
        self.read_items()
            .any(|item| self.is_connected(&item.key.machine) && self.can_delete(&item.key.machine))
    }

    /// Marks the row of an item until its menu closes, so that it is clear which one the menu is for.
    fn mark_while_open(this: &Entity<Self>, key: &ChatKey, cx: &mut Context<PopupMenu>) {
        let (menu, id) = (cx.weak_entity(), cx.entity_id());
        this.update(cx, |this, cx| {
            this.open_menu = Some((key.clone(), menu));
            cx.notify();
        });
        let this = this.downgrade();
        cx.subscribe_self(move |_, _: &DismissEvent, cx| {
            this.update(cx, |this, cx| {
                // Another one can be open by now.
                if this.open_menu.take_if(|(_, menu)| menu.entity_id() == id).is_some() {
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    /// Adds what the user can do with one result.
    fn add_menu(&self, menu: PopupMenu, this: Entity<Self>, key: &ChatKey) -> PopupMenu {
        let Some(item) = self.rows.iter().find(|item| item.key == *key) else { return menu };
        let is_fixed = item.is_running || !self.is_connected(&key.machine);
        let (label, is_unread) = match item.is_unread {
            true => ("Mark as read", false),
            false => ("Mark as unread", true),
        };
        let (inbox, chat) = (this.clone(), item.chat());
        let mark = PopupMenuItem::new(label).disabled(is_fixed || self.reads.is_pending(key));
        let menu = menu.item(mark.on_click(move |_, _, cx| {
            inbox.update(cx, |inbox, cx| inbox.mark(chat.clone(), is_unread, cx));
        }));
        let menu = add_copy_id(menu, key);
        let menu = match self.can_archive(key) {
            true => {
                let (inbox, key) = (this.clone(), key.clone());
                let archive = PopupMenuItem::new("Archive").disabled(is_fixed || self.work.is_some());
                menu.item(archive.on_click(move |_, _, cx| {
                    inbox.update(cx, |_, cx| cx.emit(InboxEvent::Archive(What::One(key.clone()))));
                }))
            }
            false => menu,
        };
        if !self.can_delete(&key.machine) {
            return menu;
        }
        let key = key.clone();
        let delete = PopupMenuItem::new("Delete…").danger().disabled(is_fixed || self.work.is_some());
        menu.item(delete.on_click(move |_, _, cx| {
            this.update(cx, |inbox, cx| inbox.look(What::One(key.clone()), cx));
        }))
    }

    fn row(
        &self,
        item: &Item,
        widths: OriginWidths,
        is_narrow: bool,
        theme: Theme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let machines = self.sidebar.read(cx).has_machines().then_some(&self.machines);
        let machine = machines.into_iter().flatten().find(|machine| machine.id == item.key.machine);
        let machine = machine.map(|machine| machine.name.clone());
        let title = origin::full_title(&item.name, machine.as_ref(), &item.key.profile, is_narrow);
        let preview: SharedString = match (item.preview.is_empty(), item.is_running) {
            (false, _) if item.has_failed => announce::cause(&item.preview).to_owned().into(),
            (false, _) => item.preview.clone(),
            (true, true) => "Still running".into(),
            (true, false) if item.has_failed => "".into(),
            (true, false) => "Finished without an answer".into(),
        };
        let tooltip = match (item.has_failed, preview.is_empty()) {
            (false, _) => format!("{title}\n{preview}"),
            (true, false) => format!("{title}\nFailed: {preview}"),
            (true, true) => format!("{title}\nFailed"),
        };
        let tooltip = tooltip.into();
        // Before the words, where it has its space also in a narrow list. The time keeps its own.
        let failed = item.has_failed.then(|| div().flex_none().text_color(theme.error).child("Failed"));
        let preview = div()
            .flex()
            .gap_2()
            .text_xs()
            .line_height(rems(1.))
            .text_color(theme.muted)
            .children(failed)
            .child(div().min_w_0().truncate().child(preview));
        let chat = item.chat();
        let label = item.name.clone();
        let time = div().flex().flex_none().justify_end().min_w(rems(1.875)).text_xs();
        let time = match item.is_running {
            true => time.text_color(theme.accent).child("Working"),
            false => time
                .text_color(theme.muted)
                .children((item.delivered_at > 0.).then(|| ago(item.delivered_at, now()))),
        };
        let texts = div()
            .flex_1()
            .min_w_0()
            .child(div().truncate().line_height(rems(1.25)).child(item.name.clone()))
            .child(preview);
        let content = div()
            // The tooltip belongs to the item, and must go when another one moves here.
            .id(ElementId::Name(item.key.id.text()))
            .when(self.menu.as_ref() != Some(&item.key), |it| it.tooltip(title_tooltip(tooltip)))
            .size_full()
            .flex()
            .items_center()
            .gap_2()
            .child(Sidebar::mark(item.status(), item.is_unread, theme))
            .child(widths.draw(machine, &item.key.profile, item.hue, is_narrow, theme))
            .child(texts)
            .child(time);
        let is_selected = self.selected.as_ref() == Some(&item.key);
        let open_menu = self.open_menu.as_ref().filter(|(key, _)| *key == item.key);
        let has_menu = open_menu.is_some_and(|(_, menu)| menu.upgrade().is_some());
        let (this, key, pressed) = (cx.weak_entity(), item.key.clone(), item.key.clone());
        div()
            // An open menu stays with its id, and must not go to the item that moves here.
            .id(SharedString::from(format!("{}/{}/{}", key.machine, key.profile, key.id)))
            .h(ROW_HEIGHT)
            .w_full()
            .px_2()
            .cursor_pointer()
            .on_drag(Dragged::Chat(chat.clone()), move |_, _, _, cx| {
                let label = label.clone();
                cx.new(|_| DragLabel(label))
            })
            .on_click(cx.listener(move |this, _, _, cx| {
                this.read_item(&chat.key);
                cx.emit(InboxEvent::Open(chat.clone()));
            }))
            .on_hover(cx.listener(|this, is_hovered: &bool, _, cx| {
                if *is_hovered && this.menu.take().is_some() {
                    cx.notify();
                }
            }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, _, _, cx| {
                    this.menu = Some(pressed.clone());
                    cx.notify();
                }),
            )
            .child(
                div()
                    // Without an id, GPUI doesn't draw again when the pointer enters or leaves.
                    .id("row")
                    .size_full()
                    .px_2()
                    .rounded_md()
                    .map(|row| match is_selected {
                        true => row.bg(theme.accent.opacity(0.14)),
                        false if has_menu => row.bg(theme.hover),
                        false => row.hover(|style| style.bg(theme.hover)),
                    })
                    .child(content),
            )
            .context_menu(move |menu, _, cx| {
                let Some(this) = this.upgrade() else { return menu };
                Self::mark_while_open(&this, &key, cx);
                this.read(cx).add_menu(menu, this.clone(), &key)
            })
    }

    /// The messages below the list.
    fn notice(&self, theme: Theme, cx: &mut Context<Self>) -> Option<Div> {
        if self.notices.is_empty() {
            return None;
        }
        let close = Button::new("close-notice").small().outline().label("OK");
        let close = close.on_click(cx.listener(|this, _, _, cx| {
            this.forget_notices();
            cx.notify();
        }));
        let undo = (!self.undo.is_empty()).then(|| {
            let undo = Button::new("undo-archive").small().outline().label("Undo");
            undo.disabled(self.work.is_some()).on_click(cx.listener(|this, _, _, cx| this.undo(cx)))
        });
        let lines = self.notices.iter().enumerate().map(|(index, (text, is_error))| {
            let color = if *is_error { theme.error } else { theme.text };
            let line = div().id(("notice", index)).line_clamp(6).text_ellipsis().text_color(color);
            line.tooltip(title_tooltip(text.clone())).child(text.clone())
        });
        // Several machines can fail at once, and the list needs its space.
        let texts = div().id("notices").flex().flex_col().gap_1().max_h(rems(14.)).overflow_y_scroll();
        Some(notice_box(theme, texts.children(lines), undo.into_iter().chain([close]).collect()))
    }
}

impl EventEmitter<InboxEvent> for Inbox {}

impl Render for Inbox {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::of(cx);
        let sidebar = self.sidebar.read(cx);
        let (width, has_machines) = (sidebar.chosen_width(), sidebar.has_machines());
        let is_narrow = origin::is_narrow(width, cx);
        let machines = self.machines.iter().filter(|it| it.boxes.iter().any(|it| !it.items.is_empty()));
        let machines = has_machines.then(|| machines.map(|machine| &machine.name));
        let boxes = self.machines.iter().flat_map(|machine| &machine.boxes);
        let profiles = boxes.clone().filter(|it| !it.items.is_empty()).map(|it| &it.profile);
        let widths = OriginWidths::new(machines, profiles, width, window);
        let problems = self.problems(has_machines);
        let is_loading = boxes.clone().any(|mailbox| mailbox.is_loading);
        let is_empty = self.rows.is_empty() && problems.is_empty() && !is_loading;
        let nothing = is_empty.then(|| {
            let text = match self.sidebar.read(cx).hides_profiles() {
                true => "No results in the profiles shown",
                false => "No results yet",
            };
            let about = "What your routines send to the inbox comes here.";
            let nothing = div().flex().flex_none().flex_col().gap_1().px_4().py_2().text_color(theme.muted);
            nothing.child(text).child(div().text_xs().child(about))
        });
        let problems = problems
            .into_iter()
            .map(|problem| div().flex_none().px_4().pb_2().text_xs().text_color(theme.error).child(problem));
        let rows = uniform_list(
            "inbox",
            self.rows.len(),
            cx.processor(move |this, range: Range<usize>, _, cx| {
                let rows = range.filter_map(|index| this.rows.get(index));
                rows.map(|item| this.row(item, widths, is_narrow, theme, cx)).collect::<Vec<_>>()
            }),
        );
        div()
            .flex()
            .flex_col()
            .size_full()
            .bg(theme.panel)
            .child(self.header(theme, cx))
            .children(problems)
            .children(nothing)
            .child(rows.track_scroll(&self.scroll).flex_1().min_h_0().pb_2())
            .children(self.notice(theme, cx))
    }
}

/// Whether this Hermes doesn't run the profile at all.
fn is_not_served(refusal: &Refusal) -> bool {
    refusal.message == "profile_mismatch"
}

/// Whether the same question may have an answer later. There is no refusal if Hermes didn't answer.
fn can_pass(refusal: Option<&Refusal>) -> bool {
    refusal.is_none_or(|refusal| {
        let is_final = matches!(refusal.message.as_str(), "permission_denied" | "invalid_params");
        !is_final && !is_not_served(refusal) && !refusal.is_unknown_method()
    })
}

/// Why a call failed, in plain words.
fn reason(error: &Error) -> String {
    match error.downcast_ref::<Refusal>().map(|refusal| refusal.message.as_str()) {
        Some("not_found") => "Hermes doesn't have it any more.".into(),
        Some("permission_denied") => "This login may not do that.".into(),
        Some("runtime_draining") => "Hermes isn't ready. Try again later.".into(),
        Some("storage_unavailable") => "Hermes can't reach its database. Try again later.".into(),
        Some(other) => format!("Hermes says: {other}"),
        None => error.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::{can_pass, reason};
    use crate::gateway::Refusal;
    use serde_json::Value;

    #[test]
    fn says_why_a_call_failed() {
        let refusal = |message: &str| Refusal { code: 4001, message: message.into(), data: Value::Null };
        assert_eq!(reason(&refusal("not_found").into()), "Hermes doesn't have it any more.");
        assert_eq!(reason(&refusal("runtime_draining").into()), "Hermes isn't ready. Try again later.");
        assert_eq!(reason(&refusal("odd").into()), "Hermes says: odd");
        assert_eq!(reason(&anyhow::anyhow!("Hermes doesn't answer.")), "Hermes doesn't answer.");
    }

    #[test]
    fn knows_what_is_worth_another_try() {
        let can_pass = |code, message: &str| {
            can_pass(Some(&Refusal { code, message: message.into(), data: Value::Null }))
        };
        assert!(can_pass(5001, "storage_unavailable") && can_pass(4001, "runtime_draining"));
        assert!(!can_pass(4001, "permission_denied") && !can_pass(4001, "profile_mismatch"));
        assert!(!can_pass(-32601, "unknown method: inbox.list"));
        assert!(super::can_pass(None), "a timeout");
    }
}
