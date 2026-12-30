//! What Hermes did to a routine in a chat, from the answer of its tool, and whether that can still be undone.
//!
//! Hermes says which new routines it saved without a question. What a changed one was before, it never says.

use super::{RoutineKey, job::Routine};
use crate::{
    dm::Asked,
    ids::RoutineId,
    kanban::Handed,
    transcript::{list, one_line, string},
};
use jiff::{Timestamp, tz::TimeZone};
use serde_json::{Value, json};

/// If a call is very large, Hermes cuts its texts here, in characters.
const CUT: usize = 4096;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Act {
    Added,
    Changed,
    Paused,
    Resumed,
    Deleted,
}

impl Act {
    pub fn title(self) -> &'static str {
        match self {
            Self::Added => "Added",
            Self::Changed => "Changed",
            Self::Paused => "Paused",
            Self::Resumed => "Resumed",
            Self::Deleted => "Deleted",
        }
    }

    fn of(action: &str) -> Option<Self> {
        Some(match action {
            "create" => Self::Added,
            "update" => Self::Changed,
            "pause" => Self::Paused,
            "resume" => Self::Resumed,
            "remove" => Self::Deleted,
            _ => return None,
        })
    }
}

/// A call of the tool that changes a routine, of the one that hands out a task on the kanban board, or of the one that
/// writes to another agent.
#[derive(Clone, Debug, PartialEq)]
pub enum Call {
    Known(Saved),
    Handed(Handed),
    /// A message to another agent.
    Asked(Asked),
    /// The stored messages have the call and not its answer, which has to be asked for with the message that the turn
    /// answers.
    Unanswered {
        question: Option<i64>,
        name: String,
        args: Value,
        /// What the call alone says of a task.
        task: Option<Handed>,
        /// What it alone says of a message to another agent.
        asked: Option<Asked>,
    },
}

/// What became of a routine.
#[derive(Clone, Debug, PartialEq)]
pub struct Saved {
    pub act: Act,
    pub id: RoutineId,
    pub title: String,
    /// It is new, and nobody was asked.
    pub is_unasked: bool,
    /// The routine as Hermes saved it.
    job: Value,
    /// What it tells Hermes to do, as far as the call has it.
    prompt: Option<String>,
}

/// Whether a new routine can be deleted without a question.
#[derive(Clone, Debug, PartialEq)]
pub enum Undo {
    Now,
    /// It ran or runs, as this mark says. The user has to know that before.
    Ask {
        mark: String,
    },
    /// It isn't what Hermes saved any more.
    Changed,
    Finished,
}

/// The tool for routines, by all names that it had.
fn is_for_routines(name: &str) -> bool {
    matches!(name, "cronjob_manage" | "cronjob")
}

/// What a tool was told, if the call is one of it. A model can call it through another one.
pub fn told(name: &str, args: &Value, is_ours: fn(&str) -> bool) -> Option<Value> {
    if name != "tool_call" {
        return is_ours(name).then(|| args.clone());
    }
    let call = match object(&args["calls"]) {
        Value::Array(mut calls) if calls.len() == 1 => calls.remove(0),
        Value::Array(_) => return None,
        _ => args.clone(),
    };
    is_ours(string(&call, "name")).then(|| object(&call["arguments"]))
}

/// Hermes writes some objects and lists as JSON text.
pub fn object(value: &Value) -> Value {
    match value {
        Value::String(text) => serde_json::from_str(text).unwrap_or_default(),
        value => value.clone(),
    }
}

impl Call {
    /// Reads a call and its answer, which stored messages don't have.
    pub fn parse(name: &str, args: &Value, answer: &Value) -> Option<Self> {
        let task = Handed::parse(name, args);
        let asked = Asked::parse(name, args);
        if !answer.is_null() {
            return match (task, asked) {
                (Some(task), _) => task.answered(answer).map(Self::Handed),
                (_, Some(asked)) => asked.answered(answer).map(Self::Asked),
                _ => Saved::parse(name, args, answer).map(Self::Known),
            };
        }
        if task.is_none() && asked.is_none() {
            Act::of(string(&told(name, args, is_for_routines)?, "action"))?;
        }
        Some(Self::Unanswered { question: None, name: name.to_owned(), args: args.clone(), task, asked })
    }
}

