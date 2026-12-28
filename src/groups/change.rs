//! Renames and deletes a group, gives it other agents, and holds its row while it changes. Its row in the list, its
//! tab and the button beside the tabs have the same menu.
//!
//! Only the machine that has the group can do that. It takes a new name only once for each id, so that a lost
//! answer can be asked for again. To delete a group, it stops the agents, and takes the grants back at the machines
//! of the others. If it can't reach one of these, it keeps the group, so that no grant is left that works.

use super::{
    Changed, Groups, GroupsEvent, Machine, RETRIES,
    members::{self, Choice, Wanted},
    reason, rooms,
};
use crate::{
    ask,
    chat::Status,
    gateway::{Gateway, Refusal},
    groups::{
        agents::shorten,
        notes,
        rooms::{Room, RoomKey, RoomRef},
        setup::Calls,
    },
    ids::{EventId, ProfileId, RoomId},
    room::outbox::Stage,
    sidebar::notice_box,
    store,
    theme::Theme,
    words,
};
use anyhow::Error;
use gpui::{App, AsyncApp, Context, Div, Entity, SharedString, WeakEntity, Window, div, prelude::*};
use gpui_kit::component::{
    Sizable,
    button::Button,
    menu::{PopupMenu, PopupMenuItem},
};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    sync::Arc,
    time::{Duration, Instant},
};

/// Hermes refuses to delete a group while its agents are still stopping. So it is asked this often, with these pauses.
const STOP_TRIES: usize = 12;
const STOP_PAUSE: Duration = Duration::from_secs(3);

/// For how long the app asks again whether a group got its new name, and the pause before each time.
const PATIENCE: Duration = Duration::from_secs(5 * 60);
const PAUSE: Duration = Duration::from_secs(2);

/// How many new names are remembered. A name matters only until something else happens in the group.
const MAX_RENAMED: usize = 100;

const CHANGING: &str = "Changing the agents";

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Change {
    Rename,
    Agents,
    Notes,
    Delete,
}

/// What didn't work.
pub(super) enum Notice {
    Deletion(SharedString),
    /// The purpose or the notes.
    Notes(SharedString),
    /// With the name that the user wanted.
    Name(RoomRef, SharedString, SharedString),
    /// With what should be different.
    Agents(RoomRef, Choice, SharedString),
}

#[derive(Default)]
pub(super) struct Changes {
    /// What Hermes does now, by the id of the room, and the time that the row had before.
    going: HashMap<RoomId, (Change, Option<f64>)>,
    /// Their ids are never used again. A list that was on its way may still have them.
    deleted: HashSet<RoomId>,
    notice: Option<Notice>,
}

impl Changes {
    pub fn is_going(&self, room: &RoomId) -> bool {
        self.going.contains_key(room)
    }

    pub fn is_any_going(&self) -> bool {
        !self.going.is_empty()
    }

    /// Why no message can be sent to a room now: nobody would read it any more, or others than those that the user saw
    /// would be asked. New notes hold from the next message on, so they hold back none.
    fn blocker(&self, room: &RoomId) -> Option<&'static str> {
        match self.now(room)? {
            Change::Rename | Change::Notes => None,
            Change::Agents => Some(CHANGING),
            Change::Delete => Some("Deleting this group"),
        }
    }

    /// What Hermes does with a room now.
    pub fn now(&self, room: &RoomId) -> Option<Change> {
        self.going.get(room).map(|(change, _)| *change)
    }

    /// Nobody waits any more for new notes that are on their way.
    pub fn stop_notes(&mut self, room: &RoomId) {
        if self.now(room) == Some(Change::Notes) {
            self.going.remove(room);
        }
    }

    /// A row stays where it is until its change is over.
    pub fn hold(&self, rooms: &mut [Room]) {
        for room in rooms {
            if let Some((_, Some(before))) = self.going.get(&room.key.id) {
                room.updated_at = *before;
            }
        }
    }

    pub fn is_deleted(&self, room: &RoomId) -> bool {
        self.deleted.contains(room)
    }
}

/// Why nothing changed, or nobody knows it.
#[derive(Debug)]
pub(super) enum Failure {
    Refused(Error),
    /// Hermes may have done it.
    Unclear,
    /// Hermes didn't answer, and still has the group as it was.
    Kept,
}

/// What a machine can do with a room that it lists. The first ones say best why it can't be changed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Standing {
    Ready,
    Offline,
    TooOld,
    /// It is only a copy.
    Elsewhere,
}

fn standing(is_connected: bool, can_change: bool, installation: &str, authority: &str) -> Standing {
    match (is_connected, can_change) {
        _ if !installation.is_empty() && installation != authority => Standing::Elsewhere,
        (false, _) => Standing::Offline,
        (true, true) if !installation.is_empty() => Standing::Ready,
        (true, _) => Standing::TooOld,
    }
}

/// Whether Hermes has a method, from the answer of `groups.capabilities`.
pub(super) fn has_method(capabilities: &Value, name: &str) -> bool {
    capabilities["methods"].as_array().is_some_and(|all| all.iter().any(|it| it == name))
}

/// Whether Hermes can rename and delete groups.
pub(super) fn can_change(capabilities: &Value) -> bool {
    has_method(capabilities, "groups.rename") && has_method(capabilities, "groups.disband")
}

/// The machine that has a room.
pub(super) struct Home {
    pub name: SharedString,
    pub gateway: Arc<Gateway>,
    pub room: Room,
    can_change_agents: bool,
}

