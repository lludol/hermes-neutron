//! What a chat shows, built from stored rows and then kept up to date by the gateway's live events.
//! It knows nothing of the UI or of the connection.

mod edited;

use crate::{
    ago::now,
    device,
    effect::{self, Fact},
    failure::{Failure, Turn},
    joined::{self, Part},
    refs,
};
use edited::Edited;
pub use edited::Fate;
use serde_json::{Value, json};
use std::{
    borrow::Cow,
    collections::{BTreeSet, HashSet, VecDeque},
};

/// The most text that a tool call shows when it is open, in bytes.
const MAX_DETAIL: usize = 16 * 1024;

/// The most text of a notice, in characters. It is one line, and a tooltip shows all of it.
const MAX_NOTICE: usize = 2000;

/// The kind of the event that a request of the gateway becomes.
pub const REQUEST: &str = "server.request";

/// The kind of the event with the result of a task in the background.
const RESULT: &str = "background.complete";

/// One live event of the gateway.
#[derive(Clone, Debug, Default)]
pub struct Event {
    pub kind: String,
    pub session_id: String,
    /// Counts a chat's events.
    pub seq: u64,
    /// The turn that a stop or an answer is for.
    pub generation: Option<u64>,
    /// The message that the turn answers, as the gateway calls it.
    pub message: Option<String>,
    pub payload: Value,
}

impl Event {
    pub fn parse(params: &Value) -> Self {
        Self {
            kind: string(params, "type").to_owned(),
            session_id: string(params, "session_id").to_owned(),
            seq: params["seq"].as_u64().unwrap_or(0),
            generation: params["execution_generation"].as_u64(),
            message: params["admission_id"].as_str().map(str::to_owned),
            payload: params["payload"].clone(),
        }
    }

    /// Requests and their ends aren't counted among a chat's events.
    pub fn is_uncounted(&self) -> bool {
        matches!(self.kind.as_str(), REQUEST | "request.cancel")
    }

    /// Hermes may have saved or changed a routine in a chat. It announces that itself only for the profile that it
    /// was started with.
    pub fn is_about_routines(&self) -> bool {
        self.is_outcome() || self.kind == "tool.complete" && string(&self.payload, "name") == "cronjob_manage"
    }

