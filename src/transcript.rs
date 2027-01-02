//! What a chat shows, built from stored rows and then kept up to date by the gateway's live events.
//! It knows nothing of the UI or of the connection.

mod connection;
mod continued;
mod dm;
mod edited;
mod learned;
mod prompt;
mod prompted;
mod queue;
mod routine;
mod stored;
mod unsure;

use crate::{
    ago::now,
    commands,
    dm::Letter,
    failure::{self, Failure, Turn},
    goal,
    ids::{AdmissionId, ChatId, RequestId, SubmissionId},
    kanban::Notice,
    quote::Quote,
    refs,
    routines::saved::Call,
};
pub use connection::{Action, Answer, Connection, Field, Kind, State, Step, Target, answer, go_on};
use continued::{Moved, next_chat};
pub use dm::Ended;
use dm::of_hermes;
use edited::Edited;
pub use edited::Fate;
use learned::LEARNED;
pub use prompt::{FileChange, Prompt, PromptKind, Secret};
use queue::is_pushed;
pub use queue::{Lost, Queued};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet, VecDeque};
use stored::{SUMMARIZED, live_message, notice, said, task, with_files};
pub use stored::{
    has_news, has_only_failed, is_own, is_submission, is_summary, last_question, last_row, last_user_message,
    questions, quote,
};
pub use unsure::Unsure;

/// The most text that a tool call shows when it is open, in bytes.
const MAX_DETAIL: usize = 16 * 1024;

/// The kind of the event that a request of the gateway becomes.
pub const REQUEST: &str = "server.request";

/// The kind of the event with the result of a task in the background.
const RESULT: &str = "background.complete";

/// The kind of the event that says that Hermes gave up on sending the events of a chat.
pub const GAP: &str = "session.replay_gap";

/// One live event of the gateway.
#[derive(Clone, Debug, Default)]
pub struct Event {
    pub kind: String,
    pub session_id: ChatId,
    /// Counts a chat's events.
    pub seq: u64,
    /// The turn that a stop or an answer is for.
    pub generation: Option<u64>,
    /// The message that the turn answers, as the gateway calls it.
    pub message: Option<AdmissionId>,
    pub payload: Value,
}

