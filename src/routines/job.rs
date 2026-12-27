//! What Hermes says about a routine and its runs. It calls them cron jobs, and any field can be missing.

use super::{
    due::{Change, Due, time},
    schedule::{Clock, Moment, Schedule},
};
use crate::{
    ago::{ago, until, when},
    chat::{ChatKey, ChatRef},
    ids::{ChatId, ProfileId, RoutineId},
    models::Choice,
    routines::RoutineKey,
    theme::profile_hue,
    transcript::one_line,
};
use gpui::SharedString;
use jiff::{Timestamp, tz::TimeZone};
use serde_json::{Map, Value, json};
use std::cmp::Ordering;

/// A run that is later than this won't come on its own. Hermes itself allows it as much.
const GRACE: i64 = 15 * 60;

/// What Hermes says about an attempt that began nothing, since a run was going on already.
const NOT_BEGUN: &str = "Fire claim was not acquired";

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
    /// Hermes ended while it ran.
    Interrupted,
    /// It ran, and the result didn't arrive.
    Undelivered,
    /// Hermes tried to start it.
    NotStarted,
    /// Hermes can't find out when it runs next.
    NotPlanned,
    /// Hermes let its time pass.
    Missed,
    /// It should have run a while ago.
    Late,
}

impl Issue {
    pub fn title(self) -> &'static str {
        match self {
            Self::Failed => "The last run failed",
            Self::Interrupted => "The last run was interrupted",
            Self::Undelivered => "The last result didn't arrive",
            Self::NotStarted => "Hermes couldn't start it",
            Self::NotPlanned => "Hermes can't schedule it",
            Self::Missed => "It missed a run",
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
    Interrupted,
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
            Self::Interrupted => "Interrupted",
            Self::Undelivered => "Not delivered",
            Self::Stopped => "Stopped",
            Self::Missed => "Missed",
        }
    }

    pub fn is_bad(self) -> bool {
        matches!(self, Self::Failed | Self::Interrupted | Self::Undelivered)
    }

    fn of_execution(execution: &Value) -> Option<Self> {
        Some(match execution["status"].as_str()? {
            "claimed" | "running" => Self::Running,
            "completed" if execution["delivery_outcome"] == "failed" => Self::Undelivered,
            "completed" => Self::Done,
            "failed" => Self::Failed,
            // Nobody knows how it ended.
            "unknown" => Self::Interrupted,
            "cancelled" => Self::Stopped,
            "missed" => Self::Missed,
            _ => return None,
        })
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Routine {
    /// The id is the one of the job.
    pub key: RoutineKey,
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
    due: Due,
    pub last: Option<Timestamp>,
    pub outcome: Option<Outcome>,
    pub is_running: bool,
    /// The attempt that runs now.
    pub live: Option<String>,
    /// The run that Hermes can be told to stop. An older one doesn't say, and can't stop any.
    pub stoppable: Option<String>,
    /// Whether it is finished for good once this run is over, also if the user stops it.
    pub is_last_run: bool,
    /// It has ended with an error, and won't run again on its own.
    is_spent: bool,
    problem: Option<(Issue, String)>,
    pub deliver: String,
    /// Hermes loads them before each run, in this order.
    pub skills: Vec<String>,
    /// Without one, it is the default of the profile. Either of the two names in it can be empty.
    pub model: Option<Choice>,
    /// Its model is at an address of its own, and belongs to that.
    pub has_address: bool,
    /// What else it uses, for the page of the routine. The form names what it can't change of that.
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
        profile: &ProfileId,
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
            // Hermes doesn't run it then, whatever else it says.
            state if job["enabled"] == false && state != Some("error") => State::Paused,
            _ => State::Scheduled,
        };
        let execution = last_execution(job);
        let live = &job["live_execution"];
        let latest = Outcome::of_execution(execution);
        let is_running =
            latest == Some(Outcome::Running) || live.as_object().is_some_and(|live| !live.is_empty());
        // What was missed isn't a run, and the one before it is the last.
        let ended = latest.filter(|it| !matches!(it, Outcome::Running | Outcome::Missed));
        let last = match ended {
            Some(Outcome::Interrupted) => time(&execution["started_at"]).or(time(&execution["claimed_at"])),
            Some(_) => time(&execution["finished_at"]),
            None => None,
        };
        let outcome = ended.or(match job["last_status"].as_str() {
            Some("ok" | "delivery_queued") => Some(Outcome::Done),
            Some("delivery_failed") => Some(Outcome::Undelivered),
            Some("error" | "blocked_config") => Some(Outcome::Failed),
            Some("cancelled") => Some(Outcome::Stopped),
            _ => None,
        });
        let live = if latest == Some(Outcome::Running) { execution } else { live };
        let due = Due::parse(job, parsed, clock.zone.clone());
        let next = if state == State::Scheduled { due.next(Change::Nothing, now) } else { None };
        let mut routine = Self {
            key: RoutineKey { machine: machine.clone(), profile: profile.clone(), id: RoutineId::new(id) },
            title: title.into(),
            name,
            prompt,
            script: script.clone().filter(|_| job["no_agent"] == true),
            schedule,
            words: one_line(&words).into(),
            is_once,
            clock,
            state,
            next: next.filter(|_| !is_spent),
            due,
            last: last.or(time(&job["last_run_at"])),
            outcome,
            is_running,
            live: text(&live["id"]),
            stoppable: text(&job["live_execution"]["id"]),
            is_last_run: is_last_run(job),
            is_spent,
            problem: None,
            deliver: text(&job["deliver"])
                .or_else(|| texts(&job["deliver"]))
                .unwrap_or_else(|| "local".into()),
            skills: skills(job),
            model: model(job),
            has_address: text(&job["base_url"]).is_some(),
            extras: extras(job, script),
            latest: format!(
                "{} {} {}",
                job["latest_execution"]["id"], job["latest_execution"]["status"], job["last_run_at"]
            ),
            hue: profile_hue(profile),
        };
        routine.problem = routine.find_problem(job);
        Some(routine)
    }

    /// Why the last run needs the user. A run that goes on now makes that old.
    fn find_problem(&self, job: &Value) -> Option<(Issue, String)> {
        let execution = last_execution(job);
        let reason = |reasons: &[&Value]| reasons.iter().find_map(|reason| text(reason)).unwrap_or_default();
        // Hermes says with the last run how it ended. An older one says it only for the routine, and so does one
        // that let a run pass since then.
        let has_missed = execution["status"] == "missed";
        let has_failed = match execution["status"].as_str() {
            Some(status) if !has_missed => status == "failed",
            _ => job["last_status"] == "error" || text(&job["last_error"]).is_some(),
        };
        let is_lost = match execution["delivery_outcome"].as_str() {
            Some(outcome) => outcome == "failed",
            None => job["last_status"] == "delivery_failed" || text(&job["last_delivery_error"]).is_some(),
        };
        if self.is_running {
            None
        } else if job["state"] == "error" && !self.is_once {
            Some((Issue::NotPlanned, reason(&[&job["last_error"]])))
        } else if execution["status"] == "unknown" {
            Some((Issue::Interrupted, reason(&[&execution["error"]])))
        } else if has_failed {
            let own = if has_missed { &Value::Null } else { &execution["error"] };
            let reasons = [own, &job["last_error"], &job["last_failure"]["detail"]];
            Some((Issue::Failed, reason(&reasons)))
        } else if is_lost {
            Some((Issue::Undelivered, reason(&[&job["last_delivery_error"]])))
        } else if has_missed {
            Some((Issue::Missed, reason(&[&execution["error"]])))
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
            .then_some((Issue::Late, "Maybe it was paused, Hermes was off, or its scheduler doesn't run."))
    }

    /// When it runs next after a change that is made now. While it is paused, only to resume it starts anything.
    pub fn next_after(&self, change: Change, now: Timestamp) -> Option<Timestamp> {
        let is_resumed = matches!(change, Change::Resume);
        let can_run = self.state == if is_resumed { State::Paused } else { State::Scheduled };
        self.due.next(change, now).filter(|_| can_run)
    }

    /// Whether Hermes may start it as soon as this change is made, which costs money.
    pub fn starts_at_once(&self, change: Change, now: Timestamp) -> bool {
        self.next_after(change, now).is_some_and(|next| next <= now)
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
        (self.is_running, self.outcome, self.last) = (old.is_running, old.outcome, old.last);
        self.live = old.live.clone();
        (self.stoppable, self.is_last_run) = (old.stoppable.clone(), old.is_last_run);
        self.latest = old.latest.clone();
        if self.state == old.state {
            self.problem = old.problem.clone();
        }
    }

    /// Shows at once what the user wants, until Hermes says it.
    pub fn switch(&mut self, is_paused: bool) {
        self.state = if is_paused { State::Paused } else { State::Scheduled };
        // Hermes finds the next run again when it goes on.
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
            (State::Paused, _) if self.starts_at_once(Change::Resume, now) => {
                "None while it is paused. It may run at once when it is resumed".into()
            }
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

/// The last attempt to run it. One that began nothing says nothing about the routine.
fn last_execution(job: &Value) -> &Value {
    let last = &job["latest_execution"];
    if last["error"] == NOT_BEGUN { &Value::Null } else { last }
}

/// Follows `_advance_after_run` in `cron/jobs.py`. A run that the user started before its time counts for nothing.
/// One that runs only once is counted when it starts, the others when they end.
fn is_last_run(job: &Value) -> bool {
    if job["fire_claim"]["extra_slot"].is_string() {
        return false;
    }
    let is_once = job["schedule"]["kind"] == "once";
    let done = job["repeat"]["completed"].as_i64().unwrap_or(0) + i64::from(!is_once);
    match job["repeat"]["times"].as_i64().filter(|times| *times > 0) {
        Some(times) => done >= times,
        None => is_once,
    }
}

/// An older Hermes has only one, in a field of its own.
fn skills(job: &Value) -> Vec<String> {
    let all: Vec<_> = job["skills"].as_array().into_iter().flatten().filter_map(text).collect();
    if all.is_empty() { text(&job["skill"]).into_iter().collect() } else { all }
}

fn model(job: &Value) -> Option<Choice> {
    let name = |field: &str| SharedString::from(text(&job[field]).unwrap_or_default());
    let choice = Choice { provider: name("provider"), model: name("model") };
    (!choice.provider.is_empty() || !choice.model.is_empty()).then_some(choice)
}

/// What a routine has besides the usual. It stays when the routine is edited, since Hermes gets only what changed.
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
    let choice = |field: &str, yes: &str, no: &str| {
        job[field].as_bool().map(|is_on| if is_on { yes.to_owned() } else { no.to_owned() })
    };
    // Without any, the agent has no tools at all. `no_mcp` isn't one, but keeps those of MCP servers out.
    let tools = job["enabled_toolsets"].as_array().map(|all| {
        let names: Vec<_> = all.iter().filter_map(text).filter(|name| name != "no_mcp").collect();
        match names.len() < all.len() {
            _ if names.is_empty() => "None".into(),
            true => format!("{}, no MCP servers", names.join(", ")),
            false => names.join(", "),
        }
    });
    let count = |field: &str| job[field].as_i64();
    [
        ("Skills", texts(&job["skills"]).or_else(|| text(&job["skill"]))),
        ("Script", script.filter(|_| job["no_agent"] != true)),
        ("Runs only if", text(&job["monitor_script"]).or_else(|| text(&job["monitor_url"]))),
        ("Program", text(&job["interpreter"])),
        ("Model", model),
        ("Model address", text(&job["base_url"])),
        ("Thinking", text(&job["reasoning_effort"])),
        ("Tools", tools),
        (
            "Context",
            texts(&job["context_from"])
                .map(|from| if from == "self" { "Its last result".into() } else { from }),
        ),
        ("Folder", text(&job["workdir"])),
        ("Limit", times),
        ("Failures go to", text(&job["failure_deliver"])),
        ("Result text", choice("wrap_response", "Sent with a heading", "Sent as it is")),
        (
            "Replies",
            choice("attach_to_session", "The chat knows the results", "The chat doesn't know the results"),
        ),
        ("Missed runs", choice("catch_up", "Made up for later", "Left out")),
        ("Can be late by", count("grace_minutes").map(|minutes| format!("{minutes} minutes"))),
        ("Delay", count("jitter_seconds").map(|seconds| format!("Up to {seconds} seconds"))),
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
    pub id: ChatId,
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

/// The runs in the answer of Hermes, the newest first. What can't be read is left out, and so is what began nothing.
/// `live` is the attempt that runs now.
pub fn runs(
    routine: &RoutineKey,
    title: &SharedString,
    live: Option<&str>,
    answer: &Value,
) -> Option<Vec<Run>> {
    let run = |run: &Value| {
        let id = ChatId::new(text(&run["id"])?);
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
        if said.is_some_and(|(_, reason)| reason == NOT_BEGUN) {
            return None;
        }
        // Hermes owns only its last attempt, which can be one that it refused while this run goes on.
        let is_live = live.is_some_and(|live| run["cron_execution_id"] == live);
        let is_running = is_chat && run["ended_at"].is_null() && (run["scheduler_owned"] == true || is_live);
        let outcome = match is_running {
            true => Some(Outcome::Running),
            // Hermes names its attempt, but not how that ended.
            false
                if run["cron_execution_id"].is_string()
                    && run["execution_outcome"].is_null()
                    && run["ended_at"].is_null()
                    && run["scheduler_owned"] == false =>
            {
                Some(Outcome::Interrupted)
            }
            false => Outcome::of_execution(&run["execution_outcome"]).or(said.map(|(outcome, _)| outcome)),
        };
        let preview = text(&run["preview"]).or_else(|| said.map(|(_, reason)| reason.to_owned()));
        let preview = preview.or((!is_chat).then_some(title_of_run)).unwrap_or_default();
        let started_at = run["started_at"].as_f64().filter(|start| *start > 0.);
        let took = run["ended_at"].as_f64().zip(started_at).map(|(end, start)| end - start);
        let key =
            ChatKey { machine: routine.machine.clone(), profile: routine.profile.clone(), id: id.clone() };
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
    pub skills: Vec<String>,
    /// There is none if it is the default of the profile.
    pub model: Option<Choice>,
}

/// The fields for a model. Without one, they are empty, and then Hermes takes the default of the profile.
fn model_fields(model: Option<&Choice>) -> [(&'static str, Value); 2] {
    let value = |text: Option<&SharedString>| match text {
        Some(text) if !text.is_empty() => Value::from(text.as_ref()),
        _ => Value::Null,
    };
    [("model", value(model.map(|it| &it.model))), ("provider", value(model.map(|it| &it.provider)))]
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
        if !self.skills.is_empty() {
            body["skills"] = self.skills.clone().into();
        }
        for (field, value) in model_fields(self.model.as_ref()).into_iter().filter(|(_, it)| !it.is_null()) {
            body[field] = value;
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
        if self.skills != old.skills {
            changes.insert("skills".into(), self.skills.clone().into());
        }
        // One without the other could be a model that the provider doesn't have.
        if self.model != old.model {
            changes.extend(model_fields(self.model.as_ref()).map(|(field, value)| (field.to_owned(), value)));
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
    fn an_interrupted_run_is_not_done() {
        let unknown = json!({"id": "e", "status": "unknown", "error": "Scheduler restarted",
            "claimed_at": "2026-02-03T08:00:00+00:00", "finished_at": "2026-02-03T08:30:00+00:00"});
        let before = json!({"latest_execution": unknown, "last_status": "ok",
            "last_run_at": "2026-02-01T09:00:00+00:00"});
        let routine = parse(before);
        let issue = routine.issue(now()).map(|(issue, reason)| (issue.title(), reason));
        assert_eq!(issue, Some(("The last run was interrupted", "Scheduler restarted")));
        assert_eq!(routine.group(now()), Group::Attention);
        assert_eq!(routine.last_in_words(now(), &TimeZone::UTC), "Today at 08:00 · Interrupted");
        assert_eq!(routine.before(now()), "Interrupted 1h");
    }

    #[test]
    fn a_missed_run_says_nothing_about_the_one_before() {
        let missed = json!({"id": "e", "status": "missed", "error": "missed ×2 (skipped)",
            "claimed_at": "2026-02-03T08:00:00+00:00", "finished_at": "2026-02-03T08:00:00+00:00"});
        let parse = |status: &str, error: Value| {
            parse(json!({"latest_execution": missed, "last_status": status, "last_error": error,
                "last_run_at": "2026-02-01T09:00:00+00:00"}))
        };
        let routine = parse("ok", Value::Null);
        let issue = routine.issue(now()).map(|(issue, reason)| (issue.title(), reason));
        assert_eq!(issue, Some(("It missed a run", "missed ×2 (skipped)")));
        // That is the last one that did run.
        assert_eq!(routine.last_in_words(now(), &TimeZone::UTC), "Sun 1 Feb at 09:00 · Done");
        let failed = parse("error", json!("No key"));
        assert_eq!(failed.issue(now()), Some((Issue::Failed, "No key")));
    }

    #[test]
    fn says_why_hermes_cannot_schedule_it() {
        let job = json!({"state": "error", "next_run_at": null, "last_error": "No croniter",
            "latest_execution": {"id": "e", "status": "completed"}, "last_status": "ok"});
        let routine = parse(job);
        let issue = routine.issue(now()).map(|(issue, reason)| (issue.title(), reason));
        assert_eq!(issue, Some(("Hermes can't schedule it", "No croniter")));
        assert_eq!((routine.group(now()), routine.can_switch()), (Group::Attention, true));
    }

    #[test]
    fn one_that_is_switched_off_does_not_run() {
        let off = |state: &str| parse(json!({"enabled": false, "state": state}));
        assert_eq!((off("scheduled").state, off("scheduled").group(now())), (State::Paused, Group::Paused));
        assert_eq!(off("completed").state, State::Finished);
        assert_eq!(off("error").group(now()), Group::Attention);
        assert_eq!(parse(json!({"enabled": null})).state, State::Scheduled);
    }

    #[test]
    fn knows_whether_a_click_starts_a_run() {
        let due = "2026-01-30T09:00:00+00:00";
        let failed = json!({"last_status": "error", "last_run_at": "2026-02-03T03:00:00+00:00"});
        let resumes = |routine: &Routine| routine.starts_at_once(Change::Resume, now());
        let hourly = Schedule::parse("every 1h").unwrap();
        let saves =
            |routine: &Routine| routine.starts_at_once(Change::Schedule(&hourly, &TimeZone::UTC), now());
        // One that is paused here keeps the time, too.
        let mut routine = parse(json!({"next_run_at": due}));
        assert!(!resumes(&routine));
        routine.switch(true);
        assert!(resumes(&routine));
        assert_eq!((routine.issue(now()), routine.group(now())), (None, Group::Paused));
        routine.switch(false);
        assert!(!resumes(&routine));
        // While it is paused, a new schedule starts nothing.
        let mut routine = parse(failed);
        assert!(saves(&routine) && !resumes(&routine));
        routine.switch(true);
        assert!(!saves(&routine));
        assert!(!saves(&parse(json!({}))));
    }

    #[test]
    fn shows_when_a_failed_run_is_pulled_forward() {
        let every = json!({"kind": "interval", "minutes": 60});
        let mut job = json!({"schedule": every, "next_run_at": "2026-02-03T09:50:00+00:00",
            "last_status": "error", "last_run_at": "2026-02-03T07:40:00+00:00"});
        assert_eq!(parse(job.clone()).soon(now()), "in 10m");
        job["last_run_at"] = "2026-02-03T03:00:00+00:00".into();
        assert_eq!(parse(job).soon(now()), "now");
    }

    #[test]
    fn a_run_that_goes_on_was_not_interrupted() {
        // Hermes refused another run meanwhile, and that attempt is newer.
        let refused = json!({"id": "e2", "status": "failed", "error": "Fire claim was not acquired",
            "finished_at": "2026-02-03T08:58:00+00:00"});
        let live = json!({"id": "e1", "status": "running"});
        let routine = parse(json!({"latest_execution": refused, "live_execution": live}));
        assert!(routine.is_running);
        let answer = json!({"runs": [
            {"id": "local-1", "source": "cron", "started_at": 8.0, "ended_at": null, "scheduler_owned": false,
                "cron_execution_id": "e1"},
            {"id": "local-0", "source": "cron", "started_at": 2.0, "ended_at": null, "scheduler_owned": false,
                "cron_execution_id": "e0"},
            {"id": "cron_output:a1:exec:0", "source": "cron_output", "title": "FAILED · Fire claim was not acquired",
                "preview": "Fire claim was not acquired"},
        ]});
        let runs = super::runs(&routine.key, &"News".into(), routine.live.as_deref(), &answer).unwrap();
        let outcomes: Vec<_> = runs.iter().map(|run| run.outcome).collect();
        assert_eq!(outcomes, [Some(Outcome::Running), Some(Outcome::Interrupted)]);

        // Then it ended well, and the refused one says nothing about it.
        let ended = json!({"latest_execution": refused, "live_execution": null, "last_status": "ok",
            "last_run_at": "2026-02-03T08:59:00+00:00"});
        let routine = parse(ended);
        assert_eq!((routine.issue(now()), routine.group(now())), (None, Group::Scheduled));
        assert_eq!(routine.last_in_words(now(), &TimeZone::UTC), "Today at 08:59 · Done");
        // Any other reason counts.
        let failed = json!({"id": "e3", "status": "failed", "error": "No key"});
        assert_eq!(parse(json!({"latest_execution": failed})).group(now()), Group::Attention);
    }

    #[test]
    fn names_what_the_form_does_not_show() {
        let extras = |job| parse(job).extras;
        let job = json!({"grace_minutes": 0, "jitter_seconds": 90, "base_url": "http://localhost:1/v1",
            "interpreter": "/opt/python", "attach_to_session": true, "wrap_response": false,
            "enabled_toolsets": [], "catch_up": false});
        let labels: Vec<_> =
            extras(job).into_iter().map(|(label, value)| format!("{label}: {value}")).collect();
        assert_eq!(
            labels,
            [
                "Program: /opt/python",
                "Model address: http://localhost:1/v1",
                "Tools: None",
                "Result text: Sent as it is",
                "Replies: The chat knows the results",
                "Missed runs: Left out",
                "Can be late by: 0 minutes",
                "Delay: Up to 90 seconds",
            ]
        );
        assert_eq!(extras(json!({"enabled_toolsets": null, "catch_up": null, "base_url": ""})), []);
        let tools = |names: &[&str]| extras(json!({"enabled_toolsets": names}))[0].1.clone();
        assert_eq!(tools(&["web", "search"]), "web, search");
        assert_eq!(tools(&["web", "search", "no_mcp"]), "web, search, no MCP servers");
        assert_eq!(tools(&["no_mcp"]), "None");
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
            {"id": "local-1", "source": "cron", "started_at": 8.0, "ended_at": null, "scheduler_owned": false,
                "cron_execution_id": "e1"},
            {"id": "cron_output:a1:exec:0", "source": "cron_output", "started_at": 5.0, "ended_at": 5.0,
                "title": "FAILED · No key", "preview": null},
            {"id": "cron_output:a1:x", "source": "cron_output", "title": "42 files", "preview": "42 files"},
            {"title": "No id"},
        ]});
        let key = parse(json!({})).key;
        let runs = super::runs(&key, &"News".into(), None, &answer).unwrap();
        let outcomes: Vec<_> =
            runs.iter().map(|run| (run.chat.is_some(), run.outcome, &*run.preview)).collect();
        assert_eq!(
            outcomes,
            [
                (true, Some(Outcome::Running), ""),
                (true, Some(Outcome::Undelivered), "Two things"),
                // It never ended, and Hermes doesn't say why.
                (true, None, ""),
                (true, Some(Outcome::Interrupted), ""),
                (false, Some(Outcome::Failed), "No key"),
                (false, None, "42 files"),
            ]
        );
        assert_eq!((runs[1].took, runs[4].took), (Some(5.5), None));
        let chat = runs[1].chat.as_ref().unwrap();
        assert_eq!((&*chat.key.id, &*chat.key.profile, &*chat.title), ("cron_a1_2", "work", "News"));
        assert_eq!(super::runs(&key, &"News".into(), None, &json!([])), None);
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
            skills: vec!["web".into()],
            ..Fields::default()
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
        let expected = json!({"name": "Morning", "prompt": "Read", "schedule": "0 9 * * *", "deliver": "local", "skills": ["web"]});
        assert_eq!(Fields { name: "Morning".into(), ..old.clone() }.to_new(), expected);
        assert_eq!(Fields { name: String::new(), ..old }.to_new().get("name"), None);
    }

    #[test]
    fn changes_the_model_and_the_skills_on_their_own() {
        let old =
            parse(json!({"skills": ["web", "gone"], "model": "opus", "provider": "a", "script": "x.sh"}));
        assert_eq!((&old.skills, old.has_address), (&vec!["web".into(), "gone".into()], false));
        let old = Fields { skills: old.skills, model: old.model, ..Fields::default() };
        let model = |provider: &'static str, model: &'static str| {
            Some(Choice { provider: provider.into(), model: model.into() })
        };
        assert_eq!(old.model, model("a", "opus"));
        let new = Fields { model: None, ..old.clone() };
        assert_eq!(new.changes(&old), Some(json!({"model": null, "provider": null})));
        assert_eq!(new.to_new().get("model"), None);
        let new = Fields { model: model("b", "opus"), ..old.clone() };
        assert_eq!(new.changes(&old), Some(json!({"model": "opus", "provider": "b"})));
        assert_eq!((&new.to_new()["model"], &new.to_new()["provider"]), (&json!("opus"), &json!("b")));
        let new = Fields { skills: Vec::new(), ..old.clone() };
        assert_eq!(new.changes(&old), Some(json!({"skills": []})));
        // What is gone in Hermes stays when something else changes.
        let new = Fields { name: "New".into(), ..old.clone() };
        assert_eq!(new.changes(&old), Some(json!({"name": "New"})));

        assert_eq!(parse(json!({"skill": "web"})).skills, ["web"]);
        assert_eq!(parse(json!({"provider": "a"})).model, model("a", ""));
        assert_eq!(parse(json!({"model": "", "provider": null})).model, None);
        assert!(parse(json!({"model": "opus", "base_url": "http://localhost:1"})).has_address);
    }

    #[test]
    fn knows_the_run_that_can_be_stopped() {
        let read = |job: Value| {
            let now = "2026-02-03T09:00:00Z".parse().unwrap();
            Routine::parse(&"m".into(), &"p".into(), &job, &TimeZone::UTC, now).unwrap()
        };
        let running = json!({"id": "a", "latest_execution": {"id": "e", "status": "running"}});
        // An older Hermes doesn't say, and then there is nothing to stop.
        assert_eq!(read(running).stoppable, None);
        assert_eq!(read(json!({"id": "a", "live_execution": null})).stoppable, None);
        // The newest row can be a run that was refused, while the one before goes on.
        let hidden = json!({
            "id": "a",
            "latest_execution": {"id": "f", "status": "failed", "error": NOT_BEGUN},
            "live_execution": {"id": "e", "status": "running"},
        });
        assert_eq!(read(hidden).stoppable.as_deref(), Some("e"));
    }

    #[test]
    fn knows_the_last_run() {
        let job = |kind: &str, times: Value, completed: i64, extra: bool| {
            let mut job =
                json!({"schedule": {"kind": kind}, "repeat": {"times": times, "completed": completed}});
            if extra {
                job["fire_claim"] = json!({"extra_slot": "2026-02-04T09:00:00Z"});
            }
            is_last_run(&job)
        };
        // Once is counted when it starts.
        assert!(job("once", json!(1), 1, false));
        assert!(job("once", Value::Null, 0, false));
        assert!(!job("once", json!(1), 0, true));
        assert!(!job("interval", Value::Null, 7, false));
        assert!(!job("interval", json!(3), 1, false));
        assert!(job("interval", json!(3), 2, false));
        assert!(!job("interval", json!(3), 2, true));
    }
}
