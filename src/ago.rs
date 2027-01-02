//! How the app writes times and days.

use jiff::{
    Timestamp, ZonedDateTime,
    civil::{Date, DateTime},
    tz::TimeZone,
};
use std::{
    ops::Range,
    time::{SystemTime, UNIX_EPOCH},
};

/// The days of a week as cron counts them.
pub const WEEKDAYS: [&str; 7] =
    ["Sunday", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday"];

pub const MONTHS: [&str; 12] = [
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

/// The current time in seconds since the Unix epoch, as the gateway counts it.
pub fn now() -> f64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0., |it| it.as_secs_f64())
}

/// Whole minutes, hours or days, such as `5m`, `3h` or `12d`.
pub fn ago(then: f64, now: f64) -> String {
    // The gateway's clock can be a little ahead of ours.
    let minutes = ((now - then).max(0.) / 60.) as u64;
    match minutes {
        0 => "now".into(),
        1..60 => format!("{minutes}m"),
        60..1440 => format!("{}h", minutes / 60),
        _ => format!("{}d", minutes / 1440),
    }
}

/// The zone of this computer.
pub fn user_zone() -> TimeZone {
    TimeZone::system()
}

pub fn clock(hour: usize, minute: usize) -> String {
    format!("{hour:02}:{minute:02}")
}

pub fn date_and_time(time: DateTime) -> String {
    let month = &MONTHS[time.month() as usize - 1][..3];
    let clock = clock(time.hour() as usize, time.minute() as usize);
    format!("{} {month} {} at {clock}", time.day(), time.year())
}

/// From the start of a day of this computer to the start of the next one, in seconds since the Unix epoch. When the clocks
/// change, it has 23 or 25 hours.
pub fn today(now: Timestamp, user: &TimeZone) -> Range<f64> {
    let day = now.to_zoned_datetime(user.clone());
    let start = day.start_of_day();
    let end = day.tomorrow().and_then(|it| it.start_of_day());
    let second = |time: Result<ZonedDateTime, jiff::Error>, otherwise: f64| {
        time.map_or(otherwise, |it| it.timestamp().as_second() as f64)
    };
    // The calendar of `jiff` ends in the year 9999.
    second(start, f64::MIN)..second(end, f64::MAX)
}

/// The time of day of a point in time, such as `22:41`.
pub fn time_of_day(time: Timestamp, user: &TimeZone) -> String {
    let time = time.to_zoned_datetime(user.clone());
    clock(time.hour() as usize, time.minute() as usize)
}

/// All about when something was: `3 min ago · Wednesday, 30 December 2026 at 22:41`.
pub fn moment(time: Timestamp, now: Timestamp, user: &TimeZone) -> String {
    // The gateway's clock can be a little ahead of ours.
    let minutes = (now.as_second() - time.as_second()).max(0) / 60;
    let ago = match minutes {
        0 => "Just now".into(),
        1..60 => format!("{minutes} min ago"),
        60..1440 => format!("{} h ago", minutes / 60),
        1440..2880 => "1 day ago".into(),
        _ => format!("{} days ago", minutes / 1440),
    };
    let date = time.to_zoned_datetime(user.clone()).date();
    let weekday = WEEKDAYS[date.weekday().to_sunday_zero_offset() as usize];
    let month = MONTHS[date.month() as usize - 1];
    let clock = time_of_day(time, user);
    format!("{ago} · {weekday}, {} {month} {} at {clock}", date.day(), date.year())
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
    format!("{} at {clock}", weekday_and_day(time.date()))
}

/// A day for a person, such as `Today` or `Mon 3 Feb`.
pub fn day(date: Date, today: Date) -> String {
    if date == today {
        return "Today".into();
    }
    if today.yesterday().is_ok_and(|yesterday| date == yesterday) {
        return "Yesterday".into();
    }
    weekday_and_day(date)
}

fn weekday_and_day(date: Date) -> String {
    let weekday = &WEEKDAYS[date.weekday().to_sunday_zero_offset() as usize][..3];
    format!("{weekday} {}", day_and_month(date))
}

/// A day in the middle of a sentence, such as `3 Feb`.
pub fn day_and_month(date: Date) -> String {
    format!("{} {}", date.day(), &MONTHS[date.month() as usize - 1][..3])
}

