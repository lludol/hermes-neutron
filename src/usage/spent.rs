//! What the user really pays at OpenRouter, which is paid for each use. Hermes only estimates a price, which can differ a
//! lot, but its command `usage` asks OpenRouter itself.
//!
//! The command starts a program on the machine. So it runs only while the page is in view, for one profile of a machine
//! after the other. What it says is for a whole key, and several profiles can have the same one.

use super::{
    Machine, Usage,
    page::{detail, small, titled, warning},
    plans::line,
    sums::Use,
    words::money,
};
use crate::{
    ago,
    gateway::{self, Gateway},
    ids::ProfileId,
    limits::{Key, Limits},
    settings::card,
    theme::{NUMBER_HEIGHT, Theme, main_number, placeholder, title_tooltip},
};
use anyhow::Result;
use gpui::{App, Context, Div, SharedString, Stateful, Task, div, prelude::*, rems};
use jiff::Timestamp;
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    sync::Arc,
    time::{Duration, Instant},
};

/// What Hermes calls the provider.
pub const OPENROUTER: &str = "openrouter";

/// A profile isn't asked about again before, unless the user wants it.
const PAUSE: Duration = Duration::from_secs(5 * 60);

/// How many seconds Hermes gives the program. It has to start, and then asks OpenRouter twice for 10 at most.
const PATIENCE: u64 = 45;

/// A number that is older says how old it is.
const FRESH: i64 = 15 * 60;

const ABOUT: &str = "What was spent at OpenRouter is what it counted for the key, also outside of Hermes and for deleted \
    chats. It goes by the calendar month of OpenRouter, whatever time is chosen here.";
const TITLE: &str = "Spent at OpenRouter";
const REAL: &str = "Real money, by the month of OpenRouter";
const SHARED: &str = "Several keys can share the same credits.";

/// How much a key may spend, in cents.
#[derive(Clone, Debug, PartialEq)]
struct Allowance {
    left: u64,
    all: u64,
    /// Such as “monthly”.
    resets: Option<&'static str>,
}

impl Allowance {
    fn left(&self) -> String {
        format!("{} of {} left", money(self.left), money(self.all))
    }
}

/// What OpenRouter says about a key, in cents. What isn't known is missing, and never 0.
#[derive(Clone, Debug, PartialEq)]
pub struct Spent {
    /// They belong to the account, and not to the key.
    credits: Option<u64>,
    /// Since the key was made.
    total: Option<u64>,
    month: Option<u64>,
    week: Option<u64>,
    today: Option<u64>,
    allowance: Option<Allowance>,
    read_at: Timestamp,
}

/// Why nothing is known.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Missing {
    /// Hermes doesn't have the command.
    TooOld,
    /// It has no key, or OpenRouter or Hermes didn't answer.
    Failed,
}

impl Missing {
    fn text(self) -> &'static str {
        match self {
            Self::TooOld => "This Hermes is too old to ask OpenRouter.",
            Self::Failed => "Hermes could not ask OpenRouter.",
        }
    }
}

/// Why the place of the first key has no numbers.
#[derive(Clone, Copy)]
enum Nothing {
    /// They can still come, so nothing says that they don't.
    Coming,
    /// They came after the page was drawn, and wait for a click.
    Waiting,
    Failed(Option<Missing>),
}

impl Nothing {
    /// The words in place of the sum, if it has any, below it, and in place of each amount.
    fn words(self) -> (Option<&'static str>, &'static str, &'static str) {
        match self {
            Self::Coming => (None, "", "…"),
            Self::Waiting => (Some("Not shown yet"), "“Show spending” at the top shows it.", "…"),
            Self::Failed(why) => {
                let why = why.map_or("No connected profile uses OpenRouter.", Missing::text);
                (Some("Not known"), why, "–")
            }
        }
    }
}

/// Whose spending is missing, by machine, which is only named if there are several.
fn missing_note(why: Missing, users: &[(Option<&str>, Vec<&str>)]) -> String {
    let users = users.iter().map(|(machine, profiles)| {
        let on = machine.map(|it| format!(" on {it}")).unwrap_or_default();
        format!("{}{on}", profiles.join(", "))
    });
    format!("Missing: {}. {}", users.collect::<Vec<_>>().join("; "), why.text())
}

