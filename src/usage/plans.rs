//! The card with the limits of the plans on the page of the usage. Each plan is there once, also if several profiles use
//! it.
//!
//! Hermes can take seconds to know them. What comes after the page was drawn would move the other cards under the pointer,
//! so it waits for a click on a button in the bar. New numbers for what is there already take the place of the old ones.

use super::{Usage, page::titled};
use crate::{
    ago,
    limits::{self, Key, Limit},
    settings::card,
    theme::{Theme, title_tooltip},
};
use gpui::{Context, Div, SharedString, Stateful, div, prelude::*, relative, rems};
use gpui_kit::component::{
    IconName, Sizable,
    button::{Button, ButtonVariants},
};
use jiff::{Timestamp, tz::TimeZone};

const ABOUT: &str = "The limits of your plans count all that uses a plan, also outside of Hermes, and don't go by the \
    chosen time. The tokens are only from Hermes.";

/// The least that a limit needs, in rems.
const LIMIT_WIDTH: f32 = 11.;

/// What the profiles say about their plans.
pub type Readings = Vec<(Key, Vec<limits::Usage>)>;

/// A plan, and the profiles that use it.
#[derive(Clone, Debug, PartialEq)]
pub struct Plan {
    usage: limits::Usage,
    pub users: Vec<Key>,
}

/// The same provider with the same limits, numbers and times is one account, and its numbers are never added up.
fn by_plan(readings: &Readings) -> Vec<Plan> {
    let mut plans: Vec<Plan> = Vec::new();
    for (key, usage) in readings.iter().flat_map(|(key, usages)| usages.iter().map(move |it| (key, it))) {
        match plans.iter_mut().find(|plan| plan.usage.is_same_plan(usage)) {
            Some(plan) => {
                plan.users.push(key.clone());
                if usage.is_newer(&plan.usage) {
                    plan.usage = usage.clone();
                }
            }
            None => plans.push(Plan { usage: usage.clone(), users: vec![key.clone()] }),
        }
    }
    plans.sort_by(|one, other| one.usage.provider.cmp(&other.usage.provider));
    plans
}

impl Plan {
    fn is_of(&self, provider: Option<&SharedString>) -> bool {
        provider.is_none_or(|provider| self.usage.slug == *provider)
    }

    /// What its height comes from: how many limits it has, and those of each account.
    fn sizes(&self) -> Vec<usize> {
        let accounts = self.usage.accounts.iter().map(|account| account.limits.len());
        std::iter::once(self.usage.limits.len()).chain(accounts).collect()
    }
}

/// A part of the page that can come after the rest.
pub struct Late<T> {
    pub shown: Vec<T>,
    /// They need another height than those that are shown, so they wait for the user.
    pub waiting: Option<Vec<T>>,
}

impl<T> Default for Late<T> {
    fn default() -> Self {
        Self { shown: Vec::new(), waiting: None }
    }
}

impl<T> Late<T> {
    /// Takes over what is known now. The page is only moved if it `can_move`.
    pub fn take<S: PartialEq>(&mut self, new: Vec<T>, can_move: bool, size: impl Fn(&T) -> S) {
        // What isn't known any more isn't shown for longer.
        if can_move || new.is_empty() || new.iter().map(&size).eq(self.shown.iter().map(&size)) {
            (self.shown, self.waiting) = (new, None);
        } else {
            self.waiting = Some(new);
        }
    }
}

/// The plans of the page.
#[derive(Default)]
pub struct Plans {
    pub readings: Readings,
    list: Late<Plan>,
}

impl Plans {
    pub fn take(&mut self, readings: Readings, can_move: bool) {
        self.list.take(by_plan(&readings), can_move, Plan::sizes);
        self.readings = readings;
    }

    /// Whether some wait that the user would see with this provider chosen.
    fn is_waiting(&self, provider: Option<&SharedString>) -> bool {
        let sizes = |plans: &[Plan]| {
            plans.iter().filter(|plan| plan.is_of(provider)).map(Plan::sizes).collect::<Vec<_>>()
        };
        self.list.waiting.as_ref().is_some_and(|waiting| sizes(waiting) != sizes(&self.list.shown))
    }
}

impl Usage {
    /// The button for limits and money that came after the page. Without space it has only an icon.
    pub(super) fn limits_button(&self, is_small: bool, cx: &mut Context<Self>) -> Option<Button> {
        let has_bills = self.bills.waiting.is_some() && (self.provider.is_none() || self.is_openrouter());
        let (label, about) = match (self.plans.is_waiting(self.provider.as_ref()), has_bills) {
            (true, false) => ("Show limits", "Show the new limits of your plans"),
            (false, true) => ("Show spending", "Show what you spent at OpenRouter"),
            (true, true) => ("Show more", "Show the limits of your plans, and what you spent"),
            (false, false) => return None,
        };
        let button = Button::new("show-limits").ghost().small().tooltip(about);
        let button = if is_small { button.icon(IconName::Eye) } else { button.label(label) };
        Some(button.on_click(cx.listener(|this, _, _, cx| this.show_waiting(cx))))
    }

