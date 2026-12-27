//! What goes on in a chat besides its turn: subagents, and commands in the background. Both can go on long
//! after the turn is over. It knows nothing of the UI or of the connection.
//!
//! Hermes tells what subagents do in events, but nothing about when a command starts or ends. So both lists
//! are also read from it, and what they don't have any more is over, even if the event was lost.

use crate::{
    ids::{ChatId, ProfileId},
    transcript::{Event, list, one_line, string},
};
use serde_json::Value;
use std::collections::{HashMap, HashSet};

/// What waits for its turn isn't in Hermes' list, and nobody says when it is given up. All times are in
/// seconds.
const QUEUED_TIME: f64 = 60.;

/// Hermes' list can still have a subagent that has just ended.
const ENDED_TIME: f64 = 10.;

/// If its list can't be read, this is how long something counts as running without news from it.
const SILENT_TIME: f64 = 600.;

/// How many times in a row an overview can't be read before nothing is known any more.
const MAX_FAILURES: u32 = 2;

/// Hermes gives no more letters of a command.
const MAX_COMMAND: usize = 200;

/// The tools that can start or end something here, or that run other tools.
const TOOLS: [&str; 6] =
    ["terminal", "process", "process_manage", "delegate_task", "tool_call", "execute_code"];

/// Whether something may have started or ended with this event, which the lists then say.
pub fn is_hint(event: &Event) -> bool {
    match event.kind.as_str() {
        "tool.complete" => event.payload["name"].as_str().is_some_and(|name| TOOLS.contains(&name)),
        "subagent.complete" => true,
        _ => false,
    }
}

