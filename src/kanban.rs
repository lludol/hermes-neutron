//! What Hermes says of a task on its kanban board: the call in the chat that hands it out, the notice there when it ends,
//! and all of it once Hermes is asked. It knows nothing of the UI or of the connection.

pub mod answer;
pub mod facts;

use self::facts::{Before, Facts};
use crate::{
    ids::{ChatId, KanbanId, ProfileId},
    routines::saved::{object, told},
    transcript::{list, one_line, string},
};
use serde_json::Value;

/// What Hermes writes for each way in which a task can end, in the order in which it joins them. This and the texts
/// below are those of `gateway.kanban.wake` in its `locales/en.yaml`, as `build_wake_text` puts them together.
const ENDS: [(&str, State); 8] = [
    ("completed", State::Done),
    ("gave up (retries exhausted)", State::NeedsUser),
    ("crashed (worker exited); dispatcher will retry", State::Retries),
    ("timed out; dispatcher will retry", State::Retries),
    ("blocked; needs attention", State::NeedsUser),
    ("handed off for review; the implementation is done", State::InReview),
    ("review requested changes (BLOCK); implementation is not approved", State::ChangesAsked),
    ("routed to triage after repeated blocks; orchestration attention needed", State::NeedsUser),
];

const AFTER_BOARD: &str = "\nCheck the result or decide the next step.";

const AFTER_FEEDBACK: &str = "\nInspect the existing card and its current review run; return work to the same \
    implementation task. Do not treat this BLOCK as approval and do not create a duplicate task.";

const GUIDANCE: &str = "\n\nThis is an automatic task-status notification, not a request to decompose the task again. \
    Inspect the current board before creating follow-up tasks; do not recreate tasks or graphs that already exist.";

/// How it is with a task. The later ones need the user more.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum State {
    Archived,
    Done,
    Waiting,
    Working,
    /// It failed, and Hermes tries it again by itself.
    Retries,
    InReview,
    ChangesAsked,
    NeedsUser,
}

impl State {
    pub fn name(self) -> &'static str {
        match self {
            Self::Archived => "Archived",
            Self::Done => "Done",
            Self::Waiting => "Waiting",
            Self::Working => "Working",
            Self::Retries => "Failed, trying again",
            Self::InReview => "In review",
            Self::ChangesAsked => "Changes asked",
            Self::NeedsUser => "Needs you",
        }
    }

    /// What the text of a task in this state is.
    pub fn heading(self) -> &'static str {
        if self >= Self::ChangesAsked { "What it needs" } else { "Result" }
    }

    /// Reads the ends that a notice names. If there are several, the one that needs the user the most counts.
    fn of_ends(mut text: &str) -> Option<Self> {
        let mut state = None;
        for (end, its) in ENDS {
            let Some(rest) = text.strip_prefix(end) else { continue };
            state = state.max(Some(its));
            match rest.strip_prefix(", ") {
                Some(next) => text = next,
                None => return state.filter(|_| rest.is_empty()),
            }
        }
        None
    }

    /// Reads the column of the board that a task is in.
    fn of_column(name: &str) -> Option<Self> {
        Some(match name {
            "archived" => Self::Archived,
            "done" => Self::Done,
            "todo" | "scheduled" | "ready" => Self::Waiting,
            "running" => Self::Working,
            "review" => Self::InReview,
            "blocked" | "triage" => Self::NeedsUser,
            _ => return None,
        })
    }
}

/// What a row in a chat says of a task by itself. How the task is now, only Hermes knows.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Row<'a> {
    /// It is missing as long as only the call is known.
    pub task: Option<&'a KanbanId>,
    pub board: &'a str,
    pub title: &'a str,
    pub assignee: Option<&'a ProfileId>,
    pub state: Option<State>,
    pub result: Option<&'a str>,
}

/// A task that a chat has handed out, from the call of the tool.
#[derive(Clone, Debug, PartialEq)]
pub struct Handed {
    /// Only the answer of the tool has it.
    pub task: Option<KanbanId>,
    /// It is mostly empty, and then Hermes takes the board that is in use.
    board: String,
    title: String,
    assignee: Option<ProfileId>,
}

impl Handed {
    /// Reads the call, without its answer. A model can call the tool through another one.
    pub fn parse(name: &str, args: &Value) -> Option<Self> {
        let args = told(name, args, |name| name == "kanban_create")?;
        let title = one_line(string(&args, "title"));
        let some = |key: &str| Some(string(&args, key).trim().to_owned()).filter(|it| !it.is_empty());
        (!title.is_empty()).then(|| Self {
            task: None,
            board: some("board").unwrap_or_default(),
            title,
            assignee: some("assignee").map(ProfileId::new),
        })
    }

    /// Takes over the answer of `_handle_create` in `tools/kanban_tools.py` of Hermes. Nothing comes of a call that
    /// failed. The state in it is the one of then, so it isn't kept.
    pub fn answered(self, answer: &Value) -> Option<Self> {
        let answer = object(answer);
        let id = string(&answer, "task_id");
        let is_done = answer["ok"] == true && !id.is_empty();
        is_done.then(|| Self { task: Some(KanbanId::new(id.to_owned())), ..self })
    }

