//! The page of the usage: the tokens of all chats, and what they would have cost at the prices of the API.
//!
//! Hermes reads all its chats for these numbers. So it is asked only while the page is open.

mod calls;
mod page;
mod sums;
mod words;

use self::{
    calls::Models,
    sums::{Day, Period, Span},
};
use crate::{api::Session, routines::calls::send, settings::defaults::sentence};
use gpui::{AppContext, Context, EventEmitter, SharedString, Task};
use jiff::ZonedDateTime;
use std::time::{Duration, Instant};

/// What was read longer ago is read again when the user comes back to the page.
const FRESH: Duration = Duration::from_secs(5 * 60);

/// The pause before a machine that didn't answer is asked again whether it counts its usage.
const PROBE_PAUSE: Duration = Duration::from_secs(10);

pub enum UsageEvent {
    /// The user wants everything to be tried again now.
    Refresh,
    Closed,
}

/// A machine with the profiles that are shown.
#[derive(Clone, PartialEq)]
pub struct Source {
    pub id: SharedString,
    pub name: SharedString,
    /// Missing while the machine isn't connected.
    pub session: Option<Session>,
    pub profiles: Vec<SharedString>,
    /// Whether it is known which profiles there are, also hidden ones.
    pub is_listed: bool,
}

/// What a profile used. It is only there for the time that the page shows.
struct Part {
    profile: SharedString,
    models: Option<Models>,
    days: Option<Vec<Day>>,
    /// Why one of them is missing.
    error: Option<SharedString>,
    is_asking: bool,
    /// Ends the questions if it is dropped, and with them any answer for another time.
    asking: Task<()>,
}

impl Part {
    fn new(profile: SharedString) -> Self {
        Self { profile, models: None, days: None, error: None, is_asking: false, asking: Task::ready(()) }
    }

    fn clear(&mut self) {
        *self = Self::new(self.profile.clone());
    }

    fn is_new(&self) -> bool {
        !self.is_asking && self.error.is_none() && (self.models.is_none() || self.days.is_none())
    }
}

struct Machine {
    source: Source,
    /// The login that the numbers came with.
    login: Option<Session>,
    /// Whether its Hermes counts its usage, once that is known.
    counts: Option<bool>,
    probing: Task<()>,
    parts: Vec<Part>,
}

impl Machine {
    fn is_connected(&self) -> bool {
        self.source.session.is_some()
    }

    fn part(&mut self, profile: &SharedString) -> Option<&mut Part> {
        self.parts.iter_mut().find(|part| part.profile == *profile)
    }
}

pub struct Usage {
    machines: Vec<Machine>,
    /// Some profiles are hidden everywhere in the app, and so here.
    hides_profiles: bool,
    is_in_view: bool,
    period: Period,
    /// What all numbers are for.
    span: Span,
    read_at: Option<Instant>,
    /// Every profile answered or failed, so that nothing moves any more.
    is_settled: bool,
}

impl EventEmitter<UsageEvent> for Usage {}

impl Usage {
    pub fn new() -> Self {
        let period = Period::default();
        Self {
            machines: Vec::new(),
            hides_profiles: false,
            is_in_view: false,
            period,
            span: Span::new(period, &ZonedDateTime::now()),
            read_at: None,
            is_settled: false,
        }
    }

    /// Whether any Hermes that is connected counts its usage. If the page `is_open`, it stays while a connection is
    /// lost.
    pub fn is_available(&self, is_open: bool) -> bool {
        self.machines.iter().any(|it| it.counts == Some(true) && (is_open || it.is_connected()))
    }

    /// Takes over the machines and their profiles that are shown.
    pub fn set_sources(&mut self, sources: Vec<Source>, hides_profiles: bool, cx: &mut Context<Self>) {
        // The list of chats changes often, and mostly not in what matters here.
        let is_same = self.machines.iter().map(|it| &it.source).eq(&sources);
        if is_same && self.hides_profiles == hides_profiles {
            return;
        }
        self.hides_profiles = hides_profiles;
        let mut old = std::mem::take(&mut self.machines);
        for source in sources {
            let index = old.iter().position(|it| it.source.id == source.id);
            let mut machine = index.map(|index| old.remove(index)).unwrap_or_else(|| Machine {
                source: Source { session: None, ..source.clone() },
                login: None,
                counts: None,
                probing: Task::ready(()),
                parts: Vec::new(),
            });
            let mut has_to_probe = !machine.is_connected();
            machine.source = source;
            let mut parts = std::mem::take(&mut machine.parts);
            machine.parts.extend(machine.source.profiles.iter().map(|name| {
                let index = parts.iter().position(|part| part.profile == *name);
                index.map_or_else(|| Part::new(name.clone()), |index| parts.remove(index))
            }));
            match machine.source.session.clone() {
                Some(session) => {
                    if machine.login.as_ref() != Some(&session) {
                        // It can lead to another Hermes.
                        machine.parts.iter_mut().for_each(Part::clear);
                        machine.login = Some(session.clone());
                        machine.counts = None;
                        has_to_probe = true;
                    }
                    if has_to_probe {
                        let failed = machine.parts.iter_mut().filter(|part| part.error.is_some());
                        failed.for_each(Part::clear);
                        machine.probing = Self::probe(machine.source.id.clone(), session, cx);
                    }
                }
                None => {
                    machine.probing = Task::ready(());
                    machine.parts.iter_mut().filter(|part| part.is_asking).for_each(Part::clear);
                }
            }
            self.machines.push(machine);
        }
        if self.is_in_view {
            self.load(false, cx);
        }
        self.settle();
        cx.notify();
    }

