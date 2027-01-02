//! Cleans up the inbox: marks all results as read, and deletes one or all that are read. A result is a session of
//! Hermes, and to delete it is for good. So this looks right before the call which of those that the user agreed to
//! lose are still as the question said, and sends it once.

use super::{Inbox, InboxEvent, LIMIT, UPDATE_DELAY, archive::Act, is_not_served, mail::Item, reason};
use crate::{
    ago,
    api::{Request, Session, escape},
    chat::ChatKey,
    gateway::{Gateway, Refusal},
    ids::{ChatId, ProfileId},
    routines::calls::{Answer, send},
};
use futures::{
    StreamExt,
    future::{join, join_all},
    stream,
};
use gpui::{App, AppContext, AsyncApp, Context, SharedString, WeakEntity};
use jiff::{Timestamp, tz::TimeZone};
use serde_json::{Value, json};
use std::{
    cell::RefCell,
    collections::{HashMap, HashSet},
    rc::Rc,
    sync::Arc,
    time::{Duration, Instant},
};
use ureq::http::Method;

/// How many results a machine is told about at once.
const MOST: usize = 4;

/// Hermes gives no more runs at once.
const PAGE: usize = 100;

/// Runs that don't come into the inbox are among the others, but nobody needs to read all of them.
const MOST_PAGES: usize = 20;

/// A profile with many chats can take a while.
const PATIENCE: Duration = Duration::from_secs(120);

/// When the list is read after an answer that got lost. Hermes may still be at it.
const LOOKS: [Duration; 3] = [Duration::from_secs(1), Duration::from_secs(4), Duration::from_secs(10)];

/// What the app does takes longer than a moment then, and the header says so.
pub(super) const MOMENT: Duration = Duration::from_millis(500);

/// What the app does with several results.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Work {
    /// How many it told Hermes about, and of how many.
    Marking(usize, usize),
    Checking,
    Deleting,
    /// The same for the archive.
    Archiving(usize, usize),
    Restoring(usize, usize),
}

impl Work {
    pub fn words(self) -> String {
        match self {
            Self::Marking(done, total) => format!("Marking {done} of {total}…"),
            Self::Checking => "Checking…".into(),
            Self::Deleting => "Deleting…".into(),
            Self::Archiving(_, 1) => "Archiving…".into(),
            Self::Archiving(done, total) => format!("Archiving {done} of {total}…"),
            Self::Restoring(_, 1) => "Bringing it back…".into(),
            Self::Restoring(done, total) => format!("Bringing back {done} of {total}…"),
        }
    }
}

/// Whether the user went on with a run, which is an ordinary chat then.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Reply {
    No,
    Yes,
    Unknown,
}

impl Reply {
    /// The scheduler ends a run with a reason of its own. The first reason stays, and only the first turn after a reply
    /// takes it away. `inbox.list` doesn't have it, but the list of the sessions does, for the newest part of a run
    /// that was compressed too. Its `model_config` would be the one of the oldest part.
    fn of(row: &Value) -> Self {
        match row["end_reason"].as_str() {
            Some("cron_complete" | "cron_incomplete_no_output" | "cron_suppressed") => Self::No,
            Some(_) => Self::Unknown,
            None => Self::Yes,
        }
    }
}

/// Why a result stays.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Kept {
    Gone,
    Running,
    Unread,
    Replied,
    MaybeReplied,
    Draft,
}

impl Kept {
    const ALL: [Self; 5] = [Self::Running, Self::Unread, Self::Replied, Self::MaybeReplied, Self::Draft];

    /// What is said of `count` results. Those that are gone need no words.
    fn of_many(self, count: usize) -> String {
        let (runs, are) = if count == 1 { ("runs", "is") } else { ("run", "are") };
        match self {
            Self::Gone => String::new(),
            Self::Running => format!("{count} that still {runs}"),
            Self::Unread => format!("{count} that {are} unread"),
            Self::Replied => format!("{count} that you replied to"),
            Self::MaybeReplied => format!("{count} that you may have replied to"),
            Self::Draft => format!("{count} with a draft or a question on the side"),
        }
    }

    fn of_one(self) -> &'static str {
        match self {
            Self::Gone => "It isn't in the inbox any more.",
            Self::Running => "It still runs.",
            Self::Unread => "It is unread again.",
            Self::Replied => "There is a reply now.",
            Self::MaybeReplied => "Hermes doesn't say whether there is a reply now. Try again later.",
            Self::Draft => "There is a draft or a question on the side now.",
        }
    }
}

/// “2 that you replied to, 1 that still runs”.
fn list(kept: &[Kept]) -> Option<String> {
    let count = |why: Kept| kept.iter().filter(|it| **it == why).count();
    let parts = Kept::ALL.into_iter().map(|why| (why, count(why))).filter(|(_, count)| *count > 0);
    let parts = parts.map(|(why, count)| why.of_many(count)).collect::<Vec<_>>();
    (!parts.is_empty()).then(|| parts.join(", "))
}

/// What the question said that is lost, apart from read results that nobody replied to.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct Terms {
    pub unread: bool,
    pub replies: bool,
    pub draft: bool,
}

impl Terms {
    /// Why a result can't be deleted, or archived, under these terms. There is no item if the inbox doesn't have it.
    pub fn refuse(self, item: Option<&Item>, reply: Reply, has_draft: bool) -> Option<Kept> {
        let Some(item) = item else { return Some(Kept::Gone) };
        match reply {
            _ if item.is_running => Some(Kept::Running),
            _ if item.is_unread && !self.unread => Some(Kept::Unread),
            Reply::Yes if !self.replies => Some(Kept::Replied),
            Reply::Unknown if !self.replies => Some(Kept::MaybeReplied),
            _ if has_draft && !self.draft => Some(Kept::Draft),
            _ => None,
        }
    }
}

/// What the user wants to delete, or to archive.
#[derive(Clone, Debug, PartialEq)]
pub enum What {
    One(ChatKey),
    Read,
}

/// What to ask before anything is deleted.
pub struct Question {
    is_one: bool,
    /// When the only result came, and from where. Several of a routine have the same name.
    came: String,
    found: Vec<(Item, Reply)>,
    /// Machines that have read results in the list, and can't delete them now.
    away: Vec<SharedString>,
}

