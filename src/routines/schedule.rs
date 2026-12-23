//! When a routine runs. Hermes takes a text for it, which this reads to say it in plain words and to know the next
//! run. A text that can't be read here can still be one for Hermes, which checks it when it is saved.

use jiff::{
    SignedDuration, Timestamp, ZonedDateTime,
    civil::{Date, DateTime},
    fmt::temporal::Pieces,
    tz::{Offset, TimeZone},
};

/// The days of a week as cron counts them.
pub const WEEKDAYS: [&str; 7] =
    ["Sunday", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday"];

const MONTHS: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];

/// How many days are looked at for the next run, so that a 29 February is found.
const DAYS_AHEAD: usize = 366 * 8 + 1;

/// More times or days than this in a row are easier to read as an expression.
const MOST_NAMED: usize = 4;

const MINUTES_A_DAY: i64 = 24 * 60;

#[derive(Clone, Debug, PartialEq)]
pub enum Schedule {
    Cron(Cron),
    /// Again and again after so many minutes.
    Every(i64),
    /// Once, so many minutes from now.
    After(i64),
    Once(Moment),
}

#[derive(Clone, Debug, PartialEq)]
pub enum Moment {
    At(Timestamp),
    /// What a clock shows, wherever Hermes runs it.
    Clock(DateTime),
}

/// A cron expression with five fields. Each has a bit for every value that it takes.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Cron {
    minutes: u64,
    hours: u64,
    days: u64,
    months: u64,
    /// Sunday is the first.
    weekdays: u64,
}

const ALL_HOURS: u64 = (1 << 24) - 1;
const ALL_DAYS: u64 = (1 << 32) - 2;
const ALL_MONTHS: u64 = (1 << 13) - 2;
const ALL_WEEKDAYS: u64 = (1 << 7) - 1;

fn values(bits: u64) -> Vec<usize> {
    (0..64).filter(|bit| bits & (1 << bit) != 0).collect()
}

/// Reads one field of a cron expression. Steps end at `last`, and single values can go up to `most`.
fn field(text: &str, first: u64, last: u64, most: u64, names: &[&str]) -> Option<u64> {
    let value = |text: &str| match text.parse::<u64>() {
        Ok(value) if (first..=most).contains(&value) => Some(value),
        Ok(_) => None,
        Err(_) => {
            let is_named = |name: &&str| name[..3].eq_ignore_ascii_case(text);
            names.iter().position(is_named).map(|index| index as u64 + first)
        }
    };
    let mut bits = 0;
    for part in text.split(',') {
        let (range, step) = match part.split_once('/') {
            Some((range, step)) => (range, Some(step.parse::<u64>().ok().filter(|step| *step > 0)?)),
            None => (part, None),
        };
        let (start, end) = match range.split_once('-') {
            _ if range == "*" => (first, last),
            Some((start, end)) => (value(start)?, value(end)?),
            // With a step, it goes on to the last value.
            None if step.is_some() => (value(range)?, last),
            None => (value(range)?, value(range)?),
        };
        // Hermes also takes ranges over the end. It reads one from a value to itself as all values, and has its own
        // way with steps that reach only one. All that is rare.
        let is_single = step.is_none() && range != "*" && !range.contains('-');
        let step = step.unwrap_or(1);
        if start > end || !is_single && start.saturating_add(step) > end {
            return None;
        }
        (start..=end).step_by(step as usize).for_each(|value| bits |= 1 << value);
    }
    Some(bits)
}

impl Cron {
    fn parse(text: &str) -> Option<Self> {
        let fields: Vec<_> = text.split_whitespace().collect();
        // A sixth one is for seconds, and those are rare.
        let [minutes, hours, days, months, weekdays] = fields[..] else { return None };
        // Sunday has two numbers.
        let week = field(weekdays, 0, 6, 7, &WEEKDAYS)?;
        let cron = Self {
            minutes: field(minutes, 0, 59, 59, &[])?,
            hours: field(hours, 0, 23, 23, &[])?,
            days: field(days, 1, 31, 31, &[])?,
            months: field(months, 1, 12, 12, &MONTHS)?,
            weekdays: (week | week >> 7) & ALL_WEEKDAYS,
        };
        // One of the two is enough if both are given, and for Hermes “1-31” is given, too.
        let is_all = |text: &str, bits: u64, all: u64| text != "*" && bits == all;
        let is_odd = is_all(days, cron.days, ALL_DAYS) && cron.weekdays != ALL_WEEKDAYS
            || is_all(weekdays, cron.weekdays, ALL_WEEKDAYS) && cron.days != ALL_DAYS;
        (!is_odd).then_some(cron)
    }

