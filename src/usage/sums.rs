//! What the page of the usage counts: for which days, and what can be said about a price.

use gpui::SharedString;
use jiff::{ToSpan, ZonedDateTime, civil::Date};
use std::collections::HashMap;

const DAY: i64 = 24 * 60 * 60;

/// The most days that the page asks for. Hermes could look back further, but deletes older chats.
const MAX_DAYS: i64 = 90;

/// The chart leaves out the days before the first one with numbers if they are at least this many, and more than this
/// part of all.
const EMPTY_DAYS: usize = 3;
const EMPTY_PART: f32 = 0.25;

/// What the user can choose.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Period {
    #[default]
    ThisMonth,
    Days(u16),
}

impl Period {
    pub const ALL: [Self; 6] =
        [Self::ThisMonth, Self::Days(7), Self::Days(14), Self::Days(30), Self::Days(60), Self::Days(90)];

    pub fn label(self) -> SharedString {
        match self {
            Self::ThisMonth => "This month".into(),
            Self::Days(days) => format!("{days} days").into(),
        }
    }

    /// For where all of them don't fit beside each other.
    pub fn short_label(self) -> SharedString {
        match self {
            Self::ThisMonth => "Month".into(),
            Self::Days(days) => format!("{days}d").into(),
        }
    }
}

/// The time that all numbers of the page are for. Hermes counts back from now in whole days of 24 hours.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Span {
    /// How many of them it is asked for.
    pub days: i64,
    /// The first day that the user wants to see.
    pub first: Date,
    /// The day on which Hermes begins to count, somewhere in the middle of it.
    pub cutoff: Date,
    pub today: Date,
}

impl Span {
    /// A month needs enough days for its first chat, and so may get some of the evening before it.
    pub fn new(period: Period, now: &ZonedDateTime) -> Self {
        let today = now.date();
        let days = match period {
            Period::Days(days) => days.into(),
            Period::ThisMonth => {
                let start = today.first_of_month().to_zoned_datetime(now.time_zone().clone());
                // A day can have 25 hours, so the date alone doesn't say it.
                let seconds =
                    start.map_or(0, |start| now.timestamp().as_second() - start.timestamp().as_second());
                let days = seconds / DAY + i64::from(seconds % DAY > 0);
                days.max(today.day().into())
            }
        };
        let days = days.clamp(1, MAX_DAYS);
        let cutoff = now.checked_sub((days * 24).hours()).map_or(today, |start| start.date());
        let first = if period == Period::ThisMonth { today.first_of_month() } else { cutoff };
        Self { days, first, cutoff, today }
    }

    /// The days from before the period that are in the numbers nevertheless.
    pub fn early<'a>(&self, days: &'a [Day]) -> impl Iterator<Item = &'a Day> + use<'a> {
        let first = self.first;
        days.iter().filter(move |day| day.date < first)
    }

    /// All days for the chart, also those without use. The clock of a machine can be a day before or after this one.
    pub fn dates(&self, days: &[Day]) -> Vec<Date> {
        let start = days.iter().map(|day| day.date).fold(self.first, Date::min);
        let end = days.iter().map(|day| day.date).fold(self.today, Date::max);
        start.series(1.day()).take_while(|date| *date <= end).collect()
    }
}

/// Where the first numbers are, if they come so late that the chart would be empty for long before them. That says
/// nothing about the time before, since chats can be deleted.
pub fn since(dates: &[Date], days: &[Day]) -> Option<Date> {
    let first = days.iter().filter(|day| day.used != Use::default()).map(|day| day.date).min()?;
    let empty = dates.iter().filter(|date| **date < first).count();
    (empty >= EMPTY_DAYS && empty as f32 > dates.len() as f32 * EMPTY_PART).then_some(first)
}

/// Tokens, and what they would have cost.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Use {
    /// Without what was read from the cache.
    pub input: u64,
    pub cached: u64,
    pub output: u64,
    pub calls: u64,
    /// In dollars.
    pub cost: f64,
    /// The tokens for which there is no price.
    pub unpriced: u64,
}

/// What is known of a price.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Price {
    /// There are no tokens.
    Nothing,
    Unknown,
    /// It can leave out some of the tokens.
    Known(f64),
}

impl Use {
    /// Hermes says 0 for a price that it doesn't know, and nowhere that a model is free.
    pub fn new([input, cached, output, calls]: [u64; 4], cost: f64) -> Self {
        let unpriced = if cost > 0. { 0 } else { input + cached + output };
        Self { input, cached, output, calls, cost, unpriced }
    }

    pub fn tokens(&self) -> u64 {
        self.input + self.cached + self.output
    }