    /// The width is that of the card, in rems.
    pub(super) fn limits(&self, width: f32, theme: Theme) -> Option<Div> {
        let (now, zone) = (Timestamp::now(), ago::user_zone());
        let plans = || self.plans.list.shown.iter().filter(|plan| plan.is_of(self.provider.as_ref()));
        // As many beside each other as there is space for, but no empty places if there are only a few.
        let most = plans().flat_map(Plan::sizes).max().unwrap_or(0).clamp(2, 4);
        let columns = ((width - 2.) / LIMIT_WIDTH).clamp(1., most as f32) as u16;
        let plans = plans().enumerate();
        let plans = plans.map(|(index, plan)| self.plan(index, plan, columns, theme, now, &zone));
        let plans: Vec<_> = plans.collect();
        let title = titled("Limits of your plans", "All use, also outside of Hermes", theme);
        (!plans.is_empty()).then(|| card(theme).flex().flex_col().gap_4().child(title).children(plans))
    }

    pub(super) fn about_plans(&self) -> Option<String> {
        let has_any = self.plans.list.shown.iter().any(|plan| plan.is_of(self.provider.as_ref()));
        has_any.then(|| ABOUT.into())
    }

    fn plan(
        &self,
        index: usize,
        plan: &Plan,
        columns: u16,
        theme: Theme,
        now: Timestamp,
        zone: &TimeZone,
    ) -> Div {
        let usage = &plan.usage;
        let age = usage.age(now).map(|age| format!("Read {age}"));
        let limits = |account: usize, limits: &[Limit]| {
            let limits = limits.iter().enumerate();
            let limits = limits.map(|(limit, it)| {
                draw(format!("limit-{index}-{account}-{limit}").into(), it, theme, now, zone)
            });
            div().grid().grid_cols(columns).gap_x_5().gap_y_2().children(limits)
        };
        let accounts = usage.accounts.iter().enumerate().map(|(number, account)| {
            let title = line(
                format!("account-{index}-{number}").into(),
                account.name.clone(),
                account.note(now, zone),
                None,
                theme,
            );
            let title = title.text_xs();
            let has_limits = !account.limits.is_empty();
            let limits = has_limits.then(|| limits(number + 1, &account.limits));
            div().flex().flex_col().gap_1().child(title).children(limits)
        });
        let title =
            line(format!("plan-{index}").into(), usage.provider.clone(), self.users(&plan.users), age, theme);
        let has_limits = !usage.limits.is_empty();
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(title)
            .children(has_limits.then(|| limits(0, &usage.limits)))
            .children(accounts)
    }
}

/// A name, what goes with it, and how old the numbers are, in one line, so that none of them needs more height.
pub fn line(
    id: SharedString,
    name: SharedString,
    more: Option<String>,
    age: Option<String>,
    theme: Theme,
) -> Stateful<Div> {
    let about = [Some(name.to_string()), more.clone(), age.clone()];
    let about = about.into_iter().flatten().collect::<Vec<_>>().join("\n");
    let small = || div().min_w_0().truncate().text_xs().text_color(theme.muted);
    div()
        .id(id)
        .flex()
        .items_baseline()
        .gap_2()
        .tooltip(title_tooltip(about.into()))
        .child(div().min_w_0().truncate().child(name))
        // The name is cut off last.
        .children(more.map(|more| small().flex_1().child(more)))
        .children(age.map(|age| small().flex_none().child(age)))
}