    fn is_on(&self, date: Date) -> bool {
        let day = self.days & (1 << date.day()) != 0;
        let weekday = self.weekdays & (1 << date.weekday().to_sunday_zero_offset()) != 0;
        let is_day = match (self.days == ALL_DAYS, self.weekdays == ALL_WEEKDAYS) {
            // One of the two is enough if both are given.
            (false, false) => day || weekday,
            _ => day && weekday,
        };
        is_day && self.months & (1 << date.month()) != 0
    }

    fn next(&self, after: Timestamp, zone: &TimeZone) -> Option<Timestamp> {
        let mut date = after.to_zoned_datetime(zone.clone()).date();
        for _ in 0..DAYS_AHEAD {
            if self.is_on(date) {
                for hour in values(self.hours) {
                    for minute in values(self.minutes) {
                        let time = date.at(hour as i8, minute as i8, 0, 0);
                        let time = zone.to_timestamp(time).ok()?;
                        if time > after {
                            return Some(time);
                        }
                    }
                }
            }
            date = date.tomorrow().ok()?;
        }
        None
    }

    /// The days in words, as they stand before and after the time. There are none if they are too complicated.
    fn days_in_words(&self) -> Option<(String, String)> {
        let same = |text: &str| Some((format!("Every {text}"), format!(", every {text}")));
        let days = values(self.days);
        let months = values(self.months);
        if self.days == ALL_DAYS && self.months == ALL_MONTHS {
            const WEEK: u64 = 0b011_1110;
            const WEEKEND: u64 = 0b100_0001;
            return match self.weekdays {
                ALL_WEEKDAYS => Some(("Every day".into(), String::new())),
                WEEK => Some(("Weekdays".into(), ", on weekdays".into())),
                WEEKEND => Some(("Weekends".into(), ", on weekends".into())),
                weekdays => {
                    let mut names: Vec<_> = values(weekdays).into_iter().map(|day| WEEKDAYS[day]).collect();
                    // Monday comes first for the reader.
                    let sundays = names.iter().take_while(|name| **name == WEEKDAYS[0]).count();
                    names.rotate_left(sundays);
                    match names[..] {
                        [day] => same(day),
                        _ => Some((list(&names), format!(", on {}", list(&names)))),
                    }
                }
            };
        }
        if self.weekdays != ALL_WEEKDAYS || days.len() > MOST_NAMED {
            return None;
        }
        let numbers: Vec<_> = days.iter().map(usize::to_string).collect();
        let numbers = list(&numbers);
        let on = match (&months[..], days.len()) {
            ([month], 1) => format!("{numbers} {}", MONTHS[month - 1]),
            _ if self.months != ALL_MONTHS => return None,
            (_, 1) => format!("day {numbers} of each month"),
            _ => format!("days {numbers} of each month"),
        };
        let yearly = if months.len() == 1 { "Every year on" } else { "On" };
        Some((format!("{yearly} {on}"), format!(", on {on}")))
    }

    fn words(&self) -> Option<String> {
        let (minutes, hours) = (values(self.minutes), values(self.hours));
        let (days, on_days) = self.days_in_words()?;
        let step = |values: &[usize], all: usize| match values {
            [0, step, ..] if all.is_multiple_of(*step) && values.len() == all / step => {
                values.iter().enumerate().all(|(index, value)| value / step == index).then_some(*step)
            }
            _ => None,
        };
        let is_row = hours.windows(2).all(|pair| pair[1] == pair[0] + 1);
        let at = |minute: usize| if minute > 0 { format!(" at minute {minute}") } else { String::new() };
        if self.hours == ALL_HOURS {
            let every = match (&minutes[..], step(&minutes, 60)) {
                (_, Some(1)) => "Every minute".into(),
                (_, Some(step)) => format!("Every {step} minutes"),
                ([minute], _) => format!("Every hour{}", at(*minute)),
                _ => return None,
            };
            return Some(format!("{every}{on_days}"));
        }
        let [minute] = minutes[..] else { return None };
        if hours.len() <= MOST_NAMED && !(is_row && hours.len() > 2) {
            let times: Vec<_> = hours.iter().map(|hour| clock(*hour, minute)).collect();
            return Some(format!("{days} at {}", list(&times)));
        }
        if let Some(step) = step(&hours, 24) {
            return Some(format!("Every {step} hours{}{on_days}", at(minute)));
        }
        let (first, last) = (hours.first()?, hours.last()?);
        is_row.then(|| {
            format!("Every hour from {} to {}{on_days}", clock(*first, minute), clock(*last, minute))
        })
    }
}