/// What the user agreed to.
#[derive(Clone, Debug)]
pub struct Plan {
    keys: Vec<ChatKey>,
    terms: Terms,
    /// The name of the result if it is only one.
    name: Option<SharedString>,
}

impl Question {
    /// The only result that it is about, if it was clicked.
    pub fn one(&self) -> Option<&Item> {
        self.found.first().filter(|_| self.is_one).map(|(item, _)| item)
    }

    /// The title and the text of the question, and what it is about. `has_draft` says whether the user wrote something
    /// in a result that isn't sent. If nothing can be deleted, there is only the reason.
    pub fn ask(&self, has_draft: impl Fn(&ChatKey) -> bool) -> Result<(&'static str, String, Plan), String> {
        const END: &str = "on all your apps. This cannot be undone.";
        if let Some(item) = self.one() {
            let (reply, has_draft) = (self.found[0].1, has_draft(&item.key));
            let (name, came) = (&item.name, &self.came);
            let mut text = format!("This will permanently delete “{name}”{came}, {END} The routine goes on.");
            let replies = match reply {
                Reply::No => None,
                Reply::Yes => Some("You replied to it, and all of that is lost too."),
                Reply::Unknown => Some("If you replied to it, all of that is lost too."),
            };
            let draft = has_draft.then_some("Drafts and questions on the side there are lost too.");
            for more in replies.into_iter().chain(draft) {
                text += &format!("\n\n{more}");
            }
            let terms = Terms { unread: item.is_unread, replies: reply != Reply::No, draft: has_draft };
            let plan = Plan { keys: vec![item.key.clone()], terms, name: Some(item.name.clone()) };
            return Ok(("Delete result?", text, plan));
        }
        let terms = Terms::default();
        let (mut keys, mut kept) = (Vec::new(), Vec::new());
        for (item, reply) in &self.found {
            match terms.refuse(Some(item), *reply, has_draft(&item.key)) {
                Some(why) => kept.push(why),
                None => keys.push(item.key.clone()),
            }
        }
        let stay = list(&kept).map(|kept| format!("These stay: {kept}."));
        let away = (!self.away.is_empty()).then(|| {
            let names = self.away.iter().map(|name| format!("“{name}”")).collect::<Vec<_>>().join(", ");
            format!("What is on {names} stays, since the app can't delete it there now.")
        });
        let more = stay.into_iter().chain(away).collect::<Vec<_>>();
        let (what, routines) = match keys.len() {
            0 => return Err(format!("There is nothing to delete. {}", more.join(" ")).trim_end().into()),
            1 => {
                ("1 read result, the whole run with all that Hermes did in it".into(), "The routine goes on.")
            }
            count => {
                let what = format!("{count} read results, each a whole run with all that Hermes did in it");
                (what, "The routines go on.")
            }
        };
        let mut text = format!("This will permanently delete {what}, {END} {routines}");
        if !more.is_empty() {
            text += &format!("\n\n{}", more.join(" "));
        }
        Ok(("Delete read results?", text, Plan { keys, terms, name: None }))
    }
}

/// Such as “ from today at 07:00 (Home, personal)”. What isn't known is left out.
fn came(delivered_at: f64, now: Timestamp, user: &TimeZone, from: Option<&str>) -> String {
    let time = Timestamp::from_second(delivered_at as i64).ok().filter(|_| delivered_at > 0.);
    let mut words = String::new();
    if let Some(time) = time {
        let mut when = ago::when(time, now, user);
        // These are in the middle of the sentence here.
        if ["Today", "Yesterday", "Tomorrow"].iter().any(|day| when.starts_with(day)) {
            when[..1].make_ascii_lowercase();
        }
        words = format!(" from {when}");
    }
    if let Some(from) = from {
        words += &format!(" ({from})");
    }
    words
}

/// What Hermes said to a deletion.
#[derive(Debug, PartialEq)]
enum Said {
    /// It did it, but for those that still run.
    Done {
        running: Vec<String>,
    },
    Refused(String),
    /// It is too old.
    Unknown,
    /// It may have done it.
    Unclear,
}

impl Said {
    fn read(answer: &Answer) -> Self {
        match answer {
            Answer::Said(200, answer) => {
                let running = answer["skipped_active"].as_array().filter(|_| answer["deleted"].is_u64());
                running.map_or(Self::Unclear, |ids| Self::Done {
                    running: ids.iter().filter_map(|id| Some(id.as_str()?.to_owned())).collect(),
                })
            }
            Answer::Said(403, _) => Self::Refused("This login is not allowed to change this profile.".into()),
            Answer::Said(405, _) => Self::Unknown,
            Answer::Said(409, _) => {
                Self::Refused("Something else is working on its chats. Try again later.".into())
            }
            Answer::Said(status @ 400..500, answer) => Self::Refused(match answer["detail"].as_str() {
                Some(why) => format!("Hermes says: {why}"),
                None => format!("Hermes says: error {status}"),
            }),
            // It can fail after it was done.
            Answer::Said(..) | Answer::Lost { may_have_arrived: true, .. } => Self::Unclear,
            Answer::Lost { why, .. } => Self::Refused(why.clone()),
        }
    }
}

/// Deletes these results of one profile, which are never more than `LIMIT`. Hermes takes 500.
fn deletion(profile: &ProfileId, ids: &[ChatId]) -> Request {
    let ids = ids.iter().map(|id| &**id).collect::<Vec<_>>();
    let body = Some(json!({"ids": ids, "profile": profile}));
    let path = "/api/sessions/bulk-delete".into();
    Request { method: Method::POST, path, body, patience: Some(PATIENCE) }
}

/// Asks whether Hermes can delete several chats at once. It refuses this before it does anything, since the ids are
/// missing.
fn probe() -> Request {
    let path = "/api/sessions/bulk-delete".into();
    Request { method: Method::POST, path, body: Some(json!({})), patience: None }
}

/// The answer to `probe`, if there was one.
fn is_offered(answer: &Answer) -> Option<bool> {
    match answer {
        // Who may not do it learns why when they try.
        Answer::Said(403 | 422, _) => Some(true),
        Answer::Said(408 | 429, _) => None,
        Answer::Said(200..500, _) => Some(false),
        Answer::Said(..) | Answer::Lost { .. } => None,
    }
}

