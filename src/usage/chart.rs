//! The days as bars, divided by profile. One canvas draws all of them, since 90 days of several profiles would be
//! hundreds of elements. Only what is under the pointer needs an element for each day.

use super::{
    Usage,
    page::{Report, exact_price, segments, small, titled},
    sums::{Day, Price, Use, by_day, since},
    words::{count, grouped, short},
};
use crate::{
    ago,
    routine::heading,
    settings::card,
    theme::{Theme, detail_line, loader, profile_dot, small_text_width},
};
use gpui::{
    AnyElement, AnyView, App, Bounds, Context, Corners, Div, FontWeight, Hsla, Pixels, SharedString,
    TextAlign, Window, canvas, div, fill, point, prelude::*, px, rems, size,
};
use gpui_kit::component::{
    Disableable, Selectable, Sizable,
    button::{Button, ButtonVariants},
    tooltip::Tooltip,
};
use jiff::civil::Date;
use std::{rc::Rc, time::Duration};

/// More profiles than this are one part of a bar.
const MAX_PARTS: usize = 5;

/// The space for the dates below the bars, and for one of them.
const DATES: f32 = 1.5;
const DATE: f32 = 5.5;

/// How much of its place a bar has, and the most that it can have, in rems.
const BAR_PART: f32 = 0.68;
const BAR_WIDTH: f32 = 1.75;

/// The days are close to each other, so what they say comes sooner than usual.
const DELAY: Duration = Duration::from_millis(120);

const ONLY_FOR_ALL: &str = "Hermes counts days and chats only for all providers together.";

/// What the bars show.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Measure {
    #[default]
    Price,
    Tokens,
}

impl Measure {
    fn of(self, used: &Use) -> f64 {
        match self {
            Self::Price => used.cost,
            Self::Tokens => used.tokens() as f64,
        }
    }

    /// The least that can be between two lines: a cent or a token.
    fn least(self) -> f64 {
        match self {
            Self::Price => 0.01,
            Self::Tokens => 1.,
        }
    }

    /// What stands beside the lines.
    fn labels(self, lines: &[f64]) -> Vec<SharedString> {
        let is_whole = lines.iter().all(|line| line.fract() == 0.);
        let label = |line: &f64| match self {
            Self::Price if is_whole => format!("${}", grouped(*line as u64)),
            Self::Price => format!("${line:.2}"),
            Self::Tokens => short(line.round() as u64),
        };
        lines.iter().map(|line| label(line).into()).collect()
    }
}

/// Two or three round values, the last of which no bar is above.
fn lines(most: f64, least: f64) -> Vec<f64> {
    let rough = (most / 3.).max(least);
    let unit = 10_f64.powf(rough.log10().floor());
    // A cent or a token has no parts.
    let is_whole = |step: &f64| (step / least - (step / least).round()).abs() < 1e-6;
    let steps = [1., 2., 2.5, 4., 5., 10.].map(|part| part * unit);
    let step = steps.into_iter().filter(is_whole).find(|step| *step >= rough * (1. - 1e-9));
    let step = step.unwrap_or(10. * unit);
    let count = ((most / step - 1e-9).ceil() as usize).clamp(2, 3);
    (1..=count).map(|line| line as f64 * step).collect()
}

/// How many days are from one date to the next, so that each has its space. The last day always has its date.
fn date_step(space: f32) -> usize {
    [1, 2, 3, 7, 14, 30].into_iter().find(|step| *step as f32 * space >= DATE).unwrap_or(30)
}

/// A profile, or the smallest ones together.
struct Part {
    name: SharedString,
    machine: Option<SharedString>,
    color: Hsla,
    days: Vec<Day>,
    total: f64,
}

impl Part {
    fn on(&self, date: Date) -> Option<&Day> {
        self.days.iter().find(|day| day.date == date)
    }
}

