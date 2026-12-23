//! When Hermes starts a routine on its own. All that the app says about that, and all that it asks before a click that
//! may start a run, comes from `Due::next`, which follows the scheduler in `cron/jobs.py`.

use super::schedule::{Schedule, parse_time};
use jiff::{SignedDuration, Timestamp, tz::TimeZone};
use serde_json::Value;

/// Hermes always runs what is due once at least this late, in seconds.
const LEAST_GRACE: i64 = 120;

/// By itself, Hermes allows what repeats to be half of its period late, and never more than this, in seconds.
const MOST_GRACE: i64 = 2 * 60 * 60;

/// What the user is about to do.
#[derive(Clone, Copy, Debug)]
pub enum Change<'a> {
    Nothing,
    /// The routine is paused, and goes on.
    Resume,
    /// The routine isn't paused, and gets another schedule, which is for the clock of this zone.
    Schedule(&'a Schedule, &'a TimeZone),
}

/// What Hermes knows about a routine that decides when it runs next.
#[derive(Clone, Debug, PartialEq)]
pub struct Due {
    schedule: Option<Schedule>,
    zone: TimeZone,
    /// Hermes keeps it while the routine is paused.
    next: Option<Timestamp>,
    /// When it runs if that is only once. It can be newer than `next` if it was changed while it was paused.
    once: Option<Timestamp>,
    /// Hermes may still start a run that is less late than this, in seconds.
    grace: i64,
    /// When the last run ended, if it failed.
    failed: Option<Timestamp>,
    /// Until then, the provider takes nothing, and Hermes waits.
    held: Option<Timestamp>,
}

pub fn time(value: &Value) -> Option<Timestamp> {
    let (time, offset) = parse_time(value.as_str()?)?;
    offset?.to_timestamp(time).ok()
}

impl Due {
    /// `zone` is the one of the clock that the schedule is for.
    pub fn parse(job: &Value, schedule: Option<Schedule>, zone: TimeZone) -> Self {
        let next = time(&job["next_run_at"]);
        let is_running = job["live_execution"].is_object();
        let has_failed = job["last_status"] == "error" && !is_running && job["skip_missed_on_resume"] != true;
        // One that came from another computer counts from when it went on here.
        let failed =
            time(&job["last_run_at"]).map(|last| time(&job["skip_missed_resumed_at"]).max(Some(last)));
        Self {
            schedule,
            zone,
            next,
            once: time(&job["schedule"]["run_at"]),
            grace: grace(job),
            failed: failed.flatten().filter(|_| has_failed),
            held: time(&job["quota_hold_until"]),
        }
    }

    /// When it runs next after a change that is made now. It may start at once if that isn't after `now`.
    pub fn next(&self, change: Change, now: Timestamp) -> Option<Timestamp> {
        let old = self.schedule.as_ref();
        let (planned, schedule, held) = match change {
            Change::Nothing => (self.next, old, self.held),
            Change::Resume => {
                let is_due =
                    |slot: &Timestamp| (0..self.grace).contains(&(now.as_second() - slot.as_second()));
                // What was due while it was paused stays due.
                if let Some(slot) = self.once.or(self.next).filter(is_due) {
                    return Some(slot);
                }
                (old.and_then(|old| old.next(now, &self.zone)), old, self.held)
            }
            // Hermes forgets then that it waits for the provider.
            Change::Schedule(new, zone) => (new.next(now, zone), Some(new), None),
        };
        let pulled = schedule.and_then(|schedule| self.pulled(schedule));
        let pulled = pulled.map(|time| time.max(now).max(held.unwrap_or(now)));
        [planned, pulled].into_iter().flatten().min()
    }

    /// When Hermes pulls a run forward because the last one failed and none has come since then for a period and a
    /// half. It does so only for what repeats after some minutes, and not for what follows the clock.
    fn pulled(&self, schedule: &Schedule) -> Option<Timestamp> {
        let Schedule::Every(minutes) = schedule else { return None };
        let period = minutes.checked_mul(60)?;
        let wait = period.checked_add((period / 2).clamp(LEAST_GRACE, MOST_GRACE))?;
        self.failed?.checked_add(SignedDuration::from_secs(wait)).ok()
    }
}