/// The question about a profile. Its name is the only part that changes, so it has to be one that Hermes can have
/// (`PROFILE_ID_RE`). With another one, Hermes would run something else, or take another profile.
fn question(profile: &ProfileId) -> Option<Value> {
    let is_plain = |letter: char| letter.is_ascii_lowercase() || letter.is_ascii_digit();
    let is_name = profile.starts_with(is_plain)
        && profile.len() <= 64
        && profile.chars().all(|letter| is_plain(letter) || matches!(letter, '-' | '_'));
    // `cli.exec` takes no notice of a `profile` beside `argv`.
    let argv = ["-p", profile, "usage", "--provider", OPENROUTER, "--json"];
    is_name.then(|| json!({"argv": argv, "timeout": PATIENCE}))
}

/// Reads “$1.64” to cents.
fn cents(text: &str) -> Option<u64> {
    let (whole, cents) = text.strip_prefix('$')?.split_once('.')?;
    let is_number = |text: &str| !text.is_empty() && text.bytes().all(|it| it.is_ascii_digit());
    if !is_number(whole) || !is_number(cents) || cents.len() != 2 {
        return None;
    }
    whole.parse::<u64>().ok()?.checked_mul(100)?.checked_add(cents.parse().ok()?)
}

/// Finds the document in the output of a program of Hermes, which has its warnings too.
pub fn document(output: &str, is_it: impl Fn(&Value) -> bool) -> Option<Value> {
    output.match_indices('{').find_map(|(start, _)| {
        let mut values = serde_json::Deserializer::from_str(&output[start..]).into_iter::<Value>();
        let value = values.next()?.ok()?;
        is_it(&value).then_some(value)
    })
}

/// Reads “$98.36 of $100.00 remaining • resets monthly”.
fn allowance(text: &str) -> Option<Allowance> {
    let mut parts = text.split(" • ");
    let (left, all) = parts.next()?.strip_suffix(" remaining")?.split_once(" of ")?;
    let resets = parts.next().and_then(|it| it.strip_prefix("resets "));
    let resets = resets.and_then(|it| ["daily", "weekly", "monthly"].into_iter().find(|known| *known == it));
    Some(Allowance { left: cents(left)?, all: cents(all)?, resets })
}

impl Spent {
    /// Reads the texts of `_fetch_openrouter_account_usage` in `agent/account_usage.py` of Hermes.
    fn parse(document: &Value, now: Timestamp) -> Option<Self> {
        if !document["unavailable_reason"].is_null() {
            return None;
        }
        let details: Vec<_> = document["details"].as_array()?.iter().filter_map(Value::as_str).collect();
        let detail = |label: &str| details.iter().find_map(|it| it.strip_prefix(label));
        let mut parts = detail("API key usage: ").into_iter().flat_map(|it| it.split(" • "));
        let total = parts.next().and_then(|it| cents(it.strip_suffix(" total")?));
        let [mut today, mut week, mut month] = [None; 3];
        let mut is_clear = total.is_some();
        for part in parts {
            let (amount, when) = part.split_once(' ').unwrap_or_default();
            let place = match when {
                "today" => &mut today,
                "this week" => &mut week,
                "this month" => &mut month,
                _ => {
                    is_clear = false;
                    continue;
                }
            };
            *place = cents(amount);
            is_clear &= place.is_some();
        }
        if total.is_none() {
            [today, week, month] = [None; 3];
        } else if is_clear {
            // Hermes leaves out what is 0. But what was spent today is in the week and the month too.
            let is_plausible = today.is_none_or(|today| today == 0);
            today = today.or(Some(0));
            week = week.or(is_plausible.then_some(0));
            month = month.or(is_plausible.then_some(0));
        }
        let windows = document["windows"].as_array().into_iter().flatten();
        let mut quotas = windows.filter(|it| it["label"] == "API key quota");
        let allowance = quotas.next().and_then(|it| allowance(it["detail"].as_str()?));
        let credits = detail("Credits balance: ").and_then(cents);
        let spent = Self { credits, total, month, week, today, allowance, read_at: now };
        (credits.is_some() || total.is_some()).then_some(spent)
    }

    /// The answer has no name for the key. So equal numbers count as the same one, and nothing is ever added up.
    fn is_same_key(&self, other: &Self) -> bool {
        let numbers = |it: &Self| (it.credits, it.total, it.month, it.allowance.clone());
        numbers(self) == numbers(other)
    }