/// The largest first, and what is too small for a part of its own as the last.
fn largest(mut parts: Vec<Part>, others: Hsla) -> Vec<Part> {
    parts.sort_by(|one, other| other.total.total_cmp(&one.total).then_with(|| one.name.cmp(&other.name)));
    if parts.len() > MAX_PARTS {
        let small = parts.split_off(MAX_PARTS);
        parts.push(Part {
            name: "Others".into(),
            machine: None,
            color: others,
            days: by_day(small.iter().flat_map(|part| &part.days)),
            total: small.iter().map(|part| part.total).sum(),
        });
    }
    parts
}

struct Bar {
    day: Day,
    /// What it says besides its numbers.
    notes: Vec<&'static str>,
}

/// All that is needed for drawing, so that nothing is counted again under the pointer.
struct Chart {
    measure: Measure,
    parts: Vec<Part>,
    bars: Vec<Bar>,
    today: Date,
    lines: Vec<f64>,
    labels: Vec<SharedString>,
    has_unpriced: bool,
}

impl Usage {
    /// The days, or why there are none for the chosen provider. The width is that of the card, in rems.
    pub(super) fn chart(
        &self,
        report: &Report,
        width: f32,
        theme: Theme,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Div {
        if self.provider.is_some() {
            return card(theme).child(titled("By day", ONLY_FOR_ALL, theme));
        }
        let is_narrow = width < 50.;
        let (chart, since) = self.days(report, theme);
        let has_days = self.machines.iter().flat_map(|it| &it.parts).any(|part| part.days.is_some());
        let height = rems(if is_narrow { 13. } else { 17. });
        let nothing = |content: AnyElement| {
            let content = div().text_color(theme.muted).child(content);
            div().h(height).flex().items_center().justify_center().child(content)
        };
        let choices = [("Price", Measure::Price), ("Tokens", Measure::Tokens)].map(|(label, measure)| {
            let has_no_price = measure == Measure::Price && chart.measure != self.measure;
            Button::new(label)
                .ghost()
                .xsmall()
                .label(label)
                .selected(chart.measure == measure)
                .disabled(has_no_price)
                .when(has_no_price, |it| it.tooltip("Hermes knows no price for these days"))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.measure = measure;
                    cx.notify();
                }))
        });
        let since = since
            .map(|date| SharedString::from(format!("Hermes has numbers since {}", ago::day_and_month(date))));
        let legend = chart.parts.iter().filter(|_| chart.parts.len() > 1).map(|part| {
            let machine = part.machine.clone().map(|it| div().text_color(theme.faint).child(it));
            let name = div().min_w_0().truncate().child(part.name.clone());
            let entry = small(theme).flex().items_center().gap_1p5().child(profile_dot(part.color));
            entry.child(name).children(machine)
        });
        let legend = div().min_w_0().min_h(rems(1.)).flex().flex_wrap().gap_x_4().gap_y_1().children(legend);
        // Beside the title where there is space. Else its place is there from the start.
        let has_legend = self.machines.iter().map(|it| it.parts.len()).sum::<usize>() > 1;
        let (beside, below) = if is_narrow { (div(), has_legend.then_some(legend)) } else { (legend, None) };
        let since = since.map(|since| small(theme).flex_none().child(since));
        let (since, since_below) = if is_narrow { (None, since) } else { (since, None) };
        let head = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_x_4()
            .gap_y_2()
            .child(heading("By day"))
            .child(beside.flex_1())
            .children(since)
            .child(segments(choices, theme));
        let plot = match (has_days, chart.lines.is_empty()) {
            (false, _) if report.is_loading => nothing(loader(16., theme.muted).into_any_element()),
            (false, _) => nothing("The days are missing".into_any_element()),
            (true, true) if report.is_loading => nothing(loader(16., theme.muted).into_any_element()),
            (true, true) => nothing(
                match chart.measure {
                    Measure::Price if report.total.tokens() > 0 => "Hermes knows no price for these days",
                    _ => "Hermes has no numbers for these days",
                }
                .into_any_element(),
            ),
            (true, false) => draw(chart, theme, window).h(height),
        };
        card(theme).flex().flex_col().gap_3().child(head).children(below).children(since_below).child(plot)
    }

    fn days(&self, report: &Report, theme: Theme) -> (Chart, Option<Date>) {
        // Without any price, only the tokens are left.
        let has_no_price = !report.is_loading && report.total.price() == Price::Unknown;
        let measure = if has_no_price { Measure::Tokens } else { self.measure };
        let mut parts = Vec::new();
        for (index, machine) in self.machines.iter().enumerate() {
            for part in &machine.parts {
                let days: Vec<_> = part.days.iter().flatten().copied().collect();
                if days.iter().any(|day| day.used != Use::default()) {
                    parts.push(Part {
                        name: part.profile.text(),
                        machine: Some(machine.source.name.clone()),
                        color: self.color(index, &part.profile, theme),
                        total: days.iter().map(|day| measure.of(&day.used)).sum(),
                        days,
                    });
                }
            }
        }
        if let [part] = parts.as_mut_slice() {
            part.color = theme.accent;
        }
        // A name that is the same everywhere says nothing.
        if parts.windows(2).all(|both| both[0].machine == both[1].machine) {
            parts.iter_mut().for_each(|part| part.machine = None);
        }
        let days =
            by_day(self.machines.iter().flat_map(|it| &it.parts).filter_map(|it| it.days.as_ref()).flatten());
        let mut dates = self.span.dates(&days);
        // More can still come while it loads.
        let since = since(&dates, &days).filter(|_| !report.is_loading);
        dates.retain(|date| since.is_none_or(|since| *date >= since));
        let bars: Vec<_> = dates
            .into_iter()
            .map(|date| {
                let day = days.iter().find(|day| day.date == date).copied();
                let mut notes = Vec::new();
                if day.is_none() && !report.is_loading {
                    notes.push("No chat is known");
                }
                if date == self.span.cutoff {
                    notes.push("Only the end of this day is counted.");
                }
                if report.is_loading {
                    notes.push("Still loading");
                }
                Bar { day: day.unwrap_or(Day { date, chats: 0, used: Use::default() }), notes }
            })
            .collect();
        let most = bars.iter().map(|bar| measure.of(&bar.day.used)).fold(0., f64::max);
        let lines = if most > 0. { lines(most, measure.least()) } else { Vec::new() };
        let chart = Chart {
            measure,
            parts: largest(parts, theme.muted.opacity(0.5)),
            bars,
            today: self.span.today,
            labels: measure.labels(&lines),
            lines,
            has_unpriced: report.total.unpriced > 0,
        };
        (chart, since)
    }
}