fn draw(id: SharedString, limit: &Limit, theme: Theme, now: Timestamp, zone: &TimeZone) -> Stateful<Div> {
    let is_current = limit.is_current(now);
    let percent = if is_current { limit.percent() } else { 0 };
    let used = if is_current { limit.used() } else { "–".into() };
    let resets = limit.resets.map(|resets| match is_current {
        true => format!("Resets {}", ago::until_reset(resets, now, zone)),
        false => "Was reset".into(),
    });
    let when = limit.resets.map(|resets| format!("Resets: {}", ago::when(resets, now, zone)));
    let about = [
        Some(limit.name.to_string()),
        is_current.then(|| match limit.is_known() {
            true => format!("{used} used"),
            false => used.clone(),
        }),
        when,
    ];
    let about = about.into_iter().flatten().collect::<Vec<_>>().join("\n");
    let color = limit.color(theme).filter(|_| is_current);
    let fill = div().h_full().rounded_sm().w(relative(f32::from(percent) / 100.));
    // A little is not nothing.
    let fill = fill.when(percent > 0, |it| it.min_w(rems(0.125))).bg(color.unwrap_or(theme.accent));
    div()
        .id(id)
        .flex()
        .flex_col()
        .gap_1()
        .min_w_0()
        .tooltip(title_tooltip(about.into()))
        .child(
            div()
                .flex()
                .justify_between()
                .gap_2()
                .child(div().min_w_0().truncate().child(limit.name.clone()))
                .child(div().flex_none().when_some(color, |it, color| it.text_color(color)).child(used)),
        )
        .child(div().h(rems(0.25)).w_full().rounded_sm().bg(theme.raised).child(fill))
        .child(div().h(rems(1.25)).truncate().text_xs().text_color(theme.muted).children(resets))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::limits::tests::said;
    use serde_json::{Value, json};

    fn window(label: &str, used: f64, resets: &str) -> Value {
        json!({"label": label, "used_percent": used, "resets_at": resets, "scope": "account"})
    }

    /// A plan with a session and a week.
    fn plan(name: &str, session: f64, week: f64) -> limits::Usage {
        let windows = [
            window("Session", session, "2026-02-03T12:40:00Z"),
            window("Week", week, "2026-02-06T09:00:00Z"),
        ];
        said(name, json!({"usage": {"windows": windows}}))
    }

    fn key(profile: &str) -> Key {
        ("home".into(), profile.into())
    }

    fn users(plans: &[Plan]) -> Vec<(&str, Vec<&str>)> {
        plans
            .iter()
            .map(|plan| {
                let users = plan.users.iter().map(|(_, profile)| profile.as_ref());
                (plan.usage.provider.as_ref(), users.collect())
            })
            .collect()
    }

    #[test]
    fn a_plan_of_several_profiles_is_there_once() {
        let codex = || plan("Codex", 5., 6.);
        let readings = vec![
            (key("default"), vec![plan("Anthropic", 47., 17.), codex()]),
            (key("work"), vec![plan("Anthropic", 47., 17.)]),
            (key("personal"), vec![plan("Anthropic", 80., 17.)]),
            (key("empty"), Vec::new()),
        ];
        let plans = by_plan(&readings);
        let expected = [
            ("Anthropic", vec!["default", "work"]),
            ("Anthropic", vec!["personal"]),
            ("Codex", vec!["default"]),
        ];
        assert_eq!(users(&plans), expected);
        assert_eq!(plans[0].usage.limits[0].used(), "47%", "never added up");
    }

    #[test]
    fn the_time_of_a_reset_tells_two_accounts_apart() {
        let at = |time: &str| said("Anthropic", json!({"usage": {"windows": [window("Week", 5., time)]}}));
        let count = |other: &str| {
            by_plan(&vec![(key("a"), vec![at("2026-02-06T09:00:00Z")]), (key("b"), vec![at(other)])]).len()
        };
        assert_eq!(count("2026-02-06T08:59:59.6Z"), 1, "the provider rounds it");
        assert_eq!(count("2026-02-06T10:00:00Z"), 2);
    }

    #[test]
    fn what_comes_late_moves_nothing() {
        let readings = |usages: Vec<limits::Usage>| vec![(key("default"), usages)];
        let shows = |plans: &Plans| {
            (
                plans.list.shown.iter().map(|it| it.usage.limits[0].used()).collect::<Vec<_>>(),
                plans.is_waiting(None),
            )
        };
        let mut plans = Plans::default();
        plans.take(readings(Vec::new()), true);
        assert_eq!(shows(&plans), (vec![], false), "there is nothing to wait for");
        plans.take(readings(vec![plan("Anthropic", 47., 17.)]), false);
        assert_eq!(shows(&plans), (vec![], true), "the page is there already");
        plans.take(plans.readings.clone(), true);
        assert_eq!(shows(&plans), (vec!["47%".into()], false), "after a click");
        plans.take(readings(vec![plan("Anthropic", 48., 17.)]), false);
        assert_eq!(shows(&plans), (vec!["48%".into()], false), "a new number has the place of the old one");
        plans.take(readings(vec![plan("Anthropic", 49., 17.), plan("Codex", 1., 2.)]), false);
        assert_eq!(shows(&plans), (vec!["48%".into()], true));
        assert!(!plans.is_waiting(Some(&"other".into())), "they are of another provider");
        plans.take(readings(Vec::new()), false);
        assert_eq!(shows(&plans), (vec![], false), "what isn't known isn't shown");
    }
}
