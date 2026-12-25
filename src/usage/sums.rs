//! What the page of the usage counts: for which days, and what can be said about a price.

use gpui::SharedString;
use jiff::{ToSpan, ZonedDateTime, civil::Date};

const DAY: i64 = 24 * 60 * 60;

/// The most days that Hermes looks back.
const MAX_DAYS: i64 = 365;

/// What the user can choose.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Period {
    #[default]
    ThisMonth,
    Days(u16),
}

impl Period {
    pub const ALL: [Self; 4] = [Self::ThisMonth, Self::Days(7), Self::Days(30), Self::Days(90)];

    pub fn label(self) -> SharedString {
        match self {
            Self::ThisMonth => "This month".into(),
            Self::Days(days) => format!("{days} days").into(),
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
    pub fn fill(&self, days: &[Day]) -> Vec<Day> {
        let start = days.iter().map(|day| day.date).fold(self.first, Date::min);
        let end = days.iter().map(|day| day.date).fold(self.today, Date::max);
        let dates = start.series(1.day()).take_while(|date| *date <= end);
        let day = |date| days.iter().find(|day| day.date == date).copied().unwrap_or_else(|| Day::new(date));
        dates.map(day).collect()
    }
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

/// The same model of several profiles is one, and the largest comes first.
pub fn by_model<'a>(models: impl Iterator<Item = &'a Model>) -> Vec<Model> {
    let mut all: Vec<Model> = Vec::new();
    for model in models {
        match all.iter_mut().find(|it| it.name == model.name && it.provider == model.provider) {
            Some(same) => same.used.add(&model.used),
            None => all.push(model.clone()),
        }
    }
    all.sort_by(|one, other| one.used.compare(&other.used).then_with(|| one.name.cmp(&other.name)));
    all
}

/// The providers of the models, and what each was used for. The largest comes first.
pub fn by_provider<'a>(models: impl Iterator<Item = &'a Model>) -> Vec<(SharedString, Use)> {
    let mut all: Vec<(SharedString, Use)> = Vec::new();
    for model in models {
        match all.iter_mut().find(|(provider, _)| *provider == model.provider) {
            Some((_, used)) => used.add(&model.used),
            None => all.push((model.provider.clone(), model.used)),
        }
    }
    // What has no provider is the last.
    let order = |(provider, _): &(SharedString, Use)| provider.is_empty();
    all.sort_by(|one, other| {
        let by_use = one.1.compare(&other.1).then_with(|| one.0.cmp(&other.0));
        order(one).cmp(&order(other)).then(by_use)
    });
    all
}

/// What the chats that began on a day used, without the helper work.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Day {
    pub date: Date,
    pub chats: u64,
    pub used: Use,
}

impl Day {
    fn new(date: Date) -> Self {
        Self { date, chats: 0, used: Use::default() }
    }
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
            Span::new(period, &now).fill(days).iter().map(|day| day.date.day()).collect::<Vec<_>>()
        };
        assert_eq!(dates(Period::ThisMonth, &[]), [1, 2, 3]);
        let days = [day(date(2026, 12, 2), 7)];
        assert_eq!(dates(Period::ThisMonth, &days), [1, 2, 3]);
        let filled = Span::new(Period::ThisMonth, &now).fill(&days);
        assert_eq!(filled.iter().map(|day| day.used.tokens()).collect::<Vec<_>>(), [0, 7, 0]);
        // What is in the total is in the chart, also from the evening before and from a clock that is ahead.
        let days = [day(date(2026, 12, 4), 7), day(date(2026, 11, 30), 7)];
        assert_eq!(dates(Period::ThisMonth, &days), [30, 1, 2, 3, 4]);
        // The first of the last seven days began in the middle of one.
        assert_eq!(dates(Period::Days(7), &[]), [26, 27, 28, 29, 30, 1, 2, 3]);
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

    #[test]
    fn a_model_of_several_profiles_is_one() {
        let model = |name: &'static str, provider: &'static str, tokens, cost| Model {
            name: name.into(),
            provider: provider.into(),
            used: used(tokens, cost),
        };
        let models = [
            model("grok", "xai", 900, 0.),
            model("opus", "anthropic", 10, 2.),
            model("opus", "", 10, 1.),
            model("gpt", "openai-codex", 1000, 0.),
            model("opus", "anthropic", 5, 3.),
        ];
        let all = by_model(models.iter());
        let names: Vec<_> = all.iter().map(|it| (it.name.as_ref(), it.provider.as_ref())).collect();
        // Another provider can have another price, and one without a name could be any.
        assert_eq!(names, [("opus", "anthropic"), ("opus", ""), ("gpt", "openai-codex"), ("grok", "xai")]);
        assert_eq!((all[0].used.tokens(), all[0].used.cost), (15, 5.));
        let providers = by_provider(models.iter());
        let names: Vec<_> = providers.iter().map(|(name, used)| (name.as_ref(), used.tokens())).collect();
        assert_eq!(names, [("anthropic", 15), ("openai-codex", 1000), ("xai", 900), ("", 10)]);
        assert_eq!(sum(all.iter().map(|it| &it.used)), sum(models.iter().map(|it| &it.used)));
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