    /// It says which new routines were saved after the user was asked, and which couldn't be.
    fn is_outcome(&self) -> bool {
        let has_text = !string(&self.payload, "text").trim().is_empty();
        self.kind == "status.update" && string(&self.payload, "kind") == "schedule_outcome" && has_text
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Item {
    User(String),
    /// What the user wrote too, but what isn't the same if it is sent again, such as the call of a skill.
    Said(String),
    Assistant(String),
    Thinking(String),
    Tool(Tool),
    /// One line about what happened. `notice` makes it from what Hermes says.
    Notice(String),
    /// News that Hermes answers together with messages of the user. `news` makes it.
    News {
        line: String,
        /// The start of all that Hermes says about it.
        whole: String,
    },
    Error(String),
    /// Why a turn failed, if Hermes says enough about it to go on from there.
    Failure(Box<Failure>),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Tool {
    id: String,
    pub name: String,
    /// What it works on, such as a command or a path.
    pub summary: String,
    /// The arguments and the result.
    pub detail: String,
    pub state: ToolState,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ToolState {
    Running,
    Done,
    Failed,
    Stopped,
}

pub struct Entry {
    /// Names the entry for as long as it is shown, since its index can change.
    pub key: u64,
    pub item: Item,
}

/// Something that Hermes waits for the user to decide.
#[derive(Clone, Debug, PartialEq)]
pub struct Prompt {
    pub id: String,
    pub generation: u64,
    pub kind: PromptKind,
    pub choices: Vec<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum PromptKind {
    Approval {
        command: String,
        description: String,
        /// What it does, as far as Hermes says so.
        facts: Vec<Fact>,
    },
    /// Hermes wants to save new routines, or to change one. It calls them jobs.
    Schedule {
        text: String,
        is_edit: bool,
        /// Those that the user can choose from, in the order of their numbers, which is none if there is only
        /// one. Missing if a part of them can't be read, since nobody can agree to that.
        jobs: Option<Vec<Job>>,
    },
    Question {
        text: String,
        is_multiple: bool,
    },
    Secret(Secret),
    /// Hermes wants to run a command on the user's computer.
    Command {
        text: String,
        summary: String,
        /// It is to see the screen, and to use the mouse and the keyboard.
        is_screen: bool,
    },
}

/// One of several routines that Hermes wants to save.
#[derive(Clone, Debug, PartialEq)]
pub struct Job {
    /// What Hermes calls it in the answer.
    pub index: u64,
    pub label: String,
}

impl Job {
    fn parse(value: &Value) -> Option<Self> {
        let labels = ["name", "summary"].map(|key| one_line(string(value, key)));
        let label = labels.into_iter().find(|label| !label.is_empty())?;
        Some(Self { index: value["index"].as_u64()?, label })
    }

    fn parse_all(value: &Value) -> Option<Vec<Self>> {
        if value.is_null() {
            return Some(Vec::new());
        }
        let mut jobs = value.as_array()?.iter().map(Self::parse).collect::<Option<Vec<_>>>()?;
        jobs.sort_by_key(|job| job.index);
        let is_clear = !jobs.is_empty() && jobs.is_sorted_by(|one, next| one.index < next.index);
        is_clear.then_some(jobs)
    }
}

/// What the user types for Hermes and not for its model.
#[derive(Clone, Debug, PartialEq)]
pub enum Secret {
    /// The password for a command that runs as the administrator.
    Sudo { command: String },
    /// A value that Hermes keeps under a name.
    Variable { name: String, text: String },
    /// The master password of a password manager.
    Unlock { vault: String },
    /// A code that a site has just sent.
    Code { site: String, hint: String },
    /// A login for a site.
    Login { site: String, origin: String },
}

impl Prompt {
    pub fn is_command(&self) -> bool {
        matches!(self.kind, PromptKind::Command { .. })
    }

    /// Reads a request of the gateway, unless it is one that this app leaves to others.
    fn parse_request(request: &Value) -> Option<Self> {
        let text = |key| string(&request["params"], key).to_owned();
        let secret = match string(request, "method") {
            "device.authorize" => {
                let is_screen = string(&request["params"], "tool") == device::SCREEN;
                let (text, summary) = (text("detail"), text("summary"));
                let kind = PromptKind::Command { text, summary, is_screen };
                return Self::of_request(request, kind);
            }
            "sudo" => Secret::Sudo { command: text("command") },
            "secret" => Secret::Variable { name: text("env_var"), text: text("prompt") },
            "vault.unlock_prompt" => Secret::Unlock { vault: text("display_name") },
            "vault.code" => Secret::Code { site: text("site"), hint: text("hint") },
            "vault.save_login" => Secret::Login { site: text("site"), origin: text("origin") },
            _ => return None,
        };
        Self::of_request(request, PromptKind::Secret(secret))
    }

    fn of_request(request: &Value, kind: PromptKind) -> Option<Self> {
        let id = request["id"].as_str()?.to_owned();
        Some(Self { id, generation: 0, kind, choices: Vec::new() })
    }

    /// What to send for a choice of an approval, or nothing if the user can't choose it now. `unticked` has the
    /// routines that the user doesn't want, each with the id of its prompt.
    pub fn approval(&self, choice: &str, unticked: &BTreeSet<(String, u64)>) -> Option<Value> {
        let answer = json!({"choice": choice});
        let PromptKind::Schedule { text, jobs, .. } = &self.kind else { return Some(answer) };
        if choice == "deny" {
            return Some(answer);
        }
        // Nobody can agree to what isn't shown.
        let jobs = jobs.as_ref().filter(|_| !text.trim().is_empty())?;
        if jobs.is_empty() {
            // Hermes refuses a list that it didn't ask for.
            return Some(answer);
        }
        let ticked = jobs.iter().map(|job| job.index);
        let ticked: Vec<_> = ticked.filter(|index| !unticked.contains(&(self.id.clone(), *index))).collect();
        (!ticked.is_empty()).then(|| json!({"choice": choice, "include": ticked}))
    }

    fn parse(value: &Value) -> Option<Self> {
        let approval_kind = string(value, "approval_kind");
        let kind = match string(value, "kind") {
            "approval" if matches!(approval_kind, "schedule" | "schedule_edit") => PromptKind::Schedule {
                text: string(value, "description").to_owned(),
                is_edit: approval_kind == "schedule_edit",
                jobs: Job::parse_all(&value["jobs"]),
            },
            "approval" => PromptKind::Approval {
                command: string(value, "command").to_owned(),
                description: string(value, "description").to_owned(),
                facts: effect::facts(value),
            },
            "clarify" => PromptKind::Question {
                text: string(value, "question").to_owned(),
                is_multiple: value["multi_select"].as_bool().unwrap_or(false),
            },
            _ => return None,
        };
        Some(Self {
            id: value["prompt_id"].as_str()?.to_owned(),
            generation: value["execution_generation"].as_u64()?,
            kind,
            choices: list(&value["choices"]).filter_map(|it| Some(it.as_str()?.to_owned())).collect(),
        })
    }
}

/// A message that waits for the current turn to end.
#[derive(Clone, Debug, PartialEq)]
pub struct Queued {
    /// What the app that sent the message calls it.
    pub submission: String,
    /// What the gateway calls it, once it has it.
    pub id: Option<String>,
    /// What to show for it.
    pub item: Item,
    /// Its text as Hermes has it.
    pub raw: String,
    /// The gateway had it in its queue, so it is gone once it isn't there any more.
    is_listed: bool,
    /// Hermes says what can be done with it while it waits. An older one doesn't.
    pub has_controls: bool,
    /// Hermes can take it into the running turn, and nothing of it gets lost.
    pub can_push: bool,
    /// Hermes can take another text in its place, and nothing of it gets lost.
    pub can_replace: bool,
    /// It was handed to the running turn, which hasn't read it yet as far as this app knows.
    pub is_pushed: bool,
    /// A tool ended since then. Hermes reads it before it goes on.
    is_due: bool,
}

/// A message that the running turn has read. Hermes lists it until the turn ends, and only then says whether that is
/// true.
struct Taken {
    message: Queued,
    /// The key of its entry, unless that comes from the stored rows.
    entry: Option<u64>,
}

impl Queued {
    fn new(submission: &str, text: String) -> Self {
        Self {
            submission: submission.to_owned(),
            id: None,
            raw: text.clone(),
            item: Item::User(text),
            is_listed: false,
            has_controls: false,
            can_push: false,
            can_replace: false,
            is_pushed: false,
            is_due: false,
        }
    }

    fn parse(row: &Value) -> Self {
        let text = string(row, "text").to_owned();
        let item = if string(row, "display_kind") == "hidden" {
            Item::Notice("Setup note".into())
        } else if row["automation"] == Value::Bool(true) {
            news(&text)
        } else {
            Item::User(text)
        };
        // Hermes hands over only the text, and reads the files that it names only at the start of a turn.
        let raw = string(row, "text");
        let can = |control: &str| list(&row["controls"]).any(|it| it == control);
        let can_push = can("steer") && !has_files(raw);
        // It takes a picture only right after it was uploaded.
        let has_pictures = || refs::split_kept(raw).0.iter().any(|it| it.is_seen);
        let can_replace = can("replace") && matches!(item, Item::User(_)) && !has_pictures();
        Self {
            submission: string(row, "input_id").to_owned(),
            id: row["admission_id"].as_str().map(str::to_owned),
            item,
            raw: raw.to_owned(),
            is_listed: true,
            has_controls: row["controls"].is_array() && string(row, "status") == "queued",
            can_push,
            can_replace,
            is_pushed: is_pushed(row),
            is_due: false,
        }
    }

    pub fn text(&self) -> &str {
        match &self.item {
            Item::User(text) | Item::Notice(text) | Item::News { line: text, .. } => text,
            _ => "",
        }
    }

    /// Why it can't be pushed. The reasons are those of `queued_controls` in `gateway/session_queued_controls.py` of
    /// Hermes, and the first one is of this app.
    pub fn why_not_pushed(&self) -> Option<&'static str> {
        // As `get_command` of Hermes, for which a path isn't a command.
        let command = self.raw.split_whitespace().next().and_then(|it| it.strip_prefix('/'));
        let is_command = command.is_some_and(|it| !it.contains('/'));
        match self.item {
            _ if self.can_push => None,
            Item::User(_) if has_files(&self.raw) || has_files(self.text()) => Some(
                "Hermes would get only the names of its files, and not what is in them. So it waits for its turn.",
            ),
            Item::User(_) if self.can_replace && is_command => {
                Some("Hermes runs a command only in its own turn.")
            }
            Item::User(_) if self.can_replace => Some("Its quote would get lost. So it waits for its turn."),
            Item::User(_) => Some("Hermes takes this message only in its own turn."),
            _ => Some("Only your own messages can be pushed. This one waits for its turn."),
        }
    }

    /// Why its text can't be changed.
    pub fn why_not_changed(&self) -> Option<&'static str> {
        let has = |text: &str| refs::split_kept(text).0.iter().any(|it| it.is_seen);
        match self.item {
            _ if self.can_replace => None,
            Item::User(_) if has(&self.raw) || has(self.text()) => {
                Some("A message with a picture can't be changed, since the picture would get lost.")
            }
            Item::User(_) => Some("Hermes can't change this message."),
            _ => Some("Only your own messages can be changed."),
        }
    }
}

/// A turn that Hermes may not have finished. New messages wait until the user has seen it.
#[derive(Clone, Debug, PartialEq)]
pub struct Lost {
    pub id: String,
    /// The turn's own, which can differ from the chat's current one.
    pub generation: Option<u64>,
    /// The user can't dismiss it yet, since it may still run.
    pub is_held: bool,
    /// Why it couldn't be dismissed.
    pub error: Option<String>,
}

impl Lost {
    fn parse(row: &Value) -> Self {
        let generation = row["execution_generation"].as_u64();
        Self {
            id: string(row, "admission_id").to_owned(),
            generation,
            is_held: generation.is_none() || !row["detached_hold"].is_null(),
            error: None,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Phase {
    #[default]
    Idle,
    /// A message is sent, and its turn hasn't started.
    Sending,
    Working,
}

/// What an event changed in the entries.
#[derive(Debug, PartialEq)]
pub enum Change {
    /// There is one more at the end.
    Added,
    /// The entry at this index has another text or state.
    Updated(usize),
    /// There is a new one at this index, before others.
    Inserted(usize),
    /// The entry that was at this index is gone.
    Removed(usize),
}

/// The part of the reply that is being written. The gateway numbers the parts and says where in one
/// each chunk goes, so a chunk that comes twice is dropped.
#[derive(Debug)]
struct Segment {
    id: (String, u64),
    /// How much of it has come, in UTF-16 units as the gateway counts.
    received: u64,
    /// The entry that grows, unless something else came after it.
    entry: Option<usize>,
    /// It is spread over more than one entry.
    is_split: bool,
}

/// The start of a turn, which names only the first message that it answers. Hermes says later which others there are, and
/// the reply can have begun by then.
#[derive(Debug)]
struct Begun {
    /// The key of the last entry before the reply.
    last: Option<u64>,
    /// That entry is the first message.
    is_shown: bool,
    /// Hermes has said what the turn answers.
    is_told: bool,
    /// What the apps that sent them call the other messages in that entry.
    others: Vec<String>,
}

impl Begun {
    fn new(last: Option<u64>, is_shown: bool) -> Self {
        Self { last, is_shown, is_told: false, others: Vec::new() }
    }
}

#[derive(Default)]
pub struct Transcript {
    entries: Vec<Entry>,
    next_key: u64,
    pub phase: Phase,
    pub prompts: Vec<Prompt>,
    pub queued: VecDeque<Queued>,
    /// The messages that the running turn has read, as long as Hermes lists them.
    taken: Vec<Taken>,
    /// The one that the user changes.
    edited: Option<Edited>,
    /// Those that were changed, by what the gateway called them, with what came in their place.
    replaced: Vec<(String, Queued)>,
    /// What the stored rows of the last turn have of such messages. Each is between two line breaks.
    stored: Vec<String>,
    /// Another app stopped a turn and the messages after it, until someone resumes them.
    pub is_paused: bool,
    pub lost: Option<Lost>,
    /// The message that is sent and whose turn hasn't started, with the key of its entry.
    sending: Option<(Queued, u64)>,
    /// What the gateway calls the message that the last turn answers.
    turn: Option<String>,
    /// What the app that sent the last message calls it, as far as that is known, with the key of its entry. Hermes can
    /// say after the rows have it that its turn starts, or say so twice.
    asked: Option<(String, u64)>,
    /// The last turn answers a message of the user that is shown.
    is_question: bool,
    /// It answers news of Hermes too.
    has_news: bool,
    /// Where the running turn began, if this app saw that.
    begun: Option<Begun>,
    /// The gateway tells its queue, and so what it calls a message before the turn of that message starts.
    has_queue: bool,
    pub generation: Option<u64>,
    /// When the turn started, in seconds since the Unix epoch.
    pub started_at: Option<f64>,
    /// Some of the turn wasn't seen, so the stored rows have to be read again when it ends.
    pub is_stale: bool,
    /// The turn answers a message from another app, which only the stored rows have.
    pub misses_question: bool,
    segment: Option<Segment>,
    thinking: Option<usize>,
    status: Option<Note>,
    results: Vec<BackgroundResult>,
}

/// What a task in the background had to say, which was started with `/bg` in another app, or what became of
/// new routines. Hermes sends it once and doesn't store it.
struct BackgroundResult {
    id: String,
    /// When it came, in seconds since the Unix epoch.
    at: f64,
    items: Vec<Item>,
    /// The key of its last entry, if it is shown.
    shown: Option<u64>,
}

/// What the gateway says about the work.
enum Note {
    /// Hermes writes what a tool, with this name, has to do.
    Prepares(String),
    Says(String),
    /// Hermes waits for the provider, or tries again by itself.
    Waits(String),
}

impl Transcript {
    pub fn entries(&self) -> &[Entry] {
        &self.entries
    }

    /// The entry that Hermes writes in now, whose text can end anywhere.
    pub fn open_reply(&self) -> Option<u64> {
        let index = self.segment.as_ref()?.entry?;
        Some(self.entries.get(index)?.key)
    }

    /// Shows stored rows instead of the current entries.
    pub fn replace(&mut self, rows: &[Value]) {
        let words = |chat: &Self| Some(refs::split_message(chat.last_question()?.1).1);
        // The one of another app can be here, and only its row says that it can be sent again.
        let asked = self.entries.iter().rev().find_map(|entry| match &entry.item {
            Item::User(text) | Item::Said(text) => Some(refs::split_message(text).1),
            _ => None,
        });
        self.read_stored(rows);
        let failed = self.entries.drain(..).rev().find_map(|entry| match entry.item {
            Item::Failure(failure) => Some(failure),
            _ => None,
        });
        self.segment = None;
        self.thinking = None;
        self.is_stale = false;
        let mut results = std::mem::take(&mut self.results);
        let mut waiting = results.iter_mut().peekable();
        let mut reader = Reader::default();
        reader.known.extend(failed.iter().flat_map(|failed| failed.turn.rows.iter().chain(&failed.turn.row)));
        // Where the rows of the turn end that failed.
        let mut end = None;
        for row in rows {
            let time = row["timestamp"].as_f64().unwrap_or(0.);
            while let Some(result) = waiting.next_if(|it| it.at <= time) {
                self.push_result(result);
            }
            reader.place = self.entries.len();
            for item in reader.read(row) {
                self.push(item);
            }
            let submission = string(&row["display_metadata"], "submission_id");
            let is_start = string(row, "role") == "user" && string(row, "display_kind") != "steer";
            if is_start && !submission.is_empty() {
                self.asked = Some((submission.to_owned(), self.next_key));
            }
            if reader.knows(row) {
                end = Some(self.entries.len());
            }
        }
        if let Some(failed) = failed {
            let is_same = match failed.turn.row {
                Some(row) => reader.turn.row == Some(row) || reader.is_known_marker,
                // Hermes refused it before its agent began, and stores less about that.
                None => {
                    reader.marker.is_some() && !reader.has_more && asked.is_some() && asked == words(self)
                }
            };
            if is_same {
                self.keep_failure(failed, &reader, end);
            }
        }
        waiting.for_each(|result| self.push_result(result));
        self.results = results;
    }

    /// Hermes stores less about the failure of a turn than it said, and sometimes nothing. The failure stays
    /// where its turn ended, since a reply to something that isn't listed can have come after it.
    fn keep_failure(&mut self, mut failed: Box<Failure>, reader: &Reader, end: Option<usize>) {
        let turn = |turn: &Turn| Turn { rows: failed.turn.rows.clone(), ..turn.clone() };
        match &reader.marker {
            Some((place, marked)) => match self.entries.get_mut(*place).map(|entry| &mut entry.item) {
                Some(Item::Failure(stored)) => stored.complete_with(&failed),
                Some(item @ Item::Notice(_)) => {
                    if marked.row.is_some() {
                        failed.turn = turn(marked);
                    }
                    *item = Item::Failure(failed);
                }
                _ => {}
            },
            None => {
                let Some(end) = end else { return };
                failed.turn = turn(&reader.failed_turn());
                let entry = self.entry(Item::Failure(failed));
                self.entries.insert(end, entry);
            }
        }
    }

    fn push_result(&mut self, result: &mut BackgroundResult) {
        for item in result.items.clone() {
            self.push(item);
        }
        result.shown = Some(self.next_key);
    }

    /// Shows the results that aren't yet, but not in the middle of a reply.
    fn show_results(&mut self) -> Vec<Change> {
        if self.results.iter().all(|it| it.shown.is_some()) || self.open_reply().is_some() {
            return Vec::new();
        }
        let before = self.entries.len();
        let mut results = std::mem::take(&mut self.results);
        results.iter_mut().filter(|it| it.shown.is_none()).for_each(|it| self.push_result(it));
        self.results = results;
        (before..self.entries.len()).map(|_| Change::Added).collect()
    }

    /// Takes the results of tasks in the background, and of new routines, among the events that Hermes
    /// repeats. They have no time, so each gets that of the turn that came after it. `rows` are the last ones
    /// of the chat.
    pub fn take_missed(&mut self, events: &[Event], rows: &[Value]) {
        let mut turns = rows.iter().rev().filter(|row| string(row, "role") == "user");
        let mut at = now();
        let mut missed = Vec::new();
        for event in events.iter().rev() {
            match event.kind.as_str() {
                "message.start" => {
                    at = turns.next().and_then(|row| row["timestamp"].as_f64()).unwrap_or(0.);
                }
                RESULT => missed.push((event, at)),
                _ if event.is_outcome() => missed.push((event, at)),
                _ => {}
            }
        }
        for (event, at) in missed.into_iter().rev() {
            self.take_result(event, at);
        }
    }

    /// A task in the background has ended, or new routines were saved or not.
    fn take_result(&mut self, event: &Event, at: f64) {
        let text = string(&event.payload, "text").trim();
        if event.is_outcome() {
            let id = format!("{:?} {} {text}", event.generation, event.seq);
            return self.add_result(id, vec![notice(text)], at);
        }
        let (title, item) = match text.strip_prefix("error:") {
            Some(error) => ("Background task failed", Item::Error(error.trim().to_owned())),
            None if text.is_empty() => ("Background task finished", Item::Notice("It has no answer".into())),
            None => ("Background task finished", Item::Assistant(text.to_owned())),
        };
        let id = string(&event.payload, "task_id").to_owned();
        self.add_result(id, vec![Item::Notice(title.into()), item], at);
    }

    /// The event of a result can come twice.
    fn add_result(&mut self, id: String, items: Vec<Item>, at: f64) {
        if !id.is_empty() && self.results.iter().any(|it| it.id == id) {
            return;
        }
        let index = self.results.partition_point(|it| it.at <= at);
        self.results.insert(index, BackgroundResult { id, at, items, shown: None });
    }

    /// Adds older rows at the start, and returns the number of new entries.
    pub fn prepend(&mut self, rows: &[Value]) -> usize {
        let mut reader = Reader::default();
        let older: Vec<_> =
            rows.iter().flat_map(|row| reader.read(row)).map(|item| self.entry(item)).collect();
        let count = older.len();
        self.entries.splice(0..0, older);
        for index in [self.segment.as_mut().and_then(|it| it.entry.as_mut()), self.thinking.as_mut()]
            .into_iter()
            .flatten()
        {
            *index += count;
        }
        count
    }

    /// Takes the state of a chat that was just opened. `events` are those of its running turn, as far as
    /// the gateway still has them.
    pub fn join(&mut self, snapshot: &Value, events: &[Event], last_user_message: Option<f64>) {
        self.generation = snapshot["execution_generation"].as_u64();
        // Hermes doesn't repeat commands for this computer, and nobody else can answer them.
        self.prompts.retain(Prompt::is_command);
        self.prompts.extend(list(&snapshot["prompts"]).filter_map(Prompt::parse));
        let requests = list(&snapshot["open_requests"]).filter_map(Prompt::parse_request);
        self.prompts.extend(requests.filter(|it| !it.is_command()));
        (self.turn, self.begun) = (None, None);
        self.misses_question = false;
        self.has_queue = snapshot["pending"].is_array();
        if self.has_queue {
            // The gateway doesn't know what is still being sent. That comes, or it fails, which says so.
            self.hold();
            let mut waiting = std::mem::take(&mut self.queued);
            waiting.retain(|it| it.id.is_none() && !it.is_listed && !self.is_replacement(it));
            self.queued = waiting;
        } else {
            self.sending = None;
            self.queued.clear();
            self.lost = None;
        }
        self.follow_queue(snapshot, false);
        self.status = None;
        self.show_results();
        if !snapshot["running"].as_bool().unwrap_or(false) {
            self.phase = Phase::Idle;
            self.started_at = None;
            return;
        }
        self.phase = Phase::Working;
        (self.is_question, self.has_news) = (false, false);
        self.started_at = last_user_message;
        // Finished parts of the turn are among the stored rows, so only what is still open is missing.
        // The two are read at different times, so the turn's end reads the rows again.
        self.is_stale = true;
        let start = events.iter().rposition(|event| event.kind == "message.start").unwrap_or(0);
        let mut turn = Transcript::default();
        for event in &events[start..] {
            turn.apply(event);
        }
        let known: HashSet<String> = self
            .entries
            .iter()
            .filter_map(|entry| match &entry.item {
                Item::Tool(tool) => Some(tool.id.clone()),
                _ => None,
            })
            .collect();
        // Hermes stores a reply without the space around it, and may wait for an answer after that.
        let last = self.last_reply().map(|reply| reply.trim().to_owned());
        let is_stored = |text: &str| last.as_deref() == Some(text.trim());
        let open_text = turn.segment.as_ref().and_then(|segment| segment.entry);
        for (index, entry) in turn.entries.into_iter().enumerate() {
            match &entry.item {
                Item::Tool(tool) if tool.state == ToolState::Running && !known.contains(&tool.id) => {
                    self.push(entry.item);
                }
                Item::Assistant(text) if open_text == Some(index) && !is_stored(text) => {
                    self.push(entry.item);
                    self.segment = turn
                        .segment
                        .take()
                        .map(|segment| Segment { entry: Some(self.entries.len() - 1), ..segment });
                }
                _ => {}
            }
        }
    }

    /// Shows a message that the user sends. It waits if a turn is running or lost, or others wait already.
    pub fn send(&mut self, submission: &str, text: String, now: f64) -> Vec<Change> {
        let message = Queued::new(submission, text);
        if self.phase != Phase::Idle || self.lost.is_some() || !self.queued.is_empty() {
            self.queued.push_back(message);
            return Vec::new();
        }
        self.phase = Phase::Sending;
        self.started_at = Some(now);
        let change = self.push(message.item.clone());
        self.sending = Some((message, self.next_key));
        vec![change]
    }

    /// Another turn runs before that of the message being sent, which waits like the others from here on.
    fn hold(&mut self) -> Option<Change> {
        let (message, key) = self.sending.take()?;
        // What the user sent after it stays behind it.
        let place = self.queued.iter().position(|it| !it.is_listed).unwrap_or(self.queued.len());
        self.queued.insert(place, message);
        let index = self.entries.iter().position(|entry| entry.key == key)?;
        Some(self.remove(index))
    }

    /// Takes out an entry that Hermes doesn't write in.
    fn remove(&mut self, index: usize) -> Change {
        self.entries.remove(index);
        let open = self.segment.as_mut().and_then(|it| it.entry.as_mut());
        open.into_iter().chain(self.thinking.as_mut()).filter(|it| **it > index).for_each(|it| *it -= 1);
        Change::Removed(index)
    }

    /// Forgets the last message of the user and all that came after it.
    pub fn rewind(&mut self) {
        if let Some((index, _)) = self.last_question() {
            let gone: HashSet<_> = self.entries.drain(index..).map(|entry| entry.key).collect();
            let results = self.results.iter_mut();
            results.for_each(|result| _ = result.shown.take_if(|key| gone.contains(key)));
        }
        self.segment = None;
        self.thinking = None;
        // What a task in the background had to say is no answer to the message.
        self.show_results();
    }

    /// Another app made Hermes forget the message with this number, to send it again. Returns whether that was the one
    /// whose turn failed here.
    pub fn forget(&mut self, row: i64) -> bool {
        let turn = self.open_failure().map(|(_, failure)| &failure.turn);
        let is_failed = turn.is_some_and(|turn| turn.is_question && turn.row == Some(row));
        if is_failed {
            self.rewind();
        }
        is_failed
    }

    /// Hermes can answer several messages in one turn, whose start names only the first. This shows the others before
    /// the reply, as `state` has them. If there is news of Hermes among them, they can't be sent again without it.
    fn join_others(&mut self, state: &Value) -> Vec<Change> {
        let is_started = |row: &&Value| string(row, "status") == "started" && !is_pushed(row);
        let rows = list(&state["pending"]).filter(is_started).collect::<Vec<_>>();
        let is_first =
            |row: &Value| self.turn.is_some() && row["admission_id"].as_str() == self.turn.as_deref();
        let Some(begun) =
            self.begun.as_mut().filter(|_| self.turn.is_none() || rows.iter().any(|it| is_first(it)))
        else {
            return Vec::new();
        };
        begun.is_told = true;
        let count = rows.iter().filter(|row| row["automation"] == true).count();
        if count == 0 {
            return self.join_messages(&rows).into_iter().collect();
        }
        if self.has_news || count == rows.len() {
            return Vec::new();
        }
        let is_shown = begun.is_shown;
        let own = |row: &Value| self.queued.iter().find(|it| it.submission == string(row, "input_id"));
        let others = rows.iter().filter(|row| !is_shown || !is_first(row));
        let items = others
            .map(|row| said(own(row).map_or_else(|| Queued::parse(row).item, |it| it.item.clone())))
            .collect::<Vec<_>>();
        (self.is_question, self.has_news, self.is_stale) = (false, true, true);
        let place = self.reply_place();
        if is_shown && let Some(entry) = place.checked_sub(1).and_then(|index| self.entries.get_mut(index)) {
            entry.item = said(entry.item.clone());
        }
        items.into_iter().enumerate().map(|(index, item)| self.insert(place + index, item)).collect()
    }

    /// Shows those of `rows` that aren't there yet. Hermes stores messages without news as one, and nothing in it says
    /// where the next one begins. So they are one here too, and nothing changes when the turn ends.
    fn join_messages(&mut self, rows: &[&Value]) -> Option<Change> {
        let begun = self.begun.as_ref()?;
        let is_first = |(index, row): &(usize, &&Value)| match &self.turn {
            Some(turn) => row["admission_id"] == turn.as_str(),
            None => *index == 0,
        };
        let is_there = |row: &(usize, &&Value)| {
            begun.is_shown && is_first(row) || begun.others.iter().any(|it| it == string(row.1, "input_id"))
        };
        let missing = rows.iter().enumerate().filter(|row| !is_there(row)).map(|(_, row)| *row);
        let missing = missing.collect::<Vec<_>>();
        let words = |row: &&Value| {
            let own = self.queued.iter().find(|it| it.submission == string(row, "input_id"));
            match own.map_or_else(|| Queued::parse(row).item, |it| it.item.clone()) {
                Item::User(text) => Some(text),
                // The stored rows say how Hermes shows it.
                _ => None,
            }
        };
        let mut texts = missing.iter().map(words).collect::<Option<Vec<_>>>()?;
        texts.retain(|text| !text.is_empty());
        if texts.is_empty() {
            return None;
        }
        let text = texts.join("\n\n");
        let names = missing.iter().map(|row| string(row, "input_id").to_owned()).collect::<Vec<_>>();
        let (is_shown, place) = (begun.is_shown, self.reply_place());
        self.is_stale = true;
        let before = place.checked_sub(1).filter(|_| is_shown);
        let mut last = None;
        let change = match before.and_then(|index| Some((index, self.entries.get_mut(index)?))) {
            Some((index, Entry { item: Item::User(first), .. })) => {
                *first = format!("{first}\n\n{text}");
                Change::Updated(index)
            }
            _ => {
                let change = self.insert(place, Item::User(text));
                last = Some(self.next_key);
                change
            }
        };
        let begun = self.begun.as_mut()?;
        if last.is_some() {
            (begun.last, begun.is_shown) = (last, true);
        }
        begun.others.extend(names);
        Some(change)
    }

    /// Where the reply of the running turn starts, among the entries.
    fn reply_place(&self) -> usize {
        let Some(begun) = &self.begun else { return self.entries.len() };
        let index = self.entries.iter().rposition(|entry| Some(entry.key) == begun.last);
        index.map_or(0, |index| index + 1)
    }

    /// Puts an entry before what the running turn wrote.
    fn insert(&mut self, index: usize, item: Item) -> Change {
        if index >= self.entries.len() {
            return self.push(item);
        }
        let entry = self.entry(item);
        self.entries.insert(index, entry);
        let open = self.segment.as_mut().and_then(|it| it.entry.as_mut());
        open.into_iter().chain(self.thinking.as_mut()).filter(|it| **it >= index).for_each(|it| *it += 1);
        Change::Inserted(index)
    }

    /// The last message of the user, with its place among the entries, unless it can't be sent again.
    pub fn last_question(&self) -> Option<(usize, &str)> {
        let is_question = |entry: &Entry| matches!(entry.item, Item::User(_) | Item::Said(_));
        let index = self.entries.iter().rposition(is_question)?;
        match &self.entries[index].item {
            Item::User(text) => Some((index, text)),
            _ => None,
        }
    }

    /// How many messages of the user are here.
    pub fn count_questions(&self) -> usize {
        self.entries.iter().filter(|entry| matches!(entry.item, Item::User(_) | Item::Said(_))).count()
    }

    /// The failure that the chat stopped at, with its place among the entries. There is none once a message or a
    /// reply came after it.
    pub fn open_failure(&self) -> Option<(usize, &Failure)> {
        match self.end()? {
            (index, Item::Failure(failure)) => Some((index, failure)),
            _ => None,
        }
    }

    /// Whether the chat stopped at an error.
    pub fn has_failed(&self) -> bool {
        matches!(self.end(), Some((_, Item::Failure(_) | Item::Error(_))))
    }

    /// The last entry of the last turn, if none goes on. What is said about it, or by a task in the background,
    /// isn't part of it.
    fn end(&self) -> Option<(usize, &Item)> {
        let mut entries = self.entries.iter().enumerate().rev().filter(|_| self.phase == Phase::Idle);
        let is_notice = |item: &Item| matches!(item, Item::Notice(_) | Item::News { .. });
        let is_part = |entry: &Entry| !is_notice(&entry.item) && !self.is_result(entry);
        entries.find(|(_, entry)| is_part(entry)).map(|(index, entry)| (index, &entry.item))
    }

    /// The gateway has the message, and calls it `id`.
    pub fn accepted(&mut self, submission: &str, id: &str) -> Vec<Change> {
        if let Some(index) = self.queued.iter().position(|it| it.submission == submission) {
            self.queued[index].id = Some(id.to_owned());
            if self.turn.as_deref() == Some(id)
                && let Some(queued) = self.queued.remove(index)
            {
                // Its turn has started already, and nobody could tell that it was this one's.
                self.is_stale = true;
                let change = self.insert(self.reply_place(), queued.item);
                if let Some(begun) = &mut self.begun {
                    (begun.last, begun.is_shown) = (Some(self.next_key), true);
                }
                return vec![change];
            }
        } else if let Some((sending, _)) = self.sending.as_mut().filter(|it| it.0.submission == submission) {
            sending.id = Some(id.to_owned());
        }
        Vec::new()
    }

    /// Takes a message out of the queue that will never run on its own.
    pub fn cancelled(&mut self, id: &str) -> Vec<Change> {
        if self.edited_was_cancelled(id) {
            return Vec::new();
        }
        let pushed = self.queued.iter().position(|it| it.is_pushed && it.id.as_deref() == Some(id));
        if let Some(message) = pushed.and_then(|index| self.queued.remove(index)) {
            // The turn read it, and has ended.
            self.is_stale = true;
            return self.take(&[message]).into_iter().collect();
        }
        self.queued.retain(|it| it.id.as_deref() != Some(id));
        if self.phase == Phase::Sending
            && self.sending.as_ref().is_some_and(|it| it.0.id.as_deref() == Some(id))
        {
            self.finish(ToolState::Stopped);
            return vec![self.push(Item::Notice("Cancelled".into()))];
        }
        Vec::new()
    }

    /// A message starts the next turn as soon as this one ends.
    pub fn has_next(&self) -> bool {
        self.queued.iter().any(|it| !it.is_pushed) && !self.is_paused
    }

    /// The only message that can be pushed, so that none is read before an earlier one: the first that the turn doesn't
    /// have, nor gets right now, as those `pushing` do.
    pub fn top(&self, pushing: &HashSet<String>) -> Option<&Queued> {
        let is_pushing = |it: &Queued| it.id.as_ref().is_some_and(|id| pushing.contains(id));
        self.queued.iter().find(|it| !it.is_pushed && !is_pushing(it))
    }

    /// The only message that the user can begin to change, since Hermes puts it at the end. One that is still on its
    /// way to Hermes is behind the others.
    pub fn last(&self) -> Option<&Queued> {
        self.queued.back().filter(|it| !it.is_pushed)
    }

    /// Remembers which messages that were pushed are in the stored rows of the last turn, and shows only those there.
    fn read_stored(&mut self, rows: &[Value]) {
        self.stored.clear();
        for row in rows.iter().filter(|row| string(row, "role") == "user") {
            match string(row, "display_kind") {
                "steer" => self.stored.push(format!("\n{}\n", text_of(row))),
                "hidden" => {}
                _ => self.stored.clear(),
            }
        }
        // The entries are gone, so the rows alone say what the turn has read.
        for taken in std::mem::take(&mut self.taken).into_iter().rev() {
            self.queued.push_front(taken.message);
        }
        for message in std::mem::take(&mut self.queued) {
            if message.is_pushed && self.is_stored(&message) {
                self.taken.push(Taken { message, entry: None });
            } else {
                self.queued.push_back(message);
            }
        }
    }

    /// Whether the stored rows have a message that was pushed. Each place there is for one message only. Hermes stores
    /// those as one that it read at the same time.
    fn is_stored(&mut self, message: &Queued) -> bool {
        let words = format!("\n{}\n", message.text().trim());
        let Some(row) = self.stored.iter_mut().find(|it| it.contains(&words)) else { return false };
        *row = row.replacen(&words, "\n", 1);
        true
    }

    /// Hermes says nothing when it reads what was pushed. But it does so once its tools have ended, and before it
    /// writes again.
    fn take_due(&mut self, event: &Event) -> Vec<Change> {
        let is_running =
            |entry: &Entry| matches!(&entry.item, Item::Tool(tool) if tool.state == ToolState::Running);
        match event.kind.as_str() {
            "tool.complete" => {
                self.queued.iter_mut().filter(|it| it.is_pushed).for_each(|it| it.is_due = true);
                Vec::new()
            }
            "message.delta"
            | "message.interim"
            | "reasoning.delta"
            | "reasoning.available"
            | "tool.generating"
                if self.queued.iter().any(|it| it.is_due) && !self.entries.iter().any(is_running) =>
            {
                let (due, others) =
                    std::mem::take(&mut self.queued).into_iter().partition::<Vec<_>, _>(|it| it.is_due);
                self.queued = others.into();
                let change = self.take(&due);
                let entry = Some(self.next_key);
                self.taken.extend(due.into_iter().map(|message| Taken { message, entry }));
                change.into_iter().collect()
            }
            _ => Vec::new(),
        }
    }

    /// Shows messages that the turn read at the same time, where Hermes stores them: as one, after its last tool.
    fn take(&mut self, messages: &[Queued]) -> Option<Change> {
        if messages.is_empty() {
            return None;
        }
        // Without the message, the turn can't be tried again.
        self.is_question = false;
        let text = messages.iter().map(|it| it.text().trim()).collect::<Vec<_>>().join("\n");
        let is_before = |entry: &Entry| matches!(entry.item, Item::Tool(_) | Item::User(_) | Item::Said(_));
        let place = self.entries.iter().rposition(is_before).map_or(self.entries.len(), |index| index + 1);
        Some(self.insert(place, Item::User(text)))
    }

    /// Takes a message out of the chat that the turn didn't read after all, and returns it.
    fn give_back(&mut self, id: &str, changes: &mut Vec<Change>) -> Option<Queued> {
        let index = self.taken.iter().position(|it| it.message.id.as_deref() == Some(id))?;
        let Taken { mut message, entry } = self.taken.remove(index);
        (message.is_pushed, message.is_due) = (false, false);
        let place = entry.and_then(|key| self.entries.iter().position(|it| it.key == key));
        if let Some(place) = place {
            let others = self.taken.iter().filter(|it| it.entry == entry);
            let texts = others.map(|it| it.message.text().trim()).collect::<Vec<_>>();
            if texts.is_empty() {
                changes.push(self.remove(place));
            } else {
                self.entries[place].item = Item::User(texts.join("\n"));
                changes.push(Change::Updated(place));
            }
        }
        Some(message)
    }

    /// Takes over the gateway's queue, if `state` has it.
    fn follow_queue(&mut self, state: &Value, waits_for_start: bool) -> Vec<Change> {
        let mut changes = Vec::new();
        let Some(rows) = state["pending"].as_array() else { return changes };
        let rows = &*self.without_replaced(rows);
        self.has_queue = true;
        self.follow_edited(rows);
        self.is_paused = state["queue_held"].as_bool().unwrap_or(false);
        let before = self.lost.take();
        self.lost = rows.iter().find(|row| string(row, "status") == "unknown").map(Lost::parse);
        if let (Some(lost), Some(before)) = (&mut self.lost, before)
            && lost.id == before.id
            && !lost.is_held
        {
            lost.error = before.error;
        }
        let mut known = std::mem::take(&mut self.queued);
        for row in rows.iter().filter(|row| !is_pushed(row)) {
            known.extend(self.give_back(string(row, "admission_id"), &mut changes));
        }
        self.taken
            .retain(|it| rows.iter().any(|row| row["admission_id"].as_str() == it.message.id.as_deref()));
        // Hermes can answer several messages in one turn, whose start names only the first. The others are
        // among the stored rows.
        let has_started = |it: &Queued| {
            rows.iter()
                .any(|row| string(row, "input_id") == it.submission && string(row, "status") == "started")
        };
        self.is_stale |= known.iter().any(has_started);
        // Hermes can say that it took a message right before it starts the turn. Until then, the message waits here.
        let is_early = |row: &Value| {
            waits_for_start
                && string(row, "status") == "started"
                && !is_pushed(row)
                && known.iter().any(|it| it.submission == string(row, "input_id"))
        };
        let is_waiting = |row: &&Value| string(row, "status") == "queued" || is_pushed(row) || is_early(row);
        for row in rows.iter().filter(is_waiting) {
            // This can be from before the start of the turn that answers it.
            if self.phase == Phase::Working && self.has_asked(string(row, "input_id")) {
                continue;
            }
            let mut queued = Queued::parse(row);
            if self.taken.iter().any(|it| it.message.id == queued.id) {
                continue;
            }
            if let Some((sending, _)) =
                self.sending.as_mut().filter(|it| it.0.submission == queued.submission)
            {
                sending.id = queued.id;
                continue;
            }
            // What the user sent here also names its files.
            if let Some(own) = known.iter().find(|it| it.submission == queued.submission) {
                queued.item = own.item.clone();
                queued.is_due = own.is_due && queued.is_pushed;
            }
            if queued.is_pushed && self.is_stored(&queued) {
                self.taken.push(Taken { message: queued, entry: None });
                continue;
            }
            self.queued.push_back(queued);
        }
        let is_known = |it: &Queued| rows.iter().any(|row| string(row, "input_id") == it.submission);
        let (read, others) =
            known.into_iter().filter(|it| !is_known(it)).partition::<Vec<_>, _>(|it| it.is_pushed);
        self.queued.extend(others.into_iter().filter(|it| !it.is_listed));
        // The turn has ended and read them, and nobody could tell when.
        self.is_stale |= !read.is_empty();
        changes.extend(self.take(&read));
        changes
    }

    /// The user has seen that this turn is lost, so what waits can run.
    pub fn dismissed(&mut self, id: &str) {
        self.lost.take_if(|it| it.id == id);
    }

    /// The gateway didn't let the user dismiss this turn.
    pub fn dismiss_failed(&mut self, id: &str, error: String) {
        if let Some(lost) = self.lost.as_mut().filter(|it| it.id == id && !it.is_held) {
            lost.error = Some(error);
        }
    }

    /// Takes back a message that the gateway didn't accept.
    pub fn send_failed(&mut self, submission: &str, error: String) -> Vec<Change> {
        if let Some(index) = self.queued.iter().rposition(|it| it.submission == submission) {
            self.queued.remove(index);
        } else if self.phase == Phase::Sending {
            self.sending = None;
            self.phase = Phase::Idle;
            self.started_at = None;
        }
        vec![self.push(Item::Error(error))]
    }

    /// Follows a live event, and returns what it changed in the entries.
    pub fn apply(&mut self, event: &Event) -> Vec<Change> {
        let mut changes = self.follow(event);
        changes.extend(self.show_results());
        changes
    }

    fn follow(&mut self, event: &Event) -> Vec<Change> {
        let mut changes = self.take_due(event);
        changes.extend(self.follow_event(event));
        changes
    }

    fn follow_event(&mut self, event: &Event) -> Vec<Change> {
        let payload = &event.payload;
        if let Some(generation) = event.generation {
            self.generation = Some(generation);
        }
        match event.kind.as_str() {
            "message.start" => self.start(event.message.as_deref(), payload),
            "message.delta" => self.reply_delta(payload),
            "message.interim" => self.reply_part_ends(payload),
            // A message that never had a turn, such as a cancelled one. The current turn goes on.
            "message.complete" if event.generation.is_none() && payload["outcome"].is_string() => {
                self.cancelled(string(payload, "admission_id"))
            }
            "message.complete" => self.complete(payload),
            // Mostly funny words, which this app has no use for.
            "thinking.delta" => {
                match wait(string(payload, "text")) {
                    Some(text) => self.status = Some(Note::Waits(text)),
                    None => _ = self.status.take_if(|it| matches!(it, Note::Waits(_))),
                }
                Vec::new()
            }
            "reasoning.delta" => self.think(string(payload, "text"), false),
            "reasoning.available" => self.think(string(payload, "text"), true),
            "tool.generating" => {
                self.status = Some(Note::Prepares(string(payload, "name").to_owned()));
                Vec::new()
            }
            "tool.start" => {
                self.close_text();
                self.status = None;
                self.phase = Phase::Working;
                vec![self.push(Item::Tool(Tool::parse(payload, "tool_id", ToolState::Running)))]
            }
            "tool.progress" => {
                let message = string(payload, "message").to_owned();
                self.update_tool(string(payload, "tool_id"), |tool| {
                    if !message.is_empty() {
                        tool.summary = message;
                    }
                })
            }
            "tool.complete" => {
                let is_error = payload["is_error"].as_bool().unwrap_or(false);
                let state = if is_error { ToolState::Failed } else { ToolState::Done };
                let done = Tool::parse(payload, "tool_id", state);
                let id = done.id.clone();
                let changes = self.update_tool(&id, |tool| *tool = done.clone());
                if changes.is_empty() { vec![self.push(Item::Tool(done))] } else { changes }
            }
            "status.update" if !event.is_outcome() => {
                let text = string(payload, "text").trim();
                self.status = (!text.is_empty()).then(|| Note::Says(text.to_owned()));
                Vec::new()
            }
            "approval.request" | "clarify.request" => {
                self.ask(Prompt::parse(payload));
                Vec::new()
            }
            REQUEST => {
                self.ask(Prompt::parse_request(payload));
                Vec::new()
            }
            "request.cancel" => {
                let id = string(payload, "id");
                let is_open = self.prompts.iter().any(|it| it.id == id);
                self.settle(id);
                match is_open && string(payload, "reason") == "timeout" {
                    true => vec![self.push(Item::Notice("Hermes went on without your answer".into()))],
                    false => Vec::new(),
                }
            }
            "approval.settled" | "clarify.settled" => {
                self.settle(string(payload, "prompt_id"));
                Vec::new()
            }
            RESULT | "status.update" => {
                self.take_result(event, now());
                Vec::new()
            }
            "error" => {
                let failure = self.failure(payload, string(payload, "message").to_owned());
                self.finish(ToolState::Failed);
                vec![self.push(failure)]
            }
            "session.info" => {
                let mut changes = self.join_others(payload);
                changes.extend(self.follow_queue(payload, self.phase != Phase::Working));
                // The end of a turn whose last event was lost.
                if payload["running"] == Value::Bool(false) && self.phase == Phase::Working {
                    self.is_stale = true;
                    changes.extend(self.finish(ToolState::Done));
                }
                changes
            }
            _ => Vec::new(),
        }
    }

    /// A prompt can come twice.
    fn ask(&mut self, prompt: Option<Prompt>) {
        let Some(prompt) = prompt else { return };
        match self.prompts.iter_mut().find(|it| it.id == prompt.id) {
            Some(old) => *old = prompt,
            None => self.prompts.push(prompt),
        }
    }

    pub fn settle(&mut self, prompt: &str) {
        self.prompts.retain(|it| it.id != prompt);
    }

    /// Hermes doesn't wait for the answers about this computer any more. Says whether it did for any.
    pub fn forget_commands(&mut self) -> bool {
        self.prompts.extract_if(.., |it| it.is_command()).count() > 0
    }

    /// What Hermes does now, or nothing if it is idle. It names the tools only if the user wants to see them.
    pub fn activity(&self, names_tools: bool) -> Option<String> {
        if self.phase == Phase::Idle && (self.lost.is_none() || self.queued.is_empty()) {
            return None;
        }
        if !self.prompts.is_empty() {
            return Some("Waiting for your answer".into());
        }
        if let Some(lost) = &self.lost {
            return Some(if lost.is_held { "Waiting" } else { "Waiting for you" }.into());
        }
        let running: Vec<_> = self
            .entries
            .iter()
            .rev()
            .filter_map(|entry| match &entry.item {
                Item::Tool(tool) if tool.state == ToolState::Running => Some(tool),
                _ => None,
            })
            .collect();
        Some(match (running.as_slice(), &self.status) {
            ([_, ..], _) | (_, Some(Note::Prepares(_))) if !names_tools => "Working".into(),
            ([tool], _) => format!("Running {}", tool.name),
            ([_, _, ..], _) => format!("Running {} tools", running.len()),
            (_, Some(Note::Prepares(name))) => format!("Preparing {name}"),
            (_, Some(Note::Says(text) | Note::Waits(text))) => text.clone(),
            _ if self.phase == Phase::Sending => "Sending".into(),
            _ if self.segment.as_ref().is_some_and(|it| it.entry.is_some()) => "Writing".into(),
            _ => "Thinking".into(),
        })
    }

    /// Whether the user sees the message that an app sent under this name: in the queue, or as the last one.
    pub fn has(&self, submission: &str) -> bool {
        self.queued.iter().any(|it| it.submission == submission) || self.has_asked(submission)
    }

    /// Whether the last message is the one that an app sent under this name.
    fn has_asked(&self, submission: &str) -> bool {
        let asked = self.asked.as_ref().filter(|it| it.0 == submission);
        asked.is_some_and(|(_, key)| self.entries.iter().any(|entry| entry.key == *key))
    }

    /// A turn starts, which answers the message that the gateway calls `id`. If that is one of Hermes itself,
    /// `payload` can say in a few words what it is about. If a person wrote it, it can have the message.
    fn start(&mut self, id: Option<&str>, payload: &Value) -> Vec<Change> {
        let mut changes = Vec::new();
        let card = string(payload, "display_text");
        let live = live_message(payload);
        // What the app that sent it calls it. An older gateway doesn't say that.
        let submission =
            live.as_ref().map(|_| string(payload, "user_submission_id")).filter(|it| !it.is_empty());
        self.edited_starts(id, submission);
        if let Some(message) = id.and_then(|id| self.give_back(id, &mut changes)) {
            self.queued.push_front(message);
        }
        self.taken.clear();
        self.stored.clear();
        // What the user sent has no card. If the gateway told its queue, it also told its name for a message.
        let is_user = card.is_empty();
        let is_named = |own: &Queued| match (own.id.as_deref(), id, submission) {
            (_, _, Some(submission)) if own.submission == submission => true,
            (Some(own), Some(id), _) => own == id,
            (_, _, Some(_)) => false,
            (None, Some(_), _) => is_user && !self.has_queue,
            (_, None, _) => is_user,
        };
        let sending = self.sending.as_ref().filter(|_| self.phase == Phase::Sending);
        let is_sending = sending.is_some_and(|it| is_named(&it.0));
        // It may have started before the gateway told what it calls it.
        let named =
            |has_id: bool| self.queued.iter().position(|it| it.id.is_some() == has_id && is_named(it));
        let index = match id {
            Some(_) => named(true).or_else(|| named(false)),
            None => self.queued.iter().position(is_named),
        };
        let queued = index.filter(|_| !is_sending).and_then(|index| self.queued.remove(index));
        let was_sending = self.phase == Phase::Sending;
        self.turn = id.map(str::to_owned);
        self.phase = Phase::Working;
        self.segment = None;
        self.thinking = None;
        self.status = None;
        self.is_question = true;
        self.has_news = false;
        self.begun = None;
        self.misses_question = false;
        if is_sending {
            let last = self.sending.take().map(|(_, key)| key);
            self.asked = submission.map(str::to_owned).zip(last);
            self.begun = Some(Begun::new(last, true));
            return changes;
        }
        if was_sending {
            changes.extend(self.hold());
        }
        self.sending = None;
        self.started_at = Some(now());
        let is_there = submission.is_some_and(|it| self.has_asked(it));
        self.is_question = !is_there && queued.as_ref().is_some_and(|it| matches!(it.item, Item::User(_)));
        // Without its name, it could be one that this app has just sent.
        let is_foreign = submission.is_some() || self.queued.iter().all(|it| it.id.is_some());
        let items = match queued {
            _ if is_there => {
                self.is_stale = true;
                Vec::new()
            }
            Some(Queued { item: item @ (Item::Notice(_) | Item::News { .. }), .. }) => {
                // The stored rows say how Hermes shows it.
                self.is_stale = true;
                vec![if is_user { item } else { notice(card) }]
            }
            // The queue has only the words of what another app sent.
            Some(Queued { item: Item::User(text), raw, is_listed: true, .. })
                if live.is_some() && text == raw =>
            {
                vec![Item::User(with_files(&text, payload))]
            }
            Some(queued) => vec![queued.item],
            None => {
                // The turn came from somewhere else, and only the stored rows say all about its message.
                self.is_stale = true;
                let live = live.filter(|_| is_foreign).unwrap_or_default();
                self.misses_question = is_user && live.is_empty();
                if is_user { live } else { vec![notice(card)] }
            }
        };
        let is_shown = is_there || !items.is_empty();
        changes.extend(items.into_iter().map(|item| self.push(item)).collect::<Vec<_>>());
        let last = self.entries.last().map(|entry| entry.key);
        if !is_there && is_shown {
            self.asked = submission.map(str::to_owned).zip(last);
        }
        self.begun = is_user.then(|| Begun::new(last, is_shown));
        changes
    }

    fn reply_delta(&mut self, payload: &Value) -> Vec<Change> {
        let text = string(payload, "text");
        if text.is_empty() {
            return Vec::new();
        }
        self.phase = Phase::Working;
        self.status = None;
        self.thinking = None;
        let id = segment_id(payload);
        if self.segment.as_ref().is_none_or(|segment| segment.id != id) {
            self.segment = Some(Segment { id, received: 0, entry: None, is_split: false });
        }
        let Some(segment) = &mut self.segment else { return Vec::new() };
        let start = payload["offset"].as_u64().unwrap_or(segment.received);
        if start > segment.received {
            self.is_stale = true;
        }
        let fresh = skip_utf16(text, segment.received.saturating_sub(start));
        segment.received = segment.received.max(start + text.encode_utf16().count() as u64);
        if fresh.is_empty() {
            return Vec::new();
        }
        if let Some(index) = segment.entry
            && let Item::Assistant(reply) = &mut self.entries[index].item
        {
            reply.push_str(fresh);
            return vec![Change::Updated(index)];
        }
        let index = self.entries.len();
        segment.entry = Some(index);
        let item = Item::Assistant(fresh.to_owned());
        vec![self.push(item)]
    }

    /// A part of the reply is complete, and tool calls or another part follow.
    fn reply_part_ends(&mut self, payload: &Value) -> Vec<Change> {
        let text = string(payload, "text");
        let changes = self.settle_reply(segment_id(payload), text);
        self.segment = None;
        self.thinking = None;
        changes
    }

    /// Makes the shown part of a reply equal to its final text.
    fn settle_reply(&mut self, id: (String, u64), text: &str) -> Vec<Change> {
        if text.trim().is_empty() {
            return Vec::new();
        }
        let segment = self.segment.as_ref().filter(|segment| id.0.is_empty() || segment.id == id);
        match segment {
            Some(Segment { entry: Some(index), is_split: false, .. }) => {
                let index = *index;
                self.entries[index].item = Item::Assistant(text.to_owned());
                vec![Change::Updated(index)]
            }
            Some(segment) if segment.received > 0 => Vec::new(),
            _ if self.last_reply().is_some_and(|reply| reply.trim() == text.trim()) => Vec::new(),
            _ => vec![self.push(Item::Assistant(text.to_owned()))],
        }
    }

    fn complete(&mut self, payload: &Value) -> Vec<Change> {
        let text = string(payload, "text").to_owned();
        let mut changes = Vec::new();
        let status = string(payload, "status");
        if status != "error" && !payload["response_previewed"].as_bool().unwrap_or(false) {
            changes = self.settle_reply(Default::default(), &text);
        }
        let interrupted = status == "interrupted";
        let failure = (status == "error").then(|| {
            let text = if text.trim().is_empty() { "The turn failed.".into() } else { text };
            self.failure(payload, text)
        });
        changes.extend(self.finish(if interrupted { ToolState::Stopped } else { ToolState::Done }));
        changes.extend(failure.map(|failure| self.push(failure)));
        if interrupted {
            changes.push(self.push(Item::Notice("Stopped".into())));
        }
        let warning = string(payload, "warning");
        if !warning.is_empty() {
            changes.push(self.push(notice(warning)));
        }
        changes
    }

    /// Why the current turn failed, from the event that ends it.
    fn failure(&self, payload: &Value, text: String) -> Item {
        let Some(failure) = Failure::parse(payload, text.clone(), now()) else {
            return Item::Error(text);
        };
        // What the turn read on its way is no start.
        let is_taken = |entry: &Entry| self.taken.iter().any(|it| it.entry == Some(entry.key));
        let mut since = self
            .entries
            .iter()
            .rev()
            .take_while(|entry| is_taken(entry) || !matches!(entry.item, Item::User(_) | Item::Said(_)));
        let mut parts = since.clone().filter(|entry| !self.is_result(entry));
        let stored = &payload["persisted_turn"];
        let turn = Turn {
            row: stored["user_row_id"].as_i64(),
            rows: list(&stored["row_ids"]).filter_map(Value::as_i64).collect(),
            // Without a start, it is the message that was just sent.
            is_question: match self.phase {
                Phase::Sending => self.sending.is_some(),
                // Hermes would forget with it what was pushed.
                _ => self.is_question && !self.queued.iter().any(|it| it.is_pushed),
            },
            has_written: parts.next().is_some_and(|entry| matches!(entry.item, Item::Assistant(_))),
            has_worked: since.any(|entry| matches!(entry.item, Item::Tool(_))),
            has_news: self.has_news && self.phase == Phase::Working,
            is_unsure: false,
        };
        Item::Failure(Box::new(failure.of(turn)))
    }

    /// Ends the turn, and gives `state` to the tools that never reported their end.
    fn finish(&mut self, state: ToolState) -> Vec<Change> {
        self.phase = Phase::Idle;
        self.started_at = None;
        // The turn may have answered more than this app knows.
        let is_told = self.begun.take().is_none_or(|begun| begun.is_told);
        self.is_stale |= self.has_queue && !is_told;
        // What Hermes does in the background can still wait for this computer. It says so when it gives up.
        self.prompts.retain(Prompt::is_command);
        self.segment = None;
        self.thinking = None;
        self.status = None;
        let mut changes = Vec::new();
        for (index, entry) in self.entries.iter_mut().enumerate() {
            if let Item::Tool(tool) = &mut entry.item
                && tool.state == ToolState::Running
            {
                tool.state = state;
                changes.push(Change::Updated(index));
            }
        }
        changes
    }

    fn think(&mut self, text: &str, is_whole: bool) -> Vec<Change> {
        if text.is_empty() {
            return Vec::new();
        }
        self.phase = Phase::Working;
        self.status = None;
        if let Some(index) = self.thinking
            && let Item::Thinking(thought) = &mut self.entries[index].item
        {
            if is_whole {
                *thought = text.to_owned();
            } else {
                thought.push_str(text);
            }
            return vec![Change::Updated(index)];
        }
        self.close_text();
        self.thinking = Some(self.entries.len());
        vec![self.push(Item::Thinking(text.to_owned()))]
    }

    /// What comes next is shown below the current text, and not in it.
    fn close_text(&mut self) {
        self.thinking = None;
        if let Some(segment) = &mut self.segment
            && segment.entry.take().is_some()
        {
            segment.is_split = true;
        }
    }

    fn update_tool(&mut self, id: &str, update: impl FnOnce(&mut Tool)) -> Vec<Change> {
        for (index, entry) in self.entries.iter_mut().enumerate().rev() {
            if let Item::Tool(tool) = &mut entry.item
                && tool.id == id
            {
                update(tool);
                return vec![Change::Updated(index)];
            }
        }
        Vec::new()
    }

    /// The last text of Hermes in the chat. The results of tasks in the background are none.
    fn last_reply(&self) -> Option<&String> {
        self.entries.iter().rev().find_map(|entry| match &entry.item {
            Item::Assistant(text) if !self.is_result(entry) => Some(text),
            _ => None,
        })
    }

    /// Whether it is what a task in the background had to say.
    fn is_result(&self, entry: &Entry) -> bool {
        self.results.iter().any(|it| it.shown == Some(entry.key))
    }

    fn push(&mut self, item: Item) -> Change {
        let entry = self.entry(item);
        self.entries.push(entry);
        Change::Added
    }

    fn entry(&mut self, item: Item) -> Entry {
        self.next_key += 1;
        Entry { key: self.next_key, item }
    }
}

impl Tool {
    fn parse(value: &Value, id: &str, state: ToolState) -> Self {
        let label = &value["labels"][0];
        let name = [string(label, "text"), string(value, "name"), "tool"];
        let mut detail = String::new();
        for (key, value) in value["args"].as_object().into_iter().flatten() {
            detail.push_str(&format!("{key}: {}\n", plain(value)));
        }
        let result = [&value["result_text"], &value["result"], &value["content"]]
            .into_iter()
            .map(readable_result)
            .find(|text| !text.is_empty());
        if let Some(result) = result {
            detail.push_str(&format!("\n{result}"));
        }
        if detail.len() > MAX_DETAIL {
            detail.truncate(detail.floor_char_boundary(MAX_DETAIL));
            detail.push('…');
        }
        Self {
            id: string(value, id).to_owned(),
            name: name.into_iter().find(|text| !text.is_empty()).unwrap_or_default().to_owned(),
            summary: one_line(string(value, "context")),
            detail: detail.trim().to_owned(),
            state,
        }
    }
}

/// Whether a message of the queue was handed to the running turn. It goes back if the turn doesn't read it.
fn is_pushed(row: &Value) -> bool {
    row["steering"] == true
}

/// The time of the last message of the user among stored rows.
pub fn last_user_message(rows: &[Value]) -> Option<f64> {
    rows.iter().rev().find(|row| string(row, "role") == "user")?["timestamp"].as_f64()
}

/// The last message of the user among stored rows, with the gateway's number for it.
pub fn last_question(rows: &[Value]) -> Option<(i64, String)> {
    rows.iter().rev().find_map(|row| Some((row["row_id"].as_i64()?, questions(row).into_iter().next()?)))
}

/// The messages of the user in a stored row. Hermes can have joined several.
pub fn questions(row: &Value) -> Vec<String> {
    let words = |item| match item {
        Item::User(text) | Item::Said(text) => Some(text),
        _ => None,
    };
    items_of(row).into_iter().filter_map(words).collect()
}

/// Whether Hermes has put news into this message of the user, or may have, which it would forget with the message.
pub fn has_news(row: &Value) -> bool {
    let is_plain = matches!(string(row, "display_kind"), "" | "content_refused");
    let is_message = string(row, "role") == "user" && string(row, "row_kind") != "compaction";
    is_plain && is_message && joined::is_joined(row, &text_of(row))
}

/// Whether `rows`, which begin with a message of the user, have only the turn that answers it and failed, so
/// that nothing else is lost if Hermes forgets them. `known` are the rows of that turn, as far as Hermes said.
pub fn has_only_failed(rows: &[Value], known: &[i64]) -> bool {
    let mut reader = Reader { known: known.iter().copied().collect(), ..Reader::default() };
    rows.iter().for_each(|row| _ = reader.read(row));
    match &reader.marker {
        Some((_, turn)) => turn.is_question && !turn.is_unsure && !reader.has_more,
        None => reader.failed_turn().is_question && !reader.failed_turn().is_unsure,
    }
}

/// The number of the last of these rows.
pub fn last_row(rows: &[Value]) -> Option<i64> {
    rows.iter().rev().find_map(|row| row["row_id"].as_i64())
}

/// What a client called the message in this row when it sent it.
pub fn is_submission(row: &Value, id: &str) -> bool {
    let known = &row["display_metadata"];
    known["submission_id"] == id || list(&known["submission_ids"]).any(|it| it == id)
}

/// Reads stored rows in their order, to know which message a failed turn answers. Hermes doesn't list the
/// messages that it writes to itself, only what it did and said then. So what comes after a message isn't
/// always its answer.
#[derive(Default)]
struct Reader {
    turn: Turn,
    /// The rows that surely belong to the turn that failed.
    known: HashSet<i64>,
    /// The entry that the next row makes.
    place: usize,
    /// The entry that says that the turn failed, and what is known of the turn there. Only the first one after
    /// a message is about it.
    marker: Option<(usize, Turn)>,
    /// That entry is one of the known rows.
    is_known_marker: bool,
    /// Something came after it.
    has_more: bool,
    /// The last text of Hermes, unless it is surely a part of the turn: its row, and how many tools ran since.
    text: Option<(Option<i64>, usize)>,
    /// The last row is text of Hermes.
    has_text: bool,
    /// The message has its answer.
    is_answered: bool,
    /// Nobody can tell whether it has.
    is_unsure: bool,
}

impl Reader {
    fn read(&mut self, row: &Value) -> Vec<Item> {
        let (role, kind) = (string(row, "role"), string(row, "display_kind"));
        if kind == "failed_turn" {
            self.settle_text(row["row_id"].as_i64());
            let mut turn = self.failed_turn();
            if self.marker.is_none() {
                self.is_known_marker = self.knows(row);
                self.marker = Some((self.place, turn.clone()));
            } else {
                (turn.is_question, self.has_more) = (false, true);
            }
            self.has_text = false;
            return vec![failed(row, turn)];
        }
        let items = items_of(row);
        match role {
            _ if string(row, "row_kind") == "compaction" => {}
            // It isn't part of the message, and would be gone if that is sent again.
            "user" if kind == "steer" => self.turn.is_question = false,
            "user" => {
                let is_question = matches!(items[..], [Item::User(_)]);
                let has_news = has_news(row);
                let turn = Turn { row: row["row_id"].as_i64(), is_question, has_news, ..Turn::default() };
                *self = Self { turn, known: std::mem::take(&mut self.known), ..Self::default() };
            }
            "tool" => {
                (self.turn.has_worked, self.has_text) = (true, false);
                self.has_more |= self.marker.is_some();
                self.text.iter_mut().for_each(|(_, tools)| *tools += 1);
            }
            _ => {
                self.settle_text(row["row_id"].as_i64());
                self.has_more |= self.marker.is_some();
                self.has_text = matches!(items.last(), Some(Item::Assistant(_)));
                if self.has_text && !self.knows(row) {
                    self.text = Some((row["row_id"].as_i64(), 0));
                }
            }
        }
        items
    }

    fn knows(&self, row: &Value) -> bool {
        row["row_id"].as_i64().is_some_and(|row| self.known.contains(&row))
    }

    /// Finds out whether the last text was a whole answer, now that the row `next` comes after it.
    fn settle_text(&mut self, next: Option<i64>) {
        let Some((row, tools)) = self.text.take() else { return };
        if tools == 0 {
            // Nothing of the same turn comes after its answer.
            self.is_answered = true;
            return;
        }
        // The text can be what Hermes said before it used the tools. But if a turn began after it that isn't
        // listed, two rows are missing: the message that began it, and the call of its first tool.
        let missing = next.zip(row).map(|(next, row)| next - row - 1 - tools as i64);
        self.is_unsure |= missing.is_none_or(|it| !(0..2).contains(&it));
    }

    /// The turn, if it failed here.
    fn failed_turn(&self) -> Turn {
        // Without anything after it, the text is an answer as far as one can tell.
        let is_answered = self.is_answered || self.text.is_some();
        Turn {
            is_question: self.turn.is_question && !is_answered,
            has_news: self.turn.has_news && !is_answered,
            has_written: self.has_text,
            is_unsure: self.is_unsure,
            ..self.turn.clone()
        }
    }
}

/// What Hermes stored in the place of an answer.
fn failed(row: &Value, turn: Turn) -> Item {
    let (known, words) = (&row["display_metadata"], string(row, "text").trim());
    let error = string(known, "error").trim();
    let text = [error, words].into_iter().filter(|it| !it.is_empty()).collect::<Vec<_>>().join("\n\n");
    match Failure::parse(known, text.clone(), row["timestamp"].as_f64().unwrap_or(0.)) {
        Some(failure) => Item::Failure(Box::new(failure.of(turn))),
        None if !error.is_empty() => Item::Error(text),
        // An older Hermes doesn't store why.
        None => notice(words),
    }
}

/// What Hermes says when it waits for the provider or tries again by itself, which starts with one of these signs.
fn wait(text: &str) -> Option<String> {
    let text = one_line(text.trim().strip_prefix(['⏳', '⚠', '↻', '⚙'])?);
    let text = text.trim_start_matches('\u{fe0f}').trim();
    let first = text.chars().next()?;
    Some(first.to_uppercase().chain(text.chars().skip(1)).collect())
}

/// Whether Hermes would read files for a message, which it only does at the start of a turn.
fn has_files(text: &str) -> bool {
    !refs::split_message(text).0.is_empty() || refs::names_files(text)
}

/// The message that a turn answers, if the start of the turn has it. It is what its stored row will show. But nobody
/// knows that row yet, so it can't be sent again.
fn live_message(start: &Value) -> Option<Vec<Item>> {
    let is_late = ["user_prompt_deferred", "user_prompt_batch"].iter().any(|key| start[key] == true);
    if is_late || !string(start, "display_text").is_empty() {
        return None;
    }
    let known = json!({"submission_id": start["user_submission_id"]});
    let row = json!({"role": "user", "text": with_files(string(start, "user_text"), start), "display_metadata": known});
    Some(items_of(&row).into_iter().map(said).collect()).filter(|items: &Vec<_>| !items.is_empty())
}

/// The words of a message and its files, in the order of the stored rows. `start` names the files, which can be in the
/// words already.
fn with_files(words: &str, start: &Value) -> String {
    let known = refs::split_message(words).0;
    let is_new = |file: &&str| refs::split_message(file).0.iter().any(|path| !known.contains(path));
    let files = list(&start["user_attachment_refs"]).filter_map(Value::as_str).filter(is_new);
    let files = files.collect::<Vec<_>>().join("\n");
    [words, &files].into_iter().filter(|it| !it.is_empty()).collect::<Vec<_>>().join("\n\n")
}

fn text_of(row: &Value) -> String {
    let text = match &row["text"] {
        Value::Null => plain(&row["content"]),
        text => plain(text),
    };
    match string(row, "role") {
        "user" => refs::authored(text.trim()).trim().to_owned(),
        _ => text.trim().to_owned(),
    }
}

/// The entries of one stored row.
fn items_of(row: &Value) -> Vec<Item> {
    let text = text_of(row);
    if string(row, "row_kind") == "compaction" {
        return vec![Item::Notice("Earlier messages were summarized".into())];
    }
    match string(row, "display_kind") {
        "" => {}
        "hidden" => return Vec::new(),
        // What the user added while Hermes worked.
        "steer" if !text.is_empty() => return vec![Item::User(text)],
        "skill_invocation" if !text.is_empty() => return vec![Item::Said(text)],
        // A person wrote it somewhere else, such as in the chat of another agent. Only Hermes 1.1.0 says so.
        "internal_notification" if !text.is_empty() && row["display_metadata"]["presentation"] == "user" => {
            return vec![Item::Said(text)];
        }
        "content_refused" if !text.is_empty() => {
            let reason = string(&row["display_metadata"]["content_refused"], "notice");
            let reason = if reason.is_empty() { "The model refused this message" } else { reason };
            let mut items = words_of(row, text).into_iter().map(said).collect::<Vec<_>>();
            items.push(notice(reason));
            return items;
        }
        _ => {
            let shown = string(&row["display_metadata"], "display_text");
            return vec![if shown.is_empty() { notice(&brief(&text)) } else { notice(shown) }];
        }
    }
    let mut items = Vec::new();
    match string(row, "role") {
        "tool" => {
            let state = if has_failed(&row["content"]) { ToolState::Failed } else { ToolState::Done };
            items.push(Item::Tool(Tool::parse(row, "tool_call_id", state)));
        }
        "assistant" => {
            let reasoning = string(row, "reasoning").trim();
            if !reasoning.is_empty() {
                items.push(Item::Thinking(reasoning.to_owned()));
            }
            if !text.is_empty() {
                items.push(Item::Assistant(text));
            }
        }
        _ if text.is_empty() => {}
        "user" => items.extend(words_of(row, text)),
        _ => items.push(notice(&text)),
    }
    items
}

/// What a stored message of the user has. If Hermes has joined it, each part is on its own. If nobody can tell the
/// parts apart, all of it is shown, but it isn't only what the user wrote.
fn words_of(row: &Value, text: String) -> Vec<Item> {
    let Some(parts) = joined::split(row, &text) else {
        return vec![if joined::is_joined(row, &text) { Item::Said(text) } else { Item::User(text) }];
    };
    let item = |part| match part {
        Part::User(words) => (!words.is_empty()).then_some(Item::Said(words)),
        Part::Hermes(text) => Some(news(&text)),
    };
    parts.into_iter().filter_map(item).collect()
}

/// A message of the user that can't be sent again as it is.
fn said(item: Item) -> Item {
    match item {
        Item::User(text) => Item::Said(text),
        other => other,
    }
}

/// One line of a sensible length, whatever Hermes sends.
fn notice(text: &str) -> Item {
    Item::Notice(limited(text))
}

/// What Hermes wrote for its model, as a line about it.
fn news(text: &str) -> Item {
    Item::News { line: limited(&brief(text)), whole: limited(text) }
}

fn limited(text: &str) -> String {
    let mut line = one_line(text);
    if let Some((end, _)) = line.char_indices().nth(MAX_NOTICE) {
        line.truncate(end);
        line.push('…');
    }
    line
}

/// What a message is about that Hermes wrote for its model, which can have the whole output of a command. It
/// is only for where Hermes doesn't say it itself. What isn't known here stays as it is.
fn brief(text: &str) -> Cow<'_, str> {
    let start = text.trim_start().lines().next().unwrap_or_default().to_lowercase();
    // Hermes puts its own messages in brackets.
    if !start.starts_with('[') {
        return text.into();
    }
    let has = |words: &str| start.contains(words);
    // It is on one of the first lines, before the output.
    let command = text.trim_start().lines().take(3).find_map(|line| line.strip_prefix("Command: "));
    let of_command = |what: &str| match command {
        Some(command) => format!("{what}: {command}").into(),
        None => what.to_owned().into(),
    };
    let count = || start.split_whitespace().find_map(|word| word.parse::<usize>().ok());
    match () {
        _ if has("background processes") || has("background process results") => count()
            .map_or("Background commands finished".into(), |count| {
                format!("{count} background commands finished").into()
            }),
        _ if has("background process") && has("exit code") => of_command("Background command finished"),
        _ if has("background process") => of_command("News from a background command"),
        _ if has("subagent delegations") => count()
            .map_or("News from subagents".into(), |count| format!("News from {count} subagents").into()),
        _ if has("delegation") => "News from a subagent".into(),
        _ if has("[schedule]") => "News about routines".into(),
        _ => text.into(),
    }
}

fn segment_id(payload: &Value) -> (String, u64) {
    (string(payload, "turn_id").to_owned(), payload["segment"].as_u64().unwrap_or(0))
}

/// The text after its first `count` UTF-16 units.
fn skip_utf16(text: &str, count: u64) -> &str {
    let mut passed = 0;
    for (index, char) in text.char_indices() {
        if passed >= count {
            return &text[index..];
        }
        passed += char.len_utf16() as u64;
    }
    ""
}

fn string<'a>(value: &'a Value, key: &str) -> &'a str {
    value[key].as_str().unwrap_or_default()
}

fn list(value: &Value) -> impl Iterator<Item = &Value> {
    value.as_array().into_iter().flatten()
}

fn plain(value: &Value) -> String {
    match value {
        Value::Null => String::new(),
        Value::String(text) => text.clone(),
        other => other.to_string(),
    }
}

/// Tools return an object, mostly as JSON text.
fn result_object(result: &Value) -> Option<Value> {
    match result {
        Value::Object(_) => Some(result.clone()),
        Value::String(text) => serde_json::from_str(text).ok().filter(Value::is_object),
        _ => None,
    }
}

/// Stored tool calls don't say whether they failed, but their results do. Live ones come with Hermes'
/// own verdict, which this follows for the common cases.
fn has_failed(result: &Value) -> bool {
    let Some(result) = result_object(result) else { return false };
    match result["exit_code"].as_i64() {
        Some(code) => code != 0,
        None => result["success"] == Value::Bool(false) || !plain(&result["error"]).is_empty(),
    }
}

/// A command's output as it was printed, and any other object with one value on each line.
fn readable_result(result: &Value) -> String {
    let Some(object) = result_object(result) else { return plain(result) };
    let mut text = string(&object, "output").trim_end().to_owned();
    for (key, value) in object.as_object().into_iter().flatten() {
        let is_noise = value.is_null() || (key == "output" && value.is_string());
        if !is_noise && !(key == "exit_code" && *value == 0) {
            text.push_str(&format!("\n{key}: {}", plain(value)));
        }
    }
    text.trim().to_owned()
}

pub fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn event(kind: &str, payload: Value) -> Event {
        Event { kind: kind.into(), generation: Some(7), payload, ..Default::default() }
    }

    fn delta(segment: u64, offset: u64, text: &str) -> Event {
        event("message.delta", json!({"turn_id": "t", "segment": segment, "offset": offset, "text": text}))
    }

    fn items(transcript: &Transcript) -> Vec<Item> {
        transcript.entries().iter().map(|entry| entry.item.clone()).collect()
    }

    fn assistant(text: &str) -> Item {
        Item::Assistant(text.into())
    }

    /// A turn with a thought, a tool call between two parts of the reply, and its end.
    #[test]
    fn follows_a_turn() {
        let mut chat = Transcript::default();
        assert_eq!(chat.activity(true), None);
        chat.send("hi", "hi".into(), 1.);
        assert_eq!(chat.activity(true).unwrap(), "Sending");
        chat.apply(&event("message.start", json!({"turn_id": "t"})));
        assert_eq!(chat.activity(true).unwrap(), "Thinking");
        chat.apply(&event("reasoning.delta", json!({"text": "Let me "})));
        chat.apply(&event("reasoning.delta", json!({"text": "look."})));
        assert_eq!(chat.apply(&delta(0, 0, "I'll ")), [Change::Added]);
        assert_eq!(chat.apply(&delta(0, 5, "check.")), [Change::Updated(2)]);
        assert_eq!(chat.activity(true).unwrap(), "Writing");
        chat.apply(&event("message.interim", json!({"turn_id": "t", "segment": 0, "text": "I'll check."})));
        chat.apply(&event("tool.start", json!({"tool_id": "a", "name": "terminal", "context": "ls"})));
        assert_eq!(chat.activity(true).unwrap(), "Running terminal");
        assert_eq!(chat.activity(false).unwrap(), "Working");
        chat.apply(&event("tool.start", json!({"tool_id": "b", "name": "patch"})));
        assert_eq!(chat.activity(true).unwrap(), "Running 2 tools");
        let done = json!({"tool_id": "a", "name": "terminal", "context": "ls", "args": {"command": "ls"}, "result": "x"});
        assert_eq!(chat.apply(&event("tool.complete", done)), [Change::Updated(3)]);
        chat.apply(&event("tool.complete", json!({"tool_id": "b", "name": "patch", "is_error": true})));
        chat.apply(&delta(1, 0, "Don"));
        chat.apply(&event("message.complete", json!({"text": "Done.", "status": "complete"})));
        assert_eq!(chat.activity(true), None);
        assert_eq!(chat.generation, Some(7));
        assert!(!chat.is_stale);
        let shown = items(&chat);
        assert_eq!(
            shown[..3],
            [Item::User("hi".into()), Item::Thinking("Let me look.".into()), assistant("I'll check.")]
        );
        let Item::Tool(tool) = &shown[3] else { panic!() };
        assert_eq!((tool.state, tool.detail.as_str()), (ToolState::Done, "command: ls\n\nx"));
        assert!(matches!(&shown[4], Item::Tool(tool) if tool.state == ToolState::Failed));
        assert_eq!(shown[5..], [assistant("Done.")]);
    }

    #[test]
    fn drops_chunks_that_come_twice() {
        let mut chat = Transcript::default();
        chat.send("hi", "hi".into(), 1.);
        chat.apply(&event("message.start", json!({})));
        chat.apply(&delta(0, 0, "🌴 a"));
        // The palm is two units, so this repeats all of it and adds one letter.
        chat.apply(&delta(0, 0, "🌴 ab"));
        assert_eq!(chat.apply(&delta(0, 2, " a")), []);
        chat.apply(&delta(0, 5, "c"));
        assert_eq!(items(&chat)[1], assistant("🌴 abc"));
        assert!(!chat.is_stale);
        chat.apply(&delta(0, 60, "z"));
        assert!(chat.is_stale);
    }

    #[test]
    fn text_goes_on_below_a_tool_call() {
        let mut chat = Transcript::default();
        chat.send("hi", "hi".into(), 1.);
        chat.apply(&event("message.start", json!({})));
        chat.apply(&delta(0, 0, "one "));
        chat.apply(&event("tool.start", json!({"tool_id": "a", "name": "x"})));
        chat.apply(&delta(0, 4, "two"));
        chat.apply(&event("message.complete", json!({"text": "one two", "status": "interrupted"})));
        let shown = items(&chat);
        assert_eq!((&shown[1], &shown[3]), (&assistant("one "), &assistant("two")));
        assert!(matches!(&shown[2], Item::Tool(tool) if tool.state == ToolState::Stopped));
        assert_eq!(shown[4..], [Item::Notice("Stopped".into())]);
    }

    #[test]
    fn a_reply_without_chunks_is_shown_once() {
        let mut chat = Transcript::default();
        chat.send("hi", "hi".into(), 1.);
        chat.apply(&event("message.start", json!({})));
        chat.apply(&event("message.interim", json!({"turn_id": "t", "segment": 0, "text": "Hello"})));
        chat.apply(&event("message.complete", json!({"text": "Hello", "status": "complete"})));
        assert_eq!(items(&chat), [Item::User("hi".into()), assistant("Hello")]);
    }

    #[test]
    fn queued_messages_come_after_the_turn() {
        let mut chat = Transcript::default();
        chat.send("one", "one".into(), 1.);
        chat.apply(&event("message.start", json!({})));
        assert_eq!(chat.send("two", "two".into(), 2.), []);
        chat.apply(&event("message.complete", json!({"text": "1", "status": "complete"})));
        assert_eq!(items(&chat).len(), 2);
        chat.apply(&event("message.start", json!({})));
        assert_eq!(items(&chat)[2], Item::User("two".into()));
        assert!(chat.queued.is_empty() && !chat.is_stale);
        chat.apply(&event("message.complete", json!({"text": "2", "status": "complete"})));
        // Nobody here sent this one.
        chat.apply(&event("message.start", json!({})));
        assert!(chat.is_stale);
    }

    /// A message in the gateway's queue.
    fn waiting(name: &str, status: &str) -> Value {
        json!({"admission_id": format!("id-{name}"), "input_id": name, "status": status, "text": name})
    }

    fn queue(chat: &Transcript) -> Vec<(&str, Option<&str>)> {
        chat.queued.iter().map(|it| (it.text(), it.id.as_deref())).collect()
    }

    fn working() -> Transcript {
        let mut chat = Transcript::default();
        chat.send("one", "one".into(), 1.);
        chat.apply(&event("message.start", json!({})));
        chat
    }

    #[test]
    fn a_message_without_a_receipt_is_found_once_hermes_shows_it() {
        let lost = || {
            let mut chat = working();
            chat.send("two", "two".into(), 2.);
            assert!(chat.has("two") && !chat.has("three"));
            chat.send_failed("two", "The connection is lost.".into());
            assert!(!chat.has("two"));
            chat
        };
        let mut chat = lost();
        chat.apply(&event("session.info", json!({"running": true, "pending": [waiting("two", "queued")]})));
        assert!(chat.has("two"), "it waits");
        let mut chat = lost();
        let start = json!({"user_submission_id": "two", "user_text": "two"});
        chat.apply(&Event { message: Some("id-two".into()), ..event("message.start", start) });
        assert!(chat.has("two"), "its turn runs");
        let row =
            |id: &str| json!({"role": "user", "text": "two", "display_metadata": {"submission_id": id}});
        // Another app sent the same words.
        for (id, is_it) in [("two", true), ("other", false)] {
            let mut chat = lost();
            chat.replace(&[row(id)]);
            assert_eq!(chat.has("two"), is_it);
        }
    }

    #[test]
    fn follows_the_queue_of_the_gateway() {
        let mut chat = working();
        chat.send("two", "@file:a two".into(), 2.);
        assert_eq!(queue(&chat), [("@file:a two", None)]);
        // Another app was faster, and the gateway doesn't have ours yet.
        chat.apply(&event("session.info", json!({"running": true, "pending": [waiting("other", "queued")]})));
        assert_eq!(queue(&chat), [("other", Some("id-other")), ("@file:a two", None)]);
        let pending =
            json!([waiting("one", "started"), waiting("other", "queued"), waiting("two", "queued")]);
        chat.apply(&event("session.info", json!({"running": true, "pending": pending, "queue_held": true})));
        assert_eq!(queue(&chat), [("other", Some("id-other")), ("@file:a two", Some("id-two"))]);
        assert!(chat.is_paused && !chat.has_next());
        // News about something else leaves it as it is.
        chat.apply(&event("session.info", json!({"running": true})));
        assert_eq!(chat.queued.len(), 2);
        chat.apply(&event("session.info", json!({"running": true, "pending": []})));
        assert!(chat.queued.is_empty() && !chat.is_paused);
    }

    #[test]
    fn a_cancelled_message_does_not_end_the_turn() {
        let mut chat = working();
        chat.send("two", "two".into(), 2.);
        chat.accepted("two", "id-two");
        chat.send("three", "three".into(), 2.);
        let end = json!({"text": "", "admission_id": "id-two", "outcome": "cancelled"});
        chat.apply(&Event { generation: None, ..event("message.complete", end) });
        assert_eq!((chat.phase, queue(&chat)), (Phase::Working, vec![("three", None)]));
        // The message that is sent right now can be cancelled too.
        let mut chat = Transcript::default();
        chat.send("one", "one".into(), 1.);
        chat.apply(&event("session.info", json!({"pending": [waiting("one", "queued")]})));
        assert!(chat.queued.is_empty());
        chat.accepted("one", "id-one");
        chat.cancelled("id-one");
        assert_eq!((chat.phase, items(&chat).len()), (Phase::Idle, 2));
    }

    #[test]
    fn the_message_that_starts_leaves_the_queue() {
        let mut chat = working();
        let mut wake = waiting("wake", "queued");
        wake["automation"] = true.into();
        let pending = json!([waiting("two", "queued"), wake]);
        chat.apply(&event("session.info", json!({"running": true, "pending": pending})));
        chat.apply(&event("message.complete", json!({"text": "1", "status": "complete"})));
        assert!(chat.has_next());
        let start = |id: &str| Event { message: Some(id.into()), ..event("message.start", json!({})) };
        chat.apply(&start("id-wake"));
        assert_eq!((items(&chat).pop(), queue(&chat).len()), (Some(news("wake")), 1));
        chat.apply(&event("message.complete", json!({"text": "", "status": "complete"})));
        chat.apply(&start("id-two"));
        assert_eq!((items(&chat).pop(), queue(&chat).len()), (Some(Item::User("two".into())), 0));
    }

    /// A message that Hermes can take into the running turn, or that it was handed to.
    fn pushable(name: &str, is_pushed: bool) -> Value {
        let mut row = waiting(name, if is_pushed { "started" } else { "queued" });
        row["controls"] = if is_pushed { json!([]) } else { json!(["steer", "replace"]) };
        row["steering"] = is_pushed.into();
        row
    }

    /// A tool runs, and the messages with these names are handed to the turn meanwhile.
    fn pushing(names: &[&str]) -> Transcript {
        let mut chat = working();
        chat.apply(&event("tool.start", json!({"tool_id": "a", "name": "x"})));
        let rows = |is_pushed| {
            let rows = names.iter().map(|name| pushable(name, is_pushed));
            running([vec![waiting("one", "started")], rows.collect()].concat().into())
        };
        chat.apply(&rows(false));
        assert!(chat.queued.iter().all(|it| it.can_push && !it.is_pushed));
        assert_eq!(chat.apply(&rows(true)), []);
        assert!(chat.queued.iter().all(|it| !it.can_push && it.is_pushed));
        assert_eq!(chat.queued.len(), names.len());
        chat
    }

    fn tool_ends(id: &str) -> Event {
        event("tool.complete", json!({"tool_id": id, "name": "x"}))
    }

    fn turn_ends() -> Event {
        event("message.complete", json!({"text": "Done", "status": "complete"}))
    }

    /// What Hermes says of a message that was in its queue and had no turn.
    fn settles(name: &str, outcome: &str) -> Event {
        let end = json!({"text": "", "admission_id": format!("id-{name}"), "outcome": outcome});
        Event { generation: None, ..event("message.complete", end) }
    }

    /// How often the user sees these words, in the chat and in the queue.
    fn places(chat: &Transcript, words: &str) -> (usize, usize) {
        let has = |text: &str| text.lines().any(|line| line == words);
        let shown = chat.entries().iter().filter(|it| matches!(&it.item, Item::User(text) if has(text)));
        (shown.count(), chat.queued.iter().filter(|it| has(it.text())).count())
    }

    /// The rows of a turn that read `text` after its first tool.
    fn steered(text: &str) -> Vec<Value> {
        vec![
            json!({"role": "user", "text": "one", "row_id": 1}),
            json!({"role": "tool", "name": "x", "tool_call_id": "a", "content": "", "row_id": 3}),
            json!({"role": "user", "text": text, "row_id": 4, "display_kind": "steer"}),
            json!({"role": "assistant", "text": "Done", "row_id": 5}),
        ]
    }

    #[test]
    fn a_pushed_message_joins_the_turn_after_its_tools() {
        let mut chat = pushing(&["two", "three"]);
        chat.apply(&event("tool.start", json!({"tool_id": "b", "name": "x"})));
        chat.apply(&tool_ends("a"));
        // Hermes reads it only when all of its tools have ended.
        chat.apply(&event("tool.generating", json!({"name": "x"})));
        assert_eq!((places(&chat, "two"), places(&chat, "three")), ((0, 1), (0, 1)));
        chat.apply(&tool_ends("b"));
        assert_eq!(places(&chat, "two"), (0, 1));
        follow(&mut chat, &[delta(1, 0, "Do"), delta(1, 2, "ne")]);
        let shown = items(&chat);
        assert_eq!((places(&chat, "two"), places(&chat, "three")), ((1, 0), (1, 0)));
        assert_eq!(shown[shown.len() - 2..], [Item::User("two\nthree".into()), assistant("Done")]);
        // It is still listed until the turn ends, and then no more.
        let listed = json!([waiting("one", "started"), pushable("two", true), pushable("three", true)]);
        follow(&mut chat, &[running(listed), turn_ends()]);
        assert!(chat.is_stale && !chat.has_next());
        let end = event("session.info", json!({"running": false, "pending": []}));
        follow(&mut chat, &[end.clone(), settles("two", "steered"), settles("three", "steered"), end]);
        assert_eq!(items(&chat), shown);
    }

    #[test]
    fn a_pushed_message_is_where_it_is_stored() {
        let mut chat = pushing(&["two", "three"]);
        chat.apply(&tool_ends("a"));
        chat.apply(&delta(1, 0, "Done"));
        chat.apply(&turn_ends());
        let live = items(&chat);
        let mut stored = Transcript::default();
        stored.replace(&steered("two\nthree"));
        let words = |items: Vec<Item>| {
            let is_tool = |item: &Item| matches!(item, Item::Tool(_));
            items.into_iter().map(|it| (!is_tool(&it)).then_some(it)).collect::<Vec<_>>()
        };
        assert_eq!(words(live), words(items(&stored)));
    }

    /// Without a word of Hermes between the tools and its end, the app only learns at the end that it was read.
    #[test]
    fn a_pushed_message_that_nobody_saw_joining() {
        for outcome in ["steered", "cancelled"] {
            // Hermes says it with the queue and with the message, and either of them can come first.
            let info = event("session.info", json!({"running": false, "pending": []}));
            for order in [[info.clone(), settles("two", outcome)], [settles("two", outcome), info]] {
                let mut chat = pushing(&["two"]);
                follow(&mut chat, &[tool_ends("a"), turn_ends()]);
                assert_eq!((places(&chat, "two"), chat.has_next()), ((0, 1), false));
                follow(&mut chat, &order);
                assert_eq!(places(&chat, "two"), (1, 0));
                assert_eq!(items(&chat)[2..], [Item::User("two".into()), assistant("Done")]);
                assert!(chat.is_stale);
                // The rows are read after that.
                chat.replace(&steered("two"));
                assert_eq!(places(&chat, "two"), (1, 0));
            }
        }
    }

    /// The rows can be read while Hermes still lists the message as pushed.
    #[test]
    fn a_pushed_message_is_not_shown_twice_when_the_chat_is_read() {
        let listed = json!({"running": false, "pending": [pushable("two", true)]});
        let gone = event("session.info", json!({"running": false, "pending": []}));
        for is_seen in [false, true] {
            let mut chat = pushing(&["two"]);
            chat.apply(&tool_ends("a"));
            if is_seen {
                chat.apply(&delta(1, 0, "Done"));
            }
            chat.apply(&turn_ends());
            chat.replace(&steered("two"));
            assert_eq!(places(&chat, "two"), (1, 0));
            chat.join(&listed, &[], None);
            assert_eq!(places(&chat, "two"), (1, 0));
            follow(&mut chat, &[gone.clone(), settles("two", "steered")]);
            assert_eq!((places(&chat, "two"), chat.entries().len()), ((1, 0), 4));
        }
        // The app was started meanwhile. The same words can also wait once more.
        let mut chat = Transcript::default();
        chat.replace(&steered("two\nand more"));
        let mut again = pushable("again", true);
        again["text"] = "two".into();
        let running =
            json!({"running": true, "pending": [waiting("one", "started"), pushable("two", true), again]});
        chat.join(&running, &[], None);
        assert_eq!(places(&chat, "two"), (1, 1));
        // It has the words of an earlier turn, and wasn't read in this one.
        let mut chat = Transcript::default();
        let next = json!({"role": "user", "text": "one", "row_id": 6});
        chat.replace(&[steered("two"), vec![next]].concat());
        chat.join(&running, &[], None);
        assert_eq!(places(&chat, "two"), (1, 2));
    }

    #[test]
    fn a_pushed_message_that_was_not_read_goes_back() {
        let back =
            running(json!([waiting("one", "started"), pushable("zero", false), pushable("two", false)]));
        // The turn wrote its answer without another tool.
        let mut chat = pushing(&["two"]);
        follow(&mut chat, &[turn_ends(), back.clone()]);
        assert_eq!(queue(&chat), [("zero", Some("id-zero")), ("two", Some("id-two"))]);
        assert!(chat.queued.iter().all(|it| it.can_push && !it.is_pushed) && chat.has_next());
        // Here, the app took it for read.
        let mut chat = pushing(&["two"]);
        follow(&mut chat, &[tool_ends("a"), delta(1, 0, "Do")]);
        assert_eq!(places(&chat, "two"), (1, 0));
        follow(&mut chat, &[back, delta(1, 2, "ne")]);
        assert_eq!((places(&chat, "two"), items(&chat).pop()), ((0, 1), Some(assistant("Done"))));
        follow(&mut chat, &[turn_ends()]);
        // Its own turn starts at once.
        chat.queued.pop_front();
        follow(&mut chat, &[starts("id-two", "")]);
        assert_eq!((places(&chat, "two"), items(&chat).pop()), ((1, 0), Some(Item::User("two".into()))));
        // The same, but its start is the first that the app hears of it.
        let mut chat = pushing(&["two"]);
        follow(&mut chat, &[tool_ends("a"), delta(1, 0, "Done"), turn_ends(), starts("id-two", "")]);
        assert_eq!((places(&chat, "two"), items(&chat).pop()), ((1, 0), Some(Item::User("two".into()))));
    }

    #[test]
    fn only_what_loses_nothing_can_be_pushed() {
        let parse = |change: &dyn Fn(&mut Value)| {
            let mut row = pushable("two", false);
            change(&mut row);
            Queued::parse(&row).can_push
        };
        assert!(parse(&|_| {}));
        assert!(!parse(&|row| row["text"] = "@file:/srv/a.txt\ntwo".into()));
        assert!(!parse(&|row| row["text"] = "compare @file:src/a.rs with this".into()));
        assert!(!parse(&|row| row["text"] = "look into @folder:docs/".into()));
        assert!(!parse(&|row| row["controls"] = json!(["replace"])));
        // An older Hermes doesn't say it.
        assert!(!parse(&|row| row["controls"] = Value::Null));
    }

    #[test]
    fn only_the_top_message_can_be_pushed_and_only_the_last_one_changed() {
        let mut chat = working();
        let rows = |rows: Vec<Value>| running([vec![waiting("one", "started")], rows].concat().into());
        let names = |chat: &Transcript, pushing: &[&str]| {
            let pushing = pushing.iter().map(|it| format!("id-{it}")).collect();
            let name = |it: Option<&Queued>| it.map(|it| it.text().to_owned()).unwrap_or_default();
            (name(chat.top(&pushing)), name(chat.last()))
        };
        let are = |top: &str, last: &str| (top.to_owned(), last.to_owned());
        chat.apply(&rows(["a", "b", "c"].map(|it| pushable(it, false)).into()));
        assert_eq!(names(&chat, &[]), are("a", "c"));
        // The app has asked for the first one, and then Hermes has it.
        assert_eq!(names(&chat, &["a"]), are("b", "c"));
        chat.apply(&rows(vec![pushable("a", true), pushable("b", false), pushable("c", false)]));
        assert_eq!(names(&chat, &[]), are("b", "c"));
        assert_eq!(names(&chat, &["b", "c"]), are("", "c"));
        // One that can't be pushed keeps the others from it.
        let mut file = pushable("b", false);
        file["text"] = "@file:/srv/a.txt".into();
        chat.apply(&rows(vec![file, pushable("c", false)]));
        assert!(!chat.top(&HashSet::new()).unwrap().can_push);
        // One that Hermes doesn't have yet is behind, and can't be changed.
        chat.send("app-d", "d".into(), 2.);
        assert_eq!(names(&chat, &[]).1, "d");
        assert!(!chat.last().unwrap().has_controls);
        chat.apply(&rows(vec![pushable("c", true)]));
        chat.queued.retain(|it| it.is_pushed);
        assert_eq!(names(&chat, &[]), are("", ""));
    }

    #[test]
    fn says_why_a_message_cannot_be_pushed_or_changed() {
        let why = |change: &dyn Fn(&mut Value)| {
            let mut row = pushable("two", false);
            change(&mut row);
            let it = Queued::parse(&row);
            assert_eq!(
                (it.can_push, it.can_replace),
                (it.why_not_pushed().is_none(), it.why_not_changed().is_none())
            );
            let has = |why: Option<&'static str>, word: &str| why.is_some_and(|it| it.contains(word));
            move |push: &str, edit: &str| {
                let is = |why: Option<&'static str>, word: &str| {
                    if word.is_empty() { why.is_none() } else { has(why, word) }
                };
                is(it.why_not_pushed(), push) && is(it.why_not_changed(), edit)
            }
        };
        let only_replace = |row: &mut Value| row["controls"] = json!(["replace"]);
        assert!(why(&|_| {})("", ""));
        assert!(why(&|row| row["text"] = "@file:/srv/a.txt\ntwo".into())("names of its files", ""));
        assert!(why(&|row| row["text"] = "read @file:a.txt first".into())("names of its files", ""));
        assert!(why(&only_replace)("quote", ""));
        let command = |text: &'static str| {
            why(&move |row| {
                only_replace(row);
                row["text"] = text.into();
            })
        };
        assert!(command("/compact now")("command", "") && command("/srv/a.txt is wrong")("quote", ""));
        let none = |row: &mut Value| row["controls"] = json!([]);
        assert!(why(&none)("its own turn", "can't change"));
        let picture = |row: &mut Value| (none(row), row["text"] = "@image:/srv/a.png\ntwo".into()).1;
        assert!(why(&picture)("names of its files", "picture"));
        let automation = |row: &mut Value| (none(row), row["automation"] = true.into()).1;
        assert!(why(&automation)("Only your own", "Only your own"));
        // An older Hermes offers nothing, and one that has started has nothing to offer.
        let has = |controls: Value, status: &str| {
            let mut row = waiting("two", status);
            row["controls"] = controls;
            Queued::parse(&row).has_controls
        };
        assert!(has(json!([]), "queued") && !has(Value::Null, "queued") && !has(json!([]), "started"));
    }