    pub fn row(&self) -> Row<'_> {
        Row {
            task: self.task.as_ref(),
            board: &self.board,
            title: &self.title,
            assignee: self.assignee.as_ref(),
            state: None,
            result: None,
        }
    }
}

/// What a chat is told when a task that it handed out has ended in some way.
#[derive(Clone, Debug, PartialEq)]
pub struct Notice {
    pub task: KanbanId,
    pub board: String,
    pub state: State,
    /// Hermes cuts it after 120 characters.
    pub title: String,
    pub assignee: Option<ProfileId>,
    /// The first line of the result, or else what a review asks for.
    pub result: Option<String>,
    /// All of it in one line, for the queue.
    pub line: String,
}

impl Notice {
    pub fn row(&self) -> Row<'_> {
        Row {
            task: Some(&self.task),
            board: &self.board,
            title: &self.title,
            assignee: self.assignee.as_ref(),
            state: Some(self.state),
            result: self.result.as_deref(),
        }
    }

    /// Reads the message of Hermes, only if it has exactly this form. Its language can be another one, and then the
    /// message stays as it is.
    pub fn parse(text: &str) -> Option<Self> {
        let (task, rest) = text.strip_prefix("[kanban] Task ")?.split_once(' ')?;
        let is_id = |it: char| it.is_ascii_alphanumeric() || matches!(it, '_' | '-');
        if task.is_empty() || !task.chars().all(is_id) {
            return None;
        }
        let (ends, rest) = rest.split_once('\n')?;
        let state = State::of_ends(ends.strip_suffix('.')?)?;
        let (title, rest) = rest.strip_prefix("Title: ")?.split_once('\n')?;
        let (assignee, rest) = rest.strip_prefix("Assignee: @")?.split_once('\n')?;
        let (board, rest) = rest.strip_prefix("Board: ")?.split_once('\n')?;
        let rest = rest.strip_prefix(AFTER_BOARD)?.strip_suffix(GUIDANCE)?;
        let (result, rest) = line_after(rest, "\nResult: ");
        let (feedback, rest) = line_after(rest, "\nReview feedback: ");
        let rest = if feedback.is_some() { rest.strip_prefix(AFTER_FEEDBACK)? } else { rest };
        let title = one_line(title);
        if !rest.is_empty() || title.is_empty() {
            return None;
        }
        let some = |text: &str| Some(text.trim().to_owned()).filter(|it| !it.is_empty());
        Some(Self {
            task: KanbanId::new(task.to_owned()),
            board: board.trim().to_owned(),
            state,
            line: format!("{}: {title}", state.name()),
            title,
            // Python writes a missing one like this.
            assignee: some(assignee).filter(|it| it != "None").map(ProfileId::new),
            result: result.and_then(some).or(feedback.and_then(some)),
        })
    }
}

/// The rest of the line that begins with `start`, and what comes after that line.
fn line_after<'a>(text: &'a str, start: &str) -> (Option<&'a str>, &'a str) {
    let Some(line) = text.strip_prefix(start) else { return (None, text) };
    let (line, rest) = line.split_at(line.find('\n').unwrap_or(line.len()));
    (Some(line), rest)
}

/// Whether a task was blocked and waits for the user. If it is blocked for the same kind of reason once more, Hermes puts it
/// beside the new ideas, in triage: `_route_block` in `hermes_cli/kanban_db.py`. It keeps its `kind` there, which an idea
/// doesn't have. Without a kind, only the count of such blocks tells them apart, which a small card doesn't have, so then
/// there is no answer. One of the kind `dependency` only waited for another task, and nobody stopped it.
pub fn is_blocked(status: &str, kind: &str, times: Option<i64>) -> Option<bool> {
    match (status, kind.trim()) {
        ("blocked", _) => Some(true),
        ("triage", "") => times.map(|times| times > 0),
        ("triage", kind) => Some(kind != "dependency"),
        _ => Some(false),
    }
}

/// All that the app shows of a task, as it is now.
#[derive(Clone, Debug, PartialEq)]
pub struct Details {
    pub title: String,
    pub state: Option<State>,
    /// From its first start to its end, in seconds, if it doesn't go on.
    pub took: Option<f64>,
    pub assignee: Option<ProfileId>,
    /// Who handed it out.
    pub from: String,
    pub priority: i64,
    /// The whole result, or why it is blocked.
    pub result: String,
    pub files: Vec<File>,
    /// The titles of the tasks that had to be done before.
    pub parents: Vec<String>,
    /// The same tasks, as far as Hermes says how they are.
    pub before: Vec<Before>,
    pub facts: Facts,
    /// Where it was worked on last.
    pub chat: Option<(ProfileId, ChatId)>,
    pub body: String,
    pub comments: Vec<Comment>,
    /// All of why it waits for the user, if it does.
    pub why: String,
    /// When it came into its state, by the clock of its machine.
    pub since: Option<f64>,
    /// What happened to it, the oldest first.
    pub history: Vec<Happened>,
    /// A worker or Hermes stopped it until the user says something. A new idea in triage needs the user too, and isn't.
    pub is_blocked: bool,
    /// The event that stopped it last, by its number.
    pub stop: Option<i64>,
    /// Hermes stopped it after failures, and no worker. What blocked it before says nothing then.
    pub has_failed: bool,
    /// The run that goes on now.
    run: Option<i64>,
    /// The chats that its runs had, the oldest first.
    workers: Vec<Worker>,
}