    fn age(&self, now: Timestamp) -> Option<String> {
        let (then, now) = (self.read_at.as_second(), now.as_second());
        (now - then > FRESH).then(|| format!("Read {} ago", ago::ago(then as f64, now as f64)))
    }
}

fn read(answer: Result<Value>, now: Timestamp) -> Result<Spent, Missing> {
    let answer = answer.map_err(|error| match gateway::is_unknown(&error) {
        true => Missing::TooOld,
        false => Missing::Failed,
    })?;
    match answer["code"].as_i64() {
        Some(0) => {}
        // The program doesn't know the command or one of its options.
        Some(2) => return Err(Missing::TooOld),
        _ => return Err(Missing::Failed),
    }
    let is_it = |it: &Value| it["provider"] == OPENROUTER && it["details"].is_array();
    let document = answer["output"].as_str().and_then(|output| document(output, is_it));
    let document = document.ok_or(Missing::Failed)?;
    Spent::parse(&document, now).ok_or(Missing::Failed)
}

/// Why somebody wants to know.
#[derive(Clone, Copy, PartialEq)]
pub enum Why {
    /// The user came to the page.
    Opened,
    /// More is known about who has OpenRouter.
    Heard,
    Refreshed,
}

#[derive(Default)]
struct Asked {
    at: Option<Instant>,
    is_due: bool,
    answer: Option<Result<Spent, Missing>>,
    /// It came while the numbers of before still stand.
    next: Option<Result<Spent, Missing>>,
}

/// The questions to one machine, of which only one runs at a time.
#[derive(Default)]
pub struct Bills {
    profiles: HashMap<ProfileId, Asked>,
    /// It goes on when the page is closed, but only until the program that runs has ended.
    asking: Option<Task<()>>,
    /// New answers wait for the last one. Profiles with the same key would have other numbers until all are read.
    is_holding: bool,
}

impl Bills {
    fn want(&mut self, profile: &ProfileId, why: Why, now: Instant) {
        let asked = self.profiles.entry(profile.clone()).or_default();
        asked.is_due |= match (why, asked.at) {
            (Why::Refreshed, _) | (_, None) => true,
            (Why::Opened, Some(at)) => now.duration_since(at) >= PAUSE,
            (Why::Heard, Some(_)) => false,
        };
    }

    fn begin(&mut self) {
        self.is_holding = self.profiles.values().any(|it| matches!(it.answer, Some(Ok(_))));
    }

    /// The profile to ask about now.
    fn next<'a>(
        &mut self,
        mut profiles: impl Iterator<Item = &'a ProfileId>,
        now: Instant,
    ) -> Option<ProfileId> {
        let next = profiles.find(|it| self.profiles.get(*it).is_some_and(|asked| asked.is_due))?;
        let asked = self.profiles.get_mut(next)?;
        (asked.is_due, asked.at) = (false, Some(now));
        Some(next.clone())
    }

    fn take(&mut self, profile: &ProfileId, answer: Result<Spent, Missing>) {
        if answer == Err(Missing::TooOld) {
            // It is for the others too.
            self.profiles.values_mut().for_each(|it| it.is_due = false);
        }
        let Some(asked) = self.profiles.get_mut(profile) else { return };
        match self.is_holding {
            true => asked.next = Some(answer),
            false => asked.answer = Some(answer),
        }
    }

    fn end(&mut self) {
        self.asking = None;
        for asked in self.profiles.values_mut() {
            asked.is_due = false;
            asked.answer = asked.next.take().or(asked.answer.take());
        }
    }

    fn answer(&self, profile: &ProfileId) -> Option<&Result<Spent, Missing>> {
        self.profiles.get(profile)?.answer.as_ref()
    }
}

/// A key, and the profiles that use it.
#[derive(Clone, Debug, PartialEq)]
pub struct Bill {
    spent: Spent,
    users: Vec<Key>,
}

fn by_key(readings: impl Iterator<Item = (Key, Spent)>) -> Vec<Bill> {
    let mut bills: Vec<Bill> = Vec::new();
    for (user, spent) in readings {
        match bills.iter_mut().find(|bill| bill.spent.is_same_key(&spent)) {
            Some(bill) => {
                bill.users.push(user);
                if spent.read_at > bill.spent.read_at {
                    bill.spent = spent;
                }
            }
            None => bills.push(Bill { spent, users: vec![user] }),
        }
    }
    bills
}

