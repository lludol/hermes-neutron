//! Deletes many chats at once: those without a message, or those that weren't used for long. The app counts them and shows
//! their names, asks, and then deletes exactly those, one after another. It looks at each of them once more right before.
//!
//! It lives as long as the window, so that a deletion goes on if the settings are closed.

mod check;
mod view;

pub use self::check::Found;
use self::check::{Step, What};
use crate::{
    api::Session,
    chat::ChatKey,
    gateway::{Gateway, Refusal},
    ids::{ChatId, ProfileId},
    routines::calls::send,
    work,
};
use futures::future::join_all;
use gpui::{
    App, AppContext, AsyncApp, Context, Entity, EventEmitter, SharedString, Task, WeakEntity, Window,
};
use gpui_kit::component::{
    IndexPath,
    searchable_list::{SearchableListItem, SearchableVec},
    select::{SelectEvent, SelectState},
};
use serde_json::json;
use std::{collections::HashMap, collections::HashSet, rc::Rc, sync::Arc, time::Duration};

/// So many chats leave the list at once, since that sorts and draws it again.
const MOST_AT_ONCE: usize = 20;

/// When Hermes is asked about a chat after an answer that got lost. It may still be at it.
const LOOKS: [Duration; 3] = [Duration::from_secs(1), Duration::from_secs(4), Duration::from_secs(10)];

/// Why a chat stays.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Kept {
    Open,
    /// Hermes works in it, waits for the user, or has a command that still runs.
    Working,
    Unread,
    /// The user wrote something there that Hermes may not have.
    Unsent,
    Pinned,
    /// It isn't as it was when it was counted.
    Used,
    /// It has messages that were taken back.
    Filled,
    /// Others would go with it that the user wasn't told about.
    Attached,
}

impl Kept {
    const ALL: [Self; 8] = [
        Self::Open,
        Self::Working,
        Self::Unread,
        Self::Unsent,
        Self::Pinned,
        Self::Used,
        Self::Filled,
        Self::Attached,
    ];

    fn of_many(self, count: usize) -> String {
        let (are, were) = if count == 1 { ("is", "was") } else { ("are", "were") };
        match self {
            Self::Open => format!("{count} that {are} open"),
            Self::Working => format!("{count} where Hermes isn't done"),
            Self::Unread => format!("{count} that {are} unread"),
            Self::Unsent => format!("{count} with something that you didn't send"),
            Self::Pinned => format!("{count} that {are} pinned"),
            Self::Used => format!("{count} that {were} used or changed meanwhile"),
            Self::Filled => format!("{count} with messages that were taken back"),
            Self::Attached => format!("{count} with other chats that belong to {}", its(count)),
        }
    }
}

fn its(count: usize) -> &'static str {
    if count == 1 { "it" } else { "them" }
}

/// “2 that are open, 1 that is unread”.
fn list(kept: &[Kept]) -> Option<String> {
    let count = |why: Kept| kept.iter().filter(|it| **it == why).count();
    let parts = Kept::ALL.into_iter().map(|why| (why, count(why))).filter(|(_, count)| *count > 0);
    let parts = parts.map(|(why, count)| why.of_many(count)).collect::<Vec<_>>();
    (!parts.is_empty()).then(|| parts.join(", "))
}

fn chats(count: usize) -> String {
    format!("{count} {}", if count == 1 { "chat" } else { "chats" })
}

/// Says why a chat has to stay, as far as this app knows.
pub type Guard = Rc<dyn Fn(&Found, &App) -> Option<Kept>>;

pub enum CleanupEvent {
    /// Hermes has deleted these chats.
    Deleted(Vec<ChatKey>),
    /// All is done that could be done, and this is what the user has to know about the rest.
    Ended(Option<String>),
}

/// A machine with the profiles that are shown.
#[derive(Clone)]
pub struct Source {
    pub machine: SharedString,
    pub name: SharedString,
    /// Missing while the machine isn't connected.
    pub connection: Option<(Arc<Gateway>, Session)>,
    pub profiles: Vec<ProfileId>,
}