/// The short name of a refusal. Some have a sentence as their message.
pub(super) fn code(refusal: &Refusal) -> &str {
    refusal.data["reason"].as_str().unwrap_or(&refusal.message)
}

pub(super) fn failure(error: Error) -> Failure {
    match error.downcast_ref::<Refusal>() {
        Some(refusal) if refusal.is_sure() && code(refusal) != "storage_unavailable" => {
            Failure::Refused(error)
        }
        _ => Failure::Unclear,
    }
}

/// Gives a room its name. With the same event, Hermes does it once, and gives the same answer again.
async fn rename<C: Calls>(
    gateway: &C,
    room: &RoomKey,
    event: &EventId,
    name: &str,
) -> Result<Value, Failure> {
    let params = json!({"profile": room.profile, "room_id": room.id, "event_id": event, "name": name});
    let answer = gateway.call("groups.rename", params).await.map_err(failure)?;
    if answer["room"]["room_id"] == *room.id { Ok(answer) } else { Err(Failure::Unclear) }
}

/// Deletes a room. Its agents have to stop first, so this can take a while.
async fn delete<C: Calls>(
    gateway: &C,
    room: &RoomKey,
    cancel: &str,
    pause: impl AsyncFn(),
) -> Result<(), Failure> {
    let params = json!({"profile": room.profile, "room_id": room.id, "cancel_id": cancel});
    let mut tries = 1;
    loop {
        let error = match gateway.call("groups.disband", params.clone()).await {
            Ok(answer) => {
                let tombstone = &answer["tombstone"];
                let is_gone = tombstone["room_id"] == *room.id && tombstone["disbanded_at"].is_number();
                return if is_gone { Ok(()) } else { Err(Failure::Unclear) };
            }
            Err(error) => error,
        };
        let is_stopping = error
            .downcast_ref::<Refusal>()
            .is_some_and(|it| matches!(code(it), "room_stop_pending" | "room_disbanding_retry"));
        if !is_stopping || tries == STOP_TRIES {
            return Err(failure(error));
        }
        tries += 1;
        pause().await;
    }
}

/// Whether Hermes still has a room, if it says so.
async fn is_there<C: Calls>(gateway: &C, room: &RoomKey) -> Option<bool> {
    let params = json!({"profile": room.profile, "room_id": room.id, "include_disbanded": true});
    match gateway.call("groups.state", params).await {
        Ok(answer) if answer["room"]["room_id"] == *room.id => {
            Some(!answer["room"]["disbanded_at"].is_number())
        }
        Ok(_) => None,
        Err(error) => {
            let code = code(error.downcast_ref::<Refusal>()?);
            matches!(code, "invalid_params" | "room_history_expired").then_some(false)
        }
    }
}

/// Why Hermes refuses a change. `guests` are the other machines with agents of the group.
pub(super) fn why(error: &Error, home: &str, guests: &str) -> String {
    let Some(refusal) = error.downcast_ref::<Refusal>() else { return reason(error) };
    if let Some(why) = members::why(code(refusal)) {
        return why.into();
    }
    match code(refusal) {
        "peer_unreachable" => format!(
            "{home} can't reach {guests}, where it has to take back its access to the agents. The agents were \
             stopped, but the group stays. Try again when {guests} can be reached."
        ),
        "peer_revoke_unsupported" => format!(
            "The Hermes of {guests} is too old to take back the permission to ask its agents. Update it, and then \
             try again."
        ),
        "room_stop_pending" => {
            "Not all of its agents have stopped yet. Try again in a moment. If one of them is on \
             a machine that is off, turn that on first."
                .into()
        }
        "room_disbanding_retry" => "Hermes is still deleting it. Try again in a moment.".into(),
        "member_home_unknown" => {
            format!(
                "{home} doesn't have the profile of one of its agents any more, so it can't stop this agent."
            )
        }
        "runtime_coordination_required" => format!("The groups of {home} don't run now. Try again later."),
        "authority_conflict" => "Another machine has this group now.".into(),
        "invalid_params" if refusal.data["detail"].is_null() => {
            "Hermes refused it, without saying why.".into()
        }
        _ => reason(error),
    }
}

/// Says what is lost with a group. There is no status if nobody knows what its agents do, and `message` says whether
/// the one that the user wrote surely wasn't sent, if there is one.
fn what_is_lost(
    name: &str,
    places: &[SharedString],
    status: Option<Status>,
    message: Option<bool>,
    has_said: bool,
) -> String {
    let places = if places.is_empty() { String::new() } else { format!(" on {}", words::names(places)) };
    let mut text = format!(
        "This deletes “{name}” and its whole history for you and its agents{places}. Files and notes that the agents \
         made elsewhere stay. This can't be undone."
    );
    let work = match status {
        Some(Status::Idle) => None,
        // One of them asks something, or its work is stuck until the user decides.
        Some(Status::Waiting) => {
            Some("Its agents are waiting or paused. They are stopped first, and unfinished work is lost.")
        }
        // A group is never only `Running`.
        Some(Status::Working | Status::Running) => {
            Some("Its agents are still working. They are stopped first, and unfinished work is lost.")
        }
        None => Some("If its agents are working, they are stopped first, and unfinished work is lost."),
    };
    let message = message.map(|is_sure| match is_sure {
        true => "Your unsent message is lost too.",
        false => "Your message that may not have arrived is lost too.",
    });
    let said = has_said.then_some("What you said in it isn't written down yet, and is lost too.");
    for more in work.into_iter().chain(message).chain(said) {
        text += &format!("\n\n{more}");
    }
    text
}