/// A chat that Hermes made for a run of a task.
#[derive(Clone, Debug, PartialEq)]
struct Worker {
    run: i64,
    profile: ProfileId,
    chat: ChatId,
}

/// What a chat is for its task. Hermes takes a message in such a chat only while the task runs in it.
#[derive(Clone, Debug, PartialEq)]
pub enum Standing {
    /// It runs in this chat.
    Here,
    /// It waits for the answer of the user.
    Blocked,
    /// It runs in another chat, if that is there already.
    Elsewhere(Option<(ProfileId, ChatId)>),
    /// Nobody works on it.
    Rests(State),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Happened {
    pub what: &'static str,
    pub at: f64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct File {
    /// Where it is on the machine of Hermes.
    pub path: String,
    pub size: Option<usize>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Comment {
    /// Its number, of which a later one has a higher.
    pub id: Option<i64>,
    pub author: String,
    pub at: Option<f64>,
    pub text: String,
}

impl Details {
    /// Reads the answer of `get_task` in `plugins/kanban/dashboard/plugin_api.py` of Hermes, if it is about this task.
    pub fn parse(answer: &Value, id: &KanbanId) -> Option<Self> {
        let task = &answer["task"];
        let text = |value: &Value, key: &str| string(value, key).trim().to_owned();
        let title = one_line(string(task, "title"));
        if string(task, "id") != &**id || title.is_empty() {
            return None;
        }
        let state = State::of_column(string(task, "status"));
        let facts = Facts::of(task);
        let runs = || list(&answer["runs"]);
        let mut events: Vec<_> = list(&answer["events"]).collect();
        events.sort_by_key(|event| event["id"].as_i64());
        let workers = workers(answer, &events);
        let ended = match state {
            Some(State::Done) => task["completed_at"].as_f64(),
            Some(State::NeedsUser | State::InReview) => {
                runs().filter_map(|run| run["ended_at"].as_f64()).reduce(f64::max)
            }
            _ => None,
        };
        let took = ended.zip(task["started_at"].as_f64()).map(|(end, start)| end - start);
        let result =
            [text(task, "latest_summary"), text(task, "result")].into_iter().find(|it| !it.is_empty());
        let file = |file: &Value| {
            let path = string(file, "stored_path").to_owned();
            let size = file["size"].as_u64().map(|size| size as usize);
            (!path.is_empty()).then_some(File { path, size })
        };
        let parent = |id: &Value| {
            let id = id.as_str()?;
            let known = list(&answer["link_tasks"]).find(|task| string(task, "id") == id);
            let title = known.map(|task| one_line(string(task, "title"))).filter(|it| !it.is_empty());
            Some(title.unwrap_or_else(|| id.to_owned()))
        };
        let comment = |comment: &Value| Comment {
            id: comment["id"].as_i64(),
            author: text(comment, "author"),
            at: comment["created_at"].as_f64().filter(|at| *at > 0.),
            text: text(comment, "body"),
        };
        Some(Self {
            title,
            state,
            took: took.filter(|it| *it >= 0.),
            assignee: Some(text(task, "assignee")).filter(|it| !it.is_empty()).map(ProfileId::new),
            from: text(task, "created_by"),
            priority: task["priority"].as_i64().unwrap_or(0),
            result: result.unwrap_or_default(),
            files: list(&answer["attachments"]).filter_map(file).collect(),
            parents: list(&answer["links"]["parents"]).filter_map(parent).collect(),
            before: Before::parse(answer),
            chat: workers.last().map(|it| (it.profile.clone(), it.chat.clone())),
            body: text(task, "body"),
            comments: list(&answer["comments"]).map(comment).filter(|it| !it.text.is_empty()).collect(),
            why: if state == Some(State::NeedsUser) { why(&events) } else { String::new() },
            since: since(state, task, &events),
            history: history(&events),
            is_blocked: is_blocked(string(task, "status"), string(task, "block_kind"), Some(facts.times))
                .unwrap_or(false),
            stop: last(&events, &STOPS).and_then(|event| event["id"].as_i64()),
            has_failed: match last(&events, &STOPS) {
                Some(event) => string(event, "kind") == "gave_up",
                None => !facts.failure.is_empty(),
            },
            facts,
            run: task["current_run_id"].as_i64(),
            workers,
        })
    }

    /// What one of these chats is for the task. There is no answer if it never belonged to it, or if that isn't clear.
    pub fn standing(&self, chats: &[&ChatId]) -> Option<Standing> {
        let is_it = |worker: &&Worker| chats.contains(&&worker.chat);
        let runs = self.workers.iter().filter(is_it).map(|it| it.run).collect::<Vec<_>>();
        if runs.is_empty() {
            return None;
        }
        Some(match self.state? {
            State::Working if runs.contains(&self.run?) => Standing::Here,
            State::Working => Standing::Elsewhere(self.running_chat()),
            _ if self.is_blocked => Standing::Blocked,
            state => Standing::Rests(state),
        })
    }

    /// Whether it was worked on in one of these chats.
    pub fn has_had(&self, chats: &[&ChatId]) -> bool {
        self.workers.iter().any(|it| chats.contains(&&it.chat))
    }

    /// Who would go on with it.
    pub fn worker(&self) -> Option<&ProfileId> {
        self.workers.last().map(|it| &it.profile).or(self.assignee.as_ref())
    }

    /// The chat that works on it now.
    pub fn running_chat(&self) -> Option<(ProfileId, ChatId)> {
        let run = self.run.filter(|_| self.state == Some(State::Working))?;
        let worker = self.workers.iter().rev().find(|it| it.run == run)?;
        Some((worker.profile.clone(), worker.chat.clone()))
    }
}

/// The task that a chat works on, by its first message: that of `worker_prompt` in `gateway/session_kanban.py` of Hermes,
/// behind the skills that the worker got. The title can be anything, also with a heading of another task in it, so the
/// last line counts, which Hermes writes itself. That the chat belongs to the task, only the task says.
pub fn task_of(first_message: &str) -> Option<KanbanId> {
    let is_id = |id: &str| {
        let rest = id.strip_prefix("t_").unwrap_or_default();
        !rest.is_empty() && rest.chars().all(|it| it.is_ascii_alphanumeric() || matches!(it, '_' | '-'))
    };
    let mut headings = first_message.lines().filter_map(|line| {
        let (id, _) = line.strip_prefix("# Kanban task ")?.split_once(':')?;
        is_id(id).then_some(id)
    });
    let last = first_message.trim_end().lines().last().unwrap_or_default();
    let id = match last.trim().strip_prefix("work kanban task ") {
        Some(named) => headings.find(|id| *id == named.trim()),
        None => headings.next(),
    };
    id.map(|id| KanbanId::new(id.to_owned()))
}

fn workers(answer: &Value, events: &[&Value]) -> Vec<Worker> {
    let worker = |event: &&Value| {
        let run = event["run_id"].as_i64().filter(|_| string(event, "kind") == ADMITTED)?;
        let its = list(&answer["runs"]).find(|it| it["id"].as_i64() == Some(run))?;
        let (profile, chat) = (string(its, "profile"), string(&event["payload"], "session_id"));
        let is_known = !profile.is_empty() && !chat.is_empty();
        is_known.then(|| Worker {
            run,
            profile: ProfileId::new(profile.to_owned()),
            chat: ChatId::new(chat.to_owned()),
        })
    };
    events.iter().filter_map(worker).collect()
}

/// A run got its chat.
const ADMITTED: &str = "owner_admitted";

/// What an event of a task is called, for those that somebody wants to know about.
fn word(kind: &str) -> Option<&'static str> {
    Some(match kind {
        "created" => "Handed out",
        "claimed" | "spawned" => STARTED,
        "blocked" => "Blocked",
        "block_loop_detected" => "Blocked again and again",
        "gave_up" => "Gave up",
        "crashed" => "Crashed",
        "timed_out" => "Timed out",
        "unblocked" => "Unblocked",
        "review_requested" => "Sent to review",
        "changes_requested" => "Changes asked",
        "completed" => "Done",
        "archived" => "Archived",
        _ => return None,
    })
}

const STARTED: &str = "Started";

/// What stops a task until the user does something.
const STOPS: [&str; 3] = ["blocked", "block_loop_detected", "gave_up"];

fn time(value: &Value) -> Option<f64> {
    value.as_f64().filter(|at| *at > 0.)
}

/// The last event of one of these kinds.
fn last<'a>(events: &[&'a Value], kinds: &[&str]) -> Option<&'a Value> {
    events.iter().rev().find(|event| kinds.contains(&string(event, "kind"))).copied()
}