    /// Hermes would forget the pushed message together with the one that is sent again.
    #[test]
    fn a_failed_turn_with_a_pushed_message_is_not_tried_again() {
        for is_seen in [false, true] {
            let mut chat = pushing(&["two"]);
            chat.apply(&tool_ends("a"));
            if is_seen {
                chat.apply(&delta(1, 0, "Do"));
            }
            chat.apply(&stops_at_limit(9));
            let turn = &chat.open_failure().unwrap().1.turn;
            assert!(!turn.is_question && turn.has_worked);
        }
    }

    /// What Hermes tells its model when a command in the background ends.
    fn long_message() -> String {
        let output = "test search::case ... ok\n".repeat(200);
        format!(
            "[IMPORTANT: Background process p1 completed normally (exit code 0).\nCommand: make\nOutput:\n{output}]"
        )
    }

    fn wake() -> Value {
        let mut wake = waiting("wake", "queued");
        wake["automation"] = true.into();
        wake["text"] = long_message().into();
        wake
    }

    #[test]
    fn a_message_of_hermes_itself_is_short() {
        let start = |payload| Event { message: Some("id-wake".into()), ..event("message.start", payload) };
        let card = json!({"display_kind": "process_complete", "display_text": "Finished:\n make", "text": long_message()});
        for (payload, shown) in [(card.clone(), notice("Finished: make")), (json!({}), news(&long_message()))]
        {
            let mut chat = working();
            chat.apply(&event("session.info", json!({"running": true, "pending": [wake()]})));
            assert_eq!(queue(&chat), [("Background command finished: make", Some("id-wake"))]);
            chat.apply(&event("message.complete", json!({"text": "1", "status": "complete"})));
            chat.apply(&start(payload));
            assert_eq!(items(&chat).pop(), Some(shown));
            assert!(chat.queued.is_empty() && chat.is_stale);
        }
        // It never waited here, and must not take the place of what the user sent.
        let mut chat = working();
        chat.send("two", "two".into(), 2.);
        chat.apply(&event("message.complete", json!({"text": "1", "status": "complete"})));
        chat.apply(&start(card));
        assert_eq!(items(&chat).pop(), Some(Item::Notice("Finished: make".into())));
        assert_eq!(queue(&chat), [("two", None)]);
    }