impl Bill {
    /// What its height comes from.
    fn shape(&self) -> [bool; 5] {
        let spent = &self.spent;
        let amounts = [spent.month, spent.week, spent.today, spent.credits].map(|it| it.is_some());
        let [month, week, today, credits] = amounts;
        [month, week, today, credits, spent.allowance.is_some()]
    }

    /// The amounts beside each other, unless those of the month and the limit are above them.
    fn amounts(&self, index: usize, has_all: bool, theme: Theme) -> Vec<Stateful<Div>> {
        let spent = &self.spent;
        let amount = |label: &'static str, amount: Option<u64>, about: &str| {
            Some(detail(format!("{label}-{index}"), label, money(amount?), Some(about.into()), theme))
        };
        let total = spent.total.map(|total| format!("{} since the key was made", money(total)));
        let month = spent.month.filter(|_| has_all);
        let month = month.map(|it| detail(format!("month-{index}"), "This month", money(it), total, theme));
        let allowance = spent.allowance.as_ref().filter(|_| has_all).map(|it| {
            let label = match it.resets {
                Some(resets) => format!("Limit of the key, {resets}"),
                None => "Limit of the key".into(),
            };
            detail(format!("allowance-{index}"), label, it.left(), None, theme)
        });
        let details = [
            month,
            amount("This week", spent.week, "In the calendar week of OpenRouter"),
            amount("Today", spent.today, "In the day of OpenRouter"),
            amount("Credits left", spent.credits, "In the account at OpenRouter"),
            allowance,
        ];
        details.into_iter().flatten().collect()
    }
}

impl Machine {
    /// The profiles that have OpenRouter: they used it, or are signed in to it.
    fn with_openrouter(&self, limits: &Limits) -> Vec<ProfileId> {
        let has_it = |part: &&super::Part| {
            let models = part.models.iter().flat_map(|it| &it.models);
            models.into_iter().any(|it| it.provider == OPENROUTER && it.used != Use::default())
                || limits.is_signed_in(&self.key(part), OPENROUTER)
        };
        self.parts.iter().filter(has_it).map(|part| part.profile.clone()).collect()
    }

    fn next_bill(&mut self) -> Option<(Arc<Gateway>, ProfileId)> {
        let gateway = self.source.gateway.clone()?;
        Some((gateway, self.bills.next(self.source.profiles.iter(), Instant::now())?))
    }
}

impl Usage {
    /// Asks what was spent at OpenRouter, unless what is known is as good.
    pub(super) fn ask_bills(&mut self, why: Why, cx: &mut Context<Self>) {
        if !self.is_in_view {
            return;
        }
        let limits = Limits::of(cx);
        for machine in self.machines.iter_mut().filter(|it| it.source.gateway.is_some()) {
            for profile in machine.with_openrouter(limits.read(cx)) {
                if question(&profile).is_some() {
                    machine.bills.want(&profile, why, Instant::now());
                }
            }
            if machine.bills.asking.is_none() && machine.bills.profiles.values().any(|it| it.is_due) {
                machine.bills.begin();
                machine.bills.asking = Some(Self::ask_for_bills(machine.source.id.clone(), cx));
            }
        }
    }

    fn ask_for_bills(id: SharedString, cx: &mut Context<Self>) -> Task<()> {
        cx.spawn(async move |this, cx| {
            loop {
                let next = this.update(cx, |this, cx| {
                    let is_in_view = this.is_in_view;
                    let machine = this.machines.iter_mut().find(|it| it.source.id == id)?;
                    let next = is_in_view.then(|| machine.next_bill()).flatten();
                    if next.is_none() {
                        machine.bills.end();
                        this.read_bills(false, cx);
                    }
                    next
                });
                let Ok(Some((gateway, profile))) = next else { return };
                let Some(question) = question(&profile) else { continue };
                // Neither the answer nor an error may get into a log.
                let answer = read(gateway.call("cli.exec", question).await, Timestamp::now());
                let take = |this: &mut Self, cx: &mut Context<Self>| {
                    if let Some(machine) = this.machines.iter_mut().find(|it| it.source.id == id) {
                        machine.bills.take(&profile, answer);
                    }
                    this.read_bills(false, cx);
                };
                if this.update(cx, take).is_err() {
                    return;
                }
            }
        })
    }