    pub fn add(&mut self, other: &Self) {
        self.input += other.input;
        self.cached += other.cached;
        self.output += other.output;
        self.calls += other.calls;
        self.cost += other.cost;
        self.unpriced += other.unpriced;
    }

    pub fn price(&self) -> Price {
        match (self.cost > 0., self.tokens()) {
            (true, _) => Price::Known(self.cost),
            (false, 0) => Price::Nothing,
            (false, _) => Price::Unknown,
        }
    }

    /// Whether this comes before another one: what cost more, and then what has more tokens.
    pub fn compare(&self, other: &Self) -> std::cmp::Ordering {
        other.cost.total_cmp(&self.cost).then(other.tokens().cmp(&self.tokens()))
    }
}

pub fn sum<'a>(uses: impl Iterator<Item = &'a Use>) -> Use {
    uses.fold(Use::default(), |mut total, it| {
        total.add(it);
        total
    })
}

/// A model of one provider. The provider is empty if Hermes doesn't name it.
#[derive(Clone, Debug, PartialEq)]
pub struct Model {
    pub name: SharedString,
    pub provider: SharedString,
    pub used: Use,
}

/// The provider of each model, as far as Hermes says it.
///
/// Hermes names none for the calls of its helpers, such as those that check approvals or find titles. If exactly one
/// provider has the same model, in any profile of any machine, they are counted there.
pub struct Owners(HashMap<SharedString, Option<SharedString>>);

impl Owners {
    pub fn new<'a>(models: impl Iterator<Item = &'a Model>) -> Self {
        let mut owners: HashMap<SharedString, Option<SharedString>> = HashMap::new();
        for model in models.filter(|model| !model.provider.is_empty()) {
            let owner = owners.entry(model.name.clone()).or_insert_with(|| Some(model.provider.clone()));
            if owner.as_ref() != Some(&model.provider) {
                *owner = None;
            }
        }
        Self(owners)
    }

    /// The provider that a row of Hermes counts for, or none if that isn't known.
    pub fn of<'a>(&'a self, model: &'a Model) -> Option<&'a SharedString> {
        match model.provider.is_empty() {
            true => self.0.get(&model.name)?.as_ref(),
            false => Some(&model.provider),
        }
    }
}

/// What Hermes counted without a provider that could be found.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Rest {
    pub used: Use,
    pub models: Vec<SharedString>,
}

/// The models that were used, and the rest. The same model of several profiles is one, and the largest comes first.
pub fn by_model<'a>(rows: impl Iterator<Item = &'a Model>, owners: &Owners) -> (Vec<Model>, Rest) {
    let (mut all, mut rest) = (Vec::<Model>::new(), Rest::default());
    for row in rows.filter(|row| row.used != Use::default()) {
        let Some(provider) = owners.of(row) else {
            rest.used.add(&row.used);
            if !rest.models.contains(&row.name) {
                rest.models.push(row.name.clone());
            }
            continue;
        };
        match all.iter_mut().find(|it| it.name == row.name && it.provider == *provider) {
            Some(same) => same.used.add(&row.used),
            None => all.push(Model { provider: provider.clone(), ..row.clone() }),
        }
    }
    all.sort_by(|one, other| one.used.compare(&other.used).then_with(|| one.name.cmp(&other.name)));
    (all, rest)
}

/// The providers of the models that were used. The one that was used most comes first.
pub fn by_provider(models: &[Model]) -> Vec<SharedString> {
    let mut all: Vec<(&SharedString, Use)> = Vec::new();
    for model in models {
        match all.iter_mut().find(|(provider, _)| *provider == &model.provider) {
            Some((_, used)) => used.add(&model.used),
            None => all.push((&model.provider, model.used)),
        }
    }
    all.sort_by(|one, other| one.1.compare(&other.1).then_with(|| one.0.cmp(other.0)));
    all.into_iter().map(|(provider, _)| provider.clone()).collect()
}

/// What the chats that began on a day used, without the helper work.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Day {
    pub date: Date,
    pub chats: u64,
    pub used: Use,
}

/// The days of several profiles together.
pub fn by_day<'a>(days: impl Iterator<Item = &'a Day>) -> Vec<Day> {
    let mut all: Vec<Day> = Vec::new();
    for day in days {
        match all.iter_mut().find(|it| it.date == day.date) {
            Some(same) => {
                same.chats += day.chats;
                same.used.add(&day.used);
            }
            None => all.push(*day),
        }
    }
    all
}

#[cfg(test)]
mod tests {
    use super::*;
    use jiff::civil::date;

    fn at(time: &str) -> ZonedDateTime {
        time.parse().unwrap()
    }

