//! How the usage looks.
//!
//! What stands beside what goes by the width of its tile, up to `WIDTH`.

use super::{
    Usage, UsageEvent,
    sums::{Model, Owners, Period, Price, Rest, Use, by_day, by_model, by_provider, sum},
    table::{Row, empty_table, table},
    words::{cents, count, dollars, grouped, short},
};
use crate::{
    ago,
    ids::ProfileId,
    limits::Limits,
    page,
    routine::heading,
    settings::card,
    theme::{
        NUMBER_HEIGHT, Theme, beside_text, icon_slot, main_number, placeholder, profile_dot, title_tooltip,
    },
};
use gpui::{AnyElement, App, Context, Div, Hsla, SharedString, Stateful, Window, div, prelude::*, px, rems};
use gpui_kit::component::{
    Icon, IconName, Selectable, Sizable,
    button::{Button, ButtonVariants},
    menu::{DropdownMenu, PopupMenuItem},
    popover::Popover,
};
use jiff::civil::Date;

/// The most that the page takes of its tile, and the space between the cards, in rems.
const WIDTH: f32 = 110.;
const GAP: f32 = 1.;

/// From these widths on, there are three and two cards beside each other below the chart.
const WIDE: f32 = 90.;
const MEDIUM: f32 = 60.;

/// From this width on, the choices are in the bar.
const CHOICES: f32 = 44.;

/// Below this width, the periods don't fit beside each other, nor do two numbers with a card each.
const TIGHT: f32 = 18.;

/// How many models are listed before the user wants all.
const MODELS: usize = 8;

/// What the names of models and of profiles need, in rems.
const NAME: f32 = 20.;
const PROFILE_NAME: f32 = 9.;

const COUNTED: &str = "Only what ran in Hermes is counted, without chats that were deleted.";
const HIDDEN: &str = "Profiles that you hide in the list of chats aren't counted.";
const PRICE: &str = "The price is what the tokens would have cost at the prices of the API, and not a bill. It can be too \
    low, since Hermes counts a price that it doesn't know as 0.";
const WRITTEN: &str = "Hermes doesn't say how many tokens were written to the cache. They are missing in the tokens, but \
    counted in the price.";
const DAYS: &str =
    "A chat counts in whole on the day it began, and the days leave out helper work, such as titles.";
const CHATS: &str = "Runs of routines and subagents are chats too, and a long chat can count more than once.";
const HELPERS: &str = "Hermes names no provider for some helper work. It is counted for the provider that has the same \
    model, if there is only one.";

/// What can't be counted for any provider.
const REST: &str = "Other calls";
const NO_PROVIDER: &str = "Hermes didn't record the provider of these calls.";

/// A profile and what it used, if that is known.
struct Place<'a> {
    machine: &'a SharedString,
    profile: &'a ProfileId,
    color: Hsla,
    used: Option<Use>,
    is_asking: bool,
}

/// All that the page says.
pub(super) struct Report<'a> {
    models: Vec<Model>,
    rest: Rest,
    pub total: Use,
    chats: u64,
    places: Vec<Place<'a>>,
    /// Whose numbers are missing, and why.
    missing: Vec<String>,
    /// The same for the days alone.
    missing_days: Vec<String>,
    pub is_loading: bool,
    /// The numbers and tables are there. Before that, their places say that they come.
    is_settled: bool,
}

impl Report<'_> {
    fn has_numbers(&self) -> bool {
        self.total != Use::default()
    }
}

/// How many profiles are in the numbers, of all that answered or still will.
fn progress(parts: impl Iterator<Item = (bool, bool)>) -> String {
    let (mut count, mut all) = (0, 0);
    for (has_numbers, is_asking) in parts {
        count += usize::from(has_numbers);
        all += usize::from(has_numbers || is_asking);
    }
    // With all of them there, the days or newer numbers are still to come.
    if count == all { "Loading…".into() } else { format!("Loading… {count} of {all} profiles") }
}

/// What stands over the estimate, where the real number of OpenRouter is above it.
fn estimate_heading(period: Period) -> String {
    match period {
        Period::ThisMonth => "Estimate of Hermes for this month".into(),
        Period::Days(days) => format!("Estimate of Hermes for the last {days} days"),
    }
}

/// What the page says in place of the numbers, if there are none. It never says that nothing was used, since chats can
/// be deleted.
fn nothing_text(is_failed: bool, provider: Option<&str>) -> String {
    match provider {
        _ if is_failed => "There are no numbers".into(),
        None => "Hermes has no numbers for this time".into(),
        Some(name) => format!("Hermes has no numbers for {name} in this time"),
    }
}