fn clock(hour: usize, minute: usize) -> String {
    format!("{hour:02}:{minute:02}")
}

/// Names in a row, with “and” before the last one.
fn list(names: &[impl AsRef<str>]) -> String {
    let names: Vec<_> = names.iter().map(AsRef::as_ref).collect();
    match &names[..] {
        [] => String::new(),
        [name] => (*name).into(),
        [names @ .., last] => format!("{} and {last}", names.join(", ")),
    }
}

/// Reads the time of a day, such as `9`, `09:30`, `9:30 pm` or `noon`.
pub fn parse_clock(text: &str) -> Option<(usize, usize)> {
    let text = text.to_lowercase().split_whitespace().collect::<String>();
    match text.as_str() {
        "noon" | "midday" => return Some((12, 0)),
        "midnight" => return Some((0, 0)),
        _ => {}
    }
    let (time, half) = match (text.strip_suffix("am"), text.strip_suffix("pm")) {
        (Some(time), _) => (time, Some(0)),
        (_, Some(time)) => (time, Some(12)),
        _ => (&*text, None),
    };
    let (hour, minute) = time.split_once(':').unwrap_or((time, "00"));
    let is_number = |text: &str| text.bytes().all(|byte| byte.is_ascii_digit());
    if !matches!(hour.len(), 1 | 2) || minute.len() != 2 || !is_number(hour) || !is_number(minute) {
        return None;
    }
    let (hour, minute) = (hour.parse::<usize>().ok()?, minute.parse::<usize>().ok()?);
    let hour = match half {
        Some(_) if !(1..=12).contains(&hour) => return None,
        Some(half) => hour % 12 + half,
        None => hour,
    };
    (hour < 24 && minute < 60).then_some((hour, minute))
}

/// Reads a time such as `30m`, `2 hours` or `day`, in minutes.
fn parse_duration(text: &str) -> Option<i64> {
    let text = text.trim().to_lowercase();
    let digits = text.bytes().take_while(u8::is_ascii_digit).count();
    let (count, unit) = text.split_at(digits);
    let minutes = match unit.trim() {
        "m" | "min" | "mins" | "minute" | "minutes" => 1,
        "h" | "hr" | "hrs" | "hour" | "hours" => 60,
        "d" | "day" | "days" => MINUTES_A_DAY,
        _ => return None,
    };
    let count = if count.is_empty() { 1 } else { count.parse::<i64>().ok()? };
    count.checked_mul(minutes).filter(|minutes| *minutes > 0)
}

/// Reads days and a time, such as `weekdays at 9am` or `monday, friday 14:00`.
fn parse_phrase(text: &str) -> Option<Cron> {
    let text = text.to_lowercase().replace(',', " ");
    let mut words = text.split_whitespace().peekable();
    let weekdays = match *words.peek()? {
        "day" | "daily" | "everyday" => Some(ALL_WEEKDAYS),
        "weekday" | "weekdays" => Some(0b011_1110),
        "weekend" | "weekends" => Some(0b100_0001),
        _ => None,
    };
    let weekdays = match weekdays {
        Some(weekdays) => {
            words.next();
            weekdays
        }
        None => {
            let mut weekdays = 0;
            while let Some(word) = words.peek() {
                let day = match *word {
                    "and" => None,
                    "tues" => Some(2),
                    "weds" => Some(3),
                    "thur" | "thurs" => Some(4),
                    word => {
                        let is_day =
                            |day: &&str| word.eq_ignore_ascii_case(day) || *word == day[..3].to_lowercase();
                        match WEEKDAYS.iter().position(is_day) {
                            Some(day) => Some(day),
                            None => break,
                        }
                    }
                };
                weekdays |= day.map_or(0, |day| 1 << day);
                words.next();
            }
            (weekdays != 0).then_some(weekdays)?
        }
    };
    words.next_if_eq(&"at");
    let (hour, minute) = parse_clock(&words.collect::<String>())?;
    Some(Cron { minutes: 1 << minute, hours: 1 << hour, days: ALL_DAYS, months: ALL_MONTHS, weekdays })
}