impl PartialEq for Source {
    fn eq(&self, other: &Self) -> bool {
        let is_same = match (&self.connection, &other.connection) {
            (Some((gateway, session)), Some((other, its))) => Arc::ptr_eq(gateway, other) && session == its,
            (None, None) => true,
            _ => false,
        };
        is_same
            && (&self.machine, &self.name, &self.profiles) == (&other.machine, &other.name, &other.profiles)
    }
}

/// Where the user wants to clean up.
#[derive(Clone, Debug, Default, PartialEq)]
enum Place {
    #[default]
    All,
    Machine(SharedString),
    Profile(SharedString, ProfileId),
}

impl Place {
    fn has(&self, machine: &SharedString, profile: &ProfileId) -> bool {
        match self {
            Self::All => true,
            Self::Machine(it) => it == machine,
            Self::Profile(it, name) => (it, name) == (machine, profile),
        }
    }
}

/// Something to choose, with its name.
#[derive(Clone, PartialEq)]
struct Item<T>(T, SharedString);

impl<T: Clone + PartialEq + 'static> SearchableListItem for Item<T> {
    type Value = T;

    fn title(&self) -> SharedString {
        self.1.clone()
    }

    fn value(&self) -> &T {
        &self.0
    }
}

type Choices<T> = Entity<SelectState<SearchableVec<Item<T>>>>;

/// The chats of one profile that would be deleted.
struct Group {
    /// “Home: work”, or only the profile if there is one machine.
    name: SharedString,
    chats: Vec<Found>,
}

#[derive(Default)]
struct Count {
    groups: Vec<Group>,
    kept: Vec<Kept>,
    problems: Vec<Problem>,
}

/// Why nothing could be counted somewhere, and where that is.
struct Problem {
    why: String,
    of: Vec<SharedString>,
}

impl Problem {
    fn text(&self) -> String {
        format!("Couldn't look at the chats of {}. {}", crate::words::names(&self.of), self.why)
    }
}

impl Count {
    fn total(&self) -> usize {
        self.groups.iter().map(|group| group.chats.len()).sum()
    }
}

enum Stage {
    Ready,
    Counting(
        #[expect(dead_code, reason = "it only has to live, since it stops when it is dropped")] Task<()>,
    ),
    Counted(Count),
    Deleting {
        done: usize,
        total: usize,
        is_stopping: bool,
    },
}

/// How it went on one machine.
struct Outcome {
    machine: SharedString,
    gone: usize,
    kept: Vec<Kept>,
    /// Why Hermes didn't want to delete some, and how many.
    refused: Vec<(String, usize)>,
    /// How many weren't tried.
    left: usize,
    end: End,
}

#[derive(Debug, PartialEq)]
enum End {
    Done,
    Stopped,
    Away,
    Failed(String),
    /// There was no clear answer about this chat. It is still there, if that is known.
    Unclear {
        title: SharedString,
        is_there: bool,
    },
}

pub struct Cleanup {
    sources: Vec<Source>,
    guard: Guard,
    /// The page was shown, so it matters which machines can do it.
    is_needed: bool,
    /// Whether the Hermes of a machine can do it, once it said so.
    able: HashMap<SharedString, bool>,
    asking: HashSet<SharedString>,
    what: What,
    place: Place,
    whats: Option<Choices<What>>,
    places: Option<Choices<Place>>,
    /// What `places` offers now.
    offered: Vec<Item<Place>>,
    stage: Stage,
    /// The profile whose chats are listed.
    open: Option<usize>,
    scroll: gpui::UniformListScrollHandle,
    /// What to say about the last deletion, and whether that is an error.
    report: Vec<(String, bool)>,
}

impl EventEmitter<CleanupEvent> for Cleanup {}

impl Cleanup {
    pub fn new(guard: Guard) -> Self {
        Self {
            sources: Vec::new(),
            guard,
            is_needed: false,
            able: HashMap::new(),
            asking: HashSet::new(),
            what: What::default(),
            place: Place::default(),
            whats: None,
            places: None,
            offered: Vec::new(),
            stage: Stage::Ready,
            open: None,
            scroll: gpui::UniformListScrollHandle::new(),
            report: Vec::new(),
        }
    }