/// Says whose numbers are missing.
pub fn warning(text: String, theme: Theme) -> Div {
    let icon = Icon::new(IconName::TriangleAlert).xsmall().text_color(theme.warning);
    div()
        .flex()
        .gap_2()
        .text_xs()
        .child(icon_slot().h(rems(1.)).child(icon))
        .child(div().flex_1().min_w_0().text_color(theme.text).child(text))
}

/// Says that the numbers have chats from before the month, or can have some if their count isn't known.
fn early_note(chats: Option<u64>, days: &[Date], first: Date) -> String {
    let chats = match chats {
        None => "Can include chats".into(),
        Some(1) => "Includes 1 chat".into(),
        Some(chats) => format!("Includes {} chats", grouped(chats)),
    };
    let when = match days {
        [day] => format!("late on {}", ago::day_and_month(*day)),
        _ => format!("before {}", ago::day_and_month(first)),
    };
    format!("{chats} that began {when}, because Hermes counts whole days back from now.")
}

/// A small text for details.
pub(super) fn small(theme: Theme) -> Div {
    div().min_w_0().text_xs().line_height(rems(1.)).text_color(theme.muted)
}

/// The title of a card with a few words about it, which are below it where it is narrow.
pub(super) fn titled(title: &'static str, about: &'static str, theme: Theme) -> Div {
    let line = div().flex().flex_wrap().items_center().gap_x_3().child(heading(title));
    line.child(small(theme).child(about))
}

/// Buttons of which one is chosen, as one control.
pub(super) fn segments(buttons: impl IntoIterator<Item = Button>, theme: Theme) -> Div {
    let frame = div().flex().flex_none().gap_0p5().p_0p5().rounded_md();
    frame.border_1().border_color(theme.border).bg(theme.background).children(buttons)
}

/// Cards beside each other, each with its part of the width. Without a width, they are below each other.
fn beside(cards: Vec<(f32, Div)>, is_beside: bool) -> Div {
    let row = div().flex().gap_4();
    match is_beside {
        true => row.children(
            cards
                .into_iter()
                .map(|(part, card)| card.flex_grow(part).flex_shrink(1.).flex_basis(px(0.)).min_w_0()),
        ),
        false => row.flex_col().children(cards.into_iter().map(|(_, card)| card)),
    }
}

/// How wide a card is, in rems, that has a part of all.
fn width_of(part: f32, all: &[f32], width: f32) -> f32 {
    (width - GAP * (all.len() as f32 - 1.)) * part / all.iter().sum::<f32>()
}

/// One of the numbers at the top of the page.
struct Figure {
    id: &'static str,
    label: &'static str,
    value: AnyElement,
    /// Whether more is still to come, or is missing.
    state: Option<&'static str>,
    /// One short line.
    below: AnyElement,
    about: String,
}

impl Figure {
    /// All have the same height from the start.
    fn draw(self, theme: Theme) -> Div {
        let state = self.state.map(|it| div().flex_none().text_xs().text_color(theme.warning).child(it));
        let line = div().h(NUMBER_HEIGHT).flex().items_center().gap_2();
        let content = div()
            .id(self.id)
            .size_full()
            .flex()
            .flex_col()
            .gap_1()
            .when(!self.about.is_empty(), |it| it.tooltip(title_tooltip(self.about.into())))
            .child(small(theme).truncate().child(self.label))
            .child(line.child(self.value).children(state))
            .child(div().flex_1().flex().flex_col().justify_end().child(self.below));
        card(theme).child(content)
    }
}

