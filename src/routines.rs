//! The routines: what Hermes does on a schedule, which it calls cron jobs. This is the list, and it has all that the
//! tiles with a single one show too.

pub mod calls;
pub mod due;
pub mod job;
pub mod saved;
pub mod schedule;
mod stop;

pub use self::calls::Created;
use self::{
    calls::{Answer, Changed, Listed, Started},
    due::Change,
    job::{Fields, Group, Routine, Run, State, Target},
    schedule::Schedule,
};
use crate::{
    ago::user_zone,
    api::{Request, Session},
    aside::About,
    chat::{ChatKey, Key},
    ids::{ProfileId, RoutineId},
    inbox::{
        Inbox,
        mail::{self, Pace},
    },
    origin::{self, OriginWidths},
    sidebar::{Sidebar, notice_box},
    theme::{BAR_HEIGHT, Theme, icon_slot, loader, title_tooltip},
    tiles::{DragLabel, Dragged},
};
use futures::channel::oneshot;
use gpui::{
    Context, Div, ElementId, Entity, EventEmitter, FontWeight, Rems, SharedString, Task, Window, div,
    prelude::*, px, rems, size,
};
use gpui_kit::component::{
    Icon, IconName, Sizable, VirtualListScrollHandle,
    button::{Button, ButtonVariants},
    v_virtual_list,
};
use jiff::{Timestamp, tz::TimeZone};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::HashMap,
    rc::Rc,
    thread,
    time::{Duration, Instant},
};

/// A run changes a routine a few times in a row.
const UPDATE_DELAY: Duration = Duration::from_secs(1);

/// How often the times are drawn again.
const TICK: Duration = Duration::from_secs(30);

/// Hermes doesn't announce each run, so a routine in view that runs is looked at after these pauses.
const WATCH_PAUSES: [u64; 5] = [5, 10, 20, 40, 60];

/// The scheduler looks once a minute for what is due. After this, a run that was due has begun.
pub const START_TIME: i64 = 70;

/// What was read longer ago is read again when the user comes back to it.
const FRESH: Duration = Duration::from_secs(60);

/// By now, Hermes has the run that the user started, as a rule.
const START_SHOWS: Duration = Duration::from_secs(2);

/// If a run that the user started doesn't show for so long, nobody knows whether it began.
const SHOW_TIME: Duration = Duration::from_secs(120);

/// A row has two lines, and one more if something is wrong.
const ROW_HEIGHT: Rems = rems(3.);
const PROBLEM_HEIGHT: Rems = rems(4.);
const TITLE_HEIGHT: Rems = rems(2.25);

pub enum RoutinesEvent {
    Open(RoutineRef),
    /// The user wants to make one.
    New,
    /// Hermes doesn't have it any more.
    Gone(RoutineKey),
    /// The user wants everything to be tried again now.
    Refresh,
}

/// The profile is the one that has the routine.
pub type RoutineKey = Key<RoutineId>;

/// A routine that can be opened. The id of its key is the one of the job.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RoutineRef {
    pub routine: RoutineKey,
    pub title: SharedString,
}

/// What a profile has.
struct Shelf {
    profile: ProfileId,
    /// It is here only for an open tile if not.
    is_shown: bool,
    routines: Vec<Routine>,
    /// Hermes answered at least once.
    is_read: bool,
    /// Why the last question failed. The routines are older then.
    error: Option<SharedString>,
    /// The user waits for the answer.
    is_loading: bool,
    /// Hermes is being asked, or was a short while ago.
    is_asking: bool,
    /// Something changed since then.
    is_outdated: bool,
    asked_at: Option<Instant>,
    pace: Pace,
    asking: Task<()>,
    /// How often it was looked at in a row because something runs.
    watched: usize,
    watching: Task<()>,
}

impl Shelf {
    fn new(profile: ProfileId, is_shown: bool) -> Self {
        Self {
            profile,
            is_shown,
            routines: Vec::new(),
            is_read: false,
            error: None,
            is_loading: false,
            is_asking: false,
            is_outdated: false,
            asked_at: None,
            pace: Pace::default(),
            asking: Task::ready(()),
            watched: 0,
            watching: Task::ready(()),
        }
    }
}

struct Machine {
    id: SharedString,
    name: SharedString,
    /// There is none while the machine isn't connected.
    session: Option<Session>,
    /// Whether its Hermes has routines, once that is known.
    has_routines: Option<bool>,
    shelves: Vec<Shelf>,
}

/// A run that the user started. As long as this is there, there can't be a second one.
struct Start {
    at: Instant,
    /// What the routine said about its last run before.
    before: String,
}

/// Whether the user paused a routine or let it go on, and when Hermes knew it, if it does already.
struct Switch {
    is_paused: bool,
    known_at: Option<Instant>,
}

fn not_connected() -> Answer {
    Answer::Lost { may_have_arrived: false, why: "The machine isn't connected.".into() }
}

enum Row {
    Title(Group, usize),
    Routine(Box<Routine>),
}

/// What a tile can know about its routine.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Presence {
    /// Hermes is being asked.
    Loading,
    Offline,
    Failed,
    Here,
    /// Hermes answered, and doesn't have it.
    Gone,
}

pub struct Routines {
    /// It knows how wide the list is.
    sidebar: Entity<Sidebar>,
    inbox: Entity<Inbox>,
    machines: Vec<Machine>,
    rows: Vec<Row>,
    /// The page is where the list of chats can be.
    is_in_view: bool,
    /// Those in the tiles.
    open: Vec<RoutineKey>,
    selected: Option<RoutineKey>,
    starts: HashMap<RoutineKey, Start>,
    switches: HashMap<RoutineKey, Switch>,
    /// The run of each routine that the user told Hermes to stop.
    stops: HashMap<RoutineKey, stop::Stop>,
    /// What is being deleted.
    deleting: Vec<RoutineKey>,
    /// What didn't work, for the tile of the routine.
    problems: HashMap<RoutineKey, SharedString>,
    /// The same for a routine that isn't open, which is said below the list.
    notice: Option<SharedString>,
    pub zone: TimeZone,
    scroll: VirtualListScrollHandle,
}

impl EventEmitter<RoutinesEvent> for Routines {}