/// Whether the event is only about what goes on here, and not about the messages.
pub fn is_ours(event: &Event) -> bool {
    event.kind.starts_with("subagent.")
        || matches!(event.kind.as_str(), "agent.terminal.output" | "terminal.close")
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Kind {
    Subagent,
    Command,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Job {
    pub id: String,
    pub kind: Kind,
    /// The goal of a subagent, or the command.
    pub text: String,
    pub last_tool: Option<String>,
    /// The subagent that sent this one off, if it wasn't Hermes itself.
    pub parent: Option<String>,
    /// In seconds since the Unix epoch. There is none as long as it waits for others to end.
    pub started_at: Option<f64>,
    /// Hermes goes on when this command ends. The others can run forever, such as a server.
    pub is_awaited: bool,
    /// The user stopped it, and it hasn't ended yet.
    pub is_stopping: bool,
    /// Hermes has it in its list, so it can stop it, also before it starts.
    pub is_listed: bool,
    /// When Hermes said something about it last.
    heard_at: f64,
    /// The number of the event that changed it last.
    changed: u64,
}

/// The chat's subagents and commands that run or wait. What has ended isn't here.
#[derive(Default)]
pub struct Work {
    jobs: Vec<Job>,
    /// The subagents that ended a moment ago, and when.
    ended: Vec<(String, f64)>,
    /// The commands that Hermes' list was read for, since they weren't known.
    asked: HashSet<String>,
    /// Counts the events.
    count: u64,
    /// Whether the last try to read the list of each kind worked.
    is_read: [bool; 2],
    /// What Hermes' overview of all chats said last about this one.
    overview: Option<Counts>,
}

impl Work {
    /// The subagents first, each kind in the order in which it started.
    pub fn jobs(&self) -> &[Job] {
        &self.jobs
    }

    pub fn is_empty(&self) -> bool {
        self.counts() == Counts::default()
    }

    /// How many there are. As long as a list can't be read, the overview can know of more than `jobs`.
    pub fn count(&self, kind: Kind) -> usize {
        let known = self.jobs.iter().filter(|job| job.kind == kind).count();
        let overview = self.overview.filter(|_| !self.is_read[kind as usize]).unwrap_or_default();
        known.max(match kind {
            Kind::Subagent => overview.subagents,
            Kind::Command => overview.commands,
        })
    }

    fn counts(&self) -> Counts {
        Counts { subagents: self.count(Kind::Subagent), commands: self.count(Kind::Command) }
    }

    /// Says in a few words what goes on.
    pub fn summary(&self) -> Option<String> {
        let many = |count: usize, name: &str| match count {
            1 => format!("1 {name}"),
            _ => format!("{count} {name}s"),
        };
        Some(match (self.count(Kind::Subagent), self.count(Kind::Command)) {
            (0, 0) => return None,
            (0, commands) => format!("{} running", many(commands, "background command")),
            (agents, 0) => format!("{} working", many(agents, "subagent")),
            (agents, commands) => {
                format!("{} and {} running", many(agents, "subagent"), many(commands, "command"))
            }
        })
    }

    /// Follows a live event, and returns whether there is something else to show.
    pub fn apply(&mut self, event: &Event, now: f64) -> bool {
        let Some(name) = event.kind.strip_prefix("subagent.") else { return false };
        let payload = &event.payload;
        let id = match string(payload, "subagent_id") {
            // Hermes numbers the subagents that start together.
            "" => {
                format!(
                    "{}/{}/{}",
                    string(payload, "parent_id"),
                    payload["task_index"],
                    string(payload, "goal")
                )
            }
            id => id.to_owned(),
        };
        self.count += 1;
        self.ended.retain(|(_, at)| now - at < ENDED_TIME);
        if name == "complete" {
            self.ended.push((id.clone(), now));
            return self.remove(&id);
        }
        // The same subagent can be sent off again.
        let is_start = matches!(name, "start" | "spawn_requested");
        if is_start {
            self.ended.retain(|(ended, _)| *ended != id);
        } else if !matches!(name, "tool" | "progress" | "thinking") || self.has_ended(&id) {
            return false;
        }
        let count = self.count;
        let is_queued = name == "spawn_requested";
        let tool = Some(string(payload, "tool_name")).filter(|tool| !tool.is_empty()).map(str::to_owned);
        if let Some(job) = self.jobs.iter_mut().find(|job| job.id == id) {
            (job.changed, job.heard_at) = (count, now);
            let has_started = job.started_at.is_none() && !is_queued;
            if has_started {
                job.started_at = Some(now);
            }
            let has_tool = tool.is_some() && job.last_tool != tool;
            if has_tool {
                job.last_tool = tool;
            }
            if has_started {
                self.sort();
            }
            return has_started || has_tool;
        }
        self.jobs.push(Job {
            id,
            kind: Kind::Subagent,
            text: one_line(string(payload, "goal")),
            last_tool: tool,
            parent: parent(payload),
            started_at: (!is_queued).then_some(now),
            is_awaited: false,
            is_stopping: false,
            is_listed: false,
            heard_at: now,
            changed: count,
        });
        self.sort();
        true
    }

    /// Whether this event shows a command that isn't known here. That is said once for each.
    pub fn finds_command(&mut self, event: &Event) -> bool {
        let id = string(&event.payload, "process_id");
        event.kind == "agent.terminal.output"
            && !id.is_empty()
            && !self.jobs.iter().any(|job| job.id == id)
            && self.asked.insert(id.to_owned())
    }

    /// Names this moment for `read`, before Hermes is asked.
    pub fn moment(&self) -> u64 {
        self.count
    }

    /// Takes over what Hermes answered to `subagent.list` and `process.list`, or keeps what is known if there
    /// is no answer. What events changed since `moment` is newer. Returns whether there is something else to
    /// show.
    pub fn read(
        &mut self,
        subagents: Option<&Value>,
        processes: Option<&Value>,
        moment: u64,
        now: f64,
    ) -> bool {
        let before = (self.jobs.clone(), self.counts());
        self.is_read = [subagents.is_some(), processes.is_some()];
        self.ended.retain(|(_, at)| now - at < ENDED_TIME);
        if let Some(answer) = subagents {
            let rows = list(&answer["subagents"]).filter_map(|row| Job::of_subagent(row, now));
            let rows = rows.filter(|job| !self.has_ended(&job.id)).collect();
            self.take(Kind::Subagent, rows, moment, now);
        }
        if let Some(answer) = processes {
            let rows = list(&answer["processes"]).filter_map(|row| Job::of_process(row, now)).collect();
            self.take(Kind::Command, rows, moment, now);
        }
        self.jobs.retain(|job| self.is_read[job.kind as usize] || now - job.heard_at < SILENT_TIME);
        self.sort();
        let shown = |job: &Job| {
            let flags = (job.is_awaited, job.is_stopping, job.is_listed);
            (job.id.clone(), job.last_tool.clone(), job.started_at, flags)
        };
        before.1 != self.counts() || !before.0.iter().map(shown).eq(self.jobs.iter().map(shown))
    }

    fn take(&mut self, kind: Kind, rows: Vec<Job>, moment: u64, now: f64) {
        let listed: HashSet<_> = rows.iter().map(|job| job.id.clone()).collect();
        // What waits does so because others run. Once Hermes has listed it, only the list counts.
        let is_busy = !rows.is_empty();
        self.jobs.retain(|job| {
            let is_new = is_busy || now - job.heard_at < QUEUED_TIME;
            let is_waiting = job.started_at.is_none() && !job.is_listed && is_new;
            job.kind != kind || listed.contains(&job.id) || job.changed > moment || is_waiting
        });
        for mut row in rows {
            match self.jobs.iter_mut().find(|job| job.id == row.id) {
                Some(job) if job.changed > moment => {
                    job.started_at = row.started_at.or(job.started_at);
                    job.is_listed = true;
                }
                Some(job) => {
                    row.is_stopping = job.is_stopping;
                    row.changed = job.changed;
                    row.last_tool = row.last_tool.or(job.last_tool.take());
                    row.started_at = row.started_at.or(job.started_at);
                    *job = row;
                }
                None => self.jobs.push(row),
            }
        }
    }

    /// Takes over what Hermes' overview of all chats says about this one. Returns whether there is something
    /// else to show.
    pub fn set_overview(&mut self, counts: Counts) -> bool {
        let before = self.counts();
        self.overview = Some(counts);
        self.counts() != before
    }

    pub fn has_overview(&self) -> bool {
        self.overview.is_some()
    }

    /// Whether the overview counts something else than what is known: if there are subagents, and how many
    /// commands. It leaves out the subagents of subagents.
    pub fn differs(&self) -> bool {
        let known = |kind| self.jobs.iter().filter(|job| job.kind == kind).count();
        self.overview.is_some_and(|counts| {
            (known(Kind::Subagent) > 0) != (counts.subagents > 0) || known(Kind::Command) != counts.commands
        })
    }

    /// The user stops something, or that didn't work.
    pub fn set_stopping(&mut self, id: &str, is_stopping: bool) {
        if let Some(job) = self.jobs.iter_mut().find(|job| job.id == id) {
            job.is_stopping = is_stopping;
        }
    }

    pub fn remove(&mut self, id: &str) -> bool {
        let count = self.jobs.len();
        self.jobs.retain(|job| job.id != id);
        self.jobs.len() != count
    }

    pub fn has(&self, id: &str) -> bool {
        self.job(id).is_some()
    }

    pub fn job(&self, id: &str) -> Option<&Job> {
        self.jobs.iter().find(|job| job.id == id)
    }

    fn has_ended(&self, id: &str) -> bool {
        self.ended.iter().any(|(ended, _)| ended == id)
    }

    fn sort(&mut self) {
        let start = |job: &Job| job.started_at.unwrap_or(f64::INFINITY);
        self.jobs.sort_by(|a, b| a.kind.cmp(&b.kind).then(start(a).total_cmp(&start(b))));
    }
}

fn parent(value: &Value) -> Option<String> {
    value["parent_id"].as_str().filter(|id| !id.is_empty()).map(str::to_owned)
}

impl Job {
    fn of_subagent(row: &Value, now: f64) -> Option<Self> {
        // One that waits for a free slot hasn't started, whatever its time says.
        let is_queued = string(row, "status") == "queued";
        Some(Self {
            id: row["subagent_id"].as_str()?.to_owned(),
            kind: Kind::Subagent,
            text: one_line(string(row, "goal")),
            last_tool: row["last_tool"].as_str().filter(|tool| !tool.is_empty()).map(str::to_owned),
            parent: parent(row),
            started_at: (!is_queued).then(|| row["started_at"].as_f64().unwrap_or(now)),
            is_awaited: false,
            is_stopping: false,
            is_listed: true,
            heard_at: now,
            changed: 0,
        })
    }

    /// Hermes also lists commands that have ended.
    fn of_process(row: &Value, now: f64) -> Option<Self> {
        if string(row, "status") != "running" {
            return None;
        }
        let command = string(row, "command");
        let end = if command.chars().count() < MAX_COMMAND { "" } else { "…" };
        Some(Self {
            id: row["session_id"].as_str()?.to_owned(),
            kind: Kind::Command,
            text: one_line(command) + end,
            last_tool: None,
            parent: None,
            started_at: Some(row["started_epoch"].as_f64().unwrap_or(now)),
            is_awaited: row["notify_on_complete"] == true,
            is_stopping: false,
            is_listed: true,
            heard_at: now,
            changed: 0,
        })
    }
}

/// How much goes on in a chat.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Counts {
    pub subagents: usize,
    pub commands: usize,
}

/// What goes on in the chats of one profile, by their ids, from the answer of `subagent.roster`.
pub fn overview(answer: &Value) -> HashMap<ChatId, Counts> {
    let count = |chat: &Value, key: &str| chat[key].as_u64().unwrap_or(0) as usize;
    let chats = list(&answer["sessions"]).filter_map(|chat| {
        let counts = Counts { subagents: count(chat, "subagents"), commands: count(chat, "background") };
        Some((ChatId::new(chat["session_id"].as_str()?), counts))
    });
    chats.filter(|(_, counts)| *counts != Counts::default()).collect()
}

/// What Hermes said last about the chats of each profile.
#[derive(Default)]
pub struct Overviews(HashMap<ProfileId, (HashMap<ChatId, Counts>, u32)>);

impl Overviews {
    /// Takes an answer. If there is none, the last one counts a little longer.
    pub fn take(&mut self, profile: &ProfileId, answer: Option<HashMap<ChatId, Counts>>) {
        if let Some(chats) = answer {
            self.0.insert(profile.clone(), (chats, 0));
        } else if let Some((_, failures)) = self.0.get_mut(profile) {
            *failures += 1;
            if *failures > MAX_FAILURES {
                self.0.remove(profile);
            }
        }
    }

    pub fn of(&self, profile: &ProfileId) -> Option<&HashMap<ChatId, Counts>> {
        self.0.get(profile).map(|(chats, _)| chats)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn event(kind: &str, id: &str) -> Event {
        let payload =
            json!({"subagent_id": id, "goal": format!("Do {id}"), "task_index": 0, "task_count": 1});
        Event { kind: format!("subagent.{kind}"), payload, ..Event::default() }
    }

    fn tool(id: &str, name: &str) -> Event {
        let mut event = event("tool", id);
        event.payload["tool_name"] = name.into();
        event
    }

    fn agents(ids: &[&str]) -> Value {
        let row =
            |id: &&str| json!({"subagent_id": id, "goal": "Look", "started_at": 5., "status": "running"});
        json!({"subagents": ids.iter().map(row).collect::<Vec<_>>(), "delegations": []})
    }

    fn commands(rows: &[(&str, &str)]) -> Value {
        let row = |(id, status): &(&str, &str)| json!({"session_id": id, "command": "make\n  all", "status": status, "started_epoch": 7.});
        json!({"processes": rows.iter().map(row).collect::<Vec<_>>()})
    }

    fn ids(work: &Work) -> Vec<&str> {
        work.jobs().iter().map(|job| job.id.as_str()).collect()
    }

    #[test]
    fn follows_a_subagent() {
        let mut work = Work::default();
        assert_eq!(work.summary(), None);
        assert!(work.apply(&event("spawn_requested", "a"), 1.));
        assert_eq!(work.jobs()[0].started_at, None);
        assert!(work.apply(&event("start", "a"), 2.));
        assert_eq!((work.jobs()[0].started_at, work.jobs()[0].text.as_str()), (Some(2.), "Do a"));
        assert_eq!(work.summary().unwrap(), "1 subagent working");
        // Only another tool is something to show.
        assert!(work.apply(&tool("a", "web_search"), 3.));
        assert!(!work.apply(&tool("a", "web_search"), 4.));
        assert!(!work.apply(&event("thinking", "a"), 5.) && !work.apply(&event("progress", "a"), 5.));
        assert_eq!(work.jobs()[0].last_tool.as_deref(), Some("web_search"));
        assert!(work.apply(&event("complete", "a"), 6.));
        assert!(work.is_empty() && !work.apply(&event("complete", "a"), 6.));
    }

    #[test]
    fn knows_who_sent_a_subagent_off() {
        let mut work = Work::default();
        let mut start = event("start", "b");
        start.payload["parent_id"] = "a".into();
        work.apply(&start, 1.);
        assert_eq!(work.job("b").unwrap().parent.as_deref(), Some("a"));
        let mut answer = agents(&["a", "b"]);
        answer["subagents"][0]["parent_id"] = Value::Null;
        answer["subagents"][1]["parent_id"] = "a".into();
        work.read(Some(&answer), None, work.moment(), 2.);
        let parent = |id: &str| work.job(id).unwrap().parent.clone();
        assert_eq!((parent("a"), parent("b").as_deref()), (None, Some("a")));
    }

    #[test]
    fn news_of_an_unknown_subagent_show_it() {
        let mut work = Work::default();
        assert!(work.apply(&tool("a", "patch"), 1.));
        work.apply(&event("complete", "a"), 2.);
        // This one was late, but a new start counts.
        assert!(!work.apply(&tool("a", "patch"), 3.));
        assert!(work.apply(&event("start", "a"), 4.));
        assert!(!work.apply(&event("text", "b"), 4.));
        assert_eq!(ids(&work), ["a"]);
    }

    #[test]
    fn subagents_without_an_id_are_told_apart() {
        let mut work = Work::default();
        for index in 0..2 {
            let mut event = event("start", "");
            event.payload["task_index"] = index.into();
            work.apply(&event, 1.);
        }
        assert_eq!(work.count(Kind::Subagent), 2);
    }

    #[test]
    fn a_lost_end_does_not_matter() {
        let mut work = Work::default();
        work.apply(&event("start", "a"), 1.);
        work.apply(&event("start", "b"), 1.);
        let moment = work.moment();
        assert!(work.read(Some(&agents(&["b"])), None, moment, 2.));
        assert_eq!(ids(&work), ["b"]);
        // Hermes knows better when it started.
        assert_eq!(work.jobs()[0].started_at, Some(5.));
        assert!(!work.read(Some(&agents(&["b"])), None, moment, 3.));
    }

    #[test]
    fn events_are_newer_than_a_list_that_was_asked_for_before() {
        let mut work = Work::default();
        work.apply(&event("start", "a"), 1.);
        let moment = work.moment();
        work.apply(&event("start", "b"), 2.);
        work.apply(&event("complete", "a"), 2.);
        work.read(Some(&agents(&["a"])), None, moment, 3.);
        assert_eq!(ids(&work), ["b"]);
        // Later, the list is right about both.
        work.read(Some(&agents(&["a"])), None, work.moment(), 20.);
        assert_eq!(ids(&work), ["a"]);
    }

    #[test]
    fn what_waits_goes_when_nothing_runs() {
        let mut work = Work::default();
        work.apply(&event("start", "a"), 0.);
        work.apply(&event("spawn_requested", "b"), 0.);
        let moment = work.moment();
        work.read(Some(&agents(&["a"])), None, moment, 300.);
        assert_eq!(ids(&work), ["a", "b"]);
        work.read(Some(&agents(&[])), None, moment, 301.);
        assert!(work.is_empty());
        work.apply(&event("spawn_requested", "c"), 400.);
        work.read(Some(&agents(&[])), None, work.moment(), 401.);
        assert_eq!(ids(&work), ["c"]);
        work.read(Some(&agents(&[])), None, work.moment(), 461.);
        assert!(work.is_empty());
    }

    #[test]
    fn nothing_runs_forever_without_lists() {
        let mut work = Work::default();
        work.apply(&event("start", "a"), 0.);
        assert!(!work.read(None, None, work.moment(), 100.));
        work.apply(&event("thinking", "a"), 500.);
        assert!(!work.read(None, None, work.moment(), 1000.));
        assert!(work.read(None, None, work.moment(), 1101.));
        assert!(work.is_empty());
    }

    #[test]
    fn reads_commands() {
        let mut work = Work::default();
        assert!(work.read(
            None,
            Some(&commands(&[("p", "running"), ("q", "exited"), ("r", "running")])),
            0,
            9.
        ));
        assert_eq!((ids(&work), work.jobs()[0].text.as_str()), (vec!["p", "r"], "make all"));
        assert_eq!(work.summary().unwrap(), "2 background commands running");
        work.set_stopping("p", true);
        // It is still known after the next answer, which has a row for it too.
        assert!(!work.read(None, Some(&commands(&[("p", "running"), ("r", "running")])), 0, 10.));
        assert!(work.jobs()[0].is_stopping);
        work.apply(&event("start", "a"), 11.);
        assert_eq!(work.summary().unwrap(), "1 subagent and 2 commands running");
        assert_eq!(ids(&work), ["a", "p", "r"]);
        assert!(work.read(None, Some(&commands(&[("p", "exited"), ("r", "running")])), 0, 12.));
        assert_eq!(work.summary().unwrap(), "1 subagent and 1 command running");
        assert_eq!(ids(&work), ["a", "r"]);
    }

    #[test]
    fn output_of_an_unknown_command_is_a_hint_once() {
        let mut work = Work::default();
        work.read(None, Some(&commands(&[("p", "running")])), 0, 1.);
        let output = |id: &str| Event {
            kind: "agent.terminal.output".into(),
            payload: json!({"process_id": id, "chunk": "x"}),
            ..Event::default()
        };
        assert!(!work.finds_command(&output("p")));
        assert!(work.finds_command(&output("q")) && !work.finds_command(&output("q")));
    }

    #[test]
    fn knows_which_tools_start_something() {
        let done = |name: &str| Event {
            kind: "tool.complete".into(),
            payload: json!({"name": name}),
            ..Event::default()
        };
        assert!(is_hint(&done("terminal")) && !is_hint(&done("read_file")));
        assert!(is_hint(&event("complete", "a")) && !is_hint(&event("tool", "a")));
        assert!(is_ours(&event("tool", "a")) && !is_ours(&done("terminal")));
    }

    #[test]
    fn reads_the_overview() {
        let answer = json!({"sessions": [
            {"session_id": "one", "subagents": 2, "background": 0, "tasks": []},
            {"session_id": "two", "subagents": 0, "background": 1},
            {"session_id": "three", "subagents": 0, "background": 0},
        ]});
        let chats = overview(&answer);
        assert_eq!(chats.len(), 2);
        assert!(overview(&json!(null)).is_empty());
        let mut work = Work::default();
        assert!(!work.differs());
        work.set_overview(chats["two"]);
        assert!(work.differs());
        work.read(None, Some(&commands(&[("p", "running")])), 0, 1.);
        assert!(!work.differs());
        // The command has ended, which only the overview says.
        work.set_overview(Counts::default());
        assert!(work.differs());
        work.set_overview(chats["one"]);
        assert!(work.differs());
    }

    #[test]
    fn the_overview_counts_while_a_list_cannot_be_read() {
        let mut work = Work::default();
        assert!(work.set_overview(Counts { subagents: 0, commands: 2 }));
        assert_eq!(work.summary().unwrap(), "2 background commands running");
        assert!(!work.read(None, None, 0, 1.));
        assert!(!work.is_empty() && work.jobs().is_empty() && work.differs());
        // The list knows better.
        assert!(work.read(Some(&agents(&[])), Some(&commands(&[("p", "running")])), 0, 2.));
        assert_eq!(work.count(Kind::Command), 1);
        assert!(!work.set_overview(Counts::default()));
        // What was known stays when it can't be read any more.
        work.read(None, None, 0, 3.);
        assert_eq!(work.count(Kind::Command), 1);
    }

    #[test]
    fn an_overview_stays_for_two_failures() {
        let one = HashMap::from([("one".into(), Counts { subagents: 1, commands: 0 })]);
        let mut overviews = Overviews::default();
        overviews.take(&"work".into(), None);
        assert!(overviews.of(&"work".into()).is_none());
        overviews.take(&"work".into(), Some(one.clone()));
        overviews.take(&"work".into(), None);
        overviews.take(&"work".into(), None);
        assert_eq!(overviews.of(&"work".into()), Some(&one));
        overviews.take(&"work".into(), None);
        assert!(overviews.of(&"work".into()).is_none());
    }

    #[test]
    fn what_waits_stays_as_long_as_others_run() {
        let mut work = Work::default();
        work.apply(&event("start", "a"), 0.);
        work.apply(&event("spawn_requested", "b"), 0.);
        work.read(Some(&agents(&["a"])), None, work.moment(), 5000.);
        assert_eq!(ids(&work), ["a", "b"]);
    }

    #[test]
    fn reads_what_waits_for_a_slot() {
        let mut answer = agents(&["a"]);
        answer["subagents"][0]["status"] = "queued".into();
        answer["subagents"][0]["started_at"] = Value::Null;
        let mut work = Work::default();
        assert!(work.read(Some(&answer), None, 0, 1.));
        assert!(!work.read(Some(&answer), None, 0, 2.));
        assert_eq!((work.jobs()[0].started_at, work.jobs()[0].is_listed), (None, true));
        assert!(work.apply(&event("start", "a"), 3.));
        assert_eq!(work.jobs()[0].started_at, Some(3.));
        assert!(work.read(Some(&agents(&["a"])), None, work.moment(), 4.));
        assert_eq!(work.jobs()[0].started_at, Some(5.));
    }

    #[test]
    fn what_is_in_the_list_is_listed() {
        let mut work = Work::default();
        work.apply(&event("spawn_requested", "a"), 1.);
        assert!(!work.jobs()[0].is_listed);
        let mut answer = agents(&["a"]);
        answer["subagents"][0]["status"] = "queued".into();
        assert!(work.read(Some(&answer), None, work.moment(), 2.));
        assert!(work.jobs()[0].is_listed);
        // It was stopped before it started, and others still run.
        assert!(work.read(Some(&agents(&["b"])), None, work.moment(), 3.));
        assert_eq!(ids(&work), ["b"]);
    }

    #[test]
    fn a_start_is_newer_than_a_queued_row() {
        let mut work = Work::default();
        let moment = work.moment();
        work.apply(&event("start", "a"), 1.);
        let mut answer = agents(&["a"]);
        answer["subagents"][0]["status"] = "queued".into();
        assert!(work.read(Some(&answer), None, moment, 2.));
        assert_eq!((work.jobs()[0].started_at, work.jobs()[0].is_listed), (Some(1.), true));
    }

    #[test]
    fn knows_which_commands_hermes_waits_for() {
        let mut answer = commands(&[("p", "running"), ("q", "running")]);
        let mut work = Work::default();
        work.read(None, Some(&answer), 0, 1.);
        // Hermes can begin to wait for a command later.
        answer["processes"][0]["notify_on_complete"] = true.into();
        assert!(work.read(None, Some(&answer), 0, 2.));
        assert_eq!(work.jobs().iter().map(|job| job.is_awaited).collect::<Vec<_>>(), [true, false]);
    }
}
