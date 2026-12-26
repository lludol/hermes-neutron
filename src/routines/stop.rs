//! Stops the run of a routine that goes on. Hermes takes that as a wish: the run ends a moment later, and the list
//! says when.

use super::{
    Routines, SHOW_TIME,
    calls::{self, Changed},
};
use crate::{ids::ProfileId, routines::RoutineKey};
use gpui::{Context, SharedString};
use serde_json::Value;
use std::time::Instant;

/// Said in place of an error if the run that the user meant is over already.
const OVER: &str = "over";

/// A run that the user told Hermes to stop.
pub(super) struct Stop {
    run: String,
    at: Instant,
}

/// What becomes of a stop, once there is an answer about the list.
#[derive(Debug, PartialEq)]
enum Fate {
    Waits,
    /// The list doesn't have the run any more.
    Over,
    /// The run goes on for too long. The user can stop it again.
    Late,
}

fn fate(is_live: bool, stopped_at: Instant, asked_at: Instant) -> Fate {
    match () {
        // The list can be older than the click.
        _ if asked_at <= stopped_at => Fate::Waits,
        _ if !is_live => Fate::Over,
        _ if asked_at - stopped_at > SHOW_TIME => Fate::Late,
        _ => Fate::Waits,
    }
}

/// Whether the run that the user wants to stop still goes on. Hermes stops whatever runs, so a newer one is safe
/// only if nothing is sent for it.
fn is_over(job: &Value, run: &str) -> bool {
    job["live_execution"]["id"] != run
}

impl Routines {
    /// Whether Hermes was told to stop this run a short while ago, and the list still has it.
    pub fn is_stopping(&self, key: &RoutineKey, run: &str) -> bool {
        self.stops.get(key).is_some_and(|stop| stop.run == run)
    }

    /// Whether a run of this profile ends or shows in a moment, so that it is worth looking soon. “Stop” is there
    /// only once Hermes has shown the run.
    pub(super) fn changes_soon(&self, id: &SharedString, profile: &ProfileId) -> bool {
        let is_here = |key: &RoutineKey| key.machine == *id && key.profile == *profile;
        let ends = |(key, stop): (&RoutineKey, &Stop)| {
            is_here(key) && self.routine(key).is_some_and(|it| it.stoppable.as_ref() == Some(&stop.run))
        };
        let shows = |key: &RoutineKey| is_here(key) && self.routine(key).is_some_and(|it| !it.is_running);
        self.stops.iter().any(ends) || self.starts.keys().any(shows)
    }

    /// Forgets the stops of runs that are over, and those that took too long.
    pub(super) fn check_stops(&mut self, id: &SharedString, profile: &ProfileId, asked_at: Instant) {
        let of_shelf = |key: &&RoutineKey| key.machine == *id && key.profile == *profile;
        let keys: Vec<_> = self.stops.keys().filter(of_shelf).cloned().collect();
        for key in keys {
            let Some(stop) = self.stops.get(&key) else { continue };
            let is_live = self.routine(&key).is_some_and(|it| it.stoppable.as_ref() == Some(&stop.run));
            let fate = fate(is_live, stop.at, asked_at);
            if fate == Fate::Waits {
                continue;
            }
            self.stops.remove(&key);
            if fate == Fate::Late {
                let title = self.title(&key);
                self.say(&key, format!("“{title}” didn't stop yet."));
            }
        }
    }

    /// Stops a run. It is sent once for each click.
    pub fn stop(&mut self, key: &RoutineKey, run: String, cx: &mut Context<Self>) {
        if self.is_changing(key) || self.is_stopping(key, &run) {
            return;
        }
        let title = self.title(key);
        self.problems.remove(key);
        self.stops.insert(key.clone(), Stop { run: run.clone(), at: Instant::now() });
        let meant = run.clone();
        let refuse = move |job: &Value| is_over(job, &meant).then(|| OVER.to_owned());
        let answer = self.change(key, calls::cancel(key), refuse, cx);
        let key = key.clone();
        cx.spawn(async move |this, cx| {
            let answer = calls::changed(answer.await);
            this.update(cx, |this, cx| {
                // A newer run can have been told to stop meanwhile, and this answer isn't about it.
                let is_current = this.is_stopping(&key, &run);
                let failure = match answer {
                    Changed::Done(answer) => {
                        // What “Run now” still waits for is known now: it ran, and was stopped.
                        if is_current && answer["cancelled"] == true {
                            this.starts.remove(&key);
                        }
                        None
                    }
                    Changed::Refused(why) if why == OVER => None,
                    Changed::Refused(why) => Some(format!("Couldn't stop “{title}”. {why}")),
                    Changed::Unknown(why) => Some(format!("“{title}” may not be stopped. {why}")),
                    Changed::Gone => {
                        this.gone(&key, cx);
                        this.say_gone(&title);
                        None
                    }
                };
                if let Some(failure) = failure.filter(|_| is_current) {
                    this.stops.remove(&key);
                    this.say(&key, failure);
                }
                this.ask_again(&key, cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::time::Duration;

    #[test]
    fn stops_only_the_run_that_was_meant() {
        let job = |live: Value| json!({"id": "a", "live_execution": live});
        assert!(!is_over(&job(json!({"id": "e1"})), "e1"));
        assert!(is_over(&job(json!({"id": "e2"})), "e1"));
        assert!(is_over(&job(Value::Null), "e1"));
    }

    #[test]
    fn remembers_a_stop_only_for_a_while() {
        let at = Instant::now();
        let later = |seconds| at + Duration::from_secs(seconds);
        assert_eq!(fate(true, at, later(1)), Fate::Waits);
        assert_eq!(fate(true, at, at + SHOW_TIME), Fate::Waits);
        assert_eq!(fate(true, at, later(121)), Fate::Late);
        assert_eq!(fate(false, at, later(1)), Fate::Over);
        assert_eq!(fate(false, at, later(121)), Fate::Over);
        // An answer to a question from before the click says nothing about it.
        assert_eq!(fate(false, at, at), Fate::Waits);
    }
}