    fn is_deleting(&self) -> bool {
        matches!(self.stage, Stage::Deleting { .. })
    }

    /// The settings are opened again. A deletion goes on, and all else begins anew.
    pub fn reset(&mut self) {
        self.is_needed = false;
        if !self.is_deleting() {
            self.stage = Stage::Ready;
            self.report.clear();
        }
    }

    /// The page is shown.
    pub fn show(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.is_needed = true;
        if self.whats.is_none() {
            let items = What::ALL.map(|what| Item(what, name_of(what))).to_vec();
            let whats = choices(items, false, window, cx);
            cx.subscribe(&whats, |this, _, SelectEvent::Confirm(picked), cx| {
                this.what = picked.unwrap_or(this.what);
                this.forget(cx);
            })
            .detach();
            let places = choices(Vec::new(), true, window, cx);
            cx.subscribe(&places, |this, _, SelectEvent::Confirm(picked), cx| {
                this.place = picked.clone().unwrap_or_default();
                this.forget(cx);
            })
            .detach();
            (self.whats, self.places) = (Some(whats), Some(places));
        }
        self.probe(cx);
    }

    /// Takes over which machines and profiles there are.
    pub fn set_sources(&mut self, sources: Vec<Source>, cx: &mut Context<Self>) {
        // The list changes often, and mostly not in what matters here.
        if self.sources == sources {
            return;
        }
        // Another Hermes can be there after a new connection.
        for source in &sources {
            let old = self.sources.iter().find(|it| it.machine == source.machine);
            if source.connection.is_some() && old.is_none_or(|old| old.connection.is_none()) {
                self.asking.remove(&source.machine);
            }
        }
        self.able.retain(|machine, _| sources.iter().any(|source| source.machine == *machine));
        self.sources = sources;
        self.probe(cx);
        cx.notify();
    }

    /// Finds out which machines can do it.
    fn probe(&mut self, cx: &mut Context<Self>) {
        if !self.is_needed {
            return;
        }
        for source in &self.sources {
            let Some((_, session)) = source.connection.clone() else { continue };
            if !self.asking.insert(source.machine.clone()) {
                continue;
            }
            let machine = source.machine.clone();
            cx.spawn(async move |this, cx| {
                let clock =
                    cx.background_spawn(async move { session.run(|client| client.clean_up_clock()) }).await;
                this.update(cx, |this, cx| {
                    match clock {
                        Ok(clock) => _ = this.able.insert(machine, clock.is_some()),
                        // The page asks again when it is opened.
                        Err(_) => _ = this.asking.remove(&machine),
                    }
                    cx.notify();
                })
                .ok();
            })
            .detach();
        }
    }

    /// The machines that can do it. One that isn't connected now is still among them.
    fn able_sources(&self) -> impl Iterator<Item = &Source> {
        self.sources.iter().filter(|source| self.able.get(&source.machine) == Some(&true))
    }

    /// Where the user can clean up.
    fn all_places(&self) -> Vec<Item<Place>> {
        let sources = self.able_sources().collect::<Vec<_>>();
        let mut places = Vec::new();
        if sources.iter().map(|source| source.profiles.len()).sum::<usize>() > 1 {
            places.push(Item(Place::All, "All profiles".into()));
        }
        for source in &sources {
            if self.sources.len() > 1 && sources.len() > 1 && source.profiles.len() > 1 {
                let name = format!("{}: all profiles", source.name).into();
                places.push(Item(Place::Machine(source.machine.clone()), name));
            }
            places.extend(source.profiles.iter().map(|profile| {
                Item(Place::Profile(source.machine.clone(), profile.clone()), self.name(source, profile))
            }));
        }
        places
    }

