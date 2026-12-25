//! How the page of the usage looks.

use super::{
    Usage, UsageEvent,
    sums::{Day, Model, Period, Price, Use, by_day, by_model, sum},
    words::{cents, count, dollars, grouped, share, short},
};
use crate::{
    ago,
    chat::column,
    routine::heading,
    theme::{BAR_HEIGHT, Theme, beside_text, icon_slot, loader, profile_dot, profile_hue, title_tooltip},
};
use gpui::{
    AnyElement, Context, Div, ElementId, FontWeight, SharedString, Stateful, Window, div, prelude::*,
    relative, rems,
};
use gpui_kit::component::{
    Icon, IconName, Selectable, Sizable,
    button::{Button, ButtonVariants},
};

/// What a row of a table needs for its name, in rems, before its numbers go on a line of their own.
const NAME_WIDTH: f32 = 10.;
/// The columns of the tokens, the price and the share, with the spaces between them.
const COLUMNS: [f32; 3] = [4., 5., 3.];
const NUMBERS_WIDTH: f32 = 13.;

/// How many models a note names.
const MAX_NAMED: usize = 3;

const NO_BILL: &str = "This is not a bill, but what the tokens would have cost at the prices of the API. Only what ran \
    in Hermes is counted, and not other apps on the same plan, such as Claude Code.";
const WHOLE_CHATS: &str = "A chat counts in whole on the day it began, so work in one that began before this time \
    isn't counted.";
const NO_HELPERS: &str = "The days leave out helper work, such as titles and summaries.";

/// A profile and what it used, if that is known.
struct Place<'a> {
    machine: Option<&'a SharedString>,
    profile: &'a SharedString,
    used: Option<Use>,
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
}