fn not_renamed(old: &str, new: &str, why: &str) -> String {
    format!("Couldn't rename “{old}” to “{new}”. {why}")
}

/// Why a rename without a clear answer failed. It didn't if the group has the name by now.
fn unanswered(now: &str, wanted: &str) -> Option<&'static str> {
    (now != wanted).then_some("Hermes didn't answer, so it may have the new name later.")
}

/// While it isn't known what became of a group that was to be deleted.
fn delete_unclear(home: &str, name: &str) -> String {
    format!("{home} didn't answer, so it isn't clear whether “{name}” was deleted. The app is checking.")
}

fn still_there(name: &str) -> String {
    format!("“{name}” wasn't deleted. You can try again.")
}

/// Adds what the user can do with a group, or why that isn't possible now.
pub fn add_group_menu(
    menu: PopupMenu,
    groups: &Entity<Groups>,
    room: &RoomRef,
    cx: &mut Context<PopupMenu>,
) -> PopupMenu {
    let this = groups.read(cx);
    let home = this.home_of(&room.room.id);
    // An older Hermes can do the rest.
    let has_agents = home.as_ref().map_or(true, |home| home.can_change_agents);
    let problem = home.err();
    let is_fixed = problem.is_some() || this.changes.is_going(&room.room.id);
    let item = |label: &'static str, ask: fn(&Entity<Groups>, &RoomRef, &mut Window, &mut App)| {
        let (groups, room) = (groups.clone(), room.clone());
        let item = PopupMenuItem::new(label).disabled(is_fixed);
        item.on_click(move |_, window, cx| ask(&groups, &room, window, cx))
    };
    let rename = item("Rename…", |groups, room, window, cx| {
        let old = groups.read(cx).title_of(room);
        ask_for_name(groups.clone(), room.clone(), old, window, cx);
    });
    let agents = item("Change agents…", |groups, room, window, cx| {
        members::open(groups.clone(), room.clone(), Choice::default(), window, cx);
    });
    let menu = menu.item(rename).when(has_agents, |menu| menu.item(agents));
    let menu = notes::add_item(menu, groups, room, problem.is_some(), cx);
    let menu = menu.item(
        item("Delete…", |groups, room, _, cx| {
            // What the user said in it is only known where the tabs are.
            groups.update(cx, |_, cx| cx.emit(GroupsEvent::Delete(room.clone())));
        })
        .danger(),
    );
    match problem {
        Some(problem) => menu.separator().label(problem),
        None => menu,
    }
}

fn ask_for_name(
    groups: Entity<Groups>,
    room: RoomRef,
    name: SharedString,
    window: &mut Window,
    cx: &mut App,
) {
    ask::name("Rename group", name, "Rename", window, cx, move |name, cx| {
        groups.update(cx, |this, cx| {
            let name = shorten(&name);
            if !name.is_empty() && *name != *this.title_of(&room) {
                this.rename(&room, name, cx);
            }
        });
    });
}

/// `has_said` is whether the user said something there that isn't written down yet.
pub fn ask_to_delete(
    groups: &Entity<Groups>,
    room: &RoomRef,
    has_said: bool,
    window: &mut Window,
    cx: &mut App,
) {
    let this = groups.read(cx);
    let Ok(home) = this.home_of(&room.room.id) else { return };
    let message = this.outbox.get(&room.room.id).filter(|it| !matches!(it.stage, Stage::Arrived(_)));
    // Another one that the user writes meanwhile isn't meant.
    let agreed = message.map(|message| message.unsent.event.clone());
    let message = message.map(|message| message.stage == Stage::Unsent);
    let has_machines = this.sidebar.read(cx).has_machines();
    let places = if has_machines { this.places(&home) } else { Vec::new() };
    let status = this.statuses.get(&room.room.id).copied();
    let mut text = what_is_lost(&home.room.name, &places, status, message, has_said);
    if this.has_unsaved_notes(&room.room.id, cx) {
        text += "\n\nWhat you changed in its purpose and notes isn't saved, and is lost too.";
    }
    let (groups, room) = (groups.clone(), room.clone());
    ask::confirm("Delete group?", text, "Delete", window, cx, move |cx| {
        groups.update(cx, |this, cx| this.delete(&room, agreed.clone(), cx));
    });
}

/// Waits until a machine is connected. There is no connection if it was removed, or if that takes too long.
async fn connection(
    this: &WeakEntity<Groups>,
    machine: &SharedString,
    end: Option<Instant>,
    cx: &AsyncApp,
) -> Option<Arc<Gateway>> {
    loop {
        let gateway = this.read_with(cx, |this, _| {
            this.machines.iter().find(|it| it.id == *machine).map(|machine| machine.gateway.clone())
        });
        if let Some(gateway) = gateway.ok()?? {
            return Some(gateway);
        }
        if end.is_some_and(|end| Instant::now() > end) {
            return None;
        }
        cx.background_executor().timer(PAUSE).await;
    }
}

