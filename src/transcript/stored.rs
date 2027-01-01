//! Turns the stored rows of a chat into its entries, and finds out what they say about a turn that failed.

use super::{
    BackgroundResult, Entry, Item, Tool, ToolState, Transcript,
    continued::pointer,
    dm::{of_hermes, unnamed_notice},
    has_failed, list, one_line, plain, prompted,
    routine::Calls,
    string,
    unsure::Unsure,
};
use crate::{
    dm::Letter,
    failure::{Failure, Turn},
    goal,
    ids::SubmissionId,
    joined::{self, Part},
    kanban::Notice,
    quote::Quote,
    refs,
};
use serde_json::{Value, json};
use std::{borrow::Cow, collections::HashSet};

/// The most text of a notice, in characters. It is one line, and a tooltip shows all of it.
const MAX_NOTICE: usize = 2000;

/// The longest name of a model.
const MAX_MODEL: usize = 200;

/// The line in the place of the messages that Hermes knows only by a summary.
pub(super) const SUMMARIZED: &str = "Earlier messages were summarized";

impl Transcript {
    /// Shows stored rows instead of the current entries.
    pub fn replace(&mut self, rows: &[Value]) {
        let words = |chat: &Self| Some(refs::split_message(chat.last_question()?.1).1);
        // The one of another app can be here, and only its row says that it can be sent again.
        let asked = self.entries.iter().rev().find_map(|entry| match &entry.item {
            Item::User(text) | Item::Said(text) => Some(refs::split_message(text).1),
            _ => None,
        });
        self.read_stored(rows);
        self.read_moved(rows);
        let mut calls = Calls { known: self.known_calls(), refused: self.refused.clone(), question: None };
        let failed = self.entries.drain(..).rev().find_map(|entry| match entry.item {
            Item::Failure(failure) => Some(failure),
            _ => None,
        });
        self.segment = None;
        self.thinking = None;
        self.begins = false;
        self.is_stale = false;
        self.unsure.iter_mut().for_each(|it| it.key = None);
        let mut results = std::mem::take(&mut self.results);
        let mut waiting = results.iter_mut().collect::<Vec<_>>();
        let mut reader = Reader::default();
        reader.known.extend(failed.iter().flat_map(|failed| failed.turn.rows.iter().chain(&failed.turn.row)));
        // Where the rows of the turn end that failed.
        let mut end = None;
        for row in rows {
            let time = row["timestamp"].as_f64().unwrap_or(0.);
            let is_before = |it: &mut &mut BackgroundResult| match it.after.zip(row["row_id"].as_i64()) {
                Some((after, row)) => after < row,
                None => it.at <= time,
            };
            waiting.extract_if(.., is_before).for_each(|result| self.push_result(result));
            reader.place = self.entries.len();
            for entry in self.entries_of(row, &mut reader, &mut calls) {
                self.entries.push(entry);
            }
            let submission = string(&row["display_metadata"], "submission_id");
            let is_start = string(row, "role") == "user" && string(row, "display_kind") != "steer";
            if is_start && !submission.is_empty() {
                self.asked = Some((SubmissionId::new(submission), self.next_key));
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
        waiting.into_iter().for_each(|result| self.push_result(result));
        self.begins = reader.begins;
        self.results = results;
        self.find_unsure();
        self.match_answers();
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

    fn entries_of(&mut self, row: &Value, reader: &mut Reader, calls: &mut Calls) -> Vec<Entry> {
        calls.follow(row);
        let mut quote = quote(row);
        let time = row["timestamp"].as_f64();
        let mut entry = |item| {
            let is_question = matches!(item, Item::User(_) | Item::Said(_));
            let quote = quote.take_if(|_| is_question);
            let entry = Entry { row: row["row_id"].as_i64(), quote, ..self.entry(calls.place(item)) };
            self.set_time(entry.key, time);
            entry
        };
        let mut entries: Vec<_> = reader.read(row).into_iter().map(&mut entry).collect();
        if let Some(first) = entries.first_mut().filter(|entry| !entry.item.is_alone()) {
            first.is_start = std::mem::take(&mut reader.begins);
            // Hermes only wrote it down, such as in an archived chat, and no turn began.
            if matches!(first.item, Item::Task(_))
                && row["display_metadata"]["completion_note"].is_array()
                && self.unsure.iter().all(|it| it.row.is_none() || it.row != first.row)
            {
                self.unsure.push(Unsure { key: None, row: first.row, notice: first.item.clone() });
            }
        }
        entries
    }

    /// Adds older rows at the start, and returns the number of new entries.
    pub fn prepend(&mut self, rows: &[Value]) -> usize {
        let mut reader = Reader::default();
        let mut calls = Calls::default();
        let older = rows.iter().flat_map(|row| self.entries_of(row, &mut reader, &mut calls));
        let older: Vec<_> = older.collect();
        if let Some(first) = self.entries.iter_mut().find(|entry| !entry.item.is_alone()) {
            first.is_start |= reader.begins;
        }
        // Those that a page began with, whose question is only here now.
        self.entries.iter_mut().for_each(|entry| calls.ask(&mut entry.item));
        let count = older.len();
        self.entries.splice(0..0, older);
        for index in [self.segment.as_mut().and_then(|it| it.entry.as_mut()), self.thinking.as_mut()]
            .into_iter()
            .flatten()
        {
            *index += count;
        }
        self.find_unsure();
        self.match_answers();
        count
    }
}

/// Whether a row with this kind is a note of Hermes about the chat, which begins no turn.
fn is_note(kind: &str) -> bool {
    matches!(kind, "model_switch" | "personality_switch")
}

/// Whether Hermes began a turn with this row.
pub(super) fn begins_turn(row: &Value) -> bool {
    string(row, "role") == "user" && !is_note(string(row, "display_kind")) && pointer(row).is_none()
}

/// What the message in this row answers, if the user replied to one message.
pub fn quote(row: &Value) -> Option<Quote> {
    Quote::parse(&row["display_metadata"]["reply_to"])
}

/// The time of the last message of the user among stored rows.
pub fn last_user_message(rows: &[Value]) -> Option<f64> {
    let is_message = |row: &&Value| string(row, "role") == "user" && pointer(row).is_none();
    rows.iter().rev().find(is_message)?["timestamp"].as_f64()
}

/// The last message of the user among stored rows, with the gateway's number for it. There is none if another agent
/// wrote one after it.
pub fn last_question(rows: &[Value]) -> Option<(i64, String)> {
    let is_letter = |row: &&Value| items_of(row).iter().any(|item| matches!(item, Item::Letter(_)));
    let newer = rows.iter().rev().take_while(|row| !is_letter(row));
    newer.into_iter().find_map(|row| Some((row["row_id"].as_i64()?, questions(row).into_iter().next()?)))
}

/// The messages of the user in a stored row. Hermes can have joined several.
pub fn questions(row: &Value) -> Vec<String> {
    let words = |item| match item {
        Item::User(text) | Item::Said(text) => Some(text),
        _ => None,
    };
    items_of(row).into_iter().filter_map(words).collect()
}

/// Whether this row is one message that is only what the user wrote.
pub fn is_own(row: &Value) -> bool {
    matches!(items_of(row)[..], [Item::User(_)])
}

/// Whether this row is the summary of a compressed chat.
pub fn is_summary(row: &Value) -> bool {
    string(row, "row_kind") == "compaction"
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
pub fn is_submission(row: &Value, id: &SubmissionId) -> bool {
    let known = &row["display_metadata"];
    known["submission_id"] == **id || list(&known["submission_ids"]).any(|it| *it == **id)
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
    /// The next entry isn't part of the turn before it. What began its turn can be a row that isn't shown.
    begins: bool,
}

impl Reader {
    fn read(&mut self, row: &Value) -> Vec<Item> {
        if pointer(row).is_some() {
            // It says nothing about the turns around it.
            return items_of(row);
        }
        let (role, kind) = (string(row, "role"), string(row, "display_kind"));
        self.begins |= match role {
            _ if string(row, "row_kind") == "compaction" => true,
            "user" => kind != "steer",
            // Nothing of the same turn comes after its answer.
            _ => self.has_text && role == "assistant" && kind.is_empty(),
        };
        if is_note(kind) {
            // The turn before it can still be sent again.
            return items_of(row);
        }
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
                let known = std::mem::take(&mut self.known);
                *self = Self { turn, known, begins: self.begins, ..Self::default() };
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
        None if !error.is_empty() => super::error(known, text),
        // An older Hermes doesn't store why.
        None => notice(words),
    }
}

/// The message that a turn answers, if the start of the turn has it. It is what its stored row will show. But nobody
/// knows that row yet, so it can't be sent again.
pub(super) fn live_message(start: &Value) -> Option<Vec<Item>> {
    let is_late = ["user_prompt_deferred", "user_prompt_batch"].iter().any(|key| start[key] == true);
    if is_late || !string(start, "display_text").is_empty() {
        return None;
    }
    let id = Some(&start["user_submission_id"]).filter(|id| !id.is_null());
    let known = id.map(|id| json!({"submission_id": id}));
    let row = json!({"role": "user", "text": with_files(string(start, "user_text"), start), "display_metadata": known});
    Some(items_of(&row).into_iter().map(said).collect()).filter(|items: &Vec<_>| !items.is_empty())
}

/// The words of a message and its files, in the order of the stored rows. `start` names the files, which can be in the
/// words already.
pub(super) fn with_files(words: &str, start: &Value) -> String {
    let known = refs::split_message(words).0;
    let is_new = |file: &&str| refs::split_message(file).0.iter().any(|path| !known.contains(path));
    let files = list(&start["user_attachment_refs"]).filter_map(Value::as_str).filter(is_new);
    let files = files.collect::<Vec<_>>().join("\n");
    [words, &files].into_iter().filter(|it| !it.is_empty()).collect::<Vec<_>>().join("\n\n")
}

pub(super) fn text_of(row: &Value) -> String {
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
        return vec![Item::Notice(SUMMARIZED.into())];
    }
    match string(row, "display_kind") {
        "" => {
            if let Some(notice) = unnamed_notice(row, &text) {
                return vec![notice];
            }
        }
        "hidden" => return Vec::new(),
        // What the user added while Hermes worked.
        "steer" if !text.is_empty() => return vec![Item::User(text)],
        "skill_invocation" if !text.is_empty() => return vec![Item::Said(text)],
        "internal_notification" if let Some(chat) = pointer(row) => return vec![Item::Continued(chat)],
        // Hermes says of these too that a person wrote them, since the goal is in the words of one.
        "internal_notification" if goal::is_own_turn(string(&row["display_metadata"], "submission_id")) => {
            return vec![news(&text)];
        }
        // A person wrote it somewhere else, such as in the chat of another agent. Only Hermes 1.1.0 says so.
        "internal_notification" if !text.is_empty() && row["display_metadata"]["presentation"] == "user" => {
            return vec![of_hermes(Item::Said(text.clone()), &text)];
        }
        "internal_notification" if let Some(notice) = Notice::parse(&text) => {
            return vec![Item::Task(Box::new(notice))];
        }
        "model_switch" => return vec![notice(&model_line(&text))],
        "personality_switch" => return vec![notice("Personality changed")],
        "auto_continue" => return vec![notice("Went on with the interrupted turn")],
        "content_refused" if !text.is_empty() => {
            let reason = string(&row["display_metadata"]["content_refused"], "notice");
            let reason = if reason.is_empty() { "The model refused this message" } else { reason };
            let mut items = words_of(row, text).into_iter().map(said).collect::<Vec<_>>();
            items.push(notice(reason));
            return items;
        }
        _ => {
            let shown = string(&row["display_metadata"], "display_text");
            let line = if shown.is_empty() { notice(&brief(&text)) } else { notice(shown) };
            return vec![of_hermes(line, &text)];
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

/// What Hermes tells its model when the user chose another one, as a line for the user. The name is only taken from the
/// words that Hermes is known to write.
fn model_line(text: &str) -> String {
    const START: &str = "[System: The active model for this chat has changed to ";
    const END: &str = ". From this point forward, use this runtime metadata when answering questions about what \
        model/provider is active.]";
    let name = text.strip_prefix(START).and_then(|rest| rest.strip_suffix(END));
    let name = name.map(|name| name.split_once(" via provider ").map_or(name, |(name, _)| name));
    let is_name =
        |name: &&str| !name.is_empty() && name.len() <= MAX_MODEL && !name.contains([' ', '\n', '[', ']']);
    match name.filter(is_name) {
        Some(name) => format!("Model changed to {name}"),
        None => "Model changed".into(),
    }
}

/// What a stored message of the user has. If Hermes has joined it, each part is on its own. If nobody can tell the
/// parts apart, all of it is shown, but it isn't only what the user wrote.
fn words_of(row: &Value, text: String) -> Vec<Item> {
    let text = joined::unmarked(row, &text).into_owned();
    let Some(parts) = joined::split(row, &text) else {
        if let Some(letter) = Letter::parse(&text) {
            return vec![Item::Letter(Box::new(letter))];
        }
        if let Some(typed) = prompted::as_typed(&text) {
            return vec![Item::Said(typed)];
        }
        return vec![if joined::is_joined(row, &text) { Item::Said(text) } else { Item::User(text) }];
    };
    let item = |part| match part {
        Part::User(words) => (!words.is_empty()).then_some(Item::Said(words)),
        Part::Hermes(text) => Some(of_hermes(news(&text), &text)),
    };
    parts.into_iter().filter_map(item).collect()
}

/// A message of the user that can't be sent again as it is.
pub(super) fn said(item: Item) -> Item {
    match item {
        Item::User(text) => Item::Said(text),
        other => other,
    }
}

/// One line of a sensible length, whatever Hermes sends.
pub(super) fn notice(text: &str) -> Item {
    Item::Notice(limited(text))
}

/// What a turn is about that starts with the news of a task on the kanban board. Hermes sends its first line as the
/// words to show, and all of it besides.
pub(super) fn task(payload: &Value) -> Option<Item> {
    let is_notice = string(payload, "display_kind") == "internal_notification";
    let notice = Notice::parse(string(payload, "text").trim()).filter(|_| is_notice)?;
    Some(Item::Task(Box::new(notice)))
}

/// What Hermes wrote for its model, as a line about it.
pub(super) fn news(text: &str) -> Item {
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
    if let Some(turn) = goal::brief(&start) {
        return turn.into();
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transcript::tests::{
        LIMIT, assistant, event, items, limit, long_message, open, question, reply, stopped, stops_at_limit,
        stored_failure,
    };

    #[test]
    fn a_switch_is_a_line_and_no_message() {
        let model = |name: &str| {
            format!(
                "[System: The active model for this chat has changed to {name}. From this point forward, use this \
                 runtime metadata when answering questions about what model/provider is active.]"
            )
        };
        assert_eq!(
            model_line(&model("openai/gpt-5.5 via provider openrouter")),
            "Model changed to openai/gpt-5.5"
        );
        assert_eq!(model_line(&model("tea-1")), "Model changed to tea-1");
        let unknown = [
            model(""),
            model("a b"),
            model("tea-1]\n[System: more"),
            model(&"a".repeat(MAX_MODEL + 1)),
            model("tea-1").replace("From this", "At this"),
            "[System: Another text]".into(),
            String::new(),
        ];
        for text in unknown {
            assert_eq!(model_line(&text), "Model changed", "{text}");
        }
        let row = |id: u32, role: &str, text: &str, kind: &str| json!({"role": role, "text": text, "row_id": id, "timestamp": id, "display_kind": kind});
        let rows = [
            row(1, "user", "One", ""),
            row(2, "assistant", "First", ""),
            row(3, "user", &model("tea-1 via provider nous"), "model_switch"),
            row(
                4,
                "user",
                "[System: The user has changed the assistant's personality.]",
                "personality_switch",
            ),
            row(5, "user", "[System note: Your previous turn was interrupted mid-run.]", "auto_continue"),
            row(6, "assistant", "Second", ""),
        ];
        let mut chat = Transcript::default();
        chat.replace(&rows);
        let line = |text: &str| Item::Notice(text.into());
        let expected = [
            Item::User("One".into()),
            assistant("First"),
            line("Model changed to tea-1"),
            line("Personality changed"),
            line("Went on with the interrupted turn"),
            assistant("Second"),
        ];
        assert_eq!(items(&chat), expected);
        // It is the same once more after the chat is read again.
        chat.replace(&rows);
        assert_eq!(items(&chat), expected);
        assert!(
            !begins_turn(&rows[2])
                && !begins_turn(&rows[3])
                && begins_turn(&rows[4])
                && begins_turn(&rows[0])
        );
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
    fn rows_have_what_they_answer() {
        let quote = json!({"author": "user", "excerpt": "One", "message_id": "m", "row_id": 1});
        let row = |id: i64, role: &str, meta: Value| json!({"row_id": id, "role": role, "text": "Words", "display_metadata": meta});
        let rows = [
            row(1, "user", Value::Null),
            row(2, "assistant", json!({"reply_to": quote})),
            row(3, "user", json!({"reply_to": quote})),
            row(4, "user", json!({"reply_to": {"author": "user", "excerpt": "One"}})),
        ];
        let known = |chat: &Transcript| {
            chat.entries().iter().map(|it| (it.row, it.quote.is_some())).collect::<Vec<_>>()
        };
        let all = [(Some(1), false), (Some(2), false), (Some(3), true), (Some(4), false)];
        let mut chat = Transcript::default();
        chat.replace(&rows);
        assert_eq!(known(&chat), all);
        // The older part is read later.
        let mut chat = Transcript::default();
        chat.replace(&rows[3..]);
        chat.prepend(&rows[..3]);
        assert_eq!(known(&chat), all);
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
        assert!(is_submission(&rows[2], &"three".into()) && !has_only_failed(&rows[2..], &[]));
        let mut refused = rows[2].clone();
        refused["display_kind"] = "content_refused".into();
        chat.replace(&[refused]);
        let reason = Item::Notice("The model refused this message".into());
        assert_eq!(items(&chat), [news(&wake), said("two"), said("three"), reason]);
    }

    #[test]
    fn a_joined_message_with_pictures_is_only_the_words_of_the_user() {
        let text = "Look\n[Attached to this message: image 1]\n\nAnd\n[Attached to this message: image 2]\n\
            @image:/a.png\n@image:/b.png";
        let words = "Look\n\nAnd\n@image:/a.png\n@image:/b.png";
        let row =
            |known: Value| json!({"role": "user", "row_id": 3, "text": text, "display_metadata": known});
        let joined = row(json!({"submission_id": "one", "submission_ids": ["one", "two"]}));
        let mut chat = Transcript::default();
        chat.replace(std::slice::from_ref(&joined));
        // Without news, it can be changed and sent again, as before. Then it goes out without the lines.
        assert_eq!(items(&chat), [Item::User(words.into())]);
        assert_eq!(questions(&joined), [words]);
        assert_eq!(last_question(std::slice::from_ref(&joined)), Some((3, words.into())));
        // One message, and an older Hermes that names none.
        for known in [json!({"submission_id": "one"}), Value::Null] {
            assert_eq!(questions(&row(known)), [text]);
        }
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
    fn a_turn_for_a_goal_is_not_the_message_of_a_person() {
        let row = |submission: &str| {
            json!({
                "role": "user", "text": "[Continuing toward your standing goal]\nGoal: Tidy up",
                "display_kind": "internal_notification",
                "display_metadata": {"presentation": "user", "submission_id": submission},
            })
        };
        let mut chat = Transcript::default();
        chat.replace(&[row(r#"["goal-continuation","a","1"]"#), row("0b1c")]);
        let shown = items(&chat);
        assert!(matches!(&shown[0], Item::News { .. }), "{shown:?}");
        // Only the name says whose it is, never the words.
        assert!(matches!(&shown[1], Item::Said(_)), "{shown:?}");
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
        assert_eq!(chat.failed_provider(), None);
        let sign_in = json!({"layer": "auth", "code": "auth", "retryable": false, "provider": "nous"});
        chat.replace(&[question(4, "Hi"), stored_failure(6, sign_in)]);
        assert!(chat.has_failed() && open(&chat).is_none());
        assert_eq!(chat.failed_provider().map(|(_, provider)| provider), Some("nous"));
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
            chat.send(&"a".into(), "@file:`/a.txt`\n\nRead it".into(), 1.);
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
        assert!(!is_submission(&row, &"a".into()));
        row["display_metadata"] = json!({"submission_id": "a", "submission_ids": ["a", "b"]});
        assert!(
            is_submission(&row, &"a".into())
                && is_submission(&row, &"b".into())
                && !is_submission(&row, &"c".into())
        );
    }
}