    /// A command in the background ends while a message is sent, so Hermes answers that first.
    #[test]
    fn a_turn_of_hermes_is_not_taken_for_the_message_being_sent() {
        let mut chat = sending();
        chat.apply(&starts("id-wake", "Finished"));
        chat.apply(&delta(1, 0, "It ended"));
        let ended = [Item::Notice("Finished".into()), assistant("It ended")];
        assert_eq!((items(&chat), queue(&chat)), (ended.to_vec(), vec![("one", None)]));
        chat.apply(&event("message.complete", json!({"text": "It ended", "status": "complete"})));
        assert!(chat.is_stale);
        chat.apply(&running(json!([waiting("one", "queued")])));
        chat.accepted("one", "id-one");
        chat.apply(&starts("id-one", ""));
        chat.apply(&running(json!([waiting("one", "started")])));
        assert_eq!(items(&chat), [ended.to_vec(), vec![Item::User("one".into())]].concat());
        assert!(chat.queued.is_empty());
    }

    /// The message `one` is sent in an idle chat.
    fn sending() -> Transcript {
        let mut chat = Transcript::default();
        chat.join(&json!({"running": false, "pending": []}), &[], None);
        chat.send("one", "one".into(), 1.);
        chat
    }

    fn starts(id: &str, card: &str) -> Event {
        Event { message: Some(id.into()), ..event("message.start", json!({"display_text": card})) }
    }

