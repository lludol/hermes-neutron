//! How much of the plans is used, for each provider of each profile, and how the app shows that.
//!
//! Hermes keeps what the providers say, and asks them again only if it is asked itself. It answers at once with what it
//! has. So each round of questions has a second one a moment later, which gets what the first one set off. One answer
//! has all providers of a profile, and all chats share it.

use crate::{
    ago,
    api::{Request, Session, escape},
    aside::About,
    ids::ProfileId,
    routines::calls::{Answer, send},
    theme::{Theme, bar, beside_text, small_text_width},
};
use gpui::{
    AnyElement, App, AppContext, Context, Entity, FontWeight, Global, Hsla, Pixels, SharedString, Task,
    Window, div, prelude::*, px, rems,
};
use gpui_kit::component::tooltip::Tooltip;
use jiff::{Timestamp, tz::TimeZone};
use serde_json::Value;
use std::{
    collections::{HashMap, HashSet},
    time::Duration,
};
use ureq::http::Method;

/// Hermes asks a provider again after two minutes (`REFRESH_AFTER_S`). Before that, a question brings nothing new.
const LEAST_PAUSE: i64 = 125;

/// How old the numbers can get while the user looks at them, in seconds.
const MOST_PAUSE: i64 = 5 * 60;

/// How long Hermes needs to ask the providers.
const CATCH_UP: Duration = Duration::from_secs(5);

/// Hermes may first have to build the lists of models.
const PATIENCE: Duration = Duration::from_secs(60);

/// Older numbers say how old they are, and are dropped in the end. Hermes has the same limits for its own.
const FRESH: i64 = 15 * 60;
const MOST_AGE: i64 = 6 * 60 * 60;

/// A provider that never says anything, such as one with an API key, isn't asked about after each turn for ever.
const MOST_MISSES: u8 = 3;

/// From here on, a number is red.
const HIGH: u8 = 75;

/// The color of a percentage that fills up, if it needs one. The context of a chat has the same.
pub fn color(percent: u8, theme: Theme) -> Option<Hsla> {
    (percent >= HIGH).then_some(theme.error)
}

/// Stands for all providers of a profile.
const ANY: SharedString = SharedString::new_static("");

/// How many accounts the tooltip lists.
const MOST_ACCOUNTS: usize = 6;

/// A machine and a profile of it.
pub type Key = (SharedString, ProfileId);

/// Why somebody wants to know.
#[derive(Clone, Copy, PartialEq)]
pub enum Why {
    /// A chat was opened, or has another model.
    Chosen,
    /// Hermes has used something.
    Turn,
    /// The user still looks at it.
    Time,
    /// The page of the usage was opened, or shows another profile.
    Opened,
    /// The user wants to know it now.
    Refreshed,
}

