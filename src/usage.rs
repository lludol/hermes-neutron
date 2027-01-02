//! The tab with the usage: the tokens of all chats, and what they would have cost at the prices of the API.
//!
//! Hermes reads all its chats for these numbers. So it is asked only while the tab is in view.

mod calls;
mod chart;
mod page;
mod plans;
mod spent;
mod sums;
mod table;
pub mod words;

pub use page::{segments, warning};
pub use spent::document;

use self::{
    calls::Models,
    chart::Measure,
    plans::{Late, Plans},
    spent::{Bill, Bills},
    sums::{Day, Period, Span},
};
use crate::{
    api::Session,
    gateway::Gateway,
    ids::ProfileId,
    limits::{Key, Limits, Why},
    page::Space,
    settings::defaults::sentence,
    theme::hues_apart,
};
use gpui::{Context, EventEmitter, FocusHandle, ScrollHandle, SharedString, Task, Window, point, px};
use jiff::{Timestamp, ZonedDateTime};
use std::{
    collections::BTreeMap,
    sync::Arc,
    time::{Duration, Instant},
};

/// What was read longer ago is read again when the user comes back to the page.
const FRESH: Duration = Duration::from_secs(5 * 60);

/// The first and the longest pause before a machine that didn't answer is asked again whether it counts its usage.
const PROBE_PAUSES: [Duration; 2] = [Duration::from_secs(10), Duration::from_secs(60 * 60)];

/// Each pause is twice as long as the one before.
fn next_pause(pause: Duration) -> Duration {
    (pause * 2).min(PROBE_PAUSES[1])
}

pub enum UsageEvent {
    /// The user wants everything to be tried again now.
    Refresh,
    /// The user wants it over the list and the other tiles, or back beside them.
    Full,
}

/// A machine with the profiles that are shown.
#[derive(Clone, PartialEq)]
pub struct Source {
    pub id: SharedString,
    pub name: SharedString,
    /// Missing while the machine isn't connected.
    pub session: Option<Session>,
    pub gateway: Option<Arc<Gateway>>,
    pub profiles: Vec<ProfileId>,
    /// Whether Hermes said which profiles there are, also hidden ones. Before it answers, some can be missing.
    pub is_listed: Option<bool>,
}

/// What a profile used. It is only there for the time that the page shows.
struct Part {
    profile: ProfileId,
    models: Option<Models>,
    days: Option<Vec<Day>>,
    /// Why one of them is missing.
    error: Option<SharedString>,
    is_asking: bool,
    /// Ends the questions if it is dropped, and with them any answer for another time.
    asking: Task<()>,
}

impl Part {
    fn new(profile: ProfileId) -> Self {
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
    /// What its profiles spent at OpenRouter.
    bills: Bills,
}

impl Machine {
    fn is_connected(&self) -> bool {
        self.source.session.is_some()
    }

    /// Whether more of its numbers can still come.
    fn is_loading(&self) -> bool {
        let is_listing = self.is_connected() && self.counts != Some(false) && self.source.is_listed.is_none();
        is_listing || self.parts.iter().any(|part| part.is_asking)
    }

    fn key(&self, part: &Part) -> Key {
        (self.source.id.clone(), part.profile.clone())
    }

    fn part(&mut self, profile: &ProfileId) -> Option<&mut Part> {
        self.parts.iter_mut().find(|part| part.profile == *profile)
    }
}

pub struct Usage {
    machines: Vec<Machine>,
    /// The hue of each profile of all machines. It goes by their names alone, and not by what was read.
    hues: BTreeMap<ProfileId, f32>,
    /// Some profiles are hidden everywhere in the app, and so here.
    hides_profiles: bool,
    is_in_view: bool,
    period: Period,
    /// The provider that the user chose, as Hermes calls it, or none for all.
    provider: Option<SharedString>,
    /// What the bars of the days show.
    measure: Measure,
    /// All models are listed, and not only the first.
    shows_all: bool,
    /// What all numbers are for.
    span: Span,
    read_at: Option<Instant>,
    /// Every profile answered or failed, so that nothing moves any more.
    is_settled: bool,
    plans: Plans,
    bills: Late<Bill>,
    scroll: ScrollHandle,
    focus: FocusHandle,
    /// The tile that it is drawn in next.
    space: Space,
}

impl EventEmitter<UsageEvent> for Usage {}

impl Usage {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let period = Period::default();
        let limits = Limits::of(cx);
        cx.observe(&limits, |this, _, cx| this.limits_changed(cx)).detach();
        Self {
            machines: Vec::new(),
            hues: BTreeMap::new(),
            hides_profiles: false,
            is_in_view: false,
            period,
            provider: None,
            measure: Measure::default(),
            shows_all: false,
            span: Span::new(period, &ZonedDateTime::now()),
            read_at: None,
            is_settled: false,
            plans: Plans::default(),
            bills: Late::default(),
            scroll: ScrollHandle::new(),
            focus: cx.focus_handle(),
            space: Space::default(),
        }
    }