    fn running(pending: Value) -> Event {
        event("session.info", json!({"running": true, "pending": pending}))
    }

    #[test]
    fn a_sent_message_is_shown_once() {
        let one = [Item::User("one".into())];
        // The gateway says what it calls the message before its turn starts, and the receipt comes last.
        let mut chat = sending();
        chat.apply(&running(json!([waiting("one", "queued")])));
        chat.apply(&starts("id-one", ""));
        assert_eq!(chat.accepted("one", "id-one"), []);
        assert_eq!((items(&chat), chat.queued.len(), chat.is_stale), (one.to_vec(), 0, false));
        // The receipt comes first.
        let mut chat = sending();
        chat.accepted("one", "id-one");
        chat.apply(&starts("id-one", ""));
        assert_eq!((items(&chat), chat.queued.len(), chat.is_stale), (one.to_vec(), 0, false));
        // An older gateway doesn't tell its queue.
        let mut chat = Transcript::default();
        chat.send("one", "one".into(), 1.);
        chat.apply(&starts("id-one", ""));
        chat.accepted("one", "id-one");
        assert_eq!((items(&chat), chat.queued.len(), chat.is_stale), (one.to_vec(), 0, false));
        // The news about the queue came too late, so only the receipt says whose turn it is.
        let mut chat = sending();
        chat.apply(&starts("id-one", ""));
        assert_eq!((items(&chat).len(), chat.queued.len()), (0, 1));
        assert_eq!(chat.accepted("one", "id-one"), [Change::Added]);
        assert_eq!((items(&chat), chat.queued.len(), chat.is_stale), (one.to_vec(), 0, true));
    }

    #[test]
    fn a_message_waits_for_a_turn_that_was_faster() {
        // Hermes has no card for what a command wrote, and another app has none either.
        for is_known in [false, true] {
            let mut chat = sending();
            if is_known {
                chat.accepted("one", "id-one");
            }
            assert_eq!(chat.send("two", "two".into(), 2.), []);
            assert_eq!(chat.apply(&starts("id-other", "")), [Change::Removed(0)]);
            let own = is_known.then_some("id-one");
            assert_eq!(queue(&chat), [("one", own), ("two", None)]);
            assert!(chat.is_stale && items(&chat).is_empty());
            // The stored rows are read when the turn ends, and don't have the message.
            chat.apply(&event("message.complete", json!({"text": "", "status": "complete"})));
            chat.replace(&[json!({"role": "user", "text": "other"})]);
            chat.accepted("one", "id-one");
            chat.apply(&starts("id-one", ""));
            assert_eq!(items(&chat), [Item::User("other".into()), Item::User("one".into())]);
            assert_eq!(queue(&chat), [("two", None)]);
        }
    }

    #[test]
    fn a_message_that_waits_can_be_refused_or_cancelled() {
        let mut chat = sending();
        chat.apply(&starts("id-wake", "Finished"));
        chat.send_failed("one", "No".into());
        let failed = [Item::Notice("Finished".into()), Item::Error("No".into())];
        assert_eq!((chat.phase, items(&chat), chat.queued.len()), (Phase::Working, failed.to_vec(), 0));
        let mut chat = sending();
        chat.apply(&starts("id-wake", "Finished"));
        chat.accepted("one", "id-one");
        chat.cancelled("id-one");
        assert_eq!((chat.phase, items(&chat).len(), chat.queued.len()), (Phase::Working, 1, 0));
    }

    #[test]
    fn a_lost_connection_keeps_what_is_being_sent() {
        let snapshot = |pending: Value| json!({"running": false, "pending": pending});
        for has_waited in [false, true] {
            let mut chat = sending();
            if has_waited {
                chat.apply(&starts("id-wake", "Finished"));
            }
            chat.replace(&[]);
            chat.join(&snapshot(json!([])), &[], None);
            assert_eq!((chat.phase, items(&chat).len(), queue(&chat)), (Phase::Idle, 0, vec![("one", None)]));
            // The gateway has it by now, and tells it again.
            chat.join(&snapshot(json!([waiting("one", "queued")])), &[], None);
            assert_eq!(queue(&chat), [("one", Some("id-one"))]);
            chat.apply(&starts("id-one", ""));
            assert_eq!((items(&chat), chat.queued.len()), (vec![Item::User("one".into())], 0));
        }
        // The old connection says that it failed.
        let mut chat = sending();
        chat.join(&snapshot(json!([])), &[], None);
        chat.send_failed("one", "No".into());
        assert_eq!((items(&chat), chat.queued.len()), (vec![Item::Error("No".into())], 0));
        // Its turn has ended meanwhile, so the stored rows have it.
        let mut chat = sending();
        chat.accepted("one", "id-one");
        chat.join(&snapshot(json!([])), &[], None);
        assert!(chat.queued.is_empty());
    }

    #[test]
    fn says_what_a_message_of_hermes_is_about() {
        assert_eq!(brief(&long_message()), "Background command finished: make");
        assert_eq!(
            brief("[Background process p1 heartbeat #2 — still running"),
            "News from a background command"
        );
        let watch = "[IMPORTANT: Background process p1 matched watch pattern \"ok\".\nStarted by subagent sa-1.\n\
            Command: npm run dev\nMatched output:\nCommand: other]";
        assert_eq!(brief(watch), "News from a background command: npm run dev");
        // There is no one command to name.
        let several = "[IMPORTANT: 2 background process results arrived while this session was busy.]\n\n\
            [IMPORTANT: Background process p1 completed normally (exit code 0).\nCommand: make";
        assert_eq!(brief(several), "2 background commands finished");
        assert_eq!(
            brief("[IMPORTANT: 12 background processes completed. Look"),
            "12 background commands finished"
        );
        assert_eq!(brief("[ASYNC DELEGATION COMPLETE — d1]\nGoal: x"), "News from a subagent");
        let agents = "[IMPORTANT: 3 background subagent delegations completed for this session. Treat";
        assert_eq!(brief(agents), "News from 3 subagents");
        assert_eq!(brief("[Something new]"), "[Something new]");
        assert_eq!(brief("The background process (exit code 1)"), "The background process (exit code 1)");
    }

    #[test]
    fn words_of_the_user_are_whole() {
        let long = "word ".repeat(1000).trim().to_owned();
        let row =
            |id: u64, kind: &str| json!({"role": "user", "text": long, "display_kind": kind, "row_id": id});
        let first = json!({"role": "user", "text": "first", "row_id": 1});
        let mut refused = row(4, "content_refused");
        refused["display_metadata"] = json!({"content_refused": {"notice": "Refused"}});
        let shown = |row: &Value| {
            let mut chat = Transcript::default();
            chat.replace(&[first.clone(), row.clone()]);
            let last = chat.last_question().map(|(index, text)| (index, text.to_owned()));
            (items(&chat).split_off(1), last)
        };
        // Hermes got this during a turn. It can be changed like any other message.
        let steer = row(2, "steer");
        assert_eq!(shown(&steer), (vec![Item::User(long.clone())], Some((1, long.clone()))));
        assert_eq!(last_question(&[first.clone(), steer]), Some((2, long.clone())));
        // Sent again, these would not be the same, and no older message is the last one.
        let said = Item::Said(long.clone());
        let skill = row(3, "skill_invocation");
        assert_eq!(shown(&skill), (vec![said.clone()], None));
        assert_eq!(last_question(&[first.clone(), skill]), Some((3, long.clone())));
        assert_eq!(shown(&refused), (vec![said, Item::Notice("Refused".into())], None));
        assert_eq!(last_question(&[first.clone(), refused]), Some((4, long.clone())));
    }

    #[test]
    fn a_notice_is_one_line_with_a_limit() {
        let length = |item: &Item| match item {
            Item::Notice(text) if !text.contains('\n') => text.chars().count(),
            other => panic!("{other:?}"),
        };
        let long = "é\n".repeat(5000);
        let mut chat = Transcript::default();
        chat.replace(&[
            json!({"role": "user", "text": long, "display_kind": "note"}),
            json!({"role": "user", "text": "", "display_kind": "note", "display_metadata": {"display_text": long}}),
            json!({"role": "system", "text": long}),
            json!({"role": "user", "text": long_message(), "display_kind": "note"}),
        ]);
        chat.apply(&event("message.complete", json!({"text": "", "status": "complete", "warning": long})));
        let lengths: Vec<_> = items(&chat).iter().map(length).collect();
        let limit = MAX_NOTICE + 1;
        assert_eq!(lengths, [limit, limit, limit, 33, limit]);
        assert_eq!(notice(&"x".repeat(MAX_NOTICE)), Item::Notice("x".repeat(MAX_NOTICE)));
    }

    /// A turn that the gateway lost.
    fn lost(name: &str, generation: Option<u64>) -> Value {
        let mut row = waiting(name, "unknown");
        row["execution_generation"] = generation.into();
        row
    }

    fn info(pending: Value) -> Event {
        event("session.info", json!({"running": false, "pending": pending}))
    }

    #[test]
    fn follows_a_lost_turn() {
        let mut chat = Transcript::default();
        let pending = json!([waiting("old", "terminal"), lost("one", Some(3)), lost("two", Some(4))]);
        chat.join(&json!({"execution_generation": 9, "pending": pending}), &[], None);
        // It has the turn's own generation, and not the one of the chat.
        let one = Lost { id: "id-one".into(), generation: Some(3), is_held: false, error: None };
        assert_eq!((chat.generation, chat.lost.as_ref()), (Some(9), Some(&one)));
        assert!(chat.queued.is_empty());
        // News about something else leaves it as it is.
        chat.apply(&event("session.info", json!({"running": false})));
        assert_eq!(chat.lost, Some(one));
        chat.apply(&info(json!([lost("two", Some(4))])));
        assert_eq!(chat.lost.as_ref().unwrap().generation, Some(4));
        // The answer about the first one comes late.
        chat.dismissed("id-one");
        assert!(chat.lost.is_some());
        chat.dismissed("id-two");
        assert_eq!(chat.lost, None);
        chat.apply(&info(json!([lost("three", Some(5))])));
        assert!(chat.lost.is_some());
        chat.apply(&info(json!([])));
        assert_eq!(chat.lost, None);
        // A snapshot without a queue has no lost turn either.
        chat.apply(&info(json!([lost("four", Some(6))])));
        chat.join(&json!({"running": false}), &[], None);
        assert_eq!(chat.lost, None);
    }

    #[test]
    fn a_lost_turn_can_be_held() {
        let mut chat = Transcript::default();
        let mut row = lost("one", Some(3));
        row["detached_hold"] = json!({"first_detected_at": 1., "check_deadline_at": 2., "remaining_s": 1.});
        chat.apply(&info(json!([row, waiting("two", "queued")])));
        assert!(chat.lost.as_ref().unwrap().is_held);
        assert_eq!(chat.activity(true).unwrap(), "Waiting");
        chat.apply(&info(json!([lost("one", Some(3)), waiting("two", "queued")])));
        assert!(!chat.lost.as_ref().unwrap().is_held);
        assert_eq!(chat.activity(true).unwrap(), "Waiting for you");
        // Hermes can't be told about a turn without its generation.
        chat.apply(&info(json!([lost("one", None)])));
        assert!(chat.lost.as_ref().unwrap().is_held);
    }