impl Usage {
    fn report(&self) -> Report<'_> {
        let has_machines = self.machines.len() > 1;
        let parts = || self.machines.iter().flat_map(|machine| &machine.parts);
        let models = by_model(parts().filter_map(|part| part.models.as_ref()).flat_map(|it| &it.models));
        let places = self.machines.iter().flat_map(|machine| {
            machine.parts.iter().map(move |part| Place {
                machine: has_machines.then_some(&machine.source.name),
                profile: &part.profile,
                used: part.models.as_ref().map(|it| sum(it.models.iter().map(|model| &model.used))),
            })
        });
        let mut places: Vec<_> = places.collect();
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
                _ if !source.is_listed => Some("Its profiles aren't known yet."),
                _ => None,
            };
            let has_all = source.is_listed && machine.parts.iter().all(|part| part.models.is_some());
            if let Some(why) = why {
                // What was read before the connection was lost is still right, and all that is hidden isn't missed.
                if !has_all {
                    missing.push(format!("The numbers of {name} are missing. {why}"));
                }
                continue;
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
        Report {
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
        let status = self.is_loading().then(|| {
            let count = parts().filter(|part| !part.is_asking).count();
            format!("Loading… {count} of {} profiles", parts().count())
        });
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

    /// The price and the tokens of everything. They have the same height from the start.
    fn figures(&self, report: &Report, theme: Theme) -> Div {
        let total = &report.total;
        let has_any = !report.models.is_empty() || self.is_settled;
        let state = match (self.is_loading() && !self.is_settled, report.missing.is_empty()) {
            (true, _) => Some("so far"),
            (false, false) => Some("not complete"),
            (false, true) => None,
        };
        let leaves_out = (total.unpriced > 0 && total.price() != Price::Unknown)
            .then(|| format!("Without {} tokens of unknown price", short(total.unpriced)));
        let price = figure("price", price(total), "At API prices, and not a bill", leaves_out, exact(total));
        let written = "Without those written to the cache";
        let about =
            "Hermes doesn't say how many tokens were written to the cache. Their price is in the price.";
        let about = format!("{} tokens\n{about}", grouped(total.tokens()));
        let tokens = format!("{} tokens", short(total.tokens()));
        let tokens = figure("tokens", tokens, "Read and written by the models", Some(written.into()), about);
        let draw = |(id, value, caption, note, about): (
            &'static str,
            String,
            &'static str,
            Option<String>,
            String,
        )| {
            let value = match has_any {
                true => div().min_w_0().truncate().text_xl().child(value).into_any_element(),
                false => loader(16., theme.muted).into_any_element(),
            };
            let state = state.filter(|_| has_any);
            let state = state.map(|it| div().flex_none().text_xs().text_color(theme.warning).child(it));
            let line =
                || div().h(rems(1.)).truncate().text_xs().line_height(rems(1.)).text_color(theme.muted);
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
        div().flex().flex_wrap().gap_x_5().gap_y_3().child(draw(price)).child(draw(tokens))
    }

    fn details(&self, report: &Report, theme: Theme) -> Div {
        let total = &report.total;
        let has_any = !report.models.is_empty() || self.is_settled;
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
        let detail = |(label, (value, about)): (&'static str, (String, String))| {
            div()
                .id(label)
                .flex_none()
                .min_w(rems(5.))
                .flex()
                .flex_col()
                .when(has_any, |it| it.tooltip(title_tooltip(about.into())))
                .child(div().text_xs().text_color(theme.muted).child(label))
                .child(if has_any { value } else { "…".into() })
        };
        div().flex().flex_wrap().gap_x_5().gap_y_2().children(details.map(detail))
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
                .tooltip(title_tooltip(self.about_day(day, has_unpriced).into()))
                .children(bar)
        };
        let frame = div().relative().h(rems(9.)).w_full().flex();
        let nothing = |content: AnyElement| {
            div().size_full().flex().items_center().justify_center().text_color(theme.muted).child(content)
        };
        let frame = match has_days {
            true => frame.children(days.iter().enumerate().map(bar)),
            false if self.is_loading() => frame.child(nothing(loader(16., theme.muted).into_any_element())),
            false => frame.child(nothing("The days are missing".into_any_element())),
        };
        let line = div().absolute().bottom_0().left_0().right_0().h_px().bg(theme.border);
        let small = || div().text_xs().text_color(theme.muted);
        let day = |day: Option<&Day>| day.map(|day| ago::day(day.date, self.span.today));
        let ends = small().flex().justify_between().children(day(days.first())).children(day(days.last()));
        let most = has_days.then(|| format!("Most in a day: {}", short(most)));
        let title = div().flex().flex_wrap().items_center().justify_between().gap_x_2();
        div()
            .flex()
            .flex_col()
            .gap_1()
            .child(title.child(heading("Tokens by day")).child(small().h(rems(1.)).children(most)))
            .child(frame.child(line))
            .child(ends)
            .child(small().pt_1().child(format!("{WHOLE_CHATS} {NO_HELPERS}")))
    }

    fn about_day(&self, day: &Day, has_unpriced: bool) -> String {
        let mut lines = vec![ago::day(day.date, self.span.today)];
        match day.used.tokens() {
            0 if day.chats == 0 => lines.push("No chat began".into()),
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
        lines.retain(|line| !line.is_empty());
        lines.join("\n")
    }

    /// What the numbers leave out, and what they have too many.
    fn notes(&self, report: &Report, theme: Theme) -> Option<Div> {
        let mut notes: Vec<(bool, String)> = Vec::new();
        notes.extend(report.missing.iter().chain(&report.missing_days).map(|text| (true, text.clone())));
        let unpriced: Vec<_> = report.models.iter().filter(|model| model.used.unpriced > 0).collect();
        if !unpriced.is_empty() {
            let mut names: Vec<_> = unpriced.iter().take(MAX_NAMED).map(|it| it.name.to_string()).collect();
            if unpriced.len() > MAX_NAMED {
                names.push(format!("{} more", unpriced.len() - MAX_NAMED));
            }
            let end = names.pop().unwrap_or_default();
            let names = if names.is_empty() { end } else { format!("{} and {end}", names.join(", ")) };
            let tokens = short(report.total.unpriced);
            // Without any price, there is nothing that could leave them out.
            let end = if report.total.price() == Price::Unknown { "" } else { " The price leaves them out." };
            notes.push((false, format!("Hermes knows no price for {tokens} tokens of {names}.{end}")));
        }
        let early: Vec<_> = self.span.early(&report.days).filter(|day| day.chats > 0).collect();
        if let Some(day) = early.iter().map(|day| day.date).min() {
            let chats: u64 = early.iter().map(|day| day.chats).sum();
            let tokens = short(early.iter().map(|day| day.used.tokens()).sum());
            let chats = if chats == 1 { "1 chat".into() } else { format!("{} chats", grouped(chats)) };
            let day = ago::day(day, self.span.today);
            notes.push((
                false,
                format!("The numbers have {chats} too many, from the end of {day}, with at least {tokens} tokens. Hermes counts back in whole days."),
            ));
        }
        if self.hides_profiles {
            notes.push((false, "Profiles that you hide in the list of chats aren't counted.".into()));
        }
        let note = |(is_missing, text): (bool, String)| {
            let icon = if is_missing { IconName::TriangleAlert } else { IconName::Info };
            let color = if is_missing { theme.warning } else { theme.muted };
            div()
                .flex()
                .gap_2()
                .text_xs()
                .child(icon_slot().h(rems(1.)).child(Icon::new(icon).xsmall().text_color(color)))
                .child(div().flex_1().min_w_0().text_color(theme.text).child(text))
        };
        (!notes.is_empty()).then(|| div().flex().flex_col().gap_2().children(notes.into_iter().map(note)))
    }

    fn models(&self, report: &Report, theme: Theme) -> Div {
        let rows = report.models.iter().enumerate().map(|(index, model)| {
            let provider = match model.provider.is_empty() {
                true => "Provider not known".into(),
                false => model.provider.clone(),
            };
            let name = div()
                .flex()
                .flex_col()
                .child(div().truncate().child(model.name.clone()))
                .child(div().truncate().text_xs().text_color(theme.muted).child(provider.clone()));
            let about = format!("{}\n{provider}\n{}", model.name, exact(&model.used));
            row(("model", index), name, Some(&model.used), &report.total, about, theme)
        });
        table("By model", "Model", rows.collect(), theme)
    }

    fn profiles(&self, report: &Report, theme: Theme) -> Div {
        let rows = report.places.iter().enumerate().map(|(index, place)| {
            let color = theme.tag(profile_hue(place.profile));
            let machine = place.machine.cloned();
            let about = [Some(place.profile.to_string()), machine.as_ref().map(SharedString::to_string)];
            let used = place.used.as_ref().map_or("Its numbers are missing.".into(), exact);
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
            row(("profile", index), name, place.used.as_ref(), &report.total, about, theme)
        });
        table("By profile", "Profile", rows.collect(), theme)
    }

    fn content(&self, report: &Report, theme: Theme, cx: &mut Context<Self>) -> Div {
        let page = column().flex().flex_col().gap_4();
        // The limits of the plans will come here, above the period, since they don't go by it.
        let page = page.child(self.periods(cx));
        if self.is_settled && report.models.is_empty() {
            let is_failed = !report.missing.is_empty();
            let text = if is_failed { "There are no numbers" } else { "Nothing was used in this time" };
            let retry = is_failed.then(|| {
                let retry = Button::new("retry").small().outline().label("Try again");
                div().flex().child(retry.on_click(cx.listener(|this, _, _, cx| this.refresh(cx))))
            });
            let text = div().text_color(theme.muted).child(text);
            return page.child(text).children(self.notes(report, theme)).children(retry);
        }
        let has_places = report.places.len() > 1;
        page.child(self.figures(report, theme))
            .child(self.details(report, theme))
            .child(div().text_xs().text_color(theme.muted).child(NO_BILL))
            .child(self.chart(report, theme))
            .map(|page| match self.is_settled {
                true => page
                    .children(self.notes(report, theme))
                    .child(self.models(report, theme))
                    .children(has_places.then(|| self.profiles(report, theme))),
                // These come together, or each answer would move what is below it.
                false => page.child(div().flex().justify_center().child(loader(16., theme.muted))),
            })
    }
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
    used: Option<&Use>,
    total: &Use,
    about: String,
    theme: Theme,
) -> Stateful<Div> {
    let text = |text: String| div().child(text);
    let muted = |text: &'static str| div().text_color(theme.muted).child(text);
    let numbers = match used {
        None => [div(), muted("Missing"), div()],
        Some(used) => {
            let (price, share) = match used.price() {
                Price::Nothing => (muted("–"), muted("–")),
                Price::Unknown => (muted("Unknown"), muted("–")),
                Price::Known(amount) => (text(dollars(amount)), text(share(amount, total.cost))),
            };
            [text(short(used.tokens())), price, share]
        }
    };
    columns(name, numbers)
        .px_2()
        .py_1()
        .rounded_md()
        .id(id)
        .hover(|style| style.bg(theme.hover))
        .tooltip(title_tooltip(about.into()))
}

fn table(title: &'static str, name: &'static str, rows: Vec<Stateful<Div>>, theme: Theme) -> Div {
    let names = columns(div().child(name), ["Tokens", "Price", "Share"].map(|name| div().child(name)));
    let names = names.px_2().text_xs().text_color(theme.muted);
    // The rows have a space around them for the pointer.
    let rows = div().flex().flex_col().mx(rems(-0.5)).child(names).children(rows);
    div().flex().flex_col().gap_1().child(heading(title)).child(rows)
}

impl Render for Usage {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::of(cx);
        let report = self.report();
        let content = div().px_5().py_4().child(self.content(&report, theme, cx));
        let content = div().id("usage").flex_1().min_h_0().overflow_y_scroll().child(content);
        div().size_full().flex().flex_col().bg(theme.background).child(self.header(theme, cx)).child(content)
    }
}