    pub fn focus(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.focus.focus(window, cx);
    }

    /// Takes over its tile, which comes with each frame.
    pub fn set_space(&mut self, space: Space) {
        self.space = space;
    }

    /// Whether any Hermes that is connected counts its usage. An open tab stays, and says what is missing.
    pub fn is_available(&self, is_open: bool) -> bool {
        is_open || self.machines.iter().any(|it| it.counts == Some(true) && it.is_connected())
    }

    /// Takes over the machines and their profiles that are shown.
    pub fn set_sources(&mut self, sources: Vec<Source>, hides_profiles: bool, cx: &mut Context<Self>) {
        // The list of chats changes often, and mostly not in what matters here.
        let is_same = self.machines.iter().map(|it| &it.source).eq(&sources);
        if is_same && self.hides_profiles == hides_profiles {
            return;
        }
        self.hides_profiles = hides_profiles;
        let names = sources.iter().flat_map(|it| &it.profiles).map(|it| &**it);
        self.hues = hues_apart(names).into_iter().map(|(name, hue)| (ProfileId::new(name), hue)).collect();
        let mut old = std::mem::take(&mut self.machines);
        for source in sources {
            let index = old.iter().position(|it| it.source.id == source.id);
            let mut machine = index.map(|index| old.remove(index)).unwrap_or_else(|| Machine {
                source: Source { session: None, gateway: None, ..source.clone() },
                login: None,
                counts: None,
                probing: Task::ready(()),
                parts: Vec::new(),
                bills: Bills::default(),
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
                        machine.bills = Bills::default();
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
            self.ask_limits(Why::Opened, cx);
            self.limits_changed(cx);
        }
        self.settle();
        cx.notify();
    }

    /// Asks a Hermes until it says whether it counts its usage.
    fn probe(id: SharedString, session: Session, cx: &mut Context<Self>) -> Task<()> {
        cx.spawn(async move |this, cx| {
            let mut pause = PROBE_PAUSES[0];
            loop {
                let answer = calls::ask(&session, calls::probe()).await;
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
                cx.background_executor().timer(pause).await;
                pause = next_pause(pause);
            }
        })
    }

    /// Takes over whether the user sees it: its tab is shown in its tile, and nothing covers it.
    pub fn set_in_view(&mut self, is_in_view: bool, cx: &mut Context<Self>) {
        if std::mem::replace(&mut self.is_in_view, is_in_view) == is_in_view {
            return;
        }
        if !is_in_view {
            return self.stop();
        }
        let is_old = self.read_at.is_none_or(|read_at| read_at.elapsed() > FRESH);
        self.load(is_old, cx);
        self.ask_limits(Why::Opened, cx);
        self.ask_bills(spent::Why::Opened, cx);
        self.read_limits(true, cx);
    }

    /// The tab was closed, so the next one begins anew. Behind another tab, all of it stays.
    pub fn closed(&mut self) {
        (self.provider, self.shows_all) = (None, false);
        self.scroll.set_offset(point(px(0.), px(0.)));
    }

    /// Nobody waits for the answers any more, so what wasn't asked yet isn't.
    fn stop(&mut self) {
        let asking = self.machines.iter_mut().flat_map(|machine| &mut machine.parts);
        for part in asking.filter(|part| part.is_asking) {
            part.clear();
            // The others could be older than what is read next.
            self.read_at = None;
        }
    }

    /// Asks about the plans of all profiles that the page shows, unless what is known is as good.
    pub fn ask_limits(&self, why: Why, cx: &mut Context<Self>) {
        let of = |machine: &Machine| {
            let session = machine.source.session.clone()?;
            Some(machine.parts.iter().map(|part| (machine.key(part), session.clone())).collect::<Vec<_>>())
        };
        let profiles = self.machines.iter().filter_map(of).flatten().collect();
        Limits::of(cx).update(cx, |limits, cx| limits.want_all(profiles, why, cx));
    }

    fn limits_changed(&mut self, cx: &mut Context<Self>) {
        if self.is_in_view {
            self.read_limits(false, cx);
            // It can be news that a profile has OpenRouter.
            self.ask_bills(spent::Why::Heard, cx);
        }
    }

    /// Shows the limits and the money that came late. They are at the end of the page, or beside what is there.
    fn show_waiting(&mut self, cx: &mut Context<Self>) {
        self.read_limits(true, cx);
        self.scroll.scroll_to_bottom();
    }

    /// Takes over what is known about the plans. Unless the page `is_opened` now, a machine is left out while it answers,
    /// since the same account can be in several of its profiles, and would have other numbers in each until all are read.
    fn read_limits(&mut self, is_opened: bool, cx: &mut Context<Self>) {
        let (now, limits) = (Timestamp::now(), Limits::of(cx));
        let limits = limits.read(cx);
        let mut readings = Vec::new();
        for machine in &self.machines {
            let keys: Vec<_> = machine.parts.iter().map(|part| machine.key(part)).collect();
            let is_reading = !is_opened && keys.iter().any(|key| limits.is_reading(key));
            readings.extend(keys.into_iter().map(|key| {
                let old = self.plans.readings.iter().find(|(it, _)| is_reading && *it == key);
                let usages = old.map_or_else(|| limits.usages(&key, now), |(_, usages)| usages.clone());
                (key, usages)
            }));
        }
        self.plans.take(readings, is_opened);
        self.read_bills(is_opened, cx);
    }

    /// The profiles that use a plan or a key, or none if these are all.
    fn users(&self, users: &[Key]) -> Option<String> {
        let is_listed = self.machines.iter().all(|machine| machine.source.is_listed == Some(true));
        let count: usize = self.machines.iter().map(|machine| machine.parts.len()).sum();
        if is_listed && users.len() == count {
            return None;
        }
        let of = |machine: &Machine| {
            let users = users.iter().filter(|(id, _)| *id == machine.source.id);
            let users: Vec<_> = users.map(|(_, profile)| &**profile).collect();
            let users = (!users.is_empty()).then(|| users.join(", "))?;
            Some(match self.machines.len() {
                1 => users,
                _ => format!("{}: {users}", machine.source.name),
            })
        };
        Some(self.machines.iter().filter_map(of).collect::<Vec<_>>().join(" · "))
    }

    fn choose(&mut self, period: Period, cx: &mut Context<Self>) {
        if self.period != period {
            self.period = period;
            self.load(true, cx);
        }
    }

    /// The limits are only those of the provider, so the page moves, but after a click.
    fn choose_provider(&mut self, provider: Option<SharedString>, cx: &mut Context<Self>) {
        if self.provider != provider {
            self.provider = provider;
            self.read_limits(true, cx);
        }
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        cx.emit(UsageEvent::Refresh);
        self.load(true, cx);
        self.ask_limits(Why::Refreshed, cx);
        self.ask_bills(spent::Why::Refreshed, cx);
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
        profile: ProfileId,
        session: Session,
        days: i64,
        cx: &mut Context<Self>,
    ) -> Task<()> {
        cx.spawn(async move |this, cx| {
            let models = calls::read_models(calls::ask(&session, calls::models(&profile, days)).await);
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
            let days = calls::read_days(calls::ask(&session, calls::days(&profile, days)).await);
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
        profile: &ProfileId,
        cx: &mut Context<Self>,
        change: impl FnOnce(&mut Part),
    ) {
        let machine = self.machines.iter_mut().find(|machine| machine.source.id == *id);
        if let Some(part) = machine.and_then(|machine| machine.part(profile)) {
            change(part);
        }
        self.ask_bills(spent::Why::Heard, cx);
        self.settle();
        cx.notify();
    }

    fn settle(&mut self) {
        self.is_settled |= !self.is_loading();
    }

    fn is_loading(&self) -> bool {
        self.machines.iter().any(Machine::is_loading)
    }
}

impl Part {
    fn fail(&mut self, why: SharedString) {
        self.is_asking = false;
        self.error = Some(sentence(why.to_string()).into());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn machine(is_listed: Option<bool>, asking: bool) -> Machine {
        let config = crate::config::Config {
            url: "https://hermes.test".into(),
            username: "demo".into(),
            password: "demo".into(),
        };
        let source = Source {
            id: "home".into(),
            name: "Home".into(),
            session: Some(Session::new(config, None)),
            gateway: None,
            profiles: vec!["default".into()],
            is_listed,
        };
        let part = Part { is_asking: asking, ..Part::new("default".into()) };
        let (probing, bills) = (Task::ready(()), Bills::default());
        Machine { source, login: None, counts: None, probing, parts: vec![part], bills }
    }

    #[test]
    fn more_can_come_until_all_profiles_are_known() {
        assert!(machine(Some(true), true).is_loading() && !machine(Some(true), false).is_loading());
        // What the chats say about the profiles isn't all of them.
        assert!(machine(None, false).is_loading());
        assert!(!machine(Some(false), false).is_loading(), "Hermes doesn't say it, so nothing more comes");
        let lost = Machine { counts: Some(false), ..machine(None, false) };
        assert!(!lost.is_loading(), "it has no numbers");
        let mut lost = machine(None, false);
        lost.source.session = None;
        assert!(!lost.is_loading(), "its numbers are missing");
    }

    #[test]
    fn asks_less_and_less_often() {
        let pauses = std::iter::successors(Some(PROBE_PAUSES[0]), |pause| Some(next_pause(*pause)));
        let pauses: Vec<_> = pauses.take(11).map(|pause| pause.as_secs()).collect();
        assert_eq!(pauses, [10, 20, 40, 80, 160, 320, 640, 1280, 2560, 3600, 3600]);
    }
}