    #[test]
    fn a_message_behind_a_lost_turn_runs_once() {
        let start = Event { message: Some("id-two".into()), ..event("message.start", json!({})) };
        let two = vec![Item::User("two".into())];
        let behind = info(json!([lost("one", Some(3)), waiting("two", "queued")]));
        // The app knows about the lost turn when the user sends the message.
        let mut chat = Transcript::default();
        chat.apply(&info(json!([lost("one", Some(3))])));
        assert_eq!(chat.activity(true), None);
        assert_eq!(chat.send("two", "two".into(), 1.), []);
        assert_eq!((chat.phase, chat.activity(true).unwrap().as_str()), (Phase::Idle, "Waiting for you"));
        chat.accepted("two", "id-two");
        chat.apply(&behind);
        assert_eq!(queue(&chat), [("two", Some("id-two"))]);
        chat.dismissed("id-one");
        chat.apply(&info(json!([waiting("two", "queued")])));
        assert_eq!(chat.apply(&start), [Change::Added]);
        assert_eq!((chat.phase, items(&chat), chat.queued.len()), (Phase::Working, two.clone(), 0));
        // It learns of it only later.
        let mut chat = Transcript::default();
        chat.send("two", "two".into(), 1.);
        chat.accepted("two", "id-two");
        chat.apply(&behind);
        assert_eq!((chat.phase, chat.activity(true).unwrap().as_str()), (Phase::Sending, "Waiting for you"));
        chat.dismissed("id-one");
        assert_eq!(chat.apply(&start), []);
        assert_eq!((chat.phase, items(&chat), chat.queued.len()), (Phase::Working, two, 0));
    }

    #[test]
    fn messages_that_run_as_one_turn_do_not_vanish() {
        let mut chat = Transcript::default();
        chat.apply(&info(json!([lost("one", Some(3))])));
        for name in ["two", "three"] {
            chat.send(name, name.into(), 1.);
            chat.accepted(name, &format!("id-{name}"));
        }
        chat.apply(&info(json!([
            lost("one", Some(3)),
            waiting("two", "queued"),
            waiting("three", "queued")
        ])));
        chat.dismissed("id-one");
        chat.apply(&info(json!([waiting("two", "queued"), waiting("three", "queued")])));
        chat.apply(&Event { message: Some("id-two".into()), ..event("message.start", json!({})) });
        // The first one is shown already, and is no reason to read the chat again.
        let running = |pending: Value| event("session.info", json!({"running": true, "pending": pending}));
        chat.apply(&running(json!([waiting("two", "started"), waiting("three", "queued")])));
        assert_eq!((chat.is_stale, queue(&chat)), (false, vec![("three", Some("id-three"))]));
        chat.apply(&running(json!([waiting("two", "started"), waiting("three", "started")])));
        // It is there at once, in the same entry, as Hermes stores it.
        assert_eq!((items(&chat), chat.queued.len()), (vec![Item::User("two\n\nthree".into())], 0));
        chat.apply(&event("message.complete", json!({"text": "", "status": "complete"})));
        assert_eq!((chat.phase, chat.is_stale), (Phase::Idle, true));
    }

    const FOOTER: &str =
        "[INTERNAL NOTIFICATION — generated by the Hermes gateway, not written by a human user.]";

    /// What Hermes stores for a turn that answers news and messages of the user.
    fn joined_row(id: i64, parts: &[(bool, &str)]) -> Value {
        let part = |(is_user, text): &(bool, &str)| match is_user {
            true => format!("[User message]\n{text}"),
            false => format!("[Internal notification, not user input]\n{text}\n\n{FOOTER}"),
        };
        let own = parts.iter().filter(|part| part.0).map(|part| part.1).collect::<Vec<_>>();
        let known = json!({"submission_id": own[0], "submission_ids": own});
        let text = parts.iter().map(part).collect::<Vec<_>>().join("\n\n");
        json!({"role": "user", "row_id": id, "text": text, "display_metadata": known})
    }

    #[test]
    fn a_joined_message_has_only_the_words_of_the_user() {
        let wake = long_message();
        let rows = [
            json!({"role": "user", "text": "first", "row_id": 1}),
            json!({"role": "assistant", "text": "Done.", "row_id": 2}),
            joined_row(3, &[(false, &wake), (true, "two"), (true, "three")]),
        ];
        let said = |text: &str| Item::Said(text.into());
        let shown = [Item::User("first".into()), assistant("Done."), news(&wake), said("two"), said("three")];
        let mut chat = Transcript::default();
        chat.replace(&rows);
        assert_eq!(items(&chat), shown);
        let Item::News { line, whole } = &items(&chat)[2] else { panic!() };
        assert_eq!(line, "Background command finished: make");
        assert!(whole.contains("test search::case ... ok") && whole.chars().count() == MAX_NOTICE + 1);
        // Older rows are the same.
        let mut chat = Transcript::default();
        chat.prepend(&rows);
        assert_eq!(items(&chat), shown);
        // To take it back would take the news away, and no older message is the last one.
        assert_eq!((chat.last_question(), chat.count_questions()), (None, 3));
        assert_eq!(last_question(&rows), Some((3, "two".into())));
        assert_eq!(questions(&rows[2]), ["two", "three"]);
        assert!(has_news(&rows[2]) && !has_news(&rows[0]));
        assert!(is_submission(&rows[2], "three") && !has_only_failed(&rows[2..], &[]));
        let mut refused = rows[2].clone();
        refused["display_kind"] = "content_refused".into();
        chat.replace(&[refused]);
        let reason = Item::Notice("The model refused this message".into());
        assert_eq!(items(&chat), [news(&wake), said("two"), said("three"), reason]);
    }

    #[test]
    fn a_joined_turn_shows_all_that_it_answers() {
        let started = |mut row: Value| {
            row["status"] = "started".into();
            row
        };
        let said = |text: &str| Item::Said(text.into());
        let wake_line = || news(&long_message());
        let (user, after) = (waiting("two", "queued"), waiting("three", "queued"));
        for (order, expected) in [
            ([wake(), user.clone(), after.clone()], [wake_line(), said("@file:a two"), said("three")]),
            ([user.clone(), wake(), after.clone()], [said("@file:a two"), wake_line(), said("three")]),
        ] {
            let mut chat = working();
            chat.send("two", "@file:a two".into(), 2.);
            chat.apply(&running(order.clone().into()));
            assert_eq!(chat.queued.len(), 3);
            chat.apply(&event("message.complete", json!({"text": "1", "status": "complete"})));
            // The start names only the first one, without a card.
            chat.apply(&starts(order[0]["admission_id"].as_str().unwrap(), ""));
            assert_eq!(items(&chat).len(), 3);
            let now = running(order.map(started).into());
            assert_eq!(chat.apply(&now), [Change::Added, Change::Added]);
            assert_eq!((&items(&chat)[2..], chat.queued.len()), (&expected[..], 0));
            // It is said again during the turn.
            chat.apply(&delta(0, 0, "Yes"));
            assert_eq!(chat.apply(&now), []);
            assert!(chat.last_question().is_none() && chat.is_stale);
            // If it fails, the message can't go out again without the news.
            chat.apply(&stops_at_limit(9));
            let turn = chat.open_failure().unwrap().1.turn.clone();
            assert!(turn.has_news && !turn.is_question && turn.has_written && !turn.has_worked);
        }
    }

    #[test]
    fn a_message_that_is_sent_joins_news() {
        let mut chat = sending();
        chat.apply(&starts("id-wake", ""));
        let mut row = wake();
        row["status"] = "started".into();
        chat.apply(&running(json!([row, waiting("one", "started")])));
        // The app didn't know the news before.
        assert_eq!(items(&chat), [news(&long_message()), Item::Said("one".into())]);
        assert!(chat.queued.is_empty());
        // What Hermes gets in the middle of a turn isn't joined.
        let mut chat = working();
        let mut steer = waiting("two", "started");
        steer["steering"] = true.into();
        assert_eq!(chat.apply(&running(json!([waiting("one", "started"), steer]))), []);
        assert_eq!(chat.last_question(), Some((0, "one")));
    }

    #[test]
    fn a_failed_turn_with_news_can_only_go_on() {
        let failed = |row| stored_failure(row, limit());
        let mut chat = Transcript::default();
        chat.replace(&[joined_row(3, &[(true, "one"), (false, &long_message())]), failed(4)]);
        let failure = chat.open_failure().unwrap().1;
        assert!(failure.turn.has_news && failure.can_go_on() && !failure.can_retry());
        // The answer came, and something else failed after it.
        let answer = json!({"role": "assistant", "row_id": 4, "text": "Yes."});
        chat.replace(&[joined_row(3, &[(true, "one"), (false, &long_message())]), answer, failed(5)]);
        assert!(!chat.open_failure().unwrap().1.can_go_on());
    }

    /// The output of a command can have the marks of Hermes, so that nobody can tell where it ends.
    #[test]
    fn a_joined_message_that_is_unclear_is_never_sent_again() {
        let failed = stored_failure(4, limit());
        for mark in ["[Internal notification, not user input]", FOOTER] {
            let output = format!("[IMPORTANT: Background process p1 completed.\nOutput:\n{mark}\nmore]");
            let row = joined_row(3, &[(false, &output), (true, "my words")]);
            let whole = Item::Said(string(&row, "text").into());
            let mut chat = Transcript::default();
            chat.replace(&[row.clone(), failed.clone()]);
            assert_eq!((&items(&chat)[0], chat.last_question()), (&whole, None));
            let failure = chat.open_failure().unwrap().1;
            assert!(failure.turn.has_news && failure.can_go_on() && !failure.can_retry());
            assert!(has_news(&row) && !has_only_failed(&[row.clone(), failed.clone()], &[]));
            // Hermes says that a person wrote just this, or it was written during a turn.
            let mut own = row.clone();
            own["display_metadata"] = json!({"submission_id": "one"});
            let mut steer = row;
            steer["display_kind"] = "steer".into();
            for row in [own, steer] {
                assert!(matches!(items_of(&row)[..], [Item::User(_)]) && !has_news(&row));
            }
        }
    }

    /// Hermes would lose its notes if the message was changed or sent again.
    #[test]
    fn a_picture_with_a_note_of_hermes_is_never_sent_again() {
        let note = "[Schedule] The user removed \"A\" with Undo; it is no longer scheduled.";
        let words = "Look\n@image:/a.png\n[screenshot]";
        let row = |text: String| json!({"role": "user", "row_id": 3, "text": text, "display_metadata": {"submission_id": "one"}});
        let noted = row(format!("{words}\n{note}"));
        let news = Item::News { line: "News about routines".into(), whole: note.into() };
        assert_eq!(items_of(&noted), [Item::Said(words.into()), news]);
        assert_eq!(items_of(&row(words.into())), [Item::User(words.into())]);
        assert!(has_news(&noted) && !has_news(&row(words.into())));
        let mut chat = Transcript::default();
        chat.replace(&[noted, stored_failure(4, limit())]);
        let failure = chat.open_failure().unwrap().1;
        assert!(failure.turn.has_news && failure.can_go_on() && !failure.can_retry());
        // Nobody knows who wrote the last line, so all of it is shown.
        let unclear = format!("{words}\n{note}\nAnd this?");
        assert_eq!(items_of(&row(unclear.clone())), [Item::Said(unclear.clone())]);
        assert!(has_news(&row(unclear)));
    }

    /// Follows events, and checks that a list which knows only the changes has the same entries.
    fn follow(chat: &mut Transcript, events: &[Event]) {
        let mut shown = items(chat).into_iter().map(Some).collect::<Vec<_>>();
        for change in events.iter().flat_map(|event| chat.apply(event)).collect::<Vec<_>>() {
            match change {
                Change::Added => shown.push(None),
                Change::Inserted(index) => shown.insert(index, None),
                Change::Updated(index) => shown[index] = None,
                Change::Removed(index) => _ = shown.remove(index),
            }
        }
        assert_eq!(shown.len(), chat.entries.len());
        let is_same = |(item, entry): (Option<Item>, &Entry)| {
            item.is_none_or(|item| said(item) == said(entry.item.clone()))
        };
        assert!(shown.into_iter().zip(&chat.entries).all(is_same));
    }

    #[test]
    fn an_entry_can_come_before_others() {
        let started = |mut row: Value| {
            row["status"] = "started".into();
            row
        };
        let rows = |rows: [Value; 3]| running(rows.map(started).into());
        let tool = |kind: &str| event(kind, json!({"tool_id": "t", "name": "terminal"}));
        let (one, three) = (waiting("one", "queued"), waiting("three", "queued"));
        let mut chat = sending();
        let think = event("reasoning.delta", json!({"text": "Hm"}));
        follow(&mut chat, &[starts("id-wake", ""), think.clone(), rows([wake(), one, three]), think]);
        let said = |text: &str| Item::Said(text.into());
        let shown = [news(&long_message()), said("one"), said("three"), Item::Thinking("HmHm".into())];
        assert_eq!(items(&chat), shown);
        let mut chat = sending();
        let info = rows([waiting("one", "queued"), wake(), waiting("three", "queued")]);
        let begin = [starts("id-one", ""), delta(0, 0, "I'll "), tool("tool.start")];
        follow(&mut chat, &begin);
        chat.accepted("one", "id-one");
        follow(&mut chat, &[tool("tool.complete"), info, delta(1, 0, "Do"), delta(1, 2, "ne")]);
        assert_eq!(
            items(&chat)[..4],
            [said("one"), news(&long_message()), said("three"), assistant("I'll ")]
        );
        assert_eq!((items(&chat).len(), items(&chat).pop()), (6, Some(assistant("Done"))));
    }

    /// Hermes says later what a turn answers if other events overtake that.
    #[test]
    fn what_a_turn_answers_comes_before_its_reply() {
        let started = |mut row: Value| {
            row["status"] = "started".into();
            row
        };
        let said = |text: &str| Item::Said(text.into());
        let info = || running(json!([started(wake()), started(waiting("one", "queued"))]));
        let (wake_line, words) = (|| news(&long_message()), "I'll look");
        let is_right = |chat: &Transcript, expected: &[Item]| {
            assert_eq!(items(chat), expected);
            assert!(chat.has_news && !chat.is_question && chat.is_stale && chat.queued.is_empty());
        };
        // The news come first, and the app doesn't know them.
        let mut chat = sending();
        chat.apply(&starts("id-wake", ""));
        chat.apply(&delta(0, 0, "I'll "));
        chat.accepted("one", "id-one");
        // The message waits here as long as nobody has said that this turn answers it.
        assert_eq!((items(&chat).len(), chat.queued.len()), (1, 1));
        chat.apply(&info());
        is_right(&chat, &[wake_line(), said("one"), assistant("I'll ")]);
        // The reply goes on where it was.
        chat.apply(&delta(0, 5, "look"));
        chat.apply(&info());
        is_right(&chat, &[wake_line(), said("one"), assistant(words)]);
        chat.apply(&stops_at_limit(9));
        assert!(chat.open_failure().unwrap().1.turn.has_news);
        // The message comes first. The answer to it comes before or after the start and what Hermes says.
        let info = || running(json!([started(waiting("one", "queued")), started(wake())]));
        for place in 0..4 {
            let mut chat = sending();
            chat.prepend(&[json!({"role": "user", "text": "older"})]);
            for (index, event) in [starts("id-one", ""), delta(0, 0, words), info()].iter().enumerate() {
                if index == place {
                    chat.accepted("one", "id-one");
                }
                chat.apply(event);
                let own = items(&chat)
                    .iter()
                    .filter(|it| matches!(it, Item::User(text) | Item::Said(text) if text == "one"))
                    .count();
                assert_eq!(own + chat.queued.len(), 1, "it is always there once: {place} {index}");
            }
            if place == 3 {
                chat.accepted("one", "id-one");
            }
            is_right(&chat, &[Item::User("older".into()), said("one"), wake_line(), assistant(words)]);
        }
        // What the turn answers is there before the message has its name, and older rows come meanwhile.
        let mut chat = sending();
        chat.apply(&starts("id-one", ""));
        chat.apply(&delta(0, 0, words));
        chat.accepted("one", "id-one");
        assert_eq!(items(&chat), [Item::User("one".into()), assistant(words)]);
        chat.prepend(&[json!({"role": "user", "text": "older"})]);
        chat.apply(&info());
        is_right(&chat, &[Item::User("older".into()), said("one"), wake_line(), assistant(words)]);
    }

    /// Hermes joins messages without news too, and stores them as one.
    #[test]
    fn messages_that_one_turn_answers_are_always_there_once() {
        let started = |name: &str, text: &str| {
            let mut row = waiting(name, "started");
            row["text"] = text.into();
            row
        };
        let two = "@image:`b.png`\n\ntwo";
        let info =
            || running(json!([started("one", "one"), started("two", "two"), started("three", "three")]));
        let joined = Item::User(format!("one\n\n{two}\n\nthree"));
        // The receipts, the start of the turn, the reply and what Hermes says about the queue come in any order.
        for place in 0..4 {
            let mut chat = sending();
            chat.send("two", two.into(), 2.);
            chat.send("three", "three".into(), 3.);
            let accept = |chat: &mut Transcript, index: usize| {
                if index == place {
                    ["one", "two", "three"].iter().for_each(|it| _ = chat.accepted(it, &format!("id-{it}")));
                }
            };
            let is_there_once = |chat: &Transcript, step: usize| {
                let shown = items(chat).into_iter().chain(chat.queued.iter().map(|it| it.item.clone()));
                let shown = shown.map(|item| format!("{item:?}")).collect::<String>();
                for words in ["one", "two", "three", "b.png"] {
                    assert_eq!(shown.matches(words).count(), 1, "{words} at {place} {step}: {shown}");
                }
            };
            for (step, event) in [starts("id-one", ""), delta(0, 0, "I'll "), info()].iter().enumerate() {
                accept(&mut chat, step);
                follow(&mut chat, std::slice::from_ref(event));
                is_there_once(&chat, step);
            }
            accept(&mut chat, 3);
            // Hermes can say it again.
            follow(&mut chat, &[info(), delta(0, 5, "look")]);
            is_there_once(&chat, 4);
            assert_eq!(items(&chat), [joined.clone(), assistant("I'll look")], "{place}");
            assert!(chat.queued.is_empty() && chat.is_stale && !chat.has_news);
            // The rows have the pictures after all words, and only one place for each.
            let row = json!({"role": "user", "row_id": 3, "text": "one\n\ntwo\n\nthree\n@image:`/x/b.png`",
                "display_metadata": {"submission_id": "one", "submission_ids": ["one", "two", "three"]}});
            let words = |chat: &Transcript| refs::split_message(chat.last_question().unwrap().1).1;
            let live = words(&chat);
            chat.replace(&[row]);
            assert_eq!((live.as_str(), words(&chat).as_str()), ("one\n\ntwo\n\nthree", live.as_str()));
        }
    }

    /// What was written in another app is shown as soon as Hermes says it.
    #[test]
    fn a_message_from_elsewhere_is_shown_during_its_turn() {
        let mut chat = Transcript::default();
        chat.join(&json!({"running": false, "pending": []}), &[], None);
        let info = || running(json!([waiting("one", "started"), waiting("two", "started")]));
        follow(&mut chat, &[starts("id-one", ""), delta(0, 0, "Hi"), info(), info()]);
        assert_eq!(items(&chat), [Item::User("one\n\ntwo".into()), assistant("Hi")]);
        // Only the stored rows say whether it can be sent again.
        assert!(!chat.is_question && chat.is_stale);
    }

    /// The start of a turn as Hermes says it since 1.1.1, with the message that it answers.
    fn starts_with(name: &str, text: &str, files: &[&str]) -> Event {
        let mut payload = json!({"turn_id": "t", "user_submission_id": name});
        if !text.is_empty() {
            payload["user_text"] = text.into();
        }
        if !files.is_empty() {
            payload["user_attachment_refs"] = files.into();
        }
        Event { message: Some(format!("id-{name}")), ..event("message.start", payload) }
    }

    /// How often these words of the user are in the chat and in the queue.
    fn count(chat: &Transcript, words: &str) -> usize {
        let shown = chat.entries().iter().map(|it| &it.item).chain(chat.queued.iter().map(|it| &it.item));
        let is_it = |item: &&Item| match item {
            Item::User(text) | Item::Said(text) => refs::split_message(text).1 == words,
            _ => false,
        };
        shown.filter(is_it).count()
    }

    fn orders<T: Clone>(all: &[T]) -> Vec<Vec<T>> {
        if all.is_empty() {
            return vec![Vec::new()];
        }
        let with = |index: usize| {
            let mut rest = all.to_vec();
            let first = rest.remove(index);
            orders(&rest).into_iter().map(move |rest| [vec![first.clone()], rest].concat())
        };
        (0..all.len()).flat_map(with).collect()
    }

    fn idle() -> Transcript {
        let mut chat = Transcript::default();
        chat.join(&json!({"running": false, "pending": []}), &[], None);
        chat
    }

    #[test]
    fn a_message_of_another_app_is_shown_when_its_turn_starts() {
        let files = ["@image:/srv/cat.png", "@file:`/srv/a b.pdf`"];
        let start = starts_with("one", "Look at\nthis", &files);
        let mut chat = idle();
        assert_eq!(chat.apply(&start), [Change::Added]);
        let live = Item::Said(format!("Look at\nthis\n\n{}\n{}", files[0], files[1]));
        assert_eq!(items(&chat), std::slice::from_ref(&live));
        // A question of Hermes has it above, so nothing has to be read for that. Its row isn't known yet.
        assert!(!chat.misses_question && chat.is_stale && !chat.is_question);
        assert_eq!(chat.last_question(), None);
        let started = running(json!([waiting("one", "started")]));
        follow(&mut chat, &[delta(0, 0, "Hi"), started.clone(), started, turn_ends()]);
        assert_eq!((items(&chat)[0].clone(), items(&chat).len()), (live.clone(), 2));
        assert_eq!((chat.last_question(), chat.is_stale), (None, true));
        // The row looks the same, and can be sent again.
        let text = "Look at\nthis\n\n@image:/srv/cat.png\n@file:`/srv/a b.pdf`\n[screenshot]";
        let row =
            json!({"role": "user", "row_id": 1, "text": text, "display_metadata": {"submission_id": "one"}});
        chat.replace(&[row, json!({"role": "assistant", "text": "Done"})]);
        let Item::Said(live) = live else { panic!() };
        let (_, stored) = chat.last_question().unwrap();
        assert_eq!(refs::split_message(stored), refs::split_message(&live));
        assert_eq!(items(&chat).len(), 2);
        // A message can have only files, and names some of them itself.
        let mut chat = idle();
        chat.apply(&starts_with("one", "", &files[..1]));
        assert_eq!(items(&chat), [Item::Said(files[0].into())]);
        let mut chat = idle();
        chat.apply(&starts_with("one", "@image:`/srv/cat.png`\n\nThis", &files[..1]));
        assert_eq!(items(&chat), [Item::Said("@image:`/srv/cat.png`\n\nThis".into())]);
    }

