//! The group chats of all machines, in which the user talks with several agents at once.

pub mod agents;
mod change;
mod members;
mod new;
mod notes;
pub mod rooms;
pub mod saved;
pub mod setup;

pub use change::{add_group_menu, ask_to_delete};
pub use members::what_changed;

use self::{
    agents::{LEAST, MOST},
    change::{Changes, code},
    new::{NewGroup, NewGroupEvent},
    notes::Notes,
    rooms::{Room, RoomKey, RoomRef},
    setup::{Calls, Connection, Failure, Guest, Machines, Place, Plan, Unsaved},
};
use crate::{
    ago::{ago, now},
    api::Session,
    chat::Status,
    gateway::{self, Gateway, Refusal},
    ids::{MemberId, ProfileId, RoomId},
    room::{
        outbox::{Message, Outbox, Stage, Unsent},
        state::Link,
    },
    seen::{Reading, Seen},
    sidebar::{Sidebar, notice_box},
    store,
    theme::{BAR_HEIGHT, Theme, title_tooltip},
    tiles::{DragLabel, Dragged},
};
use anyhow::{Error, Result};
use async_channel::{Receiver, Sender};
use futures::{
    FutureExt,
    channel::oneshot,
    future::{LocalBoxFuture, join_all},
    select_biased,
};
use gpui::{
    Anchor, AsyncApp, Context, Div, ElementId, Entity, EventEmitter, FontWeight, MouseButton, Rems,
    SharedString, Task, UniformListScrollHandle, WeakEntity, Window, div, prelude::*, rems, uniform_list,
};
use gpui_kit::component::{
    Disableable, IconName, Sizable,
    button::{Button, ButtonVariants},
    menu::ContextMenuExt,
    popover::Popover,
};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    ops::Range,
    sync::Arc,
    time::Duration,
};

/// A room changes many times in a row while its agents work.
const UPDATE_DELAY: Duration = Duration::from_secs(1);

/// The pauses before Hermes is asked again after a failure. Then the user has to do it.
const RETRIES: [u64; 4] = [2, 10, 60, 300];

/// How many of the most recent rooms are asked what goes on in them.
const LOOKED_AT: usize = 20;

/// Each row has two lines.
const ROW_HEIGHT: Rems = rems(3.);

/// How often the times are drawn again.
const TICK: Duration = Duration::from_secs(30);

pub enum GroupsEvent {
    Open(RoomRef),
    /// The user wants to delete this room, and is to be asked first.
    Delete(RoomRef),
    /// The user wants everything to be tried again now.
    Refresh,
    /// A machine was connected or lost, or says something else about itself.
    MachinesChanged,
    /// Something happened to the message that is on its way to this room.
    Sending(RoomId),
    /// This room is being renamed, changed or deleted, or that ended.
    Changed(RoomId),
    /// There is something else to say below the list.
    Noticed,
    /// Hermes has deleted this room, because the user wanted that here.
    Deleted(RoomKey),
}

/// Whether what was just changed is on the disk. It is saved also if nobody waits for it.
pub type Saving = LocalBoxFuture<'static, store::Saved>;

/// What the app has begun and has to go on with after a crash. There is no secret in it.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Unfinished {
    /// Groups of several machines that may be incomplete.
    plans: Vec<Plan>,
    /// Messages that Hermes may not have, by their room.
    unsent: BTreeMap<RoomId, Unsent>,
    /// When this app last let a room ask an agent of another machine, by both.
    seated: BTreeMap<String, f64>,
    /// When this app renamed a room or gave it other agents, and the last change before that.
    renamed: BTreeMap<RoomId, (f64, f64)>,
}

impl Unfinished {
    /// Takes over each part that this version can read, and says whether that is all.
    pub fn read(text: &[u8]) -> (Self, bool) {
        let mut all = serde_json::from_slice::<serde_json::Map<String, Value>>(text).ok();
        let mut is_whole = all.is_some();
        let mut part = |name| all.as_mut().and_then(|all| all.remove(name)).unwrap_or_default();
        let known = Self {
            plans: readable_list(part("plans"), &mut is_whole),
            unsent: readable_map(part("unsent"), RoomId::new, &mut is_whole),
            seated: readable_map(part("seated"), |both| both, &mut is_whole),
            renamed: readable_map(part("renamed"), RoomId::new, &mut is_whole),
        };
        // A later version may have saved more.
        (known, is_whole && all.is_some_and(|rest| rest.is_empty()))
    }
}

/// The entries of a list that can be read, one by one. If there are others, it isn't `is_whole`.
fn readable_list<T: DeserializeOwned>(list: Value, is_whole: &mut bool) -> Vec<T> {
    *is_whole &= list.is_array() || list.is_null();
    let list = list.as_array().into_iter().flatten().map(T::deserialize);
    list.inspect(|it| *is_whole &= it.is_ok()).flatten().collect()
}

/// The same with names.
fn readable_map<Name: Ord, T: DeserializeOwned>(
    map: Value,
    name_of: impl Fn(String) -> Name,
    is_whole: &mut bool,
) -> BTreeMap<Name, T> {
    *is_whole &= map.is_object() || map.is_null();
    let map = map
        .as_object()
        .into_iter()
        .flatten()
        .map(|(name, it)| Ok((name_of(name.clone()), T::deserialize(it)?)));
    map.inspect(|it: &serde_json::Result<_>| *is_whole &= it.is_ok()).flatten().collect()
}

struct Machine {
    id: SharedString,
    name: SharedString,
    /// There is none while the machine isn't connected.
    gateway: Option<Arc<Gateway>>,
    /// The login of this connection.
    session: Option<Session>,
    /// The profiles that are shown.
    shown: Vec<ProfileId>,
    /// Whether its Hermes knows groups, once that is known.
    has_groups: Option<bool>,
    /// Whether it can rename and delete them.
    can_change: bool,
    /// Whether it can give them other agents.
    can_change_agents: bool,
    /// Whether its groups have a purpose and notes.
    has_notes: bool,
    /// Whether it can ask agents of the machines that it has saved.
    asks_saved: bool,
    installation: String,
    rooms: Vec<Room>,
    /// Why the last question failed. The rooms are older then.
    error: Option<SharedString>,
    is_loading: bool,
    changed: Sender<Changed>,
    asking: Task<()>,
}

impl Machine {
    fn connection(&self, cx: &gpui::App) -> Option<Connection> {
        let (gateway, session) = (self.gateway.clone()?, self.session.clone()?);
        Some(Connection { gateway, session, background: cx.background_executor().clone() })
    }
}

/// What Hermes should be asked about again.
enum Changed {
    All,
    Rooms(Vec<RoomId>),
}

/// The rooms of a machine, as they were read.
struct Listed {
    rooms: Vec<Room>,
    /// The rooms of these profiles couldn't be read.
    unread: Vec<ProfileId>,
}

impl Listed {
    /// Whether a room that was there before is gone now.
    fn has_no(&self, room: &Room) -> bool {
        // The rooms that couldn't be read aren't gone.
        !self.unread.contains(&room.key.profile) && !self.rooms.iter().any(|it| it.key.id == room.key.id)
    }
}