/// A part of a plan that fills up, and is empty again at a time.
#[derive(Clone, Debug, PartialEq)]
pub struct Limit {
    pub name: SharedString,
    /// It isn't there if it can't be trusted: see `trusted`.
    percent: Option<f64>,
    pub resets: Option<Timestamp>,
    /// It counts only for some models, and its name says which.
    is_for_some: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum State {
    Ready,
    AtLimit,
    Unknown,
    SignedOut,
}

/// One of several accounts that Hermes has for a provider.
#[derive(Clone, Debug, PartialEq)]
pub struct Account {
    pub name: SharedString,
    state: State,
    pub limits: Vec<Limit>,
    resets: Option<Timestamp>,
}

/// What a provider said the last time.
#[derive(Clone, Debug, PartialEq)]
pub struct Usage {
    pub provider: SharedString,
    /// What Hermes calls the provider.
    pub slug: SharedString,
    pub limits: Vec<Limit>,
    /// If there are several, each has its own limits. Hermes doesn't say which one a chat uses.
    pub accounts: Vec<Account>,
    /// Hermes says that its only account is at its limit.
    is_at_limit: bool,
    /// All models of the provider, by which the name of a limit is understood.
    models: Vec<String>,
    /// Models that use nothing of the plan.
    free: Vec<String>,
    read_at: Timestamp,
    drops_at: Timestamp,
    /// Hermes couldn't read it again since.
    has_failed: bool,
}

/// What an answer says about one provider.
#[derive(Debug, PartialEq)]
enum Said {
    Usage(Usage),
    /// It has no limits, or they can't be read.
    None,
    /// Hermes may know more in a moment.
    NotYet,
}

type Answers = HashMap<SharedString, Said>;

fn time(value: &Value) -> Option<Timestamp> {
    value.as_str()?.parse().ok()
}

fn strings(value: &Value) -> Vec<String> {
    value.as_array().into_iter().flatten().filter_map(|it| Some(it.as_str()?.to_owned())).collect()
}

/// “Current week” is only “Week” here.
fn short_name(label: &str) -> SharedString {
    let name = label.trim();
    let name = name.strip_prefix("Current ").unwrap_or(name);
    let mut letters = name.chars();
    letters
        .next()
        .map(|first| first.to_uppercase().chain(letters).collect::<String>())
        .unwrap_or_default()
        .into()
}

fn limits(windows: &Value) -> Vec<Limit> {
    let limit = |it: &Value| {
        let name = short_name(it["label"].as_str()?);
        let is_for_some = it["scope"] == "model";
        Some(Limit {
            name,
            percent: Some(it["used_percent"].as_f64()?),
            resets: time(&it["resets_at"]),
            is_for_some,
        })
    };
    windows.as_array().into_iter().flatten().filter_map(limit).filter(|it| !it.name.is_empty()).collect()
}

/// The same for a plan of Nous. Hermes leaves these out of the others once one of them is full.
fn gauges(plan: &Value) -> Vec<Limit> {
    let limit = |it: &Value| {
        let name = match it["label"].as_str()? {
            "day" => "Today",
            "week" => "This week",
            "month" => "This month",
            "top_tier" => "Large models (monthly)",
            other => it["title"].as_str().filter(|title| !title.is_empty()).unwrap_or(other),
        };
        Some(Limit {
            name: short_name(name),
            percent: Some((1. - it["left_fraction"].as_f64()?) * 100.),
            resets: it["resets_at_ms"].as_i64().and_then(|it| Timestamp::from_millisecond(it).ok()),
            is_for_some: it["scope"].as_str().is_some_and(|scope| scope != "all"),
        })
    };
    // While a plan is paused, nothing of it can be used, however much is left.
    let gauges =
        plan["gauges"].as_array().filter(|_| plan["paused_reason"].as_str().is_none_or(str::is_empty));
    gauges.into_iter().flatten().filter_map(limit).collect()
}

fn accounts(value: &Value) -> Vec<Account> {
    let account = |(index, it): (usize, &Value)| Account {
        name: match it["label"].as_str().map(str::trim) {
            Some(label) if !label.is_empty() => label.to_owned().into(),
            _ => format!("Account {}", index + 1).into(),
        },
        state: match it["state"].as_str() {
            Some("ready") => State::Ready,
            Some("limited") => State::AtLimit,
            Some("unavailable") => State::SignedOut,
            _ => State::Unknown,
        },
        limits: limits(&it["windows"]),
        resets: time(&it["resets_at"]),
    };
    value.as_array().into_iter().flatten().enumerate().map(account).collect()
}

/// Reads one provider of an answer to `model.options`.
fn provider(row: &Value, now: Timestamp) -> Said {
    let (usage, plan) = (&row["usage"], &row["plan_usage"]);
    if usage.is_null() && plan.is_null() {
        return Said::NotYet;
    }
    if usage["unavailable"] == true {
        return Said::None;
    }
    let after = |time: Timestamp, seconds: i64| {
        Timestamp::from_second(time.as_second().saturating_add(seconds)).unwrap_or(Timestamp::MAX)
    };
    let mut read = Usage {
        provider: row["name"].as_str().or(row["slug"].as_str()).unwrap_or_default().to_owned().into(),
        slug: row["slug"].as_str().unwrap_or_default().to_owned().into(),
        limits: gauges(plan),
        accounts: accounts(&usage["accounts"]),
        is_at_limit: false,
        models: strings(&row["models"]),
        free: strings(&row["usage_free_models"]),
        read_at: now,
        drops_at: after(now, MOST_AGE),
        has_failed: false,
    };
    if read.limits.is_empty() && plan["paused_reason"].as_str().is_none_or(str::is_empty) {
        read.limits = limits(&usage["windows"]);
    }
    let last = &usage["last_known"];
    if read.limits.is_empty()
        && let (Some(as_of), Some(expires)) = (time(&last["as_of"]), time(&last["expires_at"]))
    {
        read.limits = limits(&last["windows"]);
        (read.read_at, read.drops_at, read.has_failed) = (as_of, expires, true);
    }
    if let [account] = &mut read.accounts[..] {
        // One is as good as none, and its limits are those of the provider.
        read.is_at_limit = account.is_surely_at_limit();
        read.limits = std::mem::take(&mut account.limits);
        read.accounts.clear();
    }
    let is_known = !read.limits.is_empty() || read.accounts.iter().any(|it| !it.limits.is_empty());
    let can_come = read.accounts.iter().any(|it| it.state == State::Unknown);
    match is_known {
        true => Said::Usage(read),
        false if can_come => Said::NotYet,
        false => Said::None,
    }
}

fn read(answer: &Value, now: Timestamp) -> Option<Answers> {
    let rows = answer["providers"].as_array()?.iter().filter(|row| row["authenticated"] != false);
    Some(rows.filter_map(|row| Some((row["slug"].as_str()?.to_owned().into(), provider(row, now)))).collect())
}

/// A provider that Hermes knows, whether it has limits or not.
#[derive(Clone, Debug, PartialEq)]
struct Provider {
    name: SharedString,
    is_signed_in: bool,
}

type Providers = HashMap<SharedString, Provider>;

fn providers(answer: &Value) -> Providers {
    let provider = |row: &Value| {
        let slug = row["slug"].as_str().filter(|slug| !slug.is_empty())?;
        let name = row["name"].as_str().filter(|name| !name.is_empty()).unwrap_or(slug).to_owned().into();
        Some((slug.to_owned().into(), Provider { name, is_signed_in: row["authenticated"] != false }))
    };
    answer["providers"].as_array().into_iter().flatten().filter_map(provider).collect()
}

/// The words of a name, without signs.
fn words(name: &str) -> HashSet<String> {
    name.split(|letter: char| !letter.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .map(str::to_lowercase)
        .collect()
}

/// Whether a limit such as “Opus week” is for this model. What counts is the words of its name that only some models of
/// the provider have, so “Claude” and “week” say nothing. There is no list of families, since new ones come. If there is
/// no such word, it isn't known.
fn is_for(limit: &str, model: &str, models: &[String]) -> bool {
    let chosen = words(model);
    let models: Vec<_> = models.iter().map(|it| words(it)).collect();
    let mut telling = words(limit);
    telling.retain(|word| {
        let is_in_some = chosen.contains(word) || models.iter().any(|it| it.contains(word));
        is_in_some && !(chosen.contains(word) && models.iter().all(|it| it.contains(word)))
    });
    !telling.is_empty() && telling.is_subset(&chosen)
}

/// Whether two times are the same reset. Providers say it a little differently each time.
fn is_same_time(one: Option<Timestamp>, other: Option<Timestamp>) -> bool {
    match (one, other) {
        (Some(one), Some(other)) => (one.as_second() - other.as_second()).abs() < 60,
        (one, other) => one == other,
    }
}

fn are_same(one: &[Limit], other: &[Limit]) -> bool {
    let is_same = |(one, other): (&Limit, &Limit)| {
        // One profile can know a number that another one doesn't.
        let has_same_use = one.used() == other.used() || !one.is_known() || !other.is_known();
        one.name == other.name && has_same_use && is_same_time(one.resets, other.resets)
    };
    one.len() == other.len() && one.iter().zip(other).all(is_same)
}

/// What was known about a limit the last time.
struct Seen {
    resets: Option<Timestamp>,
    read_at: Timestamp,
    /// The last number of this window that could be trusted.
    percent: Option<f64>,
    /// When this number was read.
    known_at: Timestamp,
}

/// How much of a limit of Anthropic is used, or nothing if that isn't known. Hermes takes a value up to 1 for a fraction,
/// but Anthropic sends whole percents, so 1 % arrives as 100 (`_usage_windows` in `agent/account_usage.py` of Hermes
/// 1.1.0). Until a window resets, its use never goes down, so what came before tells the two apart. But from little, a
/// real 100 can be reached while nobody looks. This, `Seen` and `Usage::check` can go once Hermes no longer does this.
fn trusted(limit: &Limit, is_at_limit: bool, before: Option<&Seen>, now: Timestamp) -> Option<f64> {
    if limit.percent != Some(100.) || is_at_limit {
        return limit.percent;
    }
    let before = before?;
    if is_same_time(before.resets, limit.resets) {
        return match before.percent? {
            used if used >= 90. => Some(100.),
            used if used <= 1. && now.as_second() - before.known_at.as_second() <= FRESH => Some(1.),
            _ => None,
        };
    }
    // Nobody uses all of a new window between two looks. If the old one hasn't ended, this is another account.
    let has_ended = before.resets.is_none_or(|resets| resets <= now);
    let was_watched = now.as_second() - before.read_at.as_second() <= FRESH;
    (has_ended && was_watched).then_some(1.)
}

impl Account {
    /// Hermes also says “limited” if a window has 100, which can be the 1 % of `trusted`. Then it names the reset of
    /// this window, and that proves nothing.
    fn is_surely_at_limit(&self) -> bool {
        let is_reason =
            |it: &Limit| !it.is_for_some && it.percent() == 100 && is_same_time(it.resets, self.resets);
        self.state == State::AtLimit && !self.limits.iter().any(is_reason)
    }

    /// What has to be known besides its limits.
    pub fn note(&self, now: Timestamp, zone: &TimeZone) -> Option<String> {
        match self.state {
            State::AtLimit => Some(match self.resets.filter(|it| *it > now) {
                Some(resets) => format!("At its limit until: {}", ago::when(resets, now, zone)),
                None => "At its limit".into(),
            }),
            State::SignedOut => Some("Its sign-in doesn't work any more".into()),
            _ if self.limits.iter().all(|it| !it.is_current(now)) => Some("Not known".into()),
            _ => None,
        }
    }
}

impl Limit {
    pub fn is_current(&self, now: Timestamp) -> bool {
        self.resets.is_none_or(|resets| resets > now)
    }

    pub fn is_known(&self) -> bool {
        self.percent.is_some()
    }

    fn exact(&self) -> f64 {
        self.percent.unwrap_or_default()
    }

    /// Only what is all used is 100, and only what isn't used is 0, or not known.
    pub fn percent(&self) -> u8 {
        match self.exact().clamp(0., 100.) {
            it if it > 99. && it < 100. => 99,
            it => it.round() as u8,
        }
    }

    pub fn used(&self) -> String {
        match self.percent() {
            _ if !self.is_known() => "Not known".into(),
            0 if self.exact() > 0. => "<1%".into(),
            percent => format!("{percent}%"),
        }
    }

    pub fn color(&self, theme: Theme) -> Option<Hsla> {
        color(self.percent(), theme)
    }
}

/// What the line below the message box says.
#[derive(Clone, Debug, PartialEq)]
struct Line {
    limits: Vec<Limit>,
    /// What has to be known about the numbers: how old they are, or that there are more accounts.
    note: Option<String>,
    /// The same in fewer words, if it is about accounts. Where not even this fits, the note is left out.
    shorter: Option<String>,
}

/// A limit as the line says it.
#[derive(Clone, Debug, PartialEq)]
struct Part {
    limit: Limit,
    /// How long it still has, or when it is back. Empty if that isn't known, or if there is no space for it.
    time: SharedString,
}

/// One way to draw the line.
#[derive(Clone, Debug, PartialEq)]
struct Way {
    parts: Vec<Part>,
    note: Option<SharedString>,
    has_bars: bool,
    /// Whether the word of the context, beside this line, stays.
    has_word: bool,
}

impl Line {
    /// From the longest way to the shortest. The times go first, then the word of the context, then all but the fullest
    /// limit, then the bars. If that limit is all used, when it is back is what counts, so it is tried alone with its
    /// time before the times go.
    fn ways(&self, now: Timestamp, zone: &TimeZone) -> Vec<Way> {
        let part = |limit: &Limit, has_time: bool| {
            let time = limit.resets.filter(|_| has_time).map(|resets| match limit.percent() {
                100 => ago::back(resets, now, zone),
                _ => ago::left(resets, now, zone),
            });
            Part { limit: limit.clone(), time: time.unwrap_or_default().into() }
        };
        let way = |parts: &[Part], note: Option<&String>, has_bars, has_word| {
            let note = note.map(|note| note.clone().into());
            Way { parts: parts.to_vec(), note, has_bars, has_word }
        };
        let all = |has_time| self.limits.iter().map(|it| part(it, has_time)).collect::<Vec<_>>();
        let note = self.note.as_ref();
        // The first one of those that are as full.
        let fullest = self.limits.iter().rev().max_by(|a, b| a.exact().total_cmp(&b.exact()));
        // The note gets shorter before the bar goes, but stays longer than it.
        let notes = match &self.shorter {
            Some(shorter) => vec![note, Some(shorter), None],
            None => vec![note],
        };
        let alone = |has_time, has_bars, has_word, notes: &[Option<&String>]| {
            let parts: Vec<_> = fullest.map(|it| part(it, has_time)).into_iter().collect();
            notes.iter().map(|note| way(&parts, *note, has_bars, has_word)).collect::<Vec<_>>()
        };
        let with_note = &notes[..notes.len().saturating_sub(1).max(1)];
        let mut ways = vec![way(&all(true), note, true, true)];
        // Before the times go, since all of them without times are shorter than this, and would always win.
        if fullest.is_some_and(|it| it.percent() == 100) {
            ways.extend(alone(true, true, true, &notes));
            ways.extend(alone(true, true, false, &notes));
            ways.extend(alone(true, false, false, &notes));
        }
        ways.push(way(&all(false), note, true, true));
        ways.push(way(&all(false), note, true, false));
        ways.extend(alone(false, true, false, with_note));
        ways.extend(alone(false, false, false, &notes));
        ways
    }
}

/// How wide what isn't text is.
#[derive(Clone, Copy)]
struct Sizes {
    /// Between the parts of a limit.
    gap: Pixels,
    /// Between two limits, and before the note.
    between: Pixels,
    bar: Pixels,
}

/// The line that stands between two limits.
const RULE: Pixels = px(1.);

impl Sizes {
    fn of(window: &Window) -> Self {
        let size = |it: f32| rems(it).to_pixels(window.rem_size());
        Self { gap: size(0.5), between: size(0.75), bar: size(BAR) }
    }

    /// `width` says how wide a text is, and takes whether it is a number, which is a little bolder.
    fn needed(self, way: &Way, width: impl Fn(&str, bool) -> Pixels) -> Pixels {
        let part = |it: &Part| {
            let bar = if way.has_bars { self.bar + self.gap } else { Pixels::ZERO };
            let time = match it.time.is_empty() {
                true => Pixels::ZERO,
                false => self.gap + width(&it.time, false),
            };
            width(&it.limit.name, false) + self.gap + bar + width(&it.limit.used(), true) + time
        };
        let parts = way.parts.iter().fold(Pixels::ZERO, |sum, it| sum + part(it));
        let rules = (self.between * 2. + RULE) * way.parts.len().saturating_sub(1) as f32;
        let note = way.note.as_ref().map_or(Pixels::ZERO, |note| self.between + width(note, false));
        parts + rules + note
    }
}

/// The first of the ways that fits whole. `space` says how much there is, with and without the word of the context.
fn fitting(
    ways: Vec<Way>,
    space: impl Fn(bool) -> Pixels,
    sizes: Sizes,
    width: impl Fn(&str, bool) -> Pixels,
) -> Option<Way> {
    ways.into_iter().find(|way| sizes.needed(way, &width) <= space(way.has_word))
}

/// The width of the small bar of a limit, in rems.
const BAR: f32 = 2.5;

/// What the line draws.
#[derive(Debug)]
pub struct Fitted {
    way: Way,
    usage: Usage,
}

impl Fitted {
    pub fn has_word(&self) -> bool {
        self.way.has_word
    }

    pub fn draw(self, theme: Theme) -> AnyElement {
        let Self { way: Way { parts, note, has_bars, .. }, usage } = self;
        let rule = || beside_text().child(div().w(RULE).h(rems(0.75)).bg(theme.border));
        let part = |Part { limit, time }: Part| {
            let color = limit.color(theme);
            let name = div().when_some(color, |name, color| name.text_color(color)).child(limit.name.clone());
            let share = limit.exact() / 100.;
            let filled = color.unwrap_or(theme.muted);
            let bar = has_bars.then(|| beside_text().child(bar(share, BAR, filled, theme.border)));
            let used = div().font_weight(FontWeight::MEDIUM).text_color(color.unwrap_or(theme.text));
            let time = (!time.is_empty()).then(|| div().child(time));
            let part = div().flex_none().flex().items_center().gap_2().child(name).children(bar);
            part.child(used.child(limit.used())).children(time).into_any_element()
        };
        let parts = parts.into_iter().enumerate().flat_map(|(index, it)| {
            let rule = (index > 0).then(|| rule().into_any_element());
            rule.into_iter().chain([part(it)])
        });
        let line = div().id("limits").max_w_full().flex().items_center().gap_3().text_xs();
        let line = line.text_color(theme.faint).whitespace_nowrap().children(parts);
        let line = line.children(note.map(|note| div().flex_none().child(note)));
        line.tooltip(move |window, cx| {
            let usage = usage.clone();
            Tooltip::element(move |_, cx| usage.table(Theme::of(cx), Timestamp::now(), &ago::user_zone()))
                .build(window, cx)
        })
        .into_any_element()
    }
}

impl Usage {
    /// Leaves out each 100 that can't be trusted, and remembers the rest for the next time.
    fn check(&mut self, seen: &mut HashMap<(SharedString, SharedString), Seen>) {
        let now = self.read_at;
        let mut check = |account: &SharedString, limits: &mut [Limit], is_at_limit: bool| {
            for limit in limits {
                let id = (account.clone(), limit.name.clone());
                let before = seen.get(&id);
                limit.percent = trusted(limit, is_at_limit, before, now);
                let before = before.filter(|it| is_same_time(it.resets, limit.resets));
                let percent = limit.percent.or(before.and_then(|it| it.percent));
                let known_at = before.filter(|_| limit.percent.is_none()).map_or(now, |it| it.known_at);
                seen.insert(id, Seen { resets: limit.resets, read_at: now, percent, known_at });
            }
        };
        check(&"".into(), &mut self.limits, self.is_at_limit);
        for account in &mut self.accounts {
            let is_sure = account.is_surely_at_limit();
            check(&account.name, &mut account.limits, is_sure);
            let is_full = account.limits.iter().any(|it| !it.is_for_some && it.percent() == 100);
            if account.state == State::AtLimit && !is_sure && !is_full {
                let is_known = account.limits.iter().all(Limit::is_known);
                account.state = if is_known { State::Ready } else { State::Unknown };
            }
        }
    }

    /// Whether two profiles have the same account, as far as their numbers say.
    pub fn is_same_plan(&self, other: &Self) -> bool {
        let is_same = |(one, other): (&Account, &Account)| {
            one.name == other.name && one.state == other.state && are_same(&one.limits, &other.limits)
        };
        self.provider == other.provider
            && are_same(&self.limits, &other.limits)
            && self.accounts.len() == other.accounts.len()
            && self.accounts.iter().zip(&other.accounts).all(is_same)
    }

    /// Whether it says more than another one, or else Hermes read it later, or could read it when it couldn't read that.
    pub fn is_newer(&self, other: &Self) -> bool {
        let order = |it: &Self| (it.limits.iter().all(Limit::is_known), !it.has_failed, it.read_at);
        order(self) > order(other)
    }

    /// How old it is, if that has to be said.
    pub fn age(&self, now: Timestamp) -> Option<String> {
        let is_old = self.has_failed || now.as_second() - self.read_at.as_second() > FRESH;
        is_old.then(|| match ago::ago(self.read_at.as_second() as f64, now.as_second() as f64) {
            it if it == "now" => it,
            it => format!("{it} ago"),
        })
    }

    /// The limits that count for a model now.
    fn that_count(&self, limits: &[Limit], model: &str, now: Timestamp) -> Vec<Limit> {
        let counts = |it: &&Limit| {
            let is_ours = !it.is_for_some || is_for(&it.name, model, &self.models);
            it.is_known() && it.is_current(now) && is_ours
        };
        limits.iter().filter(counts).cloned().collect()
    }

    /// There is none if nothing is known, which must not look like nothing was used.
    fn line(&self, model: &str, now: Timestamp) -> Option<Line> {
        if now >= self.drops_at || self.free.iter().any(|it| it == model) {
            return None;
        }
        let mut limits = self.that_count(&self.limits, model, now);
        let age = self.age(now).map(|it| format!("read {it}"));
        let (mut note, mut shorter) = (age.clone(), None);
        if !self.accounts.is_empty() {
            // The one with the most space left, since Hermes goes on with another one if one is full.
            let known = self.accounts.iter().map(|it| (it.state, self.that_count(&it.limits, model, now)));
            let fullest = |limits: &[Limit]| limits.iter().map(Limit::exact).fold(0., f64::max);
            let best = known.filter(|(_, limits)| !limits.is_empty()).min_by(|(a, first), (b, second)| {
                let order = (*a != State::Ready).cmp(&(*b != State::Ready));
                order.then(fullest(first).total_cmp(&fullest(second)))
            });
            limits = best.map(|(_, limits)| limits).unwrap_or_default();
            let of = format!("1 of {}", self.accounts.len());
            let with_age = |of: String| match &age {
                Some(age) => format!("{of}, {age}"),
                None => of,
            };
            note = Some(with_age(format!("{of} accounts")));
            shorter = Some(with_age(of));
        }
        (!limits.is_empty()).then_some(Line { limits, note, shorter })
    }

    /// Everything that is known, as a table.
    fn table(&self, theme: Theme, now: Timestamp, zone: &TimeZone) -> AnyElement {
        let row = |name: SharedString, used: SharedString, color: Option<Hsla>, resets: SharedString| {
            let used = div().min_w(rems(2.75)).flex_none().flex().justify_end().child(used);
            let used = used.when_some(color, |used, color| used.text_color(color));
            let resets = div().w(rems(9.5)).flex_none().text_color(theme.muted).child(resets);
            div()
                .flex()
                .gap_3()
                .child(div().flex_1().min_w_0().truncate().child(name))
                .child(used)
                .child(resets)
        };
        let title = |name: SharedString| div().truncate().font_weight(FontWeight::MEDIUM).child(name);
        let rows = |limits: &[Limit]| {
            let limits = limits.iter().filter(|it| it.is_current(now)).map(|it| {
                let resets = it.resets.map(|resets| ago::when(resets, now, zone)).unwrap_or_default();
                row(it.name.clone(), it.used().into(), it.color(theme), resets.into())
            });
            limits.collect::<Vec<_>>()
        };
        let note = |text: String| div().text_color(theme.muted).child(text);
        let table = div().w(rems(23.)).max_w_full().flex().flex_col().gap_1().text_xs();
        let head = row(self.provider.clone(), "Used".into(), None, "Resets".into());
        let table = table.child(head.font_weight(FontWeight::SEMIBOLD)).children(rows(&self.limits));
        let accounts = self.accounts.iter().take(MOST_ACCOUNTS).map(|it| {
            let account = div().pt_1().flex().flex_col().gap_1().child(title(it.name.clone()));
            account.children(rows(&it.limits)).children(it.note(now, zone).map(note))
        });
        let more = self.accounts.len().saturating_sub(MOST_ACCOUNTS);
        let about = match self.accounts.is_empty() {
            true => "This is for the whole account, not only for this chat.",
            false => {
                "Hermes doesn't say which account this chat uses. The line shows the one with the most left."
            }
        };
        table
            .children(accounts)
            .children((more > 0).then(|| note(format!("And {more} more accounts"))))
            .children(self.age(now).map(|age| {
                note(match self.has_failed {
                    true => format!("Read {age}. Hermes couldn't read it again since."),
                    false => format!("Read {age}."),
                })
            }))
            .child(note(about.into()))
            .into_any_element()
    }

    /// The line for a model, if there is something to say and it fits whole. `space` says how much there is for it,
    /// with and without the word of the context beside it.
    pub fn fit(&self, model: &str, space: impl Fn(bool) -> Pixels, window: &Window) -> Option<Fitted> {
        let (now, zone) = (Timestamp::now(), ago::user_zone());
        let ways = self.line(model, now)?.ways(now, &zone);
        let width = |text: &str, is_number: bool| {
            let weight = is_number.then_some(FontWeight::MEDIUM);
            small_text_width(text.to_owned().into(), weight, window).ceil()
        };
        let way = fitting(ways, space, Sizes::of(window), width)?;
        Some(Fitted { way, usage: self.clone() })
    }

    /// Whether the line has anything to say for a model.
    pub fn says(&self, model: &str) -> bool {
        self.line(model, Timestamp::now()).is_some()
    }
}

/// What is known about one profile, and the questions about it.
#[derive(Default)]
struct Profile {
    session: Option<Session>,
    asked_at: Option<Timestamp>,
    asking: Option<Task<()>>,
    /// A question went out, and the last one of its round isn't answered yet.
    is_reading: bool,
    usages: HashMap<SharedString, Usage>,
    /// All providers of the last answer.
    providers: Providers,
    /// The limits of Anthropic by account and name. It stays if Hermes knows nothing for a while.
    seen: HashMap<(SharedString, SharedString), Seen>,
    /// How many times a provider was asked about in vain. `ANY` counts how many times there was none at all.
    misses: HashMap<SharedString, u8>,
}

impl Profile {
    /// How many seconds to wait before Hermes is asked, or nothing if it isn't.
    fn pause(&self, provider: &SharedString, why: Why, now: Timestamp) -> Option<i64> {
        if self.asking.is_some() {
            return None;
        }
        // A clock that was set back must not stop the questions.
        let since = self.asked_at.map(|it| now.as_second() - it.as_second()).filter(|it| *it >= 0);
        let rest = since.map_or(0, |since| (LEAST_PAUSE - since).max(0));
        let is_known = match *provider == ANY {
            true => !self.usages.is_empty(),
            false => self.usages.contains_key(provider),
        };
        let misses = self.misses.get(provider).copied().unwrap_or_default();
        match why {
            Why::Chosen if is_known && rest > 0 => None,
            Why::Chosen => Some(rest),
            Why::Turn => (is_known || misses < MOST_MISSES).then_some(rest),
            Why::Time => (is_known && since.is_none_or(|since| since >= MOST_PAUSE)).then_some(0),
            // Nobody waits for it later, since the page can be closed by then.
            Why::Opened => (rest == 0 && (is_known || misses < MOST_MISSES)).then_some(0),
            Why::Refreshed => (rest == 0).then_some(0),
        }
    }

    /// Takes an answer over, and says whether it changes anything. What Hermes may only have to read again stays until
    /// the last answer of a round.
    fn take(&mut self, answers: Answers, is_last: bool) -> bool {
        let before = self.usages.clone();
        self.usages.retain(|provider, _| match answers.get(provider) {
            Some(Said::NotYet) | None => !is_last,
            Some(_) => false,
        });
        for (provider, said) in answers {
            if let Said::Usage(mut usage) = said {
                if provider == "anthropic" {
                    usage.check(&mut self.seen);
                }
                self.misses.remove(&provider);
                self.misses.remove(&ANY);
                self.usages.insert(provider, usage);
            }
        }
        self.usages != before
    }
}

/// What the providers say about the plans, for the whole app.
pub struct Limits {
    profiles: HashMap<Key, Profile>,
    _clock: Task<()>,
}

struct Shared(Entity<Limits>);

impl Global for Shared {}

impl Limits {
    pub fn of(cx: &mut App) -> Entity<Self> {
        if !cx.has_global::<Shared>() {
            let limits = cx.new(|cx| Self { profiles: HashMap::new(), _clock: Self::follow_clock(cx) });
            cx.set_global(Shared(limits));
        }
        cx.global::<Shared>().0.clone()
    }

    /// The times in the line go on, and a limit that has reset is gone. The window asks again with it, too.
    fn follow_clock(cx: &mut Context<Self>) -> Task<()> {
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(60)).await;
                let tick = |this: &mut Self, cx: &mut Context<Self>| {
                    if this.profiles.values().any(|it| !it.usages.is_empty()) {
                        cx.notify();
                    }
                };
                if this.update(cx, tick).is_err() {
                    return;
                }
            }
        })
    }

    pub fn usage(&self, key: &Key, provider: &SharedString) -> Option<&Usage> {
        self.profiles.get(key)?.usages.get(provider)
    }

    /// All that is known about a profile, always in the same order.
    pub fn usages(&self, key: &Key, now: Timestamp) -> Vec<Usage> {
        let usages = self.profiles.get(key).into_iter().flat_map(|profile| profile.usages.values());
        let mut usages: Vec<_> = usages.filter(|it| now < it.drops_at).cloned().collect();
        usages.sort_by(|one, other| one.provider.cmp(&other.provider));
        usages
    }

    /// The name of a provider for people, if any Hermes has said it.
    pub fn provider_name(&self, slug: &str) -> Option<SharedString> {
        self.profiles.values().find_map(|profile| Some(profile.providers.get(slug)?.name.clone()))
    }

    pub fn is_signed_in(&self, key: &Key, slug: &str) -> bool {
        let provider = self.profiles.get(key).and_then(|profile| profile.providers.get(slug));
        provider.is_some_and(|provider| provider.is_signed_in)
    }

    /// Whether a round of questions about it goes on.
    pub fn is_reading(&self, key: &Key) -> bool {
        self.profiles.get(key).is_some_and(|profile| profile.is_reading)
    }

    /// Asks about all providers of these profiles. If one is due, those that can be asked are too, so that profiles with
    /// the same account are read together, and have the same numbers.
    pub fn want_all(&mut self, profiles: Vec<(Key, Session)>, why: Why, cx: &mut Context<Self>) {
        let now = Timestamp::now();
        let is_due = |this: &mut Self, key: &Key, why| {
            this.profiles.entry(key.clone()).or_default().pause(&ANY, why, now).is_some()
        };
        if !profiles.iter().any(|(key, _)| is_due(self, key, why)) {
            return;
        }
        let why = if why == Why::Time { Why::Opened } else { why };
        for (key, session) in profiles {
            if is_due(self, &key, why)
                && let Some(profile) = self.profiles.get_mut(&key)
            {
                profile.session = Some(session);
                if profile.usages.is_empty() {
                    let misses = profile.misses.entry(ANY).or_default();
                    *misses = misses.saturating_add(1);
                }
                self.ask(key, vec![Duration::ZERO, CATCH_UP], cx);
            }
        }
    }

    /// Asks Hermes, unless its last answer is as good.
    pub fn want(
        &mut self,
        key: Key,
        provider: &SharedString,
        session: Session,
        why: Why,
        cx: &mut Context<Self>,
    ) {
        let profile = self.profiles.entry(key.clone()).or_default();
        profile.session = Some(session);
        let Some(pause) = profile.pause(provider, why, Timestamp::now()) else { return };
        if !profile.usages.contains_key(provider) {
            let misses = profile.misses.entry(provider.clone()).or_default();
            *misses = misses.saturating_add(1);
        }
        self.ask(key, vec![Duration::from_secs(pause as u64), CATCH_UP], cx);
    }

    /// Takes what Hermes said about the models of a profile to somebody else, who asked without a chat.
    pub fn heard(&mut self, key: Key, answer: &Value, session: Session, cx: &mut Context<Self>) {
        let now = Timestamp::now();
        let Some(answers) = read(answer, now) else { return };
        let profile = self.profiles.entry(key.clone()).or_default();
        profile.session = Some(session);
        let providers = providers(answer);
        let has_changed = profile.take(answers, false) | (profile.providers != providers);
        profile.providers = providers;
        let is_due = profile.pause(&ANY, Why::Chosen, now) == Some(0);
        if is_due {
            profile.asked_at = Some(now);
            self.ask(key, vec![CATCH_UP], cx);
        }
        if has_changed {
            cx.notify();
        }
    }

    /// Asks once after each of the pauses.
    fn ask(&mut self, key: Key, pauses: Vec<Duration>, cx: &mut Context<Self>) {
        let id = key.clone();
        let asking = cx.spawn(async move |this, cx| {
            let count = pauses.len();
            for (index, pause) in pauses.into_iter().enumerate() {
                cx.background_executor().timer(pause).await;
                let session = this.update(cx, |this, _| {
                    let profile = this.profiles.get_mut(&key)?;
                    profile.is_reading = true;
                    if index == 0 && count > 1 {
                        profile.asked_at = Some(Timestamp::now());
                    }
                    profile.session.clone()
                });
                let Ok(Some(session)) = session else { break };
                let path = format!("/api/model/options?profile={}", escape(&key.1));
                let request = Request { method: Method::GET, path, body: None, patience: Some(PATIENCE) };
                let answers = session.aside(About::Limits, move |session| match send(session, &request) {
                    Answer::Said(200, answer) => Some((read(&answer, Timestamp::now())?, providers(&answer))),
                    _ => None,
                });
                // Without an answer, what was known is still as true as before, and gets older.
                let Ok(Some((answers, providers))) = answers.await else { break };
                let taken = this.update(cx, |this, cx| {
                    let Some(profile) = this.profiles.get_mut(&key) else { return };
                    let has_changed = profile.take(answers, index + 1 == count);
                    if has_changed | (profile.providers != providers) {
                        profile.providers = providers;
                        cx.notify();
                    }
                });
                if taken.is_err() {
                    return;
                }
            }
            let end = |this: &mut Self, cx: &mut Context<Self>| {
                if let Some(profile) = this.profiles.get_mut(&key) {
                    (profile.asking, profile.is_reading) = (None, false);
                    // The page of the usage waits for the end of a round.
                    cx.notify();
                }
            };
            this.update(cx, end).ok();
        });
        if let Some(profile) = self.profiles.get_mut(&id) {
            profile.asking = Some(asking);
        }
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use gpui::px;
    use serde_json::json;

    const OPUS: &str = "claude-opus-5-6";

    fn at(time: &str) -> Timestamp {
        format!("2026-02-{time}Z").parse().unwrap()
    }

    /// It is 10:00 on a Tuesday.
    fn now() -> Timestamp {
        at("03T10:00:00")
    }

    fn window(label: &str, used: f64, resets: Option<&str>, scope: &str) -> Value {
        let resets = resets.map(|it| format!("2026-02-{it}+00:00"));
        json!({"label": label, "used_percent": used, "resets_at": resets, "scope": scope})
    }

    fn windows() -> Value {
        json!([
            window("Current session", 47., Some("03T12:40:00"), "account"),
            window("Current week", 17., Some("06T09:00:00"), "account"),
        ])
    }

    fn row(more: Value) -> Value {
        let mut row = json!({"slug": "anthropic", "name": "Anthropic",
            "models": [OPUS, "claude-sonnet-5-6", "claude-haiku-5-5"]});
        row.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        row
    }

    /// What a provider with this name says.
    pub fn said(name: &str, more: Value) -> Usage {
        let mut row = row(more);
        row["name"] = name.into();
        match provider(&row, now()) {
            Said::Usage(usage) => usage,
            other => panic!("{other:?}"),
        }
    }

    fn usage(more: Value) -> Usage {
        match provider(&row(more), now()) {
            Said::Usage(usage) => usage,
            other => panic!("{other:?}"),
        }
    }

    /// A way in letters. Without bars, as in `says`, it reads like the line.
    fn text(way: &Way, has_bars: bool) -> String {
        let bar = if has_bars && way.has_bars { "### " } else { "" };
        let part = |it: &Part| {
            let time = if it.time.is_empty() { String::new() } else { format!(" {}", it.time) };
            format!("{} {bar}{}{time}", it.limit.name, it.limit.used())
        };
        let note = way.note.as_ref().map(|note| format!(" {note}")).unwrap_or_default();
        way.parts.iter().map(part).collect::<Vec<_>>().join(" | ") + &note
    }

    /// What the line says if there is enough space, or without times, or in the least space.
    fn says(usage: &Usage, model: &str, now: Timestamp) -> Option<[String; 3]> {
        let ways = usage.line(model, now)?.ways(now, &TimeZone::UTC);
        let no_times = ways.iter().find(|way| way.parts.iter().all(|it| it.time.is_empty()))?;
        Some([&ways[0], no_times, &ways[ways.len() - 1]].map(|way| text(way, false)))
    }

    /// Each letter is as wide as a pixel. So a way is as wide as it reads, with a bar of three letters.
    const SIZES: Sizes = Sizes { gap: px(1.), between: px(1.), bar: px(3.) };

    /// How the line reads in this much space, of which the word of the context takes `word`, and whether that stays.
    fn beside(usage: &Usage, space: f32, word: f32) -> Option<(String, bool)> {
        let ways = usage.line(OPUS, now()).unwrap().ways(now(), &TimeZone::UTC);
        let width = |text: &str, _: bool| px(text.len() as f32);
        for way in &ways {
            assert_eq!(SIZES.needed(way, width), px(text(way, true).len() as f32), "{way:?}");
        }
        let left = |has_word| px(if has_word { space - word } else { space });
        fitting(ways, left, SIZES, width).map(|way| (text(&way, true), way.has_word))
    }

    /// Nothing if not even the shortest way fits, so that no number is cut in half.
    fn drawn(usage: &Usage, space: f32) -> String {
        beside(usage, space, 0.).map(|(text, _)| text).unwrap_or_default()
    }

    fn whole(usage: &Usage, model: &str) -> String {
        says(usage, model, now()).map(|[all, ..]| all).unwrap_or_default()
    }

    #[test]
    fn knows_the_names_of_the_providers() {
        let row = |slug: &str, more: Value| {
            let mut row = json!({"slug": slug});
            row.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
            row
        };
        let rows = [
            row("openrouter", json!({"name": "OpenRouter", "authenticated": true})),
            row("xai-oauth", json!({"name": "xAI", "authenticated": false})),
            row("custom", json!({})),
            row("", json!({"name": "Nothing"})),
        ];
        let read = providers(&json!({"providers": rows}));
        let of = |slug: &str| read.get(slug).map(|it| (it.name.as_ref(), it.is_signed_in));
        assert_eq!(of("openrouter"), Some(("OpenRouter", true)));
        assert_eq!(of("xai-oauth"), Some(("xAI", false)), "it can have been used before");
        assert_eq!((of("custom"), read.len()), (Some(("custom", true)), 3));
        assert!(providers(&Value::Null).is_empty());
    }

    #[test]
    fn says_less_where_it_is_narrow() {
        let usage = usage(json!({"usage": {"windows": windows()}}));
        let ways =
            ["Session 47% 2h 40m left | Week 17% until Friday", "Session 47% | Week 17%", "Session 47%"];
        assert_eq!(says(&usage, OPUS, now()).unwrap(), ways);
        // The times go first, then the word of the context, then the other limit, then the bar.
        let both = "Session ### 47% | Week ### 17%";
        let ways = [
            (63., "Session ### 47% 2h 40m left | Week ### 17% until Friday", true),
            (62., both, true),
            (38., both, true),
            (37., both, false),
            (30., both, false),
            (29., "Session ### 47%", false),
            (15., "Session ### 47%", false),
            (14., "Session 47%", false),
            (11., "Session 47%", false),
        ];
        for (space, text, has_word) in ways {
            assert_eq!(beside(&usage, space, 8.), Some((text.to_owned(), has_word)), "{space}");
        }
        assert_eq!(beside(&usage, 10., 8.), None, "half a number would only confuse");
    }

    #[test]
    fn a_limit_that_is_all_used_keeps_its_time() {
        let full = window("Current session", 100., Some("03T12:40:00"), "account");
        let week = window("Current week", 17., None, "account");
        let usage = usage(json!({"usage": {"windows": [full, week]}}));
        let time = "Session ### 100% back in 2h 40m";
        assert_eq!(drawn(&usage, 46.), format!("{time} | Week ### 17%"));
        assert_eq!(drawn(&usage, 45.), time);
        assert_eq!(drawn(&usage, 31.), time);
        assert_eq!(drawn(&usage, 30.), "Session 100% back in 2h 40m");
        assert_eq!(drawn(&usage, 27.), "Session 100% back in 2h 40m");
        assert_eq!(drawn(&usage, 26.), "Session ### 100%");
        assert_eq!(drawn(&usage, 15.), "Session 100%");
    }

    #[test]
    fn a_note_about_accounts_gets_shorter_and_goes() {
        let used = |percent| {
            let two = [account("a", "ready", Some(percent)), account("b", "ready", Some(percent))];
            usage(json!({"usage": {"accounts": two}}))
        };
        let half = used(20.);
        assert_eq!(drawn(&half, 43.), "Weekly ### 20% until Friday 1 of 2 accounts");
        assert_eq!(drawn(&half, 42.), "Weekly ### 20% 1 of 2 accounts");
        assert_eq!(drawn(&half, 29.), "Weekly ### 20% 1 of 2");
        assert_eq!(drawn(&half, 20.), "Weekly 20% 1 of 2");
        assert_eq!(drawn(&half, 16.), "Weekly 20%");
        // The time counts for more than the note and the bar.
        let full = used(100.);
        assert_eq!(drawn(&full, 34.), "Weekly ### 100% back Friday 1 of 2");
        assert_eq!(drawn(&full, 33.), "Weekly ### 100% back Friday");
        assert_eq!(drawn(&full, 26.), "Weekly 100% back Friday");
        assert_eq!(drawn(&full, 22.), "Weekly ### 100% 1 of 2");
        assert_eq!(drawn(&full, 11.), "Weekly 100%");
    }

    #[test]
    fn a_number_is_red_from_75() {
        let theme = crate::theme::Palette::Ink.theme(true);
        assert_eq!(color(74, theme), None);
        assert_eq!((color(75, theme), color(100, theme)), (Some(theme.error), Some(theme.error)));
    }

    #[test]
    fn what_is_not_known_is_not_nothing() {
        let said = |more: Value| provider(&row(more), now());
        // An API key, or a Hermes that doesn't say it or doesn't know it yet.
        assert_eq!(said(json!({})), Said::NotYet);
        assert_eq!(said(json!({"usage_pending": true})), Said::NotYet);
        assert_eq!(said(json!({"usage": {"unavailable": true, "windows": windows()}})), Said::None);
        assert_eq!(said(json!({"usage": {"on_demand": true}})), Said::None);
        assert_eq!(said(json!({"usage": {"windows": []}})), Said::None);
        assert_eq!(
            said(json!({"usage": {"windows": [{"label": "Week", "used_percent": null}]}})),
            Said::None
        );
        assert!(read(&json!({"detail": "Not Found"}), now()).is_none());
        let answer =
            json!({"providers": [row(json!({"authenticated": false, "usage": {"windows": windows()}}))]});
        assert!(read(&answer, now()).unwrap().is_empty());
    }

    #[test]
    fn what_has_reset_is_gone() {
        let usage = usage(json!({"usage": {"windows": windows()}}));
        let texts = |time: &str| says(&usage, OPUS, at(time)).map(|[_, short, _]| short);
        assert_eq!(texts("03T12:39:59").unwrap(), "Session 47% | Week 17% read 2h ago");
        assert_eq!(texts("03T12:40:00").unwrap(), "Week 17% read 2h ago");
        assert_eq!(texts("03T16:00:00"), None, "too old");
        assert_eq!(texts("06T09:00:00"), None);
    }

    #[test]
    fn no_number_turns_into_nothing_or_all() {
        let used = |percent: f64| {
            let limit =
                Limit { name: "Week".into(), percent: Some(percent), resets: None, is_for_some: false };
            (limit.used(), limit.percent())
        };
        let is = |percent: f64, text: &str, number: u8| assert_eq!(used(percent), (text.into(), number));
        is(0., "0%", 0);
        is(0.4, "<1%", 0);
        is(16.6, "17%", 17);
        is(99.7, "99%", 99);
        is(100., "100%", 100);
        is(104., "100%", 100);
        // What is shown decides about the color.
        is(74.6, "75%", HIGH);
    }

    #[test]
    fn a_limit_for_some_models_shows_only_with_them() {
        let more = json!([
            window("Current week", 17., None, "account"),
            window("Opus week", 62., None, "model"),
            window("Sonnet week", 8., None, "model"),
            window("Fable week", 90., None, "model"),
        ]);
        let usage = usage(json!({"usage": {"windows": more}}));
        assert_eq!(whole(&usage, OPUS), "Week 17% | Opus week 62%");
        assert_eq!(whole(&usage, "claude-sonnet-5-6"), "Week 17% | Sonnet week 8%");
        assert_eq!(whole(&usage, "claude-haiku-5-5"), "Week 17%");
        // It isn't in the list yet.
        assert_eq!(whole(&usage, "claude-fable-5-2"), "Week 17% | Fable week 90%");
    }

    #[test]
    fn knows_a_family_by_its_words() {
        let models = [OPUS, "claude-fable-5-2", "claude-fable-4"].map(str::to_owned);
        let is_for = |limit: &str, model: &str| is_for(limit, model, &models);
        assert!(
            is_for("FABLE", "claude-fable-4") && is_for("Claude Fable week", "anthropic/claude-fable-5.2")
        );
        assert!(!is_for("Claude Fable week", OPUS), "all of them are from Claude");
        assert!(is_for("Fable 5 week", "claude-fable-5-2"));
        assert!(!is_for("Fable 5 week", "claude-fable-4") && !is_for("Fable 5 week", OPUS));
        assert!(!is_for("Large models (monthly)", OPUS) && !is_for("Claude week", OPUS) && !is_for("", OPUS));
    }

    fn account(label: &str, state: &str, used: Option<f64>) -> Value {
        let windows: Vec<_> =
            used.into_iter().map(|used| window("Weekly", used, Some("06T09:00:00"), "account")).collect();
        json!({"id": "fp:1", "label": label, "state": state, "windows": windows})
    }

    #[test]
    fn several_accounts_have_no_average() {
        let says = |accounts: Value| whole(&usage(json!({"usage": {"accounts": accounts}})), OPUS);
        let two = [account("a", "ready", Some(90.)), account("", "ready", Some(20.))];
        assert_eq!(says(json!(two)), "Weekly 20% until Friday 1 of 2 accounts");
        let limited = [account("a", "limited", Some(10.)), account("b", "ready", Some(80.))];
        assert_eq!(says(json!(limited)), "Weekly 80% until Friday 1 of 2 accounts", "the other one rests");
        let unknown = [
            account("a", "unknown", None),
            account("b", "limited", Some(100.)),
            account("c", "unavailable", None),
        ];
        assert_eq!(says(json!(unknown)), "Weekly 100% back Friday 1 of 3 accounts");
        assert_eq!(says(json!([account("a", "ready", Some(5.))])), "Weekly 5% until Friday");

        let nothing = json!([account("a", "unknown", None), account("b", "unavailable", None)]);
        assert_eq!(provider(&row(json!({"usage": {"accounts": nothing}})), now()), Said::NotYet);
        let names = accounts(&json!(two)).into_iter().map(|it| it.name).collect::<Vec<_>>();
        assert_eq!(names, ["a", "Account 2"]);
    }

    #[test]
    fn an_old_number_says_so_and_is_dropped() {
        let last = json!({"windows": windows(), "as_of": "2026-02-03T07:30:00+00:00",
            "expires_at": "2026-02-03T13:30:00+00:00", "reason": "throttled",
            "retry_at": "2026-02-03T10:02:00+00:00"});
        let usage = usage(json!({"usage": {"windows": [], "last_known": last}}));
        let least = |time: &str| says(&usage, OPUS, at(time)).map(|[.., least]| least);
        assert_eq!(least("03T10:00:00").unwrap(), "Session 47% read 2h ago");
        assert_eq!(least("03T13:29:00").unwrap(), "Week 17% read 5h ago");
        assert_eq!(least("03T13:30:00"), None);

        let two = [account("a", "ready", Some(20.)), account("b", "ready", Some(20.))];
        let mut usage = self::usage(json!({"usage": {"accounts": two}}));
        usage.read_at = at("03T08:00:00");
        assert_eq!(drawn(&usage, 99.), "Weekly ### 20% until Friday 1 of 2 accounts, read 2h ago");
        assert_eq!(drawn(&usage, 31.), "Weekly 20% 1 of 2, read 2h ago");
    }

    #[test]
    fn reads_the_plans_of_nous() {
        let resets = at("04T00:00:00").as_millisecond();
        let gauge = |label: &str, left: f64, scope: &str| json!({"label": label, "left_fraction": left, "resets_at_ms": resets, "scope": scope, "title": "Other"});
        let gauges = [
            gauge("day", 0.01, "all"),
            gauge("week", 0.75, "all"),
            gauge("x", 0.5, "all"),
            gauge("top_tier", 0.4, "top_tier"),
        ];
        let mut plan = json!({"plan_usage": {"kind": "usage_window", "gauges": gauges, "paused_reason": null},
            "usage_free_models": ["free-one"]});
        let read = usage(plan.clone());
        assert_eq!(says(&read, OPUS, now()).unwrap()[1], "Today 99% | This week 25% | Other 50%");
        assert_eq!(whole(&read, "free-one"), "", "it uses nothing of the plan");
        plan["plan_usage"]["paused_reason"] = "payment".into();
        assert_eq!(provider(&row(plan), now()), Said::None);
    }

    fn profile(asked_ago: Option<i64>, is_known: bool, misses: u8) -> Profile {
        let asked_at = asked_ago.map(|it| Timestamp::from_second(now().as_second() - it).unwrap());
        let mut profile = Profile { asked_at, ..Profile::default() };
        if is_known {
            let more = json!({"slug": "a", "usage": {"windows": windows()}});
            profile.usages.insert("a".into(), usage(more));
        }
        profile.misses.insert("a".into(), misses);
        profile
    }

    #[test]
    fn asks_no_more_often_than_it_helps() {
        let pause = |profile: &Profile, why| profile.pause(&"a".into(), why, now());
        let first = profile(None, false, 0);
        assert_eq!(
            [Why::Chosen, Why::Turn, Why::Time].map(|why| pause(&first, why)),
            [Some(0), Some(0), None]
        );
        let soon = profile(Some(25), true, 0);
        assert_eq!([Why::Chosen, Why::Turn, Why::Time].map(|why| pause(&soon, why)), [None, Some(100), None]);
        let later = profile(Some(200), true, 0);
        assert_eq!(
            [Why::Chosen, Why::Turn, Why::Time].map(|why| pause(&later, why)),
            [Some(0), Some(0), None]
        );
        assert_eq!(pause(&profile(Some(300), true, 0), Why::Time), Some(0));
        // It has no limits, so only a choice asks again.
        let none = profile(Some(900), false, MOST_MISSES);
        assert_eq!([Why::Chosen, Why::Turn, Why::Time].map(|why| pause(&none, why)), [Some(0), None, None]);
        assert_eq!(pause(&profile(Some(-50), true, 0), Why::Turn), Some(0), "the clock was set back");
        let busy = Profile { asking: Some(Task::ready(())), ..profile(None, false, 0) };
        assert_eq!(pause(&busy, Why::Chosen), None);
    }

    #[test]
    fn the_page_asks_for_all_providers_together() {
        let whys = [Why::Opened, Why::Time, Why::Refreshed];
        let pauses = |profile: &Profile| whys.map(|why| profile.pause(&ANY, why, now()).is_some());
        assert_eq!(pauses(&profile(None, false, 0)), [true, false, true]);
        assert_eq!(pauses(&profile(Some(25), true, 0)), [false; 3], "nothing new is there yet");
        assert_eq!(pauses(&profile(Some(200), true, 0)), [true, false, true]);
        assert_eq!(pauses(&profile(Some(300), true, 0)), [true; 3]);
        // It never had any, so only the user has it asked again.
        let mut none = profile(Some(900), false, 0);
        none.misses.insert(ANY, MOST_MISSES);
        assert_eq!(pauses(&none), [false, false, true]);
        let answer = json!({"providers": [row(json!({"usage": {"windows": windows()}}))]});
        assert!(none.take(read(&answer, now()).unwrap(), true));
        assert!(!none.misses.contains_key(&ANY));
    }

    #[test]
    fn knows_the_same_account_again() {
        let one = usage(json!({"usage": {"windows": windows()}}));
        assert!(one.is_same_plan(&one));
        let with = |used: f64| {
            let week = window("Current week", used, Some("06T09:00:00"), "account");
            usage(json!({"usage": {"windows": [windows()[0], week]}}))
        };
        assert!(one.is_same_plan(&with(17.2)), "it reads the same");
        assert!(!one.is_same_plan(&with(18.)));
        let two = |name: &str| {
            usage(
                json!({"usage": {"accounts": [account(name, "ready", Some(1.)), account("b", "ready", None)]}}),
            )
        };
        assert!(two("a").is_same_plan(&two("a")) && !two("a").is_same_plan(&two("c")));
        let (mut old, mut failed) = (one.clone(), one.clone());
        old.read_at = at("03T09:00:00");
        failed.has_failed = true;
        assert!(one.is_newer(&old) && old.is_newer(&failed) && !failed.is_newer(&one));
    }

    #[test]
    fn a_number_stays_until_hermes_has_the_next_one() {
        let mut profile = profile(None, true, 2);
        let answer = |more: Value| {
            let mut row = row(more);
            row["slug"] = "a".into();
            read(&json!({"providers": [row]}), now()).unwrap()
        };
        assert!(!profile.take(answer(json!({"usage_pending": true})), false));
        assert!(!profile.take(answer(json!({"usage": {"windows": windows()}})), true), "it is the same");
        assert!(profile.misses.is_empty());
        assert!(profile.take(answer(json!({"usage": {"unavailable": true}})), false), "that is sure");
        assert!(profile.usages.is_empty());
        assert!(profile.take(answer(json!({"usage": {"windows": windows()}})), false));
        assert!(profile.take(answer(json!({})), true) && profile.usages.is_empty());
    }

    /// What a profile knows after an answer of a provider at this time.
    fn hear(profile: &mut Profile, slug: &str, time: &str, more: Value) -> Usage {
        let mut row = row(more);
        row["slug"] = slug.into();
        profile.take(read(&json!({"providers": [row]}), at(time)).unwrap(), true);
        profile.usages[slug].clone()
    }

    const FIRST: &str = "03T12:40:00";
    const NEXT: &str = "03T17:40:00";

    /// The last of these readings of a session: when it was, how much is used, and when it resets.
    fn session(readings: &[(&str, f64, &str)]) -> String {
        let mut profile = Profile::default();
        let hear = |(time, used, resets): &(&str, f64, &str)| {
            let windows = [window("Current session", *used, Some(resets), "account")];
            hear(&mut profile, "anthropic", time, json!({"usage": {"windows": windows}})).limits[0].used()
        };
        readings.iter().map(hear).last().unwrap()
    }

    #[test]
    fn a_hundred_of_anthropic_needs_a_reason() {
        let (ten, later) = ("03T10:00:00", "03T10:05:00");
        assert_eq!(session(&[(ten, 100., FIRST)]), "Not known", "right after the start");
        assert_eq!(session(&[(ten, 100., FIRST), (later, 100., FIRST)]), "Not known");
        assert_eq!(session(&[(ten, 100., FIRST), (later, 2., FIRST)]), "2%");
        assert_eq!(session(&[(ten, 50., FIRST), (later, 100., FIRST)]), "Not known");
        assert_eq!(session(&[(ten, 89., FIRST), (later, 100., FIRST)]), "Not known");
        assert_eq!(session(&[(ten, 90., FIRST), (later, 100., "03T12:40:01")]), "100%");
        let again = [(ten, 95., FIRST), (later, 100., FIRST), ("03T10:10:00", 100., FIRST)];
        assert_eq!(session(&again), "100%", "it stays when it is read again");
        assert_eq!(session(&[(ten, 0., FIRST), (later, 100., FIRST)]), "1%");
        assert_eq!(session(&[(ten, 0., FIRST), (later, 100., FIRST), ("03T10:10:00", 100., FIRST)]), "1%");
        assert_eq!(session(&[(ten, 99., FIRST)]), "99%");
    }

    #[test]
    fn little_proves_a_hundred_wrong_only_for_a_while() {
        let none = ("03T08:00:00", 0., FIRST);
        let (first, again) = (("03T11:00:00", 100., FIRST), ("03T11:05:00", 100., FIRST));
        assert_eq!(session(&[none, first]), "Not known");
        assert_eq!(session(&[none, first, again]), "Not known");

        let times: Vec<String> =
            (1..=12).map(|it| format!("03T{}:{:02}:00", 10 + it / 12, it * 5 % 60)).collect();
        let mut readings = vec![("03T10:00:00", 0., FIRST)];
        readings.extend(times.iter().map(|time| (time.as_str(), 100., FIRST)));
        assert_eq!(session(&readings), "1%");
    }

    #[test]
    fn a_new_window_begins_with_little() {
        let (before, after) = ("03T12:38:00", "03T12:43:00");
        assert_eq!(session(&[(before, 95., FIRST), (after, 100., NEXT)]), "1%");
        assert_eq!(session(&[(before, 100., FIRST), (after, 100., NEXT)]), "1%", "not known before");
        assert_eq!(
            session(&[(before, 95., FIRST), ("03T15:00:00", 100., NEXT)]),
            "Not known",
            "nobody looked"
        );
        assert_eq!(
            session(&[("03T10:00:00", 95., FIRST), ("03T10:05:00", 100., NEXT)]),
            "Not known",
            "another account"
        );
    }

    #[test]
    fn a_real_hundred_stays_while_hermes_knows_nothing() {
        let mut profile = Profile::default();
        let used =
            |used: f64| json!({"usage": {"windows": [window("Week", used, Some("06T09:00:00"), "account")]}});
        hear(&mut profile, "anthropic", "03T10:00:00", used(95.));
        assert_eq!(hear(&mut profile, "anthropic", "03T10:05:00", used(100.)).limits[0].used(), "100%");
        let row = row(json!({"usage_pending": true}));
        profile.take(read(&json!({"providers": [row]}), at("03T10:10:00")).unwrap(), true);
        assert!(profile.usages.is_empty());
        assert_eq!(hear(&mut profile, "anthropic", "03T10:15:00", used(100.)).limits[0].used(), "100%");
        assert_eq!(hear(&mut profile, "other", "03T10:15:00", used(100.)).limits[0].used(), "100%");
    }

    #[test]
    fn what_is_not_known_is_never_the_fullest() {
        let windows = [
            window("Current session", 100., Some(FIRST), "account"),
            window("Current week", 17., Some("06T09:00:00"), "account"),
        ];
        let more = json!({"usage": {"windows": windows}});
        let usage = hear(&mut Profile::default(), "anthropic", "03T10:00:00", more);
        assert_eq!(whole(&usage, OPUS), "Week 17% until Friday");
        assert_eq!(usage.limits[0].percent(), 0, "so it has no color");
        // Another profile with the same account knows it.
        let mut known = usage.clone();
        known.limits[0].percent = Some(1.);
        assert!(usage.is_same_plan(&known) && known.is_newer(&usage) && !usage.is_newer(&known));
    }

    #[test]
    fn limited_counts_only_if_the_hundred_is_not_the_reason() {
        let limited = |resets: &str| {
            let mut full = account("a", "limited", Some(100.));
            full["resets_at"] = format!("2026-02-{resets}+00:00").into();
            full
        };
        let hear = |first: Value| {
            let more = json!({"usage": {"accounts": [first, account("b", "ready", Some(80.))]}});
            hear(&mut Profile::default(), "anthropic", "03T10:00:00", more).accounts[0].clone()
        };
        let real = hear(limited("07T09:00:00"));
        assert_eq!((real.limits[0].used(), real.state), ("100%".into(), State::AtLimit));
        let unsure = hear(limited("06T09:00:00"));
        assert_eq!((unsure.limits[0].used(), unsure.state), ("Not known".into(), State::Unknown));
        let alone = json!({"usage": {"accounts": [limited("07T09:00:00")]}});
        let alone = self::hear(&mut Profile::default(), "anthropic", "03T10:00:00", alone);
        assert_eq!(alone.limits[0].used(), "100%");
    }

    #[test]
    fn each_profile_of_each_machine_has_its_own_numbers() {
        let mut limits = Limits { profiles: HashMap::new(), _clock: Task::ready(()) };
        let keys = [("home", "work"), ("home", "personal"), ("server", "personal")];
        let key =
            |(machine, profile): (&'static str, &'static str)| -> Key { (machine.into(), profile.into()) };
        for (index, it) in keys.into_iter().enumerate() {
            let windows = [window("Week", 10. + index as f64, None, "account")];
            let answer = json!({"providers": [row(json!({"usage": {"windows": windows}}))]});
            let profile = limits.profiles.entry(key(it)).or_default();
            profile.take(read(&answer, now()).unwrap(), true);
        }
        let used = |it| limits.usage(&key(it), &"anthropic".into()).map(|it| it.limits[0].used());
        assert_eq!(keys.map(used), ["10%", "11%", "12%"].map(|it| Some(it.to_owned())));
        assert_eq!(used(("server", "work")), None);
    }
}