    fn used(tokens: u64, cost: f64) -> Use {
        Use::new([tokens, 0, 0, 1], cost)
    }

    fn day(date: Date, tokens: u64) -> Day {
        Day { date, chats: 1, used: used(tokens, 1.) }
    }

    /// When Hermes begins to count.
    fn start(period: Period, now: &str) -> (i64, ZonedDateTime) {
        let (span, now) = (Span::new(period, &at(now)), at(now));
        (span.days, now.checked_sub((span.days * 24).hours()).unwrap())
    }

    #[test]
    fn a_month_has_its_first_minute() {
        for (now, days, from) in [
            ("2026-12-25T16:40:00+01:00[Europe/Berlin]", 25, "2026-11-30T16:40:00+01:00[Europe/Berlin]"),
            ("2026-12-01T00:00:00+01:00[Europe/Berlin]", 1, "2026-11-30T00:00:00+01:00[Europe/Berlin]"),
            ("2026-12-01T00:00:01+01:00[Europe/Berlin]", 1, "2026-11-30T00:00:01+01:00[Europe/Berlin]"),
            // This month has an hour more than its days say, and 31 days would miss its first minutes.
            ("2026-10-31T23:30:00+01:00[Europe/Berlin]", 32, "2026-09-30T00:30:00+02:00[Europe/Berlin]"),
            // And this one has an hour less.
            ("2026-03-31T00:30:00+02:00[Europe/Berlin]", 31, "2026-02-27T23:30:00+01:00[Europe/Berlin]"),
        ] {
            let (asked, start) = start(Period::ThisMonth, now);
            assert_eq!((asked, &start), (days, &at(from)), "{now}");
            assert!(start <= at(now).first_of_month().unwrap().start_of_day().unwrap(), "{now}");
        }
        assert_eq!(start(Period::Days(90), "2026-12-25T16:40:00+01:00[Europe/Berlin]").0, 90);
    }

    #[test]
    fn says_what_is_from_before_the_month() {
        let now = at("2026-12-03T16:40:00+01:00[Europe/Berlin]");
        let days = [day(date(2026, 11, 30), 5), day(date(2026, 12, 2), 7)];
        let month = Span::new(Period::ThisMonth, &now);
        assert_eq!(month.early(&days).collect::<Vec<_>>(), [&days[0]]);
        assert_eq!(month.early(&days[1..]).count(), 0);
        // The start of the last days is wherever Hermes begins.
        assert_eq!(Span::new(Period::Days(7), &now).early(&days).count(), 0);
    }

    #[test]
    fn the_chart_has_all_days() {
        let now = at("2026-12-03T16:40:00+01:00[Europe/Berlin]");
        let dates = |period, days: &[Day]| {
            Span::new(period, &now).dates(days).iter().map(|date| date.day()).collect::<Vec<_>>()
        };
        assert_eq!(dates(Period::ThisMonth, &[]), [1, 2, 3]);
        assert_eq!(dates(Period::ThisMonth, &[day(date(2026, 12, 2), 7)]), [1, 2, 3]);
        // What is in the total is in the chart, also from the evening before and from a clock that is ahead.
        let days = [day(date(2026, 12, 4), 7), day(date(2026, 11, 30), 7)];
        assert_eq!(dates(Period::ThisMonth, &days), [30, 1, 2, 3, 4]);
        // The first of the last seven days began in the middle of one.
        assert_eq!(dates(Period::Days(7), &[]), [26, 27, 28, 29, 30, 1, 2, 3]);
        assert_eq!(dates(Period::Days(90), &[]).len(), 91);
    }

    #[test]
    fn the_chart_begins_where_the_numbers_do() {
        let now = at("2026-12-25T16:40:00+01:00[Europe/Berlin]");
        let begins = |period, days: &[Day]| since(&Span::new(period, &now).dates(days), days);
        let late = day(date(2026, 11, 28), 5);
        assert_eq!(begins(Period::Days(90), &[day(date(2026, 12, 3), 5), late]), Some(late.date));
        assert_eq!(begins(Period::Days(30), &[late]), None, "a few empty days hide nothing");
        assert_eq!(begins(Period::Days(90), &[day(date(2026, 10, 10), 5)]), None, "most of it is there");
        assert_eq!(begins(Period::Days(90), &[]), None);
        // A chat without an answer is a day without a bar.
        let idle = Day { date: date(2026, 9, 27), chats: 1, used: Use::default() };
        assert_eq!(begins(Period::Days(90), &[idle, late]), Some(late.date));
        assert_eq!(begins(Period::Days(7), &[day(date(2026, 12, 20), 5)]), None, "two of eight days");
        assert_eq!(begins(Period::Days(7), &[day(date(2026, 12, 23), 5)]), Some(date(2026, 12, 23)));
    }