    pub(super) fn is_openrouter(&self) -> bool {
        self.provider.as_ref().is_some_and(|it| it == OPENROUTER)
    }

    pub(super) fn is_asking_openrouter(&self) -> bool {
        self.machines.iter().any(|machine| machine.bills.asking.is_some())
    }

    /// Takes over what is known. As the limits, it doesn't move the page unless it `can_move`.
    pub(super) fn read_bills(&mut self, can_move: bool, cx: &mut Context<Self>) {
        let of = |machine: &Machine| {
            let known = machine.parts.iter().filter_map(|part| {
                let spent = machine.bills.answer(&part.profile)?.as_ref().ok()?;
                Some((machine.key(part), spent.clone()))
            });
            known.collect::<Vec<_>>()
        };
        let bills = by_key(self.machines.iter().flat_map(of));
        // With OpenRouter chosen, there is a place for one key from the start.
        let has_place = self.is_openrouter() && bills.len() <= 1 && self.bills.shown.len() <= 1;
        self.bills.take(bills, can_move || has_place, Bill::shape);
        cx.notify();
    }

    /// The card beside the limits of the plans, if anything is known.
    pub(super) fn spent(&self, theme: Theme) -> Option<Div> {
        let now = Timestamp::now();
        let bills = self.bills.shown.iter().enumerate().map(|(index, bill)| {
            let users = self.users(&bill.users).unwrap_or_else(|| "All profiles".into());
            let title = line(format!("bill-{index}").into(), users.into(), None, bill.spent.age(now), theme);
            let amounts =
                div().flex().flex_wrap().gap_x_5().gap_y_2().children(bill.amounts(index, true, theme));
            div().flex().flex_col().gap_1().child(title).child(amounts)
        });
        let bills: Vec<_> = bills.collect();
        let page = card(theme).flex().flex_col().gap_3().child(titled(TITLE, REAL, theme));
        (!bills.is_empty()).then(|| page.children(bills))
    }

    pub(super) fn about_bills(&self) -> Option<String> {
        let about = match self.bills.shown.len() {
            2.. => format!("{ABOUT} {SHARED}"),
            _ => ABOUT.into(),
        };
        let has_any = self.is_openrouter() || self.provider.is_none() && !self.bills.shown.is_empty();
        has_any.then_some(about)
    }

    /// The first numbers of the page if OpenRouter is chosen. One key has the same height from the start.
    pub(super) fn spent_first(&self, theme: Theme, cx: &mut App) -> Div {
        let now = Timestamp::now();
        // One line, so that nothing moves when it comes.
        let caption = |index: usize, text: String| {
            let about = title_tooltip(text.clone().into());
            small(theme).id(("spent-by", index)).h(rems(1.)).truncate().tooltip(about).child(text)
        };
        let block = |index: usize, value: Div, [text, limit]: [String; 2], amounts: Vec<Stateful<Div>>| {
            let value = div().h(NUMBER_HEIGHT).flex().items_center().child(value);
            let first = div().flex().flex_col().gap_1().flex_grow(2.).flex_basis(rems(16.)).min_w_0();
            // The limit of the key is never cut off.
            let limit = small(theme).min_h(rems(1.)).child(limit);
            let first = first.child(caption(index, text)).child(value).child(limit);
            // They share the space with the sum, as the numbers of the estimate do.
            let amounts = amounts.into_iter().map(|it| it.flex_grow(1.).flex_basis(rems(6.)));
            let amounts = amounts.map(|it| it.gap_1().line_height(NUMBER_HEIGHT).text_xl());
            let page = card(theme).id(("spent", index)).flex().flex_wrap().gap_x_5().gap_y_3();
            page.child(first).children(amounts)
        };
        let bills = self.bills.shown.iter().enumerate().map(|(index, bill)| {
            let month = bill.spent.month.map_or("Not known".into(), money);
            let about = [Some("Spent this month".into()), self.users(&bill.users), bill.spent.age(now)];
            let about = about.into_iter().flatten().collect::<Vec<_>>().join(" · ");
            let limit = bill.spent.allowance.as_ref().map(|it| {
                let resets = it.resets.map(|resets| format!(", resets {resets}")).unwrap_or_default();
                format!("Limit of the key: {}{resets}", it.left())
            });
            let texts = [about, limit.unwrap_or_default()];
            block(index, main_number(month), texts, bill.amounts(index, false, theme))
        });
        let bills: Vec<_> = bills.collect();
        let is_coming = self.is_bill_coming(cx);
        let nothing = bills.is_empty().then(|| {
            let why = match (is_coming, &self.bills.waiting) {
                (true, _) => Nothing::Coming,
                (false, Some(_)) => Nothing::Waiting,
                (false, None) => Nothing::Failed(self.missing_bills().first().map(|(why, _)| *why)),
            };
            let (value, text, amount) = why.words();
            let value = match value {
                Some(value) => div().text_xl().child(value),
                None => placeholder(5., theme).h(rems(1.25)),
            };
            let labels = ["This week", "Today", "Credits left"];
            let labels = labels.map(|label| detail(label, label, amount.into(), None, theme));
            block(0, value, ["Spent this month".into(), text.into()], labels.into())
        });
        let notes = (!is_coming).then(|| self.bill_notes()).into_iter().flatten();
        let notes = notes.map(|text| warning(text, theme));
        let page = div().flex().flex_col().gap_3().child(titled(TITLE, REAL, theme));
        page.children(bills).children(nothing).children(notes)
    }