impl Groups {
    /// The machine that can change a room, or why none can.
    pub(super) fn home_of(&self, id: &RoomId) -> Result<Home, String> {
        let find = |machine: &Machine| machine.rooms.iter().find(|room| room.key.id == *id).cloned();
        let machines = self.machines.iter().filter_map(|machine| Some((machine, find(machine)?)));
        let standing = |(machine, room): &(&Machine, Room)| {
            let is_connected = machine.gateway.is_some();
            standing(is_connected, machine.can_change, &machine.installation, &room.authority)
        };
        let Some((machine, room)) = machines.min_by_key(&standing) else {
            return Err("Hermes doesn't have this group".into());
        };
        match (standing(&(machine, room.clone())), &machine.gateway) {
            (Standing::Ready, Some(gateway)) => {
                let can_change_agents = machine.can_change_agents;
                Ok(Home { name: machine.name.clone(), gateway: gateway.clone(), room, can_change_agents })
            }
            (Standing::Elsewhere, _) => Err(match self.name_of_installation(&room.authority) {
                Some(name) => format!("Only {name} can change this group"),
                None => "Only the machine that has this group can change it".into(),
            }),
            (Standing::TooOld, _) => Err(format!("The Hermes of {} can't change groups", machine.name)),
            _ => Err(format!("{} isn't connected", machine.name)),
        }
    }

    pub(super) fn title_of(&self, room: &RoomRef) -> SharedString {
        let known = self.rows.iter().find(|it| it.key.id == room.room.id);
        known.map_or(room.title.clone(), |known| known.name.clone())
    }

    /// The time in the row of a room.
    pub(super) fn shown_at(&self, room: &RoomId) -> Option<f64> {
        self.rows.iter().find(|it| it.key.id == *room).map(|it| it.updated_at)
    }