    #[test]
    fn an_unknown_price_is_not_nothing() {
        assert_eq!(used(10, 0.).price(), Price::Unknown);
        assert_eq!(used(0, 0.).price(), Price::Nothing);
        let mut total = used(10, 2.);
        total.add(&used(30, 0.));
        assert_eq!(
            (total.price(), total.unpriced, total.tokens(), total.calls),
            (Price::Known(2.), 30, 40, 2)
        );
    }

    fn model(name: &'static str, provider: &'static str, tokens: u64, cost: f64) -> Model {
        let used = if tokens == 0 { Use::default() } else { used(tokens, cost) };
        Model { name: name.into(), provider: provider.into(), used }
    }

    fn names(models: &[Model]) -> Vec<(&str, &str, u64)> {
        models.iter().map(|it| (it.name.as_ref(), it.provider.as_ref(), it.used.tokens())).collect()
    }

    #[test]
    fn a_model_of_several_profiles_is_one() {
        let models = [
            model("grok", "xai", 900, 0.),
            model("opus", "anthropic", 10, 2.),
            model("gpt", "openai-codex", 1000, 0.),
            model("opus", "anthropic", 5, 3.),
            model("opus", "openrouter", 5, 1.),
        ];
        let (all, rest) = by_model(models.iter(), &Owners::new(models.iter()));
        // Another provider can have another price.
        let expected = [
            ("opus", "anthropic", 15),
            ("opus", "openrouter", 5),
            ("gpt", "openai-codex", 1000),
            ("grok", "xai", 900),
        ];
        assert_eq!((names(&all), rest), (expected.to_vec(), Rest::default()));
        assert_eq!(by_provider(&all), ["anthropic", "openrouter", "openai-codex", "xai"]);
    }

    /// Rows as Hermes has them, from several profiles.
    fn with_helpers() -> Vec<Model> {
        vec![
            model("opus", "anthropic", 10, 2.),
            model("opus", "", 7, 0.),
            // Two providers have it.
            model("haiku", "anthropic", 20, 1.),
            model("haiku", "openrouter", 30, 0.5),
            model("haiku", "", 4, 0.1),
            // None has it.
            model("glm", "", 3, 0.),
            model("glm", "", 2, 0.),
            // Only a chat without an answer says whose it is.
            model("grok", "xai", 0, 0.),
            model("grok", "", 5, 0.),
            model("unknown", "", 0, 0.),
        ]
    }

    #[test]
    fn calls_of_helpers_belong_to_the_only_provider_of_their_model() {
        let models = with_helpers();
        let (all, rest) = by_model(models.iter(), &Owners::new(models.iter()));
        let expected = [
            ("opus", "anthropic", 17),
            ("haiku", "anthropic", 20),
            ("haiku", "openrouter", 30),
            ("grok", "xai", 5),
        ];
        assert_eq!(names(&all), expected);
        assert_eq!((rest.used.tokens(), rest.models), (9, vec!["haiku".into(), "glm".into()]));
    }

    #[test]
    fn nothing_is_lost_or_counted_twice() {
        let models = with_helpers();
        let owners = Owners::new(models.iter());
        let (all, rest) = by_model(models.iter(), &owners);
        let is_same = |one: Use, other: Use| {
            assert!((one.cost - other.cost).abs() < 1e-9);
            assert_eq!(Use { cost: 0., ..one }, Use { cost: 0., ..other });
        };
        let whole = sum(models.iter().map(|it| &it.used));
        is_same(sum(all.iter().map(|it| &it.used).chain([&rest.used])), whole);
        // The same for each provider alone and the rest.
        let of = |provider: &SharedString| {
            let rows = models.iter().filter(|row| owners.of(row) == Some(provider));
            let (rows, rest) = by_model(rows, &owners);
            assert_eq!(rest, Rest::default());
            sum(rows.iter().map(|it| &it.used))
        };
        let parts: Vec<_> = by_provider(&all).iter().map(of).collect();
        assert_eq!(parts.len(), 3);
        is_same(sum(parts.iter().chain([&rest.used])), whole);
    }

    #[test]
    fn days_of_several_profiles_are_added() {
        let (one, other) = (date(2026, 12, 1), date(2026, 12, 2));
        let days = by_day([day(one, 1), day(other, 2), day(one, 4)].iter());
        assert_eq!(
            days.iter().map(|day| (day.chats, day.used.tokens())).collect::<Vec<_>>(),
            [(2, 5), (1, 2)]
        );
    }
}