/// Reads a point in time as Hermes writes it, with the distance to UTC if there is one.
pub fn parse_time(text: &str) -> Option<(DateTime, Option<Offset>)> {
    let pieces = Pieces::parse(text.trim()).ok()?;
    let offset = pieces.offset().map(|offset| offset.to_numeric_offset());
    Some((pieces.date().to_datetime(pieces.time().unwrap_or_default()), offset))
}

impl Schedule {
    /// Reads a schedule in the order in which Hermes does.
    pub fn parse(text: &str) -> Option<Self> {
        let text = text.trim();
        let lower = text.to_lowercase();
        let every = lower.strip_prefix("every ");
        if let Some(cron) = parse_phrase(every.unwrap_or(&lower)) {
            return Some(Self::Cron(cron));
        }
        if let Some(every) = every {
            return parse_duration(every).map(Self::Every);
        }
        if text.split_whitespace().count() >= 5 {
            return Cron::parse(text).map(Self::Cron);
        }
        if let Some((time, offset)) = parse_time(text) {
            return Some(Self::Once(match offset {
                Some(offset) => Moment::At(offset.to_timestamp(time).ok()?),
                None => Moment::Clock(time),
            }));
        }
        match lower.strip_prefix("in ") {
            Some(duration) => parse_duration(duration).map(Self::After),
            None => parse_duration(&lower).map(Self::Every),
        }
    }

    /// Whether it says what a clock shows, so that it matters whose clock that is.
    pub fn is_clock(&self) -> bool {
        matches!(self, Self::Cron(_) | Self::Once(Moment::Clock(_)))
    }

    /// The first run after a point in time, if a new routine starts then.
    pub fn next(&self, after: Timestamp, zone: &TimeZone) -> Option<Timestamp> {
        let minutes = |minutes: i64| after.checked_add(SignedDuration::from_mins(minutes)).ok();
        match self {
            Self::Cron(cron) => cron.next(after, zone),
            Self::Every(every) => minutes(*every),
            Self::After(delay) => minutes(*delay),
            Self::Once(Moment::At(time)) => Some(*time).filter(|time| *time > after),
            Self::Once(Moment::Clock(time)) => zone.to_timestamp(*time).ok().filter(|time| *time > after),
        }
    }

    /// The schedule in plain words, if there are any. A point in time is said for the clock of the user.
    pub fn words(&self, user: &TimeZone) -> Option<String> {
        match self {
            Self::Cron(cron) => cron.words(),
            Self::Every(minutes) => Some(format!("Every {}", duration(*minutes, true))),
            Self::After(minutes) => Some(format!("Once, in {}", duration(*minutes, false))),
            Self::Once(Moment::At(time)) => {
                Some(format!("Once, {}", date_and_time(time.to_zoned_datetime(user.clone()).datetime())))
            }
            Self::Once(Moment::Clock(time)) => Some(format!("Once, {}", date_and_time(*time))),
        }
    }
}

/// So many minutes in the largest unit that fits. `is_every` leaves out a single one, as in “every hour”.
fn duration(minutes: i64, is_every: bool) -> String {
    let (count, unit) = match minutes {
        _ if minutes % MINUTES_A_DAY == 0 => (minutes / MINUTES_A_DAY, "day"),
        _ if minutes % 60 == 0 => (minutes / 60, "hour"),
        _ => (minutes, "minute"),
    };
    match count {
        1 if is_every => unit.into(),
        1 => format!("1 {unit}"),
        _ => format!("{count} {unit}s"),
    }
}

fn date_and_time(time: DateTime) -> String {
    let month = &MONTHS[time.month() as usize - 1][..3];
    let clock = clock(time.hour() as usize, time.minute() as usize);
    format!("{} {month} {} at {clock}", time.day(), time.year())
}