/// The parts of the tokens as one divided line, with what each is.
fn split(total: &Use, has_any: bool, theme: Theme) -> Div {
    let parts =
        [("Input", total.input, 1.), ("From the cache", total.cached, 0.35), ("Output", total.output, 0.65)];
    let line = div().h(rems(0.375)).w_full().flex().gap_0p5().rounded_sm().overflow_hidden();
    let line = line.when(total.tokens() == 0, |it| it.bg(theme.raised));
    let segments = parts.iter().filter(|(_, tokens, _)| *tokens > 0).map(|(_, tokens, shade)| {
        // A little is not nothing.
        let part = *tokens as f32 / total.tokens() as f32;
        let part = div().h_full().min_w(rems(0.1875)).flex_basis(px(0.)).flex_grow(part);
        part.bg(theme.accent.opacity(*shade))
    });
    let legend = parts.iter().map(|(name, tokens, shade)| {
        let value = if has_any { short(*tokens) } else { "…".into() };
        let value = div().text_color(theme.text).child(value);
        let dot = profile_dot(theme.accent.opacity(*shade));
        let name = div().min_w_0().truncate().child(*name);
        div().flex().flex_none().max_w_full().items_center().gap_1p5().child(dot).child(name).child(value)
    });
    let legend = small(theme).flex().flex_wrap().gap_x_4().gap_y_1().children(legend);
    div().flex().flex_col().gap_2().child(line.children(segments)).child(legend)
}

impl Usage {
    /// The color of a profile.
    /// Where several machines have a profile with the same name, each has its own shade.
    /// Profiles whose hues are close are moved apart: `hues` of `set_sources`.
    pub(super) fn color(&self, machine: usize, profile: &ProfileId, theme: Theme) -> Hsla {
        let same = self.machines[..machine].iter().filter(|it| it.source.profiles.contains(profile)).count();
        theme.area(self.hues[profile], same)
    }

    /// Whose model it is, for the chosen provider or for all.
    fn is_chosen(&self, model: &Model, owners: &Owners) -> bool {
        self.provider.as_ref().is_none_or(|provider| owners.of(model) == Some(provider))
    }

    fn rows(&self) -> impl Iterator<Item = &Model> {
        let parts = self.machines.iter().flat_map(|machine| &machine.parts);
        parts.filter_map(|part| part.models.as_ref()).flat_map(|it| &it.models)
    }