impl Event {
    pub fn parse(params: &Value) -> Self {
        Self {
            kind: string(params, "type").to_owned(),
            session_id: ChatId::new(string(params, "session_id")),
            seq: params["seq"].as_u64().unwrap_or(0),
            generation: params["execution_generation"].as_u64(),
            message: params["admission_id"].as_str().map(AdmissionId::new),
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

/// Why a turn needs the user.
#[derive(Clone, Debug, PartialEq)]
pub enum Need {
    Answer(RequestId),
    /// Hermes may not have finished it.
    Lost,
    Failure,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Item {
    User(String),
    /// What the user wrote too, but what isn't the same if it is sent again, such as the call of a skill.
    Said(String),
    /// Another agent wrote it to this one, which answers it like a message of the user.
    Letter(Box<Letter>),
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
    /// A task on the kanban board has ended that this chat handed out.
    Task(Box<Notice>),
    /// Processes in the background have ended, of which some can have brought the answers of other agents.
    Ended(Box<Ended>),
    /// Hermes goes on in this chat, and the message before it is there.
    Continued(ChatId),
    Error(String),
    /// A provider refused the sign-in that Hermes has for it.
    Refused {
        provider: String,
        text: String,
    },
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
    /// What it did to a routine, which task it handed out, or whom it wrote to.
    pub call: Option<Box<Call>>,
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
    /// Hermes' number for the stored row that it is from, once that is known.
    pub row: Option<i64>,
    /// What it answers, if the user replied to one message.
    pub quote: Option<Quote>,
    /// It isn't part of the turn before it, whether what began its own turn is shown or not.
    pub is_start: bool,
}

/// A message that the running turn has read. Hermes lists it until the turn ends, and only then says whether that is
/// true.
struct Taken {
    message: Queued,
    /// The key of its entry, unless that comes from the stored rows.
    entry: Option<u64>,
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
    /// When the entry with this key was written, in seconds since the Unix epoch, as far as that is known.
    times: HashMap<u64, f64>,
    pub phase: Phase,
    pub prompts: Vec<Prompt>,
    pub queued: VecDeque<Queued>,
    /// The messages that the running turn has read, as long as Hermes lists them.
    taken: Vec<Taken>,
    /// The one that the user changes.
    edited: Option<Edited>,
    /// Those that were changed, by what the gateway called them, with what came in their place.
    replaced: Vec<(AdmissionId, Queued)>,
    /// What the stored rows of the last turn have of such messages. Each is between two line breaks.
    stored: Vec<String>,
    /// Another app stopped a turn and the messages after it, until someone resumes them.
    pub is_paused: bool,
    pub lost: Option<Lost>,
    /// The message that is sent and whose turn hasn't started, with the key of its entry.
    sending: Option<(Queued, u64)>,
    /// What the gateway calls the message that the last turn answers.
    turn: Option<AdmissionId>,
    /// What the app that sent the last message calls it, as far as that is known, with the key of its entry. Hermes can
    /// say after the rows have it that its turn starts, or say so twice.
    asked: Option<(SubmissionId, u64)>,
    /// The last turn answers a message of the user that is shown.
    is_question: bool,
    /// It answers news of Hermes too.
    has_news: bool,
    /// The running turn is a run of a loop and answers nobody, as far as Hermes said what it is.
    pub is_run: bool,
    /// Where the running turn began, if this app saw that.
    begun: Option<Begun>,
    /// The gateway tells its queue, and so what it calls a message before the turn of that message starts.
    has_queue: bool,
    /// The next entry isn't part of the turn that the last one belongs to, as far as anybody knows.
    begins: bool,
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
    /// The calls for a message to another agent that Hermes refused. The stored messages don't say it.
    refused: HashSet<String>,
    /// The first turn that Hermes can start after the user went back to an earlier message. What comes of one before it
    /// is late.
    restored: Option<u64>,
    /// The results of tasks in the background that went with the messages after that one.
    dropped: HashSet<String>,
    /// What the messages answer that this app has sent, since the queue of Hermes doesn't say it.
    quotes: HashMap<SubmissionId, Quote>,
    /// The messages that Hermes took to another chat.
    moved: Moved,
    /// The notices about tasks that have no answer for another reason than that the agent had nothing to say.
    pub unsure: Vec<Unsure>,
    /// The key of the notice whose turn may be the running one, which the app joined without seeing its start.
    may_run: Option<u64>,
    /// The last question about connecting apps that is over. An older state of the chat can still have it.
    connected: Option<RequestId>,
}

/// What a task in the background had to say, which was started with `/bg` in another app, what became of new
/// routines or of connecting apps, what Hermes learned, or what a command said. Hermes sends it once and doesn't store it.
struct BackgroundResult {
    id: String,
    /// When it came, in seconds since the Unix epoch.
    at: f64,
    /// The stored row that it comes after, if that is known. The clock of the machine can differ.
    after: Option<i64>,
    items: Vec<Item>,
    /// The key of its last entry, if it is shown.
    shown: Option<u64>,
    /// It is one line that belongs to the turn before it.
    is_part: bool,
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

    /// When the entry with this key was written.
    pub fn time_of(&self, key: u64) -> Option<f64> {
        self.times.get(&key).copied()
    }

    fn set_time(&mut self, key: u64, time: Option<f64>) {
        match time.filter(|it| *it > 0.) {
            Some(time) => _ = self.times.insert(key, time),
            None => _ = self.times.remove(&key),
        }
    }

    /// Whether no later text of Hermes belongs to the turn of the entry at this index.
    pub fn is_last_text(&self, index: usize) -> bool {
        let later = self.entries.iter().skip(index + 1);
        let mut turn = later.take_while(|it| !it.is_start && !it.item.is_message());
        !turn.any(|it| matches!(it.item, Item::Assistant(_)))
    }

    /// The entry that Hermes writes in now, whose text can end anywhere.
    pub fn open_reply(&self) -> Option<u64> {
        let index = self.segment.as_ref()?.entry?;
        Some(self.entries.get(index)?.key)
    }

    fn push_result(&mut self, result: &mut BackgroundResult) {
        let first = self.entries.len();
        let begins = self.begins;
        for item in result.items.clone() {
            self.push(item);
        }
        self.entries.iter_mut().skip(first).take(1).for_each(|entry| entry.is_start = !result.is_part);
        self.begins = begins && result.is_part;
        let keys: Vec<_> = self.entries.iter().skip(first).map(|entry| entry.key).collect();
        keys.into_iter().for_each(|key| self.set_time(key, Some(result.at)));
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
        let mut turns = rows.iter().rev().filter(|row| stored::begins_turn(row));
        let mut at = now();
        let mut missed = Vec::new();
        // The turn after the one that they are about can have run already.
        let mut lessons = Vec::new();
        for event in events.iter().rev() {
            match event.kind.as_str() {
                "message.start" => {
                    at = turns.next().and_then(|row| row["timestamp"].as_f64()).unwrap_or(0.);
                    missed.extend(lessons.drain(..).map(|it| (it, at)));
                }
                "message.complete" | "error" => missed.extend(lessons.drain(..).map(|it| (it, at))),
                LEARNED => lessons.push(event),
                RESULT | connection::UPDATE => missed.push((event, at)),
                _ if event.is_outcome() => missed.push((event, at)),
                _ => {}
            }
        }
        missed.extend(lessons.into_iter().map(|it| (it, at)));
        for (event, at) in missed.into_iter().rev() {
            match event.kind.as_str() {
                LEARNED => self.learned_before(event, at),
                connection::UPDATE => self.missed_connection(&event.payload, at),
                _ => self.take_result(event, at),
            }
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

    /// Adds a line about what came of something, after `rows`, which are the last ones of the chat. Its time is one of
    /// theirs, since the clock of the machine can differ.
    pub fn add_note(&mut self, text: String, rows: &[Value]) {
        let last = rows.iter().filter_map(|row| row["timestamp"].as_f64()).reduce(f64::max);
        let at = last.map_or_else(now, f64::next_up);
        self.add_result(String::new(), vec![Item::Notice(text)], at);
    }

    /// Adds what a command said, which Hermes doesn't store. It comes after a reply that is being written.
    pub fn add_output(&mut self, command: String, text: String) -> Vec<Change> {
        let item =
            if text.is_empty() { Item::Notice("It said nothing".into()) } else { Item::Assistant(text) };
        self.add_result(String::new(), vec![notice(&command), item], now());
        self.show_results()
    }

    /// Shows what came besides the events.
    pub fn show_news(&mut self) -> Vec<Change> {
        self.show_results()
    }

    /// Whether something waits until a reply is written.
    pub fn has_hidden_results(&self) -> bool {
        self.results.iter().any(|it| it.shown.is_none() && !it.is_part)
    }

    /// The event of a result can come twice.
    fn add_result(&mut self, id: String, items: Vec<Item>, at: f64) {
        if !id.is_empty() && (self.dropped.contains(&id) || self.results.iter().any(|it| it.id == id)) {
            return;
        }
        let index = self.results.partition_point(|it| it.at <= at);
        let result = BackgroundResult { id, at, after: None, items, shown: None, is_part: false };
        self.results.insert(index, result);
    }

    /// Adds a line that belongs to the turn before it.
    fn add_part(&mut self, id: String, item: Item, at: f64) {
        self.add_result(id.clone(), vec![item], at);
        self.results.iter_mut().filter(|it| it.id == id).for_each(|it| it.is_part = true);
    }

    /// Takes over what Hermes waits for.
    pub fn take_prompts(&mut self, snapshot: &Value) {
        let connection = self.open_connection(&snapshot["pending_connection"]);
        // Hermes doesn't repeat commands for this computer, and nobody else can answer them.
        self.prompts.retain(Prompt::is_command);
        self.prompts.extend(list(&snapshot["prompts"]).filter_map(Prompt::parse));
        let requests = list(&snapshot["open_requests"]).filter_map(Prompt::parse_request);
        self.prompts.extend(requests.filter(|it| !it.is_command()));
        self.prompts.extend(connection);
    }

    /// Takes the state of a chat that was just opened. `events` are those of its running turn, as far as
    /// the gateway still has them.
    pub fn join(&mut self, snapshot: &Value, events: &[Event], last_user_message: Option<f64>) {
        self.generation = snapshot["execution_generation"].as_u64();
        // It can be another Hermes now, or a copy from before.
        self.restored.take_if(|first| self.generation.is_none_or(|it| it < *first));
        self.take_prompts(snapshot);
        (self.turn, self.begun) = (None, None);
        (self.misses_question, self.is_run) = (false, false);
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
        // What Hermes learned is about the turn before.
        for event in events[start..].iter().filter(|event| event.kind != LEARNED) {
            turn.apply(event);
        }
        // What is open belongs to a notice or a letter only if that surely began this turn. Its message may not be stored yet.
        let has_start = events.iter().any(|event| event.kind == "message.start");
        self.may_run = self.last_notice().filter(|_| !has_start).map(|entry| entry.key);
        let has_box = |entry: &&Entry| matches!(entry.item, Item::Task(_) | Item::Letter(_));
        let last = self.entries.iter().rev().find(|entry| entry.is_start).filter(has_box);
        self.begins = last.is_none_or(|last| turn.entries.first().is_none_or(|it| it.item != last.item));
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

    /// Takes over whether a turn runs and what waits, and leaves the entries where they are. The stored rows have to be
    /// read later.
    pub fn catch_up(&mut self, snapshot: &Value) -> Vec<Change> {
        let payload = json!({"running": snapshot["running"], "pending": snapshot["pending"]});
        let changes = self.apply(&Event { kind: "session.info".into(), payload, ..Event::default() });
        (self.is_stale, self.begins) = (true, true);
        changes
    }

    /// Remembers what a message answers that is about to go out.
    pub fn set_quote(&mut self, submission: &SubmissionId, quote: Option<Quote>) {
        match quote {
            Some(quote) => _ = self.quotes.insert(submission.clone(), quote),
            None => _ = self.quotes.remove(submission),
        }
    }

    /// What a message of the queue answers, if this app has sent it.
    pub fn quote_of(&self, submission: &SubmissionId) -> Option<&Quote> {
        self.quotes.get(submission)
    }

    /// The entry that is the newest one is this message.
    fn quote_newest(&mut self, submission: &SubmissionId) {
        let quote = self.quotes.get(submission).cloned();
        let newest = self.entries.iter_mut().rev().find(|entry| entry.key == self.next_key);
        newest.into_iter().for_each(|entry| entry.quote = quote.clone());
    }

    /// Shows a message that the user sends. It waits if a turn is running or lost, or others wait already.
    pub fn send(&mut self, submission: &SubmissionId, text: String, now: f64) -> Vec<Change> {
        self.send_message(Queued::new(submission, text), now)
    }

    /// The same for a command that Hermes makes a longer message of. Only what the user typed is shown.
    pub fn send_command(&mut self, submission: &SubmissionId, text: String, now: f64) -> Vec<Change> {
        self.send_message(Queued::command(submission, text), now)
    }

    fn send_message(&mut self, message: Queued, now: f64) -> Vec<Change> {
        if self.phase != Phase::Idle || self.lost.is_some() || !self.queued.is_empty() {
            self.queued.push_back(message);
            return Vec::new();
        }
        self.phase = Phase::Sending;
        self.started_at = Some(now);
        self.begins = true;
        let change = self.push(message.item.clone());
        self.quote_newest(&message.submission);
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
            // These were about what is gone.
            let is_gone =
                |it: &mut BackgroundResult| it.is_part && it.shown.is_some_and(|key| gone.contains(&key));
            self.dropped.extend(self.results.extract_if(.., is_gone).map(|result| result.id));
            let results = self.results.iter_mut();
            results.for_each(|result| _ = result.shown.take_if(|key| gone.contains(key)));
        }
        self.segment = None;
        self.thinking = None;
        // What a task in the background had to say is no answer to the message.
        self.show_results();
    }

    /// Forgets the message at `index`, which is the row `row` of Hermes, with all that came after it. `next` is the first
    /// turn that Hermes can start then. The results of tasks in the background go too, since they were about what is
    /// gone.
    pub fn restore(&mut self, index: usize, row: i64, next: Option<u64>) {
        let mut gone = self.entries.split_off(index.min(self.entries.len()));
        // Hermes shows the summary of a compressed chat after the messages that it still has, but wrote it before them.
        self.entries.extend(gone.extract_if(.., |entry| entry.row.is_some_and(|it| it < row)));
        let is_gone = |result: &mut BackgroundResult| gone.iter().any(|it| result.shown == Some(it.key));
        self.dropped.extend(self.results.extract_if(.., is_gone).map(|result| result.id));
        (self.segment, self.thinking, self.status) = (None, None, None);
        self.restored = next;
        self.show_results();
    }

    /// Whether an event is about a turn that Hermes has forgotten since.
    fn is_late(&self, event: &Event) -> bool {
        let kind = event.kind.as_str();
        let is_content = matches!(kind, "error" | "status.update" | "thinking.delta")
            || ["message.", "reasoning.", "tool."].iter().any(|it| kind.starts_with(it));
        is_content && event.generation.zip(self.restored).is_some_and(|(it, first)| it < first)
    }

    /// Whether the user can go back to the message at `index`: it is only what the user wrote, and Hermes has it itself,
    /// not only the summary of a compressed chat.
    pub fn can_restore(&self, index: usize) -> bool {
        let Some(entry) = self.entries.get(index).filter(|it| matches!(it.item, Item::User(_))) else {
            return false;
        };
        let is_summary = |it: &Entry| matches!(&it.item, Item::Notice(text) if text == SUMMARIZED);
        let mut summaries = self.entries.iter().enumerate().filter(|(_, it)| is_summary(it));
        // Hermes writes what it keeps once more after the summary, and shows it where it was.
        summaries.all(|(place, it)| match it.row.zip(entry.row) {
            Some((summary, row)) => summary <= row,
            None => place < index,
        })
    }

    /// Whether the message at `index` is the first one of the user here.
    pub fn is_first_question(&self, index: usize) -> bool {
        let is_question = |entry: &Entry| matches!(entry.item, Item::User(_) | Item::Said(_));
        !self.entries.iter().take(index).any(is_question)
    }

    /// The words of the message at `index`, and of each one of the user after it.
    pub fn words_from(&self, index: usize) -> Vec<String> {
        let words = self.entries.iter().skip(index).filter_map(|entry| match &entry.item {
            Item::User(text) | Item::Said(text) => Some(refs::split_message(text).1),
            _ => None,
        });
        words.collect()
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
        let is_shown = begun.is_shown;
        // The start of a turn for a goal or a loop says nothing about it.
        if let [row] = rows[..]
            && !is_shown
            && goal::is_own_turn(string(row, "input_id"))
        {
            let change = self.insert(self.reply_place(), Queued::parse(row).item);
            (self.misses_question, self.is_stale) = (false, true);
            if let Some(begun) = &mut self.begun {
                (begun.last, begun.is_shown) = (Some(self.next_key), true);
            }
            return vec![change];
        }
        if self.has_news || count == rows.len() {
            return Vec::new();
        }
        let own = |row: &Value| self.queued.iter().find(|it| &*it.submission == string(row, "input_id"));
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
            Some(turn) => row["admission_id"] == **turn,
            None => *index == 0,
        };
        let is_there = |row: &(usize, &&Value)| {
            begun.is_shown && is_first(row) || begun.others.iter().any(|it| it == string(row.1, "input_id"))
        };
        let missing = rows.iter().enumerate().filter(|row| !is_there(row)).map(|(_, row)| *row);
        let missing = missing.collect::<Vec<_>>();
        let words = |row: &&Value| {
            let own = self.queued.iter().find(|it| &*it.submission == string(row, "input_id"));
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
        let index = self.entries.iter().rposition(|entry| entry.item.is_message())?;
        match &self.entries[index].item {
            Item::User(text) => Some((index, text)),
            _ => None,
        }
    }

    /// Whether the last message is one that Hermes made of a command, or joined from several.
    pub fn ends_with_command(&self) -> bool {
        let mut entries = self.entries.iter().rev();
        let last = entries.find(|entry| entry.item.is_message());
        last.is_some_and(|entry| matches!(entry.item, Item::Said(_)))
    }

    /// Whether nothing waits but turns of a goal or a loop. Its own line says that it goes on.
    pub fn begins_by_itself(&self) -> bool {
        !self.is_paused && self.queued.iter().all(|it| goal::is_own_turn(&it.submission))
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
        self.end().is_some_and(|(_, item)| item.is_failure())
    }

    /// The key of the entry that the chat stopped at, and the provider that didn't answer, if Hermes says which.
    pub fn failed_provider(&self) -> Option<(u64, &str)> {
        let (index, item) = self.end()?;
        let provider = match item {
            Item::Failure(failure) => failure.provider.as_deref()?,
            Item::Refused { provider, .. } => provider,
            _ => return None,
        };
        Some((self.entries[index].key, provider))
    }

    /// The last entry of the last turn, if none goes on. What is said about it, or by a task in the background,
    /// isn't part of it.
    fn end(&self) -> Option<(usize, &Item)> {
        let mut entries = self.entries.iter().enumerate().rev().filter(|_| self.phase == Phase::Idle);
        let is_notice = |item: &Item| item.is_notice();
        let is_part = |entry: &Entry| !is_notice(&entry.item) && !self.is_result(entry);
        entries.find(|(_, entry)| is_part(entry)).map(|(index, entry)| (index, &entry.item))
    }

    /// Follows a live event, and returns what it changed in the entries.
    pub fn apply(&mut self, event: &Event) -> Vec<Change> {
        if self.is_late(event) {
            return Vec::new();
        }
        let mut changes = self.follow(event);
        changes.extend(self.show_results());
        if matches!(&*event.kind, "message.start" | "tool.complete") {
            changes.extend(self.match_answers().into_iter().map(Change::Updated));
        }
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
        // The last turn is over, also if the start of the next one got lost.
        self.begins |= self.phase == Phase::Idle;
        match event.kind.as_str() {
            "message.start" => self.start(event.message.as_ref(), payload),
            "message.delta" => self.reply_delta(payload),
            "message.interim" => self.reply_part_ends(payload),
            // A message that never had a turn, such as a cancelled one. The current turn goes on.
            "message.complete" if event.generation.is_none() && payload["outcome"].is_string() => {
                self.cancelled(&AdmissionId::new(string(payload, "admission_id")))
            }
            "message.complete" => self.complete(payload, event.message.as_ref()),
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
                let id = RequestId::new(string(payload, "id"));
                let is_open = self.prompts.iter().any(|it| it.id == id);
                self.settle(&id);
                match is_open && string(payload, "reason") == "timeout" {
                    true => vec![self.push(Item::Notice("Hermes went on without your answer".into()))],
                    false => Vec::new(),
                }
            }
            "approval.settled" | "clarify.settled" => {
                self.settle(&RequestId::new(string(payload, "prompt_id")));
                Vec::new()
            }
            connection::REQUEST => {
                self.ask_connection(payload);
                Vec::new()
            }
            connection::UPDATE => {
                self.follow_connection(payload);
                Vec::new()
            }
            LEARNED => self.learn(event),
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

    pub fn settle(&mut self, prompt: &RequestId) {
        self.prompts.retain(|it| it.id != *prompt);
    }

    /// Whether Hermes works on the turn that the last entry belongs to, and doesn't wait for the user in it.
    pub fn works_on_last(&self) -> bool {
        let waits = self.asks() || self.lost.is_some();
        self.phase == Phase::Working && !self.begins && !waits
    }

    /// Whether Hermes waits for the user, and not only for something that the user agreed to.
    pub fn asks(&self) -> bool {
        self.prompts.iter().any(Prompt::needs_user)
    }

    /// Why the last turn needs the user, with the place of an entry of it.
    pub fn need(&self) -> Option<(usize, Need)> {
        let last = self.entries.len().checked_sub(1).filter(|_| !self.begins);
        let waits = match (self.prompts.iter().find(|it| it.needs_user()), &self.lost) {
            (Some(prompt), _) => Some(Need::Answer(prompt.id.clone())),
            (None, Some(_)) => Some(Need::Lost),
            (None, None) => None,
        };
        let failed =
            || self.end().filter(|(_, item)| item.is_failure()).map(|(index, _)| (index, Need::Failure));
        last.zip(waits).or_else(failed)
    }

    /// The questions for this computer that wait.
    pub fn commands(&self) -> Vec<RequestId> {
        self.prompts.iter().filter(|it| it.is_command()).map(|it| it.id.clone()).collect()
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
        if self.asks() {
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

    /// Whether the user sees the message that an app sent under this name, in the queue or as the last one, or where it
    /// went.
    pub fn has(&self, submission: &SubmissionId) -> bool {
        let is_waiting = self.queued.iter().any(|it| it.submission == *submission);
        is_waiting || self.has_asked(submission) || self.is_elsewhere(submission)
    }

    /// The words of the last message, if an app sent it under this name.
    fn asked_text(&self, submission: &SubmissionId) -> Option<&str> {
        let (_, key) = self.asked.as_ref().filter(|it| it.0 == *submission)?;
        match &self.entries.iter().find(|entry| entry.key == *key)?.item {
            Item::User(text) | Item::Said(text) => Some(text),
            _ => None,
        }
    }

    /// Whether the last message is the one that an app sent under this name.
    fn has_asked(&self, submission: &SubmissionId) -> bool {
        let asked = self.asked.as_ref().filter(|it| it.0 == *submission);
        asked.is_some_and(|(_, key)| self.entries.iter().any(|entry| entry.key == *key))
    }

    /// A turn starts, which answers the message that the gateway calls `id`. If that is one of Hermes itself,
    /// `payload` can say in a few words what it is about. If a person wrote it, it can have the message.
    fn start(&mut self, id: Option<&AdmissionId>, payload: &Value) -> Vec<Change> {
        let mut changes = Vec::new();
        let card = string(payload, "display_text");
        let live = live_message(payload);
        // What the app that sent it calls it. An older gateway doesn't say that.
        let submission = live
            .as_ref()
            .map(|_| SubmissionId::new(string(payload, "user_submission_id")))
            .filter(|it| !it.is_empty());
        let submission = submission.as_ref();
        self.edited_starts(id, submission);
        if let Some(message) = id.and_then(|id| self.give_back(id, &mut changes)) {
            self.queued.push_front(message);
        }
        self.taken.clear();
        self.stored.clear();
        // What the user sent has no card. If the gateway told its queue, it also told its name for a message.
        let is_user = card.is_empty();
        let is_named = |own: &Queued| match (own.id.as_deref(), id, submission) {
            (_, _, Some(submission)) if own.submission == *submission => true,
            (Some(own), Some(id), _) => *own == **id,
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
        self.turn = id.cloned();
        self.phase = Phase::Working;
        self.segment = None;
        self.thinking = None;
        self.status = None;
        self.is_question = true;
        self.has_news = false;
        self.begins = true;
        self.begun = None;
        self.misses_question = false;
        if is_sending {
            let last = self.sending.take().map(|(_, key)| key);
            self.asked = submission.cloned().zip(last);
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
        // The queue doesn't say what a message of another app answers, and here only its rows do.
        let own = queued.as_ref().map(|it| it.submission.clone());
        let is_quoted = queued.as_ref().is_some_and(Queued::may_have_quote);
        let is_late = payload["user_prompt_deferred"] == true;
        let is_known = own.as_ref().is_none_or(|it| self.quotes.contains_key(it));
        self.is_stale |= !is_known && (is_quoted || is_late);
        let items = match queued {
            _ if is_there => {
                self.is_stale = true;
                Vec::new()
            }
            Some(Queued { item: item @ (Item::Notice(_) | Item::News { .. }), raw, .. }) => {
                // The stored rows say how Hermes shows it.
                self.is_stale = true;
                vec![of_hermes(if is_user { item } else { notice(card) }, &raw)]
            }
            Some(Queued { item: item @ Item::Task(_), .. }) => {
                self.is_stale = true;
                vec![item]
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
                if is_user {
                    live
                } else {
                    {
                        vec![
                            task(payload).unwrap_or_else(|| of_hermes(notice(card), string(payload, "text"))),
                        ]
                    }
                }
            }
        };
        let is_shown = is_there || !items.is_empty();
        changes.extend(items.into_iter().map(|item| self.push(item)).collect::<Vec<_>>());
        if !is_there
            && is_shown
            && let Some(own) = &own
        {
            self.quote_newest(own);
        }
        let last = self.entries.last().map(|entry| entry.key);
        if !is_there && is_shown {
            self.asked = submission.cloned().zip(last);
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

    fn complete(&mut self, payload: &Value, message: Option<&AdmissionId>) -> Vec<Change> {
        let text = string(payload, "text").to_owned();
        let mut changes = Vec::new();
        let status = string(payload, "status");
        if let Some(chat) = next_chat(payload) {
            changes = self.go_on_in(chat, message);
        } else if status != "error" && !payload["response_previewed"].as_bool().unwrap_or(false) {
            changes = self.settle_reply(Default::default(), &text);
        }
        self.name_rows(&payload["persisted_turn"]);
        let interrupted = status == "interrupted";
        let failure = (status == "error").then(|| {
            let text = if text.trim().is_empty() { "The turn failed.".into() } else { text };
            self.failure(payload, text)
        });
        changes.extend(self.finish(if interrupted { ToolState::Stopped } else { ToolState::Done }));
        changes.extend(failure.map(|failure| self.push(failure)));
        if interrupted {
            self.doubt_last(payload["persisted_turn"]["user_row_id"].as_i64());
            changes.push(self.push(Item::Notice("Stopped".into())));
        }
        let warning = string(payload, "warning");
        if !warning.is_empty() {
            changes.push(self.push(notice(warning)));
        }
        changes
    }

    /// Hermes says in which rows it stored the message and its answer, so that a reply to them finds them again.
    fn name_rows(&mut self, stored: &Value) {
        let question = self.begun.as_ref().filter(|it| it.is_shown).and_then(|it| it.last);
        if let Some(entry) = self.entries.iter_mut().find(|entry| Some(entry.key) == question) {
            entry.row = stored["user_row_id"].as_i64().or(entry.row);
        }
        let place = self.reply_place();
        let is_reply = |entry: &Entry| matches!(entry.item, Item::Assistant(_)) && !self.is_result(entry);
        let reply = self.entries.iter().rposition(is_reply).filter(|index| *index >= place);
        if let (Some(index), Some(row)) = (reply, stored["final_assistant_row_id"].as_i64()) {
            self.entries[index].row = Some(row);
        }
    }

    /// Why the current turn failed, from the event that ends it.
    fn failure(&self, payload: &Value, text: String) -> Item {
        let Some(failure) = Failure::parse(payload, text.clone(), now()) else {
            return error(payload, text);
        };
        // What the turn read on its way is no start.
        let is_taken = |entry: &Entry| self.taken.iter().any(|it| it.entry == Some(entry.key));
        let mut since =
            self.entries.iter().rev().take_while(|entry| is_taken(entry) || !entry.item.is_message());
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
        self.is_run = false;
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
    /// Whether an entry is a command of the user or what one said. A reply to it makes no sense: Hermes has another text
    /// for the first, and nothing of the second.
    pub fn is_of_command(&self, entry: &Entry) -> bool {
        match &entry.item {
            Item::Said(text) => commands::split(&refs::split_message(text).1).is_some(),
            _ => self.results.iter().any(|it| it.id.is_empty() && it.shown == Some(entry.key)),
        }
    }

    fn is_result(&self, entry: &Entry) -> bool {
        // Its entries came right after each other.
        let is_of =
            |it: &BackgroundResult, last: u64| entry.key <= last && last - entry.key < it.items.len() as u64;
        self.results.iter().any(|it| it.shown.is_some_and(|last| is_of(it, last)))
    }

    fn push(&mut self, item: Item) -> Change {
        let is_start = std::mem::take(&mut self.begins);
        let entry = Entry { is_start, ..self.entry(item) };
        self.entries.push(entry);
        Change::Added
    }

    fn entry(&mut self, item: Item) -> Entry {
        self.next_key += 1;
        // What comes live is from now. A stored row and a result have their own time.
        self.times.insert(self.next_key, now());
        Entry { key: self.next_key, item, row: None, quote: None, is_start: false }
    }
}

impl Tool {
    /// What Hermes calls the call.
    pub fn id(&self) -> &str {
        &self.id
    }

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
        let answer = [&value["result"], &value["content"]].into_iter().find(|it| !it.is_null());
        let call = Call::parse(string(value, "name"), &value["args"], answer.unwrap_or(&Value::Null));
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
            call: call.filter(|_| state != ToolState::Running).map(Box::new),
        }
    }
}

/// What Hermes says when it waits for the provider or tries again by itself, which starts with one of these signs.
fn wait(text: &str) -> Option<String> {
    let text = one_line(text.trim().strip_prefix(['⏳', '⚠', '↻', '⚙'])?);
    let text = text.trim_start_matches('\u{fe0f}').trim();
    let first = text.chars().next()?;
    Some(first.to_uppercase().chain(text.chars().skip(1)).collect())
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

/// The text that an object of Hermes has under this name, or an empty one.
pub fn string<'a>(value: &'a Value, key: &str) -> &'a str {
    value[key].as_str().unwrap_or_default()
}

/// The entries of a list of Hermes, or none if it is no list.
pub fn list(value: &Value) -> impl Iterator<Item = &Value> {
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

/// An error that Hermes says too little about to go on from there.
fn error(value: &Value, text: String) -> Item {
    match failure::refused_by(value) {
        Some(provider) => Item::Refused { provider, text },
        None => Item::Error(text),
    }
}

pub fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::{stored::news, *};
    use crate::kanban::tests as kanban;
    use serde_json::json;

    pub fn event(kind: &str, payload: Value) -> Event {
        Event { kind: kind.into(), generation: Some(7), payload, ..Default::default() }
    }

    pub fn delta(segment: u64, offset: u64, text: &str) -> Event {
        event("message.delta", json!({"turn_id": "t", "segment": segment, "offset": offset, "text": text}))
    }

    pub fn items(transcript: &Transcript) -> Vec<Item> {
        transcript.entries().iter().map(|entry| entry.item.clone()).collect()
    }

    pub fn assistant(text: &str) -> Item {
        Item::Assistant(text.into())
    }

    #[test]
    fn a_note_stays_after_the_rows_that_it_is_about() {
        let row = |role: &str, text: &str, time: f64| json!({"role": role, "text": text, "timestamp": time});
        // The clock of the machine is far behind the one here.
        let mut rows = vec![row("user", "One", 1.), row("assistant", "Two", 2.)];
        let mut chat = Transcript::default();
        chat.add_note("Compressed".into(), &rows);
        chat.replace(&rows);
        rows.extend([row("user", "Three", 3.), row("assistant", "Four", 4.)]);
        chat.replace(&rows);
        let note = Item::Notice("Compressed".into());
        let all =
            [Item::User("One".into()), assistant("Two"), note, Item::User("Three".into()), assistant("Four")];
        assert_eq!(items(&chat), all);
    }

    #[test]
    fn a_message_has_the_time_of_its_row_or_of_now() {
        let times = |chat: &Transcript| {
            chat.entries().iter().map(|entry| chat.time_of(entry.key)).collect::<Vec<_>>()
        };
        let mut chat = Transcript::default();
        chat.replace(&[
            json!({"role": "user", "text": "One", "timestamp": 5.5}),
            json!({"role": "assistant", "text": "Two"}),
        ]);
        chat.prepend(&[json!({"role": "assistant", "text": "Zero", "timestamp": 2.})]);
        assert_eq!(times(&chat), [Some(2.), Some(5.5), None]);

        let before = now();
        chat.send(&"a".into(), "Three".into(), before);
        chat.apply(&event("message.start", json!({"turn_id": "t"})));
        chat.apply(&delta(1, 0, "Four"));
        let live = &times(&chat)[3..];
        assert!(live.len() == 2 && live.iter().all(|time| time.is_some_and(|time| time >= before)));
    }

    #[test]
    fn only_the_last_text_of_a_turn_has_the_row_of_buttons() {
        let row = |role: &str, text: &str| json!({"role": role, "text": text});
        let tool = json!({"role": "tool", "name": "terminal", "tool_call_id": "a", "content": "{}"});
        let mut chat = Transcript::default();
        chat.replace(&[
            row("user", "Go"),
            row("assistant", "I look"),
            tool,
            row("assistant", "Found it"),
            row("user", "Thanks"),
            row("assistant", "Sure"),
            // Nothing of the same turn comes after its answer.
            row("assistant", "And one more"),
        ]);
        let entries = chat.entries().iter().enumerate();
        let texts = entries.filter(|(_, entry)| matches!(entry.item, Item::Assistant(_)));
        let lasts: Vec<_> = texts.map(|(index, _)| chat.is_last_text(index)).collect();
        assert_eq!(lasts, [false, true, true, true]);
    }

    /// A turn with a thought, a tool call between two parts of the reply, and its end.
    #[test]
    fn follows_a_turn() {
        let mut chat = Transcript::default();
        assert_eq!(chat.activity(true), None);
        chat.send(&"hi".into(), "hi".into(), 1.);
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
        chat.send(&"hi".into(), "hi".into(), 1.);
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
        chat.send(&"hi".into(), "hi".into(), 1.);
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
        chat.send(&"hi".into(), "hi".into(), 1.);
        chat.apply(&event("message.start", json!({})));
        chat.apply(&event("message.interim", json!({"turn_id": "t", "segment": 0, "text": "Hello"})));
        chat.apply(&event("message.complete", json!({"text": "Hello", "status": "complete"})));
        assert_eq!(items(&chat), [Item::User("hi".into()), assistant("Hello")]);
    }

    /// A message in the gateway's queue.
    pub fn waiting(name: &str, status: &str) -> Value {
        json!({"admission_id": format!("id-{name}"), "input_id": name, "status": status, "text": name})
    }

    pub fn queue(chat: &Transcript) -> Vec<(&str, Option<&str>)> {
        chat.queued.iter().map(|it| (it.text(), it.id.as_deref())).collect()
    }

    pub fn working() -> Transcript {
        let mut chat = Transcript::default();
        chat.send(&"one".into(), "one".into(), 1.);
        chat.apply(&event("message.start", json!({})));
        chat
    }

    #[test]
    fn a_message_without_a_receipt_is_found_once_hermes_shows_it() {
        let lost = || {
            let mut chat = working();
            chat.send(&"two".into(), "two".into(), 2.);
            assert!(chat.has(&"two".into()) && !chat.has(&"three".into()));
            chat.send_failed(&"two".into(), "The connection is lost.".into());
            assert!(!chat.has(&"two".into()));
            chat
        };
        let mut chat = lost();
        chat.apply(&event("session.info", json!({"running": true, "pending": [waiting("two", "queued")]})));
        assert!(chat.has(&"two".into()), "it waits");
        let mut chat = lost();
        let start = json!({"user_submission_id": "two", "user_text": "two"});
        chat.apply(&Event { message: Some("id-two".into()), ..event("message.start", start) });
        assert!(chat.has(&"two".into()), "its turn runs");
        let row =
            |id: &str| json!({"role": "user", "text": "two", "display_metadata": {"submission_id": id}});
        // Another app sent the same words.
        for (id, is_it) in [("two", true), ("other", false)] {
            let mut chat = lost();
            chat.replace(&[row(id)]);
            assert_eq!(chat.has(&"two".into()), is_it);
        }
    }

    pub fn turn_ends() -> Event {
        event("message.complete", json!({"text": "Done", "status": "complete"}))
    }

    /// What Hermes tells its model when a command in the background ends.
    pub fn long_message() -> String {
        let output = "test search::case ... ok\n".repeat(200);
        format!(
            "[IMPORTANT: Background process p1 completed normally (exit code 0).\nCommand: make\nOutput:\n{output}]"
        )
    }

    pub fn wake() -> Value {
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
        chat.send(&"two".into(), "two".into(), 2.);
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
        chat.accepted(&"one".into(), &"id-one".into());
        chat.apply(&starts("id-one", ""));
        chat.apply(&running(json!([waiting("one", "started")])));
        assert_eq!(items(&chat), [ended.to_vec(), vec![Item::User("one".into())]].concat());
        assert!(chat.queued.is_empty());
    }

    /// The message `one` is sent in an idle chat.
    pub fn sending() -> Transcript {
        let mut chat = Transcript::default();
        chat.join(&json!({"running": false, "pending": []}), &[], None);
        chat.send(&"one".into(), "one".into(), 1.);
        chat
    }

    pub fn starts(id: &str, card: &str) -> Event {
        Event { message: Some(id.into()), ..event("message.start", json!({"display_text": card})) }
    }

    pub fn running(pending: Value) -> Event {
        event("session.info", json!({"running": true, "pending": pending}))
    }

    #[test]
    fn a_sent_message_is_shown_once() {
        let one = [Item::User("one".into())];
        // The gateway says what it calls the message before its turn starts, and the receipt comes last.
        let mut chat = sending();
        chat.apply(&running(json!([waiting("one", "queued")])));
        chat.apply(&starts("id-one", ""));
        assert_eq!(chat.accepted(&"one".into(), &"id-one".into()), []);
        assert_eq!((items(&chat), chat.queued.len(), chat.is_stale), (one.to_vec(), 0, false));
        // The receipt comes first.
        let mut chat = sending();
        chat.accepted(&"one".into(), &"id-one".into());
        chat.apply(&starts("id-one", ""));
        assert_eq!((items(&chat), chat.queued.len(), chat.is_stale), (one.to_vec(), 0, false));
        // An older gateway doesn't tell its queue.
        let mut chat = Transcript::default();
        chat.send(&"one".into(), "one".into(), 1.);
        chat.apply(&starts("id-one", ""));
        chat.accepted(&"one".into(), &"id-one".into());
        assert_eq!((items(&chat), chat.queued.len(), chat.is_stale), (one.to_vec(), 0, false));
        // The news about the queue came too late, so only the receipt says whose turn it is.
        let mut chat = sending();
        chat.apply(&starts("id-one", ""));
        assert_eq!((items(&chat).len(), chat.queued.len()), (0, 1));
        assert_eq!(chat.accepted(&"one".into(), &"id-one".into()), [Change::Added]);
        assert_eq!((items(&chat), chat.queued.len(), chat.is_stale), (one.to_vec(), 0, true));
    }

    #[test]
    fn a_message_waits_for_a_turn_that_was_faster() {
        // Hermes has no card for what a command wrote, and another app has none either.
        for is_known in [false, true] {
            let mut chat = sending();
            if is_known {
                chat.accepted(&"one".into(), &"id-one".into());
            }
            assert_eq!(chat.send(&"two".into(), "two".into(), 2.), []);
            assert_eq!(chat.apply(&starts("id-other", "")), [Change::Removed(0)]);
            let own = is_known.then_some("id-one");
            assert_eq!(queue(&chat), [("one", own), ("two", None)]);
            assert!(chat.is_stale && items(&chat).is_empty());
            // The stored rows are read when the turn ends, and don't have the message.
            chat.apply(&event("message.complete", json!({"text": "", "status": "complete"})));
            chat.replace(&[json!({"role": "user", "text": "other"})]);
            chat.accepted(&"one".into(), &"id-one".into());
            chat.apply(&starts("id-one", ""));
            assert_eq!(items(&chat), [Item::User("other".into()), Item::User("one".into())]);
            assert_eq!(queue(&chat), [("two", None)]);
        }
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
        chat.send_failed(&"one".into(), "No".into());
        assert_eq!((items(&chat), chat.queued.len()), (vec![Item::Error("No".into())], 0));
        // Its turn has ended meanwhile, so the stored rows have it.
        let mut chat = sending();
        chat.accepted(&"one".into(), &"id-one".into());
        chat.join(&snapshot(json!([])), &[], None);
        assert!(chat.queued.is_empty());
    }

    pub fn info(pending: Value) -> Event {
        event("session.info", json!({"running": false, "pending": pending}))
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
            chat.send(&"two".into(), "@file:a two".into(), 2.);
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

    /// Follows events, and checks that a list which knows only the changes has the same entries.
    pub fn follow(chat: &mut Transcript, events: &[Event]) {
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
        chat.accepted(&"one".into(), &"id-one".into());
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
        chat.accepted(&"one".into(), &"id-one".into());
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
                    chat.accepted(&"one".into(), &"id-one".into());
                }
                chat.apply(event);
                let own = items(&chat)
                    .iter()
                    .filter(|it| matches!(it, Item::User(text) | Item::Said(text) if text == "one"))
                    .count();
                assert_eq!(own + chat.queued.len(), 1, "it is always there once: {place} {index}");
            }
            if place == 3 {
                chat.accepted(&"one".into(), &"id-one".into());
            }
            is_right(&chat, &[Item::User("older".into()), said("one"), wake_line(), assistant(words)]);
        }
        // What the turn answers is there before the message has its name, and older rows come meanwhile.
        let mut chat = sending();
        chat.apply(&starts("id-one", ""));
        chat.apply(&delta(0, 0, words));
        chat.accepted(&"one".into(), &"id-one".into());
        assert_eq!(items(&chat), [Item::User("one".into()), assistant(words)]);
        chat.prepend(&[json!({"role": "user", "text": "older"})]);
        chat.apply(&info());
        is_right(&chat, &[Item::User("older".into()), said("one"), wake_line(), assistant(words)]);
    }

    /// The news of a task on the kanban board, as Hermes stores and sends them.
    #[test]
    fn a_task_of_the_board_is_a_notice_with_more_in_it() {
        let text = kanban::message("completed", "Paint the fence", "work", "\nResult: It is green.");
        let task = || Item::Task(Box::new(Notice::parse(&text).unwrap()));
        let row = |kind: &str, text: &str, presentation: &str| {
            let known = json!({"presentation": presentation});
            json!({"role": "user", "row_id": 3, "text": text, "display_kind": kind, "display_metadata": known})
        };
        let read = |row: Value| {
            let mut chat = Transcript::default();
            chat.replace(&[json!({"role": "user", "text": "Go on"}), row]);
            chat
        };
        let kind = "internal_notification";
        let chat = read(row(kind, &text, "notice"));
        assert_eq!(items(&chat)[1], task());
        // The rest of the app takes it for the notice that it was.
        assert_eq!((chat.last_question(), chat.count_questions()), (Some((0, "Go on")), 1));
        assert!(Quote::of(&chat.entries()[1]).is_none() && !chat.has_failed());
        // A user can write the same, here or in another chat, and Hermes something else.
        assert_eq!(items(&read(row("", &text, "")))[1], Item::User(text.clone()));
        assert_eq!(items(&read(row(kind, &text, "user")))[1], Item::Said(text.clone()));
        let other = text.replace("Title:", "Titel:");
        assert_eq!(items(&read(row(kind, &other, "notice")))[1], notice(&other));

        let start = |text: &str| {
            let words = "[kanban] Task t_1a2b3c4d completed.";
            let payload = json!({"display_kind": kind, "display_text": words, "text": text});
            Event { message: Some("id-wake".into()), ..event("message.start", payload) }
        };
        let mut chat = Transcript::default();
        chat.apply(&start(&text));
        assert_eq!((items(&chat), chat.is_stale), (vec![task()], true));
        let mut chat = Transcript::default();
        chat.apply(&start(&other));
        assert_eq!(items(&chat), [notice("[kanban] Task t_1a2b3c4d completed.")]);

        // It waits until the turn before it ends.
        let mut waits = wake();
        waits["text"] = text.as_str().into();
        let mut chat = working();
        chat.apply(&running(json!([waits])));
        assert_eq!(queue(&chat), [("Done: Paint the fence", Some("id-wake"))]);
        assert!(chat.queued[0].why_not_pushed().is_some());
        chat.apply(&event("message.complete", json!({"text": "1", "status": "complete"})));
        chat.apply(&start(&text));
        assert_eq!((items(&chat).pop(), queue(&chat).len()), (Some(task()), 0));
        // What the user queued stays theirs.
        let mut own = waiting("two", "queued");
        own["text"] = text.as_str().into();
        let mut chat = working();
        chat.apply(&running(json!([own])));
        assert_eq!(chat.queued[0].item, Item::User(text.clone()));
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
            chat.send(&"two".into(), two.into(), 2.);
            chat.send(&"three".into(), "three".into(), 3.);
            let accept = |chat: &mut Transcript, index: usize| {
                if index == place {
                    ["one", "two", "three"].iter().for_each(|it| {
                        chat.accepted(&(*it).into(), &AdmissionId::new(format!("id-{it}")));
                    });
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

    /// Hermes says what a turn for a goal is about only beside its start.
    #[test]
    fn a_turn_for_a_goal_says_so_before_its_reply() {
        let row = |status: &str| {
            json!({
                "admission_id": "id-g", "input_id": r#"["goal-continuation","a","1"]"#, "status": status,
                "text": "[Continuing toward your standing goal]\nGoal: Tidy up", "automation": true,
            })
        };
        let mut chat = Transcript::default();
        chat.join(&json!({"running": false, "pending": [row("queued")]}), &[], None);
        assert!(chat.begins_by_itself());
        follow(&mut chat, &[starts("id-g", ""), delta(0, 0, "Hi"), running(json!([row("started")]))]);
        let shown = items(&chat);
        assert!(matches!(&shown[..], [Item::News { .. }, Item::Assistant { .. }]), "{shown:?}");
        assert!(!chat.is_question && !chat.is_run);
        // It is there once, however often Hermes says it.
        follow(&mut chat, &[running(json!([row("started")]))]);
        assert_eq!(items(&chat), shown);

        let mut chat = Transcript::default();
        chat.join(&json!({"running": false, "pending": [waiting("one", "queued")]}), &[], None);
        assert!(!chat.begins_by_itself());
    }

    /// Only a run of a loop ends with it, also if the chat was opened in the middle of the turn.
    #[test]
    fn knows_whether_the_turn_is_a_run_of_a_loop() {
        let run = |status: &str| {
            json!({
                "admission_id": "id-l", "input_id": r#"["loop-tick","a","1"]"#, "status": status,
                "text": "[/loop wakeup #2, every 5m]", "automation": true,
            })
        };
        let opened = |rows: Value| {
            let mut chat = Transcript::default();
            chat.join(&json!({"running": true, "pending": rows}), &[], None);
            chat
        };
        assert!(opened(json!([run("started")])).is_run);
        // It waits for the end of an answer to the user.
        let mut chat = opened(json!([waiting("one", "started"), run("queued")]));
        assert!(!chat.is_run);
        follow(&mut chat, &[running(json!([run("started")]))]);
        assert!(chat.is_run);
        chat.join(&json!({"running": true}), &[], None);
        assert!(!chat.is_run);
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
        Event { message: Some(AdmissionId::new(format!("id-{name}"))), ..event("message.start", payload) }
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
            assert_eq!(chat.accepted(&"one".into(), &"id-one".into()), [Change::Added]);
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
                chat.send(&"one".into(), own.into(), 1.);
                if is_queued {
                    chat.apply(&turn_ends());
                }
                for step in &order {
                    match step {
                        Step::Event(event) => follow(&mut chat, std::slice::from_ref(event)),
                        Step::Answer => _ = chat.accepted(&"one".into(), &"id-one".into()),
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
                chat.send(&"own".into(), "Go on".into(), 1.);
                let mut has_other = false;
                for (index, event) in order.iter().enumerate() {
                    if index == place {
                        chat.accepted(&"own".into(), &"id-own".into());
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
                chat.accepted(&"own".into(), &"id-own".into());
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
        chat.accepted(&"one".into(), &"id-one".into());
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
        chat.send(&"two".into(), "@file:a two".into(), 2.);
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
            chat.accepted(&"one".into(), &"id-one".into());
            chat.apply(&starts("id-one", ""));
            if is_told {
                chat.apply(&running(json!([waiting("one", "started")])));
            }
            chat.apply(&event("message.complete", json!({"text": "1", "status": "complete"})));
            assert_eq!(chat.is_stale, !is_told);
        }
    }

    #[test]
    fn failures_are_shown() {
        let mut chat = Transcript::default();
        chat.send(&"one".into(), "one".into(), 1.);
        chat.send_failed(&"one".into(), "No.".into());
        assert_eq!((chat.phase, &items(&chat)[1]), (Phase::Idle, &Item::Error("No.".into())));
        chat.send(&"two".into(), "two".into(), 1.);
        chat.apply(&event("message.start", json!({})));
        chat.apply(&event("message.complete", json!({"text": "Out of credits", "status": "error"})));
        assert_eq!(items(&chat)[3], Item::Error("Out of credits".into()));
    }

    #[test]
    fn asks_and_settles() {
        let mut chat = Transcript::default();
        chat.send(&"hi".into(), "hi".into(), 1.);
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
        let left = chat.prompts.iter().map(|it| &*it.id).collect::<Vec<_>>();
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
            let waiting: Vec<_> = chat.prompts.iter().map(|it| &*it.id).collect();
            assert_eq!((waiting, chat.phase), (vec!["srq-2"], Phase::Idle));
            chat.apply(&event("request.cancel", json!({"id": "srq-2", "reason": "interrupted"})));
            assert!(chat.prompts.is_empty());
        }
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

    /// A command is shown as it was typed, also while it waits, and what one says comes after the reply that runs.
    #[test]
    fn shows_commands_and_what_they_say() {
        let mut chat = Transcript::default();
        chat.send(&"one".into(), "Hi".into(), 1.);
        assert!(!chat.ends_with_command());
        assert!(chat.send_command(&"two".into(), "/plan a trip".into(), 2.).is_empty());
        assert_eq!(chat.queued[0].item, Item::Said("/plan a trip".into()));
        assert!(chat.queued[0].why_not_pushed().is_some() && chat.queued[0].why_not_changed().is_some());

        let mut chat = Transcript::default();
        chat.send_command(&"one".into(), "/plan a trip".into(), 1.);
        assert_eq!(items(&chat), [Item::Said("/plan a trip".into())]);
        assert!(chat.ends_with_command() && chat.last_question().is_none());
        let start = json!({"turn_id": "t", "user_submission_id": "one", "user_text": "The long text"});
        chat.apply(&event("message.start", start));
        chat.apply(&delta(0, 0, "Day one"));
        chat.add_output("/status".into(), "Fine".into());
        assert!(chat.has_hidden_results());
        chat.apply(&event("message.complete", json!({"turn_id": "t", "text": "Day one"})));
        let output = [Item::Notice("/status".into()), assistant("Fine")];
        assert!(!chat.has_hidden_results());
        assert_eq!(items(&chat)[2..], output);
        chat.add_output("/diff".into(), String::new());
        assert_eq!(items(&chat)[4..], [Item::Notice("/diff".into()), Item::Notice("It said nothing".into())]);
        assert_eq!(items(&chat)[0], Item::Said("/plan a trip".into()));
        // Nobody can reply to the command, or to what one said.
        chat.apply(&event(RESULT, json!({"task_id": "bg-1", "text": "42"})));
        let of_command = |index: usize| chat.is_of_command(&chat.entries()[index]);
        assert_eq!([0, 1, 3].map(of_command), [true, false, true]);
        assert!(!of_command(chat.entries().len() - 1), "Hermes knows this one");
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
        chat.send(&"two".into(), "two".into(), 1.);
        chat.apply(&event("message.start", json!({"turn_id": "v"})));
        assert!(!chat.misses_question);
    }

    pub const LIMIT: f64 = 4_000_000_000.;

    pub fn limit() -> Value {
        json!({"layer": "provider", "code": "rate_limit", "retryable": true, "provider": "anthropic", "resets_at": LIMIT})
    }

    /// How a turn ends at a limit. `row` is the number of the message of the user.
    pub fn stops_at_limit(row: i64) -> Event {
        let turn = json!({"user_row_id": row, "complete": true, "row_ids": [row, row + 1]});
        let error = json!({"text": "HTTP 429", "status": "error", "outcome": "failed", "error_surface": limit(),
            "billing": {"provider_label": "Anthropic"}, "failure_reason": "rate_limit", "persisted_turn": turn});
        event("message.complete", error)
    }

    pub fn question(row: i64, text: &str) -> Value {
        json!({"role": "user", "text": text, "row_id": row, "timestamp": 1.})
    }

    pub fn stored_failure(row: i64, surface: Value) -> Value {
        json!({"role": "assistant", "text": "Your request was not processed.", "display_kind": "failed_turn",
            "row_id": row, "timestamp": 2., "display_metadata": {"error": "HTTP 429", "error_surface": surface}})
    }

    pub fn stopped(row: i64) -> Transcript {
        let mut chat = Transcript::default();
        chat.send(&"a".into(), "@file:`/a.txt`\n\nRead it".into(), 1.);
        chat.apply(&event("message.start", json!({"turn_id": "t"})));
        chat.apply(&stops_at_limit(row));
        chat.apply(&event("session.info", json!({"running": false, "pending": []})));
        chat
    }

    pub fn open(chat: &Transcript) -> Option<Failure> {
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
        chat.send(&"b".into(), "@file:`/a.txt`\n\nRead it".into(), 2.);
        assert_eq!((open(&chat), chat.entries().len()), (None, 1));
        chat.apply(&event("message.start", json!({"turn_id": "u"})));
        assert_eq!(open(&chat), None, "nothing can be sent while Hermes works");

        // The second limit.
        chat.apply(&stops_at_limit(8));
        assert_eq!(open(&chat).unwrap().turn.row, Some(8));
        assert_eq!(chat.entries().len(), 2);

        // It works at last.
        chat.rewind();
        chat.send(&"c".into(), "Read it".into(), 3.);
        chat.apply(&event("message.start", json!({"turn_id": "v"})));
        chat.apply(&event("message.complete", json!({"text": "Done.", "status": "complete"})));
        assert_eq!(items(&chat), [Item::User("Read it".into()), assistant("Done.")]);
    }

    #[test]
    fn what_comes_after_a_failure_closes_it() {
        let mut chat = stopped(4);
        chat.send(&"b".into(), "Another one".into(), 2.);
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

    pub fn reply(row: i64, text: &str) -> Value {
        json!({"role": "assistant", "text": text, "row_id": row, "timestamp": 3.})
    }

    #[test]
    fn a_result_stays_when_the_message_before_it_is_sent_again() {
        let mut chat = stopped(4);
        chat.apply(&event(RESULT, json!({"task_id": "bg", "text": "Done"})));
        assert_eq!(chat.entries().len(), 4);
        chat.rewind();
        assert_eq!(items(&chat), [Item::Notice("Background task finished".into()), assistant("Done")]);
        chat.send(&"b".into(), "Read it".into(), 2.);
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

    /// The user goes back to a message, as the app does it once Hermes has forgotten the rows.
    fn goes_back(chat: &mut Transcript, row: i64, next: Option<u64>) {
        let index = chat.entries().iter().position(|it| it.row == Some(row)).unwrap();
        assert!(chat.can_restore(index));
        chat.restore(index, row, next);
    }

    fn summary(row: i64) -> Value {
        json!({"role": "system", "row_kind": "compaction", "text": "They talked.", "row_id": row, "timestamp": 2.})
    }

    #[test]
    fn going_back_takes_all_that_came_after_the_message() {
        let wake = json!({"role": "user", "text": crate::kanban::tests::message("completed", "Tea", "work", ""),
            "display_kind": "internal_notification", "row_id": 7, "timestamp": 1.});
        let tool = json!({"role": "tool", "name": "terminal", "tool_call_id": "a", "content": "ok"});
        let rows = [
            question(1, "Go on"),
            reply(2, "One"),
            question(3, "Go on"),
            tool,
            reply(5, "Two"),
            wake,
            reply(8, "Three"),
            question(9, "Go on"),
            reply(10, "Four"),
        ];
        let mut chat = Transcript::default();
        chat.replace(&rows[2..]);
        // An older page came later.
        chat.prepend(&rows[..2]);
        assert!(items(&chat).iter().any(|it| matches!(it, Item::Task(_))));
        assert_eq!(chat.words_from(2), ["Go on", "Go on"]);
        goes_back(&mut chat, 3, Some(6));
        assert_eq!(items(&chat), [Item::User("Go on".into()), assistant("One")]);
        chat.send(&"b".into(), "Go on".into(), 2.);
        assert_eq!(chat.entries().len(), 3);
    }

    #[test]
    fn what_is_gone_does_not_come_back() {
        let mut chat = Transcript::default();
        chat.replace(&[question(1, "One"), reply(2, "Yes")]);
        let result = event(RESULT, json!({"task_id": "bg", "text": "Done"}));
        chat.apply(&result);
        chat.add_output("/status".into(), "All is well".into());
        assert_eq!(chat.entries().len(), 6);
        goes_back(&mut chat, 1, Some(5));
        assert!(chat.entries().is_empty());
        chat.send(&"b".into(), "One".into(), 2.);
        let late = |kind: &str, payload: Value| Event { generation: Some(4), ..event(kind, payload) };
        for event in [
            late("message.start", json!({"turn_id": "t"})),
            late("message.delta", json!({"turn_id": "t", "segment": 0, "offset": 0, "text": "Late"})),
            late("reasoning.delta", json!({"text": "Late"})),
            late("tool.start", json!({"tool_id": "x", "name": "terminal"})),
            late("tool.complete", json!({"tool_id": "x", "name": "terminal"})),
            late("status.update", json!({"kind": "schedule_outcome", "text": "Saved: News"})),
            late("error", json!({"message": "Late"})),
            late("message.complete", json!({"text": "Late", "status": "complete"})),
            // Hermes repeats it after a new connection.
            result,
        ] {
            assert_eq!(chat.apply(&event), [], "{}", event.kind);
        }
        assert_eq!((items(&chat), chat.phase), (vec![Item::User("One".into())], Phase::Sending));
        // The new turn is shown, and what a task says that ends only now.
        let new = |kind: &str, payload: Value| Event { generation: Some(5), ..event(kind, payload) };
        chat.apply(&new("message.start", json!({"turn_id": "u"})));
        chat.apply(&new("message.complete", json!({"text": "Yes", "status": "complete"})));
        chat.apply(&event(RESULT, json!({"task_id": "other", "text": "Done"})));
        assert_eq!(chat.entries().len(), 4);
        // Another Hermes counts from the start.
        chat.join(&json!({"running": false, "execution_generation": 1, "pending": []}), &[], None);
        chat.apply(&Event { generation: Some(2), ..event("error", json!({"message": "New"})) });
        assert_eq!(chat.entries().len(), 5);
    }

    #[test]
    fn goes_back_only_to_what_hermes_still_has() {
        let can = |rows: &[Value]| {
            let mut chat = Transcript::default();
            chat.replace(rows);
            (0..chat.entries().len()).map(|index| chat.can_restore(index)).collect::<Vec<_>>()
        };
        assert_eq!(can(&[question(1, "One"), reply(2, "Yes"), question(3, "Two")]), [true, false, true]);
        assert_eq!(can(&[question(1, "One"), summary(5), question(6, "Two")]), [false, false, true]);
        // Hermes kept the second one beside the summary, and shows it where it was.
        let kept =
            [question(1, "One"), question(6, "Two"), reply(7, "Yes"), summary(5), question(8, "Three")];
        assert_eq!(can(&kept), [false, true, false, false, true]);
        let mut chat = Transcript::default();
        chat.replace(&kept);
        goes_back(&mut chat, 6, None);
        assert_eq!(items(&chat), [Item::User("One".into()), Item::Notice(SUMMARIZED.into())]);
        // Without a number, only its place says it.
        chat.send(&"b".into(), "Two".into(), 2.);
        assert!(chat.can_restore(2) && !chat.can_restore(9));
    }

    #[test]
    fn never_goes_back_to_what_is_not_only_the_users() {
        let row =
            |kind: &str, text: &str| json!({"role": "user", "row_id": 1, "text": text, "display_kind": kind});
        let joined = "[User message]\nHi\n\n[Internal notification, not user input]\n[IMPORTANT: Background process p1 \
            completed normally (exit code 0).\nCommand: make\nOutput:\nok]\n\n[INTERNAL NOTIFICATION — generated by the \
            Hermes gateway, not written by a human user.]";
        for row in [
            row("skill_invocation", "/tidy"),
            row("internal_notification", "[IMPORTANT: Something ended]"),
            row("content_refused", "Hi"),
            row("process_complete", "[wake]"),
            row("", joined),
        ] {
            let mut chat = Transcript::default();
            chat.replace(std::slice::from_ref(&row));
            assert!(!chat.entries().is_empty() && !is_own(&row), "{row}");
            assert!((0..chat.entries().len()).all(|index| !chat.can_restore(index)), "{row}");
        }
        assert!(is_own(&question(1, "Hi")) && !is_own(&reply(1, "Hi")));
    }
}