/// The bars with their lines and dates, and a place for the pointer on each day.
fn draw(chart: Chart, theme: Theme, window: &Window) -> Div {
    let widths = chart.labels.iter().map(|label| small_text_width(label.clone(), None, window));
    let gutter = widths.fold(px(0.), Pixels::max) + rems(0.5).to_pixels(window.rem_size());
    let chart = Rc::new(chart);
    let day = |index: usize| {
        let chart = chart.clone();
        div()
            .id(("day", index))
            .flex_1()
            .min_w_0()
            .h_full()
            .hover(|style| style.bg(theme.hover.opacity(0.6)))
            .tooltip_show_delay(DELAY)
            .tooltip(move |window, cx| about(chart.clone(), index, theme, window, cx))
    };
    let days = div().absolute().top_0().right_0().left(gutter).bottom(rems(DATES)).flex();
    let days = days.children((0..chart.bars.len()).map(day));
    let bars =
        canvas(|_, _, _| {}, move |bounds, (), window, cx| paint(&chart, bounds, gutter, theme, window, cx));
    div().relative().w_full().child(days).child(bars.absolute().inset_0())
}

fn paint(
    chart: &Chart,
    all: Bounds<Pixels>,
    gutter: Pixels,
    theme: Theme,
    window: &mut Window,
    cx: &mut App,
) {
    let (rem, scale) = (window.rem_size(), window.scale_factor());
    // All bars are equally wide, and none is blurred.
    let snap = |length: Pixels| px((f32::from(length) * scale).round() / scale);
    let line = rems(1.).to_pixels(rem);
    let top = snap(all.top() + line / 2.);
    let bottom = snap(all.bottom() - rems(DATES).to_pixels(rem));
    let (left, right) = (all.left() + gutter, all.right());
    let hair = px(1. / scale).max(px(1.));
    let whole = f32::from(bottom - top);
    let Some(highest) = chart.lines.last() else { return };
    let height = |value: f64| px((value / highest) as f32 * whole);

    for (value, label) in chart.lines.iter().zip(&chart.labels) {
        let y = snap(bottom - height(*value));
        let across = Bounds::new(point(left, y), size(right - left, hair));
        window.paint_quad(fill(across, theme.border.opacity(0.5)));
        let label = detail_line(label.clone(), theme, window);
        let start = point(left - rems(0.5).to_pixels(rem) - label.width, y - line / 2.);
        label.paint(start, line, TextAlign::Left, None, window, cx).ok();
    }

    let space = (right - left) / chart.bars.len() as f32;
    let width = snap((space * BAR_PART).min(rems(BAR_WIDTH).to_pixels(rem))).max(hair);
    let middle = |index: usize| left + space * (index as f32 + 0.5);
    for (index, bar) in chart.bars.iter().enumerate() {
        let total = chart.measure.of(&bar.day.used);
        if total <= 0. {
            continue;
        }
        // A little is not nothing.
        let bar_height = height(total).max(px(2.));
        let x = snap(middle(index) - width / 2.);
        let mut below = 0.;
        let mut areas = Vec::new();
        for part in &chart.parts {
            let value = part.on(bar.day.date).map_or(0., |day| chart.measure.of(&day.used));
            let from = snap(bottom - bar_height * (below / total) as f32);
            below += value;
            let to = snap(bottom - bar_height * (below / total) as f32);
            if from - to >= hair {
                areas.push((from, to, part.color));
            }
        }
        let count = areas.len();
        for (index, (from, to, color)) in areas.into_iter().enumerate() {
            let is_top = index + 1 == count;
            // Something of the card is between two parts.
            let to = if is_top || from - to < hair * 3. { to } else { to + hair };
            let corner = if is_top { (width / 4.).min(px(3.)).min(from - to) } else { px(0.) };
            let area = Bounds::from_corners(point(x, to), point(x + width, from));
            let corners = Corners { top_left: corner, top_right: corner, ..Corners::default() };
            window.paint_quad(fill(area, color).corner_radii(corners));
        }
    }
    window.paint_quad(fill(Bounds::new(point(left, bottom), size(right - left, hair)), theme.border));

    let step = date_step(space / rem);
    let mut end = None;
    for index in (0..chart.bars.len()).rev().step_by(step) {
        let text = detail_line(ago::short_day(chart.bars[index].day.date, chart.today).into(), theme, window);
        // The dates at the ends stay in the card.
        let start = (middle(index) - text.width / 2.).min(right - text.width).max(left);
        if end.is_some_and(|end| start + text.width + rems(0.5).to_pixels(rem) > end) {
            break;
        }
        end = Some(start);
        text.paint(point(start, all.bottom() - line), line, TextAlign::Left, None, window, cx).ok();
    }
}