impl Routines {
    pub fn new(sidebar: Entity<Sidebar>, inbox: Entity<Inbox>, cx: &mut Context<Self>) -> Self {
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(TICK).await;
                // A run can be late without anything that says so.
                if this.update(cx, |this, cx| this.arrange(cx)).is_err() {
                    return;
                }
            }
        })
        .detach();
        Self {
            sidebar,
            inbox,
            machines: Vec::new(),
            rows: Vec::new(),
            is_in_view: false,
            open: Vec::new(),
            selected: None,
            starts: HashMap::new(),
            switches: HashMap::new(),
            stops: HashMap::new(),
            deleting: Vec::new(),
            problems: HashMap::new(),
            notice: None,
            zone: user_zone(),
            scroll: VirtualListScrollHandle::new(),
        }
    }

    /// Whether any Hermes that is connected has routines. If the page `is_open`, it stays while a connection is
    /// lost.
    pub fn is_available(&self, is_open: bool) -> bool {
        let has_routines = |machine: &Machine| machine.has_routines == Some(true);
        self.machines.iter().any(|it| has_routines(it) && (is_open || it.session.is_some()))
    }

    fn machine(&self, id: &SharedString) -> Option<&Machine> {
        self.machines.iter().find(|machine| machine.id == *id)
    }

    fn shelf(&self, id: &SharedString, profile: &ProfileId) -> Option<&Shelf> {
        self.machine(id)?.shelves.iter().find(|shelf| shelf.profile == *profile)
    }

    fn shelf_mut(&mut self, id: &SharedString, profile: &ProfileId) -> Option<&mut Shelf> {
        let machine = self.machines.iter_mut().find(|machine| machine.id == *id)?;
        machine.shelves.iter_mut().find(|shelf| shelf.profile == *profile)
    }

    fn known_machine(&mut self, id: &SharedString) -> &mut Machine {
        let index = self.machines.iter().position(|machine| machine.id == *id).unwrap_or_else(|| {
            let (id, name) = (id.clone(), SharedString::default());
            self.machines.push(Machine { id, name, session: None, has_routines: None, shelves: Vec::new() });
            self.machines.len() - 1
        });
        &mut self.machines[index]
    }

    pub fn routine(&self, key: &RoutineKey) -> Option<&Routine> {
        self.shelf(&key.machine, &key.profile)?.routines.iter().find(|routine| routine.key == *key)
    }

    fn routine_mut(&mut self, key: &RoutineKey) -> Option<&mut Routine> {
        let shelf = self.shelf_mut(&key.machine, &key.profile)?;
        shelf.routines.iter_mut().find(|routine| routine.key == *key)
    }

    /// Whether there is a routine, and why not if there is none.
    pub fn presence(&self, key: &RoutineKey) -> (Presence, Option<SharedString>) {
        if self.routine(key).is_some() {
            return (Presence::Here, None);
        }
        if self.machine(&key.machine).is_none_or(|machine| machine.session.is_none()) {
            return (Presence::Offline, None);
        }
        match self.shelf(&key.machine, &key.profile) {
            Some(shelf) if shelf.error.is_some() => (Presence::Failed, shelf.error.clone()),
            Some(shelf) if shelf.is_read => (Presence::Gone, None),
            _ => (Presence::Loading, None),
        }
    }

    pub fn is_connected(&self, id: &SharedString) -> bool {
        self.machine(id).is_some_and(|machine| machine.session.is_some())
    }

    /// The name of a machine, if there are several.
    pub fn machine_name(&self, id: &SharedString, cx: &gpui::App) -> Option<SharedString> {
        let has_machines = self.sidebar.read(cx).has_machines();
        self.machine(id).filter(|_| has_machines).map(|machine| machine.name.clone())
    }

    /// The profiles that a new routine can be for, with the name of the machine if there are several.
    pub fn homes(&self, cx: &gpui::App) -> Vec<(SharedString, ProfileId, Option<SharedString>)> {
        let has_machines = self.sidebar.read(cx).has_machines();
        let machines =
            self.machines.iter().filter(|it| it.session.is_some() && it.has_routines == Some(true));
        let homes = machines.flat_map(|machine| {
            // Those without an answer yet are there too.
            let shelves = machine.shelves.iter().filter(|shelf| shelf.is_shown);
            shelves.map(|shelf| {
                let name = has_machines.then(|| machine.name.clone());
                (machine.id.clone(), shelf.profile.clone(), name)
            })
        });
        homes.collect()
    }

    /// The profile that a new routine is for at first.
    pub fn usual_home(&self, cx: &gpui::App) -> Option<(SharedString, ProfileId)> {
        let homes = self.homes(cx);
        let usual = self.sidebar.read(cx).usual_profile();
        let is_home = |(machine, profile): &(SharedString, ProfileId)| {
            homes.iter().any(|(id, name, _)| id == machine && name == profile)
        };
        usual.filter(is_home).or_else(|| homes.first().map(|(id, profile, _)| (id.clone(), profile.clone())))
    }

    pub fn has_inbox(&self, id: &SharedString, cx: &gpui::App) -> bool {
        self.inbox.read(cx).is_on(id)
    }

    /// Takes over the machines and their profiles that are shown, and asks for those that are new.
    pub fn set_profiles(
        &mut self,
        shown: Vec<(SharedString, SharedString, Vec<ProfileId>)>,
        cx: &mut Context<Self>,
    ) {
        let mut has_changed = false;
        for machine in &mut self.machines {
            let profiles = shown.iter().find(|(id, ..)| *id == machine.id).map(|(.., profiles)| profiles);
            for shelf in &mut machine.shelves {
                let is_shown = profiles.is_some_and(|profiles| profiles.contains(&shelf.profile));
                has_changed |= shelf.is_shown != is_shown;
                shelf.is_shown = is_shown;
            }
        }
        for (id, name, profiles) in shown {
            let machine = self.known_machine(&id);
            has_changed |= machine.name != name;
            machine.name = name;
            for profile in profiles {
                self.add_shelf(&id, profile, true, cx);
            }
        }
        if has_changed {
            self.drop_shelves();
            self.arrange(cx);
        }
    }

    fn add_shelf(&mut self, id: &SharedString, profile: ProfileId, is_shown: bool, cx: &mut Context<Self>) {
        let machine = self.known_machine(id);
        if !machine.shelves.iter().any(|shelf| shelf.profile == profile) {
            machine.shelves.push(Shelf::new(profile.clone(), is_shown));
            self.load(id, &profile, cx);
        }
    }

    /// Forgets the profiles that are neither shown nor in a tile.
    fn drop_shelves(&mut self) {
        for machine in &mut self.machines {
            let is_open = |shelf: &Shelf| {
                self.open.iter().any(|key| key.machine == machine.id && key.profile == shelf.profile)
            };
            machine.shelves.retain(|shelf| shelf.is_shown || is_open(shelf));
        }
    }

    /// Takes over the connection to a machine, or that there is none.
    pub fn set_session(&mut self, id: &SharedString, session: Option<Session>, cx: &mut Context<Self>) {
        let machine = self.known_machine(id);
        machine.session = session;
        for shelf in &mut machine.shelves {
            (shelf.asking, shelf.watching) = (Task::ready(()), Task::ready(()));
            (shelf.is_asking, shelf.is_loading) = (false, false);
        }
        self.load_machine(id, cx);
        cx.notify();
    }

    pub fn remove_machine(&mut self, id: &SharedString, cx: &mut Context<Self>) {
        self.machines.retain(|machine| machine.id != *id);
        self.arrange(cx);
    }

    /// Takes over which routines are in the tiles, and which of them is the active one.
    pub fn set_open(&mut self, open: Vec<RoutineKey>, active: Option<RoutineKey>, cx: &mut Context<Self>) {
        if self.selected != active {
            self.selected = active;
            cx.notify();
        }
        if self.open == open {
            return;
        }
        let new: Vec<_> = open.iter().filter(|key| !self.open.contains(key)).cloned().collect();
        self.open = open;
        self.problems.retain(|key, _| self.open.contains(key));
        for key in new.into_iter().filter(|key| !key.is_new()) {
            self.add_shelf(&key.machine, key.profile.clone(), false, cx);
            self.freshen(&key.machine, &key.profile, cx);
        }
        self.drop_shelves();
    }

    /// Takes over whether the page is where the user can see it.
    pub fn set_in_view(&mut self, is_in_view: bool, cx: &mut Context<Self>) {
        if std::mem::replace(&mut self.is_in_view, is_in_view) || !is_in_view {
            return;
        }
        for (id, profile) in self.places() {
            self.freshen(&id, &profile, cx);
        }
    }

    fn places(&self) -> Vec<(SharedString, ProfileId)> {
        let places = self.machines.iter().flat_map(|machine| {
            machine.shelves.iter().map(|shelf| (machine.id.clone(), shelf.profile.clone()))
        });
        places.collect()
    }

    /// Whether the user can see routines of a profile now.
    fn is_seen(&self, id: &SharedString, profile: &ProfileId) -> bool {
        self.is_in_view || self.open.iter().any(|key| key.machine == *id && key.profile == *profile)
    }

    /// Asks again if something may have changed while nobody looked.
    fn freshen(&mut self, id: &SharedString, profile: &ProfileId, cx: &mut Context<Self>) {
        let Some(shelf) = self.shelf(id, profile).filter(|shelf| !shelf.is_asking) else { return };
        if shelf.is_outdated || shelf.asked_at.is_none_or(|asked_at| asked_at.elapsed() > FRESH) {
            self.ask(id, profile, Duration::ZERO, cx);
        }
        self.watch(id, profile, cx);
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        self.notice = None;
        let ids: Vec<_> = self.machines.iter().map(|machine| machine.id.clone()).collect();
        ids.iter().for_each(|id| self.load_machine(id, cx));
        cx.emit(RoutinesEvent::Refresh);
        cx.notify();
    }

    fn load_machine(&mut self, id: &SharedString, cx: &mut Context<Self>) {
        for (_, profile) in self.places().into_iter().filter(|(machine, _)| machine == id) {
            self.load(id, &profile, cx);
        }
    }

    /// Asks for the routines of a profile now.
    pub fn load(&mut self, id: &SharedString, profile: &ProfileId, cx: &mut Context<Self>) {
        if self.ask(id, profile, Duration::ZERO, cx)
            && let Some(shelf) = self.shelf_mut(id, profile)
        {
            shelf.is_loading = true;
            shelf.pace = Pace::default();
            cx.notify();
        }
    }

    /// Hermes says that chats of a machine changed. A run is one too, and changes its routine when it begins and
    /// when it ends.
    pub fn chats_changed(&mut self, id: &SharedString, payload: &Value, cx: &mut Context<Self>) {
        // A run is never among the chats, unless the user went on with it, and its id says nothing.
        let sidebar = self.sidebar.read(cx);
        let changed = mail::changed(payload, |profile, session| {
            let (profile, session) = (profile.clone(), session.clone());
            sidebar.updated_at(&ChatKey { machine: id.clone(), profile, id: session }).is_none()
        });
        self.update_soon(
            id,
            |profile| match &changed {
                mail::Changed::All => true,
                mail::Changed::Only(only) => only.contains(profile),
            },
            cx,
        );
    }

    /// Hermes says that routines changed, and not in which profile.
    pub fn routines_changed(&mut self, id: &SharedString, cx: &mut Context<Self>) {
        self.update_soon(id, |_| true, cx);
    }

    fn update_soon(
        &mut self,
        id: &SharedString,
        has_changed: impl Fn(&ProfileId) -> bool,
        cx: &mut Context<Self>,
    ) {
        if self.machine(id).is_none_or(|machine| machine.has_routines == Some(false)) {
            return;
        }
        for (_, profile) in
            self.places().into_iter().filter(|(machine, profile)| machine == id && has_changed(profile))
        {
            let is_seen = self.is_seen(id, &profile);
            match self.shelf_mut(id, &profile) {
                // It is asked when the user comes to look at it.
                Some(shelf) if shelf.is_asking || !is_seen => shelf.is_outdated = true,
                _ => _ = self.ask(id, &profile, UPDATE_DELAY, cx),
            }
        }
    }

    /// Asks for the routines of a profile after a while, and again for as long as they change or if that failed.
    /// Returns whether there is a connection.
    fn ask(
        &mut self,
        id: &SharedString,
        profile: &ProfileId,
        delay: Duration,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(session) = self.machine(id).and_then(|machine| machine.session.clone()) else {
            return false;
        };
        let Some(shelf) = self.shelf_mut(id, profile) else { return false };
        shelf.is_asking = true;
        let (id, profile) = (id.clone(), profile.clone());
        shelf.asking = cx.spawn(async move |this, cx| {
            if !delay.is_zero() {
                cx.background_executor().timer(delay).await;
            }
            loop {
                let asked_at = Instant::now();
                let start = this.update(cx, |this, _| {
                    if let Some(shelf) = this.shelf_mut(&id, &profile) {
                        (shelf.is_asking, shelf.is_outdated) = (true, false);
                        shelf.asked_at = Some(asked_at);
                    }
                });
                if start.is_err() {
                    return;
                }
                let (session, request) = (session.clone(), calls::list(&profile));
                let answer = cx.background_spawn(async move { calls::send(&session, &request) }).await;
                let answered = this
                    .update(cx, |this, cx| this.answered(&id, &profile, calls::listed(answer), asked_at, cx));
                let Ok(Some(pause)) = answered else { return };
                cx.background_executor().timer(pause).await;
                let wait = this.update(cx, |this, _| {
                    let is_seen = this.is_seen(&id, &profile);
                    let shelf = this.shelf_mut(&id, &profile)?;
                    let is_wanted = shelf.is_outdated && is_seen;
                    // While it waits for a retry, a change is a reason to ask at once, which ends this task.
                    shelf.is_asking = is_wanted;
                    if is_wanted { Some(Duration::ZERO) } else { shelf.pace.retry }
                });
                let Ok(Some(wait)) = wait else { return };
                if !wait.is_zero() {
                    cx.background_executor().timer(wait).await;
                }
            }
        });
        true
    }

    /// Takes over the routines of a profile, or why there are none. Returns for how long not to ask again.
    fn answered(
        &mut self,
        id: &SharedString,
        profile: &ProfileId,
        answer: Listed,
        asked_at: Instant,
        cx: &mut Context<Self>,
    ) -> Option<Duration> {
        let (zone, now) = (self.zone.clone(), Timestamp::now());
        let mut gone = Vec::new();
        let machine = self.machines.iter_mut().find(|machine| machine.id == *id)?;
        let shelf = machine.shelves.iter_mut().find(|shelf| shelf.profile == *profile)?;
        shelf.is_loading = false;
        shelf.error = None;
        match answer {
            Listed::Jobs(jobs) => {
                machine.has_routines = Some(true);
                let routines = jobs.iter().filter_map(|job| Routine::parse(id, profile, job, &zone, now));
                let mut routines: Vec<_> = routines.collect();
                let is_here = |key: &RoutineKey| routines.iter().any(|routine| routine.key == *key);
                let old = shelf.routines.iter().map(|routine| &routine.key);
                gone.extend(old.filter(|key| !is_here(key)).cloned());
                self.switches.retain(|key, switch| {
                    let is_other = key.machine != *id || key.profile != *profile;
                    is_other || switch.known_at.is_none_or(|known_at| known_at > asked_at)
                });
                for routine in &mut routines {
                    if let Some(switch) = self.switches.get(&routine.key) {
                        routine.switch(switch.is_paused);
                    }
                }
                let latest = |all: &[Routine]| all.iter().map(|it| it.latest.clone()).collect::<Vec<_>>();
                if latest(&shelf.routines) != latest(&routines) {
                    shelf.watched = 0;
                }
                shelf.pace.answered(shelf.routines != routines);
                shelf.routines = routines;
                shelf.is_read = true;
            }
            Listed::Unknown => {
                machine.has_routines = Some(false);
                shelf.routines.clear();
                shelf.is_read = true;
                shelf.pace.failed(false);
            }
            Listed::NotServed => {
                shelf.routines.clear();
                shelf.is_read = true;
                shelf.pace.failed(false);
            }
            Listed::Refused { why, can_pass, is_known } => {
                // If all profiles fail, the user should learn why. Who may not see them doesn't miss them.
                if is_known {
                    machine.has_routines.get_or_insert(true);
                }
                shelf.error = Some(why.into());
                shelf.pace.failed(can_pass);
            }
            Listed::Lost(why) => {
                shelf.error = Some(why.into());
                shelf.pace.failed(true);
            }
        }
        self.check_starts(id, profile, asked_at);
        self.check_stops(id, profile, asked_at);
        self.watch(id, profile, cx);
        // Read after `watch`, which shortens it while a run begins or ends.
        let pause = self.shelf(id, profile)?.pace.pause;
        self.arrange(cx);
        for key in gone {
            self.forget(&key);
            cx.emit(RoutinesEvent::Gone(key));
        }
        Some(pause)
    }

    fn forget(&mut self, key: &RoutineKey) {
        self.starts.remove(key);
        self.switches.remove(key);
        self.stops.remove(key);
        self.problems.remove(key);
        self.deleting.retain(|it| it != key);
    }

    /// Sees whether the runs that the user started began, also if Hermes never answers.
    fn check_starts(&mut self, id: &SharedString, profile: &ProfileId, asked_at: Instant) {
        let of_shelf = |key: &&RoutineKey| key.machine == *id && key.profile == *profile;
        let keys: Vec<_> = self.starts.keys().filter(of_shelf).cloned().collect();
        for key in keys {
            let (Some(routine), Some(start)) = (self.routine(&key), self.starts.get(&key)) else { continue };
            if routine.is_running || asked_at <= start.at {
                continue;
            }
            if routine.latest != start.before {
                // It is over already.
                self.starts.remove(&key);
            } else if asked_at - start.at > SHOW_TIME {
                self.starts.remove(&key);
                self.report(&key, &Started::Unknown("Hermes didn't answer.".into()));
            }
        }
    }

    /// Looks at a profile again while one of its routines runs, and after the next one was due. This ends when the
    /// user doesn't look at it any more.
    fn watch(&mut self, id: &SharedString, profile: &ProfileId, cx: &mut Context<Self>) {
        let is_seen = self.is_seen(id, profile);
        let has_start = self.starts.keys().any(|key| key.machine == *id && key.profile == *profile);
        let changes_soon = self.changes_soon(id, profile);
        let Some(shelf) = self.shelf_mut(id, profile) else { return };
        // Answers that bring nothing new are asked for less and less often, which would show the end late.
        if changes_soon && shelf.error.is_none() {
            (shelf.watched, shelf.pace) = (0, Pace::default());
        }
        shelf.watching = Task::ready(());
        if !is_seen || shelf.error.is_some() {
            return;
        }
        let now = Timestamp::now().as_second();
        let delay = if has_start || shelf.routines.iter().any(|routine| routine.is_running) {
            let pause = WATCH_PAUSES[shelf.watched.min(WATCH_PAUSES.len() - 1)];
            shelf.watched += 1;
            pause
        } else {
            let next = shelf.routines.iter().filter_map(|routine| routine.next);
            // One that is late is asked about only when Hermes says something.
            let due = next.map(|next| next.as_second() + START_TIME).filter(|due| *due > now).min();
            let Some(due) = due else { return };
            (due - now) as u64
        };
        let (id, profile) = (id.clone(), profile.clone());
        shelf.watching = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_secs(delay)).await;
            this.update(cx, |this, cx| match this.shelf_mut(&id, &profile) {
                Some(shelf) if shelf.is_asking => shelf.is_outdated = true,
                _ => _ = this.ask(&id, &profile, Duration::ZERO, cx),
            })
            .ok();
        });
    }

    /// Puts the routines of all profiles into one list.
    fn arrange(&mut self, cx: &mut Context<Self>) {
        let now = Timestamp::now();
        let shelves = self.machines.iter().flat_map(|machine| &machine.shelves);
        let all = shelves.filter(|shelf| shelf.is_shown).flat_map(|shelf| shelf.routines.iter().cloned());
        let all = job::arrange(all.collect(), now);
        self.rows.clear();
        for group in all.chunk_by(|a, b| a.group(now) == b.group(now)) {
            self.rows.push(Row::Title(group[0].group(now), group.len()));
            self.rows.extend(group.iter().cloned().map(|routine| Row::Routine(Box::new(routine))));
        }
        cx.notify();
    }

    fn count(&self) -> usize {
        self.rows.iter().filter(|row| matches!(row, Row::Routine(_))).count()
    }

    /// Sends a request about a routine off the UI thread. There is no answer without a connection.
    fn send(&self, id: &SharedString, request: Request, cx: &mut Context<Self>) -> Task<Answer> {
        let Some(session) = self.machine(id).and_then(|machine| machine.session.clone()) else {
            return Task::ready(not_connected());
        };
        cx.background_spawn(async move { calls::send(&session, &request) })
    }

    /// The same for a request that changes a routine. `refuse` sees it as it is now, and can say why not to.
    fn change(
        &self,
        key: &RoutineKey,
        request: Request,
        refuse: impl FnOnce(&Value) -> Option<String> + Send + 'static,
        cx: &mut Context<Self>,
    ) -> Task<Answer> {
        let Some(session) = self.machine(&key.machine).and_then(|machine| machine.session.clone()) else {
            return Task::ready(not_connected());
        };
        let key = key.clone();
        cx.background_spawn(async move { calls::change(&session, &key, &request, refuse) })
    }

    /// Whether the user has just started it, and the list doesn't show that yet.
    pub fn is_starting(&self, key: &RoutineKey) -> bool {
        self.starts.contains_key(key)
    }

    /// Whether Hermes is being told to change it.
    pub fn is_changing(&self, key: &RoutineKey) -> bool {
        self.deleting.contains(key) || self.switches.get(key).is_some_and(|it| it.known_at.is_none())
    }

    pub fn problem(&self, key: &RoutineKey) -> Option<&SharedString> {
        self.problems.get(key)
    }

    pub fn dismiss(&mut self, key: &RoutineKey, cx: &mut Context<Self>) {
        self.problems.remove(key);
        cx.notify();
    }

    fn say(&mut self, key: &RoutineKey, text: String) {
        match self.open.contains(key) {
            true => _ = self.problems.insert(key.clone(), text.into()),
            false => self.notice = Some(text.into()),
        }
    }

    fn title(&self, key: &RoutineKey) -> SharedString {
        self.routine(key).map_or("The routine".into(), |routine| routine.title.clone())
    }

    /// Runs a routine now, which costs money. It is sent once for each click, and never again by itself.
    pub fn start(&mut self, key: &RoutineKey, cx: &mut Context<Self>) {
        let Some(routine) = self.routine(key) else { return };
        if routine.is_running || self.is_starting(key) || self.is_changing(key) {
            return;
        }
        let (before, is_paused) = (routine.latest.clone(), routine.state == State::Paused);
        let Some(session) = self.machine(&key.machine).and_then(|machine| machine.session.clone()) else {
            return;
        };
        self.problems.remove(key);
        let at = Instant::now();
        self.starts.insert(key.clone(), Start { at, before });
        let (answer, answered) = oneshot::channel();
        let (request, of, zone) = (calls::start(key), key.clone(), self.zone.clone());
        // To run it would also resume it, and more runs would follow.
        let refuse = move |job: &Value| {
            let routine = Routine::parse(&of.machine, &of.profile, job, &zone, Timestamp::now())?;
            (!is_paused && routine.state == State::Paused).then(|| {
                "It was paused meanwhile, and to run it would also resume it. Run it again if that is fine.".into()
            })
        };
        let of = key.clone();
        // The answer comes when the run is over, and would keep a place that others need for hours.
        thread::spawn(move || answer.send(calls::started(calls::change(&session, &of, &request, refuse))));
        let (machine, profile) = (key.machine.clone(), key.profile.clone());
        let key = key.clone();
        cx.spawn(async move |this, cx| {
            let answer =
                answered.await.unwrap_or(Started::Unknown("The app couldn't wait for Hermes.".into()));
            this.update(cx, |this, cx| {
                // It can be over for long, and another one be on its way.
                if this.starts.get(&key).is_some_and(|start| start.at == at) {
                    this.starts.remove(&key);
                    this.report(&key, &answer);
                }
                this.ask_again(&key, cx);
            })
            .ok();
        })
        .detach();
        self.watch_anew(&machine, &profile, cx);
        // Soon, so that the run can be stopped.
        self.ask(&machine, &profile, START_SHOWS, cx);
        cx.notify();
    }

    /// Looks often again, since something is about to happen.
    fn watch_anew(&mut self, id: &SharedString, profile: &ProfileId, cx: &mut Context<Self>) {
        if let Some(shelf) = self.shelf_mut(id, profile) {
            shelf.watched = 0;
        }
        self.watch(id, profile, cx);
    }

    /// Says what became of a run that the user started, if it isn't there to see.
    fn report(&mut self, key: &RoutineKey, started: &Started) {
        let title = self.title(key);
        let text = match started {
            Started::Done => return,
            Started::Busy => format!("“{title}” runs already, so Hermes didn't start it again."),
            Started::Gone => return self.say_gone(&title),
            Started::Refused(why) => format!("Couldn't run “{title}”. {why}"),
            Started::Unknown(why) => {
                format!("“{title}” may have started. {why} Look at its runs before you run it again.")
            }
        };
        self.say(key, text);
    }

    /// Asks at once, after something that the user did. An answer that is still on its way would be too old.
    fn ask_again(&mut self, key: &RoutineKey, cx: &mut Context<Self>) {
        self.ask(&key.machine, &key.profile, Duration::ZERO, cx);
    }

    /// Pauses a routine or lets it go on. The list shows it at once. Hermes may start a run then, and that `can_run`
    /// only if the user knows it.
    pub fn switch(&mut self, key: &RoutineKey, is_paused: bool, can_run: bool, cx: &mut Context<Self>) {
        if self.is_changing(key) || self.is_starting(key) {
            return;
        }
        let Some(routine) = self.routine_mut(key).filter(|routine| routine.can_switch()) else { return };
        let old = routine.clone();
        let is_due = !is_paused && old.starts_at_once(Change::Resume, Timestamp::now());
        routine.switch(is_paused);
        self.problems.remove(key);
        self.switches.insert(key.clone(), Switch { is_paused, known_at: None });
        self.arrange(cx);
        let (of, zone) = (key.clone(), self.zone.clone());
        let refuse = move |job: &Value| {
            let now = Timestamp::now();
            let routine = Routine::parse(&of.machine, &of.profile, job, &zone, now)?;
            (!is_paused && !can_run && routine.starts_at_once(Change::Resume, now))
                .then(|| "It may run at once now. Resume it again if that is fine.".into())
        };
        let answer = self.change(key, calls::switch(key, is_paused), refuse, cx);
        let key = key.clone();
        cx.spawn(async move |this, cx| {
            let answer = calls::changed(answer.await);
            this.update(cx, |this, cx| {
                let (what, title) = (if is_paused { "pause" } else { "resume" }, &old.title);
                let failure = match &answer {
                    Changed::Refused(why) => format!("Couldn't {what} “{title}”. {why}"),
                    Changed::Unknown(why) => format!("“{title}” may not be {what}d. {why}"),
                    Changed::Done(_) | Changed::Gone => String::new(),
                };
                match answer {
                    Changed::Done(_) => {
                        if let Some(switch) = this.switches.get_mut(&key) {
                            switch.known_at = Some(Instant::now());
                        }
                        if is_due {
                            this.ask_after_start(&key, cx);
                        }
                    }
                    Changed::Gone => {
                        this.gone(&key, cx);
                        this.say_gone(title);
                    }
                    Changed::Refused(_) | Changed::Unknown(_) => {
                        this.switches.remove(&key);
                        this.say(&key, failure);
                        if let Some(routine) = this.routine_mut(&key) {
                            *routine = old;
                        }
                        this.arrange(cx);
                    }
                }
                this.ask_again(&key, cx);
            })
            .ok();
        })
        .detach();
    }

    /// Asks again when Hermes has had the time to start or skip a run that is due now, since it may not announce it.
    fn ask_after_start(&self, key: &RoutineKey, cx: &mut Context<Self>) {
        let key = key.clone();
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_secs(START_TIME as u64)).await;
            this.update(cx, |this, cx| this.ask_again(&key, cx)).ok();
        })
        .detach();
    }

    /// Deletes a routine for good. The user was asked before.
    pub fn delete(&mut self, key: &RoutineKey, cx: &mut Context<Self>) {
        if self.is_changing(key) {
            return;
        }
        let title = self.title(key);
        self.problems.remove(key);
        self.deleting.push(key.clone());
        let answer = self.change(key, calls::delete(key), |_| None, cx);
        let key = key.clone();
        cx.spawn(async move |this, cx| {
            let answer = calls::changed(answer.await);
            this.update(cx, |this, cx| {
                this.deleting.retain(|it| *it != key);
                match answer {
                    Changed::Done(_) | Changed::Gone => this.gone(&key, cx),
                    Changed::Refused(why) => this.say(&key, format!("Couldn't delete “{title}”. {why}")),
                    Changed::Unknown(why) => this.say(&key, format!("“{title}” may not be deleted. {why}")),
                }
                this.ask_again(&key, cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    /// The tile is closed then, so this is said below the list.
    fn say_gone(&mut self, title: &str) {
        self.notice = Some(format!("Hermes doesn't have “{title}” any more.").into());
    }

    fn gone(&mut self, key: &RoutineKey, cx: &mut Context<Self>) {
        if let Some(shelf) = self.shelf_mut(&key.machine, &key.profile) {
            shelf.routines.retain(|routine| routine.key != *key);
        }
        self.forget(key);
        self.arrange(cx);
        cx.emit(RoutinesEvent::Gone(key.clone()));
    }

    /// Makes a routine. This is sent once, since a second one would do everything twice.
    pub fn create(
        &mut self,
        machine: &SharedString,
        profile: &ProfileId,
        fields: &Fields,
        cx: &mut Context<Self>,
    ) -> Task<Created> {
        let key = RoutineKey { machine: machine.clone(), profile: profile.clone(), id: RoutineId::default() };
        let answer = self.send(machine, calls::create(profile, fields.to_new()), cx);
        cx.spawn(async move |this, cx| {
            let created = calls::created(answer.await);
            this.update(cx, |this, cx| {
                if let Created::Done { id, job, .. } = &created {
                    this.take_saved(&RoutineKey { id: id.clone(), ..key.clone() }, job, cx);
                }
                // If nobody knows whether it is there, the list says it.
                this.ask_again(&key, cx);
            })
            .ok();
            created
        })
    }

    /// Changes a routine. The error says why that didn't work. To try that again does no harm.
    pub fn save(
        &mut self,
        key: &RoutineKey,
        changes: Value,
        can_run: bool,
        cx: &mut Context<Self>,
    ) -> Task<Result<(), SharedString>> {
        let (of, zone) = (key.clone(), self.zone.clone());
        let schedule = changes["schedule"].as_str().and_then(Schedule::parse);
        let refuse = move |job: &Value| {
            let now = Timestamp::now();
            let routine = Routine::parse(&of.machine, &of.profile, job, &zone, now)?;
            (!can_run && routine.starts_at_once(Change::Schedule(schedule.as_ref()?, &zone), now)).then(
                || "Its last run failed, and it may run at once now. Save it again if that is fine.".into(),
            )
        };
        let answer = self.change(key, calls::update(key, changes), refuse, cx);
        let key = key.clone();
        cx.spawn(async move |this, cx| {
            let answer = calls::changed(answer.await);
            let result = match &answer {
                Changed::Done(_) => Ok(()),
                Changed::Gone => Err("Hermes doesn't have this routine any more.".into()),
                Changed::Refused(why) => Err(SharedString::from(why.clone())),
                Changed::Unknown(why) => {
                    Err(format!("{why} Maybe it was saved. You can save it again.").into())
                }
            };
            this.update(cx, |this, cx| {
                if let Changed::Done(job) = &answer {
                    this.take_saved(&key, job, cx);
                }
                this.ask_again(&key, cx);
            })
            .ok();
            result
        })
    }

    /// Shows a routine as it was just saved. Hermes says nothing about its runs here.
    fn take_saved(&mut self, key: &RoutineKey, job: &Value, cx: &mut Context<Self>) {
        let parsed = Routine::parse(&key.machine, &key.profile, job, &self.zone, Timestamp::now());
        let Some(mut routine) = parsed.filter(|routine| routine.key == *key) else { return };
        let Some(shelf) = self.shelf_mut(&key.machine, &key.profile) else { return };
        match shelf.routines.iter_mut().find(|routine| routine.key == *key) {
            Some(old) => {
                routine.keep_runs(old);
                *old = routine;
            }
            None => shelf.routines.push(routine),
        }
        self.arrange(cx);
    }

    /// Reads the last runs of a routine.
    pub fn runs(
        &self,
        key: &RoutineKey,
        limit: usize,
        cx: &mut Context<Self>,
    ) -> Task<Result<Vec<Run>, SharedString>> {
        let answer = self.send(&key.machine, calls::runs(key, limit), cx);
        let (key, title) = (key.clone(), self.title(key));
        let live = self.routine(&key).and_then(|routine| routine.live.clone());
        cx.background_spawn(async move {
            match calls::changed(answer.await) {
                Changed::Done(answer) => job::runs(&key, &title, live.as_deref(), &answer)
                    .ok_or("Hermes gave an answer that this app can't read.".into()),
                Changed::Gone => Err("Hermes doesn't have this routine any more.".into()),
                Changed::Refused(why) | Changed::Unknown(why) => Err(why.into()),
            }
        })
    }

    /// Asks where a profile can send results. There are none if that can't be known, and the form does without.
    pub fn targets(
        &self,
        machine: &SharedString,
        profile: &ProfileId,
        cx: &mut Context<Self>,
    ) -> Task<Vec<Target>> {
        let answer = self.send(machine, calls::targets(profile), cx);
        cx.background_spawn(async move {
            match answer.await {
                Answer::Said(200, answer) => job::targets(&answer),
                _ => Vec::new(),
            }
        })
    }

    /// Asks a machine what a routine can be made with, which can take long.
    pub fn choices(&self, machine: &SharedString, request: Request, cx: &mut Context<Self>) -> Task<Answer> {
        let Some(session) = self.machine(machine).and_then(|machine| machine.session.clone()) else {
            return Task::ready(not_connected());
        };
        let answer = session.aside(About::Choices, move |session| calls::send(session, &request));
        cx.background_spawn(async move { answer.await.unwrap_or_else(|_| not_connected()) })
    }

    /// Why some of the routines are missing or old, a line for each reason.
    fn list_problems(&self, has_machines: bool) -> Vec<String> {
        let mut problems = Vec::new();
        for machine in self.machines.iter().filter(|machine| machine.has_routines == Some(true)) {
            let of_machine = |text: String| match has_machines {
                true => format!("{}: {text}", machine.name),
                false => text,
            };
            if machine.session.is_none() {
                problems.push(of_machine("Not connected. This is what was known before.".into()));
                continue;
            }
            let mut reasons: Vec<(&SharedString, Vec<&str>)> = Vec::new();
            for shelf in machine.shelves.iter().filter(|shelf| shelf.is_shown) {
                let Some(error) = &shelf.error else { continue };
                match reasons.iter_mut().find(|(reason, _)| *reason == error) {
                    Some((_, profiles)) => profiles.push(&shelf.profile),
                    None => reasons.push((error, vec![&shelf.profile])),
                }
            }
            problems.extend(reasons.into_iter().map(|(reason, profiles)| {
                of_machine(format!("Couldn't read the routines of {}. {reason}", profiles.join(", ")))
            }));
        }
        problems
    }

    fn shown_shelves(&self) -> impl Iterator<Item = &Shelf> {
        self.machines.iter().flat_map(|machine| &machine.shelves).filter(|shelf| shelf.is_shown)
    }

    fn header(&self, theme: Theme, cx: &mut Context<Self>) -> Div {
        let status = match (self.shown_shelves().any(|shelf| shelf.is_loading), self.count()) {
            (true, _) => "Loading…".to_owned(),
            (false, 0) => String::new(),
            (false, count) => count.to_string(),
        };
        let refresh = Button::new("refresh").ghost().small().icon(IconName::RefreshCw).tooltip("Refresh");
        let new = Button::new("new").ghost().small().icon(IconName::Plus).tooltip("New routine");
        div()
            .flex()
            .flex_none()
            .items_center()
            .gap_1()
            .pl_4()
            .pr_2()
            .h(BAR_HEIGHT)
            .child(div().font_weight(FontWeight::SEMIBOLD).child("Routines"))
            .child(div().flex_1().min_w_0().truncate().pl_1().text_xs().text_color(theme.muted).child(status))
            .child(refresh.on_click(cx.listener(|this, _, _, cx| this.refresh(cx))))
            .child(new.on_click(cx.listener(|_, _, _, cx| cx.emit(RoutinesEvent::New))))
    }

    fn row(
        &self,
        index: usize,
        routine: &Routine,
        widths: OriginWidths,
        is_narrow: bool,
        theme: Theme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let (key, now) = (&routine.key, Timestamp::now());
        let machine = self.machine_name(&key.machine, cx);
        let is_running = routine.is_running || self.is_starting(key);
        let (plan, before) = (routine.plan(), routine.before(now));
        let soon = if is_running { "Running".into() } else { routine.soon(now) };
        let problem = routine.issue(now).filter(|_| !is_running).map(|(issue, reason)| {
            let reason = crate::transcript::one_line(reason);
            SharedString::from(format!("{}. {reason}", issue.title()).trim_end().to_owned())
        });
        let title = origin::full_title(&routine.title, machine.as_ref(), &key.profile, is_narrow);
        let next = routine.next_in_words(now, &self.zone);
        let last = routine.last_in_words(now, &self.zone);
        let tooltip = format!("{title}\n{plan}\nNext run: {next}\nLast run: {last}");
        let tooltip = match &problem {
            Some(problem) => format!("{tooltip}\n{problem}"),
            None => tooltip,
        };
        let mark = icon_slot().map(|mark| match (is_running, &problem) {
            (true, _) => mark.child(loader(12., theme.accent)),
            (false, Some(_)) => {
                mark.child(Icon::new(IconName::TriangleAlert).xsmall().text_color(theme.warning))
            }
            (false, None) => mark,
        });
        let color = if is_running { theme.accent } else { theme.muted };
        let title = div().flex_1().min_w_0().truncate().child(routine.title.clone());
        let soon = div().flex_none().text_xs().text_color(color).child(soon);
        let title = div().flex().items_center().gap_2().line_height(rems(1.25)).child(title).child(soon);
        let detail = div().flex().gap_2().text_xs().line_height(rems(1.)).text_color(theme.muted);
        let detail = detail
            .child(div().flex_1().min_w_0().truncate().child(plan))
            // The tooltip has it too.
            .when(!is_narrow, |detail| detail.child(div().flex_none().child(before)));
        let problem = problem.map(|problem| {
            div().truncate().text_xs().line_height(rems(1.)).text_color(theme.error).child(problem)
        });
        let texts = div().flex_1().min_w_0().child(title).child(detail).children(problem);
        let content = div()
            // The tooltip belongs to the routine, and must go when another one moves here.
            .id(ElementId::Name(format!("{}/{}/{}", key.machine, key.profile, key.id).into()))
            .tooltip(title_tooltip(tooltip.into()))
            .size_full()
            .flex()
            .items_start()
            .gap_2()
            .py(rems(0.375))
            .child(
                // These stand beside the title.
                div().flex().flex_none().items_center().gap_2().h(rems(1.25)).child(mark).child(widths.draw(
                    machine,
                    &key.profile,
                    routine.hue,
                    is_narrow,
                    theme,
                )),
            )
            .child(texts);
        let is_selected = self.selected.as_ref() == Some(key);
        let (opened, label) =
            (RoutineRef { routine: key.clone(), title: routine.title.clone() }, routine.title.clone());
        div()
            .id(index)
            .size_full()
            .px_2()
            .cursor_pointer()
            .on_drag(Dragged::Routine(opened.clone()), move |_, _, _, cx| {
                let label = label.clone();
                cx.new(|_| DragLabel(label))
            })
            .on_click(cx.listener(move |_, _, _, cx| cx.emit(RoutinesEvent::Open(opened.clone()))))
            .child(
                div()
                    // Without an id, GPUI doesn't draw again when the pointer enters or leaves.
                    .id("row")
                    .size_full()
                    .px_2()
                    .rounded_md()
                    .map(|row| match is_selected {
                        true => row.bg(theme.accent.opacity(0.14)),
                        false => row.hover(|style| style.bg(theme.hover)),
                    })
                    .child(content),
            )
    }

    fn row_height(&self, row: &Row, now: Timestamp) -> Rems {
        match row {
            Row::Title(..) => TITLE_HEIGHT,
            Row::Routine(it) if it.issue(now).is_some() && !self.is_starting(&it.key) => PROBLEM_HEIGHT,
            Row::Routine(_) => ROW_HEIGHT,
        }
    }

    /// What stands there instead of the list.
    fn nothing(&self, theme: Theme, cx: &mut Context<Self>) -> Div {
        let text = match self.sidebar.read(cx).hides_profiles() {
            true => "No routines in the profiles shown",
            false => "No routines yet",
        };
        let about = "Hermes can do something for you each day, on some weekdays or once, also while this app is closed.";
        let new = Button::new("first-routine").small().primary().label("New routine");
        let new = new.on_click(cx.listener(|_, _, _, cx| cx.emit(RoutinesEvent::New)));
        let nothing = div().flex().flex_none().flex_col().gap_1().px_4().py_2().text_color(theme.muted);
        let can_make = !self.homes(cx).is_empty();
        nothing
            .child(text)
            .child(div().text_xs().child(about))
            .children(can_make.then(|| div().flex().pt_2().child(new)))
    }

    /// The message below the list.
    fn notice(&self, theme: Theme, cx: &mut Context<Self>) -> Option<Div> {
        let text = self.notice.clone()?;
        let close = Button::new("close-notice").small().outline().label("OK");
        let close = close.on_click(cx.listener(|this, _, _, cx| {
            this.notice = None;
            cx.notify();
        }));
        let text = div().line_clamp(4).text_ellipsis().text_color(theme.error).child(text);
        Some(notice_box(theme, text, vec![close]))
    }
}

impl Render for Routines {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::of(cx);
        let sidebar = self.sidebar.read(cx);
        let (width, has_machines) = (sidebar.chosen_width(), sidebar.has_machines());
        let is_narrow = origin::is_narrow(width, cx);
        let is_filled = |shelf: &Shelf| shelf.is_shown && !shelf.routines.is_empty();
        let machines = self.machines.iter().filter(|it| it.shelves.iter().any(is_filled));
        let machines = has_machines.then(|| machines.map(|machine| &machine.name));
        let profiles = self.shown_shelves().filter(|shelf| is_filled(shelf)).map(|shelf| &shelf.profile);
        let widths = OriginWidths::new(machines, profiles, width, window);
        let problems = self.list_problems(has_machines);
        let is_loading = self.shown_shelves().any(|shelf| shelf.is_loading);
        let is_empty = self.rows.is_empty() && problems.is_empty() && !is_loading;
        let nothing = is_empty.then(|| self.nothing(theme, cx));
        let problems = problems
            .into_iter()
            .map(|problem| div().flex_none().px_4().pb_2().text_xs().text_color(theme.error).child(problem));
        let (now, rem) = (Timestamp::now(), window.rem_size());
        let sizes = self.rows.iter().map(|row| size(px(0.), self.row_height(row, now).to_pixels(rem)));
        let rows =
            v_virtual_list(cx.entity(), "routines", Rc::new(sizes.collect()), move |this, range, _, cx| {
                let rows = range.filter_map(|index| Some((index, this.rows.get(index)?)));
                let rows = rows.map(|(index, row)| match row {
                    Row::Title(group, count) => div()
                        .size_full()
                        .flex()
                        .items_center()
                        .gap_2()
                        .px_4()
                        // It is closer to what is below.
                        .pt_2()
                        .text_xs()
                        .text_color(theme.muted)
                        .child(group.title())
                        .child(count.to_string())
                        .into_any_element(),
                    Row::Routine(routine) => {
                        this.row(index, routine, widths, is_narrow, theme, cx).into_any_element()
                    }
                });
                rows.collect::<Vec<_>>()
            });
        div()
            .flex()
            .flex_col()
            .size_full()
            .bg(theme.panel)
            .child(self.header(theme, cx))
            .children(problems)
            .children(nothing)
            .child(div().flex_1().min_h_0().pb_2().child(rows.track_scroll(&self.scroll)))
            .children(self.notice(theme, cx))
    }
}