/// A point in time for a person, such as `Today at 14:00` or `Mon 3 Feb at 09:00`.
pub fn when(time: Timestamp, now: Timestamp, user: &TimeZone) -> String {
    let [time, now] = [time, now].map(|it| it.to_zoned_datetime(user.clone()).datetime());
    let clock = clock(time.hour() as usize, time.minute() as usize);
    let is = |date: Result<Date, jiff::Error>| date.is_ok_and(|date| date == time.date());
    if time.date() == now.date() {
        return format!("Today at {clock}");
    }
    if is(now.date().tomorrow()) {
        return format!("Tomorrow at {clock}");
    }
    if is(now.date().yesterday()) {
        return format!("Yesterday at {clock}");
    }
    if time.year() != now.year() {
        return date_and_time(time);
    }
    let weekday = &WEEKDAYS[time.weekday().to_sunday_zero_offset() as usize][..3];
    format!("{weekday} {} {} at {clock}", time.day(), &MONTHS[time.month() as usize - 1][..3])
}

/// How long it still takes, in a few characters, such as `in 5m` or `in 3d`.
pub fn until(time: Timestamp, now: Timestamp) -> String {
    match (time.as_second() - now.as_second()) / 60 {
        ..1 => "now".into(),
        minutes @ 1..60 => format!("in {minutes}m"),
        minutes @ 60..MINUTES_A_DAY => format!("in {}h", minutes / 60),
        minutes => format!("in {}d", minutes / MINUTES_A_DAY),
    }
}

/// The clock that Hermes runs a routine by.
#[derive(Clone, Debug, PartialEq)]
pub struct Clock {
    pub zone: TimeZone,
    /// What it is called, if it isn't the one of the user.
    pub name: Option<String>,
}

impl Clock {
    /// Finds the clock from the zone that the routine names. Without one, Hermes takes its own, which is only known
    /// by its distance to UTC in the `times` that it gave.
    pub fn find(named: Option<&str>, times: &[&str], user: &TimeZone, now: Timestamp) -> Self {
        let mine = || Self { zone: user.clone(), name: None };
        if let Some(named) = named.map(str::trim).filter(|name| !name.is_empty()) {
            let Ok(zone) = TimeZone::get(named) else {
                // Hermes knows a zone that this computer doesn't.
                return Self { zone: user.clone(), name: Some(named.into()) };
            };
            if is_alike(&zone, user, now) {
                return mine();
            }
            let place = named.rsplit('/').next().unwrap_or(named).replace('_', " ");
            return Self { zone, name: Some(format!("{place} time")) };
        }
        let offsets = times.iter().filter_map(|text| {
            let (time, offset) = parse_time(text)?;
            Some((offset?.to_timestamp(time).ok()?, offset?))
        });
        let offsets: Vec<_> = offsets.collect();
        let Some((_, offset)) = offsets.first() else { return mine() };
        if offsets.iter().all(|(time, offset)| user.to_offset(*time) == *offset) {
            return mine();
        }
        Self { zone: TimeZone::fixed(*offset), name: Some(offset_name(*offset)) }
    }
}

/// Whether two zones show the same time all year.
fn is_alike(one: &TimeZone, other: &TimeZone, now: Timestamp) -> bool {
    (0..12).all(|month| {
        let time = now.checked_add(SignedDuration::from_hours(month * 30 * 24));
        time.is_ok_and(|time| one.to_offset(time) == other.to_offset(time))
    })
}

fn offset_name(offset: Offset) -> String {
    let minutes = offset.seconds() / 60;
    let sign = if minutes < 0 { '−' } else { '+' };
    match (minutes.abs() / 60, minutes.abs() % 60) {
        (0, 0) => "UTC".into(),
        (hours, 0) => format!("UTC{sign}{hours}"),
        (hours, minutes) => format!("UTC{sign}{hours}:{minutes:02}"),
    }
}

/// The zone of this computer.
pub fn user_zone() -> TimeZone {
    TimeZone::system()
}

fn whole_minute(time: DateTime) -> DateTime {
    time.date().at(time.hour(), time.minute(), 0, 0)
}

/// What the form offers for a schedule.
#[derive(Clone, Debug, PartialEq)]
pub enum Simple {
    Daily {
        hour: usize,
        minute: usize,
    },
    /// The days as cron counts them.
    Weekly {
        days: [bool; 7],
        hour: usize,
        minute: usize,
    },
    Hourly {
        minute: usize,
    },
    Once(DateTime),
    /// Any text that Hermes takes.
    Custom(String),
}