impl Saved {
    /// Nothing comes of what failed, of what waits for the user, and of a change that changed nothing.
    fn parse(name: &str, args: &Value, answer: &Value) -> Option<Self> {
        let args = told(name, args, is_for_routines)?;
        let act = Act::of(string(&args, "action"))?;
        let answer = object(answer);
        let has_changed = act != Act::Changed || !string(&answer, "message").contains("nothing changed");
        if answer["success"] != true || answer["proposed"] == true || !has_changed {
            return None;
        }
        let job = if act == Act::Deleted { &answer["removed_job"] } else { &answer["job"] };
        let id = ["job_id", "id"].map(|key| string(job, key)).into_iter().find(|id| !id.is_empty())?;
        let name = one_line(string(job, "name"));
        // The first Hermes with this had another name for it.
        let unasked = [&answer["saved_without_card"], &answer["undo"]];
        Some(Self {
            act,
            id: RoutineId::new(id.to_owned()),
            title: if name.is_empty() { id.to_owned() } else { name },
            is_unasked: act == Act::Added && unasked.iter().any(|it| string(it, "job_id") == id),
            prompt: args["prompt"].as_str().map(str::to_owned),
            job: job.clone(),
        })
    }

    /// The routine as it was then, for as long as nobody knows how it is now.
    pub fn routine(&self, key: &RoutineKey, user: &TimeZone, now: Timestamp) -> Option<Routine> {
        let mut job = json!({"id": *self.id, "name": self.title, "schedule_display": self.job["schedule"]});
        for field in ["next_run_at", "enabled", "state", "timezone"] {
            job[field] = self.job[field].clone();
        }
        Routine::parse(&key.machine, &key.profile, &job, user, now)
    }

    /// Whether the new routine is still what Hermes saved, by all that the answer of the tool has of it.
    pub fn is_same(&self, now: &Value) -> bool {
        let then = &self.job;
        let same = |field: &str| is_equal(&then[field], &now[field]);
        let schedule = |text: &str| if text == "?" { String::new() } else { one_line(text) };
        let target = |job: &Value| match &job["deliver"] {
            Value::Null => json!("local"),
            target => target.clone(),
        };
        let has_schedule = schedule(string(then, "schedule")) == schedule(string(now, "schedule_display"));
        let fields = [
            "name",
            "model",
            "provider",
            "base_url",
            "script",
            "monitor_script",
            "monitor_url",
            "no_agent",
            "enabled_toolsets",
            "workdir",
            "interpreter",
            "timezone",
            "reasoning_effort",
            "attach_to_session",
        ];
        fields.into_iter().all(same)
            && has_schedule
            && target(then) == target(now)
            && skills(then) == skills(now)
            && self.has_same_context(now)
            && self.has_same_prompt(string(now, "prompt").trim())
            && now["enabled"] != false
            && !matches!(string(now, "state"), "paused" | "disabled")
    }

    /// What other routines, or its own last run, give it. The answer names itself apart from the others.
    fn has_same_context(&self, now: &Value) -> bool {
        let stored = &now["context_from"];
        let stored: Vec<_> = match stored.as_str() {
            Some(one) => vec![one],
            None => list(stored).filter_map(Value::as_str).collect(),
        };
        let is_self = |it: &&str| it.trim().eq_ignore_ascii_case("self") || **it == *self.id;
        let (own, others): (Vec<_>, Vec<_>) = stored.into_iter().partition(is_self);
        let then: Vec<_> = list(&self.job["context_from"]).filter_map(Value::as_str).collect();
        then == others && (self.job["continuity"] == true) != own.is_empty()
    }

