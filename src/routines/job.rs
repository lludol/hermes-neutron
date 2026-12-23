//! What Hermes says about a routine and its runs. It calls them cron jobs, and any field can be missing.

use super::schedule::{Clock, Moment, Schedule, parse_time, until, when};
use crate::{
    ago::ago,
    chat::{ChatKey, ChatRef},
    theme::profile_hue,
    transcript::one_line,
};
use gpui::SharedString;
use jiff::{Timestamp, tz::TimeZone};
use serde_json::{Map, Value, json};
use std::cmp::Ordering;

/// A run that is later than this won't come on its own. Hermes itself allows it as much.
const GRACE: i64 = 15 * 60;

/// What a routine is called without a name, at most.
const MAX_TITLE: usize = 60;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum State {
    Scheduled,
    Paused,
    /// It won't run again.
    Finished,
}

/// Why a routine needs the user.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Issue {
    Failed,
    /// It ran, and the result didn't arrive.
    Undelivered,
    /// Hermes tried to start it.
    NotStarted,
    /// It should have run a while ago.
    Late,
}

impl Issue {
    pub fn title(self) -> &'static str {
        match self {
            Self::Failed => "The last run failed",
            Self::Undelivered => "The last result didn't arrive",
            Self::NotStarted => "Hermes couldn't start it",
            Self::Late => "It didn't run on time",
        }
    }
}

/// The parts of the list, from the top.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Group {
    Attention,
    Scheduled,
    Paused,
    Finished,
}

impl Group {
    pub fn title(self) -> &'static str {
        match self {
            Self::Attention => "Needs attention",
            Self::Scheduled => "Scheduled",
            Self::Paused => "Paused",
            Self::Finished => "Finished",
        }
    }
}

/// How a run ended.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Outcome {
    Running,
    Done,
    Failed,
    Undelivered,
    Stopped,
    Missed,
}

