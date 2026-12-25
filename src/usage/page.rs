//! How the page of the usage looks.

use super::{
    Usage, UsageEvent,
    sums::{Day, Model, Period, Price, Use, by_day, by_model, by_provider, sum},
    words::{cents, count, dollars, grouped, share, short},
};
use crate::{
    ago,
    chat::column,
    limits::Limits,
    routine::heading,
    theme::{BAR_HEIGHT, Theme, beside_text, icon_slot, loader, profile_dot, profile_hue, title_tooltip},
};
use gpui::{
    AnyElement, App, Context, Div, ElementId, FontWeight, SharedString, Stateful, Window, div, prelude::*,
    px, relative, rems,
};
use gpui_kit::component::{
    Icon, IconName, Selectable, Sizable,
    button::{Button, ButtonVariants},
    menu::{DropdownMenu, PopupMenuItem},
};
use jiff::civil::Date;

/// What a row of a table needs for its name, in rems, before its numbers go on a line of their own.
const NAME_WIDTH: f32 = 10.;
/// The columns of the tokens, the price and the share, with the spaces between them.
const COLUMNS: [f32; 3] = [4., 4.5, 5.];
const NUMBERS_WIDTH: f32 = 14.5;

const COUNTED: &str = "Only what ran in Hermes is counted, without chats that were deleted.";
const TOO_LOW: &str = "The price can be too low, since Hermes counts a price that it doesn't know as 0.";
const DAYS: &str =
    "A chat counts in whole on the day it began, and the days leave out helper work, such as titles.";

/// Hermes has only the models by provider.
const ONLY_FOR_ALL: &str = "Hermes counts days and chats only for all providers together.";

/// A profile and what it used, if that is known.
struct Place<'a> {
    machine: Option<&'a SharedString>,
    profile: &'a SharedString,
    used: Option<Use>,
    is_asking: bool,
}

/// All that the page says.
struct Report<'a> {
    models: Vec<Model>,
    total: Use,
    chats: u64,
    days: Vec<Day>,
    places: Vec<Place<'a>>,
    /// Whose numbers are missing, and why.
    missing: Vec<String>,
    /// The same for the days alone.
    missing_days: Vec<String>,
    /// More numbers can still come, so nothing here is final.
    is_loading: bool,
    /// The numbers and tables are there. Before that, their places say that they come.
    is_settled: bool,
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

/// What the page says in place of the numbers, if there are none. The provider is its id and its name.
fn nothing_text(is_failed: bool, provider: Option<(&str, &str)>) -> String {
    match provider {
        _ if is_failed => "There are no numbers".into(),
        None => "Nothing was used in this time".into(),
        Some(("", _)) => "Nothing without a known provider was used in this time".into(),
        Some((_, name)) => format!("Hermes has no numbers for {name} in this time"),
    }
}