    /// Why no message can be sent to a room now. `shown` is what its tab knows, which may still have the agents of
    /// before.
    pub fn blocker(&self, key: &RoomKey, shown: Option<&Room>) -> Option<&'static str> {
        let machine = self.machines.iter().find(|it| it.id == key.machine);
        let known = machine.and_then(|it| it.rooms.iter().find(|room| room.key.id == key.id));
        let is_behind = shown.zip(known).is_some_and(|(shown, known)| has_newer_agents(known, shown));
        self.changes.blocker(&key.id).or(is_behind.then_some(CHANGING))
    }

    pub fn is_deleting(&self, room: &RoomId) -> bool {
        self.changes.now(room) == Some(Change::Delete)
    }

    /// The other machines with agents of a room.
    pub(super) fn guests(&self, room: &Room) -> Vec<SharedString> {
        let mut names: Vec<SharedString> = Vec::new();
        for peer in room.members.iter().filter_map(|member| member.peer.as_ref()) {
            let name = self.name_of_installation(&peer.installation).unwrap_or("another machine".into());
            if !names.contains(&name) {
                names.push(name);
            }
        }
        names
    }

    /// All machines with agents of a room.
    fn places(&self, home: &Home) -> Vec<SharedString> {
        let has_own = home.room.members.iter().any(|member| member.peer.is_none());
        has_own.then(|| home.name.clone()).into_iter().chain(self.guests(&home.room)).collect()
    }

    /// Draws again what shows a room, and lets its tab ask what is true now.
    fn tell(&self, room: &RoomId, cx: &mut Context<Self>) {
        cx.emit(GroupsEvent::Changed(room.clone()));
        cx.notify();
    }

    /// Starts a change, if there is none for the room.
    pub(super) fn begin(&mut self, room: &RoomId, change: Change, cx: &mut Context<Self>) -> bool {
        self.changes.notice = None;
        if self.changes.is_going(room) {
            return false;
        }
        self.changes.going.insert(room.clone(), (change, self.shown_at(room)));
        self.tell(room, cx);
        true
    }

    /// Ends a change. What Hermes has now is asked for again.
    pub(super) fn end(&mut self, room: &RoomKey, notice: Option<Notice>, cx: &mut Context<Self>) {
        self.changes.going.remove(&room.id);
        self.arrange(cx);
        if notice.is_some() {
            self.changes.notice = notice;
        }
        if let Some(machine) = self.machine(&room.machine) {
            machine.changed.try_send(Changed::All).ok();
        }
        self.tell(&room.id, cx);
    }

    fn rename(&mut self, room: &RoomRef, name: String, cx: &mut Context<Self>) {
        let (at, wanted) = (room.clone(), SharedString::from(name.clone()));
        // The group may have got another name meanwhile, so it is asked for when the notice is made.
        let refused = move |this: &Self, why: String| {
            let text = not_renamed(&this.title_of(&at), &wanted, &why);
            Notice::Name(at.clone(), wanted.clone(), text.into())
        };
        let home = match self.home_of(&room.room.id) {
            Ok(home) => home,
            Err(problem) => {
                self.changes.notice = Some(refused(self, format!("{problem}.")));
                return self.tell(&room.room.id, cx);
            }
        };
        if !self.begin(&room.room.id, Change::Rename, cx) {
            return;
        }
        // What the user saw of it. If only the name is new, that is nothing new.
        let before = (home.room.latest, self.shown_at(&room.room.id).unwrap_or(home.room.updated_at));
        let guests = words::names(&self.guests(&home.room));
        let event = EventId::new(uuid::Uuid::new_v4().to_string());
        let at = room.clone();
        cx.spawn(async move |this, cx| {
            let (key, end) = (home.room.key, Instant::now() + PATIENCE);
            let result = loop {
                let Some(gateway) = connection(&this, &key.machine, Some(end), cx).await else {
                    break Err(Failure::Unclear);
                };
                match rename(&gateway, &key, &event, &name).await {
                    Err(Failure::Unclear) if Instant::now() < end => {
                        cx.background_executor().timer(PAUSE).await
                    }
                    result => break result,
                }
            };
            this.update(cx, |this, cx| {
                let notice = match result {
                    Ok(answer) => {
                        let at = event_at(before.0, &answer["room"]["event"]);
                        this.replaced(&key, before.1, at, &answer["room"]);
                        None
                    }
                    Err(Failure::Refused(error)) => Some(refused(this, why(&error, &home.name, &guests))),
                    Err(_) => unanswered(&this.title_of(&at), &name).map(|why| refused(this, why.into())),
                };
                this.end(&key, notice, cx);
            })
            .ok();
        })
        .detach();
    }

    /// Lets other agents take part. `wanted` says too which ones the user saw there.
    pub(super) fn change_agents(&mut self, room: &RoomRef, wanted: Wanted, cx: &mut Context<Self>) {
        let (at, choice) = (room.clone(), wanted.choice.clone());
        let refused = move |this: &Self, why: String| {
            let text = format!("Couldn't change the agents of “{}”. {why}", this.title_of(&at));
            Notice::Agents(at.clone(), choice.clone(), text.into())
        };
        let home = match self.home_of(&room.room.id) {
            Ok(home) => home,
            Err(problem) => {
                self.changes.notice = Some(refused(self, format!("{problem}.")));
                return self.tell(&room.room.id, cx);
            }
        };
        if !self.begin(&room.room.id, Change::Agents, cx) {
            return;
        }
        let before = (home.room.latest, self.shown_at(&room.room.id).unwrap_or(home.room.updated_at));
        let guests = words::names(&self.guests(&home.room));
        let event = EventId::new(uuid::Uuid::new_v4().to_string());
        cx.spawn(async move |this, cx| {
            let (key, end) = (home.room.key, Instant::now() + PATIENCE);
            let mut result = members::change(&home.gateway, &key, &event, &wanted).await;
            // It isn't sent again. The group says what became of it.
            while matches!(result, Err(Failure::Unclear)) && Instant::now() < end {
                cx.background_executor().timer(PAUSE).await;
                let Some(gateway) = connection(&this, &key.machine, Some(end), cx).await else { break };
                result = members::look(&gateway, &key, &wanted).await;
            }
            this.update(cx, |this, cx| {
                let notice = match result {
                    Ok(room) => {
                        this.replaced(&key, before.1, changed_at(before.0, &room), &room);
                        None
                    }
                    Err(Failure::Refused(error)) => Some(refused(this, why(&error, &home.name, &guests))),
                    Err(Failure::Kept) => Some(refused(
                        this,
                        format!("{} didn't answer, and nothing has changed so far.", home.name),
                    )),
                    Err(Failure::Unclear) => {
                        let why =
                            "didn't answer, so they may be others already. The group shows who takes part.";
                        Some(refused(this, format!("{} {why}", home.name)))
                    }
                };
                this.end(&key, notice, cx);
            })
            .ok();
        })
        .detach();
    }

    /// The profiles of a machine that the user wants to see.
    pub(super) fn shown_on(&self, machine: &SharedString) -> Vec<ProfileId> {
        self.machines.iter().find(|it| it.id == *machine).map(|it| it.shown.clone()).unwrap_or_default()
    }

    /// How many agents the dialog will probably have, as far as the app knows before it asks.
    pub(super) fn expected_rows(&self, key: &RoomKey) -> usize {
        let room = self.rows.iter().find(|room| room.key.id == key.id);
        let members = room.map(|room| &room.members[..]).unwrap_or_default();
        let is_in =
            |profile: &ProfileId| members.iter().any(|it| it.peer.is_none() && it.profile == *profile);
        members.len() + self.shown_on(&key.machine).iter().filter(|profile| !is_in(profile)).count()
    }

    /// Hermes has changed a room `at` this time, if nothing else happened there. `before` is when it had something new
    /// for the user.
    fn replaced(&mut self, key: &RoomKey, before: f64, at: Option<f64>, room: &Value) {
        let Some(room) = Room::parse(&key.machine, &key.profile, room) else { return };
        self.not_news(&key.id, before, at);
        if let Some(machine) = self.machine(&key.machine)
            && let Some(old) = machine.rooms.iter_mut().find(|old| old.key.id == key.id)
        {
            *old = room;
        }
    }

    /// What this user changed at a room isn't news. `before` and `at` are as for `replaced`.
    pub(super) fn not_news(&mut self, room: &RoomId, before: f64, at: Option<f64>) {
        if let Some(at) = at {
            self.unfinished.renamed.insert(room.clone(), (at, before));
            forget_first(&mut self.unfinished.renamed);
            drop(self.save_unfinished());
        }
    }

    /// `agreed` is the message that the user knows to be lost with the group.
    fn delete(&mut self, room: &RoomRef, agreed: Option<EventId>, cx: &mut Context<Self>) {
        let title = self.title_of(room);
        let kept = move |why: String| Notice::Deletion(format!("Couldn't delete “{title}”. {why}").into());
        let home = match self.home_of(&room.room.id) {
            Ok(home) => home,
            Err(problem) => {
                self.changes.notice = Some(kept(format!("{problem}.")));
                return self.tell(&room.room.id, cx);
            }
        };
        if !self.begin(&room.room.id, Change::Delete, cx) {
            return;
        }
        let guests = words::names(&self.guests(&home.room));
        let title = self.title_of(room);
        let cancel = uuid::Uuid::new_v4().to_string();
        cx.spawn(async move |this, cx| {
            let Home { name, gateway, room, .. } = home;
            let key = &room.key;
            let pause = async || cx.background_executor().timer(STOP_PAUSE).await;
            let mut result = delete(&gateway, key, &cancel, pause).await;
            if matches!(result, Err(Failure::Unclear)) {
                let text = delete_unclear(&name, &title);
                let say = |this: &mut Self, cx: &mut Context<Self>| {
                    this.changes.notice = Some(Notice::Deletion(text.into()));
                    this.tell(&key.id, cx);
                };
                this.update(cx, say).ok();
                for pause in RETRIES {
                    cx.background_executor().timer(Duration::from_secs(pause)).await;
                    let Some(gateway) = connection(&this, &key.machine, None, cx).await else { break };
                    if let Some(is_there) = is_there(&gateway, key).await {
                        result = if is_there { Err(Failure::Kept) } else { Ok(()) };
                        break;
                    }
                }
            }
            this.update(cx, |this, cx| {
                let notice = match result {
                    Ok(()) => return this.forget(&room, agreed, cx),
                    Err(Failure::Refused(error)) => Some(kept(why(&error, &name, &guests))),
                    Err(Failure::Kept) => Some(Notice::Deletion(still_there(&title).into())),
                    // What was said about it still holds.
                    Err(Failure::Unclear) => None,
                };
                this.end(key, notice, cx);
            })
            .ok();
        })
        .detach();
    }

    /// Hermes has deleted a room, so nothing of it stays here. A message that the user didn't agree to lose is
    /// listed on its own.
    fn forget(&mut self, room: &Room, agreed: Option<EventId>, cx: &mut Context<Self>) {
        let (key, id) = (&room.key, &room.key.id);
        self.changes.notice = None;
        self.changes.deleted.insert(id.clone());
        self.changes.going.remove(id);
        self.notes.remove(id);
        if agreed.is_some() && self.outbox.get(id).map(|it| &it.unsent.event) == agreed.as_ref() {
            self.change_outbox(id, |outbox| outbox.take(id), cx);
        }
        self.seen.restore(&room.seen_key(), None);
        store::save_seen_groups(self.seen.clone());
        let start = format!("{id}/");
        self.renewals.retain(|seat, _| !seat.starts_with(&start));
        self.unfinished.seated.retain(|seat, _| !seat.starts_with(&start));
        self.unfinished.renamed.remove(&**id);
        drop(self.save_unfinished());
        self.room_gone(key, cx);
        // The page may have said that it is still there.
        self.statuses.remove(id);
        // Grants of a group that was never completed.
        self.clean_up(&key.machine, cx);
        cx.emit(GroupsEvent::Deleted(key.clone()));
        cx.notify();
    }

    /// Says what didn't work, below any list, since a group can also be changed at its tab.
    pub fn change_notice(&self, theme: Theme, cx: &mut Context<Self>) -> Option<Div> {
        let button = |id: &'static str, label: &'static str| Button::new(id).small().outline().label(label);
        let close = |label| {
            button("close-change", label).on_click(cx.listener(|this, _, _, cx| {
                this.changes.notice = None;
                cx.emit(GroupsEvent::Noticed);
                cx.notify();
            }))
        };
        let (text, buttons) = match self.changes.notice.as_ref()? {
            Notice::Deletion(text) | Notice::Notes(text) => (text.clone(), vec![close("OK")]),
            Notice::Agents(room, choice, text) => {
                let (room, choice) = (room.clone(), choice.clone());
                let again = button("agents-again", "Change agents");
                let groups = cx.entity();
                // The dialog reads the groups, so it isn't opened from inside of them.
                let again = again.on_click(move |_, window, cx| {
                    members::open(groups.clone(), room.clone(), choice.clone(), window, cx);
                });
                (text.clone(), vec![close("Cancel"), again])
            }
            Notice::Name(room, name, text) => {
                let (room, name) = (room.clone(), name.clone());
                let again = button("rename-again", "Change the name");
                let again = again.on_click(cx.listener(move |_, _, window, cx| {
                    ask_for_name(cx.entity(), room.clone(), name.clone(), window, cx);
                }));
                (text.clone(), vec![close("Cancel"), again])
            }
        };
        Some(notice_box(theme, div().text_color(theme.error).child(text), buttons))
    }
}