    /// Keeps the list of the places up to date.
    fn update_places(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let all = self.all_places();
        if self.offered == all {
            return;
        }
        let Some(places) = self.places.clone() else { return };
        if !all.iter().any(|it| it.0 == self.place) {
            // What was counted was of another place.
            if !self.is_deleting() && !matches!(self.stage, Stage::Ready) {
                self.stage = Stage::Ready;
            }
            self.place = all.first().map(|it| it.0.clone()).unwrap_or_default();
        }
        self.offered = all.clone();
        let place = self.place.clone();
        places.update(cx, |places, cx| {
            places.set_items(SearchableVec::new(all), window, cx);
            places.set_selected_value(&place, window, cx);
        });
    }

    /// “Home: work”, or only the profile if there is one machine.
    fn name(&self, source: &Source, profile: &ProfileId) -> SharedString {
        match self.sources.len() {
            0..=1 => profile.text(),
            _ => format!("{}: {profile}", source.name).into(),
        }
    }

    /// What was counted isn't what the user wants any more.
    fn forget(&mut self, cx: &mut Context<Self>) {
        if !self.is_deleting() {
            self.stage = Stage::Ready;
            self.report.clear();
        }
        cx.notify();
    }

    /// Finds the chats that would be deleted.
    fn count(&mut self, cx: &mut Context<Self>) {
        if self.is_deleting() {
            return;
        }
        self.report.clear();
        self.open = None;
        let (what, place) = (self.what, self.place.clone());
        let counting = self.able_sources().filter_map(|source| {
            let is_wanted = |profile: &&ProfileId| place.has(&source.machine, profile);
            let profiles = source.profiles.iter().filter(is_wanted);
            let profiles = profiles.map(|it| (self.name(source, it), it.clone())).collect::<Vec<_>>();
            (!profiles.is_empty()).then(|| count_on(source.clone(), profiles, what, cx.to_async()))
        });
        let counting = counting.collect::<Vec<_>>();
        let task = cx.spawn(async move |this, cx| {
            let answers = join_all(counting).await;
            this.update(cx, |this, cx| {
                let mut count = Count::default();
                for (groups, kept, problems) in answers {
                    count.groups.extend(groups);
                    count.kept.extend(kept);
                    for (name, why) in problems {
                        match count.problems.iter_mut().find(|it| it.why == why) {
                            Some(problem) => problem.of.push(name),
                            None => count.problems.push(Problem { why, of: vec![name] }),
                        }
                    }
                }
                this.stage = Stage::Counted(count);
                this.look(cx);
            })
            .ok();
        });
        self.stage = Stage::Counting(task);
        cx.notify();
    }

    /// Takes out what has to stay by now.
    fn look(&mut self, cx: &mut Context<Self>) {
        let guard = self.guard.clone();
        let Stage::Counted(count) = &mut self.stage else { return };
        for group in &mut count.groups {
            group.chats.retain(|chat| match guard(chat, cx) {
                Some(why) => {
                    count.kept.push(why);
                    false
                }
                None => true,
            });
        }
        if count.groups.iter().any(|group| group.chats.is_empty()) {
            count.groups.retain(|group| !group.chats.is_empty());
            self.open = None;
        }
        cx.notify();
    }

    /// Asks before what was counted is deleted.
    fn ask(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // The user can have opened one of them since.
        self.look(cx);
        let Stage::Counted(count) = &self.stage else { return };
        let total = count.total();
        if total == 0 {
            return;
        }
        let groups = count.groups.iter().map(|group| (&group.name, group.chats.len())).collect::<Vec<_>>();
        let text = question(&groups, self.what);
        let (title, agree) = (format!("Delete {}?", chats(total)), format!("Delete {}", chats(total)));
        // Exactly these, also if the page counts again behind the question.
        let asked = count.groups.iter().flat_map(|group| group.chats.iter().cloned()).collect::<Vec<_>>();
        let (this, asked) = (cx.weak_entity(), Rc::new(asked));
        crate::ask::confirm(title, text, agree, window, cx, move |cx| {
            this.update(cx, |this, cx| this.delete(&asked, cx)).ok();
        });
    }