    /// Asks a Hermes until it says whether it counts its usage.
    fn probe(id: SharedString, session: Session, cx: &mut Context<Self>) -> Task<()> {
        cx.spawn(async move |this, cx| {
            loop {
                let session = session.clone();
                let answer = cx.background_spawn(async move { send(&session, &calls::probe()) }).await;
                if let Some(counts) = calls::is_offered(&answer) {
                    let take = |this: &mut Self, cx: &mut Context<Self>| {
                        let machine = this.machines.iter_mut().find(|it| it.source.id == id);
                        if let Some(machine) = machine.filter(|it| it.counts != Some(counts)) {
                            machine.counts = Some(counts);
                            cx.notify();
                        }
                    };
                    this.update(cx, take).ok();
                    return;
                }
                cx.background_executor().timer(PROBE_PAUSE).await;
            }
        })
    }

    /// Takes over whether the user sees the page.
    pub fn set_in_view(&mut self, is_in_view: bool, cx: &mut Context<Self>) {
        if std::mem::replace(&mut self.is_in_view, is_in_view) || !is_in_view {
            return;
        }
        let is_old = self.read_at.is_none_or(|read_at| read_at.elapsed() > FRESH);
        self.load(is_old, cx);
    }

    fn choose(&mut self, period: Period, cx: &mut Context<Self>) {
        if self.period != period {
            self.period = period;
            self.load(true, cx);
        }
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        cx.emit(UsageEvent::Refresh);
        self.load(true, cx);
    }

    /// Asks all machines for all profiles at once, or only for what nobody asked for yet.
    fn load(&mut self, is_all: bool, cx: &mut Context<Self>) {
        let span = Span::new(self.period, &ZonedDateTime::now());
        let is_other = self.span != span;
        let is_all = is_all || is_other;
        self.span = span;
        if is_other {
            // These numbers are for another time.
            self.is_settled = false;
            self.machines.iter_mut().flat_map(|machine| &mut machine.parts).for_each(Part::clear);
        }
        if is_all {
            self.read_at = Some(Instant::now());
        }
        let mut parts = self.machines.iter().flat_map(|machine| &machine.parts);
        // Without any numbers, all of the page is still to come.
        self.is_settled &= parts.any(|part| part.models.is_some());
        for machine in &mut self.machines {
            let Some(session) = machine.source.session.clone() else {
                if is_all {
                    // They would be older than the others.
                    machine.parts.iter_mut().for_each(Part::clear);
                }
                continue;
            };
            if machine.counts == Some(false) {
                continue;
            }
            for part in machine.parts.iter_mut().filter(|part| is_all || part.is_new()) {
                (part.is_asking, part.error) = (true, None);
                part.asking = Self::ask(
                    machine.source.id.clone(),
                    part.profile.clone(),
                    session.clone(),
                    span.days,
                    cx,
                );
            }
        }
        self.settle();
        cx.notify();
    }

    fn ask(
        id: SharedString,
        profile: SharedString,
        session: Session,
        days: i64,
        cx: &mut Context<Self>,
    ) -> Task<()> {
        cx.spawn(async move |this, cx| {
            let executor = cx.background_executor().clone();
            let ask = |request| {
                let session = session.clone();
                executor.spawn(async move { send(&session, &request) })
            };
            let models = calls::read_models(ask(calls::models(&profile, days)).await);
            let has_models = models.is_ok();
            let take = |this: &mut Self, cx: &mut Context<Self>| {
                this.take(&id, &profile, cx, |part| match models {
                    Ok(models) => part.models = Some(models),
                    Err(why) => {
                        (part.models, part.days) = (None, None);
                        part.fail(why);
                    }
                });
            };
            if this.update(cx, take).is_err() || !has_models {
                return;
            }
            let days = calls::read_days(ask(calls::days(&profile, days)).await);
            let take = |this: &mut Self, cx: &mut Context<Self>| {
                this.take(&id, &profile, cx, |part| match days {
                    Ok(days) => (part.days, part.is_asking) = (Some(days), false),
                    Err(why) => {
                        part.days = None;
                        part.fail(why);
                    }
                });
            };
            this.update(cx, take).ok();
        })
    }

    fn take(
        &mut self,
        id: &SharedString,
        profile: &SharedString,
        cx: &mut Context<Self>,
        change: impl FnOnce(&mut Part),
    ) {
        let machine = self.machines.iter_mut().find(|machine| machine.source.id == *id);
        if let Some(part) = machine.and_then(|machine| machine.part(profile)) {
            change(part);
        }
        self.settle();
        cx.notify();
    }

    fn settle(&mut self) {
        self.is_settled |= !self.is_loading();
    }

    fn is_loading(&self) -> bool {
        self.machines.iter().flat_map(|machine| &machine.parts).any(|part| part.is_asking)
    }
}

impl Part {
    fn fail(&mut self, why: SharedString) {
        self.is_asking = false;
        self.error = Some(sentence(why.to_string()).into());
    }
}