/// A line about what the numbers leave out, or what they have too many.
pub(super) fn note(is_missing: bool, text: String, theme: Theme) -> Div {
    let icon = if is_missing { IconName::TriangleAlert } else { IconName::Info };
    let color = if is_missing { theme.warning } else { theme.muted };
    div()
        .flex()
        .gap_2()
        .text_xs()
        .child(icon_slot().h(rems(1.)).child(Icon::new(icon).xsmall().text_color(color)))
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

impl Usage {
    fn is_chosen(&self, model: &Model) -> bool {
        self.provider.as_ref().is_none_or(|provider| *provider == model.provider)
    }

    fn report(&self) -> Report<'_> {
        let has_machines = self.machines.len() > 1;
        let parts = || self.machines.iter().flat_map(|machine| &machine.parts);
        let models = parts().filter_map(|part| part.models.as_ref()).flat_map(|it| &it.models);
        let models = by_model(models.filter(|model| self.is_chosen(model)));
        let places = self.machines.iter().flat_map(|machine| {
            machine.parts.iter().map(move |part| Place {
                machine: has_machines.then_some(&machine.source.name),
                profile: &part.profile,
                used: part.models.as_ref().map(|it| {
                    sum(it.models.iter().filter(|model| self.is_chosen(model)).map(|model| &model.used))
                }),
                is_asking: part.is_asking,
            })
        });
        let mut places: Vec<_> = places.collect();
        if self.provider.is_some() {
            places.retain(|place| place.used != Some(Use::default()));
        }
        places.sort_by(|one, other| match (&one.used, &other.used) {
            (Some(one), Some(other)) => one.compare(other),
            (one, other) => other.is_some().cmp(&one.is_some()),
        });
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
        Report {
            is_loading,
            // What was empty so far says nothing yet.
            is_settled: self.is_settled && !(is_loading && models.is_empty()),
            total: sum(models.iter().map(|model| &model.used)),
            models,
            chats: parts().filter_map(|part| part.models.as_ref()).map(|it| it.chats).sum(),
            days: by_day(parts().filter_map(|part| part.days.as_ref()).flatten()),
            places,
            missing,
            missing_days,
        }
    }

    fn header(&self, theme: Theme, cx: &mut Context<Self>) -> Div {
        let parts = || self.machines.iter().flat_map(|machine| &machine.parts);
        let status =
            self.is_loading().then(|| progress(parts().map(|part| (part.models.is_some(), part.is_asking))));
        let is_asking = self.is_openrouter() && self.is_asking_openrouter();
        let status = status.or_else(|| is_asking.then(|| "Asking OpenRouter…".into()));
        let refresh = Button::new("refresh").ghost().small().icon(IconName::RefreshCw).tooltip("Refresh");
        let close = Button::new("close").ghost().small().icon(IconName::Close).tooltip("Close the usage");
        div()
            .flex()
            .flex_none()
            .items_center()
            .gap_1()
            .pl_5()
            .pr_2()
            .h(BAR_HEIGHT)
            .relative()
            .bg(theme.panel)
            .child(div().absolute().bottom_0().left_0().right_0().h_px().bg(theme.border))
            .child(div().font_weight(FontWeight::SEMIBOLD).child("Usage"))
            .child(
                div().flex_1().min_w_0().truncate().pl_1().text_xs().text_color(theme.muted).children(status),
            )
            .children(self.limits_button(cx))
            .child(refresh.on_click(cx.listener(|this, _, _, cx| this.refresh(cx))))
            .child(close.on_click(cx.listener(|_, _, _, cx| cx.emit(UsageEvent::Closed))))
    }

    fn periods(&self, cx: &mut Context<Self>) -> Div {
        let button = |(index, period): (usize, Period)| {
            Button::new(("period", index))
                .ghost()
                .small()
                .label(period.label())
                .selected(self.period == period)
                .on_click(cx.listener(move |this, _, _, cx| this.choose(period, cx)))
        };
        div().flex().flex_wrap().gap_1().children(Period::ALL.into_iter().enumerate().map(button))
    }

    /// A list of the providers that have numbers. There can be too many for buttons beside each other.
    fn providers(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let parts = self.machines.iter().flat_map(|machine| &machine.parts);
        let models = parts.filter_map(|part| part.models.as_ref()).flat_map(|it| &it.models);
        let mut providers: Vec<_> = by_provider(models).into_iter().map(|(provider, _)| provider).collect();
        // It stays, also where it has no numbers.
        providers.extend(self.provider.clone().filter(|chosen| !providers.contains(chosen)));
        let chosen = self.provider.clone();
        let choices = std::iter::once(None).chain(providers.into_iter().map(Some));
        let choices: Vec<_> = choices.map(|it| (provider_name(it.as_ref(), cx), it)).collect();
        let label = provider_name(chosen.as_ref(), cx);
        let this = cx.weak_entity();
        let label = div().min_w_0().truncate().child(label);
        let button =
            Button::new("provider").outline().small().max_w(rems(14.)).child(label).dropdown_caret(true);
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

    /// The price and the tokens of everything. They have the same height from the start.
    fn figures(&self, report: &Report, theme: Theme) -> Div {
        let total = &report.total;
        let has_any = !report.models.is_empty() || report.is_settled;
        let state = match (report.is_loading, report.missing.is_empty()) {
            (true, _) => Some("so far"),
            (false, false) => Some("not complete"),
            (false, true) => None,
        };
        let leaves_out = (total.unpriced > 0 && total.price() != Price::Unknown)
            .then(|| format!("Without {} unpriced tokens", short(total.unpriced)));
        // Why it isn't complete is at the end of the page too.
        let about = std::iter::once(exact(total)).chain(report.missing.iter().cloned());
        let about = about.collect::<Vec<_>>().join("\n");
        let caption = match self.is_openrouter() {
            true => "It can differ a lot from what OpenRouter counts",
            false => "At API prices, and not a bill",
        };
        let price = figure("price", price(total), caption, leaves_out, about);
        let written = "Without those written to the cache";
        let about = "Hermes doesn't say how many tokens were written to the cache. These tokens are counted in the price.";
        let about = format!("{} tokens\n{about}", grouped(total.tokens()));
        let tokens = format!("{} tokens", short(total.tokens()));
        let tokens = figure("tokens", tokens, "Read and written by the models", Some(written.into()), about);
        // Under what OpenRouter counted, the estimate is smaller.
        let is_estimate = self.is_openrouter();
        let draw = |(id, value, caption, note, about): (
            &'static str,
            String,
            &'static str,
            Option<String>,
            String,
        )| {
            let value = match has_any {
                true => {
                    let value = div().min_w_0().truncate().child(value);
                    value.when(!is_estimate, |it| it.text_xl()).into_any_element()
                }
                false => loader(16., theme.muted).into_any_element(),
            };
            let state = state.filter(|_| has_any);
            let state = state.map(|it| div().flex_none().text_xs().text_color(theme.warning).child(it));
            // One line, and more where it is very narrow.
            let line = || div().min_h(rems(1.)).text_xs().line_height(rems(1.)).text_color(theme.muted);
            div()
                .id(id)
                .flex_1()
                .flex_basis(rems(14.))
                .min_w_0()
                .flex()
                .flex_col()
                .gap_1()
                .when(has_any, |it| it.tooltip(title_tooltip(about.into())))
                .child(div().h(rems(1.75)).flex().items_center().gap_2().child(value).children(state))
                .child(line().child(caption))
                .child(line().children(note))
        };
        let figures = div().flex().flex_wrap().gap_x_5().gap_y_3().child(draw(price)).child(draw(tokens));
        let title = is_estimate.then(|| heading(estimate_heading(self.period)));
        div().flex().flex_col().gap_3().children(title).child(figures)
    }

    fn details(&self, report: &Report, theme: Theme) -> Div {
        let total = &report.total;
        let has_any = !report.models.is_empty() || report.is_settled;
        let tokens =
            |number: u64, about: &str| (short(number), format!("{} tokens\n{about}", grouped(number)));
        let chats = "Runs of routines and subagents count too, and a long chat can count more than once.";
        let details = [
            ("Input", tokens(total.input, "What the models read that wasn't in the cache")),
            ("From the cache", tokens(total.cached, "What the models read once more, which costs much less")),
            ("Output", tokens(total.output, "What the models wrote, with their thoughts")),
            ("Chats", (count(report.chats), format!("{} chats\n{chats}", grouped(report.chats)))),
            ("Calls", (count(total.calls), format!("The models were asked {} times.", grouped(total.calls)))),
        ];
        let details = details.into_iter().filter(|(label, _)| *label != "Chats" || self.provider.is_none());
        let details = details.map(|(label, (value, about))| match has_any {
            true => detail(label, label, value, Some(about), theme),
            false => detail(label, label, "…".into(), None, theme),
        });
        div().flex().flex_wrap().gap_x_5().gap_y_2().children(details)
    }

    /// A bar for the tokens of each day. The widget of GPUI Kit has its own fonts, sizes and tooltips.
    fn chart(&self, report: &Report, theme: Theme) -> Div {
        let days = self.span.fill(&report.days);
        let most = days.iter().map(|day| day.used.tokens()).max().unwrap_or(0);
        let has_unpriced = report.total.unpriced > 0;
        let has_days = self.machines.iter().flat_map(|it| &it.parts).any(|part| part.days.is_some());
        let bar = |(index, day): (usize, &Day)| {
            let part = day.used.tokens() as f32 / most.max(1) as f32;
            let bar = (day.used.tokens() > 0).then(|| {
                // A little is not nothing.
                div().w(relative(0.8)).h(relative(part)).min_h(rems(0.125)).bg(theme.accent)
            });
            div()
                .id(("day", index))
                .flex_1()
                .min_w_0()
                .h_full()
                .flex()
                .flex_col()
                .items_center()
                .justify_end()
                .hover(|style| style.bg(theme.hover))
                .tooltip(title_tooltip(self.about_day(day, has_unpriced, report).into()))
                .children(bar)
        };
        let frame = div().relative().h(rems(9.)).w_full().flex();
        let nothing = |content: AnyElement| {
            div().size_full().flex().items_center().justify_center().text_color(theme.muted).child(content)
        };
        let frame = match has_days {
            true => frame.children(days.iter().enumerate().map(bar)),
            false if report.is_loading => frame.child(nothing(loader(16., theme.muted).into_any_element())),
            false => frame.child(nothing("The days are missing".into_any_element())),
        };
        let line = div().absolute().bottom_0().left_0().right_0().h_px().bg(theme.border);
        let small = || div().text_xs().text_color(theme.muted);
        let day = |day: Option<&Day>| day.map(|day| ago::day(day.date, self.span.today));
        let ends = small().flex().justify_between().children(day(days.first())).children(day(days.last()));
        let so_far = if report.is_loading { " so far" } else { "" };
        // Nothing so far says nothing yet.
        let has_most = has_days && (most > 0 || !report.is_loading);
        let most = has_most.then(|| format!("Most in a day{so_far}: {}", short(most)));
        let title = div().flex().flex_wrap().items_center().justify_between().gap_x_2();
        div()
            .flex()
            .flex_col()
            .gap_1()
            .child(title.child(heading("Tokens by day")).child(small().h(rems(1.)).children(most)))
            .child(frame.child(line))
            .child(ends)
    }

    fn about_day(&self, day: &Day, has_unpriced: bool, report: &Report) -> String {
        let mut lines = vec![ago::day(day.date, self.span.today)];
        match day.used.tokens() {
            0 if day.chats == 0 && report.is_loading => {}
            0 if day.chats == 0 => lines.push(
                match report.missing.is_empty() && report.missing_days.is_empty() {
                    true => "No chat began",
                    false => "No chat is known",
                }
                .into(),
            ),
            tokens => {
                lines.push(format!("{} tokens", grouped(tokens)));
                lines.push(match day.used.price() {
                    // Hermes gives one price for all models of a day.
                    Price::Known(_) if has_unpriced => {
                        format!("{}, without models of unknown price", exact_price(&day.used))
                    }
                    _ => exact_price(&day.used),
                });
                lines.push(match day.chats {
                    1 => "1 chat began".into(),
                    chats => format!("{} chats began", grouped(chats)),
                });
            }
        }
        if day.date == self.span.cutoff {
            lines.push("Only the end of this day is counted.".into());
        }
        if report.is_loading {
            lines.push("Still loading".into());
        }
        lines.retain(|line| !line.is_empty());
        lines.join("\n")
    }

    /// What the numbers leave out, and what they have too many.
    fn notes(&self, report: &Report, theme: Theme) -> Div {
        let mut notes: Vec<(bool, String)> = Vec::new();
        let is_all = self.provider.is_none();
        let missing_days = report.missing_days.iter().filter(|_| is_all);
        notes.extend(report.missing.iter().chain(missing_days).map(|text| (true, text.clone())));
        let has_numbers = !report.models.is_empty();
        notes.push((false, COUNTED.into()));
        notes.extend(matches!(report.total.price(), Price::Known(_)).then(|| (false, TOO_LOW.into())));
        notes.extend((has_numbers && is_all).then(|| (false, DAYS.into())));
        let early: Vec<_> = self.span.early(&report.days).filter(|day| day.chats > 0).collect();
        if !early.is_empty() && (is_all || has_numbers) {
            let chats = is_all.then(|| early.iter().map(|day| day.chats).sum());
            let days: Vec<_> = early.iter().map(|day| day.date).collect();
            notes.push((false, early_note(chats, &days, self.span.first)));
        }
        if self.hides_profiles {
            notes.push((false, "Profiles that you hide in the list of chats aren't counted.".into()));
        }
        let notes = notes.into_iter().map(|(is_missing, text)| note(is_missing, text, theme));
        div().flex().flex_col().gap_2().children(notes)
    }

    fn models(&self, report: &Report, theme: Theme, cx: &mut App) -> Div {
        let rows = report.models.iter().enumerate().map(|(index, model)| {
            let provider = provider_name(Some(&model.provider), cx);
            let name = div()
                .flex()
                .flex_col()
                .child(div().truncate().child(model.name.clone()))
                .child(div().truncate().text_xs().text_color(theme.muted).child(provider.clone()));
            let about = format!("{}\n{provider}\n{}", model.name, exact(&model.used));
            row(("model", index), name, Ok(&model.used), &report.total, about, theme)
        });
        table("By model", "Model", rows.collect(), theme)
    }

    fn profiles(&self, report: &Report, theme: Theme) -> Div {
        let rows = report.places.iter().enumerate().map(|(index, place)| {
            let color = theme.tag(profile_hue(place.profile));
            let machine = place.machine.cloned();
            let about = [Some(place.profile.to_string()), machine.as_ref().map(SharedString::to_string)];
            let without =
                if place.is_asking { "Its numbers are still loading." } else { "Its numbers are missing." };
            let used = place.used.as_ref().map_or(without.into(), exact);
            let about = about.into_iter().flatten().chain([used]).collect::<Vec<_>>().join("\n");
            let name = div()
                .flex()
                .items_center()
                .gap_2()
                .child(beside_text().child(profile_dot(color)))
                .child(div().min_w_0().truncate().child(place.profile.clone()))
                .children(
                    machine.map(|it| div().min_w_0().truncate().text_xs().text_color(theme.faint).child(it)),
                );
            let used = place.used.as_ref().ok_or(if place.is_asking { "Loading" } else { "Missing" });
            row(("profile", index), name, used, &report.total, about, theme)
        });
        table("By profile", "Profile", rows.collect(), theme)
    }

    fn content(&self, report: &Report, theme: Theme, cx: &mut Context<Self>) -> Div {
        let page = column().flex().flex_col().gap_4();
        // They don't go by the period.
        let page = page.children(self.limits(theme));
        let page = page.children(self.provider.is_none().then(|| self.spent(theme)).flatten());
        let choices = div().flex().flex_wrap().items_center().gap_x_3().gap_y_2();
        let page = page.child(choices.child(self.periods(cx)).child(self.providers(cx)));
        let spent = self.is_openrouter().then(|| self.spent_first(theme, cx));
        let page = page.children(spent);
        if report.is_settled && report.models.is_empty() {
            let is_failed = !report.missing.is_empty();
            let provider = self.provider.as_ref().map(|slug| (slug, provider_name(Some(slug), cx)));
            let provider = provider.as_ref().map(|(slug, name)| (slug.as_ref(), name.as_ref()));
            let text = nothing_text(is_failed, provider);
            let retry = is_failed.then(|| {
                let retry = Button::new("retry").small().outline().label("Try again");
                div().flex().child(retry.on_click(cx.listener(|this, _, _, cx| this.refresh(cx))))
            });
            let text = div().text_color(theme.muted).child(text);
            return page.child(text).children(retry).child(self.notes(report, theme));
        }
        let has_places = self.machines.iter().map(|it| it.parts.len()).sum::<usize>() > 1;
        let has_places = has_places && !report.places.is_empty();
        page.child(self.figures(report, theme))
            .child(self.details(report, theme))
            .child(match self.provider.is_none() {
                true => self.chart(report, theme),
                false => div().text_xs().text_color(theme.muted).child(ONLY_FOR_ALL),
            })
            .map(|page| match report.is_settled {
                // The notes are the last, since they come and go.
                true => page
                    .child(self.models(report, theme, cx))
                    .children(has_places.then(|| self.profiles(report, theme)))
                    .child(self.notes(report, theme)),
                // These come together, or each answer would move what is below it.
                false => page.child(div().flex().justify_center().child(loader(16., theme.muted))),
            })
    }
}

/// The name of a chosen provider for people.
fn provider_name(provider: Option<&SharedString>, cx: &mut App) -> SharedString {
    match provider {
        None => "All providers".into(),
        Some(slug) if slug.is_empty() => "Provider not known".into(),
        Some(slug) => Limits::of(cx).read(cx).provider_name(slug).unwrap_or_else(|| slug.clone()),
    }
}

/// A small number below what it is.
pub fn detail(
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
        .child(div().text_xs().text_color(theme.muted).child(label.into()))
        .child(value)
}

/// The parts of a large number: its id, what it is, two lines about it, and its tooltip.
fn figure(
    id: &'static str,
    value: String,
    caption: &'static str,
    note: Option<String>,
    about: String,
) -> (&'static str, String, &'static str, Option<String>, String) {
    (id, value, caption, note, about)
}

fn price(used: &Use) -> String {
    match used.price() {
        Price::Nothing => "–".into(),
        Price::Unknown => "Unknown".into(),
        Price::Known(amount) => dollars(amount),
    }
}

fn exact_price(used: &Use) -> String {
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

/// A name and its numbers, which go below it if there is little space.
fn columns(name: Div, numbers: [Div; 3]) -> Div {
    let numbers = numbers.into_iter().zip(COLUMNS);
    let numbers = numbers.map(|(number, width)| {
        div().w(rems(width)).min_w_0().flex().justify_end().child(number.min_w_0().truncate())
    });
    let numbers = div().flex().gap_2().w(rems(NUMBERS_WIDTH)).max_w_full().ml_auto().children(numbers);
    div()
        .flex()
        .flex_wrap()
        .items_center()
        .gap_x_2()
        .child(name.flex_1().flex_basis(rems(NAME_WIDTH)).min_w_0())
        .child(numbers)
}

fn row(
    id: impl Into<ElementId>,
    name: Div,
    used: Result<&Use, &'static str>,
    total: &Use,
    about: String,
    theme: Theme,
) -> Stateful<Div> {
    let text = |text: String| div().child(text);
    let muted = |text: &'static str| div().text_color(theme.muted).child(text);
    let numbers = match used {
        Err(why) => [div(), muted(why), div()],
        Ok(used) => {
            let (price, share) = match used.price() {
                Price::Nothing => (muted("–"), muted("–")),
                Price::Unknown => (muted("Unknown"), muted("–")),
                Price::Known(amount) => (text(dollars(amount)), text(share(amount, total.cost))),
            };
            [text(short(used.tokens())), price, share]
        }
    };
    // Without the line, numbers that are below their name could belong to the next one.
    let line = div().absolute().top_0().left_2().right_2().h_px().bg(theme.border);
    columns(name, numbers)
        .relative()
        .child(line)
        .px_2()
        .py_1()
        .rounded_md()
        .id(id)
        .hover(|style| style.bg(theme.hover))
        .tooltip(title_tooltip(about.into()))
}

fn table(title: &'static str, name: &'static str, rows: Vec<Stateful<Div>>, theme: Theme) -> Div {
    let names =
        columns(div().child(name), ["Tokens", "API price", "Share of price"].map(|name| div().child(name)));
    let names = names.px_2().text_xs().text_color(theme.muted);
    // The rows have a space around them for the pointer.
    let rows = div().flex().flex_col().mx(rems(-0.5)).child(names).children(rows);
    div().flex().flex_col().gap_1().child(heading(title)).child(rows)
}

impl Render for Usage {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::of(cx);
        let report = self.report();
        let page = div().px_5().py_4().child(self.content(&report, theme, cx));
        let content = div().id("usage").flex_1().min_h_0().overflow_y_scroll().track_scroll(&self.scroll);
        let content = content.child(page);
        div().size_full().flex().flex_col().bg(theme.background).child(self.header(theme, cx)).child(content)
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
        let openrouter = Some(("openrouter", "OpenRouter"));
        assert_eq!(nothing_text(false, openrouter), "Hermes has no numbers for OpenRouter in this time");
        assert_eq!(nothing_text(true, openrouter), "There are no numbers");
        assert_eq!(nothing_text(false, None), "Nothing was used in this time");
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