/// What a day says under the pointer: all of it, and the part of each profile.
fn about(chart: Rc<Chart>, index: usize, theme: Theme, window: &mut Window, cx: &mut App) -> AnyView {
    Tooltip::element(move |_, _| {
        let Bar { day, notes } = &chart.bars[index];
        let price = match exact_price(&day.used) {
            // Hermes gives one price for all models of a day.
            price if chart.has_unpriced && day.used.cost > 0. => {
                format!("{price}, without models of unknown price")
            }
            price => price,
        };
        let tokens = format!("{} tokens", grouped(day.used.tokens()));
        let numbers = match chart.measure {
            Measure::Price => [price, tokens],
            Measure::Tokens => [tokens, price],
        };
        let numbers = numbers.into_iter().filter(|line| !line.is_empty() && day.used != Use::default());
        let parts = chart.parts.iter().filter(|_| chart.parts.len() > 1).filter_map(|part| {
            let used = &part.on(day.date).filter(|day| day.used != Use::default())?.used;
            let value = match chart.measure {
                Measure::Price => super::page::price(used),
                Measure::Tokens => short(used.tokens()),
            };
            let machine = part.machine.clone().map(|it| div().text_xs().text_color(theme.faint).child(it));
            let name = div().flex().flex_1().items_center().gap_1p5().child(profile_dot(part.color));
            let name = name.child(part.name.clone()).children(machine);
            Some(div().flex().gap_4().child(name).child(value))
        });
        let parts: Vec<_> = parts.collect();
        let chats = (day.chats > 0).then(|| match day.chats {
            1 => "1 chat began".into(),
            chats => format!("{} chats began", count(chats)),
        });
        let notes = chats.into_iter().chain(notes.iter().map(|note| (*note).to_owned()));
        div()
            .flex()
            .flex_col()
            .gap_1()
            .max_w(rems(26.25))
            .child(div().font_weight(FontWeight::SEMIBOLD).child(ago::day(day.date, chart.today)))
            .children(numbers)
            .children((!parts.is_empty()).then(|| div().py_1().flex().flex_col().children(parts)))
            .children(notes.map(|note| div().text_xs().text_color(theme.muted).child(note)))
    })
    .build(window, cx)
}