impl Simple {
    /// Finds the fields for a schedule that Hermes has. A point in time is shown for the clock of the user, and
    /// without its seconds.
    pub fn from(text: &str, user: &TimeZone) -> Self {
        let custom = || Self::Custom(text.trim().to_owned());
        match Schedule::parse(text) {
            Some(Schedule::Once(Moment::At(time))) => {
                Self::Once(whole_minute(time.to_zoned_datetime(user.clone()).datetime()))
            }
            Some(Schedule::Once(Moment::Clock(time))) => Self::Once(whole_minute(time)),
            Some(Schedule::Cron(cron)) if cron.days == ALL_DAYS && cron.months == ALL_MONTHS => {
                match (&values(cron.minutes)[..], &values(cron.hours)[..]) {
                    ([minute], [hour]) if cron.weekdays == ALL_WEEKDAYS => {
                        Self::Daily { hour: *hour, minute: *minute }
                    }
                    ([minute], [hour]) => {
                        let days = std::array::from_fn(|day| cron.weekdays & (1 << day) != 0);
                        Self::Weekly { days, hour: *hour, minute: *minute }
                    }
                    ([minute], _) if cron.hours == ALL_HOURS && cron.weekdays == ALL_WEEKDAYS => {
                        Self::Hourly { minute: *minute }
                    }
                    _ => custom(),
                }
            }
            _ => custom(),
        }
    }