    fn report(&self, theme: Theme) -> Report<'_> {
        let parts = || self.machines.iter().flat_map(|machine| &machine.parts);
        let owners = Owners::new(self.rows());
        let (models, rest) = by_model(self.rows().filter(|model| self.is_chosen(model, &owners)), &owners);
        let owners = &owners;
        let places = self.machines.iter().enumerate().flat_map(|(index, machine)| {
            machine.parts.iter().map(move |part| Place {
                machine: &machine.source.name,
                profile: &part.profile,
                color: self.color(index, &part.profile, theme),
                used: part.models.as_ref().map(|it| {
                    let models = it.models.iter().filter(|model| self.is_chosen(model, owners));
                    sum(models.map(|model| &model.used))
                }),
                is_asking: part.is_asking,
            })
        });
        let mut places: Vec<_> = places.collect();
        // What used nothing has nothing to say.
        places.retain(|place| place.used != Some(Use::default()));
        places.sort_by(|one, other| match (&one.used, &other.used) {
            (Some(one), Some(other)) => one.compare(other),
            (one, other) => other.is_some().cmp(&one.is_some()),
        });
        let has_machines = self.machines.len() > 1;
        let (mut missing, mut missing_days) = (Vec::new(), Vec::new());
        for machine in &self.machines {
            let (source, name) = (&machine.source, &machine.source.name);
            let why = match (&source.session, machine.counts) {
                (None, _) => Some("The machine isn't connected."),
                (_, Some(false)) => {
                    Some("Its Hermes doesn't tell its usage to this login, or is too old for that.")
                }
                _ => None,
            };
            let has_all =
                source.is_listed == Some(true) && machine.parts.iter().all(|part| part.models.is_some());
            if let Some(why) = why {
                // What was read before the connection was lost is still right, and all that is hidden isn't missed.
                if !has_all {
                    missing.push(format!("The numbers of {name} are missing. {why}"));
                }
                continue;
            }
            if source.is_listed == Some(false) {
                missing.push(format!(
                    "Numbers of {name} can be missing. Hermes didn't say which profiles it has."
                ));
            }
            let of = if has_machines { format!(" on {name}") } else { String::new() };
            for (has_models, notes) in [(false, &mut missing), (true, &mut missing_days)] {
                let mut reasons: Vec<(&SharedString, Vec<&str>)> = Vec::new();
                for part in machine.parts.iter().filter(|part| part.models.is_some() == has_models) {
                    let Some(why) = &part.error else { continue };
                    match reasons.iter_mut().find(|(reason, _)| *reason == why) {
                        Some((_, profiles)) => profiles.push(&part.profile),
                        None => reasons.push((why, vec![&part.profile])),
                    }
                }
                notes.extend(reasons.into_iter().map(|(why, profiles)| {
                    let what = if has_models { "days" } else { "numbers" };
                    format!("The {what} of {}{of} are missing. {why}", profiles.join(", "))
                }));
            }
        }
        let is_loading = self.is_loading();
        let total = sum(models.iter().map(|model| &model.used).chain([&rest.used]));
        Report {
            is_loading,
            // What was empty so far says nothing yet.
            is_settled: self.is_settled && !(is_loading && total == Use::default()),
            total,
            models,
            rest,
            chats: parts().filter_map(|part| part.models.as_ref()).map(|it| it.chats).sum(),
            places,
            missing,
            missing_days,
        }
    }

    fn header(&self, width: f32, theme: Theme, cx: &mut Context<Self>) -> Div {
        let parts = || self.machines.iter().flat_map(|machine| &machine.parts);
        let status =
            self.is_loading().then(|| progress(parts().map(|part| (part.models.is_some(), part.is_asking))));
        let is_asking = self.is_openrouter() && self.is_asking_openrouter();
        let status = status.or_else(|| is_asking.then(|| "Asking OpenRouter…".into()));
        let refresh = Button::new("refresh").ghost().small().icon(IconName::RefreshCw).tooltip("Refresh");
        let full = page::full_button(self.space);
        let status =
            div().flex_1().min_w_0().truncate().pl_1().text_xs().text_color(theme.muted).children(status);
        let choices = (width >= CHOICES).then(|| self.choices(width, theme, cx));
        // Beside the numbers it says “so far”.
        let status = if width < TIGHT { div().flex_1() } else { status };
        let content = div()
            .children(choices)
            .child(status)
            .children(self.limits_button(width < TIGHT, cx))
            .child(self.about(width >= WIDE, theme))
            .child(refresh.on_click(cx.listener(|this, _, _, cx| this.refresh(cx))))
            .child(full.on_click(cx.listener(|_, _, _, cx| cx.emit(UsageEvent::Full))));
        // It is one with its tab.
        page::bar(content, WIDTH, theme).bg(theme.background)
    }

    /// The period and the provider, in the bar or below it.
    fn choices(&self, width: f32, theme: Theme, cx: &mut Context<Self>) -> Div {
        let choices = div().flex().flex_wrap().items_center().gap_2();
        let periods = if width < TIGHT {
            self.period_menu(cx).into_any_element()
        } else {
            self.periods(width, theme, cx).into_any_element()
        };
        choices.child(periods).child(self.providers(width, cx))
    }

    /// The same as `periods` in less space.
    fn period_menu(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let (this, chosen) = (cx.weak_entity(), self.period);
        let button = Button::new("period").outline().small().label(chosen.label()).dropdown_caret(true);
        button.tooltip("Choose a period").dropdown_menu(move |menu, _, _| {
            Period::ALL.into_iter().fold(menu, |menu, period| {
                let this = this.clone();
                let item = PopupMenuItem::new(period.label()).checked(period == chosen);
                menu.item(item.on_click(move |_, _, cx| {
                    this.update(cx, |this, cx| this.choose(period, cx)).ok();
                }))
            })
        })
    }

    fn periods(&self, width: f32, theme: Theme, cx: &mut Context<Self>) -> Div {
        let button = |(index, period): (usize, Period)| {
            let label = if width < 34. || (CHOICES..WIDE).contains(&width) {
                period.short_label()
            } else {
                period.label()
            };
            Button::new(("period", index))
                .ghost()
                .small()
                .label(label)
                .selected(self.period == period)
                .on_click(cx.listener(move |this, _, _, cx| this.choose(period, cx)))
        };
        segments(Period::ALL.into_iter().enumerate().map(button), theme)
    }

    /// A list of the providers that have numbers. There can be too many for buttons beside each other.
    fn providers(&self, width: f32, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let mut providers = by_provider(&by_model(self.rows(), &Owners::new(self.rows())).0);
        // It stays, also where it has no numbers.
        providers.extend(self.provider.clone().filter(|chosen| !providers.contains(chosen)));
        let chosen = self.provider.clone();
        let choices = std::iter::once(None).chain(providers.into_iter().map(Some));
        let choices: Vec<_> = choices.map(|it| (provider_name(it.as_ref(), cx), it)).collect();
        let label = provider_name(chosen.as_ref(), cx);
        let this = cx.weak_entity();
        let label = div().min_w_0().truncate().child(label);
        let button = Button::new("provider").outline().small().max_w(rems(width.min(14.)));
        let button = button.child(label).dropdown_caret(true);
        button.tooltip("Choose a provider").dropdown_menu(move |menu, _, _| {
            choices.iter().fold(menu.max_h(px(420.)).scrollable(true), |menu, (name, provider)| {
                let (this, choice) = (this.clone(), provider.clone());
                let item = PopupMenuItem::new(name.clone()).checked(*provider == chosen);
                menu.item(item.on_click(move |_, _, cx| {
                    this.update(cx, |this, cx| this.choose_provider(choice.clone(), cx)).ok();
                }))
            })
        })
    }

    /// All that has to be known about the numbers, behind one button.
    fn about(&self, has_space: bool, theme: Theme) -> Popover {
        let days = self.machines.iter().flat_map(|it| &it.parts).filter_map(|part| part.days.as_ref());
        let days = by_day(days.flatten());
        let early: Vec<_> = self.span.early(&days).filter(|day| day.chats > 0).collect();
        let early = (!early.is_empty()).then(|| {
            let chats = self.provider.is_none().then(|| early.iter().map(|day| day.chats).sum());
            early_note(chats, &early.iter().map(|day| day.date).collect::<Vec<_>>(), self.span.first)
        });
        let hidden = self.hides_profiles.then(|| HIDDEN.into());
        let texts = [COUNTED, PRICE, WRITTEN, HELPERS, DAYS, CHATS].map(String::from).into_iter();
        let texts = texts.chain(early).chain(hidden).chain(self.about_plans()).chain(self.about_bills());
        let texts: Vec<_> = texts.collect();
        let name = "About these numbers";
        let button = Button::new("about").ghost().small().icon(IconName::Info);
        let button = if has_space { button.label(name) } else { button.tooltip(name) };
        Popover::new("about-usage").anchor(gpui::Anchor::TopRight).trigger(button).content(move |_, _, _| {
            let texts = div().flex().flex_col().gap_2().children(texts.clone());
            let title = heading(name).text_sm();
            let list = div().id("texts").max_h(px(480.)).overflow_y_scroll().text_xs().child(texts);
            div().w(rems(24.)).flex().flex_col().gap_2().text_color(theme.text).child(title).child(list)
        })
    }

    /// The price, the tokens, the chats and the calls. The price is what the page is about, unless the real one of
    /// OpenRouter is above it.
    fn figures(&self, report: &Report, width: f32, theme: Theme) -> Div {
        let total = &report.total;
        let has_any = report.has_numbers() || report.is_settled;
        let state = match (report.is_loading, report.missing.is_empty()) {
            _ if !has_any => None,
            (true, _) => Some("so far"),
            (false, false) => Some("not complete"),
            (false, true) => None,
        };
        let value = |text: String, is_main: bool| {
            let value = match (has_any, is_main) {
                (false, _) => placeholder(5., theme).h(rems(1.25)),
                (true, true) => main_number(text),
                (true, false) => div().text_xl().child(text),
            };
            value.min_w_0().truncate().into_any_element()
        };
        let below = |text: String| small(theme).truncate().child(text).into_any_element();
        let caption = match self.is_openrouter() {
            true => "It can differ a lot from what was spent".into(),
            false if total.price() == Price::Unknown => "Hermes knows no price for these models".into(),
            false if total.unpriced > 0 => {
                format!("Not a bill, {} tokens unpriced", short(total.unpriced))
            }
            false => "Not a bill, and can be too low".into(),
        };
        // Why it isn't complete is at the end of the page too.
        let about = std::iter::once(exact(total)).chain([PRICE.into()]).chain(report.missing.iter().cloned());
        let price = Figure {
            id: "price",
            label: "API price",
            value: value(price(total), !self.is_openrouter()),
            state,
            below: below(caption),
            about: about.collect::<Vec<_>>().join("\n"),
        };
        let tokens = [
            format!("{} tokens", grouped(total.tokens())),
            format!("Input: {}, which wasn't in the cache", grouped(total.input)),
            format!("From the cache: {}, read once more, which costs much less", grouped(total.cached)),
            format!("Output: {}, with the thoughts of the models", grouped(total.output)),
            WRITTEN.into(),
        ];
        let tokens = Figure {
            id: "tokens",
            label: "Tokens",
            value: value(short(total.tokens()), false),
            state,
            below: split(total, has_any, theme).into_any_element(),
            about: tokens.join("\n"),
        };
        let chats = self.provider.is_none().then(|| Figure {
            id: "chats",
            label: "Chats",
            value: value(count(report.chats), false),
            state: None,
            below: below("With runs and subagents".into()),
            about: format!("{} chats\n{CHATS}", grouped(report.chats)),
        });
        let calls = Figure {
            id: "calls",
            label: "Calls",
            value: value(count(total.calls), false),
            state: None,
            below: below("Requests to the models".into()),
            about: format!("The models were asked {} times.", grouped(total.calls)),
        };
        let mut first = vec![(3., price.draw(theme)), (5., tokens.draw(theme))];
        let second = chats.into_iter().chain([calls]).map(|figure| (2., figure.draw(theme)));
        if width >= MEDIUM {
            first.extend(second);
            return beside(first, true);
        }
        let second = beside(second.collect(), width >= TIGHT);
        div().flex().flex_col().gap_4().child(beside(first, width >= 40.)).child(second)
    }

    fn models(&self, report: &Report, width: f32, theme: Theme, cx: &mut Context<Self>) -> Div {
        const TITLE: &str = "By model";
        if !report.is_settled {
            return empty_table(TITLE, MODELS, NAME, width, theme);
        }
        let mut rows = Vec::new();
        for (index, model) in report.models.iter().enumerate() {
            let provider = provider_name(Some(&model.provider), cx);
            let about = format!("{}\n{provider}\n{}", model.name, exact(&model.used));
            let name = div()
                .gap_2()
                .child(div().min_w_0().truncate().child(model.name.clone()))
                .children((width >= TIGHT).then(|| small(theme).flex_none().child(provider)));
            let used = Ok(model.used);
            rows.push(Row { id: ("model", index).into(), name, used, color: theme.accent, about });
        }
        if report.rest.used != Use::default() {
            let models = report.rest.models.iter().map(SharedString::as_ref).collect::<Vec<_>>().join(", ");
            rows.push(Row {
                id: "rest".into(),
                name: div().text_color(theme.muted).child(REST),
                used: Ok(report.rest.used),
                color: theme.muted.opacity(0.5),
                about: format!("{REST}\n{NO_PROVIDER}\nModels: {models}\n{}", exact(&report.rest.used)),
            });
        }
        let count = rows.len();
        if !self.shows_all {
            rows.truncate(MODELS);
        }
        let button = (count > MODELS).then(|| {
            let label = if self.shows_all { "Show fewer".into() } else { format!("Show all {count}") };
            let button = Button::new("all-models").ghost().small().label(label);
            div().flex().pt_1().child(button.on_click(cx.listener(|this, _, _, cx| {
                this.shows_all = !this.shows_all;
                cx.notify();
            })))
        });
        table(TITLE, rows, &report.total, NAME, width, theme).children(button)
    }

    fn profiles(&self, report: &Report, width: f32, theme: Theme) -> Div {
        const TITLE: &str = "By profile";
        if !report.is_settled {
            return empty_table(TITLE, report.places.len().min(MODELS), PROFILE_NAME, width, theme);
        }
        // A name that is the same everywhere says nothing.
        let has_machines = report.places.windows(2).any(|both| both[0].machine != both[1].machine);
        let rows = report.places.iter().enumerate().map(|(index, place)| {
            let about = [Some(place.profile.to_string()), Some(place.machine.to_string())];
            let without =
                if place.is_asking { "Its numbers are still loading." } else { "Its numbers are missing." };
            let used = place.used.as_ref().map_or(without.into(), exact);
            let about = about.into_iter().flatten().chain([used]).collect::<Vec<_>>().join("\n");
            let name =
                div()
                    .gap_2()
                    .child(beside_text().child(profile_dot(place.color)))
                    .child(div().min_w_0().truncate().child(place.profile.text()))
                    .children(has_machines.then(|| {
                        small(theme).truncate().text_color(theme.faint).child(place.machine.clone())
                    }));
            let used = place.used.ok_or(if place.is_asking { "Loading" } else { "Missing" });
            Row { id: ("profile", index).into(), name, used, color: place.color, about }
        });
        table(TITLE, rows.collect(), &report.total, PROFILE_NAME, width, theme)
    }

    /// The models, the profiles, and the plans with the money of OpenRouter, beside each other if there is space.
    fn tables(
        &self,
        report: &Report,
        width: f32,
        theme: Theme,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let has_places = self.machines.iter().map(|it| it.parts.len()).sum::<usize>() > 1;
        let has_places = has_places && !report.places.is_empty();
        // They don't go by the period.
        let sides = |width: f32| {
            let spent = self.provider.is_none().then(|| self.spent(theme)).flatten();
            let sides: Vec<_> = self.limits(width, theme).into_iter().chain(spent).collect();
            (!sides.is_empty()).then(|| div().flex().flex_col().gap_4().children(sides))
        };
        let has_sides = sides(width).is_some();
        // The place of the chart, if the models are all that would be below it.
        let is_alone = !has_places && !has_sides && width >= MEDIUM && self.provider.is_none();
        let page = div().flex().flex_col().gap_4();
        if is_alone {
            let parts = [3., 2.];
            let [chart, models] = parts.map(|part| width_of(part, &parts, width));
            let chart = self.chart(report, chart, theme, window, cx);
            let models = self.models(report, models, theme, cx);
            return page.child(beside(vec![(3., chart), (2., models)], true).items_start());
        }
        let page = page.child(self.chart(report, width, theme, window, cx));
        if width < MEDIUM {
            let places = has_places.then(|| self.profiles(report, width, theme));
            return page.child(self.models(report, width, theme, cx)).children(places).children(sides(width));
        }
        let parts: &[f32] = match (has_places, has_sides) {
            (true, true) if width >= WIDE => &[4., 3., 3.],
            (false, false) => &[1.],
            _ => &[3., 2.],
        };
        let width = |index: usize| width_of(parts[index.min(parts.len() - 1)], parts, width);
        let mut cards = vec![self.models(report, width(0), theme, cx)];
        cards.extend(has_places.then(|| self.profiles(report, width(1), theme)));
        let sides = sides(width(2));
        if cards.len() == parts.len() {
            // There is no space for three, so the last two are below each other.
            let last = cards.pop();
            cards.push(div().flex().flex_col().gap_4().children(last).children(sides));
        } else {
            cards.extend(sides);
        }
        page.child(beside(parts.iter().copied().zip(cards).collect(), true).items_start())
    }

    fn content(
        &self,
        report: &Report,
        width: f32,
        theme: Theme,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let page = div().w_full().max_w(rems(WIDTH)).mx_auto().flex().flex_col().gap_4();
        let choices = (width < CHOICES).then(|| self.choices(width, theme, cx));
        let spent = self.is_openrouter().then(|| self.spent_first(theme, cx));
        let page = page.children(choices).children(spent);
        let missing_days = report.missing_days.iter().filter(|_| self.provider.is_none());
        let warnings = report.missing.iter().chain(missing_days).map(|text| warning(text.clone(), theme));
        let warnings: Vec<_> = warnings.collect();
        let warnings = (!warnings.is_empty()).then(|| div().flex().flex_col().gap_1().children(warnings));
        if report.is_settled && !report.has_numbers() {
            let is_failed = !report.missing.is_empty();
            let provider = self.provider.as_ref().map(|slug| provider_name(Some(slug), cx));
            let text = nothing_text(is_failed, provider.as_ref().map(SharedString::as_ref));
            let retry = is_failed.then(|| {
                let retry = Button::new("retry").small().outline().label("Try again");
                div().flex().child(retry.on_click(cx.listener(|this, _, _, cx| this.refresh(cx))))
            });
            let text = div().text_color(theme.muted).child(text);
            let nothing =
                card(theme).flex().flex_col().gap_3().child(text).children(warnings).children(retry);
            // They are true also without any numbers.
            return page
                .child(nothing)
                .children(self.limits(width, theme))
                .children(self.provider.is_none().then(|| self.spent(theme)).flatten());
        }
        let title = self.is_openrouter().then(|| heading(estimate_heading(self.period)));
        page.children(title)
            .child(self.figures(report, width, theme))
            .child(self.tables(report, width, theme, window, cx))
            // They come and go, so they are the last.
            .children(warnings)
            .child(small(theme).child(match self.hides_profiles {
                true => format!("{COUNTED} {HIDDEN}"),
                false => COUNTED.into(),
            }))
    }
}