/// Whether other agents take part in a room than in what was read of it before.
fn has_newer_agents(known: &Room, shown: &Room) -> bool {
    let ids = |room: &Room| room.members.iter().map(|member| member.id.clone()).collect::<Vec<_>>();
    known.latest > shown.latest && ids(known) != ids(shown)
}

/// When the user changed a room with this event, if nothing else happened since the `latest` one that is known here.
pub(super) fn event_at(latest: u64, event: &Value) -> Option<f64> {
    event["created_at"].as_f64().filter(|_| event["seq"].as_u64() == Some(latest + 1))
}

/// When a room got other agents. The answer has no event, but the room says how many there are now.
fn changed_at(latest: u64, room: &Value) -> Option<f64> {
    room["updated_at"].as_f64().filter(|_| room["latest_seq"].as_u64() == Some(latest + 1))
}

/// Keeps only the last new names. A list can miss a room because its machine isn't connected, so that says nothing.
fn forget_first(renamed: &mut BTreeMap<RoomId, (f64, f64)>) {
    while renamed.len() > MAX_RENAMED
        && let Some(first) = renamed.iter().min_by(|one, other| one.1.0.total_cmp(&other.1.0))
    {
        let first = first.0.clone();
        renamed.remove(&first);
    }
}

/// A new name or new notes change the time of a room, but they aren't news. So the room keeps its place, and gets no
/// dot.
pub(super) fn keep_places(rooms: &mut [Room], renamed: &BTreeMap<RoomId, (f64, f64)>) {
    for room in rooms.iter_mut() {
        // A file can change the last digit.
        let is_it = |(at, _): &&(f64, f64)| (room.updated_at - at).abs() < 1e-3;
        if let Some((_, before)) = renamed.get(&room.key.id).filter(is_it) {
            room.updated_at = *before;
        }
    }
    rooms::sort(rooms);
}