/// A day with its year, such as `3 Feb 2026`.
pub fn day_and_year(date: Date) -> String {
    format!("{} {}", day_and_month(date), date.year())
}

/// A day beside others, such as `Today` or `3 Feb`.
pub fn short_day(date: Date, today: Date) -> String {
    if date == today { "Today".into() } else { day_and_month(date) }
}

/// How long it still takes, in a few characters, such as `in 5m` or `in 3d`.
pub fn until(time: Timestamp, now: Timestamp) -> String {
    match (time.as_second() - now.as_second()) / 60 {
        ..1 => "now".into(),
        minutes @ 1..60 => format!("in {minutes}m"),
        minutes @ 60..1440 => format!("in {}h", minutes / 60),
        minutes => format!("in {}d", minutes / 1440),
    }
}

/// When something is over that takes up to a month, in the middle of a sentence: `in 2h 40m`, `tomorrow`, `Tuesday` or
/// `3 Feb`.
pub fn until_reset(time: Timestamp, now: Timestamp, user: &TimeZone) -> String {
    let minutes = ((time.as_second() - now.as_second()) / 60).max(1);
    match (minutes / 60, minutes % 60) {
        (0, minutes) => return format!("in {minutes}m"),
        (hours @ 1..24, 0) => return format!("in {hours}h"),
        (hours @ 1..24, minutes) => return format!("in {hours}h {minutes}m"),
        _ => {}
    }
    let [day, today] = [time, now].map(|it| it.to_zoned_datetime(user.clone()).date());
    match (day - today).get_days() {
        1 => "tomorrow".into(),
        2..7 => WEEKDAYS[day.weekday().to_sunday_zero_offset() as usize].into(),
        _ => day_and_month(day),
    }
}

/// How long something still has, after its name: `2h 40m left`, or `until Friday`.
pub fn left(time: Timestamp, now: Timestamp, user: &TimeZone) -> String {
    let until = until_reset(time, now, user);
    match until.strip_prefix("in ") {
        Some(span) => format!("{span} left"),
        None => format!("until {until}"),
    }
}