    /// An older Hermes sends nothing of the message, and the new one says if only the stored row has it.
    #[test]
    fn a_message_that_does_not_come_with_the_start_is_read_later() {
        let known = json!({"user_submission_id": "one"});
        let late = json!({"user_submission_id": "one", "user_prompt_deferred": true});
        let mut batch = late.clone();
        batch["user_prompt_batch"] = true.into();
        // Hermes doesn't send these together. If it did, the words would not be all of it.
        let mut odd = batch.clone();
        odd["user_text"] = "one".into();
        for payload in [json!({}), json!({"user_text": null}), known, late, batch, odd] {
            let start = Event { message: Some("id-one".into()), ..event("message.start", payload) };
            let mut chat = idle();
            assert_eq!(chat.apply(&start), []);
            assert!(chat.misses_question && chat.is_stale && !chat.is_question);
            follow(&mut chat, &[delta(0, 0, "Hi"), running(json!([waiting("one", "started")]))]);
            assert_eq!(items(&chat), [Item::User("one".into()), assistant("Hi")]);
            // One that is sent here waits until Hermes says that the turn is its own.
            let mut chat = sending();
            assert_eq!(chat.apply(&start), [Change::Removed(0)]);
            assert_eq!((items(&chat).len(), queue(&chat)), (0, vec![("one", None)]));
            assert_eq!(chat.accepted("one", "id-one"), [Change::Added]);
            assert_eq!((items(&chat), chat.queued.len()), (vec![Item::User("one".into())], 0));
        }
    }

    /// Hermes says the same with its queue, with the start of the turn and with the answer to the app.
    #[test]
    fn a_sent_message_is_there_once_in_every_order() {
        #[derive(Clone, Debug)]
        enum Step {
            Event(Event),
            Answer,
        }
        let steps = [
            Step::Event(running(json!([waiting("one", "queued")]))),
            Step::Event(starts_with("one", "one", &["@image:/srv/cat.png"])),
            Step::Event(running(json!([waiting("one", "started")]))),
            Step::Answer,
        ];
        for order in orders(&steps) {
            // It is the only one, or waits for the turn before it.
            for is_queued in [false, true] {
                let mut chat = if is_queued { working() } else { idle() };
                if is_queued {
                    chat.entries.clear();
                }
                let own = "@image:`key/cat.png`\n\none";
                chat.send("one", own.into(), 1.);
                if is_queued {
                    chat.apply(&turn_ends());
                }
                for step in &order {
                    match step {
                        Step::Event(event) => follow(&mut chat, std::slice::from_ref(event)),
                        Step::Answer => _ = chat.accepted("one", "id-one"),
                    }
                    assert_eq!(count(&chat, "one"), 1, "{step:?} of {order:?}");
                }
                let is_own = |item: &Item| *item == Item::User(own.into());
                assert_eq!(items(&chat).iter().filter(|it| is_own(it)).count(), 1, "{order:?}");
                assert!(chat.queued.is_empty() && chat.is_question, "{order:?}");
            }
        }
    }

    #[test]
    fn the_same_words_from_two_apps_are_two_messages() {
        let queued = |name: &str, status: &str| {
            let mut row = waiting(name, status);
            row["text"] = "Go on".into();
            row
        };
        let steps = [
            running(json!([queued("other", "queued")])),
            starts_with("other", "Go on", &[]),
            running(json!([queued("other", "started"), queued("own", "queued")])),
        ];
        // Hermes never sends an older queue after a newer one.
        let is_sent = |order: &Vec<Event>| {
            let mut queues = order.iter().filter(|it| it.kind == "session.info");
            queues.next().is_some_and(|it| it.payload == steps[0].payload)
        };
        for order in orders(&steps).into_iter().filter(is_sent) {
            for place in 0..=steps.len() {
                let mut chat = idle();
                chat.send("own", "Go on".into(), 1.);
                let mut has_other = false;
                for (index, event) in order.iter().enumerate() {
                    if index == place {
                        chat.accepted("own", "id-own");
                    }
                    follow(&mut chat, std::slice::from_ref(event));
                    // Before its turn starts, only the queue can say that there is another one.
                    has_other |=
                        event.kind == "message.start" || event.payload["pending"][0]["status"] == "queued";
                    assert_eq!(
                        count(&chat, "Go on"),
                        1 + usize::from(has_other),
                        "{place} {index} {order:?}"
                    );
                }
                chat.accepted("own", "id-own");
                assert_eq!((items(&chat).len(), chat.queued.len()), (1, 1));
                // The own one is next.
                follow(&mut chat, &[turn_ends(), starts_with("own", "Go on", &[])]);
                assert_eq!((count(&chat, "Go on"), chat.queued.len()), (2, 0));
            }
        }
    }

    /// The queue of Hermes has only the words of a message that waits.
    #[test]
    fn a_message_of_another_app_gets_its_files_when_it_leaves_the_queue() {
        let mut chat = idle();
        chat.apply(&event("session.info", json!({"running": false, "pending": [waiting("one", "queued")]})));
        chat.apply(&starts_with("one", "one", &["@image:/srv/cat.png"]));
        assert_eq!(items(&chat), [Item::User("one\n\n@image:/srv/cat.png".into())]);
        assert!(chat.queued.is_empty() && chat.is_question && !chat.is_stale);
    }

    #[test]
    fn a_start_that_comes_twice_shows_nothing_twice() {
        let start = starts_with("one", "one", &[]);
        // It is of another app, or was sent here.
        for mut chat in [idle(), sending()] {
            follow(&mut chat, &[start.clone(), delta(0, 0, "Hi"), start.clone()]);
            assert_eq!((count(&chat, "one"), chat.is_stale, chat.misses_question), (1, true, false));
        }
        // The turn starts while the chat is read, and the rows have the message already.
        let row =
            json!({"role": "user", "row_id": 1, "text": "one", "display_metadata": {"submission_id": "one"}});
        for is_own in [false, true] {
            let mut chat = if is_own { sending() } else { idle() };
            chat.replace(std::slice::from_ref(&row));
            chat.join(&json!({"running": false, "pending": []}), &[], None);
            follow(&mut chat, &[start.clone(), running(json!([waiting("one", "started")]))]);
            assert_eq!((count(&chat, "one"), items(&chat).len()), (1, 1), "{is_own}");
        }
        // The start is among the events that Hermes repeats.
        let mut chat = idle();
        chat.replace(&[row]);
        chat.join(&json!({"running": true, "pending": []}), &[start, delta(0, 0, "Hi")], None);
        assert_eq!(items(&chat), [Item::User("one".into()), assistant("Hi")]);
    }

    /// Without its name, nobody can tell whose message it is.
    #[test]
    fn a_message_without_a_name_is_not_taken_for_one_of_another_app() {
        let mut start = starts_with("one", "one", &[]);
        start.payload["user_submission_id"] = Value::Null;
        let mut chat = sending();
        chat.apply(&start);
        assert_eq!((count(&chat, "one"), chat.misses_question), (1, true));
        chat.accepted("one", "id-one");
        assert_eq!((items(&chat), chat.queued.len()), (vec![Item::User("one".into())], 0));
        let mut chat = idle();
        chat.apply(&start);
        assert_eq!(items(&chat), [Item::Said("one".into())]);
    }

    #[test]
    fn a_failed_turn_of_another_app_can_be_tried_again_once_it_is_stored() {
        let mut end = stops_at_limit(1);
        end.payload["persisted_turn"] = Value::Null;
        let mut chat = idle();
        follow(&mut chat, &[starts_with("one", "one", &[]), end]);
        assert!(!open(&chat).unwrap().can_retry() && chat.last_question().is_none());
        let failed = open(&chat).unwrap();
        let mut marker = stored_failure(2, limit());
        marker["display_metadata"] = Value::Null;
        chat.replace(&[question(1, "one"), marker]);
        let stored = open(&chat).unwrap();
        assert!(stored.can_retry() && chat.last_question().is_some());
        assert_eq!((stored.kind, stored.resets_at), (failed.kind, failed.resets_at));
    }

    /// Another app can make Hermes tell its queue after it took the messages, and before the turn starts.
    #[test]
    fn a_message_waits_until_its_turn_starts() {
        let started = |mut row: Value| {
            row["status"] = "started".into();
            row
        };
        let mut chat = working();
        chat.send("two", "@file:a two".into(), 2.);
        chat.apply(&running(json!([wake(), waiting("two", "queued")])));
        chat.apply(&event("message.complete", json!({"text": "1", "status": "complete"})));
        let info = running(json!([started(wake()), started(waiting("two", "queued"))]));
        chat.apply(&info);
        assert_eq!(chat.queued.len(), 2);
        chat.apply(&starts("id-wake", ""));
        assert_eq!(chat.queued.len(), 1);
        chat.apply(&info);
        assert_eq!(items(&chat)[2..], [news(&long_message()), Item::Said("@file:a two".into())]);
        assert!(chat.queued.is_empty());
    }

    /// The turn can end before Hermes says what it answered.
    #[test]
    fn a_turn_that_was_not_told_is_read_again() {
        for is_told in [true, false] {
            let mut chat = sending();
            chat.accepted("one", "id-one");
            chat.apply(&starts("id-one", ""));
            if is_told {
                chat.apply(&running(json!([waiting("one", "started")])));
            }
            chat.apply(&event("message.complete", json!({"text": "1", "status": "complete"})));
            assert_eq!(chat.is_stale, !is_told);
        }
    }

    #[test]
    fn an_error_belongs_to_one_lost_turn() {
        let error = |chat: &Transcript| chat.lost.as_ref().and_then(|it| it.error.clone());
        let one = json!([lost("one", Some(3))]);
        let mut held = one.clone();
        held[0]["detached_hold"] = json!({"remaining_s": 1.});
        let mut chat = Transcript::default();
        chat.apply(&info(one.clone()));
        chat.dismiss_failed("id-one", "No.".into());
        // The chat is read again after an error.
        chat.join(&json!({"pending": one}), &[], None);
        assert_eq!(error(&chat).unwrap(), "No.");
        chat.apply(&info(json!([lost("two", Some(4))])));
        assert_eq!(error(&chat), None);
        chat.dismiss_failed("id-one", "No.".into());
        assert_eq!(error(&chat), None);
        // It is over once the turn was held.
        chat.apply(&info(one.clone()));
        chat.dismiss_failed("id-one", "No.".into());
        chat.apply(&info(held));
        chat.dismiss_failed("id-one", "No.".into());
        assert_eq!(error(&chat), None);
        chat.apply(&info(one));
        assert_eq!(error(&chat), None);
    }

    #[test]
    fn failures_are_shown() {
        let mut chat = Transcript::default();
        chat.send("one", "one".into(), 1.);
        chat.send_failed("one", "No.".into());
        assert_eq!((chat.phase, &items(&chat)[1]), (Phase::Idle, &Item::Error("No.".into())));
        chat.send("two", "two".into(), 1.);
        chat.apply(&event("message.start", json!({})));
        chat.apply(&event("message.complete", json!({"text": "Out of credits", "status": "error"})));
        assert_eq!(items(&chat)[3], Item::Error("Out of credits".into()));
    }

    #[test]
    fn asks_and_settles() {
        let mut chat = Transcript::default();
        chat.send("hi", "hi".into(), 1.);
        chat.apply(&event("message.start", json!({})));
        let ask = json!({"kind": "approval", "prompt_id": "p", "execution_generation": 7, "command": "rm x",
            "description": "deletes", "choices": ["once", "deny"]});
        chat.apply(&event("approval.request", ask.clone()));
        chat.apply(&event("approval.request", ask));
        assert_eq!(chat.prompts.len(), 1);
        assert_eq!(chat.prompts[0].choices, ["once", "deny"]);
        assert_eq!(chat.activity(true).unwrap(), "Waiting for your answer");
        chat.apply(&event("approval.settled", json!({"prompt_id": "p"})));
        assert_eq!(chat.activity(true).unwrap(), "Thinking");
    }

    fn approval(extra: Value) -> Prompt {
        let mut value = json!({"kind": "approval", "prompt_id": "p", "execution_generation": 7,
            "command": "rm x", "description": "Why: tea", "choices": ["once", "session", "always", "deny"]});
        value.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        Prompt::parse(&value).unwrap()
    }

    fn schedule(jobs: Value) -> Prompt {
        approval(json!({"approval_kind": "schedule", "jobs": jobs}))
    }

    fn two_jobs() -> Value {
        json!([{"index": 2, "name": " ", "summary": "Tea\nat five"}, {"index": 1, "name": "News", "summary": "Daily"}])
    }

    #[test]
    fn reads_what_an_approval_is_for() {
        let command = PromptKind::Approval {
            command: "rm x".into(),
            description: "Why: tea".into(),
            facts: Vec::new(),
        };
        for extra in
            [json!({}), json!({"approval_kind": "network"}), json!({"approval_kind": "new", "jobs": []})]
        {
            assert_eq!(approval(extra).kind, command);
        }
        let kind = |is_edit, jobs| PromptKind::Schedule { text: "Why: tea".into(), is_edit, jobs };
        assert_eq!(approval(json!({"approval_kind": "schedule"})).kind, kind(false, Some(vec![])));
        assert_eq!(approval(json!({"approval_kind": "schedule_edit"})).kind, kind(true, Some(vec![])));
        let job = |index, label: &str| Job { index, label: label.into() };
        let jobs = vec![job(1, "News"), job(2, "Tea at five")];
        assert_eq!(schedule(two_jobs()).kind, kind(false, Some(jobs)));
        let good = json!({"index": 1, "name": "News"});
        let broken = [
            json!([]),
            json!("News"),
            json!([good, {"name": "Tea"}]),
            json!([good, {"index": "2", "name": "Tea"}]),
            json!([good, {"index": 2.5, "name": "Tea"}]),
            json!([good, {"index": -2, "name": "Tea"}]),
            json!([good, {"index": 2}]),
            json!([good, good]),
            json!([good, null]),
        ];
        for jobs in broken {
            assert_eq!(schedule(jobs.clone()).kind, kind(false, None), "{jobs}");
        }
    }

    #[test]
    fn an_approval_names_routines_only_if_hermes_listed_them() {
        let unticked =
            |jobs: &[(&str, u64)]| jobs.iter().map(|(id, index)| (id.to_string(), *index)).collect();
        let (none, all) = (unticked(&[]), unticked(&[("p", 1), ("p", 2)]));
        let edit = approval(json!({"approval_kind": "schedule_edit", "choices": ["once", "deny"]}));
        for prompt in [approval(json!({})), edit, schedule(Value::Null)] {
            for choice in ["once", "session", "always", "deny"] {
                assert_eq!(prompt.approval(choice, &all), Some(json!({"choice": choice})));
            }
        }
        let (several, broken) = (schedule(two_jobs()), schedule(json!([{"name": "Tea"}])));
        for choice in ["once", "session", "always"] {
            let include = |jobs: Value| Some(json!({"choice": choice, "include": jobs}));
            assert_eq!(several.approval(choice, &none), include(json!([1, 2])));
            assert_eq!(several.approval(choice, &unticked(&[("p", 1)])), include(json!([2])));
            // What was unticked for another prompt, or isn't there, changes nothing.
            assert_eq!(several.approval(choice, &unticked(&[("q", 1), ("p", 3)])), include(json!([1, 2])));
            assert_eq!(several.approval(choice, &all), None);
            assert_eq!(broken.approval(choice, &none), None);
        }
        for prompt in [several, broken] {
            assert_eq!(prompt.approval("deny", &none), Some(json!({"choice": "deny"})));
            assert_eq!(prompt.approval("deny", &all), Some(json!({"choice": "deny"})));
        }
        // Without a text, nobody knows what it is.
        for extra in [json!({}), json!({"jobs": two_jobs()}), json!({"approval_kind": "schedule_edit"})] {
            let mut value = json!({"approval_kind": "schedule", "description": " \n"});
            value.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
            let prompt = approval(value);
            assert_eq!(prompt.approval("once", &none), None);
            assert_eq!(prompt.approval("deny", &none), Some(json!({"choice": "deny"})));
        }
    }

    #[test]
    fn unticked_routines_stay_when_the_prompt_comes_again() {
        let ask = |id: &str| {
            json!({"kind": "approval", "approval_kind": "schedule", "prompt_id": id, "execution_generation": 7,
                "description": "Schedule these 2 jobs", "choices": ["once", "deny"], "jobs": two_jobs()})
        };
        let unticked = BTreeSet::from([("p".to_owned(), 1)]);
        let included =
            |chat: &Transcript| chat.prompts[0].approval("once", &unticked).unwrap()["include"].clone();
        let mut chat = working();
        for _ in 0..2 {
            chat.apply(&event("approval.request", ask("p")));
            assert_eq!((chat.prompts.len(), included(&chat)), (1, json!([2])));
        }
        chat.join(&json!({"running": true, "prompts": [ask("p")]}), &[], None);
        assert_eq!((chat.prompts.len(), included(&chat)), (1, json!([2])));
        chat.apply(&event("approval.settled", json!({"prompt_id": "p"})));
        chat.apply(&event("approval.request", ask("q")));
        assert_eq!(included(&chat), json!([1, 2]));
    }

    #[test]
    fn says_what_became_of_new_routines() {
        let status = |kind: &str, text: &str, seq| Event {
            seq,
            ..event("status.update", json!({"kind": kind, "text": text}))
        };
        let outcome = status("schedule_outcome", "Saved: News\n· Could not be saved: Tea", 5);
        let line = Item::Notice("Saved: News · Could not be saved: Tea".into());
        let count = |chat: &Transcript| items(chat).iter().filter(|item| **item == line).count();
        assert!(outcome.is_about_routines() && !status("lifecycle", "Trying again", 5).is_about_routines());
        let is_about = |name: &str| event("tool.complete", json!({"name": name})).is_about_routines();
        assert!(is_about("cronjob_manage") && !is_about("terminal"));
        let mut chat = working();
        chat.apply(&delta(0, 0, "Hello"));
        // It waits for the end of the reply, and comes only once.
        assert_eq!(chat.apply(&outcome), []);
        assert_eq!(chat.apply(&outcome), []);
        chat.apply(&event("message.complete", json!({"text": "Hello", "status": "complete"})));
        assert_eq!(items(&chat)[1..], [assistant("Hello"), line.clone()]);
        // Hermes doesn't store it, but can send it again when the chat is read again.
        let rows = [json!({"role": "user", "text": "hi", "timestamp": 1.})];
        chat.take_missed(std::slice::from_ref(&outcome), &rows);
        chat.replace(&rows);
        assert_eq!(count(&chat), 1);
        let mut joined = Transcript::default();
        joined.take_missed(std::slice::from_ref(&outcome), &rows);
        joined.replace(&rows);
        joined.join(&json!({"running": true}), std::slice::from_ref(&outcome), None);
        assert_eq!(count(&joined), 1);
        // The same can happen in a later turn, and any other status is none of the messages.
        chat.apply(&Event { seq: 9, ..outcome.clone() });
        chat.apply(&status("schedule_outcome", " ", 10));
        chat.apply(&status("lifecycle", "Trying again", 11));
        assert_eq!((count(&chat), items(&chat).len()), (2, 3));
    }

    #[test]
    fn asks_for_secrets() {
        let request = |id: &str, method: &str, params: Value| Event {
            kind: REQUEST.into(),
            payload: json!({"id": id, "method": method, "params": params}),
            ..Event::default()
        };
        let mut chat = working();
        let sudo = request("srq-1", "sudo", json!({"command": "pacman -Syu"}));
        chat.apply(&sudo);
        chat.apply(&sudo);
        chat.apply(&request("srq-2", "vault.save_login", json!({"site": "example.com"})));
        // Another app may know what to do with this one.
        chat.apply(&request("srq-3", "device.exec", json!({})));
        let kinds: Vec<_> = chat.prompts.iter().map(|it| it.kind.clone()).collect();
        assert_eq!(
            kinds,
            [
                PromptKind::Secret(Secret::Sudo { command: "pacman -Syu".into() }),
                PromptKind::Secret(Secret::Login { site: "example.com".into(), origin: String::new() }),
            ]
        );
        let cancel = |id: &str, reason: &str| event("request.cancel", json!({"id": id, "reason": reason}));
        assert_eq!(chat.apply(&cancel("srq-1", "resolved")), []);
        assert_eq!(chat.apply(&cancel("srq-2", "timeout")), [Change::Added]);
        // It was answered here already.
        assert_eq!(chat.apply(&cancel("srq-2", "timeout")), []);
        assert!(chat.prompts.is_empty());
        let open =
            json!([{"id": "srq-4", "method": "secret", "params": {"env_var": "KEY", "prompt": "The key"}}]);
        chat.join(&json!({"running": true, "open_requests": open}), &[], None);
        assert_eq!(chat.prompts[0].id, "srq-4");
    }

    /// Hermes asks again for a password after a lost connection, but never for this computer.
    #[test]
    fn a_lost_connection_ends_only_the_questions_for_the_computer() {
        let mut chat = working();
        assert!(!chat.forget_commands());
        for (id, method) in [("srq-1", "sudo"), ("srq-2", "device.authorize"), ("srq-3", "device.authorize")]
        {
            let payload = json!({"id": id, "method": method, "params": {"tool": "terminal", "detail": "ls"}});
            chat.apply(&Event { kind: REQUEST.into(), payload, ..Event::default() });
        }
        assert!(chat.forget_commands() && !chat.forget_commands());
        let left = chat.prompts.iter().map(|it| it.id.as_str()).collect::<Vec<_>>();
        assert_eq!(left, ["srq-1"]);
    }

    #[test]
    fn a_command_can_wait_longer_than_the_turn() {
        let request = |id: &str, method: &str| Event {
            kind: REQUEST.into(),
            payload: json!({"id": id, "method": method, "params": {"tool": "terminal", "detail": "ls"}}),
            ..Event::default()
        };
        let ends = [
            event("message.complete", json!({"text": "Done.", "status": "complete"})),
            event("error", json!({"message": "No."})),
            event("session.info", json!({"running": false})),
        ];
        for end in ends {
            let mut chat = working();
            chat.apply(&request("srq-1", "sudo"));
            chat.apply(&request("srq-2", "device.authorize"));
            chat.apply(&end);
            let waiting: Vec<_> = chat.prompts.iter().map(|it| it.id.as_str()).collect();
            assert_eq!((waiting, chat.phase), (vec!["srq-2"], Phase::Idle));
            chat.apply(&event("request.cancel", json!({"id": "srq-2", "reason": "interrupted"})));
            assert!(chat.prompts.is_empty());
        }
    }

    #[test]
    fn reads_stored_rows() {
        let mut chat = Transcript::default();
        chat.replace(&[
            json!({"role": "user", "text": "hi", "timestamp": 5.5}),
            json!({"role": "user", "text": "secret", "display_kind": "hidden"}),
            json!({"role": "assistant", "text": "", "reasoning": "hm"}),
            json!({"role": "tool", "name": "t", "context": "a\nb", "args": {"n": 1}, "tool_call_id": "a",
                "labels": [{"text": "Look up"}]}),
            json!({"role": "user", "text": "raw", "display_kind": "async", "display_metadata": {"display_text": "Job done"}}),
            json!({"role": "system", "text": "long", "row_kind": "compaction"}),
        ]);
        let shown = items(&chat);
        assert_eq!(shown[..2], [Item::User("hi".into()), Item::Thinking("hm".into())]);
        let Item::Tool(tool) = &shown[2] else { panic!() };
        assert_eq!(
            (tool.name.as_str(), tool.summary.as_str(), tool.detail.as_str()),
            ("Look up", "a b", "n: 1")
        );
        assert_eq!(shown[3], Item::Notice("Job done".into()));
        assert_eq!(shown.len(), 5);
        let first = chat.entries()[0].key;
        assert_eq!(chat.prepend(&[json!({"role": "user", "text": "older"})]), 1);
        assert_eq!(chat.entries()[1].key, first);
    }

    #[test]
    fn shows_what_a_person_wrote_elsewhere() {
        let row = |known: Value| json!({"role": "user", "text": "one\ntwo", "display_kind": "internal_notification", "display_metadata": known});
        let mut chat = Transcript::default();
        chat.replace(&[
            row(json!({"presentation": "user"})),
            row(json!({"presentation": "notice"})),
            // Hermes 1.0.8 doesn't say who wrote it.
            row(Value::Null),
        ]);
        let shown = items(&chat);
        assert_eq!(shown[0], Item::Said("one\ntwo".into()));
        assert!(!shown[1..].iter().any(|item| matches!(item, Item::Said(_) | Item::User(_))), "{shown:?}");
    }