#[cfg(test)]
mod tests {
    use super::*;
    use anyhow::{Result, anyhow};
    use futures::executor::block_on;
    use std::cell::RefCell;

    /// Gives these answers, and remembers what it was asked.
    struct Fake(RefCell<Vec<Result<Value>>>, RefCell<Vec<(String, Value)>>);

    impl Fake {
        fn new(answers: impl IntoIterator<Item = Result<Value>>) -> Self {
            let mut answers: Vec<_> = answers.into_iter().collect();
            answers.reverse();
            Self(answers.into(), RefCell::default())
        }

        fn asked(&self) -> Vec<(String, Value)> {
            self.1.borrow().clone()
        }
    }

    impl Calls for Fake {
        async fn call(&self, method: &str, params: Value) -> Result<Value> {
            self.1.borrow_mut().push((method.to_owned(), params));
            self.0.borrow_mut().pop().expect("nothing more should be asked")
        }
    }

    /// Hermes writes a sentence for some refusals, and their short name beside it.
    fn refuse(reason: &str) -> Result<Value> {
        let data = json!({"reason": reason});
        Err(Refusal { code: 4001, message: format!("A sentence about {reason}."), data }.into())
    }

    fn lose() -> Result<Value> {
        Err(anyhow!("The connection to Hermes was lost."))
    }

    fn tombstone() -> Result<Value> {
        Ok(json!({"tombstone": {"room_id": "room-1", "disbanded_at": 5., "idempotent": false}}))
    }

    fn key() -> RoomKey {
        rooms::tests::room().key
    }

    fn delete_with(fake: &Fake) -> Result<(), Failure> {
        block_on(delete(fake, &key(), "c", async || {}))
    }

    #[test]
    fn only_the_machine_with_the_group_changes_it() {
        assert_eq!(standing(true, true, "home", "home"), Standing::Ready);
        assert_eq!(standing(true, true, "server", "home"), Standing::Elsewhere);
        assert_eq!(
            standing(false, true, "server", "home"),
            Standing::Elsewhere,
            "to connect it wouldn't help"
        );
        assert_eq!(standing(false, true, "home", "home"), Standing::Offline);
        assert_eq!(standing(true, false, "home", "home"), Standing::TooOld);
        assert_eq!(standing(true, true, "", ""), Standing::TooOld, "nobody knows which machine it is");
        // Two connections can list the same group.
        assert!(Standing::Ready < Standing::Offline && Standing::Offline < Standing::Elsewhere);
        assert!(can_change(&json!({"methods": ["groups.rename", "groups.disband"]})));
        assert!(!can_change(&json!({"methods": ["groups.disband"]})) && !can_change(&json!({})));
    }

    #[test]
    fn waits_until_the_agents_have_stopped() {
        let fake = Fake::new([refuse("room_stop_pending"), refuse("room_disbanding_retry"), tombstone()]);
        assert!(delete_with(&fake).is_ok());
        let asked = fake.asked();
        assert_eq!(asked.len(), 3);
        assert!(asked.iter().all(|it| *it == asked[0]), "each would stop the agents anew");
        assert_eq!(asked[0].0, "groups.disband");
        assert_eq!(asked[0].1, json!({"profile": "work", "room_id": "room-1", "cancel_id": "c"}));
        // Not forever.
        let fake = Fake::new((0..STOP_TRIES).map(|_| refuse("room_stop_pending")));
        assert!(matches!(delete_with(&fake), Err(Failure::Refused(_))));
    }

    #[test]
    fn says_that_a_group_is_deleted_only_if_hermes_does() {
        for reason in ["peer_unreachable", "permission_denied", "authority_conflict"] {
            assert!(
                matches!(delete_with(&Fake::new([refuse(reason)])), Err(Failure::Refused(_))),
                "{reason}"
            );
        }
        let other = json!({"tombstone": {"room_id": "room-2", "disbanded_at": 5.}});
        for answer in [lose(), refuse("storage_unavailable"), Ok(json!({})), Ok(other)] {
            assert!(matches!(delete_with(&Fake::new([answer])), Err(Failure::Unclear)));
        }
        let look = |answer| block_on(is_there(&Fake::new([answer]), &key()));
        assert_eq!(look(Ok(json!({"room": {"room_id": "room-1", "disbanded_at": null}}))), Some(true));
        assert_eq!(look(Ok(json!({"room": {"room_id": "room-1", "disbanded_at": 5.}}))), Some(false));
        assert_eq!(look(refuse("room_history_expired")), Some(false));
        for answer in [lose(), refuse("storage_unavailable"), refuse("permission_denied"), Ok(json!({}))] {
            assert_eq!(look(answer), None);
        }
    }

    #[test]
    fn renames_once() {
        let room = json!({"room": {"room_id": "room-1", "name": "New"}});
        let fake = Fake::new([lose(), refuse("storage_unavailable"), Ok(room), refuse("invalid_params")]);
        let ask = || block_on(rename(&fake, &key(), &"e".into(), "New"));
        assert!(matches!(ask(), Err(Failure::Unclear)) && matches!(ask(), Err(Failure::Unclear)));
        assert!(ask().is_ok() && matches!(ask(), Err(Failure::Refused(_))));
        let params = json!({"profile": "work", "room_id": "room-1", "event_id": "e", "name": "New"});
        assert!(fake.asked().iter().all(|it| *it == ("groups.rename".to_owned(), params.clone())));
    }