/// The name of a chosen provider for people.
fn provider_name(provider: Option<&SharedString>, cx: &mut App) -> SharedString {
    match provider {
        None => "All providers".into(),
        Some(slug) => Limits::of(cx).read(cx).provider_name(slug).unwrap_or_else(|| slug.clone()),
    }
}

/// A small number below what it is.
pub(super) fn detail(
    id: impl Into<SharedString>,
    label: impl Into<SharedString>,
    value: String,
    about: Option<String>,
    theme: Theme,
) -> Stateful<Div> {
    div()
        .id(id.into())
        .flex_none()
        .min_w(rems(5.))
        .flex()
        .flex_col()
        .when_some(about, |it, about| it.tooltip(title_tooltip(about.into())))
        .child(small(theme).child(label.into()))
        .child(value)
}

pub(super) fn price(used: &Use) -> String {
    match used.price() {
        Price::Nothing => "–".into(),
        Price::Unknown => "Unknown".into(),
        Price::Known(amount) => dollars(amount),
    }
}

pub(super) fn exact_price(used: &Use) -> String {
    match used.price() {
        Price::Nothing => String::new(),
        Price::Unknown => "No known price".into(),
        Price::Known(amount) => format!("{} at API prices", cents(amount)),
    }
}

/// All numbers for a tooltip.
fn exact(used: &Use) -> String {
    let price = match (used.price(), used.unpriced) {
        (Price::Known(_), 1..) => {
            format!("{}, without {} tokens of unknown price", exact_price(used), grouped(used.unpriced))
        }
        _ => exact_price(used),
    };
    let lines = [
        format!("{} tokens", grouped(used.tokens())),
        format!("Input: {}", grouped(used.input)),
        format!("From the cache: {}", grouped(used.cached)),
        format!("Output: {}", grouped(used.output)),
        format!("Calls: {}", grouped(used.calls)),
        price,
    ];
    lines.into_iter().filter(|line| !line.is_empty()).collect::<Vec<_>>().join("\n")
}