    #[test]
    fn reads_tool_results() {
        let row = |content: Value| json!({"role": "tool", "name": "terminal", "tool_call_id": "a", "content": content});
        let mut chat = Transcript::default();
        chat.replace(&[
            row(json!("{\"output\": \"a\\nb\\n\", \"exit_code\": 0, \"error\": null}")),
            row(json!("{\"output\": \"\", \"exit_code\": 2, \"error\": \"no file\"}")),
            row(json!("{\"success\": false}")),
            row(json!("error: plain text")),
        ]);
        let tools: Vec<_> = chat
            .entries()
            .iter()
            .map(|entry| match &entry.item {
                Item::Tool(tool) => (tool.state, tool.detail.as_str()),
                other => panic!("{other:?}"),
            })
            .collect();
        assert_eq!(tools[0], (ToolState::Done, "a\nb"));
        assert_eq!(tools[1].0, ToolState::Failed);
        assert!(tools[1].1.contains("error: no file") && tools[1].1.contains("exit_code: 2"));
        assert_eq!(tools[2], (ToolState::Failed, "success: false"));
        assert_eq!(tools[3], (ToolState::Done, "error: plain text"));
    }

    #[test]
    fn shows_the_result_of_a_background_task() {
        let result = |id: &str, text: &str| event(RESULT, json!({"task_id": id, "text": text}));
        let title = |text: &str| Item::Notice(format!("Background task {text}"));
        let mut chat = working();
        chat.apply(&delta(0, 0, "Hel"));
        // It doesn't break the reply that is being written.
        assert_eq!(chat.apply(&result("bg-1", "42")), []);
        chat.apply(&delta(0, 3, "lo"));
        let changes = chat.apply(&event("message.complete", json!({"text": "Hello", "status": "complete"})));
        assert_eq!(changes, [Change::Updated(1), Change::Added, Change::Added]);
        assert_eq!(items(&chat)[1..], [assistant("Hello"), title("finished"), assistant("42")]);
        assert_eq!(chat.apply(&result("bg-1", "42")), []);
        chat.apply(&result("bg-2", "error: no model"));
        assert_eq!(items(&chat)[4..], [title("failed"), Item::Error("no model".into())]);
        // Hermes doesn't store them, so they stay when the rows are read again.
        let later = crate::ago::now() + 60.;
        chat.replace(&[
            json!({"role": "user", "text": "one", "timestamp": 1.}),
            json!({"role": "user", "text": "two", "timestamp": later}),
        ]);
        assert_eq!(items(&chat).len(), 6);
        assert_eq!((&items(&chat)[2], &items(&chat)[5]), (&assistant("42"), &Item::User("two".into())));
    }

    #[test]
    fn a_result_does_not_repeat_the_reply_before_it() {
        let mut chat = working();
        chat.apply(&event("message.interim", json!({"text": "Hello"})));
        chat.apply(&event(RESULT, json!({"task_id": "bg-1", "text": "42"})));
        chat.apply(&event("message.complete", json!({"text": "Hello", "status": "complete"})));
        assert_eq!(items(&chat).iter().filter(|item| **item == assistant("Hello")).count(), 1);
    }

    #[test]
    fn shows_results_that_came_without_a_connection() {
        let result = |id: &str| event(RESULT, json!({"task_id": id, "text": id}));
        let snapshot = json!({"running": false, "prompts": [], "pending": []});
        let rows = [
            json!({"role": "user", "text": "one", "timestamp": 1.}),
            json!({"role": "assistant", "text": "first", "timestamp": 2.}),
            json!({"role": "user", "text": "two", "timestamp": 3.}),
            json!({"role": "assistant", "text": "second", "timestamp": 4.}),
        ];
        let mut chat = Transcript::default();
        chat.replace(&rows[..2]);
        // One came before the next turn, and one after it.
        let events = [result("a"), result("b"), event("message.start", json!({})), result("c")];
        chat.take_missed(&events, &rows);
        chat.replace(&rows);
        chat.join(&snapshot, &[], Some(3.));
        let texts = |chat: &Transcript| {
            let texts = items(chat).into_iter().filter_map(|item| match item {
                Item::User(text) | Item::Assistant(text) => Some(text),
                _ => None,
            });
            texts.collect::<Vec<_>>().join(" ")
        };
        assert_eq!(texts(&chat), "one first a b two second c");
        // The rows can be the same as before, and an event can come again.
        chat.take_missed(&[result("c"), result("d")], &rows);
        chat.join(&snapshot, &[], Some(3.));
        assert_eq!(texts(&chat), "one first a b two second c d");
    }

    /// The chat is opened while Hermes writes, and the finished tool call is already stored.
    #[test]
    fn joins_a_running_turn() {
        let mut chat = Transcript::default();
        chat.replace(&[
            json!({"role": "user", "text": "hi", "timestamp": 5.5}),
            json!({"role": "tool", "name": "t", "tool_call_id": "a"}),
        ]);
        let events = [
            event("message.complete", json!({"text": "old", "status": "complete"})),
            event("message.start", json!({"turn_id": "t"})),
            event("tool.start", json!({"tool_id": "a", "name": "t"})),
            event("tool.complete", json!({"tool_id": "a", "name": "t"})),
            event("tool.start", json!({"tool_id": "b", "name": "u"})),
            delta(0, 0, "Hel"),
        ];
        let snapshot = json!({"running": true, "execution_generation": 3, "prompts": [], "pending": []});
        chat.join(&snapshot, &events, Some(5.5));
        assert_eq!(items(&chat).len(), 4);
        chat.apply(&delta(0, 3, "lo"));
        assert_eq!(items(&chat)[3], assistant("Hello"));
        assert_eq!((chat.started_at, chat.is_stale), (Some(5.5), true));
        assert_eq!(chat.activity(true).unwrap(), "Running u");
    }

    #[test]
    fn a_stored_reply_shows_once_while_hermes_waits() {
        let ask = json!({"kind": "approval", "prompt_id": "p", "execution_generation": 3,
            "approval_kind": "schedule", "description": "Tea", "choices": ["once", "deny"]});
        let snapshot =
            json!({"running": true, "execution_generation": 3, "prompts": [ask.clone()], "pending": []});
        let events = [event("message.start", json!({"turn_id": "t"})), delta(0, 0, "\nHello\n")];
        let mut chat = Transcript::default();
        chat.replace(&[json!({"role": "user", "text": "hi"}), json!({"role": "assistant", "text": "Hello"})]);
        chat.join(&snapshot, &events, None);
        assert_eq!(items(&chat), [Item::User("hi".into()), assistant("Hello")]);
        chat.apply(&event("message.complete", json!({"text": "Hello", "status": "complete"})));
        assert_eq!(items(&chat).len(), 2);
        // The message of another app is only in the stored rows, so they have to be read for it.
        chat.apply(&event("message.start", json!({"turn_id": "u"})));
        assert!(chat.misses_question);
        chat.join(&snapshot, &events, None);
        assert!(!chat.misses_question);
        // What was sent here is there already.
        chat.apply(&event("message.complete", json!({"text": "Hello", "status": "complete"})));
        chat.send("two", "two".into(), 1.);
        chat.apply(&event("message.start", json!({"turn_id": "v"})));
        assert!(!chat.misses_question);
    }

    const LIMIT: f64 = 4_000_000_000.;

    fn limit() -> Value {
        json!({"layer": "provider", "code": "rate_limit", "retryable": true, "provider": "anthropic", "resets_at": LIMIT})
    }

    /// How a turn ends at a limit. `row` is the number of the message of the user.
    fn stops_at_limit(row: i64) -> Event {
        let turn = json!({"user_row_id": row, "complete": true, "row_ids": [row, row + 1]});
        let error = json!({"text": "HTTP 429", "status": "error", "outcome": "failed", "error_surface": limit(),
            "billing": {"provider_label": "Anthropic"}, "failure_reason": "rate_limit", "persisted_turn": turn});
        event("message.complete", error)
    }

    fn question(row: i64, text: &str) -> Value {
        json!({"role": "user", "text": text, "row_id": row, "timestamp": 1.})
    }

    fn stored_failure(row: i64, surface: Value) -> Value {
        json!({"role": "assistant", "text": "Your request was not processed.", "display_kind": "failed_turn",
            "row_id": row, "timestamp": 2., "display_metadata": {"error": "HTTP 429", "error_surface": surface}})
    }

    fn stopped(row: i64) -> Transcript {
        let mut chat = Transcript::default();
        chat.send("a", "@file:`/a.txt`\n\nRead it".into(), 1.);
        chat.apply(&event("message.start", json!({"turn_id": "t"})));
        chat.apply(&stops_at_limit(row));
        chat.apply(&event("session.info", json!({"running": false, "pending": []})));
        chat
    }

    fn open(chat: &Transcript) -> Option<Failure> {
        chat.open_failure().map(|(_, failure)| failure.clone())
    }

    #[test]
    fn a_limit_stays_open_until_it_is_tried_again() {
        let mut chat = stopped(4);
        let failure = open(&chat).unwrap();
        assert!(failure.is_limit() && failure.text == "HTTP 429");
        assert_eq!(
            failure.turn,
            Turn { row: Some(4), rows: vec![4, 5], is_question: true, ..Turn::default() }
        );

        // The user tries again, which forgets the message and sends it with its files, once.
        chat.rewind();
        assert!(chat.entries().is_empty());
        chat.send("b", "@file:`/a.txt`\n\nRead it".into(), 2.);
        assert_eq!((open(&chat), chat.entries().len()), (None, 1));
        chat.apply(&event("message.start", json!({"turn_id": "u"})));
        assert_eq!(open(&chat), None, "nothing can be sent while Hermes works");

        // The second limit.
        chat.apply(&stops_at_limit(8));
        assert_eq!(open(&chat).unwrap().turn.row, Some(8));
        assert_eq!(chat.entries().len(), 2);

        // It works at last.
        chat.rewind();
        chat.send("c", "Read it".into(), 3.);
        chat.apply(&event("message.start", json!({"turn_id": "v"})));
        chat.apply(&event("message.complete", json!({"text": "Done.", "status": "complete"})));
        assert_eq!(items(&chat), [Item::User("Read it".into()), assistant("Done.")]);
    }

    #[test]
    fn what_comes_after_a_failure_closes_it() {
        let mut chat = stopped(4);
        chat.send("b", "Another one".into(), 2.);
        assert_eq!(open(&chat), None);
        chat.apply(&event("message.start", json!({"turn_id": "u"})));
        chat.apply(&event("message.complete", json!({"text": "Yes.", "status": "complete"})));
        assert_eq!(open(&chat), None);

        // A result of a task in the background is no reply.
        let mut chat = stopped(4);
        chat.apply(&event(RESULT, json!({"task_id": "bg", "text": "Done"})));
        assert!(open(&chat).is_some());
        // Neither is what became of new routines.
        let outcome = json!({"kind": "schedule_outcome", "text": "Saved: News"});
        chat.apply(&event("status.update", outcome));
        assert!(items(&chat).contains(&Item::Notice("Saved: News".into())) && open(&chat).is_some());

        // The message of another app starts a turn, whose words are only in the stored rows.
        chat.apply(&event("message.start", json!({"turn_id": "u"})));
        assert_eq!(open(&chat), None);
        chat.apply(&stops_at_limit(9));
        assert!(!open(&chat).unwrap().turn.is_question && chat.is_stale);
        chat.replace(&[question(9, "From my phone"), stored_failure(10, limit())]);
        assert!(open(&chat).unwrap().turn.is_question);
    }

    #[test]
    fn a_failed_turn_of_hermes_itself_is_not_the_users() {
        let mut chat = stopped(4);
        chat.apply(&event("message.start", json!({"turn_id": "u", "display_text": "A command finished"})));
        chat.apply(&stops_at_limit(9));
        assert!(!open(&chat).unwrap().turn.is_question);
        let wake = json!({"role": "user", "text": "[wake]", "row_id": 9, "display_kind": "process_complete"});
        chat.replace(&[question(4, "Hi"), wake, stored_failure(10, limit())]);
        assert!(!open(&chat).unwrap().turn.is_question);
        // The message before the failure isn't shown, and the one that is has its answer.
        let reply = json!({"role": "assistant", "text": "Hello."});
        chat.replace(&[question(4, "Hi"), reply, stored_failure(10, limit())]);
        assert!(!open(&chat).unwrap().turn.is_question);
    }

    #[test]
    fn stored_rows_have_the_failure_too() {
        let tool = json!({"role": "tool", "name": "terminal", "tool_call_id": "a", "content": "{}"});
        let mut chat = Transcript::default();
        chat.replace(&[question(4, "Hi"), tool, stored_failure(6, limit())]);
        let failure = open(&chat).unwrap();
        assert_eq!(
            failure.turn,
            Turn { row: Some(4), is_question: true, has_worked: true, ..Turn::default() }
        );
        assert_eq!(failure.text, "HTTP 429\n\nYour request was not processed.");
        assert_eq!(failure.resets_at, Some(LIMIT));

        // Another error is shown as it is, and an older Hermes only says that something went wrong.
        let refused = json!({"layer": "provider", "code": "format_error", "retryable": false});
        chat.replace(&[question(4, "Hi"), stored_failure(6, refused)]);
        assert!(matches!(&items(&chat)[1], Item::Error(text) if text.starts_with("HTTP 429")));
        let mut old = stored_failure(6, Value::Null);
        old["display_metadata"] = Value::Null;
        chat.replace(&[question(4, "Hi"), old]);
        assert_eq!(items(&chat)[1], Item::Notice("Your request was not processed.".into()));
        assert_eq!(open(&chat), None);
    }

    /// The connection was lost, and the chat is read again.
    #[test]
    fn a_failure_keeps_what_is_not_stored() {
        let mut chat = stopped(4);
        let mut stored = stored_failure(5, limit());
        chat.replace(&[question(4, "Hi"), stored.clone()]);
        let failure = open(&chat).unwrap();
        assert_eq!(failure.label.as_deref(), Some("Anthropic"));
        assert_eq!(chat.entries().len(), 2);
        stored["display_metadata"] = Value::Null;
        chat.replace(&[question(4, "Hi"), stored]);
        assert_eq!((open(&chat), chat.entries().len()), (Some(failure.clone()), 2));
        // After a part of the reply, Hermes stores nothing about the failure.
        chat.replace(&[question(4, "Hi"), reply(5, "I'll")]);
        let turn = Turn { has_written: true, ..failure.turn.clone() };
        assert_eq!((open(&chat), chat.entries().len()), (Some(failure.of(turn)), 3));
        // Another app tries it again, and says so. Its own events don't take anything away twice.
        assert!(!chat.forget(3) && chat.forget(4) && !chat.forget(4));
        assert!(chat.entries().is_empty());
        // Or it did so meanwhile.
        chat.replace(&[question(7, "Hi"), json!({"role": "assistant", "text": "Hello."})]);
        assert_eq!((open(&chat), chat.entries().len()), (None, 2));
    }

    fn reply(row: i64, text: &str) -> Value {
        json!({"role": "assistant", "text": text, "row_id": row, "timestamp": 3.})
    }

    /// Hermes doesn't list the messages that it writes to itself, only its replies to them.
    #[test]
    fn an_old_failure_stays_above_a_later_reply() {
        let mut chat = stopped(4);
        chat.apply(&event("message.start", json!({"turn_id": "u"})));
        chat.apply(&event("message.complete", json!({"text": "The build is done.", "status": "complete"})));
        assert!(chat.is_stale && open(&chat).is_none());
        let rows = [question(4, "Hi"), stored_failure(5, limit()), reply(8, "The build is done.")];
        for _ in 0..2 {
            chat.replace(&rows);
            assert_eq!((open(&chat), chat.has_failed(), chat.entries().len()), (None, false, 3));
            let Item::Failure(failure) = &chat.entries()[1].item else { panic!("it is gone") };
            assert_eq!(failure.label.as_deref(), Some("Anthropic"));
        }
        // The same if Hermes stored nothing about the failure, since a part of the reply was there.
        let mut chat = stopped(4);
        chat.replace(&[question(4, "Hi"), reply(5, "I'll"), reply(8, "The build is done.")]);
        assert_eq!((open(&chat), chat.entries().len()), (None, 4));
        assert!(matches!(chat.entries()[2].item, Item::Failure(_)), "it belongs to the first reply");
    }

    /// The turn has more rows than were read, so the message isn't among them.
    #[test]
    fn a_long_turn_keeps_its_message() {
        let tool = json!({"role": "tool", "name": "terminal", "tool_call_id": "a", "content": "{}"});
        let mut chat = stopped(4);
        chat.replace(&[tool.clone(), stored_failure(5, limit())]);
        let turn = open(&chat).unwrap().turn;
        assert!(turn.is_question && turn.row == Some(4));
        let mut chat = stopped(4);
        chat.replace(&[tool, stored_failure(9, limit())]);
        assert!(!open(&chat).unwrap().turn.is_question, "it is another failure");
    }

    #[test]
    fn the_rows_say_whose_turn_failed() {
        // The app joined while the turn ran, and Hermes stores nothing after a part of a reply.
        let mut chat = Transcript::default();
        chat.join(&json!({"running": true, "pending": []}), &[], None);
        chat.apply(&event(
            "message.delta",
            json!({"turn_id": "t", "segment": 1, "offset": 0, "text": "I'll"}),
        ));
        chat.apply(&stops_at_limit(4));
        assert!(!open(&chat).unwrap().turn.is_question);
        chat.replace(&[question(4, "Hi"), reply(5, "I'll")]);
        assert!(open(&chat).unwrap().turn.is_question);
    }

    /// Hermes refused the turn before its agent began, so it names no row.
    #[test]
    fn a_failure_without_a_row_stays_after_a_lost_connection() {
        let failed = |chat: &mut Transcript| {
            chat.send("a", "@file:`/a.txt`\n\nRead it".into(), 1.);
            let error = json!({"text": "HTTP 429", "status": "error", "error_surface": limit()});
            chat.apply(&event("message.complete", error));
        };
        let mut marker = stored_failure(5, limit());
        marker["display_metadata"] = Value::Null;
        let mut chat = Transcript::default();
        failed(&mut chat);
        chat.replace(&[question(4, "@file:/a.txt\n\nRead it"), marker.clone()]);
        let failure = open(&chat).unwrap();
        assert!(failure.is_limit() && failure.turn.is_question);
        assert_eq!((failure.turn.row, chat.entries().len()), (Some(4), 2));
        // Somebody wrote something else, or a reply came.
        for rows in [
            vec![question(6, "Something else"), marker.clone()],
            vec![question(4, "Read it"), marker.clone(), reply(8, "Hello.")],
            vec![question(4, "Read it"), reply(8, "Hello.")],
        ] {
            let mut chat = Transcript::default();
            failed(&mut chat);
            chat.replace(&rows);
            assert_eq!((open(&chat), chat.entries().len()), (None, rows.len()));
        }
    }

    #[test]
    fn a_result_stays_when_the_message_before_it_is_sent_again() {
        let mut chat = stopped(4);
        chat.apply(&event(RESULT, json!({"task_id": "bg", "text": "Done"})));
        assert_eq!(chat.entries().len(), 4);
        chat.rewind();
        assert_eq!(items(&chat), [Item::Notice("Background task finished".into()), assistant("Done")]);
        chat.send("b", "Read it".into(), 2.);
        assert_eq!(chat.entries().len(), 3);
    }

    /// Hermes says that the turn failed, but the reply is there, up to the limit of the model.
    #[test]
    fn a_reply_that_was_cut_off_is_not_thrown_away() {
        let mut chat = working();
        chat.apply(&event(
            "message.delta",
            json!({"turn_id": "t", "segment": 1, "offset": 0, "text": "One, two"}),
        ));
        let surface = json!({"layer": "provider", "code": "truncated", "retryable": true});
        let turn = json!({"user_row_id": 4, "row_ids": [4, 5]});
        let end =
            json!({"text": "Cut off", "status": "error", "error_surface": surface, "persisted_turn": turn});
        chat.apply(&event("message.complete", end));
        let failure = open(&chat).unwrap();
        assert!(!failure.can_retry() && failure.turn.has_written);
    }

    #[test]
    fn only_a_failed_turn_can_be_forgotten() {
        let ask = || question(4, "Hi");
        let tool = || json!({"role": "tool", "name": "terminal", "tool_call_id": "a", "content": "{}"});
        let failed = |row| stored_failure(row, limit());
        let is_free = |rows: &[Value]| has_only_failed(rows, &[]);
        assert!(is_free(&[ask()]) && is_free(&[ask(), failed(5)]));
        assert!(is_free(&[ask(), tool(), tool(), failed(9)]), "steps are no answer");
        // What Hermes said before it used a tool, also with one more step that said nothing.
        assert!(is_free(&[ask(), reply(5, "I'll look."), tool(), failed(7)]));
        assert!(is_free(&[ask(), reply(5, "I'll look."), tool(), tool(), failed(9)]));
        // A turn that isn't listed may have begun after the answer.
        assert!(!is_free(&[ask(), reply(5, "Hello."), tool(), failed(9)]));
        assert!(has_only_failed(&[ask(), reply(5, "I'll look."), tool(), failed(9)], &[4, 5, 9]));
        // Something came after the failure, or there is an answer.
        for more in [reply(8, "The build is done."), tool(), failed(8)] {
            assert!(!has_only_failed(&[ask(), failed(5), more], &[4, 5]));
        }
        assert!(!is_free(&[ask(), reply(5, "Hello.")]) && !is_free(&[ask(), reply(5, "Hello."), failed(8)]));
        assert!(has_only_failed(&[ask(), reply(5, "I'll")], &[4, 5]));
        assert!(!has_only_failed(&[ask(), reply(5, "I'll"), reply(8, "Done.")], &[4, 5]));
        // The user added something, which isn't in the message.
        let steer = json!({"role": "user", "text": "Hurry", "row_id": 6, "display_kind": "steer"});
        assert!(!is_free(&[ask(), tool(), steer, failed(8)]));
    }

    /// Hermes stores what it read for a message behind its words.
    #[test]
    fn shows_a_stored_message_without_what_hermes_read_for_it() {
        let read = "see @file:a.rs\n\n--- Attached Context ---\n\n\u{1f4c4} @file:a.rs (4 tokens)\n```rust\nfn a() {}\n```";
        let mut chat = Transcript::default();
        chat.replace(&[question(1, read)]);
        assert_eq!(items(&chat), [Item::User("see @file:a.rs".into())]);
    }

    #[test]
    fn finds_a_message_by_what_the_app_called_it() {
        let mut row = question(4, "Hi");
        assert!(!is_submission(&row, "a"));
        row["display_metadata"] = json!({"submission_id": "a", "submission_ids": ["a", "b"]});
        assert!(is_submission(&row, "a") && is_submission(&row, "b") && !is_submission(&row, "c"));
    }

    /// Hermes tries again within the turn, so there is nothing for the user to do.
    #[test]
    fn says_that_hermes_tries_again() {
        let mut chat = working();
        let thinks = |text: &str| event("thinking.delta", json!({"text": text}));
        chat.apply(&thinks("(⌐■_■) pondering..."));
        assert_eq!(chat.activity(true).unwrap(), "Thinking");
        chat.apply(&thinks("⏳ rate limited — retrying in 8s (attempt 1/3)"));
        assert_eq!(chat.activity(false).unwrap(), "Rate limited — retrying in 8s (attempt 1/3)");
        assert_eq!(chat.open_failure(), None);
        chat.apply(&thinks(""));
        assert_eq!(chat.activity(true).unwrap(), "Thinking");
        chat.apply(&event("status.update", json!({"kind": "fallback", "text": "Switched to model B"})));
        chat.apply(&thinks(""));
        assert_eq!(chat.activity(true).unwrap(), "Switched to model B");
    }
}