/// When something that is all used is there again: `back in 2h 40m`, or `back Friday`.
pub fn back(time: Timestamp, now: Timestamp, user: &TimeZone) -> String {
    format!("back {}", until_reset(time, now, user))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picks_the_largest_unit() {
        let after = |seconds: f64| ago(1_000_000., 1_000_000. + seconds);
        assert_eq!(after(-5.), "now");
        assert_eq!(after(59.), "now");
        assert_eq!(after(60.), "1m");
        assert_eq!(after(3599.), "59m");
        assert_eq!(after(3600.), "1h");
        assert_eq!(after(86399.), "23h");
        assert_eq!(after(86400.), "1d");
        assert_eq!(after(400. * 86400.), "400d");
    }

    #[test]
    fn says_all_about_a_moment() {
        let at = |time: &str| time.parse::<Timestamp>().unwrap();
        let (berlin, then) = (TimeZone::get("Europe/Berlin").unwrap(), at("2026-12-30T21:41:10Z"));
        assert_eq!(time_of_day(then, &berlin), "22:41");
        assert_eq!(
            moment(then, at("2026-12-30T21:44:20Z"), &berlin),
            "3 min ago · Wednesday, 30 December 2026 at 22:41"
        );
        let ago = |now: &str| moment(then, at(now), &berlin).split(" · ").next().unwrap().to_owned();
        let times = ["30T21:00:00Z", "30T21:42:00Z", "30T23:41:10Z", "31T21:41:10Z"];
        let texts = times.map(|time| ago(&format!("2026-12-{time}")));
        assert_eq!(texts, ["Just now", "Just now", "2 h ago", "1 day ago"]);
        assert_eq!(ago("2027-01-02T21:41:10Z"), "3 days ago");
    }

    #[test]
    fn says_when_something_is() {
        let at = |time: &str| time.parse::<Timestamp>().unwrap();
        let (berlin, now) = (TimeZone::get("Europe/Berlin").unwrap(), at("2026-02-03T09:00:00Z"));
        let is = |time: &str, expected: &str| assert_eq!(when(at(time), now, &berlin), expected);
        is("2026-02-03T13:00:00Z", "Today at 14:00");
        // It is the next day there already.
        is("2026-02-03T23:30:00Z", "Tomorrow at 00:30");
        is("2026-02-02T08:05:00Z", "Yesterday at 09:05");
        is("2026-02-09T08:00:00Z", "Mon 9 Feb at 09:00");
        is("2027-02-09T08:00:00Z", "9 Feb 2027 at 09:00");

        let today = Date::constant(2026, 3, 1);
        assert_eq!(day_and_year(today), "1 Mar 2026");
        let days = [today, Date::constant(2026, 2, 28), Date::constant(2026, 2, 27)];
        assert_eq!(days.map(|date| day(date, today)), ["Today", "Yesterday", "Fri 27 Feb"]);

        // It is 10:00 on a Tuesday there.
        let resets = |time: &str| until_reset(at(time), now, &berlin);
        let times =
            ["03T09:00:20Z", "03T09:40:00Z", "03T11:40:59Z", "04T08:00:00Z", "04T09:00:00Z", "04T23:30:00Z"];
        let texts = times.map(|time| resets(&format!("2026-02-{time}")));
        assert_eq!(texts, ["in 1m", "in 40m", "in 2h 40m", "in 23h", "tomorrow", "Thursday"]);
        assert_eq!(resets("2026-02-09T09:00:00Z"), "Monday");
        assert_eq!(resets("2026-02-10T09:00:00Z"), "10 Feb", "today is a Tuesday too");
        assert_eq!(resets("2026-03-01T09:00:00Z"), "1 Mar");

        let said = |time: &str| {
            let time = at(&format!("2026-02-{time}"));
            [left(time, now, &berlin), back(time, now, &berlin)]
        };
        assert_eq!(said("03T09:40:00Z"), ["40m left", "back in 40m"]);
        assert_eq!(said("03T11:40:00Z"), ["2h 40m left", "back in 2h 40m"]);
        assert_eq!(said("04T09:00:00Z"), ["until tomorrow", "back tomorrow"]);
        assert_eq!(said("06T09:00:00Z"), ["until Friday", "back Friday"]);
        assert_eq!(said("10T09:00:00Z"), ["until 10 Feb", "back 10 Feb"]);

        let second = |second: i64| Timestamp::from_second(second).unwrap();
        let until = |seconds: i64| until(second(1000 + seconds), second(1000));
        let texts = [-500, 59, 60, 3600, 7100, 90000].map(until);
        assert_eq!(texts, ["now", "now", "in 1m", "in 1h", "in 1h", "in 1d"]);
    }

    #[test]
    fn a_day_goes_from_midnight_to_midnight() {
        let at = |text: &str| text.parse::<Timestamp>().unwrap();
        let day = |now: &str, zone: &str| today(at(now), &TimeZone::get(zone).unwrap());
        let hours = |now: &str, zone: &str| (day(now, zone).end - day(now, zone).start) / 3600.;
        let second = |text: &str| at(text).as_second() as f64;
        // One second before midnight, and right at it.
        let before = day("2026-07-01T21:59:59Z", "Europe/Berlin");
        assert_eq!(before, second("2026-06-30T22:00:00Z")..second("2026-07-01T22:00:00Z"));
        let after = day("2026-07-01T22:00:00Z", "Europe/Berlin");
        assert_eq!(after.start, before.end);
        assert!(!before.contains(&before.end) && after.contains(&before.end));
        // The same moment is on another day somewhere else.
        assert_eq!(day("2026-07-01T22:00:00Z", "America/New_York").start, second("2026-07-01T04:00:00Z"));
        assert_eq!(day("2026-07-01T22:00:00Z", "Asia/Kathmandu").start, second("2026-07-01T18:15:00Z"));
        // The clocks change, in Santiago at midnight, so that the day begins at one.
        assert_eq!(hours("2026-03-29T12:00:00Z", "Europe/Berlin"), 23.);
        assert_eq!(hours("2026-10-25T12:00:00Z", "Europe/Berlin"), 25.);
        assert_eq!(hours("2026-09-06T12:00:00Z", "America/Santiago"), 23.);
        assert_eq!(day("2026-09-06T12:00:00Z", "America/Santiago").start, second("2026-09-06T04:00:00Z"));
    }
}