/// Finds out which of these runs of a profile the user replied to, which blocks. What is missing isn't known.
fn replies(
    ask: impl Fn(&Request) -> Answer,
    profile: &ProfileId,
    wanted: &HashSet<ChatId>,
) -> HashMap<ChatId, Reply> {
    let mut found = HashMap::new();
    for page in 0..MOST_PAGES {
        // Those that are in the archive are in the inbox too.
        let query = format!("source=cron&archived=include&limit={PAGE}&offset={}", page * PAGE);
        let path = format!("/api/sessions?{query}&profile={}", escape(profile));
        let Answer::Said(200, answer) =
            ask(&Request { method: Method::GET, path, body: None, patience: None })
        else {
            break;
        };
        let rows = answer["sessions"].as_array().map(Vec::as_slice).unwrap_or_default();
        for row in rows {
            if let Some(id) = row["id"].as_str().and_then(|id| wanted.get(id)) {
                found.insert(id.clone(), Reply::of(row));
            }
        }
        let is_last = answer["total"].as_u64().is_none_or(|total| (page + 1) * PAGE >= total as usize);
        if rows.is_empty() || is_last || found.len() == wanted.len() {
            break;
        }
    }
    found
}

async fn ask_replies(
    session: Session,
    profile: ProfileId,
    keys: &[ChatKey],
    cx: &AsyncApp,
) -> HashMap<ChatId, Reply> {
    let wanted = keys.iter().map(|key| key.id.clone()).collect::<HashSet<_>>();
    let asking = cx.background_spawn(async move { replies(|it| send(&session, it), &profile, &wanted) });
    asking.await
}

/// Whether a result was deleted, from a list that came later. The list ends after `LIMIT` items, so an older one can
/// also have moved out of it.
pub(super) fn is_gone(item: &Item, list: &[Item]) -> bool {
    let oldest = list.iter().map(|item| item.delivered_at).fold(f64::INFINITY, f64::min);
    list.iter().all(|it| it.key != item.key) && (list.len() < LIMIT || item.delivered_at > oldest)
}

/// The results of each profile of a machine.
type Places = Vec<(ProfileId, Vec<ChatKey>)>;

/// Groups keys by their machine, and there by their profile.
pub(super) fn by_place(keys: Vec<ChatKey>) -> Vec<(SharedString, Places)> {
    let mut machines: Vec<(SharedString, Places)> = Vec::new();
    for key in keys {
        let index = machines.iter().position(|(id, _)| *id == key.machine).unwrap_or_else(|| {
            machines.push((key.machine.clone(), Vec::new()));
            machines.len() - 1
        });
        let profiles = &mut machines[index].1;
        match profiles.iter_mut().find(|(profile, _)| *profile == key.profile) {
            Some((_, keys)) => keys.push(key),
            None => profiles.push((key.profile.clone(), vec![key])),
        }
    }
    machines
}

/// What became of the results of one profile.
#[derive(Default)]
pub(super) struct Outcome {
    pub kept: Vec<Kept>,
    pub failure: Option<String>,
    /// Why some results weren't archived or brought back, which Hermes does one by one, and how many.
    pub failed: Vec<(String, usize)>,
    /// The names of the machine and the profile, if the machine isn't connected.
    pub away: Option<(SharedString, ProfileId)>,
}

/// What to say after a deletion, and whether that is an error. Nothing if all of it is gone, since the list shows that.
/// The same for the archive, where more is said elsewhere.
pub(super) fn report(act: Act, name: Option<&str>, outcomes: &[(String, Outcome)]) -> Vec<(String, bool)> {
    let mut lines = Vec::new();
    let verb = act.verb();
    let of = |place: &str| name.map_or_else(|| format!("the results of {place}"), |name| format!("“{name}”"));
    let mut away: Vec<(&str, Vec<&str>)> = Vec::new();
    for (place, outcome) in outcomes {
        let failure = outcome.failure.iter();
        lines.extend(failure.map(|why| (format!("Couldn't {verb} {}. {why}", of(place)), true)));
        lines.extend(outcome.failed.iter().map(|(why, count)| {
            let results = if *count == 1 { "result" } else { "results" };
            let what = name.map_or_else(|| format!("{count} {results} of {place}"), |_| of(place));
            (format!("Couldn't {verb} {what}. {why}"), true)
        }));
        let Some((machine, profile)) = &outcome.away else { continue };
        match away.iter_mut().find(|(it, _)| *it == &**machine) {
            Some((_, profiles)) => profiles.push(profile),
            None => away.push((machine, vec![profile])),
        }
    }
    // One line for a machine, however many of its profiles there are.
    lines.extend(away.into_iter().map(|(machine, profiles)| {
        (format!("Couldn't {verb} {}. {machine} is not connected.", of(&profiles.join(", "))), true)
    }));
    let kept = outcomes.iter().flat_map(|(_, outcome)| outcome.kept.iter().copied()).collect::<Vec<_>>();
    match name {
        Some(name) => {
            let done = act.done();
            lines.extend(kept.iter().map(|why| (format!("“{name}” wasn't {done}. {}", why.of_one()), true)));
        }
        None => lines.extend(list(&kept).map(|kept| (format!("These stayed: {kept}."), false))),
    }
    lines
}

/// Says whether the user wrote something in a chat that isn't sent.
pub(super) type HasDraft = Rc<dyn Fn(&ChatKey, &App) -> bool>;

