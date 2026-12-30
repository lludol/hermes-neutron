//! What Hermes says of a task on its kanban board: the notice in the chat that handed it out, and all of it once the
//! user asks. It knows nothing of the UI or of the connection.

use crate::{
    ids::{ChatId, KanbanId, ProfileId},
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
    /// Where it was worked on last.
    pub chat: Option<(ProfileId, ChatId)>,
    pub body: String,
    pub comments: Vec<Comment>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct File {
    /// Where it is on the machine of Hermes.
    pub path: String,
    pub size: Option<usize>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Comment {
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
        let runs = || list(&answer["runs"]);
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
            chat: worker(answer),
            body: text(task, "body"),
            comments: list(&answer["comments"]).map(comment).filter(|it| !it.text.is_empty()).collect(),
        })
    }
}

/// The chat of the newest run that has one, with the profile of that run.
fn worker(answer: &Value) -> Option<(ProfileId, ChatId)> {
    let admitted = list(&answer["events"]).filter(|event| string(event, "kind") == "owner_admitted");
    let event = admitted.max_by_key(|event| event["id"].as_i64())?;
    let id = event["run_id"].as_i64()?;
    let run = list(&answer["runs"]).find(|run| run["id"].as_i64() == Some(id))?;
    let (profile, chat) = (string(run, "profile"), string(&event["payload"], "session_id"));
    let is_known = !profile.is_empty() && !chat.is_empty();
    is_known.then(|| (ProfileId::new(profile.to_owned()), ChatId::new(chat.to_owned())))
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
            [Comment { author: "work".into(), at: Some(120.), text: "Which green?".into() }]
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
}