#[cfg(test)]
mod tests {
    use super::*;
    use jiff::civil::date;

    #[test]
    fn the_lines_are_round_and_few() {
        assert_eq!(lines(140., 0.01), [50., 100., 150.]);
        assert_eq!(lines(110., 0.01), [40., 80., 120.]);
        assert_eq!(lines(16., 0.01), [10., 20.]);
        assert_eq!(lines(3e8, 1.), [1e8, 2e8, 3e8]);
        // No part of a cent or of a token.
        assert_eq!(lines(0.0004, 0.01), [0.01, 0.02]);
        assert_eq!([lines(1., 1.), lines(7., 1.)], [vec![1., 2.], vec![4., 8.]]);
        for most in 1..5000 {
            let (most, all) = (f64::from(most), lines(f64::from(most), 1.));
            assert!((2..=3).contains(&all.len()) && all[all.len() - 1] >= most, "{most}: {all:?}");
        }
    }

    #[test]
    fn all_labels_are_written_alike() {
        assert_eq!(Measure::Price.labels(&[50., 100.]), ["$50", "$100"]);
        assert_eq!(Measure::Price.labels(&[2.5, 5., 7.5]), ["$2.50", "$5.00", "$7.50"]);
        assert_eq!(Measure::Tokens.labels(&[2.5e8, 5e8, 1e9]), ["250M", "500M", "1B"]);
    }

    #[test]
    fn dates_have_their_space() {
        assert_eq!([10., 5., 2.3, 1.6, 0.7, 0.35, 0.1].map(date_step), [1, 2, 3, 7, 14, 30, 30]);
    }

    #[test]
    fn the_smallest_profiles_are_one_part() {
        let part = |index: u32| {
            let used = Use::new([10, 0, 0, 1], f64::from(index));
            let days = vec![Day { date: date(2026, 12, 1), chats: 1, used }];
            Part {
                name: index.to_string().into(),
                machine: None,
                color: Hsla::default(),
                days,
                total: used.cost,
            }
        };
        let of = |count| {
            let parts = largest((1..=count).map(part).collect(), Hsla::default());
            parts.iter().map(|it| (it.name.to_string(), it.total)).collect::<Vec<_>>()
        };
        assert_eq!(of(5).last(), Some(&("1".into(), 1.)));
        assert_eq!(
            (of(7).len(), of(7)[0].clone(), of(7)[5].clone()),
            (6, ("7".into(), 7.), ("Others".into(), 3.))
        );
        let others = largest((1..=7).map(part).collect(), Hsla::default()).pop().unwrap();
        assert_eq!((others.days.len(), others.days[0].used.cost), (1, 3.));
    }
}