    /// The text for Hermes. A point in time gets the distance to UTC, so that it is the same for both.
    pub fn text(&self, user: &TimeZone) -> String {
        match self {
            Self::Daily { hour, minute } => format!("{minute} {hour} * * *"),
            Self::Weekly { days, hour, minute } => {
                let days = days.iter().enumerate().filter(|(_, is_on)| **is_on);
                let days: Vec<_> = days.map(|(day, _)| day.to_string()).collect();
                format!("{minute} {hour} * * {}", days.join(","))
            }
            Self::Hourly { minute } => format!("{minute} * * * *"),
            Self::Once(time) => {
                let zoned: Option<ZonedDateTime> = user.to_zoned_datetime(*time).ok();
                zoned.map_or_else(|| time.to_string(), |it| it.strftime("%Y-%m-%dT%H:%M:%S%:z").to_string())
            }
            Self::Custom(text) => text.trim().to_owned(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn zone(name: &str) -> TimeZone {
        TimeZone::get(name).unwrap()
    }

    fn at(text: &str) -> Timestamp {
        text.parse().unwrap()
    }

    fn words(text: &str) -> Option<String> {
        Schedule::parse(text)?.words(&TimeZone::UTC)
    }

    #[test]
    fn says_schedules_in_plain_words() {
        for (text, expected) in [
            ("0 9 * * *", "Every day at 09:00"),
            ("30 18 * * 1-5", "Weekdays at 18:30"),
            ("0 10 * * 0,6", "Weekends at 10:00"),
            ("0 10 * * sat,sun", "Weekends at 10:00"),
            ("0 9 * * MON", "Every Monday at 09:00"),
            ("0 9 * * 7", "Every Sunday at 09:00"),
            ("0 9 * * 0,1,3", "Monday, Wednesday and Sunday at 09:00"),
            ("0 9,18 * * *", "Every day at 09:00 and 18:00"),
            ("0 * * * *", "Every hour"),
            ("15 * * * *", "Every hour at minute 15"),
            ("*/15 * * * *", "Every 15 minutes"),
            ("* * * * *", "Every minute"),
            ("*/10 * * * 1-5", "Every 10 minutes, on weekdays"),
            ("0 */2 * * *", "Every 2 hours"),
            ("0 9-17 * * 1-5", "Every hour from 09:00 to 17:00, on weekdays"),
            ("0 8 1 * *", "On day 1 of each month at 08:00"),
            ("0 8 1,15 * *", "On days 1 and 15 of each month at 08:00"),
            ("0 8 24 12 *", "Every year on 24 December at 08:00"),
            ("every 30m", "Every 30 minutes"),
            ("2h", "Every 2 hours"),
            ("every hour", "Every hour"),
            ("every 90 minutes", "Every 90 minutes"),
            ("1d", "Every day"),
            ("in 1h", "Once, in 1 hour"),
            ("every monday 9am", "Every Monday at 09:00"),
            ("weekdays at 9:30pm", "Weekdays at 21:30"),
            ("every tues, thurs and sat at noon", "Tuesday, Thursday and Saturday at 12:00"),
            ("2026-02-03T14:00:00+00:00", "Once, 3 Feb 2026 at 14:00"),
            ("2026-02-03 14:00", "Once, 3 Feb 2026 at 14:00"),
        ] {
            assert_eq!(words(text).as_deref(), Some(expected), "{text}");
        }
    }

    #[test]
    fn leaves_what_is_too_complicated_as_it_is() {
        // These are fine for Hermes.
        for text in ["0 9 13 * 5", "0 9 1 1,2 *", "5,7 * * * *", "0 9 L * *", "0 9 * * 1 30"] {
            assert_eq!(words(text), None, "{text}");
        }
        for text in
            ["", "soon", "60 9 * * *", "0 9 * *", "every", "every banana", "0m", "25:00", "in 3 weeks"]
        {
            assert_eq!(Schedule::parse(text), None, "{text}");
        }
    }

    #[test]
    fn finds_the_next_run() {
        let next = |text: &str, after: &str, zone: &TimeZone| {
            Schedule::parse(text).unwrap().next(at(after), zone).map(|it| it.to_string())
        };
        let utc = &TimeZone::UTC;
        let is = |text: &str, after: &str, expected: &str| {
            assert_eq!(next(text, after, utc).as_deref(), Some(expected), "{text}");
        };
        is("0 9 * * *", "2026-02-03T08:59:59Z", "2026-02-03T09:00:00Z");
        is("0 9 * * *", "2026-02-03T09:00:00Z", "2026-02-04T09:00:00Z");
        is("0 9 * * 1", "2026-02-03T09:00:00Z", "2026-02-09T09:00:00Z");
        is("0 0 29 2 *", "2026-02-03T09:00:00Z", "2028-02-29T00:00:00Z");
        // With both, the 13th or a Friday is enough.
        is("0 9 13 * 5", "2026-10-10T00:00:00Z", "2026-10-13T09:00:00Z");
        is("0 9 13 * 5", "2026-10-13T10:00:00Z", "2026-10-16T09:00:00Z");
        is("every 30m", "2026-02-03T09:00:00Z", "2026-02-03T09:30:00Z");
        is("in 2h", "2026-02-03T09:00:00Z", "2026-02-03T11:00:00Z");
        assert_eq!(next("0 0 31 2 *", "2026-02-03T09:00:00Z", utc), None);
        assert_eq!(next("2026-02-03T14:00:00", "2026-02-03T15:00:00Z", utc), None);

        // It follows the clock of the zone, also when that changes for summer.
        let berlin = &zone("Europe/Berlin");
        let expected = Some("2026-03-28T08:00:00Z".to_owned());
        assert_eq!(next("0 9 * * *", "2026-03-27T09:00:00Z", berlin), expected);
        let expected = Some("2026-03-29T07:00:00Z".to_owned());
        assert_eq!(next("0 9 * * *", "2026-03-28T09:00:00Z", berlin), expected);
        let expected = Some("2026-02-03T13:00:00Z".to_owned());
        assert_eq!(next("2026-02-03T14:00:00", "2026-02-03T09:00:00Z", berlin), expected);
    }

    #[test]
    fn knows_whose_clock_it_is() {
        let (berlin, now) = (zone("Europe/Berlin"), at("2026-02-03T09:00:00Z"));
        let name = |named, times: &[&str]| Clock::find(named, times, &berlin, now).name;
        assert_eq!(name(Some("Europe/Berlin"), &[]), None);
        // It has another name, and shows the same.
        assert_eq!(name(Some("Europe/Paris"), &[]), None);
        assert_eq!(name(Some("Asia/Tokyo"), &[]).as_deref(), Some("Tokyo time"));
        assert_eq!(name(Some("America/New_York"), &[]).as_deref(), Some("New York time"));
        // The two are the same only in winter.
        assert_eq!(name(Some("Africa/Lagos"), &[]).as_deref(), Some("Lagos time"));
        assert_eq!(name(Some("Mars/Base"), &[]).as_deref(), Some("Mars/Base"));

        let summer = "2026-07-03T09:00:00.123456+02:00";
        assert_eq!(name(None, &["2026-02-04T09:00:00+01:00", summer]), None);
        assert_eq!(name(None, &["2026-02-04T08:00:00+00:00"]).as_deref(), Some("UTC"));
        assert_eq!(name(None, &["2026-02-04T08:00:00+05:30"]).as_deref(), Some("UTC+5:30"));
        assert_eq!(name(None, &["2026-02-04T08:00:00-08:00"]).as_deref(), Some("UTC−8"));
        assert_eq!(name(Some(" "), &["no time"]), None);
    }

    #[test]
    fn says_when_something_is() {
        let (berlin, now) = (zone("Europe/Berlin"), at("2026-02-03T09:00:00Z"));
        let is = |time: &str, expected: &str| assert_eq!(when(at(time), now, &berlin), expected);
        is("2026-02-03T13:00:00Z", "Today at 14:00");
        // It is the next day there already.
        is("2026-02-03T23:30:00Z", "Tomorrow at 00:30");
        is("2026-02-02T08:05:00Z", "Yesterday at 09:05");
        is("2026-02-09T08:00:00Z", "Mon 9 Feb at 09:00");
        is("2027-02-09T08:00:00Z", "9 Feb 2027 at 09:00");

        let second = |second: i64| Timestamp::from_second(second).unwrap();
        let until = |seconds: i64| until(second(1000 + seconds), second(1000));
        let texts = [-500, 59, 60, 3600, 7100, 90000].map(until);
        assert_eq!(texts, ["now", "now", "in 1m", "in 1h", "in 1h", "in 1d"]);
    }

    #[test]
    fn simple_schedules_go_there_and_back() {
        let berlin = zone("Europe/Berlin");
        let weekly =
            Simple::Weekly { days: [false, true, false, true, false, false, false], hour: 9, minute: 5 };
        for (text, expected) in [
            ("5 9 * * *", Simple::Daily { hour: 9, minute: 5 }),
            ("5 9 * * 1,3", weekly),
            ("15 * * * *", Simple::Hourly { minute: 15 }),
            ("2026-07-03T14:00:00+02:00", Simple::Once(jiff::civil::date(2026, 7, 3).at(14, 0, 0, 0))),
            ("0 9 1 * *", Simple::Custom("0 9 1 * *".into())),
            ("0 9,18 * * *", Simple::Custom("0 9,18 * * *".into())),
            ("every 30m", Simple::Custom("every 30m".into())),
            ("0 9 L * *", Simple::Custom("0 9 L * *".into())),
        ] {
            let simple = Simple::from(text, &berlin);
            assert_eq!(simple, expected, "{text}");
            assert_eq!(simple.text(&berlin), text);
        }
        assert_eq!(Simple::from("every monday 9am", &berlin).text(&berlin), "0 9 * * 1");
    }

    #[test]
    fn the_form_shows_no_seconds() {
        // Hermes keeps them for “in 2h”. With them, the form would look changed from the start.
        let berlin = zone("Europe/Berlin");
        let whole = Simple::Once(jiff::civil::date(2026, 7, 3).at(14, 0, 0, 0));
        assert_eq!(Simple::from("2026-07-03T14:00:37.123456+02:00", &berlin), whole);
        assert_eq!(Simple::from("2026-07-03T14:00:37", &berlin), whole);
    }

    #[test]
    fn reads_no_expression_in_another_way_than_hermes() {
        // Hermes reads these in its own way, which isn't the one that they seem to have.
        for text in [
            "0 9 1-31 * 1",
            "0 9 */1 * 1",
            "0 9 1 * 0-6",
            "0 9 1 * */1",
            "0 9 * * 6-6",
            "0 9 5-5 * *",
            "0 23/5 * * *",
            "59/5 * * * *",
            "0 9 * * 6/2",
        ] {
            assert_eq!(Schedule::parse(text), None, "{text}");
        }
        assert_eq!(words("0 9 * * 5/1").as_deref(), Some("Friday and Saturday at 09:00"));
        assert_eq!(words("0 9 * * 1/2").as_deref(), Some("Monday, Wednesday and Friday at 09:00"));
        assert_eq!(words("0 9 1-31 * *").as_deref(), Some("Every day at 09:00"));
    }

    #[test]
    fn reads_the_time_of_a_day() {
        let texts = ["9", "09:30", "9:30 PM", "12am", "12pm", "noon", "23:59"];
        let times = [(9, 0), (9, 30), (21, 30), (0, 0), (12, 0), (12, 0), (23, 59)];
        assert_eq!(texts.map(|text| parse_clock(text).unwrap()), times);
        for text in ["", "24:00", "9:5", "13pm", "0am", ":30", "9:60", "-1", "+9", "nine", "009"] {
            assert_eq!(parse_clock(text), None, "{text}");
        }
    }
}