    /// Whether numbers can still come: a question runs, or it isn't known yet who has OpenRouter.
    fn is_bill_coming(&self, cx: &mut App) -> bool {
        if self.is_asking_openrouter() || self.is_loading() {
            return true;
        }
        let limits = Limits::of(cx);
        let is_reading = |machine: &Machine| {
            machine.parts.iter().any(|part| limits.read(cx).is_reading(&machine.key(part)))
        };
        self.missing_bills().is_empty() && self.machines.iter().any(is_reading)
    }

    /// The profiles that nothing is known about, by the reason.
    fn missing_bills(&self) -> Vec<(Missing, Vec<Key>)> {
        let mut missing: Vec<(Missing, Vec<Key>)> = Vec::new();
        for machine in &self.machines {
            for part in &machine.parts {
                let Some(Err(why)) = machine.bills.answer(&part.profile) else { continue };
                match missing.iter_mut().find(|(it, _)| it == why) {
                    Some((_, users)) => users.push(machine.key(part)),
                    None => missing.push((*why, vec![machine.key(part)])),
                }
            }
        }
        missing
    }

    /// Whose numbers are missing beside those that are there.
    fn bill_notes(&self) -> Vec<String> {
        if self.bills.shown.is_empty() {
            return Vec::new();
        }
        let has_machines = self.machines.len() > 1;
        let note = |(why, users): (Missing, Vec<Key>)| {
            let mut by_machine = Vec::new();
            for machine in &self.machines {
                let users = users.iter().filter(|(id, _)| *id == machine.source.id);
                let users: Vec<_> = users.map(|(_, profile)| profile.as_ref()).collect();
                if !users.is_empty() {
                    by_machine.push((has_machines.then_some(machine.source.name.as_ref()), users));
                }
            }
            missing_note(why, &by_machine)
        };
        self.missing_bills().into_iter().map(note).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gateway::Refusal;

    const USAGE: &str = "API key usage: $1.64 total • $0.10 today • $0.77 this week • $1.64 this month";

    fn now() -> Timestamp {
        "2026-12-25T20:43:33Z".parse().unwrap()
    }

    fn answer(usage: &str) -> Value {
        json!({"provider": "openrouter", "source": "credits_api", "title": "Account limits", "plan": null,
            "fetched_at": "2026-12-25T20:43:32.561751+00:00",
            "windows": [{"label": "API key quota", "used_percent": 1.6427267680000028, "resets_at": null,
                "detail": "$98.36 of $100.00 remaining • resets monthly"}],
            "details": ["Credits balance: $8.23", usage], "unavailable_reason": null})
    }

    fn spent(usage: &str) -> Spent {
        Spent::parse(&answer(usage), now()).unwrap()
    }

    /// Today, the week and the month.
    fn times(usage: &str) -> [Option<u64>; 3] {
        let spent = spent(usage);
        [spent.today, spent.week, spent.month]
    }

    fn said(code: i64, output: &str) -> Result<Value> {
        Ok(json!({"blocked": false, "code": code, "output": output}))
    }

    #[test]
    fn asks_only_for_a_name_that_hermes_can_have() {
        let argv = ["-p", "my-work_2", "usage", "--provider", "openrouter", "--json"];
        assert_eq!(question(&"my-work_2".into()).unwrap()["argv"], json!(argv));
        for name in ["", "-p", "--yolo", "_a", "My work", "Work", "a b", "a;b", "é", "../a", &"a".repeat(65)]
        {
            assert_eq!(question(&name.into()), None, "{name}");
        }
    }

    #[test]
    fn reads_what_was_spent() {
        let expected = Spent {
            credits: Some(823),
            total: Some(164),
            month: Some(164),
            week: Some(77),
            today: Some(10),
            allowance: Some(Allowance { left: 9836, all: 10000, resets: Some("monthly") }),
            read_at: now(),
        };
        assert_eq!(spent(USAGE), expected);
        // Warnings of the program are before and behind it, also with such signs.
        let output = format!("WARN {{x}} {{\"a\": 1}}\n{:#}\nstderr {{", answer(USAGE));
        assert_eq!(read(said(0, &output), now()), Ok(expected));
    }

    #[test]
    fn what_is_left_out_is_nothing_only_if_the_rest_is_clear() {
        assert_eq!(times("API key usage: $1.64 total"), [Some(0); 3]);
        assert_eq!(times("API key usage: $1.64 total • $0.77 this week"), [Some(0), Some(77), Some(0)]);
        // What was spent today was spent this month too, so this isn't the text that the app knows.
        assert_eq!(times("API key usage: $1.64 total • $0.10 today"), [Some(10), None, None]);
        // Hermes has other words.
        assert_eq!(times("API key usage: $1.64 total • $1.64 monthly"), [None; 3]);
        assert_eq!(times("API key usage: $1.64 total • 1,64 this month"), [None; 3]);
        assert_eq!(times("API key usage: $1.64 total • $0.10 today • $2 in May"), [Some(10), None, None]);
        // Without the total, nothing is known.
        for usage in ["API key usage: $1.64 • $0.10 today", "Key usage: $1.64 total", ""] {
            assert_eq!((times(usage), spent(usage).total), ([None; 3], None), "{usage}");
        }
    }

    #[test]
    fn reads_money_strictly() {
        assert_eq!(["$0.00", "$1.64", "$1234.50"].map(cents), [Some(0), Some(164), Some(123_450)]);
        for text in
            ["1.64", "$1", "$1.6", "$1.645", "$1,000.00", "$-1.00", "$+1.00", "$.50", "$", "$1.64 ", ""]
        {
            assert_eq!(cents(text), None, "{text}");
        }
        assert_eq!(cents(&format!("${}.00", u64::MAX)), None);
    }

    #[test]
    fn a_limit_can_have_no_reset() {
        let limit = |resets| Some(Allowance { left: 150, all: 1000, resets });
        assert_eq!(allowance("$1.50 of $10.00 remaining"), limit(None));
        assert_eq!(allowance("$1.50 of $10.00 remaining • resets weekly"), limit(Some("weekly")));
        assert_eq!(allowance("$1.50 of $10.00 remaining • resets in a while"), limit(None));
        assert_eq!(allowance("$1.50 left of $10.00"), None);
    }

    #[test]
    fn knows_why_nothing_is_known() {
        let refused = |code| Refusal { code, message: "No".into(), data: Value::Null }.into();
        assert_eq!(read(Err(refused(-32601)), now()), Err(Missing::TooOld));
        assert_eq!(read(Err(refused(5016)), now()), Err(Missing::Failed));
        assert_eq!(read(said(2, "hermes: error: invalid choice: 'usage'"), now()), Err(Missing::TooOld));
        let without_key =
            "No account usage available for provider 'openrouter': no credential is configured.";
        assert_eq!(read(said(1, without_key), now()), Err(Missing::Failed));
        let blocked = json!({"blocked": true, "hint": "No", "code": -1, "output": ""});
        assert_eq!(read(Ok(blocked), now()), Err(Missing::Failed));
        assert_eq!(read(said(0, "(no output)"), now()), Err(Missing::Failed));
        let mut other = answer(USAGE);
        other["unavailable_reason"] = "throttled".into();
        assert_eq!(read(said(0, &other.to_string()), now()), Err(Missing::Failed));
        let nothing = json!({"provider": "openrouter", "details": ["New words"], "windows": []});
        assert_eq!(read(said(0, &nothing.to_string()), now()), Err(Missing::Failed));
    }

    #[test]
    fn nothing_that_may_still_come_is_said_to_be_missing() {
        assert_eq!(Nothing::Coming.words(), (None, "", "…"));
        assert_eq!(Nothing::Waiting.words().0, Some("Not shown yet"));
        let failed = Nothing::Failed(Some(Missing::Failed)).words();
        assert_eq!(failed, (Some("Not known"), "Hermes could not ask OpenRouter.", "–"));
        assert_eq!(Nothing::Failed(None).words().1, "No connected profile uses OpenRouter.");
    }

    #[test]
    fn names_whose_spending_is_missing() {
        assert_eq!(
            missing_note(Missing::Failed, &[(Some("Home"), vec!["work"])]),
            "Missing: work on Home. Hermes could not ask OpenRouter."
        );
        assert_eq!(
            missing_note(Missing::TooOld, &[(None, vec!["default", "work"])]),
            "Missing: default, work. This Hermes is too old to ask OpenRouter."
        );
    }

    #[test]
    fn a_key_of_several_profiles_is_there_once() {
        let key = |machine: &'static str, profile: &'static str| -> Key { (machine.into(), profile.into()) };
        let other = "API key usage: $0.40 total • $0.40 this month";
        let later = Spent { read_at: Timestamp::MAX, today: Some(11), ..spent(USAGE) };
        let readings = [
            (key("home", "default"), spent(USAGE)),
            (key("home", "work"), spent(other)),
            (key("server", "default"), later.clone()),
        ];
        let bills = by_key(readings.into_iter());
        assert_eq!(bills[0].users, [key("home", "default"), key("server", "default")]);
        assert_eq!((bills.len(), &bills[0].spent), (2, &later), "never added up, and the last one counts");
        assert_eq!(bills[1].spent.credits, bills[0].spent.credits, "two keys of one account");
    }

    #[test]
    fn a_program_runs_only_now_and_then() {
        let (start, profiles) = (Instant::now(), ["a", "b"].map(ProfileId::from));
        let at = |minutes: u64| start + Duration::from_secs(minutes * 60);
        let mut bills = Bills::default();
        let mut asks = |why, minutes| {
            profiles.iter().for_each(|it| bills.want(it, why, at(minutes)));
            bills.begin();
            let mut asked = 0;
            while let Some(profile) = bills.next(profiles.iter(), at(minutes)) {
                bills.take(&profile, Ok(spent(USAGE)));
                asked += 1;
            }
            bills.end();
            asked
        };
        assert_eq!(asks(Why::Heard, 0), 2);
        assert_eq!([asks(Why::Opened, 4), asks(Why::Heard, 60)], [0, 0]);
        assert_eq!(asks(Why::Opened, 5), 2);
        assert_eq!(asks(Why::Refreshed, 6), 2);
    }

    #[test]
    fn new_numbers_wait_for_the_last_profile() {
        let (now, [a, b]) = (Instant::now(), ["a", "b"].map(ProfileId::from));
        let total = |bills: &Bills, profile| {
            bills.answer(profile).and_then(|it| it.as_ref().ok()).and_then(|it| it.total)
        };
        let mut bills = Bills::default();
        for profile in [&a, &b] {
            bills.want(profile, Why::Opened, now);
        }
        bills.begin();
        bills.take(&a, Ok(spent(USAGE)));
        assert_eq!(total(&bills, &a), Some(164), "there was nothing before");
        bills.take(&b, Ok(spent(USAGE)));
        bills.end();
        bills.begin();
        bills.take(&a, Ok(spent("API key usage: $2.00 total")));
        assert_eq!(total(&bills, &a), Some(164), "or it would look like another key");
        bills.take(&b, Err(Missing::Failed));
        bills.end();
        assert_eq!((total(&bills, &a), total(&bills, &b)), (Some(200), None));
    }

    #[test]
    fn an_old_hermes_is_asked_once() {
        let (now, profiles) = (Instant::now(), ["a", "b"].map(ProfileId::from));
        let mut bills = Bills::default();
        profiles.iter().for_each(|it| bills.want(it, Why::Opened, now));
        let first = bills.next(profiles.iter(), now).unwrap();
        bills.take(&first, Err(Missing::TooOld));
        assert_eq!(bills.next(profiles.iter(), now), None);
    }
}