/// How late Hermes may still start a run, in seconds. Whether it makes up for missed runs in general is in its own
/// settings, which this app can't see.
fn grace(job: &Value) -> i64 {
    if job["skip_missed_on_resume"] == true {
        return 0;
    }
    // Somebody asked for this run, so it isn't skipped.
    if job["manual_run_at"].is_string() && job["manual_run_at"] == job["next_run_at"] {
        return i64::MAX;
    }
    let own = job["grace_minutes"].as_i64().map(|minutes| (minutes * 60).max(LEAST_GRACE));
    match (job["schedule"]["kind"] == "once", job["catch_up"].as_bool()) {
        (true, _) => LEAST_GRACE,
        (false, Some(true)) => i64::MAX,
        (false, Some(false)) => own.unwrap_or(MOST_GRACE),
        (false, None) => own.unwrap_or(i64::MAX),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// Each line is what Hermes has, what the user does, and when it runs then: `at` once or after so many minutes.
    #[test]
    fn follows_the_rules_of_hermes() {
        let now: Timestamp = "2026-02-03T09:00:00Z".parse().unwrap();
        let ago = |minutes: i64| (now - SignedDuration::from_mins(minutes)).to_string();
        let ahead = |minutes: i64| ago(-minutes);
        let every = |minutes: i64| json!({"kind": "interval", "minutes": minutes});
        let daily = json!({"kind": "cron", "expr": "0 12 * * *"});
        let once = |time: String| json!({"kind": "once", "run_at": time});
        let failed = |minutes: i64| json!({"last_status": "error", "last_run_at": ago(minutes)});
        let (resume, nothing) = ("resume", "");
        const HOUR: i64 = 60;
        const DAY: i64 = 24 * HOUR;
        const AT_ONCE: Option<i64> = Some(0);
        let cases = [
            // What was due while it was paused stays due, unless Hermes doesn't make up for so much.
            (daily.clone(), ago(4 * DAY), json!({}), resume, AT_ONCE),
            (daily.clone(), ago(4 * DAY), json!({"catch_up": true, "grace_minutes": 5}), resume, AT_ONCE),
            (daily.clone(), ago(4 * DAY), json!({"catch_up": false}), resume, Some(3 * HOUR)),
            (daily.clone(), ago(4 * DAY), json!({"grace_minutes": 30}), resume, Some(3 * HOUR)),
            (daily.clone(), ago(4 * DAY), json!({"skip_missed_on_resume": true}), resume, Some(3 * HOUR)),
            (daily.clone(), ago(1), json!({"grace_minutes": 0}), resume, AT_ONCE),
            (daily.clone(), ago(29), json!({"grace_minutes": 30}), resume, AT_ONCE),
            (daily.clone(), ago(31), json!({"grace_minutes": 30}), resume, Some(3 * HOUR)),
            (daily.clone(), ago(100), json!({"catch_up": false}), resume, AT_ONCE),
            // A run that somebody asked for comes in any case.
            (daily.clone(), ago(DAY), json!({"catch_up": false, "manual_run_at": ago(DAY)}), resume, AT_ONCE),
            // The delay of a run is always shorter than what Hermes allows.
            (
                daily.clone(),
                ago(31),
                json!({"grace_minutes": 5, "jitter_seconds": 3600}),
                resume,
                Some(3 * HOUR),
            ),
            (daily.clone(), ahead(180), json!({}), resume, Some(3 * HOUR)),
            // One that failed long ago for its period is pulled forward, whatever else it says.
            (every(HOUR), ahead(30), failed(6 * HOUR), resume, AT_ONCE),
            (every(HOUR), ago(2 * DAY), json!({"catch_up": false}), resume, Some(HOUR)),
            (every(HOUR), ahead(30), failed(91), resume, AT_ONCE),
            (every(HOUR), ahead(30), failed(80), resume, Some(10)),
            (every(HOUR), ahead(30), failed(20), resume, Some(HOUR)),
            (every(HOUR), ahead(30), failed(80), nothing, Some(10)),
            (every(HOUR), ahead(40), failed(20), nothing, Some(40)),
            (every(DAY), ahead(18 * HOUR), failed(6 * HOUR), nothing, Some(18 * HOUR)),
            (every(DAY), ahead(18 * HOUR), failed(6 * HOUR), "every 1h", AT_ONCE),
            (every(DAY), ahead(18 * HOUR), failed(6 * HOUR), "every 5h", Some(HOUR)),
            (every(DAY), ahead(18 * HOUR), failed(6 * HOUR), "every 12h", Some(8 * HOUR)),
            (daily.clone(), ahead(180), failed(6 * HOUR), "every 2h", AT_ONCE),
            (daily.clone(), ahead(180), failed(3), "every 1m", AT_ONCE),
            (daily.clone(), ahead(180), failed(1), "every 1m", Some(1)),
            // It keeps to the clock, and to what isn't an error.
            (every(DAY), ahead(18 * HOUR), failed(6 * HOUR), "0 10 * * *", Some(HOUR)),
            (every(HOUR), ahead(30), failed(6 * HOUR), "in 2h", Some(2 * HOUR)),
            (daily.clone(), ahead(180), failed(5 * DAY), resume, Some(3 * HOUR)),
            (
                every(HOUR),
                ahead(30),
                json!({"last_status": "ok", "last_run_at": ago(6 * HOUR)}),
                resume,
                Some(HOUR),
            ),
            (every(HOUR), ahead(30), json!({"last_status": "error"}), resume, Some(HOUR)),
            // Hermes doesn't touch it while it runs, or while the provider takes nothing.
            (
                every(HOUR),
                ahead(30),
                json!({"last_status": "error", "last_run_at": ago(6 * HOUR), "live_execution": {"id": "e"}}),
                nothing,
                Some(30),
            ),
            (
                every(HOUR),
                ahead(45),
                json!({"last_status": "error", "last_run_at": ago(6 * HOUR), "quota_hold_until": ahead(45)}),
                resume,
                Some(45),
            ),
            (
                every(HOUR),
                ahead(45),
                json!({"last_status": "error", "last_run_at": ago(6 * HOUR), "quota_hold_until": ahead(45)}),
                "every 2h",
                AT_ONCE,
            ),
            // The old run was on another computer.
            (
                every(HOUR),
                ahead(30),
                json!({"last_status": "error", "last_run_at": ago(DAY), "skip_missed_resumed_at": ago(20)}),
                resume,
                Some(HOUR),
            ),
            (
                every(HOUR),
                ago(DAY),
                json!({"last_status": "error", "last_run_at": ago(DAY), "skip_missed_on_resume": true}),
                resume,
                Some(HOUR),
            ),
            // The time of what runs once can be new, and then the one in `next_run_at` is old.
            (once(ago(1)), ahead(DAY), json!({}), resume, AT_ONCE),
            (once(ago(1)), ago(DAY), json!({}), resume, AT_ONCE),
            (once(ahead(30)), ago(1), json!({}), resume, Some(30)),
            (once(ago(3)), ago(3), json!({}), resume, None),
        ];
        let mut wrong = Vec::new();
        for (schedule, next, more, change, expected) in cases {
            let mut job = json!({"schedule": schedule, "next_run_at": next});
            job.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
            let text = match schedule["kind"].as_str() {
                Some("cron") => schedule["expr"].as_str().unwrap().to_owned(),
                Some("interval") => format!("every {}m", schedule["minutes"]),
                _ => schedule["run_at"].as_str().unwrap().to_owned(),
            };
            let due = Due::parse(&job, Schedule::parse(&text), TimeZone::UTC);
            let new = Schedule::parse(change);
            let change = match (&new, change) {
                (Some(new), _) => Change::Schedule(new, &TimeZone::UTC),
                (None, "resume") => Change::Resume,
                _ => Change::Nothing,
            };
            let next = due.next(change, now);
            // What is late is due now.
            let minutes = next.map(|next| (next.as_second() - now.as_second()).max(0) / 60);
            if minutes != expected {
                wrong.push(format!("{job} {change:?}: {minutes:?} and not {expected:?}"));
            }
        }
        assert!(wrong.is_empty(), "{} are wrong:\n{}", wrong.len(), wrong.join("\n"));
    }
}