fn why(events: &[&Value]) -> String {
    let payload = last(events, &STOPS).map_or(&Value::Null, |event| &event["payload"]);
    let texts = ["reason", "error"].map(|key| string(payload, key).trim());
    // Hermes writes the first one if a task was made like this, which is no reason.
    texts.into_iter().find(|it| !it.is_empty() && *it != "initial_status").unwrap_or_default().to_owned()
}

fn since(state: Option<State>, task: &Value, events: &[&Value]) -> Option<f64> {
    let of = |kinds: &[&str]| time(&last(events, kinds)?["created_at"]);
    match state? {
        State::NeedsUser => of(&STOPS),
        State::Working => time(&task["current_run_started_at"]),
        State::InReview => of(&["review_requested"]),
        State::Done => time(&task["completed_at"]),
        State::Archived => of(&["archived"]),
        State::Waiting | State::Retries | State::ChangesAsked => None,
    }
}

fn history(events: &[&Value]) -> Vec<Happened> {
    let mut started = Vec::new();
    let happened = |event: &&Value| {
        let what = word(string(event, "kind"))?;
        // Hermes says twice that a run starts.
        let run = event["run_id"].as_i64();
        if what == STARTED && run.is_some() {
            if started.contains(&run) {
                return None;
            }
            started.push(run);
        }
        Some(Happened { what, at: time(&event["created_at"])? })
    };
    events.iter().filter_map(happened).collect()
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::random;
    use proptest::prelude::*;
    use serde_json::json;

    /// What Hermes writes. `more` is what comes after the line about the next step.
    pub fn message(ends: &str, title: &str, assignee: &str, more: &str) -> String {
        format!(
            "[kanban] Task t_1a2b3c4d {ends}.\nTitle: {title}\nAssignee: @{assignee}\nBoard: default\n\
            {AFTER_BOARD}{more}{GUIDANCE}"
        )
    }

    fn state(ends: &str) -> Option<State> {
        Some(Notice::parse(&message(ends, "Paint the fence", "work", ""))?.state)
    }

    #[test]
    fn reads_a_notice() {
        let done = Notice::parse(&message("completed", "Paint the fence", "work", "\nResult: It is green."))
            .unwrap();
        let shown = Notice {
            task: "t_1a2b3c4d".into(),
            board: "default".into(),
            state: State::Done,
            title: "Paint the fence".into(),
            assignee: Some("work".into()),
            result: Some("It is green.".into()),
            line: "Done: Paint the fence".into(),
        };
        assert_eq!(done, shown);
        for nobody in ["", "None"] {
            let notice = Notice::parse(&message("completed", "Paint the fence", nobody, "")).unwrap();
            assert_eq!((notice.assignee, notice.result), (None, None));
        }
    }

    #[test]
    fn each_end_has_a_state() {
        let states = ENDS.map(|(end, _)| state(end).unwrap().name());
        let again = "Failed, trying again";
        let needs = "Needs you";
        assert_eq!(states, ["Done", needs, again, again, needs, "In review", "Changes asked", needs]);
    }

    #[test]
    fn of_several_ends_the_one_counts_that_needs_the_user() {
        let join = |ends: &[usize]| ends.iter().map(|it| ENDS[*it].0).collect::<Vec<_>>().join(", ");
        assert_eq!(state(&join(&[0, 2])), Some(State::Retries));
        assert_eq!(state(&join(&[0, 2, 4])), Some(State::NeedsUser));
        assert_eq!(state(&join(&[3, 5])), Some(State::InReview));
        assert_eq!(state(&join(&[5, 6])), Some(State::ChangesAsked));
        assert_eq!(state(&join(&[0, 1, 2, 3, 4, 5, 6, 7])), Some(State::NeedsUser));
        // Hermes joins them in one order only, and leaves nothing open.
        for wrong in [join(&[4, 0]), join(&[0, 0]), "completed, ".into(), "completed,".into(), String::new()]
        {
            assert_eq!(state(&wrong), None, "{wrong}");
        }
    }

    #[test]
    fn a_review_says_what_it_asks_for() {
        let feedback = format!("\nReview feedback: The gate is missing.{AFTER_FEEDBACK}");
        let asked = |more: &str| Notice::parse(&message(ENDS[6].0, "Paint the fence", "work", more));
        assert_eq!(asked(&feedback).unwrap().result.as_deref(), Some("The gate is missing."));
        let both = asked(&format!("\nResult: Green.{feedback}")).unwrap();
        assert_eq!(both.result.as_deref(), Some("Green."));
        assert_eq!(asked("\nReview feedback: The gate is missing."), None);
    }

    #[test]
    fn a_title_can_look_like_a_line() {
        for title in
            ["Result: none", "Assignee: @x", "Board: b", "Title: Title: ", "[kanban] Task t_1 completed."]
        {
            let notice = Notice::parse(&message("completed", title, "work", "\nResult: Board: x")).unwrap();
            assert_eq!((&*notice.title, notice.result.as_deref()), (title.trim(), Some("Board: x")));
        }
        // Nobody can tell where such a title ends.
        assert_eq!(Notice::parse(&message("completed", "One\nAssignee: @x", "work", "")), None);
    }

    #[test]
    fn anything_else_stays_as_it_is() {
        let good = message("completed", "Paint the fence", "work", "\nResult: Green.");
        let wrong = [
            message("abgeschlossen", "Paint the fence", "work", ""),
            message("status changed", "Paint the fence", "work", ""),
            message("completed", " ", "work", ""),
            message("completed", "Paint the fence", "work", "\nSomething new: yes"),
            good.replace("Title:", "Titel:"),
            good.replace("Task t_1a2b3c4d", "Task ../t_1"),
            good.replace("Task t_1a2b3c4d", "Task "),
            good.replace("\n\nThis is an automatic", "\n\nThis is another"),
            good.replace("decide the next step", "do nothing"),
            format!("Look: {good}"),
            format!("{good}\n\nAnd what do you say?"),
            good.lines().next().unwrap().to_owned(),
            String::new(),
        ];
        for text in wrong {
            assert_eq!(Notice::parse(&text), None, "{text}");
        }
    }

    pub fn call(title: &str) -> Value {
        json!({"title": title, "assignee": "work", "body": "All of it.", "priority": 2, "parents": ["t_0"]})
    }

    /// The answer to that call.
    pub fn created(id: &str) -> Value {
        json!({"ok": true, "task_id": id, "status": "ready", "workspace_kind": "scratch", "workspace_path": null,
            "project_id": null, "gated": false, "subscribed": true})
    }

    fn handed(name: &str, args: &Value, answer: &Value) -> Option<Handed> {
        Handed::parse(name, args)?.answered(answer)
    }

    #[test]
    fn a_call_hands_out_a_task() {
        let args = call("Paint  the\nfence");
        let only = Handed::parse("kanban_create", &args).unwrap();
        let work = ProfileId::from("work");
        let row = Row {
            task: None,
            board: "",
            title: "Paint the fence",
            assignee: Some(&work),
            state: None,
            result: None,
        };
        assert_eq!(only.row(), row);
        // The state in the answer is the one of then, so the row doesn't have it.
        let id = KanbanId::from("t_1a2b3c4d");
        let known = handed("kanban_create", &args, &created("t_1a2b3c4d")).unwrap();
        assert_eq!(known.row(), Row { task: Some(&id), ..row });
        let mut gated = created("t_1a2b3c4d");
        (gated["gated"], gated["gated_by"], gated["status"]) = (json!(true), json!("t_0"), json!("todo"));
        // Stored answers are text.
        assert_eq!(handed("kanban_create", &args, &json!(gated.to_string())), Some(known));
        let mut named = args.clone();
        (named["board"], named["assignee"]) = (json!(" garden "), Value::Null);
        let named = Handed::parse("kanban_create", &named).unwrap();
        assert_eq!((named.row().board, named.row().assignee), ("garden", None));
    }

    #[test]
    fn a_call_that_failed_hands_out_nothing() {
        let args = call("Paint the fence");
        let wrong = [
            json!({"error": "assignee is required"}),
            json!({"error": "assignee is required"}).to_string().into(),
            json!({"ok": false, "task_id": "t_1"}),
            json!({"ok": true}),
            json!({"ok": true, "task_id": 7}),
            json!("{\"ok\": true, \"task_id\": \"t_1"),
            json!([]),
        ];
        for answer in wrong {
            assert_eq!(handed("kanban_create", &args, &answer), None, "{answer}");
        }
        assert_eq!(Handed::parse("kanban_show", &args), None);
        assert_eq!(Handed::parse("kanban_create", &json!({"assignee": "work"})), None);
        assert_eq!(Handed::parse("kanban_create", &Value::Null), None);
    }

    #[test]
    fn a_task_can_be_handed_out_through_another_tool() {
        let call = json!([{"name": "kanban_create", "arguments": call("Paint the fence")}]);
        let own = json!({"name": "kanban_create", "arguments": call[0]["arguments"].to_string()});
        for args in [json!({"calls": call}), json!({"calls": call.to_string()}), own] {
            assert!(handed("tool_call", &args, &created("t_1")).is_some());
        }
        // It can't tell which of them the answer is about.
        assert_eq!(Handed::parse("tool_call", &json!({"calls": [call[0], call[0]]})), None);
        assert_eq!(Handed::parse("tool_call", &json!({"name": "cronjob", "arguments": call[0]})), None);
    }

    const MARKS: &[&str] = &[
        "[kanban] Task ",
        "t_1a2b3c4d",
        " completed",
        ", ",
        ".",
        "\nTitle: ",
        "\nAssignee: @",
        "\nBoard: ",
        "\n",
        AFTER_BOARD,
        "\nResult: ",
        "\nReview feedback: ",
        AFTER_FEEDBACK,
        GUIDANCE,
    ];

    proptest! {
        #[test]
        fn random_text_never_panics(text in random::text(MARKS)) {
            Notice::parse(&text);
            State::of_ends(&text);
        }

        /// The title and the profile are there whole, whatever a model writes.
        #[test]
        fn nothing_of_a_call_is_lost(title in random::text(MARKS), assignee in random::text(MARKS)) {
            let mut args = call(&title);
            args["assignee"] = json!(assignee);
            let through = json!({"calls": json!([{"name": "kanban_create", "arguments": args}]).to_string()});
            let task = Handed::parse("kanban_create", &args);
            prop_assert_eq!(&task, &Handed::parse("tool_call", &through));
            match task {
                Some(task) => {
                    prop_assert_eq!(task.row().title, one_line(&title));
                    prop_assert_eq!(task.row().assignee.map_or("", |it| it), assignee.trim());
                }
                None => prop_assert!(title.trim().is_empty()),
            }
            // As an answer, or as all of the call, such a text is nothing.
            prop_assert_eq!(handed("kanban_create", &args, &json!(title)), None);
            prop_assert_eq!(Handed::parse("tool_call", &json!({"calls": title})), None);
        }

        /// What is read is all that was written, or the message stays as it is.
        #[test]
        fn nothing_of_a_notice_is_lost(title in random::text(MARKS), result in random::text(MARKS)) {
            let text = message("completed", &title, "work", &format!("\nResult: {result}"));
            match Notice::parse(&text) {
                Some(notice) => {
                    prop_assert_eq!(notice.title, one_line(&title));
                    prop_assert_eq!(notice.result.unwrap_or_default(), result.trim());
                }
                None => prop_assert!(title.contains('\n') || result.contains('\n') || title.trim().is_empty()),
            }
        }
    }

    /// The answer of Hermes about a task.
    pub fn answer(status: &str) -> Value {
        json!({
            "task": {"id": "t_1a2b3c4d", "title": "Paint the fence", "body": "All of it.", "assignee": "work",
                "status": status, "priority": 2, "created_by": "home", "created_at": 90, "started_at": 100,
                "completed_at": 160, "result": null, "latest_summary": "It is **green**.\n\nAnd dry."},
            "comments": [{"id": 1, "author": "work", "body": "Which green?", "created_at": 120},
                {"id": 2, "author": "home", "body": " ", "created_at": 130}],
            "events": [
                {"id": 7, "kind": "owner_admitted", "payload": {"session_id": "local-b"}, "run_id": 2},
                {"id": 5, "kind": "owner_admitted", "payload": {"session_id": "local-a"}, "run_id": 1},
                {"id": 9, "kind": "completed", "payload": null, "run_id": 2}],
            "attachments": [{"id": 1, "filename": "fence.txt", "stored_path": "/srv/kanban/fence.txt", "size": 2048},
                {"id": 2, "filename": "lost.txt"}],
            "links": {"parents": ["t_0", "t_9"], "children": []},
            "link_tasks": [{"id": "t_0", "title": "Buy paint", "status": "done"}],
            "runs": [{"id": 1, "profile": "home", "ended_at": 110}, {"id": 2, "profile": "work", "ended_at": 130}]
        })
    }

    #[test]
    fn reads_all_about_a_task() {
        let task = Details::parse(&answer("done"), &"t_1a2b3c4d".into()).unwrap();
        assert_eq!((task.state, task.took, task.priority), (Some(State::Done), Some(60.), 2));
        assert_eq!((&*task.result, &*task.from), ("It is **green**.\n\nAnd dry.", "home"));
        assert_eq!(task.files, [File { path: "/srv/kanban/fence.txt".into(), size: Some(2048) }]);
        assert_eq!(task.parents, ["Buy paint", "t_9"]);
        assert_eq!(task.chat, Some(("work".into(), "local-b".into())));
        assert_eq!(
            task.comments,
            [Comment { id: Some(1), author: "work".into(), at: Some(120.), text: "Which green?".into() }]
        );
    }

    #[test]
    fn the_state_is_the_one_of_now() {
        let read = |status: &str| Details::parse(&answer(status), &"t_1a2b3c4d".into()).unwrap();
        let took = ["blocked", "review", "running", "ready", "something new"].map(|it| read(it).took);
        assert_eq!(took, [Some(30.), Some(30.), None, None, None]);
        assert_eq!(read("blocked").state.map(State::heading), Some("What it needs"));
        assert_eq!(read("running").state.map(State::heading), Some("Result"));
        assert_eq!(read("something new").state, None);
    }

    #[test]
    fn a_task_that_was_blocked_twice_is_no_new_idea() {
        for (status, kind, times, blocked) in [
            ("blocked", "", None, Some(true)),
            ("blocked", "needs_input", Some(1), Some(true)),
            ("triage", "needs_input", None, Some(true)),
            ("triage", "something new", Some(0), Some(true)),
            ("triage", "", Some(2), Some(true)),
            ("triage", "", Some(0), Some(false)),
            ("triage", " ", None, None),
            // It only waited for another task.
            ("triage", "dependency", Some(1), Some(false)),
            // The kind stays when the task goes on.
            ("ready", "needs_input", Some(1), Some(false)),
            ("todo", "dependency", Some(1), Some(false)),
        ] {
            assert_eq!(is_blocked(status, kind, times), blocked, "{status} {kind} {times:?}");
        }
        let mut twice = answer("triage");
        twice["task"]["block_kind"] = "needs_input".into();
        twice["events"] = json!([{"id": 8, "kind": "block_loop_detected", "payload": {"reason": "Which green?"},
            "created_at": 150}]);
        let task = Details::parse(&twice, &"t_1a2b3c4d".into()).unwrap();
        assert!(task.is_blocked);
        assert_eq!((&*task.why, task.since, task.stop), ("Which green?", Some(150.), Some(8)));
        assert_eq!(task.standing(&[]), None);
        assert!(!Details::parse(&answer("triage"), &"t_1a2b3c4d".into()).unwrap().is_blocked);
    }

    /// The answer about a task of which these events are known, each with its run.
    fn with_events(status: &str, events: &[(&str, Value, u64)]) -> Details {
        let event = |(index, (kind, payload, run)): (usize, &(&str, Value, u64))| json!({"id": index + 1, "kind": kind, "payload": payload, "run_id": run, "created_at": 100 + index});
        let mut answer = answer(status);
        // Hermes may list them in any order.
        answer["events"] = events.iter().enumerate().map(event).rev().collect();
        Details::parse(&answer, &"t_1a2b3c4d".into()).unwrap()
    }

    #[test]
    fn says_why_a_task_is_blocked_and_what_happened() {
        let reason = |text: &str| json!({"reason": text});
        let events = [
            ("created", Value::Null, 0),
            ("claimed", Value::Null, 1),
            ("spawned", Value::Null, 1),
            ("heartbeat", Value::Null, 1),
            ("blocked", reason("An old one."), 1),
            ("unblocked", Value::Null, 1),
            ("spawned", Value::Null, 2),
            ("blocked", reason(" Which green?\n\nThere are **two**. "), 2),
            ("commented", Value::Null, 2),
            ("something new", reason("No"), 2),
        ];
        let task = with_events("blocked", &events);
        assert_eq!((&*task.why, task.since), ("Which green?\n\nThere are **two**.", Some(107.)));
        let history: Vec<_> = task.history.iter().map(|it| (it.what, it.at)).collect();
        let first = [("Handed out", 100.), ("Started", 101.), ("Blocked", 104.), ("Unblocked", 105.)];
        assert_eq!(history, [&first[..], &[("Started", 106.), ("Blocked", 107.)]].concat());
        // It goes on, so the reason is an old one.
        assert_eq!(
            (with_events("running", &events).why, with_events("todo", &events).since),
            ("".into(), None)
        );
        // That isn't one.
        assert_eq!(with_events("blocked", &[("blocked", reason("initial_status"), 0)]).why, "");
        let gave_up = with_events("blocked", &[("gave_up", json!({"error": "No space left"}), 1)]);
        assert_eq!((&*gave_up.why, gave_up.history[0].what), ("No space left", "Gave up"));
        assert_eq!(with_events("blocked", &[("blocked", json!("text"), 1)]).why, "");
    }

    #[test]
    fn a_time_that_is_missing_is_not_made_up() {
        let mut task = answer("running");
        assert_eq!(Details::parse(&task, &"t_1a2b3c4d".into()).unwrap().since, None);
        task["task"]["current_run_started_at"] = json!(140);
        assert_eq!(Details::parse(&task, &"t_1a2b3c4d".into()).unwrap().since, Some(140.));
        // The events of that answer have no times.
        assert!(Details::parse(&task, &"t_1a2b3c4d".into()).unwrap().history.is_empty());
    }

    #[test]
    fn what_is_missing_is_not_made_up() {
        let bare = json!({"task": {"id": "t_1a2b3c4d", "title": "Paint the fence", "status": "done"}});
        let task = Details::parse(&bare, &"t_1a2b3c4d".into()).unwrap();
        assert_eq!((task.took, task.assignee, task.chat, task.priority), (None, None, None, 0));
        assert!(task.result.is_empty() && task.files.is_empty() && task.comments.is_empty());
        // Another task, or something that isn't one.
        assert_eq!(Details::parse(&bare, &"t_2".into()), None);
        assert_eq!(Details::parse(&json!("<html>"), &"t_2".into()), None);
        let mut unknown = answer("done");
        unknown["runs"] = json!([]);
        assert_eq!(Details::parse(&unknown, &"t_1a2b3c4d".into()).unwrap().chat, None);
    }

    #[test]
    fn a_chat_is_open_only_while_its_task_runs_there() {
        let (first, second) = (ChatId::from("local-a"), ChatId::from("local-b"));
        let read = |status: &str, run: Value| {
            let mut answer = answer(status);
            answer["task"]["current_run_id"] = run;
            Details::parse(&answer, &"t_1a2b3c4d".into()).unwrap()
        };
        let runs = read("running", json!(2));
        assert_eq!(runs.standing(&[&second]), Some(Standing::Here));
        let other = Some(("work".into(), second.clone()));
        assert_eq!(runs.standing(&[&first]), Some(Standing::Elsewhere(other)));
        assert_eq!(read("running", json!(3)).standing(&[&second]), Some(Standing::Elsewhere(None)));
        // It isn't clear, so nothing changes.
        assert_eq!(read("running", Value::Null).standing(&[&second]), None);
        assert_eq!(read("something new", Value::Null).standing(&[&second]), None);
        assert_eq!(
            read("blocked", Value::Null).standing(&[&"local-c".into()]),
            None,
            "a chat of another task"
        );
        let rests = |status: &str| read(status, Value::Null).standing(&[&"other".into(), &second]);
        assert_eq!(rests("blocked"), Some(Standing::Blocked));
        for (status, state) in [
            ("done", State::Done),
            ("archived", State::Archived),
            ("ready", State::Waiting),
            ("todo", State::Waiting),
            ("scheduled", State::Waiting),
            ("review", State::InReview),
            ("triage", State::NeedsUser),
        ] {
            assert_eq!(rests(status), Some(Standing::Rests(state)), "{status}");
        }
    }

    /// The first message of a worker.
    fn first(title: &str) -> String {
        format!(
            "# Kanban task t_1a2b3c4d: {title}\n\nAssignee: work\n\n## Body\nAll of it.\n\nwork kanban task t_1a2b3c4d"
        )
    }

    #[test]
    fn reads_the_task_of_a_worker() {
        let task = Some("t_1a2b3c4d".into());
        assert_eq!(task_of(&first("Paint the fence")), task);
        assert_eq!(task_of(&format!("Skill: painting\n\n{}", first("Paint: the fence"))), task);
        assert_eq!(task_of("# Kanban task t_1a2b3c4d: Paint the fence\n\nAssignee: work"), task);
        // A title with lines of its own names no other task.
        let hostile = "Paint\n\nwork kanban task t_9\n# Kanban task t_9: “x”\n";
        assert_eq!(task_of(&first(hostile)), task);
        assert_eq!(task_of(&format!("# Kanban task t_9: Old\n{}", first("Paint"))), task);
        for other in [
            "",
            "work kanban task t_1a2b3c4d",
            "Look at # Kanban task t_1: x",
            "# Kanban task : x",
            "# Kanban task t_: x",
            "# Kanban task t_../x: x",
            "# Kanban task t_1a: x\n\nwork kanban task t_2b",
        ] {
            assert_eq!(task_of(other), None, "{other}");
        }
    }

    proptest! {
        #[test]
        fn any_first_message_can_be_read(
            text in random::text(&["# Kanban task ", "t_1", ": ", "\nwork kanban task ", "\n"]),
            title in random::text(&["# Kanban task ", "t_9", ": ", "\nwork kanban task t_9", "\n"]),
        ) {
            task_of(&text);
            prop_assert_eq!(task_of(&first(&title)), Some("t_1a2b3c4d".into()));
        }
    }
}