pub struct Groups {
    /// It knows how wide the list is, and which profiles there are.
    sidebar: Entity<Sidebar>,
    machines: Vec<Machine>,
    /// The rooms of all machines, the most recent first.
    rows: Vec<Room>,
    /// What goes on in the rooms, by their id.
    statuses: HashMap<RoomId, Status>,
    /// The rooms in tiles, which ask for themselves.
    open: HashSet<RoomId>,
    in_view: HashSet<RoomId>,
    seen: Seen,
    unfinished: Unfinished,
    outbox: Outbox,
    /// The agents of other machines whose permission is being renewed, or when that failed, by room and member.
    renewals: HashMap<String, Option<f64>>,
    /// The plans that are being worked on.
    active: HashSet<RoomId>,
    selected: Option<RoomKey>,
    changes: Changes,
    /// The purposes and notes that the user changes, or didn't save yet.
    notes: HashMap<RoomId, Entity<Notes>>,
    /// The room whose menu was opened last. Its tooltip would cover the menu.
    menu: Option<RoomId>,
    /// What didn't work, which is said below the list.
    notice: Option<SharedString>,
    new: Option<Entity<NewGroup>>,
    is_choosing: bool,
    scroll: UniformListScrollHandle,
}

impl Groups {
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
        let mut unfinished = store::unfinished_groups();
        unfinished.plans.retain(|plan| !plan.is_over(now()));
        Self {
            sidebar,
            machines: Vec::new(),
            rows: Vec::new(),
            statuses: HashMap::new(),
            open: HashSet::new(),
            in_view: HashSet::new(),
            seen: store::seen_groups().unwrap_or_default(),
            outbox: Outbox::load(unfinished.unsent.clone()),
            unfinished,
            renewals: HashMap::new(),
            active: HashSet::new(),
            selected: None,
            changes: Changes::default(),
            notes: HashMap::new(),
            menu: None,
            notice: None,
            new: None,
            is_choosing: false,
            scroll: UniformListScrollHandle::new(),
        }
    }

    /// Whether any Hermes that is connected knows groups. If the page `is_open`, it stays while a connection
    /// is lost, and it is there in any case for a message that the user has to decide about.
    pub fn is_available(&self, is_open: bool) -> bool {
        self.machines.iter().any(|it| it.has_groups == Some(true) && (is_open || it.gateway.is_some()))
            || self.rows.iter().any(|room| self.is_undecided(room))
    }

    /// How many rooms have the dot for something new.
    pub fn unread(&self) -> usize {
        self.rows.iter().filter(|room| Sidebar::has_dot(self.status(room), self.is_missed(room))).count()
    }

    fn status(&self, room: &Room) -> Status {
        // What the user wrote comes first. The room shows the rest too.
        let status = self.statuses.get(&room.key.id).filter(|_| !self.is_undecided(room));
        status.copied().unwrap_or(Status::Idle)
    }

    fn is_missed(&self, room: &Room) -> bool {
        !self.in_view.contains(&room.key.id)
            && (self.is_undecided(room)
                || self.seen.is_missed(&room.seen_key(), room.updated_at, Reading::default()))
    }

    fn machine(&mut self, id: &SharedString) -> Option<&mut Machine> {
        self.machines.iter_mut().find(|machine| machine.id == *id)
    }

    fn known_machine(&mut self, id: &SharedString) -> &mut Machine {
        let index = self.machines.iter().position(|machine| machine.id == *id).unwrap_or_else(|| {
            self.machines.push(Machine {
                id: id.clone(),
                name: SharedString::default(),
                gateway: None,
                session: None,
                shown: Vec::new(),
                has_groups: None,
                can_change: false,
                can_change_agents: false,
                has_notes: false,
                asks_saved: false,
                installation: String::new(),
                rooms: Vec::new(),
                error: None,
                is_loading: false,
                changed: async_channel::unbounded().0,
                asking: Task::ready(()),
            });
            self.machines.len() - 1
        });
        &mut self.machines[index]
    }

    pub fn name_of(&self, id: &SharedString) -> Option<SharedString> {
        self.machines.iter().find(|machine| machine.id == *id).map(|machine| machine.name.clone())
    }

    /// The name of a machine, if the app has others too, or `has_others` says that there are some.
    pub fn name_among_others(
        &self,
        id: &SharedString,
        has_others: bool,
        cx: &gpui::App,
    ) -> Option<SharedString> {
        let has_others = has_others || self.sidebar.read(cx).has_machines();
        self.name_of(id).filter(|name| has_others && !name.is_empty())
    }

    /// The name of the machine that an agent is on, if this app knows it.
    pub fn name_of_installation(&self, installation: &str) -> Option<SharedString> {
        let mut machines =
            self.machines.iter().filter(|machine| !installation.is_empty() && !machine.name.is_empty());
        machines.find(|machine| machine.installation == installation).map(|machine| machine.name.clone())
    }

    /// The machine that has an agent of another one, and its connection.
    pub fn lender(&self, installation: &str) -> Option<(SharedString, Arc<Gateway>)> {
        let mut machines = self.machines.iter().filter(|it| !installation.is_empty() && it.gateway.is_some());
        let machine = machines.find(|machine| machine.installation == installation)?;
        Some((machine.id.clone(), machine.gateway.clone()?))
    }

    /// Whether the machine with a room can look for an agent among the machines that it has saved.
    pub fn asks_saved(&self, room: &RoomKey) -> bool {
        self.machines.iter().any(|machine| machine.id == room.machine && machine.asks_saved)
    }

    fn connections(&self, cx: &gpui::App) -> Machines<Connection> {
        let machines = self.machines.iter();
        machines.filter_map(|machine| Some((machine.id.clone(), machine.connection(cx)?))).collect()
    }

    /// Takes over the machines and their profiles that are shown.
    pub fn set_profiles(
        &mut self,
        shown: Vec<(SharedString, SharedString, Vec<ProfileId>)>,
        cx: &mut Context<Self>,
    ) {
        let mut has_changed = false;
        for machine in &mut self.machines {
            if !shown.iter().any(|(id, ..)| *id == machine.id) && !machine.shown.is_empty() {
                machine.shown.clear();
                has_changed = true;
            }
        }
        for (id, name, profiles) in shown {
            let machine = self.known_machine(&id);
            has_changed |= machine.name != name || machine.shown != profiles;
            (machine.name, machine.shown) = (name, profiles);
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
        let (gateway, session) = connection.unzip();
        let (changed, changes) = async_channel::unbounded();
        let asking = match &gateway {
            Some(gateway) => {
                let (id, gateway) = (id.clone(), gateway.clone());
                cx.spawn(async move |this, cx| follow(this, id, gateway, changes, cx).await)
            }
            None => Task::ready(()),
        };
        let machine = self.known_machine(id);
        machine.is_loading = gateway.is_some();
        (machine.gateway, machine.session) = (gateway, session);
        (machine.changed, machine.asking) = (changed, asking);
        // Nobody says when the work of these ends.
        let ids: Vec<_> = machine.rooms.iter().map(|room| room.key.id.clone()).collect();
        self.statuses.retain(|id, _| !ids.contains(id));
        self.arrange(cx);
        cx.emit(GroupsEvent::MachinesChanged);
    }

    pub fn remove_machine(&mut self, id: &SharedString, cx: &mut Context<Self>) {
        self.drop_notes(id, cx);
        self.machines.retain(|machine| machine.id != *id);
        self.arrange(cx);
    }

    /// Marks the active room, and takes over which ones are open and seen.
    pub fn set_open(
        &mut self,
        active: Option<RoomKey>,
        open: HashSet<RoomId>,
        in_view: HashSet<RoomId>,
        cx: &mut Context<Self>,
    ) {
        if (&self.selected, &self.open, &self.in_view) != (&active, &open, &in_view) {
            (self.selected, self.open, self.in_view) = (active, open, in_view);
            self.mark_seen();
            cx.notify();
        }
    }

    /// Remembers that the user sees what is in the rooms in view.
    fn mark_seen(&mut self) {
        let before = self.seen.clone();
        let in_view = self.rows.iter().filter(|room| self.in_view.contains(&room.key.id));
        // Nobody knows which Hermes a lost one belongs to.
        for room in in_view.filter(|room| !room.is_lost()) {
            self.seen.mark(&room.seen_key(), room.updated_at);
        }
        if self.seen != before {
            store::save_seen_groups(self.seen.clone());
        }
    }

    /// Hermes says that rooms of a machine changed, and maybe which.
    pub fn update_soon(&mut self, id: &SharedString, payload: &Value) {
        let Some(machine) = self.machine(id) else { return };
        let changed = match payload["room_ids"].as_array() {
            Some(ids) => Changed::Rooms(ids.iter().filter_map(Value::as_str).map(RoomId::new).collect()),
            None => Changed::All,
        };
        machine.changed.try_send(changed).ok();
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        self.notice = None;
        for machine in self.machines.iter_mut().filter(|machine| machine.gateway.is_some()) {
            machine.is_loading = machine.has_groups != Some(false);
            machine.changed.try_send(Changed::All).ok();
        }
        cx.emit(GroupsEvent::Refresh);
        cx.notify();
    }

    /// Takes over what `groups.state` says about a room, whoever asked.
    pub fn take_state(&mut self, key: &RoomKey, state: &Value, cx: &mut Context<Self>) {
        if self.changes.is_deleted(&key.id) {
            return;
        }
        let status = rooms::status(state);
        let has_changed = self.statuses.insert(key.id.clone(), status) != Some(status);
        let room = Room::parse(&key.machine, &key.profile, &state["room"]);
        let Some(machine) = self.machine(&key.machine) else { return };
        let mut is_new = false;
        if let Some(room) = room {
            let old = machine.rooms.iter_mut().find(|old| old.key.id == room.key.id);
            is_new = old.as_deref() != Some(&room);
            match old {
                Some(old) => *old = room,
                None => machine.rooms.push(room),
            }
        }
        if is_new {
            self.arrange(cx);
        } else if has_changed {
            cx.notify();
        }
    }

    /// A room was ended. Other connections to the same machine have it no more either.
    pub fn room_gone(&mut self, key: &RoomKey, cx: &mut Context<Self>) {
        let rooms = self.machines.iter().filter(|machine| machine.id == key.machine).flat_map(|it| &it.rooms);
        let Some(authority) = rooms.filter(|it| it.key.id == key.id).map(|it| it.authority.clone()).next()
        else {
            return;
        };
        for machine in &mut self.machines {
            machine.rooms.retain(|room| room.key.id != key.id || room.authority != authority);
        }
        self.statuses.remove(&key.id);
        self.arrange(cx);
    }

    /// Whether the list has a room. Those of hidden profiles are hidden with them, wherever they are stored.
    fn is_shown(&self, machine: &Machine, room: &Room, all: &[ProfileId]) -> bool {
        let own = room.members.iter().filter(|member| member.peer.is_none()).map(|member| &member.profile);
        let mut profiles = own.chain([&room.key.profile]).filter(|profile| all.contains(profile)).peekable();
        profiles.peek().is_none() && !machine.shown.is_empty()
            || profiles.any(|profile| machine.shown.contains(profile))
    }

    /// Puts the rooms of all machines into one list.
    fn arrange(&mut self, cx: &mut Context<Self>) {
        let sidebar = self.sidebar.read(cx);
        let mut shown = Vec::new();
        for machine in &self.machines {
            let all = sidebar.profiles(&machine.id);
            shown.extend(machine.rooms.iter().filter(|room| self.is_shown(machine, room, &all)));
        }
        let is_connected = |id: &SharedString| {
            self.machines.iter().any(|machine| machine.id == *id && machine.gateway.is_some())
        };
        self.rows = rooms::merge(shown.into_iter(), is_connected);
        self.changes.hold(&mut self.rows);
        change::keep_places(&mut self.rows, &self.unfinished.renamed);
        // The words of the user can be reached even if their room can't.
        let is_known = |id: &RoomId| self.machines.iter().flat_map(|it| &it.rooms).any(|it| it.key.id == *id);
        let lost = self.outbox.undecided().filter_map(|message| message.unsent.room.clone());
        let mut lost: Vec<_> = lost.filter(|it| !is_known(&it.room.id)).map(Room::lost).collect();
        lost.sort_by(|one, other| one.key.id.cmp(&other.key.id));
        self.rows.splice(0..0, lost);
        self.mark_seen();
        cx.notify();
    }

    fn answered(&mut self, id: &SharedString, mut answer: Result<Listed>, cx: &mut Context<Self>) -> bool {
        if let Ok(listed) = &mut answer {
            listed.rooms.retain(|room| !self.changes.is_deleted(&room.key.id));
        }
        let old = self.machine(id).map(|machine| machine.rooms.clone()).unwrap_or_default();
        for room in old.iter().filter(|room| answer.as_ref().is_ok_and(|it| it.has_no(room))) {
            self.room_gone(&room.key, cx);
        }
        let Some(machine) = self.machine(id) else { return false };
        machine.is_loading = false;
        machine.error = None;
        let mut can_pass = false;
        match answer {
            Ok(listed) => {
                machine.has_groups = Some(true);
                // The rooms that couldn't be read aren't gone.
                let old = std::mem::take(&mut machine.rooms);
                let is_unread = |room: &Room| listed.unread.contains(&room.key.profile);
                machine.rooms = old.into_iter().filter(is_unread).collect();
                machine.rooms.extend(listed.rooms);
                if !listed.unread.is_empty() {
                    let names = listed.unread.join(", ");
                    machine.error = Some(format!("Couldn't read the groups of {names}.").into());
                    can_pass = true;
                }
                let mut is_new = false;
                for authority in machine.rooms.iter().map(|room| room.authority.clone()).collect::<Vec<_>>() {
                    is_new |= self.seen.add_machine(&authority, now());
                }
                if is_new {
                    store::save_seen_groups(self.seen.clone());
                }
            }
            Err(error) if gateway::is_unknown(&error) => {
                machine.has_groups = Some(false);
                machine.rooms.clear();
            }
            Err(error) => {
                let refusal = error.downcast_ref::<Refusal>();
                // Who refuses it knows it.
                if refusal.is_some() {
                    machine.has_groups.get_or_insert(true);
                }
                can_pass = refusal
                    .is_none_or(|it| !matches!(it.message.as_str(), "permission_denied" | "invalid_params"));
                machine.error = Some(format!("Couldn't read the groups. {}", reason(&error)).into());
            }
        }
        self.arrange(cx);
        can_pass
    }

    /// The rooms whose status is asked for: those that changed, or the most recent ones. The open ones ask
    /// for themselves.
    fn to_look_at(&self, id: &SharedString, changed: Option<&HashSet<RoomId>>) -> Vec<RoomKey> {
        let rooms =
            self.rows.iter().filter(|room| room.key.machine == *id && !self.open.contains(&room.key.id));
        let rooms = rooms.filter(|room| changed.is_none_or(|changed| changed.contains(&room.key.id)));
        let rooms = rooms.filter(|room| !room.is_lost());
        rooms.take(LOOKED_AT).map(|room| room.key.clone()).collect()
    }

    /// The rooms of these that the list doesn't have.
    fn unknown(&self, id: &SharedString, changed: &HashSet<RoomId>) -> HashSet<RoomId> {
        let machine = self.machines.iter().find(|machine| machine.id == *id);
        let is_known = |id: &RoomId| machine.is_some_and(|it| it.rooms.iter().any(|it| it.key.id == *id));
        changed.iter().filter(|id| !is_known(id)).cloned().collect()
    }

    pub fn outbox(&self) -> &Outbox {
        &self.outbox
    }

    /// Changes what is known of the message to a room that is on its way, on the disk too.
    pub fn change_outbox<T>(
        &mut self,
        room: &RoomId,
        change: impl FnOnce(&mut Outbox) -> T,
        cx: &mut Context<Self>,
    ) -> T {
        let result = self.change_message(room, change, cx);
        if self.outbox.saved() != self.unfinished.unsent {
            drop(self.save_unfinished());
        }
        result
    }

    /// The same before a step that has to wait until this is on the disk. It is always written, also if nothing is new:
    /// what is in memory may have failed to get there before.
    pub fn keep_outbox<T>(
        &mut self,
        room: &RoomId,
        change: impl FnOnce(&mut Outbox) -> T,
        cx: &mut Context<Self>,
    ) -> (T, Saving) {
        let result = self.change_message(room, change, cx);
        (result, self.save_unfinished())
    }

    fn change_message<T>(
        &mut self,
        room: &RoomId,
        change: impl FnOnce(&mut Outbox) -> T,
        cx: &mut Context<Self>,
    ) -> T {
        let before = self.outbox.state(room);
        let result = change(&mut self.outbox);
        // Each answer about a room in view comes here, and most say nothing new.
        if self.outbox.state(room) != before {
            self.arrange(cx);
            cx.emit(GroupsEvent::Sending(room.clone()));
        }
        result
    }

    /// Whether the user has to decide what becomes of a message to a room.
    fn is_undecided(&self, room: &Room) -> bool {
        self.outbox.get(&room.key.id).is_some_and(Message::is_undecided)
    }

    /// Tries once more to save the messages, if there are any that Hermes may not have.
    pub fn save_again(&mut self) -> Option<Saving> {
        (!self.outbox.saved().is_empty()).then(|| self.save_unfinished())
    }

    /// The groups whose messages end with the app if the disk has only this, and those where only their files do.
    pub fn only_here(&self, disk: &Unfinished) -> [Vec<SharedString>; 2] {
        let (words, files) = self.outbox.only_here(&disk.unsent);
        [words, files].map(|messages| {
            let title = |room: &RoomRef| self.title_of(room);
            let titles = messages.iter().map(|it| it.unsent.room.as_ref().map_or("A group".into(), title));
            let mut titles = titles.collect::<Vec<_>>();
            titles.sort();
            titles
        })
    }

    fn save_unfinished(&mut self) -> Saving {
        self.unfinished.unsent = self.outbox.saved();
        store::save_unfinished_groups(store::groups_file(), self.unfinished.clone()).boxed_local()
    }

    /// When this app last let a room ask an agent of another machine.
    pub fn seated_at(&self, room: &RoomId, member: &MemberId) -> f64 {
        self.unfinished.seated.get(&format!("{room}/{member}")).copied().unwrap_or(0.)
    }

    pub fn set_seated(&mut self, room: &RoomId, member: &MemberId) {
        let now = now();
        self.unfinished.seated.retain(|_, time| now - *time < 86_400.);
        self.unfinished.seated.insert(format!("{room}/{member}"), now);
        // If this is lost, the permission is only renewed once more.
        drop(self.save_unfinished());
    }

    /// Makes a group. This goes on if nobody waits for it.
    fn make(&mut self, plan: Plan, cx: &mut Context<Self>) {
        let machines = self.connections(cx);
        self.active.insert(plan.room.clone());
        cx.spawn(async move |this, cx| {
            let mut plan = plan;
            let app = cx.clone();
            let save = async |plan: &Plan| {
                let saving = this.update(&mut app.clone(), |this, _| this.keep_plan(plan.clone()));
                saving.map_err(|_| Unsaved("the app is closing".into()))?.await.map_err(Unsaved)
            };
            let result = setup::make(&mut plan, &machines, save).await;
            this.update(cx, |this, cx| this.made(plan, result, cx)).ok();
        })
        .detach();
    }

    fn made(&mut self, plan: Plan, result: Result<Room, Failure>, cx: &mut Context<Self>) {
        self.active.remove(&plan.room);
        match result {
            // A seat goes on while the usual connection is lost and comes back, which nobody would hear of any more.
            Err(Failure::Undone { is_left: true, .. }) => self.clean_up(&plan.home.machine, cx),
            _ => self.forget_plan(&plan.room),
        }
        let failure = match result {
            Ok(room) => {
                for guest in &plan.guests {
                    self.set_seated(&plan.room, &guest.member);
                }
                self.seen.add_machine(&room.authority, now());
                // The user may be choosing the agents of another one meanwhile.
                if self.is_making(&plan, cx) {
                    self.is_choosing = false;
                    self.new = None;
                }
                let opened = room.to_ref();
                if let Some(machine) = self.machine(&room.key.machine) {
                    machine.rooms.retain(|it| it.key.id != room.key.id);
                    machine.rooms.push(room);
                }
                self.arrange(cx);
                return cx.emit(GroupsEvent::Open(opened));
            }
            Err(failure) => failure,
        };
        let name = |id: &SharedString| self.name_of(id).unwrap_or_else(|| "the other machine".into());
        let home = name(&plan.home.machine);
        let guest = |guest: &Option<Place>| guest.as_ref().map_or(home.clone(), |it| name(&it.machine));
        let is_saved = |place: &Option<Place>| {
            plan.guests.iter().any(|it| it.saved.is_some() && Some(&it.place) == place.as_ref())
        };
        let text = match &failure {
            Failure::Unknown(error) => {
                format!("{} The group may be there already. To try again makes no second one.", reason(error))
            }
            Failure::Refused(error) => format!("There is no group. {}", reason(error)),
            Failure::Undone { error, guest: at, is_left, is_noted } => {
                let refused = error.downcast_ref::<Refusal>().map(code);
                let why = match refused {
                    Some("peer_unreachable") => format!("{home} can't reach {}.", guest(at)),
                    Some(why) if is_saved(at) => format!("{}: {}.", guest(at), saved::problem(why, &home)),
                    // That was this computer, and none of the machines.
                    _ if error.is::<Unsaved>() => reason(error),
                    _ => format!("{}: {}", guest(at), reason(error)),
                };
                let left = match (is_left, is_noted) {
                    (true, true) => {
                        "What is left of the group is removed when all its machines are connected."
                    }
                    (true, false) => {
                        "What is left of the group is removed when all its machines are connected. Keep the app open \
                         until then, since it can't save that on this computer."
                    }
                    (false, _) => "Nothing is left of the group.",
                };
                format!("{why} {left}")
            }
        };
        let is_unreachable = matches!(&failure, Failure::Undone { error, guest, .. }
            if error.downcast_ref::<Refusal>().is_some_and(|it| is_saved(guest) || code(it) == "peer_unreachable"));
        match (&self.new, self.is_making(&plan, cx)) {
            (Some(new), true) => new.update(cx, |new, cx| {
                let again = matches!(failure, Failure::Unknown(_)).then(|| plan.clone());
                new.failed(text.into(), again, is_unreachable.then_some(plan.home.machine), cx);
            }),
            _ => {
                self.notice = Some(format!("Couldn't make “{}”. {text}", plan.name).into());
            }
        }
        cx.notify();
    }

    /// Whether the user still waits for this group.
    fn is_making(&self, plan: &Plan, cx: &gpui::App) -> bool {
        self.is_choosing && self.new.as_ref().is_some_and(|new| new.read(cx).is_making(&plan.room))
    }

    fn keep_plan(&mut self, plan: Plan) -> Saving {
        self.unfinished.plans.retain(|it| it.room != plan.room);
        self.unfinished.plans.push(plan);
        self.save_unfinished()
    }

    fn forget_plan(&mut self, room: &RoomId) {
        let before = self.unfinished.plans.len();
        self.unfinished.plans.retain(|plan| plan.room != *room);
        if self.unfinished.plans.len() != before {
            // If this is lost, `clean_up` looks at the group once more after the next start, and finds it done.
            drop(self.save_unfinished());
        }
    }

    /// Goes on with what an earlier try to make a group left behind, as far as its machines are connected.
    fn clean_up(&mut self, machine: &SharedString, cx: &mut Context<Self>) {
        let machines = self.connections(cx);
        for plan in self.unfinished.plans.clone() {
            let is_needed = plan.machines().any(|it| it == machine) && !self.active.contains(&plan.room);
            if !is_needed || !machines.contains_key(&plan.home.machine) {
                continue;
            }
            self.active.insert(plan.room.clone());
            let machines = machines.clone();
            cx.spawn(async move |this, cx| {
                let is_done = setup::clean(&plan, &machines).await;
                this.update(cx, |this, _| {
                    this.active.remove(&plan.room);
                    if is_done {
                        this.forget_plan(&plan.room);
                        // The list may have got the group before it was removed.
                        let home = this.machines.iter().find(|machine| machine.id == plan.home.machine);
                        if let Some(home) = home.filter(|_| plan.is_given_up) {
                            home.changed.try_send(Changed::All).ok();
                        }
                    }
                })
                .ok();
            })
            .detach();
        }
    }

    /// Whether a group is being made or changed, or a message for one is on its way.
    pub fn is_busy(&self) -> bool {
        !self.active.is_empty()
            || self.changes.is_any_going()
            || self.renewals.values().any(Option::is_none)
            || self.outbox.is_sending()
    }

    /// When the permission to ask an agent couldn't be renewed. The outer one is missing if that wasn't tried
    /// since, and the inner one while it is.
    pub fn renewal(&self, room: &RoomId, member: &MemberId) -> Option<Option<f64>> {
        self.renewals.get(&format!("{room}/{member}")).copied()
    }

    /// Renews the permission to ask an agent that is in the room already.
    pub fn renew_seat(
        &mut self,
        room: Room,
        member: &MemberId,
        cx: &mut Context<Self>,
    ) -> oneshot::Receiver<()> {
        let key = format!("{}/{member}", room.key.id);
        self.renewals.insert(key.clone(), None);
        let seat = self.seat(room, member, false, None, cx);
        let this = cx.weak_entity();
        let mut app = cx.to_async();
        let renew = async move {
            let result = seat.await;
            this.update(&mut app, |this, _| {
                if result.is_err() {
                    this.renewals.insert(key, Some(now()));
                }
            })
            .ok();
        };
        to_the_end(renew, |renew| cx.foreground_executor().spawn(renew).detach())
    }

    /// Lets a room ask an agent of another machine, because the user wants that, or once more. If it
    /// `is_first`, the agent isn't in the room yet. If it joined over a machine that is saved at the one with the room,
    /// `link` says over which and why it can't be asked now.
    pub fn seat(
        &self,
        room: Room,
        member: &MemberId,
        is_first: bool,
        link: Option<Link>,
        cx: &mut Context<Self>,
    ) -> Task<Result<()>> {
        let machines = self.connections(cx);
        let home = machines.get(&room.key.machine).cloned();
        let home_name = self.name_of(&room.key.machine).unwrap_or_else(|| "the machine of the group".into());
        let plan = self.unfinished.plans.iter().find(|plan| plan.room == room.key.id);
        let planned = plan.and_then(|plan| plan.guests.iter().find(|guest| guest.member == *member));
        let is_planned = planned.is_some();
        let planned = planned.and_then(|guest| guest.saved.clone());
        // One that was removed there may be saved again, with another id.
        let known = match &link {
            Some(link) => (link.reason != "machine_removed").then(|| link.connection.clone()),
            None => planned.filter(|_| is_first),
        };
        let pinned = room.member(member).cloned();
        let guest = room.member(member).and_then(|member| {
            let peer = member.peer.as_ref()?;
            let (machine, _) = self.lender(&peer.installation)?;
            Some(Guest {
                place: Place { machine, profile: member.profile.clone() },
                member: member.id.clone(),
                installation: peer.installation.clone(),
                digest: peer.digest.clone(),
                saved: None,
            })
        });
        // One that was to join over an address still does, if its machine is there.
        let has_way = known.is_some() || is_planned && link.is_none() && guest.is_some();
        let looks = !has_way && (is_first || link.is_some()) && self.asks_saved(&room.key);
        cx.spawn(async move |this, cx| {
            let lost = || anyhow::anyhow!("Its machine isn't connected in this app.");
            let (Some(home), Some(pinned)) = (home, pinned) else { return Err(lost()) };
            let mut connection = known;
            let mut problem = None;
            if let (true, Some(peer)) = (looks, &pinned.peer) {
                let profile = std::slice::from_ref(&pinned.profile);
                if let Ok(saved) = saved::ask(&home, &room.key.profile, profile).await {
                    connection =
                        saved.way(&peer.installation, &pinned.profile).map(|(connection, _)| connection);
                    problem = Some(saved.problem(&peer.installation, &home_name));
                }
            }
            if let Some(connection) = connection {
                let seat = setup::seat_saved(&home, &room, &pinned.id, &connection, is_first).await;
                return seat.map_err(|error| match error.downcast_ref::<Refusal>() {
                    Some(refusal) => anyhow::anyhow!("{}.", saved::problem(code(refusal), &home_name)),
                    None => error,
                });
            }
            let problem = problem.map(|problem| anyhow::anyhow!("{problem}."));
            // One that joined over a saved machine may have no public address.
            let Some(guest) = guest.filter(|_| link.is_none()) else {
                return Err(problem.unwrap_or_else(lost));
            };
            let lender = machines.get(&guest.place.machine).ok_or_else(lost)?;
            // A failure takes nothing back: the room may still have an older grant that works.
            let seat = setup::seat(&home, lender, &room, &guest, is_first).await;
            seat.map_err(|error| match error.is::<setup::Changed>() {
                true => problem.unwrap_or(error),
                false => error,
            })?;
            this.update(cx, |this, _| {
                this.renewals.remove(&format!("{}/{}", room.key.id, guest.member));
                this.set_seated(&room.key.id, &guest.member);
            })
        })
    }

    pub fn choose(&mut self, is_choosing: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_choosing == is_choosing {
            return;
        }
        self.is_choosing = is_choosing;
        cx.notify();
        if !is_choosing {
            // What is being made goes on, and says below the list if it fails.
            return self.new = None;
        }
        self.notice = None;
        let sidebar = self.sidebar.read(cx);
        let machines = self.machines.iter().map(|machine| new::Source {
            id: machine.id.clone(),
            name: machine.name.clone(),
            connection: machine.connection(cx).filter(|_| machine.has_groups != Some(false)),
            is_old: machine.has_groups == Some(false),
            shown: machine.shown.clone(),
            all: sidebar.profiles(&machine.id),
        });
        let machines = machines.collect();
        let new = cx.new(|cx| NewGroup::new(machines, window, cx));
        cx.subscribe_in(&new, window, |this, _, event, window, cx| match event {
            NewGroupEvent::Make(plan) => this.make(Plan::clone(plan), cx),
            NewGroupEvent::Close => this.choose(false, window, cx),
        })
        .detach();
        self.new = Some(new);
    }

    /// Why some of the rooms are missing or old, a line for each reason.
    fn problems(&self, has_machines: bool) -> Vec<String> {
        let machines = self.machines.iter().filter(|machine| machine.has_groups == Some(true));
        let problem = |machine: &Machine| {
            let text = match (&machine.gateway, &machine.error) {
                (None, _) => "Not connected. New messages come when the connection is back.".to_owned(),
                (Some(_), error) => error.as_ref()?.to_string(),
            };
            Some(if has_machines { format!("{}: {text}", machine.name) } else { text })
        };
        machines.filter_map(problem).collect()
    }

    fn header(&self, theme: Theme, cx: &mut Context<Self>) -> Div {
        let is_loading = self.machines.iter().any(|machine| machine.is_loading);
        let status = match (is_loading, self.rows.len()) {
            (true, _) => "Loading…".to_owned(),
            (false, 0) => String::new(),
            (false, count) => count.to_string(),
        };
        let refresh = Button::new("refresh").ghost().small().icon(IconName::RefreshCw).tooltip("Refresh");
        div()
            .flex()
            .flex_none()
            .items_center()
            .gap_1()
            .pl_4()
            .pr_2()
            .h(BAR_HEIGHT)
            .child(div().font_weight(FontWeight::SEMIBOLD).child("Groups"))
            .child(div().flex_1().min_w_0().truncate().pl_1().text_xs().text_color(theme.muted).child(status))
            .child(refresh.on_click(cx.listener(|this, _, _, cx| this.refresh(cx))))
            .child(self.new_button(cx))
    }

    fn new_button(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let is_connected = self.machines.iter().any(|it| it.has_groups == Some(true) && it.gateway.is_some());
        let button = Button::new("new-group").ghost().small().icon(IconName::Plus).tooltip("New group");
        let (this, new) = (cx.weak_entity(), self.new.clone());
        Popover::new("choose-agents")
            .anchor(Anchor::TopLeft)
            .trigger(button.disabled(!is_connected))
            .open(self.is_choosing)
            .on_open_change(move |is_open, window, cx| {
                this.update(cx, |this, cx| this.choose(*is_open, window, cx)).ok();
            })
            .content(move |_, _, _| div().children(new.clone()))
    }

    fn row(
        &self,
        index: usize,
        room: &Room,
        theme: Theme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let status = self.status(room);
        let names =
            room.members.iter().map(|member| member.called.to_string()).collect::<Vec<_>>().join(", ");
        let machine = self.name_of(&room.key.machine).filter(|_| self.sidebar.read(cx).has_machines());
        let message = self.outbox.get(&room.key.id).filter(|message| message.is_undecided());
        let about = match machine {
            // Nothing else is known of it.
            _ if room.is_lost() => {
                message.and_then(|message| rooms::clean(message.text())).unwrap_or_default()
            }
            // The names of its members say it otherwise.
            Some(machine) if !room.has_peers() => format!("{machine} · {names}"),
            _ => names,
        };
        let tooltip = format!("{}\n{about}", room.name).into();
        let time = div().flex().flex_none().justify_end().min_w(rems(1.875)).text_xs();
        let time = match status {
            _ if let Some(message) = message => {
                let text = if message.stage == Stage::Unsent { "Not sent" } else { "Unclear" };
                time.text_color(theme.warning).child(text)
            }
            Status::Working => time.text_color(theme.accent).child("Working"),
            Status::Waiting => time.text_color(theme.warning).child("Needs you"),
            _ => time
                .text_color(theme.muted)
                .children((room.updated_at > 0.).then(|| ago(room.updated_at, now()))),
        };
        let texts = div()
            .flex_1()
            .min_w_0()
            .child(div().truncate().line_height(rems(1.25)).child(room.name.clone()))
            .child(div().truncate().text_xs().line_height(rems(1.)).text_color(theme.muted).child(about));
        let content = div()
            // The tooltip belongs to the room, and must go when another one moves here.
            .id(ElementId::Name(room.key.id.text()))
            .when(self.menu.as_ref() != Some(&room.key.id), |it| it.tooltip(title_tooltip(tooltip)))
            .size_full()
            .flex()
            .items_center()
            .gap_2()
            .child(Sidebar::mark(status, self.is_missed(room), theme))
            .child(texts)
            .child(time);
        let is_selected = self.selected.as_ref().is_some_and(|key| key.id == room.key.id);
        let (opened, dragged, named) = (room.to_ref(), room.to_ref(), room.to_ref());
        let is_changing = self.changes.is_going(&room.key.id);
        let (groups, id) = (cx.entity(), room.key.id.clone());
        let label = room.name.clone();
        div()
            .id(index)
            .h(ROW_HEIGHT)
            .w_full()
            .px_2()
            .cursor_pointer()
            .on_drag(Dragged::Room(dragged), move |_, _, _, cx| {
                let label = label.clone();
                cx.new(|_| DragLabel(label))
            })
            .on_click(cx.listener(move |_, _, _, cx| cx.emit(GroupsEvent::Open(opened.clone()))))
            .on_hover(cx.listener(|this, is_hovered: &bool, _, cx| {
                if *is_hovered && this.menu.take().is_some() {
                    cx.notify();
                }
            }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, _, _, cx| {
                    this.menu = Some(id.clone());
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
                    .when(is_changing, |row| row.opacity(0.4))
                    .map(|row| match is_selected {
                        true => row.bg(theme.accent.opacity(0.14)),
                        false => row.hover(|style| style.bg(theme.hover)),
                    })
                    .child(content),
            )
            .context_menu(move |menu, _, cx| add_group_menu(menu, &groups, &named, cx))
    }

    /// The message below the list.
    fn notice(&self, theme: Theme, cx: &mut Context<Self>) -> Option<Div> {
        let text = self.notice.clone()?;
        let close = Button::new("close-notice").small().outline().label("OK");
        let close = close.on_click(cx.listener(|this, _, _, cx| {
            this.notice = None;
            cx.notify();
        }));
        Some(notice_box(theme, div().text_color(theme.error).child(text), vec![close]))
    }

    /// What is there instead of a list without rooms.
    fn nothing(&self, theme: Theme, cx: &mut Context<Self>) -> Div {
        let text = match self.sidebar.read(cx).hides_profiles() {
            true => "No groups with the profiles shown",
            false => "No groups yet",
        };
        let about = "In a group, you talk with several agents at once, and they see what the others say.";
        let new = Button::new("first-group").small().primary().label("New group");
        let new = new.on_click(cx.listener(|this, _, window, cx| this.choose(true, window, cx)));
        div()
            .flex()
            .flex_none()
            .flex_col()
            .gap_1()
            .px_4()
            .py_2()
            .text_color(theme.muted)
            .child(text)
            .child(div().text_xs().child(about))
            .child(div().flex().pt_2().child(new))
    }
}

impl EventEmitter<GroupsEvent> for Groups {}

impl Render for Groups {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::of(cx);
        let problems = self.problems(self.sidebar.read(cx).has_machines());
        let is_loading = self.machines.iter().any(|machine| machine.is_loading);
        let is_empty = self.rows.is_empty() && problems.is_empty() && !is_loading;
        let nothing = is_empty.then(|| self.nothing(theme, cx));
        let problems = problems
            .into_iter()
            .map(|problem| div().flex_none().px_4().pb_2().text_xs().text_color(theme.error).child(problem));
        let rows = uniform_list(
            "groups",
            self.rows.len(),
            cx.processor(move |this, range: Range<usize>, _, cx| {
                let rows = range.filter_map(|index| Some((index, this.rows.get(index)?)));
                rows.map(|(index, room)| this.row(index, room, theme, cx)).collect::<Vec<_>>()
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
            .children(self.change_notice(theme, cx))
    }
}

/// Starts something that goes on if nobody waits for its signal any more.
fn to_the_end(
    work: impl Future<Output = ()> + 'static,
    start: impl FnOnce(LocalBoxFuture<'static, ()>),
) -> oneshot::Receiver<()> {
    let (done, signal) = oneshot::channel();
    start(Box::pin(async move {
        work.await;
        done.send(()).ok();
    }));
    signal
}

/// Reads the rooms of a machine, and again when Hermes says that they changed. It never asks from time to
/// time.
async fn follow(
    this: WeakEntity<Groups>,
    id: SharedString,
    gateway: Arc<Gateway>,
    changes: Receiver<Changed>,
    cx: &mut AsyncApp,
) {
    let profiles = loop {
        let profiles = this.read_with(cx, |this, cx| this.sidebar.read(cx).profiles(&id));
        match profiles {
            Ok(profiles) if profiles.is_empty() => {
                // The list of chats is still being read.
                cx.background_executor().timer(Duration::from_millis(300)).await;
            }
            Ok(profiles) => break profiles,
            Err(_) => return,
        }
    };
    let mut tries = 0;
    let mut can_list_all = true;
    // The profile that all rooms are asked for with.
    let mut asked: Option<ProfileId> = None;
    // Rooms that change, but that the list can't have, such as those of another user.
    let mut unlisted: HashSet<RoomId> = HashSet::new();
    // Hermes says when something changes, so what is known of a room stays right.
    let mut has_events = false;
    let mut changed: Option<HashSet<RoomId>> = None;
    loop {
        let has_unknown = match &changed {
            Some(changed) => {
                let unknown = this.read_with(cx, |this, _| this.unknown(&id, changed)).unwrap_or_default();
                !unknown.is_subset(&unlisted)
            }
            None => true,
        };
        let mut is_failed = false;
        if has_unknown {
            let mut answer = Ok(());
            if asked.is_none() {
                match reach(&gateway, &profiles).await {
                    Ok((profile, capabilities)) => {
                        asked = Some(profile);
                        let take = |this: &mut Groups, cx: &mut Context<Groups>| {
                            let machine = this.known_machine(&id);
                            let installation = capabilities["authority_gateway_id"].as_str();
                            machine.installation = installation.unwrap_or_default().to_owned();
                            machine.can_change = change::can_change(&capabilities);
                            machine.can_change_agents = members::can_change(&capabilities);
                            machine.has_notes = notes::has_notes(&capabilities);
                            machine.asks_saved = agents::asks_saved(&capabilities);
                            // The page is there while the groups are still being read.
                            machine.has_groups.get_or_insert(true);
                            this.clean_up(&id, cx);
                            cx.emit(GroupsEvent::MachinesChanged);
                        };
                        if this.update(cx, take).is_err() {
                            return;
                        }
                    }
                    Err(error) => answer = Err(error),
                }
            }
            let answer = match (answer, &asked) {
                (Err(error), _) => Err(error),
                (Ok(()), asked) => {
                    let asked = asked.as_ref().unwrap_or(&profiles[0]);
                    list(&gateway, &id, &profiles, asked, &mut can_list_all).await
                }
            };
            let is_listed = answer.is_ok();
            let is_old = answer.as_ref().is_err_and(gateway::is_unknown);
            match this.update(cx, |this, cx| this.answered(&id, answer, cx)) {
                Ok(_) if is_old => return,
                Ok(can_pass) => is_failed = can_pass,
                Err(_) => return,
            }
            unlisted = match &changed {
                Some(changed) if is_listed => {
                    let unknown =
                        this.read_with(cx, |this, _| this.unknown(&id, changed)).unwrap_or_default();
                    unlisted.union(&unknown).cloned().collect()
                }
                Some(_) => unlisted,
                None => HashSet::new(),
            };
        }
        if !is_failed {
            tries = 0;
            let Ok(rooms) = this.read_with(cx, |this, _| this.to_look_at(&id, changed.as_ref())) else {
                return;
            };
            let states = join_all(rooms.iter().map(async |key| (key, read_state(&gateway, key).await))).await;
            // The list has a room that isn't there any more, so it is old.
            let is_final = |state: &Result<Value>| state.as_ref().is_err_and(is_final);
            let is_old = !has_unknown && states.iter().any(|(_, state)| is_final(state));
            for (key, state) in states {
                let Ok(state) = state else { continue };
                has_events |= state["change_events"] == true;
                // Without events, nobody would say when the work ends.
                if has_events && this.update(cx, |this, cx| this.take_state(key, &state, cx)).is_err() {
                    return;
                }
            }
            if is_old {
                changed = None;
                continue;
            }
        }
        let retry = RETRIES.get(tries).filter(|_| is_failed);
        tries += 1;
        let mut new = select_biased! {
            change = changes.recv().fuse() => match change {
                Ok(change) => Some(change),
                Err(_) => return,
            },
            _ = pause(retry.copied(), cx).fuse() => None,
        };
        if new.is_some() {
            cx.background_executor().timer(UPDATE_DELAY).await;
        }
        // Many changes ask once.
        let mut ids = HashSet::new();
        let mut is_all = new.is_none() || is_failed;
        while let Some(change) = new {
            match change {
                Changed::All => is_all = true,
                Changed::Rooms(rooms) => ids.extend(rooms),
            }
            new = changes.try_recv().ok();
        }
        changed = (!is_all).then_some(ids);
    }
}

/// Waits so many seconds, or forever.
async fn pause(seconds: Option<u64>, cx: &AsyncApp) {
    match seconds {
        Some(seconds) => cx.background_executor().timer(Duration::from_secs(seconds)).await,
        None => std::future::pending().await,
    }
}

async fn read_state(gateway: &Arc<Gateway>, key: &RoomKey) -> Result<Value> {
    Calls::call(gateway, "groups.state", json!({"profile": key.profile, "room_id": key.id})).await
}

/// Finds a profile that this login can use, and what the Hermes of the machine says about itself. Some logins
/// belong to one profile, and get no answer about the others.
async fn reach(gateway: &impl Calls, profiles: &[ProfileId]) -> Result<(ProfileId, Value)> {
    let mut refusal = None;
    for profile in profiles {
        match gateway.call("groups.capabilities", json!({"profile": profile})).await {
            Ok(answer) => return Ok((profile.clone(), answer)),
            Err(error) if is_refused(&error, "profile_mismatch") => refusal = Some(error),
            Err(error) => return Err(error),
        }
    }
    Err(refusal.unwrap_or_else(|| anyhow::anyhow!("Hermes has no profiles.")))
}

/// Lists all rooms of a machine, wherever they are stored. Not every Hermes and not every login can do that
/// at once, and then each profile is asked, also those that are hidden: a room can be in another profile than
/// its members.
async fn list(
    gateway: &impl Calls,
    machine: &SharedString,
    profiles: &[ProfileId],
    asked: &ProfileId,
    can_list_all: &mut bool,
) -> Result<Listed> {
    let parse = |profile: &ProfileId, rows: Vec<Value>| -> Vec<Room> {
        rows.iter().filter_map(|row| Room::parse(machine, profile, row)).collect()
    };
    if *can_list_all {
        match setup::list(gateway, "groups.list_all", json!({"profile": asked})).await {
            Ok((rows, unread)) => return Ok(Listed { rooms: parse(asked, rows), unread }),
            Err(error) if can_ask_each(&error) => *can_list_all = false,
            Err(error) => return Err(error),
        }
    }
    let answers = profiles.iter().map(async |profile| {
        (profile, setup::list(gateway, "groups.list", json!({"profile": profile})).await)
    });
    let mut listed = Listed { rooms: Vec::new(), unread: Vec::new() };
    let mut failure = None;
    let mut is_any_right = false;
    for (profile, answer) in join_all(answers).await {
        match answer {
            Ok((rows, _)) => {
                is_any_right = true;
                listed.rooms.extend(parse(profile, rows));
            }
            // This Hermes doesn't run the profile, which says nothing about the others.
            Err(error) if is_refused(&error, "profile_mismatch") => {}
            Err(error) => {
                listed.unread.push(profile.clone());
                failure.get_or_insert(error);
            }
        }
    }
    match failure {
        Some(error) if !is_any_right => Err(error),
        _ => Ok(listed),
    }
}

fn is_refused(error: &Error, message: &str) -> bool {
    error.downcast_ref::<Refusal>().is_some_and(|refusal| refusal.message == message)
}

/// Whether the same question gets no other answer later.
pub fn is_final(error: &Error) -> bool {
    let is_final = |refusal: &Refusal| {
        let finals = ["invalid_params", "permission_denied", "profile_mismatch", "room_history_expired"];
        finals.contains(&refusal.message.as_str())
    };
    gateway::is_unknown(error) || error.downcast_ref::<Refusal>().is_some_and(is_final)
}

fn can_ask_each(error: &Error) -> bool {
    gateway::is_unknown(error)
        || is_refused(error, "permission_denied")
        || is_refused(error, "profile_mismatch")
}

/// Why a call failed, in plain words.
pub fn reason(error: &Error) -> String {
    let Some(refusal) = error.downcast_ref::<Refusal>() else { return error.to_string() };
    let detail = refusal.data["detail"].as_str().and_then(rooms::clean);
    match (refusal.message.as_str(), detail) {
        ("permission_denied", _) => "This login may not do that.".into(),
        ("profile_mismatch", _) => "This login or this Hermes doesn't have the profile.".into(),
        ("runtime_draining", _) => "Hermes isn't ready. Try again later.".into(),
        ("storage_unavailable", _) => "Hermes can't reach its database. Try again later.".into(),
        ("room_link_unavailable", _) => "It doesn't let other machines ask its agents.".into(),
        ("peer_unreachable", _) => "One machine can't reach the other one.".into(),
        ("peer_target_mismatch" | "peer_gateway_changed", _) => {
            "Its Hermes changed, so it has to be added again.".into()
        }
        (_, Some(detail)) => format!("Hermes says: {detail}"),
        (message, None) => format!("Hermes says: {message}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures::executor::block_on;

    struct Fake(fn(&str, &Value) -> Result<Value>);

    impl Calls for Fake {
        async fn call(&self, method: &str, params: Value) -> Result<Value> {
            self.0(method, &params)
        }
    }

    fn refuse(code: i64, message: &str) -> Result<Value> {
        Err(Refusal { code, message: message.into(), data: Value::Null }.into())
    }

    fn read(fake: Fake) -> Result<Listed> {
        let profiles = ["default".into(), "work".into(), "off".into()];
        block_on(async {
            let (asked, _) = reach(&fake, &profiles).await?;
            list(&fake, &"home".into(), &profiles, &asked, &mut true).await
        })
    }

    #[test]
    fn a_renewal_ends_even_if_the_message_waits_no_more() {
        let mut pool = futures::executor::LocalPool::new();
        let (answer, answered) = oneshot::channel::<()>();
        let has_ended = std::rc::Rc::new(std::cell::Cell::new(false));
        let noted = has_ended.clone();
        let renew = async move {
            answered.await.ok();
            noted.set(true);
        };
        let spawner = pool.spawner();
        let start = |work| futures::task::LocalSpawnExt::spawn_local(&spawner, work).unwrap();
        let signal = to_the_end(renew, start);
        pool.run_until_stalled();
        // The machine is slow, so the message goes out without it.
        drop(signal);
        answer.send(()).ok();
        pool.run_until_stalled();
        assert!(has_ended.get(), "it would count as being renewed forever");
    }

    #[test]
    fn finds_a_room_wherever_it_is_stored() {
        let listed = read(Fake(|method, params| {
            if method == "groups.capabilities" {
                return Ok(json!({}));
            }
            assert_eq!((method, &params["profile"]), ("groups.list_all", &json!("default")));
            Ok(
                json!({"rooms": [rooms::tests::two_machines()], "next_offset": null, "unread_profiles": ["off"]}),
            )
        }));
        let listed = listed.unwrap();
        assert_eq!(&*listed.rooms[0].key.profile, "work", "and none of its members has that one");
        assert_eq!(listed.unread, ["off".into()]);
    }

    #[test]
    fn asks_each_profile_if_it_has_to() {
        let listed = read(Fake(|method, params| match (method, params["profile"].as_str().unwrap()) {
            ("groups.capabilities", _) => Ok(json!({})),
            ("groups.list_all", _) => refuse(4001, "permission_denied"),
            (_, "work") => {
                let mut room = rooms::tests::two_machines();
                room.as_object_mut().unwrap().remove("profile");
                Ok(json!({"rooms": [room]}))
            }
            (_, "off") => refuse(4001, "profile_mismatch"),
            _ => refuse(5001, "storage_unavailable"),
        }));
        let listed = listed.unwrap();
        assert_eq!((listed.rooms.len(), &*listed.rooms[0].key.profile), (1, "work"));
        assert_eq!(listed.unread, ["default".into()]);

        let error = read(Fake(|_, _| refuse(-32601, "unknown method"))).err().unwrap();
        assert!(gateway::is_unknown(&error), "an older Hermes has no groups");
    }

    #[test]
    fn a_login_can_belong_to_one_profile() {
        let listed = read(Fake(|method, params| match (method, params["profile"].as_str().unwrap()) {
            (_, "default" | "off") => refuse(4001, "profile_mismatch"),
            ("groups.capabilities", _) => Ok(json!({"authority_gateway_id": "install:home"})),
            ("groups.list_all", _) => refuse(4001, "permission_denied"),
            _ => Ok(json!({"rooms": [rooms::tests::two_machines()]})),
        }));
        let listed = listed.unwrap();
        assert_eq!((listed.rooms.len(), listed.unread.len()), (1, 0));
        let error = read(Fake(|_, _| refuse(4001, "profile_mismatch"))).err().unwrap();
        assert!(is_final(&error));
    }

    #[test]
    fn reads_all_pages() {
        let fake = Fake(|method, params| {
            if method == "groups.capabilities" {
                return Ok(json!({}));
            }
            let offset = params["offset"].as_u64().unwrap();
            let mut room = rooms::tests::two_machines();
            room["room_id"] = format!("room-{offset}").into();
            Ok(json!({"rooms": [room], "next_offset": (offset < 2).then_some(offset + 1)}))
        });
        assert_eq!(read(fake).unwrap().rooms.len(), 3);
    }

    #[test]
    fn says_why_a_call_failed() {
        let refusal = |message: &str, data| Refusal { code: 4001, message: message.into(), data }.into();
        assert_eq!(reason(&refusal("permission_denied", Value::Null)), "This login may not do that.");
        let detail = json!({"detail": "a room needs\ntwo members"});
        assert_eq!(reason(&refusal("invalid_params", detail)), "Hermes says: a room needs two members");
        assert_eq!(reason(&anyhow::anyhow!("Hermes doesn't answer.")), "Hermes doesn't answer.");
    }

    #[test]
    fn what_is_kept_can_be_read_again() {
        let mut unfinished = Unfinished::default();
        let payload = json!({"text": "Hi"});
        let unsent =
            Unsent { event: "e".into(), payload, after: 3, is_held: true, files: 0, sent_at: 0., room: None };
        unfinished.unsent.insert("room-1".into(), unsent);
        let text = serde_json::to_string(&unfinished).unwrap();
        assert_eq!(serde_json::from_str::<Unfinished>(&text).unwrap(), unfinished);
        assert_eq!(serde_json::from_str::<Unfinished>("{}").unwrap(), Unfinished::default());
    }
}