impl Outcome {
    pub fn title(self) -> &'static str {
        match self {
            Self::Running => "Running",
            Self::Done => "Done",
            Self::Failed => "Failed",
            Self::Undelivered => "Not delivered",
            Self::Stopped => "Stopped",
            Self::Missed => "Missed",
        }
    }

    pub fn is_bad(self) -> bool {
        matches!(self, Self::Failed | Self::Undelivered)
    }

    fn of_execution(execution: &Value) -> Option<Self> {
        Some(match execution["status"].as_str()? {
            "claimed" | "running" => Self::Running,
            "completed" if execution["delivery_outcome"] == "failed" => Self::Undelivered,
            "completed" => Self::Done,
            "failed" => Self::Failed,
            "cancelled" => Self::Stopped,
            "missed" => Self::Missed,
            _ => return None,
        })
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Routine {
    /// The id is the one of the job.
    pub key: ChatKey,
    pub title: SharedString,
    /// The name as Hermes has it, which can be empty.
    pub name: String,
    pub prompt: String,
    /// It runs a script and asks no agent, so it has no instruction.
    pub script: Option<String>,
    /// The text that gives the same schedule again.
    pub schedule: String,
    pub words: SharedString,
    pub is_once: bool,
    pub clock: Clock,
    pub state: State,
    pub next: Option<Timestamp>,
    pub last: Option<Timestamp>,
    pub outcome: Option<Outcome>,
    pub is_running: bool,
    /// It has ended with an error, and won't run again on its own.
    is_spent: bool,
    problem: Option<(Issue, String)>,
    pub deliver: String,
    /// What it uses that this app doesn't change.
    pub extras: Vec<(&'static str, String)>,
    /// Changes when a run starts or ends.
    pub latest: String,
    pub hue: f32,
}

fn text(value: &Value) -> Option<String> {
    value.as_str().map(str::trim).filter(|text| !text.is_empty()).map(str::to_owned)
}

/// Texts that Hermes gives as one or as a list.
fn texts(value: &Value) -> Option<String> {
    let all: Vec<_> = value.as_array().into_iter().flatten().filter_map(text).collect();
    if all.is_empty() { text(value) } else { Some(all.join(", ")) }
}

fn time(value: &Value) -> Option<Timestamp> {
    let (time, offset) = parse_time(value.as_str()?)?;
    offset?.to_timestamp(time).ok()
}

fn shorten(text: &str) -> String {
    let text = one_line(text);
    match text.char_indices().nth(MAX_TITLE) {
        Some((end, _)) => format!("{}…", text[..end].trim_end()),
        None => text,
    }
}

impl Routine {
    pub fn parse(
        machine: &SharedString,
        profile: &SharedString,
        job: &Value,
        user: &TimeZone,
        now: Timestamp,
    ) -> Option<Self> {
        let id = text(&job["id"])?;
        let name = text(&job["name"]).unwrap_or_default();
        let prompt = job["prompt"].as_str().unwrap_or_default().trim().to_owned();
        let script = text(&job["script"]);
        let title = [one_line(&name), shorten(&prompt), shorten(script.as_deref().unwrap_or_default())];
        let title = title.into_iter().find(|title| !title.is_empty()).unwrap_or_else(|| id.clone());

        let plan = &job["schedule"];
        let shown = text(&job["schedule_display"]).or_else(|| text(&plan["display"]));
        let schedule = match plan["kind"].as_str() {
            Some("cron") => text(&plan["expr"]),
            Some("interval") => plan["minutes"].as_i64().map(|minutes| format!("every {minutes}m")),
            Some("once") => text(&plan["run_at"]),
            _ => None,
        };
        let schedule = schedule.or_else(|| shown.clone()).unwrap_or_default();
        let parsed = Schedule::parse(&schedule);
        let words = parsed.as_ref().and_then(|schedule| schedule.words(user));
        let words = words.or(shown).unwrap_or_else(|| "No schedule".into());
        let times = ["next_run_at", "last_run_at", "created_at"].map(|field| job[field].as_str());
        let times: Vec<_> = times.into_iter().flatten().collect();
        let clock = Clock::find(job["timezone"].as_str(), &times, user, now);
        // Only what a clock shows depends on the clock.
        let is_clock = parsed.as_ref().is_none_or(Schedule::is_clock) && !schedule.is_empty();
        let clock = if is_clock { clock } else { Clock { zone: user.clone(), name: None } };

        let is_once = plan["kind"] == "once";
        let state = text(&job["state"]);
        let is_spent = state.as_deref() == Some("error") && is_once;
        let state = match state.as_deref() {
            Some("completed") => State::Finished,
            Some("paused" | "disabled") => State::Paused,
            None if job["enabled"] == false => State::Paused,
            _ => State::Scheduled,
        };
        let execution = &job["latest_execution"];
        let live = &job["live_execution"];
        let last = Outcome::of_execution(execution);
        let is_running =
            last == Some(Outcome::Running) || live.as_object().is_some_and(|live| !live.is_empty());
        let outcome = last.filter(|it| *it != Outcome::Running).or(match job["last_status"].as_str() {
            Some("ok" | "delivery_queued") => Some(Outcome::Done),
            Some("delivery_failed") => Some(Outcome::Undelivered),
            Some("error" | "blocked_config") => Some(Outcome::Failed),
            Some("cancelled") => Some(Outcome::Stopped),
            _ => None,
        });
        let mut routine = Self {
            key: ChatKey { machine: machine.clone(), profile: profile.clone(), id: id.into() },
            title: title.into(),
            name,
            prompt,
            script: script.clone().filter(|_| job["no_agent"] == true),
            schedule,
            words: one_line(&words).into(),
            is_once,
            clock,
            state,
            next: time(&job["next_run_at"]).filter(|_| state == State::Scheduled && !is_spent),
            last: time(&job["last_run_at"]),
            outcome,
            is_running,
            is_spent,
            problem: None,
            deliver: text(&job["deliver"])
                .or_else(|| texts(&job["deliver"]))
                .unwrap_or_else(|| "local".into()),
            extras: extras(job, script),
            latest: format!("{} {} {}", execution["id"], execution["status"], job["last_run_at"]),
            hue: profile_hue(profile),
        };
        routine.problem = routine.find_problem(job);
        Some(routine)
    }

    /// Why the last run needs the user. A run that goes on now makes that old.
    fn find_problem(&self, job: &Value) -> Option<(Issue, String)> {
        let execution = &job["latest_execution"];
        let reason = |reasons: &[&Value]| reasons.iter().find_map(|reason| text(reason)).unwrap_or_default();
        // Hermes says with the last run how it ended. An older one says it only for the routine.
        let has_failed = match execution["status"].as_str() {
            Some(status) => status == "failed",
            None => job["last_status"] == "error" || text(&job["last_error"]).is_some(),
        };
        let is_lost = match execution["delivery_outcome"].as_str() {
            Some(outcome) => outcome == "failed",
            None => job["last_status"] == "delivery_failed" || text(&job["last_delivery_error"]).is_some(),
        };
        if self.is_running {
            None
        } else if has_failed {
            let reasons = [&execution["error"], &job["last_error"], &job["last_failure"]["detail"]];
            Some((Issue::Failed, reason(&reasons)))
        } else if is_lost {
            Some((Issue::Undelivered, reason(&[&job["last_delivery_error"]])))
        } else {
            let why = text(&job["last_fire_error"]["detail"]).filter(|_| self.state == State::Scheduled);
            why.map(|why| (Issue::NotStarted, why))
        }
    }

    /// Why it needs the user, and what Hermes says about that.
    pub fn issue(&self, now: Timestamp) -> Option<(Issue, &str)> {
        if let Some((issue, reason)) = &self.problem {
            return Some((*issue, reason));
        }
        let is_late = self.next.is_some_and(|next| now.as_second() - next.as_second() > GRACE);
        (is_late && !self.is_running)
            .then_some((Issue::Late, "Maybe Hermes was off, or its scheduler doesn't run."))
    }

    pub fn group(&self, now: Timestamp) -> Group {
        match self.state {
            _ if self.issue(now).is_some() => Group::Attention,
            State::Scheduled => Group::Scheduled,
            State::Paused => Group::Paused,
            State::Finished => Group::Finished,
        }
    }

    /// Whether it can be paused, or resumed if it is.
    pub fn can_switch(&self) -> bool {
        self.state != State::Finished && !self.is_spent
    }

    /// Takes over what is known about the runs, which Hermes leaves out when it saves a change.
    pub fn keep_runs(&mut self, old: &Self) {
        (self.is_running, self.outcome) = (old.is_running, old.outcome);
        self.latest = old.latest.clone();
        if self.state == old.state {
            self.problem = old.problem.clone();
        }
    }

    /// Shows at once what the user wants, until Hermes says it.
    pub fn switch(&mut self, is_paused: bool) {
        self.state = if is_paused { State::Paused } else { State::Scheduled };
        // Hermes finds the next run again.
        self.next = None;
    }

    /// The schedule in words, and by whose clock if it isn't the one of the user.
    pub fn plan(&self) -> SharedString {
        match &self.clock.name {
            Some(name) => format!("{}, {name}", self.words).into(),
            None => self.words.clone(),
        }
    }

    /// What happens next, in a few characters.
    pub fn soon(&self, now: Timestamp) -> String {
        match (self.state, self.next) {
            _ if self.is_running => "Running".into(),
            (State::Paused, _) => "Paused".into(),
            (State::Finished, _) => "Finished".into(),
            (_, Some(next)) if next.as_second() < now.as_second() - GRACE => "Late".into(),
            (_, Some(next)) => until(next, now),
            (_, None) => String::new(),
        }
    }

    /// How the last run ended and when, in a few characters.
    pub fn before(&self, now: Timestamp) -> String {
        let last = self.last.map(|last| ago(last.as_second() as f64, now.as_second() as f64));
        match (self.outcome.filter(|it| *it != Outcome::Done), last) {
            (Some(outcome), Some(last)) => format!("{} {last}", outcome.title()),
            (Some(outcome), None) => outcome.title().into(),
            (None, Some(last)) if last == "now" => "Ran just now".into(),
            (None, Some(last)) => format!("Ran {last} ago"),
            (None, None) => "Never ran".into(),
        }
    }

    pub fn next_in_words(&self, now: Timestamp, user: &TimeZone) -> String {
        match (self.state, self.next) {
            (State::Paused, _) => "None while it is paused".into(),
            (State::Finished, _) => "None, it is finished".into(),
            _ if self.is_spent => "None, it was meant to run once".into(),
            (_, Some(next)) if next < now => format!("{}, not started yet", when(next, now, user)),
            (_, Some(next)) => format!("{} ({})", when(next, now, user), until(next, now)),
            (_, None) => "Not known".into(),
        }
    }

    pub fn last_in_words(&self, now: Timestamp, user: &TimeZone) -> String {
        let Some(last) = self.last else { return "Never".into() };
        let outcome = self.outcome.map(|outcome| format!(" · {}", outcome.title())).unwrap_or_default();
        format!("{}{outcome}", when(last, now, user))
    }
}

/// What a routine has that this app shows but doesn't change. It stays when the routine is edited, since Hermes
/// gets only what changed.
fn extras(job: &Value, script: Option<String>) -> Vec<(&'static str, String)> {
    let model = match (text(&job["model"]), text(&job["provider"])) {
        (Some(model), Some(provider)) => Some(format!("{model} ({provider})")),
        (model, provider) => model.or(provider),
    };
    let times = job["repeat"]["times"].as_i64().filter(|_| job["schedule"]["kind"] != "once");
    let times = times.map(|times| {
        let done = job["repeat"]["completed"].as_i64().unwrap_or(0);
        format!("{done} of {times} runs are done")
    });
    let is_set = |field: &str, said: &str| (job[field] == true).then(|| said.to_owned());
    [
        ("Skills", texts(&job["skills"]).or_else(|| text(&job["skill"]))),
        ("Script", script.filter(|_| job["no_agent"] != true)),
        ("Runs only if", text(&job["monitor_script"]).or_else(|| text(&job["monitor_url"]))),
        ("Model", model),
        ("Thinking", text(&job["reasoning_effort"])),
        ("Tools", texts(&job["enabled_toolsets"])),
        (
            "Context",
            texts(&job["context_from"])
                .map(|from| if from == "self" { "Its last result".into() } else { from }),
        ),
        ("Folder", text(&job["workdir"])),
        ("Limit", times),
        ("Failures go to", text(&job["failure_deliver"])),
        ("Missed runs", is_set("catch_up", "Made up for later")),
    ]
    .into_iter()
    .filter_map(|(label, value)| Some((label, value?)))
    .collect()
}

/// The routines in the order of the list: by their groups, and those that run next first.
pub fn arrange(mut routines: Vec<Routine>, now: Timestamp) -> Vec<Routine> {
    let by_name = |a: &Routine, b: &Routine| {
        let name = |it: &Routine| (it.title.to_lowercase(), it.key.profile.clone(), it.key.id.clone());
        name(a).cmp(&name(b))
    };
    routines.sort_by(|a, b| {
        let group = a.group(now);
        let next = |it: &Routine| (!it.is_running, it.next.map_or(i64::MAX, |next| next.as_second()));
        let sooner = match group {
            Group::Scheduled => next(a).cmp(&next(b)),
            _ => Ordering::Equal,
        };
        group.cmp(&b.group(now)).then(sooner).then_with(|| by_name(a, b))
    });
    routines
}

/// One run of a routine.
#[derive(Clone, Debug, PartialEq)]
pub struct Run {
    pub id: SharedString,
    /// There is none if no agent took part, or Hermes didn't get that far.
    pub chat: Option<ChatRef>,
    pub outcome: Option<Outcome>,
    /// The start of the answer, or why there is none.
    pub preview: SharedString,
    /// In seconds since the Unix epoch.
    pub started_at: Option<f64>,
    /// How long it took, in seconds.
    pub took: Option<f64>,
}

/// The runs in the answer of Hermes, the newest first. What can't be read is left out.
pub fn runs(routine: &ChatKey, title: &SharedString, answer: &Value) -> Option<Vec<Run>> {
    let run = |run: &Value| {
        let id: SharedString = text(&run["id"])?.into();
        let is_chat = run["source"] == "cron";
        let title_of_run = text(&run["title"]).unwrap_or_default();
        // Hermes puts the outcome of a run without a chat into its title.
        let said = title_of_run.split_once(" · ").filter(|_| !is_chat).and_then(|(status, reason)| {
            let outcome = match status.trim().to_uppercase().as_str() {
                "CANCELLED" => Outcome::Stopped,
                "COMPLETED" | "OK" | "SUCCEEDED" => Outcome::Done,
                "DELIVERY FAILED" => Outcome::Undelivered,
                "ERROR" | "FAILED" => Outcome::Failed,
                "MISSED" => Outcome::Missed,
                _ => return None,
            };
            Some((outcome, reason))
        });
        let is_running = is_chat && run["ended_at"].is_null() && run["scheduler_owned"] == true;
        let outcome = match is_running {
            true => Some(Outcome::Running),
            false => Outcome::of_execution(&run["execution_outcome"]).or(said.map(|(outcome, _)| outcome)),
        };
        let preview = text(&run["preview"]).or_else(|| said.map(|(_, reason)| reason.to_owned()));
        let preview = preview.or((!is_chat).then_some(title_of_run)).unwrap_or_default();
        let started_at = run["started_at"].as_f64().filter(|start| *start > 0.);
        let took = run["ended_at"].as_f64().zip(started_at).map(|(end, start)| end - start);
        let key = ChatKey { id: id.clone(), ..routine.clone() };
        Some(Run {
            id,
            chat: is_chat.then(|| ChatRef { key, title: title.clone() }),
            outcome,
            preview: one_line(&preview).into(),
            started_at,
            took: took.filter(|took| is_chat && *took >= 1.),
        })
    };
    Some(answer["runs"].as_array()?.iter().filter_map(run).collect())
}

/// A place where results can go.
#[derive(Clone, Debug, PartialEq)]
pub struct Target {
    pub id: SharedString,
    pub name: SharedString,
}

pub const INBOX: &str = "inbox";
pub const NOWHERE: &str = "local";

/// What a place is called. `known` are the ones that Hermes listed.
pub fn target_name(id: &str, known: &[Target]) -> String {
    let name = |id: &str| match id.trim() {
        INBOX => "Inbox".to_owned(),
        NOWHERE => "Only its runs".to_owned(),
        "origin" => "The chat it was made in".to_owned(),
        "all" => "All channels".to_owned(),
        id => match (known.iter().find(|target| *target.id == *id), id.strip_prefix("bot-chat")) {
            (Some(target), _) => target.name.to_string(),
            (None, Some(profile)) if !profile.trim_start_matches(':').is_empty() => {
                format!("Chat with {}", profile.trim_start_matches(':'))
            }
            (None, Some(_)) => "Chat with the agent".to_owned(),
            // It is a channel, maybe with the id of a chat in it.
            (None, None) => {
                let mut letters = id.chars();
                letters.next().map(|first| first.to_uppercase().chain(letters).collect()).unwrap_or_default()
            }
        },
    };
    id.split(',').map(name).collect::<Vec<_>>().join(", ")
}

/// The places that Hermes offers to a profile, from its answer. Those that aren't set up there are left out.
pub fn targets(answer: &Value) -> Vec<Target> {
    let target = |target: &Value| {
        let id = text(&target["id"])?;
        let name = match (id.as_str(), id.strip_prefix("bot-chat:")) {
            (INBOX | NOWHERE, _) => return None,
            (_, Some(profile)) => format!("Chat with {profile}"),
            _ => one_line(&text(&target["name"]).unwrap_or_else(|| id.clone())),
        };
        (target["home_target_set"] != false).then(|| Target { id: id.into(), name: name.into() })
    };
    answer["targets"].as_array().into_iter().flatten().filter_map(target).collect()
}

/// What the user filled in.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Fields {
    pub name: String,
    pub prompt: String,
    pub schedule: String,
    pub deliver: String,
    /// The zone of the user, if the schedule needs one.
    pub zone: Option<String>,
}

impl Fields {
    /// What Hermes gets for a new routine.
    pub fn to_new(&self) -> Value {
        let mut body = json!({"prompt": self.prompt, "schedule": self.schedule, "deliver": self.deliver});
        if !self.name.is_empty() {
            body["name"] = self.name.clone().into();
        }
        if let Some(zone) = &self.zone {
            body["timezone"] = zone.clone().into();
        }
        body
    }

    /// Only what is different from `old`, so that nothing else changes that the routine has. There is nothing if
    /// all is the same.
    pub fn changes(&self, old: &Self) -> Option<Value> {
        let mut changes = Map::new();
        for (name, new, old) in [
            ("name", &self.name, &old.name),
            ("prompt", &self.prompt, &old.prompt),
            ("schedule", &self.schedule, &old.schedule),
            ("deliver", &self.deliver, &old.deliver),
        ] {
            if new != old {
                changes.insert(name.into(), new.clone().into());
            }
        }
        if changes.contains_key("schedule")
            && let Some(zone) = &self.zone
        {
            changes.insert("timezone".into(), zone.clone().into());
        }
        (!changes.is_empty()).then_some(changes.into())
    }
}

/// Whether a schedule runs only once.
pub fn is_once(schedule: &Schedule) -> bool {
    matches!(schedule, Schedule::Once(Moment::At(_) | Moment::Clock(_)) | Schedule::After(_))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn now() -> Timestamp {
        "2026-02-03T09:00:00Z".parse().unwrap()
    }

    fn parse(job: Value) -> Routine {
        let mut whole = json!({"id": "a1", "name": "News", "prompt": "Read the news",
            "schedule": {"kind": "cron", "expr": "0 9 * * *", "display": "0 9 * * *"},
            "schedule_display": "0 9 * * *", "enabled": true, "state": "scheduled",
            "next_run_at": "2026-02-04T09:00:00+00:00", "deliver": "local"});
        whole.as_object_mut().unwrap().extend(job.as_object().unwrap().clone());
        Routine::parse(&"m".into(), &"work".into(), &whole, &TimeZone::UTC, now()).unwrap()
    }

    #[test]
    fn reads_a_routine() {
        let routine = parse(json!({"last_run_at": "2026-02-03T07:00:00+00:00", "last_status": "ok"}));
        assert_eq!((&*routine.title, &*routine.plan()), ("News", "Every day at 09:00"));
        assert_eq!((routine.soon(now()), routine.before(now())), ("in 1d".into(), "Ran 2h ago".into()));
        assert_eq!(routine.group(now()), Group::Scheduled);
        assert_eq!(routine.next_in_words(now(), &TimeZone::UTC), "Tomorrow at 09:00 (in 1d)");
        assert_eq!(routine.last_in_words(now(), &TimeZone::UTC), "Today at 07:00 · Done");
        assert_eq!((routine.extras.len(), routine.can_switch()), (0, true));
    }

    #[test]
    fn does_with_what_there_is() {
        let parse = |job| Routine::parse(&"m".into(), &"work".into(), &job, &TimeZone::UTC, now());
        assert_eq!(parse(json!({"name": "No id"})), None);
        assert_eq!(parse(json!("nothing")), None);
        let routine = parse(json!({"id": "a1"})).unwrap();
        assert_eq!((&*routine.title, &*routine.words, &*routine.deliver), ("a1", "No schedule", "local"));
        assert_eq!((routine.soon(now()), routine.before(now())), (String::new(), "Never ran".into()));
        let long = parse(json!({"id": "a1", "name": null, "prompt": "word ".repeat(40)})).unwrap();
        assert!(long.title.ends_with("word…") && long.title.chars().count() <= MAX_TITLE + 1);
        // An older Hermes has no state.
        assert_eq!(parse(json!({"id": "a1", "enabled": false})).unwrap().state, State::Paused);
        // This app can't read it, and shows what Hermes shows.
        let schedule = json!({"kind": "cron", "expr": "0 9 L * *", "display": "last day"});
        assert_eq!(&*parse(json!({"id": "a1", "schedule": schedule})).unwrap().words, "last day");
    }

    #[test]
    fn a_script_has_no_instruction() {
        let routine = parse(json!({"name": "", "prompt": "", "no_agent": true, "script": "backup.sh"}));
        assert_eq!((&*routine.title, routine.script.as_deref()), ("backup.sh", Some("backup.sh")));
        assert_eq!(routine.extras, []);
        // With an agent, the script only prepares something.
        let routine = parse(json!({"no_agent": false, "script": "read.sh"}));
        assert_eq!((routine.script, routine.extras), (None, vec![("Script", "read.sh".into())]));
    }

    #[test]
    fn finds_what_needs_attention() {
        let issue = |job| parse(job).issue(now()).map(|(issue, reason)| (issue, reason.to_owned()));
        let failed = json!({"id": "e", "status": "failed", "error": "No key"});
        let is = |issue, reason: &str| Some((issue, reason.to_owned()));
        assert_eq!(
            issue(json!({"latest_execution": failed, "last_error": "old"})),
            is(Issue::Failed, "No key")
        );
        assert_eq!(issue(json!({"last_status": "error", "last_error": "Oh"})), is(Issue::Failed, "Oh"));
        let delivery = json!({"last_status": "delivery_failed", "last_delivery_error": "Gone"});
        assert_eq!(issue(delivery), is(Issue::Undelivered, "Gone"));
        let queued = json!({"id": "e", "status": "completed", "delivery_outcome": "queued"});
        assert_eq!(issue(json!({"latest_execution": queued, "last_delivery_error": "old"})), None);
        let refused = json!({"last_fire_error": {"at": "x", "detail": "No gateway"}});
        assert_eq!(issue(refused), is(Issue::NotStarted, "No gateway"));
        // It worked since then, and Hermes keeps this for its own statistics.
        assert_eq!(issue(json!({"last_status": "ok", "last_failure": {"detail": "old"}})), None);
        // A run that goes on makes the last one old.
        let live = json!({"last_status": "error", "last_error": "Oh", "live_execution": {"id": "f"}});
        assert_eq!(issue(live.clone()), None);
        assert_eq!(parse(live).soon(now()), "Running");
        let running = json!({"latest_execution": {"id": "e", "status": "claimed"}, "last_status": "error"});
        assert!(parse(running).is_running);
    }

    #[test]
    fn a_run_can_be_late() {
        let at = |time: &str| parse(json!({"next_run_at": time}));
        let late = at("2026-02-03T08:40:00+00:00");
        assert_eq!(late.issue(now()).map(|(issue, _)| issue), Some(Issue::Late));
        assert_eq!((late.group(now()), late.soon(now())), (Group::Attention, "Late".into()));
        let soon = at("2026-02-03T08:50:00+00:00");
        assert_eq!((soon.issue(now()), soon.soon(now())), (None, "now".into()));
        let paused = parse(json!({"next_run_at": "2026-02-03T08:40:00+00:00", "state": "paused"}));
        assert_eq!((paused.issue(now()), paused.group(now())), (None, Group::Paused));
    }

    #[test]
    fn knows_what_can_be_paused() {
        let once = json!({"kind": "once", "run_at": "2026-02-03T08:00:00+00:00"});
        assert!(!parse(json!({"state": "completed", "schedule": once.clone()})).can_switch());
        assert!(!parse(json!({"state": "error", "schedule": once.clone()})).can_switch());
        assert!(parse(json!({"state": "error"})).can_switch());
        let mut routine = parse(json!({"schedule": once}));
        assert!(routine.is_once && routine.can_switch());
        routine.switch(true);
        assert_eq!((routine.group(now()), routine.soon(now())), (Group::Paused, "Paused".into()));
        routine.switch(false);
        assert_eq!((routine.group(now()), routine.soon(now())), (Group::Scheduled, String::new()));
    }

    #[test]
    fn says_whose_clock_it_is() {
        assert_eq!(&*parse(json!({"timezone": "Asia/Tokyo"})).plan(), "Every day at 09:00, Tokyo time");
        let away = json!({"next_run_at": "2026-02-04T09:00:00-05:00"});
        assert_eq!(&*parse(away).plan(), "Every day at 09:00, UTC−5");
        // It doesn't matter for these.
        let every = json!({"timezone": "Asia/Tokyo", "schedule": {"kind": "interval", "minutes": 30}});
        assert_eq!(&*parse(every).plan(), "Every 30 minutes");
        let once = json!({"kind": "once", "run_at": "2026-02-04T09:00:00-05:00"});
        assert_eq!(&*parse(json!({"schedule": once})).plan(), "Once, 4 Feb 2026 at 14:00");
    }

    #[test]
    fn puts_the_routines_in_order() {
        let routine = |name: &str, job: Value| Routine { title: name.to_owned().into(), ..parse(job) };
        let running = json!({"live_execution": {"id": "e"}, "next_run_at": "2026-02-08T09:00:00+00:00"});
        let all = vec![
            routine("done", json!({"state": "completed"})),
            routine("paused b", json!({"state": "paused"})),
            routine("Paused a", json!({"state": "paused"})),
            routine("tomorrow", json!({})),
            routine("today", json!({"next_run_at": "2026-02-03T10:00:00+00:00"})),
            routine("running", running),
            routine("broken", json!({"last_status": "error"})),
        ];
        let all = arrange(all, now());
        let names: Vec<_> = all.iter().map(|it| &*it.title).collect();
        assert_eq!(names, ["broken", "running", "today", "tomorrow", "Paused a", "paused b", "done"]);
    }

    #[test]
    fn reads_runs() {
        let answer = json!({"limit": 20, "runs": [
            {"id": "cron_a1_3", "source": "cron", "started_at": 30.0, "ended_at": null, "scheduler_owned": true},
            {"id": "cron_a1_2", "source": "cron", "started_at": 20.0, "ended_at": 25.5, "preview": "Two\nthings",
                "title": "A · title", "execution_outcome": {"status": "completed", "delivery_outcome": "failed"}},
            {"id": "cron_a1_1", "source": "cron", "started_at": 10.0, "ended_at": null},
            {"id": "cron_output:a1:exec:0", "source": "cron_output", "started_at": 5.0, "ended_at": 5.0,
                "title": "FAILED · No key", "preview": null},
            {"id": "cron_output:a1:x", "source": "cron_output", "title": "42 files", "preview": "42 files"},
            {"title": "No id"},
        ]});
        let key = parse(json!({})).key;
        let runs = super::runs(&key, &"News".into(), &answer).unwrap();
        let outcomes: Vec<_> =
            runs.iter().map(|run| (run.chat.is_some(), run.outcome, &*run.preview)).collect();
        assert_eq!(
            outcomes,
            [
                (true, Some(Outcome::Running), ""),
                (true, Some(Outcome::Undelivered), "Two things"),
                // It never ended, and Hermes doesn't say why.
                (true, None, ""),
                (false, Some(Outcome::Failed), "No key"),
                (false, None, "42 files"),
            ]
        );
        assert_eq!((runs[1].took, runs[3].took), (Some(5.5), None));
        let chat = runs[1].chat.as_ref().unwrap();
        assert_eq!((&*chat.key.id, &*chat.key.profile, &*chat.title), ("cron_a1_2", "work", "News"));
        assert_eq!(super::runs(&key, &"News".into(), &json!([])), None);
    }

    #[test]
    fn names_the_places_for_results() {
        let answer = json!({"targets": [
            {"id": "local", "name": "Local (save only)", "home_target_set": true},
            {"id": "telegram", "name": "Telegram", "home_target_set": true},
            {"id": "slack", "name": "Slack", "home_target_set": false},
            {"id": "bot-chat:work", "name": "bot"},
            {"name": "No id"},
        ]});
        let targets = targets(&answer);
        let names: Vec<_> = targets.iter().map(|it| (&*it.id, &*it.name)).collect();
        assert_eq!(names, [("telegram", "Telegram"), ("bot-chat:work", "Chat with work")]);
        assert_eq!(target_name("inbox,telegram", &targets), "Inbox, Telegram");
        assert_eq!(target_name("telegram:12:3", &targets), "Telegram:12:3");
        assert_eq!(target_name("", &targets), "");
        assert_eq!(target_name("bot-chat:home", &targets), "Chat with home");
        assert_eq!(super::targets(&json!(null)), []);
    }

    #[test]
    fn sends_only_what_changed() {
        let old = Fields {
            name: "News".into(),
            prompt: "Read".into(),
            schedule: "0 9 * * *".into(),
            deliver: "local".into(),
            zone: None,
        };
        assert_eq!(old.changes(&old), None);
        let new = Fields { name: "Morning".into(), ..old.clone() };
        assert_eq!(new.changes(&old), Some(json!({"name": "Morning"})));
        // The zone belongs to the schedule.
        let zone = Some("Europe/Berlin".to_owned());
        assert_eq!(Fields { zone: zone.clone(), ..old.clone() }.changes(&old), None);
        let new = Fields { schedule: "0 8 * * *".into(), zone, ..old.clone() };
        let expected = json!({"schedule": "0 8 * * *", "timezone": "Europe/Berlin"});
        assert_eq!(new.changes(&old), Some(expected));
        let expected =
            json!({"name": "Morning", "prompt": "Read", "schedule": "0 9 * * *", "deliver": "local"});
        assert_eq!(Fields { name: "Morning".into(), ..old.clone() }.to_new(), expected);
        assert_eq!(Fields { name: String::new(), ..old }.to_new().get("name"), None);
    }
}