impl Render for Usage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::of(cx);
        let (report, width) = (self.report(theme), page::width(WIDTH, self.space.width));
        let page = div().px(rems(page::SIDE)).py_4().child(self.content(&report, width, theme, window, cx));
        let content = div().id("usage").flex_1().min_h_0().overflow_y_scroll().track_scroll(&self.scroll);
        let content = content.child(page);
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(theme.background)
            .track_focus(&self.focus)
            .child(self.header(width, theme, cx))
            .child(content)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use jiff::civil::date;

    #[test]
    fn counts_only_what_is_in_the_numbers() {
        let (there, coming, failed) = ((true, false), (false, true), (false, false));
        let progress = |parts: &[(bool, bool)]| progress(parts.iter().copied());
        assert_eq!(progress(&[there, coming, coming]), "Loading… 1 of 3 profiles");
        assert_eq!(progress(&[there, failed, coming]), "Loading… 1 of 2 profiles", "nothing comes from it");
        // Its days are still on their way, or newer numbers are.
        assert_eq!(progress(&[there, (true, true)]), "Loading…");
        assert_eq!(progress(&[]), "Loading…");
    }

    #[test]
    fn names_the_estimate_by_its_time() {
        assert_eq!(estimate_heading(Period::ThisMonth), "Estimate of Hermes for this month");
        assert_eq!(estimate_heading(Period::Days(7)), "Estimate of Hermes for the last 7 days");
    }

    #[test]
    fn no_numbers_of_hermes_say_nothing_about_the_money() {
        let openrouter = Some("OpenRouter");
        assert_eq!(nothing_text(false, openrouter), "Hermes has no numbers for OpenRouter in this time");
        assert_eq!(nothing_text(true, openrouter), "There are no numbers");
        assert_eq!(nothing_text(false, None), "Hermes has no numbers for this time");
    }

    #[test]
    fn cards_share_the_width() {
        let parts = [4., 3., 3.];
        let widths = parts.map(|part| width_of(part, &parts, 102.));
        assert_eq!(widths, [40., 30., 30.]);
        assert_eq!(width_of(1., &[1.], 70.), 70.);
    }

    #[test]
    fn says_which_chats_are_from_before() {
        let first = date(2026, 12, 1);
        let why = "because Hermes counts whole days back from now.";
        assert_eq!(
            early_note(Some(25), &[date(2026, 11, 30)], first),
            format!("Includes 25 chats that began late on 30 Nov, {why}")
        );
        assert_eq!(
            early_note(Some(1), &[date(2026, 11, 29), date(2026, 11, 30)], first),
            format!("Includes 1 chat that began before 1 Dec, {why}")
        );
        assert_eq!(
            early_note(None, &[date(2026, 11, 30)], first),
            format!("Can include chats that began late on 30 Nov, {why}")
        );
    }
}