impl Inbox {
    pub(super) fn begin(&mut self, work: Work, cx: &mut Context<Self>) {
        self.forget_notices();
        self.work = Some((work, Instant::now()));
        cx.notify();
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(MOMENT).await;
            this.update(cx, |_, cx| cx.notify()).ok();
        })
        .detach();
    }

    /// What changes the results of a machine, if it is connected and can delete them.
    fn deleter(&self, id: &SharedString) -> Option<(Arc<Gateway>, Session)> {
        let machine = self.machines.iter().find(|it| it.id == *id && it.can_delete == Some(true))?;
        Some((machine.gateway.clone()?, machine.session.clone()?))
    }

    /// The same for what else changes them. Whether the list leaves out what is archived is up to the profile.
    pub(super) fn changer(&self, act: Act, id: &SharedString) -> Option<(Arc<Gateway>, Session)> {
        if act == Act::Delete {
            return self.deleter(id);
        }
        let machine = self.machines.iter().find(|it| it.id == *id)?;
        Some((machine.gateway.clone()?, machine.session.clone()?))
    }

    /// Whether a machine has the call at all. It stays so while its connection is lost.
    pub(super) fn can_delete(&self, id: &SharedString) -> bool {
        self.machines.iter().any(|machine| machine.id == *id && machine.can_delete == Some(true))
    }

    pub(super) fn is_connected(&self, id: &SharedString) -> bool {
        self.machines.iter().any(|machine| machine.id == *id && machine.gateway.is_some())
    }

    /// The results that “Mark all as read” is about: those with a dot, on machines that are connected.
    pub(super) fn markable(&self) -> impl Iterator<Item = &Item> {
        let has_dot = |item: &&Item| item.is_unread && !item.is_running;
        self.rows.iter().filter(has_dot).filter(|item| self.is_connected(&item.key.machine))
    }

    /// The results that may be deleted, as far as the list knows.
    pub(super) fn read_items(&self) -> impl Iterator<Item = &Item> {
        self.rows.iter().filter(|item| !item.is_unread && !item.is_running)
    }

    /// Finds out whether the Hermes of a machine can delete results.
    pub(super) fn probe(&mut self, id: &SharedString, cx: &mut Context<Self>) {
        let Some(machine) = self.machine(id).filter(|it| it.has_inbox == Some(true) && !it.is_probed) else {
            return;
        };
        let Some(session) = machine.session.clone() else { return };
        machine.is_probed = true;
        let id = id.clone();
        machine.probing = cx.spawn(async move |this, cx| {
            let answer = cx.background_spawn(async move { send(&session, &probe()) }).await;
            this.update(cx, |this, cx| {
                let Some(machine) = this.machine(&id) else { return };
                match is_offered(&answer) {
                    Some(can_delete) => machine.can_delete = Some(can_delete),
                    // The next list asks again.
                    None => machine.is_probed = false,
                }
                cx.notify();
            })
            .ok();
        });
    }

    /// Tells Hermes that the user has read all results that the list has now.
    pub(super) fn mark_all(&mut self, cx: &mut Context<Self>) {
        if self.work.is_some() {
            return;
        }
        let keys = self.markable().map(|item| item.key.clone()).collect::<Vec<_>>();
        // What the list of chats tells Hermes, or this one already does, needs no second call.
        let sidebar = self.sidebar.read(cx);
        let (told, keys): (Vec<_>, Vec<_>) = keys.into_iter().partition(|key| sidebar.is_telling(key));
        let keys = keys.into_iter().filter(|key| self.reads.start(key, false)).collect::<Vec<_>>();
        self.set_unread(&[&told[..], &keys].concat(), false, cx);
        if keys.is_empty() {
            return;
        }
        self.begin(Work::Marking(0, keys.len()), cx);
        let machines = by_place(keys).into_iter().filter_map(|(id, profiles)| {
            let gateway = self.machine(&id)?.gateway.clone()?;
            Some((gateway, profiles.into_iter().flat_map(|(_, keys)| keys).collect::<Vec<_>>()))
        });
        let machines = machines.collect::<Vec<_>>();
        cx.spawn(async move |this, cx| {
            let failures = RefCell::new(Vec::<(String, String, usize)>::new());
            let (this, failures) = (&this, &failures);
            join_all(machines.into_iter().map(|(gateway, keys)| {
                let mut cx = cx.clone();
                async move {
                    // Once an answer is lost, the others would each wait for theirs too.
                    let lost = RefCell::new(None::<String>);
                    let (gateway, lost) = (&gateway, &lost);
                    let calls = stream::iter(keys).map(|key| async move {
                        if let Some(why) = lost.borrow().clone() {
                            return (key, Err(why));
                        }
                        let params = json!({"profile": key.profile, "session_id": key.id, "read": true});
                        let answer = gateway.call("inbox.read", params).await.map_err(|error| {
                            let why = reason(&error);
                            if error.downcast_ref::<Refusal>().is_none() {
                                lost.replace(Some(why.clone()));
                            }
                            why
                        });
                        (key, answer.map(drop))
                    });
                    let mut calls = std::pin::pin!(calls.buffer_unordered(MOST));
                    while let Some((key, answer)) = calls.next().await {
                        let is_there = this.update(&mut cx, |this, cx| {
                            if let Some((Work::Marking(done, _), _)) = &mut this.work {
                                *done += 1;
                            }
                            cx.notify();
                            let Err(why) = answer else {
                                return this.reads.known(&key, false, Instant::now());
                            };
                            this.reads.forget(&key);
                            this.set_unread(std::slice::from_ref(&key), true, cx);
                            let place = this.place(&key.machine, &key.profile, cx);
                            let mut failures = failures.borrow_mut();
                            match failures.iter_mut().find(|it| it.0 == place && it.1 == why) {
                                Some((.., count)) => *count += 1,
                                None => {
                                    failures.push((place, why, 1));
                                    // It may have changed meanwhile.
                                    this.ask(&key.machine, &key.profile, UPDATE_DELAY, cx);
                                }
                            }
                        });
                        if is_there.is_err() {
                            return;
                        }
                    }
                }
            }))
            .await;
            this.update(cx, |this, cx| {
                this.work = None;
                for (place, why, count) in failures.take() {
                    let results = if count == 1 { "result" } else { "results" };
                    this.say(format!("Couldn't mark {count} {results} of {place} as read. {why}"), true);
                }
                // What the user opened meanwhile.
                this.read_seen(cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Finds out what the question before a deletion has to say, and lets it be asked.
    pub(super) fn look(&mut self, what: What, cx: &mut Context<Self>) {
        if self.work.is_some() {
            return;
        }
        let is_one = what != What::Read;
        let items: Vec<_> = match &what {
            What::One(key) => self.rows.iter().filter(|item| item.key == *key).cloned().collect(),
            What::Read => self.read_items().cloned().collect(),
        };
        let (items, others): (Vec<_>, Vec<_>) =
            items.into_iter().partition(|item| self.deleter(&item.key.machine).is_some());
        let is_away = |machine: &&super::Machine| others.iter().any(|item| item.key.machine == machine.id);
        let away = self.machines.iter().filter(is_away).map(|machine| machine.name.clone()).collect();
        if is_one && items.is_empty() {
            return;
        }
        let machines = by_place(items.iter().map(|item| item.key.clone()).collect());
        let machines = machines.into_iter().filter_map(|(id, places)| Some((self.deleter(&id)?.1, places)));
        let asking = machines.map(|(session, places)| {
            let cx = cx.to_async();
            async move {
                let mut found = Vec::new();
                for (profile, keys) in places {
                    let replies = ask_replies(session.clone(), profile, &keys, &cx).await;
                    found.extend(keys.into_iter().map(|key| {
                        let reply = replies.get(&key.id).copied().unwrap_or(Reply::Unknown);
                        (key, reply)
                    }));
                }
                found
            }
        });
        let asking = asking.collect::<Vec<_>>();
        self.begin(Work::Checking, cx);
        cx.spawn(async move |this, cx| {
            let replies = join_all(asking).await.into_iter().flatten().collect::<HashMap<_, _>>();
            this.update(cx, |this, cx| {
                this.work = None;
                // The list goes on meanwhile, and the question counts what it has now.
                let found = items.iter().filter_map(|item| {
                    let now = this.rows.iter().find(|it| it.key == item.key)?;
                    let is_as_before = !now.is_running && (is_one || !now.is_unread);
                    let reply = replies.get(&item.key).copied().unwrap_or(Reply::Unknown);
                    is_as_before.then(|| (now.clone(), reply))
                });
                let found = found.collect::<Vec<_>>();
                if !is_one || !found.is_empty() {
                    let only = found.first().filter(|_| is_one);
                    let came = only.map(|(item, _)| this.came(item, cx)).unwrap_or_default();
                    cx.emit(InboxEvent::Ask(Question { is_one, came, found, away }));
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Deletes what the user agreed to, as far as it is still as the question said.
    pub fn delete(
        &mut self,
        plan: Plan,
        has_draft: impl Fn(&ChatKey, &App) -> bool + 'static,
        cx: &mut Context<Self>,
    ) {
        if self.work.is_some() {
            return;
        }
        self.begin(Work::Deleting, cx);
        let (terms, name, has_draft) = (plan.terms, plan.name, Rc::new(has_draft) as HasDraft);
        let machines = by_place(plan.keys);
        cx.spawn(async move |this, cx| {
            let deleting = machines.into_iter().map(|(id, places)| {
                let (this, has_draft, mut cx) = (this.clone(), has_draft.clone(), cx.clone());
                async move {
                    let mut outcomes = Vec::new();
                    // One after another, since each keeps the database of Hermes busy.
                    for (profile, keys) in places {
                        let place = this.read_with(&cx, |this, cx| this.place(&id, &profile, cx));
                        let Ok(place) = place else { break };
                        let outcome =
                            delete_in(&this, &id, &profile, &keys, terms, &has_draft, &mut cx).await;
                        outcomes.push((place, outcome));
                    }
                    outcomes
                }
            });
            let outcomes = join_all(deleting).await.into_iter().flatten().collect::<Vec<_>>();
            this.update(cx, |this, cx| {
                this.work = None;
                for (line, is_error) in report(Act::Delete, name.as_deref(), &outcomes) {
                    this.say(line, is_error);
                }
                this.read_seen(cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Says something that isn't an error, below the list.
    pub fn tell_user(&mut self, text: String, cx: &mut Context<Self>) {
        self.say(text, false);
        cx.notify();
    }

    /// When a result came, and from where if there is more than one profile.
    fn came(&self, item: &Item, cx: &App) -> String {
        let is_one_of_several = self.machines.iter().map(|machine| machine.boxes.len()).sum::<usize>() > 1;
        let machine = self.machines.iter().find(|machine| machine.id == item.key.machine);
        let from =
            is_one_of_several.then(|| match machine.filter(|_| self.sidebar.read(cx).has_machines()) {
                Some(machine) => format!("{}, {}", machine.name, item.key.profile),
                None => item.key.profile.to_string(),
            });
        came(item.delivered_at, Timestamp::now(), &ago::user_zone(), from.as_deref())
    }

    /// “Home: work”, or only the profile if there is one machine.
    pub(super) fn place(&self, id: &SharedString, profile: &ProfileId, cx: &App) -> String {
        let machine = self.machines.iter().find(|machine| machine.id == *id);
        match machine.filter(|_| self.sidebar.read(cx).has_machines()) {
            Some(machine) => format!("{}: {profile}", machine.name),
            None => profile.to_string(),
        }
    }

    /// Hermes has deleted these results of a profile.
    fn deleted(
        &mut self,
        id: &SharedString,
        profile: &ProfileId,
        gone: Vec<ChatKey>,
        cx: &mut Context<Self>,
    ) {
        if gone.is_empty() {
            return;
        }
        self.leave_list(id, profile, &gone, cx);
        cx.emit(InboxEvent::Deleted(gone));
    }

    /// Hermes doesn't list these results of a profile any more.
    pub(super) fn leave_list(
        &mut self,
        id: &SharedString,
        profile: &ProfileId,
        gone: &[ChatKey],
        cx: &mut Context<Self>,
    ) {
        if let Some(mailbox) = self.mailbox(id, profile) {
            if mailbox.items.len() >= LIMIT {
                let oldest = mailbox.items.iter().map(|item| item.delivered_at).fold(f64::INFINITY, f64::min);
                mailbox.oldest = Some(oldest);
            }
            mailbox.items.retain(|item| !gone.contains(&item.key));
        }
        self.unseen.retain(|key| !gone.contains(key));
        self.arrange(cx);
        // This also drops the answer to an earlier question, which would still have them.
        self.ask(id, profile, Duration::ZERO, cx);
    }
}

/// Looks which results of a profile are still as the user agreed to, right before they are deleted or archived. Returns
/// them, and why the others stay, or else why nothing can be done.
pub(super) async fn look_once_more(
    act: Act,
    this: &WeakEntity<Inbox>,
    (id, profile): (&SharedString, &ProfileId),
    keys: &[ChatKey],
    terms: Terms,
    has_draft: &HasDraft,
    cx: &mut AsyncApp,
) -> Result<(Session, Vec<Item>, Vec<Kept>), Outcome> {
    let failed = |why: String| Err(Outcome { failure: Some(why), ..Outcome::default() });
    let Ok(Some((gateway, session))) = this.read_with(cx, |this, _| this.changer(act, id)) else {
        let away = this.read_with(cx, |this, _| {
            let machine = this.machines.iter().find(|machine| machine.id == *id)?;
            machine.gateway.is_none().then(|| machine.name.clone())
        });
        return match away {
            Ok(Some(machine)) => {
                Err(Outcome { away: Some((machine, profile.clone())), ..Outcome::default() })
            }
            _ => failed("Its Hermes is too old for that.".into()),
        };
    };
    let asked_at = Instant::now();
    let params = json!({"profile": profile, "limit": LIMIT});
    let list = gateway.call("inbox.list", params);
    let (list, replies) = join(list, ask_replies(session.clone(), profile.clone(), keys, cx)).await;
    let list = match list {
        Ok(list) => list,
        Err(error) if error.downcast_ref().is_some_and(is_not_served) => {
            return failed("Hermes doesn't run this profile now.".into());
        }
        Err(error) => return failed(reason(&error)),
    };
    if act == Act::Archive && !super::mail::can_archive(&list) {
        return failed("Its Hermes is too old for that.".into());
    }
    let chosen = this.update(cx, |this, cx| {
        let mut items = super::mail::parse(id, profile, &list);
        this.reads.apply(&mut items, asked_at);
        let mut kept = Vec::new();
        let mut chosen = Vec::new();
        for key in keys {
            let item = items.iter().find(|item| item.key == *key);
            let reply = replies.get(&key.id).copied().unwrap_or(Reply::Unknown);
            match (terms.refuse(item, reply, has_draft(key, cx)), item) {
                (None, Some(item)) => chosen.push(item.clone()),
                (why, _) => kept.extend(why),
            }
        }
        (chosen, kept)
    });
    let Ok((chosen, kept)) = chosen else { return Err(Outcome::default()) };
    Ok((session, chosen, kept))
}

/// Deletes results of one profile. Those of others go on if this fails.
async fn delete_in(
    this: &WeakEntity<Inbox>,
    id: &SharedString,
    profile: &ProfileId,
    keys: &[ChatKey],
    terms: Terms,
    has_draft: &HasDraft,
    cx: &mut AsyncApp,
) -> Outcome {
    let failed = |why: String| Outcome { failure: Some(why), ..Outcome::default() };
    let looked = look_once_more(Act::Delete, this, (id, profile), keys, terms, has_draft, cx).await;
    let (session, chosen, mut kept) = match looked {
        Ok(looked) => looked,
        Err(outcome) => return outcome,
    };
    if chosen.is_empty() {
        return Outcome { kept, ..Outcome::default() };
    }
    let ids = chosen.iter().map(|item| item.key.id.clone()).collect::<Vec<_>>();
    let request = deletion(profile, &ids);
    let answer = cx.background_spawn(async move { send(&session, &request) }).await;
    let mut failure = None;
    let gone = match Said::read(&answer) {
        Said::Done { running } => {
            let (running, gone): (Vec<_>, Vec<_>) =
                chosen.into_iter().partition(|item| running.iter().any(|id| *id == *item.key.id));
            kept.extend(running.iter().map(|_| Kept::Running));
            gone
        }
        Said::Refused(why) => return Outcome { kept, ..failed(why) },
        Said::Unknown => {
            this.update(cx, |this, _| {
                this.machine(id).into_iter().for_each(|machine| machine.can_delete = Some(false));
            })
            .ok();
            return Outcome { kept, ..failed("Its Hermes is too old for that.".into()) };
        }
        Said::Unclear => {
            let (gone, why) = look_again(Act::Delete, this, id, profile, &chosen, cx).await;
            failure = why;
            gone
        }
    };
    let gone = gone.into_iter().map(|item| item.key).collect();
    this.update(cx, |this, cx| this.deleted(id, profile, gone, cx)).ok();
    Outcome { kept, failure, ..Outcome::default() }
}

/// Finds out what became of results after no clear answer. Nothing is sent again. Returns those that are gone, or back in
/// the list if they should be, and what to say about the others.
pub(super) async fn look_again(
    act: Act,
    this: &WeakEntity<Inbox>,
    id: &SharedString,
    profile: &ProfileId,
    chosen: &[Item],
    cx: &mut AsyncApp,
) -> (Vec<Item>, Option<String>) {
    let mut last = None;
    for pause in LOOKS {
        cx.background_executor().timer(pause).await;
        // The connection can be a new one by now.
        let Ok(Some((gateway, _))) = this.read_with(cx, |this, _| this.changer(act, id)) else { continue };
        let params = json!({"profile": profile, "limit": LIMIT});
        let Ok(list) = gateway.call("inbox.list", params).await else { continue };
        let list = super::mail::parse(id, profile, &list);
        let gone = chosen.iter().filter(|item| act.is_done(item, &list)).cloned().collect::<Vec<_>>();
        let is_done = gone.len() == chosen.len();
        last = Some(gone);
        if is_done {
            break;
        }
    }
    let Some(gone) = last else {
        let why = "There was no answer, so it isn't clear whether that worked. The list will show it once \
                   Hermes is back.";
        return (Vec::new(), Some(why.into()));
    };
    let why = match (gone.len(), chosen.len() - gone.len()) {
        (_, 0) => None,
        (..) if act == Act::Restore => {
            Some("Hermes did not answer clearly, and it is not back in the list.".into())
        }
        (0, 1) => Some("Hermes did not answer clearly, and it is still in the list.".into()),
        (0, _) => Some("Hermes did not answer clearly, and they are still in the list.".into()),
        (_, 1) => Some("Hermes did not answer clearly, and 1 of them is still in the list.".into()),
        (_, count) => {
            Some(format!("Hermes did not answer clearly, and {count} of them are still in the list."))
        }
    };
    (gone, why)
}

#[cfg(test)]
mod tests {
    use super::{super::mail::parse, *};

    fn item(id: &'static str) -> Item {
        let answer = json!({"items": [{"session_id": id, "job_name": id.to_uppercase(), "job_id": "j",
            "delivered_at": 5., "unread": false, "running": false}]});
        parse(&"m".into(), &"work".into(), &answer).remove(0)
    }

    fn unread(id: &'static str) -> Item {
        Item { is_unread: true, ..item(id) }
    }

    fn running(id: &'static str) -> Item {
        Item { is_running: true, ..item(id) }
    }

    fn question(is_one: bool, found: Vec<(Item, Reply)>, away: &[&'static str]) -> Question {
        let came = String::new();
        Question { is_one, came, found, away: away.iter().map(|name| (*name).into()).collect() }
    }

    fn lost(may_have_arrived: bool) -> Answer {
        Answer::Lost { may_have_arrived, why: "No way.".into() }
    }

    #[test]
    fn only_the_scheduler_says_that_nobody_replied() {
        let of = |reason: Value| Reply::of(&json!({"end_reason": reason}));
        for reason in ["cron_complete", "cron_incomplete_no_output", "cron_suppressed"] {
            assert_eq!(of(reason.into()), Reply::No, "{reason}");
        }
        // The user went on with it, and Hermes closed the chat later.
        assert_eq!(of("ws_orphan_reap".into()), Reply::Unknown);
        assert_eq!(of(Value::Null), Reply::Yes);
    }

    #[test]
    fn deletes_only_what_the_question_was_about() {
        let read = Terms::default();
        let refuse = |terms: Terms, item: &Item, reply| terms.refuse(Some(item), reply, false);
        assert_eq!(refuse(read, &item("a"), Reply::No), None);
        assert_eq!(refuse(read, &unread("a"), Reply::No), Some(Kept::Unread));
        assert_eq!(refuse(read, &item("a"), Reply::Yes), Some(Kept::Replied));
        assert_eq!(refuse(read, &item("a"), Reply::Unknown), Some(Kept::MaybeReplied));
        assert_eq!(read.refuse(Some(&item("a")), Reply::No, true), Some(Kept::Draft));
        assert_eq!(read.refuse(None, Reply::No, false), Some(Kept::Gone));
        // The user agreed to lose all of it, but nothing that runs is ever deleted.
        let all = Terms { unread: true, replies: true, draft: true };
        assert_eq!(all.refuse(Some(&unread("a")), Reply::Yes, true), None);
        assert_eq!(all.refuse(Some(&item("a")), Reply::Unknown, true), None);
        assert_eq!(refuse(all, &running("a"), Reply::No), Some(Kept::Running));
    }

    #[test]
    fn the_question_counts_what_it_deletes() {
        let found = vec![
            (item("a"), Reply::No),
            (item("b"), Reply::Yes),
            (item("c"), Reply::No),
            (item("d"), Reply::Unknown),
            (item("e"), Reply::No),
        ];
        let question = question(false, found, &["My server"]);
        let (title, text, plan) = question.ask(|key| &*key.id == "e").unwrap();
        assert_eq!(title, "Delete read results?");
        assert_eq!(
            text,
            "This will permanently delete 2 read results, each a whole run with all that Hermes did in it, on all \
             your apps. This cannot be undone. The routines go on.\n\nThese stay: 1 that you replied to, 1 that you may have replied to, 1 with a draft or a \
             question on the side. What is on “My server” stays, since the app can't delete it there now."
        );
        assert_eq!(plan.keys, [item("a").key, item("c").key]);
        assert_eq!((plan.terms, plan.name), (Terms::default(), None));
    }

    #[test]
    fn says_why_there_is_nothing_to_delete() {
        let ask = |question: Question| question.ask(|_| false).unwrap_err();
        let replied = vec![(item("a"), Reply::Yes), (item("b"), Reply::Yes)];
        assert_eq!(
            ask(question(false, replied, &[])),
            "There is nothing to delete. These stay: 2 that you replied to."
        );
        assert_eq!(ask(question(false, Vec::new(), &[])), "There is nothing to delete.");
    }

    #[test]
    fn the_question_about_one_says_what_is_lost_with_it() {
        let ask = |item: Item, reply, has_draft| {
            let (title, text, plan) = question(true, vec![(item, reply)], &[]).ask(|_| has_draft).unwrap();
            assert_eq!((title, plan.name.as_deref()), ("Delete result?", Some("A")));
            (text, plan.terms)
        };
        let start =
            "This will permanently delete “A”, on all your apps. This cannot be undone. The routine goes on.";
        assert_eq!(ask(item("a"), Reply::No, false), (start.into(), Terms::default()));
        let (text, terms) = ask(unread("a"), Reply::Yes, true);
        assert_eq!(
            text,
            format!(
                "{start}\n\nYou replied to it, and all of that is lost too.\n\nDrafts and questions on the side there \
                 are lost too."
            )
        );
        assert_eq!(terms, Terms { unread: true, replies: true, draft: true });
        let (text, terms) = ask(item("a"), Reply::Unknown, false);
        assert_eq!(text, format!("{start}\n\nIf you replied to it, all of that is lost too."));
        assert_eq!(terms, Terms { replies: true, ..Terms::default() });
    }

    #[test]
    fn the_question_about_one_says_which_it_is() {
        let came = |delivered_at: &str, from| {
            let at = |time: &str| time.parse::<Timestamp>().unwrap();
            let delivered_at = at(delivered_at).as_second() as f64;
            super::came(delivered_at, at("2026-02-03T09:00:00Z"), &TimeZone::UTC, from)
        };
        assert_eq!(
            came("2026-02-03T07:00:00Z", Some("Home, personal")),
            " from today at 07:00 (Home, personal)"
        );
        assert_eq!(came("2026-02-02T07:00:00Z", None), " from yesterday at 07:00");
        assert_eq!(came("2026-01-30T07:00:00Z", Some("work")), " from Fri 30 Jan at 07:00 (work)");
        assert_eq!(super::came(0., Timestamp::UNIX_EPOCH, &TimeZone::UTC, None), "");
        let mut one = question(true, vec![(item("a"), Reply::No)], &[]);
        one.came = " from today at 07:00".into();
        let text = one.ask(|_| false).unwrap().1;
        assert!(text.starts_with("This will permanently delete “A” from today at 07:00, on all your apps."));
    }

    #[test]
    fn finds_replies_by_how_a_run_ended() {
        let reply = |row: Value| Reply::of(&row);
        assert_eq!(reply(json!({"end_reason": "cron_complete", "ended_at": 1.})), Reply::No);
        assert_eq!(reply(json!({"end_reason": "cron_incomplete_no_output"})), Reply::No);
        // The first turn after a reply opened it again.
        assert_eq!(reply(json!({"end_reason": null, "ended_at": null})), Reply::Yes);
        // Something closed it since then, or it was never ended by the scheduler.
        assert_eq!(reply(json!({"end_reason": "ws_orphan_reap"})), Reply::Unknown);
    }

    #[test]
    fn reads_the_runs_until_all_are_found() {
        let page = |ids: std::ops::Range<usize>, total: usize| {
            let row = |id: usize| json!({"id": format!("r{id}"), "end_reason": "cron_complete"});
            Answer::Said(200, json!({"sessions": ids.map(row).collect::<Vec<_>>(), "total": total}))
        };
        let wanted = |ids: &[&'static str]| ids.iter().map(|id| (*id).into()).collect::<HashSet<ChatId>>();
        let asked = RefCell::new(Vec::new());
        let ask = |request: &Request| {
            asked.borrow_mut().push(request.path.clone());
            let page_index = asked.borrow().len() - 1;
            page(page_index * PAGE..(page_index + 1) * PAGE, 350)
        };
        let found = replies(ask, &"a b".into(), &wanted(&["r3", "r120"]));
        assert_eq!((found.len(), found["r120"]), (2, Reply::No));
        let first = "/api/sessions?source=cron&archived=include&limit=100&offset=0&profile=a%20b";
        assert_eq!((asked.borrow().len(), &*asked.borrow()[0]), (2, first));

        // One that isn't there isn't looked for without an end, and one that Hermes didn't tell of isn't known.
        asked.borrow_mut().clear();
        assert_eq!(replies(ask, &"a".into(), &wanted(&["r3", "gone"])).len(), 1);
        assert_eq!(asked.borrow().len(), 4);
        assert!(replies(|_| lost(false), &"a".into(), &wanted(&["r3"])).is_empty());
    }

    #[test]
    fn deletes_with_the_name_of_the_profile() {
        let request = deletion(&"work".into(), &["a".into(), "b".into()]);
        assert_eq!((request.method, &*request.path), (Method::POST, "/api/sessions/bulk-delete"));
        assert_eq!(request.body, Some(json!({"ids": ["a", "b"], "profile": "work"})));
        assert_eq!(probe().body, Some(json!({})), "without ids, Hermes refuses it");
    }

    #[test]
    fn knows_what_an_answer_means() {
        let said = |status, answer| Said::read(&Answer::Said(status, answer));
        let done = |ids: &[&str]| Said::Done { running: ids.iter().map(|id| (*id).into()).collect() };
        assert_eq!(said(200, json!({"ok": true, "deleted": 2, "skipped_active": []})), done(&[]));
        assert_eq!(said(200, json!({"ok": true, "deleted": 1, "skipped_active": ["b"]})), done(&["b"]));
        assert_eq!(said(200, json!(null)), Said::Unclear);
        assert!(matches!(said(403, json!({"detail": "permission_denied"})), Said::Refused(_)));
        assert!(matches!(said(409, json!({"detail": "owned"})), Said::Refused(_)));
        assert_eq!(said(400, json!({"detail": "no"})), Said::Refused("Hermes says: no".into()));
        assert_eq!(said(405, json!({"detail": "Method Not Allowed"})), Said::Unknown);
        // The part of Hermes that does it may have got it.
        assert_eq!(said(503, json!({"detail": "owner_unreachable"})), Said::Unclear);
        assert_eq!(Said::read(&lost(true)), Said::Unclear);
        assert_eq!(Said::read(&lost(false)), Said::Refused("No way.".into()));
    }

    #[test]
    fn finds_out_whether_hermes_can_delete() {
        let is_offered = |status| is_offered(&Answer::Said(status, Value::Null));
        assert_eq!([422, 403].map(is_offered), [Some(true); 2]);
        assert_eq!([405, 404].map(is_offered), [Some(false); 2]);
        assert_eq!([429, 503].map(is_offered), [None; 2]);
        assert_eq!(super::is_offered(&lost(true)), None);
    }

    #[test]
    fn a_result_is_gone_only_if_the_list_would_have_it() {
        let (a, b) = (item("a"), item("b"));
        assert!(is_gone(&a, &[]) && is_gone(&a, std::slice::from_ref(&b)));
        assert!(!is_gone(&a, &[b.clone(), a.clone()]));
        // New ones can push an old one out of a full list.
        let full = |delivered_at| vec![Item { delivered_at, ..b.clone() }; LIMIT];
        assert!(!is_gone(&a, &full(9.)));
        assert!(is_gone(&a, &full(2.)));
    }

    #[test]
    fn tells_only_what_did_not_go_as_agreed() {
        let report = |name, outcomes: &[_]| super::report(Act::Delete, name, outcomes);
        let outcome = |kept: &[Kept], failure: Option<&str>| Outcome {
            kept: kept.to_vec(),
            failure: failure.map(str::to_owned),
            ..Outcome::default()
        };
        assert!(report(None, &[("work".into(), outcome(&[Kept::Gone], None))]).is_empty());
        let outcomes = [
            ("Home: work".to_owned(), outcome(&[Kept::Running, Kept::Unread], None)),
            ("My server: ops".to_owned(), outcome(&[Kept::Unread], Some("No."))),
        ];
        assert_eq!(
            report(None, &outcomes),
            [
                ("Couldn't delete the results of My server: ops. No.".to_owned(), true),
                ("These stayed: 1 that still runs, 2 that are unread.".to_owned(), false),
            ]
        );
        let one = [("work".to_owned(), outcome(&[Kept::Replied], None))];
        assert_eq!(
            report(Some("News"), &one),
            [("“News” wasn't deleted. There is a reply now.".to_owned(), true)]
        );
        let away = |profile: &str| {
            let away = Some(("Home".into(), ProfileId::from(profile)));
            (format!("Home: {profile}"), Outcome { away, ..Outcome::default() })
        };
        assert_eq!(
            report(None, &[away("work"), away("personal")]),
            [("Couldn't delete the results of work, personal. Home is not connected.".to_owned(), true)]
        );
    }

    #[test]
    fn asks_each_profile_of_each_machine_once() {
        let key = |machine: &'static str, profile: &'static str, id: &'static str| ChatKey {
            machine: machine.into(),
            profile: profile.into(),
            id: id.into(),
        };
        let keys = vec![key("m", "a", "1"), key("n", "a", "1"), key("m", "b", "2"), key("m", "a", "3")];
        let places = by_place(keys);
        let names = places.iter().map(|(id, places)| {
            (&**id, places.iter().map(|(profile, keys)| (&**profile, keys.len())).collect::<Vec<_>>())
        });
        assert_eq!(names.collect::<Vec<_>>(), [("m", vec![("a", 2), ("b", 1)]), ("n", vec![("a", 1)])]);
    }
}