    #[test]
    fn says_nothing_if_the_group_got_the_name_without_an_answer() {
        assert_eq!(unanswered("New", "New"), None);
        assert!(unanswered("Old", "New").is_some());
    }

    #[test]
    fn a_new_name_is_not_news() {
        let event = |seq| json!({"seq": seq, "created_at": 50.});
        assert_eq!(event_at(7, &event(8)), Some(50.));
        assert_eq!(event_at(7, &event(9)), None, "somebody wrote before it");
        let room = |id: &str, updated_at| {
            let mut room = rooms::tests::room();
            (room.key.id, room.updated_at) = (id.into(), updated_at);
            room
        };
        let renamed = BTreeMap::from([("a".into(), (50., 10.)), ("c".into(), (40., 5.))]);
        let mut rooms = [room("a", 50.), room("b", 20.), room("c", 60.)];
        // While it is renamed, Hermes says it before the answer comes.
        let mut changes = Changes::default();
        changes.going.insert("b".into(), (Change::Rename, Some(20.)));
        rooms[1].updated_at = 70.;
        changes.hold(&mut rooms);
        keep_places(&mut rooms, &renamed);
        let order = rooms.iter().map(|room| (&*room.key.id, room.updated_at)).collect::<Vec<_>>();
        assert_eq!(order, [("c", 60.), ("b", 20.), ("a", 10.)], "something happened in c since then");
    }

    #[test]
    fn other_agents_are_not_news_either() {
        let room = json!({"latest_seq": 8, "updated_at": 50.});
        assert_eq!(changed_at(7, &room), Some(50.));
        assert_eq!(changed_at(6, &room), None, "somebody wrote before it");
    }

    #[test]
    fn no_message_goes_to_other_agents_than_those_in_view() {
        let mut changes = Changes::default();
        assert_eq!(changes.blocker(&"a".into()), None);
        for (change, is_blocked) in
            [(Change::Rename, false), (Change::Notes, false), (Change::Agents, true), (Change::Delete, true)]
        {
            changes.going.insert("a".into(), (change, None));
            assert_eq!(changes.blocker(&"a".into()).is_some(), is_blocked);
        }
        // The change is done, and the tab hasn't read it yet.
        let shown = rooms::tests::room();
        let mut known = Room { latest: shown.latest + 1, ..shown.clone() };
        assert!(!has_newer_agents(&known, &shown), "only something new was written");
        known.members.pop();
        assert!(has_newer_agents(&known, &shown));
        assert!(!has_newer_agents(&shown, &known), "the tab knows more than the list");
        known.latest = shown.latest;
        assert!(!has_newer_agents(&known, &shown));
    }

    #[test]
    fn only_the_last_new_names_are_remembered() {
        let mut renamed: BTreeMap<_, _> =
            (0..=MAX_RENAMED).map(|id| (RoomId::new(id.to_string()), (1000. - id as f64, 0.))).collect();
        forget_first(&mut renamed);
        assert_eq!(renamed.len(), MAX_RENAMED);
        assert!(!renamed.contains_key(&*MAX_RENAMED.to_string()), "it is the oldest");
        forget_first(&mut renamed);
        assert_eq!(renamed.len(), MAX_RENAMED);
    }

    #[test]
    fn says_what_is_lost() {
        let text = what_is_lost("Trip", &["Home".into(), "Server".into()], Some(Status::Idle), None, false);
        assert_eq!(
            text,
            "This deletes “Trip” and its whole history for you and its agents on Home and Server. Files and notes \
             that the agents made elsewhere stay. This can't be undone."
        );
        let text = what_is_lost("Trip", &[], Some(Status::Working), Some(false), false);
        assert!(text.contains("you and its agents. ") && text.contains("Its agents are still working."));
        assert!(text.ends_with("Your message that may not have arrived is lost too."));
        let text = what_is_lost("Trip", &[], Some(Status::Waiting), None, false);
        assert!(text.contains("Its agents are waiting or paused.") && !text.contains("working"));
        let text = what_is_lost("Trip", &[], None, Some(true), false);
        assert!(
            text.contains("If its agents are working") && text.ends_with("Your unsent message is lost too.")
        );
        let text = what_is_lost("Trip", &[], Some(Status::Idle), None, true);
        assert!(text.ends_with("What you said in it isn't written down yet, and is lost too."));
    }

    #[test]
    fn says_why_in_plain_words() {
        let say = |reason: &str| why(&refuse(reason).unwrap_err(), "Home", "Server");
        assert_eq!(
            say("peer_unreachable"),
            "Home can't reach Server, where it has to take back its access to the agents. The agents were stopped, \
             but the group stays. Try again when Server can be reached."
        );
        assert_eq!(say("invalid_params"), "Hermes refused it, without saying why.");
        assert_eq!(not_renamed("Trip", "Tour", "Why."), "Couldn't rename “Trip” to “Tour”. Why.");
        assert_eq!(
            delete_unclear("Home", "Trip"),
            "Home didn't answer, so it isn't clear whether “Trip” was deleted. The app is checking."
        );
        assert_eq!(still_there("Trip"), "“Trip” wasn't deleted. You can try again.");
        let reasons = [
            "room_stop_pending",
            "peer_revoke_unsupported",
            "invalid_params",
            "authority_conflict",
            "room_membership_busy",
            "room_membership_conflict",
            "room_membership_lead",
            "room_membership_identity",
            "room_membership_peer",
        ];
        for reason in reasons {
            assert!(!say(reason).contains('_') && !say(reason).contains("Hermes says"), "{reason}");
        }
    }
}