    fn has_same_prompt(&self, now: &str) -> bool {
        if let Some(then) = &self.prompt {
            let is_cut = then.chars().count() == CUT;
            return then.trim() == now || is_cut && now.starts_with(then.trim());
        }
        // The answer has only its start.
        let then = string(&self.job, "prompt_preview");
        then.strip_suffix("...").map_or(then.trim() == now, |start| now.starts_with(start.trim()))
    }

    /// Whether it can be deleted, if this is the routine now. `agreed` is the mark that the user knows about.
    pub fn undo(&self, now: &Value, agreed: Option<&str>) -> Undo {
        // Its runs are kept for the user, and it won't run again.
        if matches!(string(now, "state"), "completed" | "error") {
            return Undo::Finished;
        }
        if !self.is_same(now) {
            return Undo::Changed;
        }
        match mark(now) {
            Some(mark) if agreed != Some(&mark) => Undo::Ask { mark },
            _ => Undo::Now,
        }
    }
}

/// Names the last run and how far it is. There is none if it never ran.
fn mark(job: &Value) -> Option<String> {
    let parts = [
        &job["latest_execution"]["id"],
        &job["latest_execution"]["status"],
        &job["live_execution"]["id"],
        &job["last_run_at"],
    ];
    let has_run = parts.iter().any(|part| !part.is_null());
    has_run.then(|| parts.map(Value::to_string).join(" "))
}

fn skills(job: &Value) -> Vec<&str> {
    let all: Vec<_> = list(&job["skills"]).filter_map(Value::as_str).collect();
    if all.is_empty() { job["skill"].as_str().filter(|it| !it.is_empty()).into_iter().collect() } else { all }
}