    /// Deletes what the user agreed to, as far as it is still as it was.
    fn delete(&mut self, asked: &[Found], cx: &mut Context<Self>) {
        if self.is_deleting() {
            return;
        }
        let total = asked.len();
        self.stage = Stage::Deleting { done: 0, total, is_stopping: false };
        self.report.clear();
        let mut machines: Vec<(SharedString, SharedString, Vec<Found>)> = Vec::new();
        for chat in asked {
            let id = &chat.key.machine;
            match machines.iter_mut().find(|(machine, ..)| machine == id) {
                Some((.., chats)) => chats.push(chat.clone()),
                None => {
                    let source = self.sources.iter().find(|source| source.machine == *id);
                    let name = source.map_or_else(|| id.clone(), |source| source.name.clone());
                    machines.push((id.clone(), name, vec![chat.clone()]));
                }
            }
        }
        cx.spawn(async move |this, cx| {
            let deleting = machines.into_iter().map(|(_, name, chats)| {
                let (this, mut cx) = (this.clone(), cx.clone());
                async move { delete_on(&this, name, chats, &mut cx).await }
            });
            let outcomes = join_all(deleting).await;
            this.update(cx, |this, cx| {
                this.stage = Stage::Ready;
                this.report = report(total, &outcomes);
                let gone = outcomes.iter().map(|it| it.gone).sum::<usize>();
                let lines = this.report.iter().map(|(line, _)| line.as_str()).collect::<Vec<_>>();
                cx.emit(CleanupEvent::Ended((gone < total).then(|| lines.join(" "))));
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn stop(&mut self, cx: &mut Context<Self>) {
        match &mut self.stage {
            Stage::Counting(_) => self.stage = Stage::Ready,
            Stage::Deleting { is_stopping, .. } => *is_stopping = true,
            _ => {}
        }
        cx.notify();
    }

    /// Whether the next chat can be deleted now, or why not.
    fn next(&self, chat: &Found, cx: &App) -> Next {
        if matches!(self.stage, Stage::Deleting { is_stopping: true, .. }) {
            return Next::End(End::Stopped);
        }
        let source = self.sources.iter().find(|source| source.machine == chat.key.machine);
        let Some((_, session)) = source.and_then(|source| source.connection.clone()) else {
            return Next::End(End::Away);
        };
        (self.guard)(chat, cx).map_or(Next::Delete(session), Next::Keep)
    }

    fn step(&mut self, cx: &mut Context<Self>) {
        if let Stage::Deleting { done, .. } = &mut self.stage {
            *done += 1;
            cx.notify();
        }
    }
}

enum Next {
    Delete(Session),
    Keep(Kept),
    End(End),
}

fn choices<T: Clone + PartialEq + 'static>(
    items: Vec<Item<T>>,
    can_be_long: bool,
    window: &mut Window,
    cx: &mut Context<Cleanup>,
) -> Choices<T> {
    let first = (!items.is_empty()).then(IndexPath::default);
    cx.new(|cx| SelectState::new(SearchableVec::new(items), first, window, cx).searchable(can_be_long))
}

fn name_of(what: What) -> SharedString {
    match what.span() {
        None => "Empty chats".into(),
        Some(span) => format!("Not used for {span}").into(),
    }
}

/// Finds the chats of these profiles of a machine, each with its name.
async fn count_on(
    source: Source,
    profiles: Vec<(SharedString, ProfileId)>,
    what: What,
    cx: AsyncApp,
) -> (Vec<Group>, Vec<Kept>, Vec<(SharedString, String)>) {
    let (mut groups, mut kept, mut problems) = (Vec::new(), Vec::new(), Vec::new());
    let failed = |why: String| (Vec::new(), Vec::new(), vec![(source.name.clone(), why)]);
    let Some((gateway, session)) = source.connection else {
        return failed("It is not connected.".into());
    };
    let asked = session.clone();
    let clock = cx.background_spawn(async move { asked.run(|client| client.clean_up_clock()) }).await;
    let clock = match clock {
        Ok(Some(clock)) => clock,
        Ok(None) => return failed("Its Hermes is too old.".into()),
        Err(error) => return failed(error.to_string()),
    };
    for (name, profile) in profiles {
        // A command in the background can run for months without a word in its chat.
        let running = match running(&gateway, &profile).await {
            Ok(running) => running,
            Err(why) => {
                problems.push((name, why));
                continue;
            }
        };
        let (session, machine) = (session.clone(), source.machine.clone());
        let finding = cx.background_spawn(async move {
            check::find(|request| send(&session, request), &machine, &profile, what, clock)
        });
        match finding.await {
            Ok(found) => {
                let is_running = |chat: &Found| chat.keys().any(|key| running.contains(&key.id));
                let (at_work, chats): (Vec<_>, Vec<_>) = found.into_iter().partition(is_running);
                kept.extend(at_work.iter().map(|_| Kept::Working));
                groups.push(Group { name, chats });
            }
            Err(why) => problems.push((name, why)),
        }
    }
    (groups, kept, problems)
}

/// The chats of a profile where something goes on besides the turns. Hermes refuses to delete those with a turn.
async fn running(gateway: &Gateway, profile: &ProfileId) -> Result<HashSet<ChatId>, String> {
    match gateway.call("subagent.roster", json!({"profile": profile})).await {
        Ok(answer) => Ok(work::overview(&answer).into_keys().collect()),
        // It doesn't run this profile, or is too old to say it.
        Err(error) if error.is::<Refusal>() => Ok(HashSet::new()),
        Err(error) => Err(error.to_string()),
    }
}

/// Deletes these chats of one machine, one after another, since each keeps the database of Hermes busy.
async fn delete_on(
    this: &WeakEntity<Cleanup>,
    machine: SharedString,
    chats: Vec<Found>,
    cx: &mut AsyncApp,
) -> Outcome {
    let mut outcome =
        Outcome { machine, gone: 0, kept: Vec::new(), refused: Vec::new(), left: 0, end: End::Done };
    let mut gone = Vec::new();
    let total = chats.len();
    for (index, chat) in chats.into_iter().enumerate() {
        let next = this.read_with(cx, |this, cx| this.next(&chat, cx));
        let step = match next.unwrap_or(Next::End(End::Stopped)) {
            Next::Delete(session) => {
                let asked = chat.clone();
                let deleting =
                    cx.background_spawn(
                        async move { check::delete(|request| send(&session, request), &asked) },
                    );
                deleting.await
            }
            Next::Keep(why) => Step::Kept(why),
            Next::End(end) => {
                (outcome.left, outcome.end) = (total - index, end);
                break;
            }
        };
        let step = match step {
            Step::Unclear => match look_again(this, &chat, cx).await {
                Some(false) => Step::Gone,
                it => {
                    let is_there = it.is_some();
                    let end = End::Unclear { title: chat.title.clone(), is_there };
                    (outcome.left, outcome.end) = (total - index - 1, end);
                    break;
                }
            },
            step => step,
        };
        match step {
            Step::Gone => {
                outcome.gone += 1;
                gone.push(chat.key);
            }
            Step::Kept(why) => outcome.kept.push(why),
            Step::Refused(why) => match outcome.refused.iter_mut().find(|(it, _)| *it == why) {
                Some((_, count)) => *count += 1,
                None => outcome.refused.push((why, 1)),
            },
            Step::Failed(why) => {
                (outcome.left, outcome.end) = (total - index, End::Failed(why));
                break;
            }
            // It was looked at above.
            Step::Unclear => {}
        }
        this.update(cx, |this, cx| this.step(cx)).ok();
        if gone.len() >= MOST_AT_ONCE {
            let gone = std::mem::take(&mut gone);
            this.update(cx, |_, cx| cx.emit(CleanupEvent::Deleted(gone))).ok();
        }
    }
    if !gone.is_empty() {
        this.update(cx, |_, cx| cx.emit(CleanupEvent::Deleted(gone))).ok();
    }
    outcome
}

/// Finds out whether a chat is still there after no clear answer. Nothing is sent again. There is no answer if Hermes
/// can't be asked.
async fn look_again(this: &WeakEntity<Cleanup>, chat: &Found, cx: &mut AsyncApp) -> Option<bool> {
    let mut last = None;
    for pause in LOOKS {
        cx.background_executor().timer(pause).await;
        // The connection can be a new one by now.
        let session = this.read_with(cx, |this, _| {
            let source = this.sources.iter().find(|source| source.machine == chat.key.machine)?;
            Some(source.connection.as_ref()?.1.clone())
        });
        let Ok(Some(session)) = session else { continue };
        let key = chat.key.clone();
        let asking =
            cx.background_spawn(async move { check::is_there(|request| send(&session, request), &key) });
        last = asking.await.or(last);
        if last == Some(false) {
            break;
        }
    }
    last
}

/// How many profiles a question names.
const MAX_NAMED: usize = 5;

/// What the user has to know before these are deleted.
fn question(groups: &[(&SharedString, usize)], what: What) -> String {
    let total = groups.iter().map(|(_, count)| count).sum::<usize>();
    let were = if total == 1 { "wasn't" } else { "weren't" };
    let which = match what.span() {
        None if total == 1 => " without a message".into(),
        None => " without messages".into(),
        Some(span) => format!(" that {were} used for {span}"),
    };
    let places = match groups {
        [(name, _)] => format!(", from {name}"),
        _ => {
            let mut names = groups.iter().take(MAX_NAMED).map(|(name, count)| format!("{count} from {name}"));
            let mut names = names.by_ref().collect::<Vec<_>>();
            let others = groups.iter().skip(MAX_NAMED).map(|(_, count)| count).sum::<usize>();
            if others > 0 {
                names.push(format!("{others} from other profiles"));
            }
            format!(": {}", crate::words::names(&names))
        }
    };
    let all = if total == 1 { "it" } else { "all of them" };
    format!(
        "This will permanently delete {}{which}{places}. You lose {all} on all your apps. This cannot be undone.",
        chats(total)
    )
}

/// What to say after a deletion, and whether that is an error.
fn report(total: usize, outcomes: &[Outcome]) -> Vec<(String, bool)> {
    let gone = outcomes.iter().map(|it| it.gone).sum::<usize>();
    let first = match gone {
        0 => "No chat was deleted.".into(),
        _ if gone == total => format!("{} deleted.", chats(gone)),
        _ => format!("{gone} of {} deleted.", chats(total)),
    };
    let mut lines = vec![(first, false)];
    let kept = outcomes.iter().flat_map(|it| it.kept.iter().copied()).collect::<Vec<_>>();
    lines.extend(list(&kept).map(|kept| (format!("These stayed: {kept}."), false)));
    let mut refused: Vec<(&str, usize)> = Vec::new();
    for (why, count) in outcomes.iter().flat_map(|it| &it.refused) {
        match refused.iter_mut().find(|(it, _)| it == why) {
            Some((_, sum)) => *sum += count,
            None => refused.push((why, *count)),
        }
    }
    lines.extend(
        refused.into_iter().map(|(why, count)| (format!("Couldn't delete {}. {why}", chats(count)), true)),
    );
    let is_stopped = outcomes.iter().any(|it| it.end == End::Stopped);
    if is_stopped {
        lines.push(("You stopped it. The others are still there.".into(), false));
    }
    for Outcome { machine, left, end, .. } in outcomes {
        let others = match left {
            0 => String::new(),
            1 => " 1 more chat there stays.".into(),
            left => format!(" {left} more chats there stay."),
        };
        let line = match end {
            End::Done | End::Stopped => continue,
            End::Away => format!("{machine} is not connected any more.{others}"),
            End::Failed(why) => format!("{machine} stopped answering. {why}{others}"),
            End::Unclear { title, is_there: true } => {
                format!(
                    "Hermes did not answer clearly for “{title}” on {machine}, and it is still there.{others}"
                )
            }
            End::Unclear { title, is_there: false } => format!(
                "There was no answer for “{title}” on {machine}, so it isn't clear whether it was deleted. The \
                 list will show it once Hermes is back.{others}"
            ),
        };
        lines.push((line, true));
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    fn outcome(gone: usize, left: usize, end: End) -> Outcome {
        Outcome { machine: "Home".into(), gone, kept: Vec::new(), refused: Vec::new(), left, end }
    }

    fn lines(total: usize, outcomes: &[Outcome]) -> Vec<String> {
        report(total, outcomes).into_iter().map(|(line, _)| line).collect()
    }

    #[test]
    fn asks_with_the_number_and_the_places() {
        let (work, home) = ("work".into(), "home".into());
        assert_eq!(
            question(&[(&work, 30), (&home, 1)], What::Unused(180)),
            "This will permanently delete 31 chats that weren't used for 6 months: 30 from work and 1 from \
             home. You lose all of them on all your apps. This cannot be undone."
        );
        assert_eq!(
            question(&[(&work, 1)], What::Empty),
            "This will permanently delete 1 chat without a message, from work. You lose it on all your apps. \
             This cannot be undone."
        );
        let names = (0..8).map(|index| SharedString::from(format!("p{index}"))).collect::<Vec<_>>();
        let text = question(&names.iter().map(|name| (name, 2)).collect::<Vec<_>>(), What::Empty);
        assert!(text.contains("2 from p4 and 6 from other profiles.") && !text.contains("p5"));
    }

    #[test]
    fn says_what_stayed_and_why() {
        assert_eq!(lines(42, &[outcome(42, 0, End::Done)]), ["42 chats deleted."]);
        assert_eq!(lines(1, &[outcome(1, 0, End::Done)]), ["1 chat deleted."]);
        let mut home = outcome(2, 0, End::Done);
        home.kept = vec![Kept::Used, Kept::Open, Kept::Used];
        home.refused = vec![("Another login owns that.".into(), 2)];
        let mut server = outcome(1, 0, End::Done);
        server.refused = vec![("Another login owns that.".into(), 1)];
        assert_eq!(
            lines(9, &[home, server]),
            [
                "3 of 9 chats deleted.",
                "These stayed: 1 that is open, 2 that were used or changed meanwhile.",
                "Couldn't delete 3 chats. Another login owns that.",
            ]
        );
        let stopped = [outcome(3, 4, End::Stopped), outcome(0, 2, End::Stopped)];
        let end = "You stopped it. The others are still there.";
        assert_eq!(lines(9, &stopped), ["3 of 9 chats deleted.", end]);
    }

    #[test]
    fn says_what_is_not_clear() {
        let unclear = |is_there, left| {
            let outcome = outcome(0, left, End::Unclear { title: "Roof".into(), is_there });
            let mut lines = report(3, &[outcome]);
            assert!(lines[1].1, "it is an error");
            lines.remove(1).0
        };
        let there = "Hermes did not answer clearly for “Roof” on Home, and it is still there.";
        assert_eq!(unclear(true, 0), there);
        assert_eq!(unclear(true, 1), format!("{there} 1 more chat there stays."));
        assert!(unclear(false, 2).ends_with("once Hermes is back. 2 more chats there stay."));
        assert_eq!(
            lines(3, &[outcome(1, 2, End::Away)]),
            ["1 of 3 chats deleted.", "Home is not connected any more. 2 more chats there stay."]
        );
    }

    #[test]
    fn a_place_has_its_profiles() {
        let (machine, profile) = (SharedString::from("m"), ProfileId::new("work"));
        assert!(Place::All.has(&machine, &profile));
        assert!(Place::Machine("m".into()).has(&machine, &profile));
        assert!(!Place::Machine("n".into()).has(&machine, &profile));
        assert!(Place::Profile("m".into(), "work".into()).has(&machine, &profile));
        // Two machines can have a profile with the same name.
        assert!(!Place::Profile("n".into(), "work".into()).has(&machine, &profile));
    }
}