/// Hermes writes what isn't set in several ways.
fn is_equal(then: &Value, now: &Value) -> bool {
    let is_unset = |value: &Value| match value {
        Value::Null | Value::Bool(false) => true,
        Value::String(text) => text.is_empty(),
        Value::Array(all) => all.is_empty(),
        _ => false,
    };
    then == now || is_unset(then) && is_unset(now)
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::random;
    use proptest::prelude::*;

    /// The answer of Hermes for a new routine that it saved by itself.
    pub fn answer(id: &str, name: &str, prompt: &str) -> Value {
        json!({
            "success": true, "job_id": id, "name": name, "schedule": "0 9 * * *",
            "job": {
                "job_id": id, "name": name, "skill": null, "skills": [], "prompt_preview": preview(prompt),
                "model": null, "provider": null, "pinned": false, "base_url": null, "schedule": "0 9 * * *",
                "repeat": "forever", "deliver": "inbox", "next_run_at": "2026-12-28T09:00:00+01:00",
                "last_run_at": null, "enabled": true, "state": "scheduled", "paused_at": null,
            },
            "message": "Cron job created.", "tell_user": "…", "saved_without_card": {"job_id": id},
        })
    }

    fn preview(prompt: &str) -> String {
        match prompt.char_indices().nth(100) {
            Some((end, _)) => format!("{}...", &prompt[..end]),
            None => prompt.to_owned(),
        }
    }

    pub fn args(prompt: &str) -> Value {
        json!({"action": "create", "name": "Bike prices", "schedule": "0 9 * * *", "prompt": prompt})
    }

    /// The same routine in the list of Hermes.
    fn stored(prompt: &str) -> Value {
        json!({
            "id": "a1", "name": "Bike prices", "prompt": prompt, "schedule_display": "0 9 * * *",
            "schedule": {"kind": "cron", "expr": "0 9 * * *"}, "deliver": "inbox", "enabled": true,
            "state": "scheduled", "skills": [], "skill": null, "no_agent": false, "enabled_toolsets": null,
            "context_from": null, "next_run_at": "2026-12-28T09:00:00+01:00", "last_run_at": null,
            "latest_execution": null, "repeat": {"times": null, "completed": 0},
        })
    }

    fn known(name: &str, args: &Value, answer: &Value) -> Option<Saved> {
        match Call::parse(name, args, answer)? {
            Call::Known(saved) => Some(saved),
            Call::Handed(_) | Call::Asked(_) | Call::Unanswered { .. } => None,
        }
    }

    fn saved(prompt: &str) -> Saved {
        known("cronjob_manage", &args(prompt), &answer("a1", "Bike prices", prompt)).unwrap()
    }

    #[test]
    fn knows_what_was_saved_without_a_question() {
        let it = saved("Look at the prices");
        assert_eq!((it.act, &*it.id, &*it.title, it.is_unasked), (Act::Added, "a1", "Bike prices", true));
        // The answer comes as text too.
        let text = json!(answer("a1", "Bike prices", "Look at the prices").to_string());
        assert_eq!(known("cronjob_manage", &args("Look at the prices"), &text), Some(it));
        // The user agreed on a card, or it is an older Hermes.
        let mut asked = answer("a1", "Bike prices", "Look");
        asked.as_object_mut().unwrap().remove("saved_without_card");
        assert!(!known("cronjob", &args("Look"), &asked).unwrap().is_unasked);
        asked["saved_without_card"] = json!({"job_id": "other"});
        assert!(!known("cronjob", &args("Look"), &asked).unwrap().is_unasked);
    }

    #[test]
    fn says_nothing_about_what_did_not_happen() {
        let args = args("Look");
        let parse = |answer: Value| Call::parse("cronjob_manage", &args, &answer);
        assert_eq!(parse(json!({"success": true, "proposed": true, "name": "A"})), None);
        assert_eq!(parse(json!({"success": false, "error": "No"})), None);
        assert_eq!(parse(json!({"output": "{\"success\": tr", "truncated": true})), None);
        assert_eq!(parse(json!("not JSON")), None);
        let update = json!({"action": "update", "job_id": "a1"});
        let same = json!({"success": true, "job": {"job_id": "a1", "name": "A"},
            "message": "The job already has this schedule; nothing changed."});
        assert_eq!(Call::parse("cronjob_manage", &update, &same), None);
        for action in ["list", "run", "cancel"] {
            assert_eq!(Call::parse("cronjob_manage", &json!({"action": action}), &Value::Null), None);
        }
        assert_eq!(Call::parse("terminal", &args, &Value::Null), None);
    }

    #[test]
    fn knows_the_other_changes() {
        let job = json!({"success": true, "job": {"job_id": "a1", "name": "A", "schedule": "every 60m"}});
        for (action, act) in [("update", Act::Changed), ("pause", Act::Paused), ("resume", Act::Resumed)] {
            let it = known("cronjob_manage", &json!({"action": action}), &job).unwrap();
            assert_eq!((it.act, it.is_unasked), (act, false));
        }
        let removed =
            json!({"success": true, "removed_job": {"id": "a1", "name": "A", "schedule": "every 60m"}});
        let it = known("cronjob_manage", &json!({"action": "remove"}), &removed).unwrap();
        assert_eq!((it.act, &*it.id, &*it.title), (Act::Deleted, "a1", "A"));
    }

    #[test]
    fn finds_the_call_inside_of_another_one() {
        let call = json!([{"name": "cronjob_manage", "arguments": args("Look")}]);
        let answer = answer("a1", "Bike prices", "Look");
        for calls in [call.clone(), json!(call.to_string())] {
            assert!(known("tool_call", &json!({"calls": calls}), &answer).unwrap().is_unasked);
        }
        let own = json!({"name": "cronjob_manage", "arguments": args("Look").to_string()});
        assert!(known("tool_call", &own, &answer).is_some());
        // It can't tell which of them the answer is about.
        let two = json!({"calls": [call[0], call[0]]});
        assert_eq!(known("tool_call", &two, &answer), None);
        assert_eq!(known("tool_call", &json!({"calls": "[{\"na"}), &answer), None);
    }

    #[test]
    fn a_stored_call_waits_for_its_answer() {
        let call = Call::parse("cronjob_manage", &args("Look"), &Value::Null);
        assert!(matches!(call, Some(Call::Unanswered { question: None, .. })));
    }

    #[test]
    fn undoes_only_what_is_still_the_same() {
        let it = saved("Look at the prices");
        assert_eq!(it.undo(&stored("Look at the prices"), None), Undo::Now);
        let changes = [
            ("name", json!("Other")),
            ("prompt", json!("Look at the prices twice")),
            ("schedule_display", json!("0 8 * * *")),
            ("deliver", json!("telegram")),
            ("model", json!("m")),
            ("skills", json!(["web"])),
            ("script", json!("a.py")),
            ("enabled_toolsets", json!(["web"])),
            ("context_from", json!(["self"])),
            ("context_from", json!(["b2"])),
            ("attach_to_session", json!(true)),
            ("enabled", json!(false)),
            ("state", json!("paused")),
        ];
        for (field, value) in changes {
            let mut now = stored("Look at the prices");
            now[field] = value;
            assert_eq!(it.undo(&now, None), Undo::Changed, "{field}");
        }
        let mut done = stored("Look at the prices");
        (done["state"], done["enabled"]) = (json!("completed"), json!(false));
        assert_eq!(it.undo(&done, None), Undo::Finished);
    }

    #[test]
    fn its_own_last_result_is_no_change() {
        let mut answer = answer("a1", "Bike prices", "Look");
        answer["job"]["continuity"] = json!(true);
        answer["job"]["context_from"] = json!(["b2"]);
        let it = known("cronjob_manage", &args("Look"), &answer).unwrap();
        let mut now = stored("Look");
        for own in ["self", "a1"] {
            now["context_from"] = json!([own, "b2"]);
            assert!(it.is_same(&now));
        }
        now["context_from"] = json!(["b2"]);
        assert!(!it.is_same(&now));
    }

    #[test]
    fn a_run_is_named_before_it_is_lost() {
        let it = saved("Look");
        let mut now = stored("Look");
        now["latest_execution"] = json!({"id": "x1", "status": "running"});
        let Undo::Ask { mark } = it.undo(&now, None) else { panic!() };
        assert_eq!(it.undo(&now, Some(&mark)), Undo::Now);
        // It ended while the user read the question.
        now["latest_execution"]["status"] = json!("completed");
        now["last_run_at"] = json!("2026-12-28T09:00:10+01:00");
        let Undo::Ask { mark: ended } = it.undo(&now, Some(&mark)) else { panic!() };
        assert_ne!(mark, ended);
        assert_eq!(it.undo(&now, Some(&ended)), Undo::Now);
    }

    #[test]
    fn a_long_instruction_can_be_cut() {
        let long = "é".repeat(5000);
        let mut it = saved(&long);
        assert!(!it.is_same(&stored(&"é".repeat(5001))));
        it.prompt = Some("é".repeat(CUT));
        assert!(it.is_same(&stored(&long)));
        assert!(!it.is_same(&stored(&"é".repeat(CUT - 1))));
        // Without the call, there is only the start of it.
        it.prompt = None;
        assert!(it.is_same(&stored(&long)));
        assert!(!it.is_same(&stored("e")));
    }

    #[test]
    fn shows_the_routine_before_it_is_read() {
        let it = saved("Look");
        let key = RoutineKey { machine: "home".into(), profile: "default".into(), id: it.id.clone() };
        let now = "2026-12-27T12:00:00Z".parse().unwrap();
        let routine = it.routine(&key, &TimeZone::UTC, now).unwrap();
        assert_eq!(&*routine.title, "Bike prices");
        assert_eq!(routine.next.map(|it| it.to_string()).as_deref(), Some("2026-12-28T08:00:00Z"));
    }

    proptest! {
        #[test]
        fn any_instruction_is_the_same_as_itself(prompt in random::text(&["...", "é", " ", "\n"])) {
            let it = saved(&prompt);
            let stored = stored(prompt.trim());
            prop_assert!(it.is_same(&stored));
            // Hermes takes the start of what it stored.
            let mut cut = saved(prompt.trim());
            cut.prompt = None;
            prop_assert!(cut.is_same(&stored));
        }
    }
}
