//! Which chats a clean-up is about, and how one of them is deleted. Hermes has calls that delete all that matches, but
//! these also take what came after the user saw the count, or was pinned since. So each chat is deleted by itself: only
//! in the version that was just looked at, and only if nothing that would go with it is pinned.

use super::Kept;
use crate::{
    api::{Chat, HIDDEN_SOURCES, Request, escape},
    chat::ChatKey,
    ids::{ChatId, ProfileId},
    routines::calls::Answer,
    seen::Reading,
};
use gpui::SharedString;
use serde_json::Value;
use std::time::Duration;
use ureq::http::Method;

/// Hermes gives no more chats at once.
const PAGE: usize = 500;

/// With these filters, Hermes reads all chats of a profile first.
const PATIENCE: Duration = Duration::from_secs(120);

const DAY: f64 = 24. * 60. * 60.;

/// The chat that a profile always has with its bot. Hermes keeps it out of its own clean-ups too.
const BOT_CHAT: &str = "Bot Chat";

/// What an agent does in a group. Hermes hides these chats, but nothing may ever delete one here.
const OF_GROUPS: &str = "bot_room";

/// Which chats the user wants to delete.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum What {
    /// Those that never had a message.
    #[default]
    Empty,
    /// Those that weren't used for this many days.
    Unused(u16),
}

impl What {
    pub const ALL: [Self; 5] =
        [Self::Empty, Self::Unused(30), Self::Unused(90), Self::Unused(180), Self::Unused(365)];

    /// “6 months”.
    pub fn span(self) -> Option<&'static str> {
        match self {
            Self::Empty => None,
            Self::Unused(30) => Some("30 days"),
            Self::Unused(90) => Some("3 months"),
            Self::Unused(180) => Some("6 months"),
            Self::Unused(_) => Some("a year"),
        }
    }

    /// Chats that were used last before this time are old, by the clock of their machine.
    pub fn cutoff(self, clock: f64) -> f64 {
        match self {
            Self::Empty => clock,
            Self::Unused(days) => clock - f64::from(days) * DAY,
        }
    }
}

/// A chat that the user was told about.
#[derive(Clone, Debug, PartialEq)]
pub struct Found {
    pub key: ChatKey,
    /// The ids that it had before Hermes shortened its history. All of these parts go with it.
    pub others: Vec<ChatId>,
    pub title: SharedString,
    /// When it was used last.
    pub used_at: f64,
    pub reading: Reading,
    /// When and why it ended, if it did.
    end: (Value, Value),
    what: What,
    cutoff: f64,
}

impl Found {
    /// All ids that the app may know it by.
    pub fn keys(&self) -> impl Iterator<Item = ChatKey> {
        let ids = std::iter::once(&self.key.id).chain(&self.others);
        ids.map(|id| ChatKey { id: id.clone(), ..self.key.clone() })
    }
}

/// SQLite has numbers for yes and no, and some answers of Hermes have them too.
fn is_on(value: &Value) -> bool {
    !matches!(value, Value::Null | Value::Bool(false)) && value.as_i64() != Some(0)
}

fn is_blank(value: &Value) -> bool {
    value.is_null() || value.as_str().is_some_and(|text| text.trim().is_empty())
}

/// When and why a chat ended. If it goes on under a new id, only this changes in the old one, and deleting the old one
/// also deletes the new one with what was written there.
fn end_of(row: &Value) -> (Value, Value) {
    (row["ended_at"].clone(), row["end_reason"].clone())
}

/// Whether a chat is one of these, as Hermes describes it. What isn't sure isn't one.
fn fits(row: &Value, what: What, cutoff: f64) -> bool {
    let source = row["source"].as_str().unwrap_or_default();
    let is_hidden = HIDDEN_SOURCES.split(',').any(|it| it == source) || source == OF_GROUPS;
    let is_kept = is_hidden
        || ["archived", "pinned", "hidden"].iter().any(|flag| is_on(&row[*flag]))
        || row["title"] == BOT_CHAT;
    let was_before = row["last_active"].as_f64().is_some_and(|time| time > 0. && time < cutoff);
    !is_kept
        && was_before
        && match what {
            What::Unused(_) => true,
            What::Empty => never_had_a_message(row),
        }
}

/// Hermes counts no messages for a chat either if they were all taken back or shortened away, and then what is left of
/// them is only there. Such a chat has a trace of them.
fn never_had_a_message(row: &Value) -> bool {
    let counts = ["message_count", "rewind_count", "api_call_count", "tool_call_count"];
    let parts = row["_lineage_ids"].as_array().map_or(0, Vec::len);
    // Without an end, somebody may be about to write there.
    row["ended_at"].is_number()
        && counts.iter().all(|count| row[*count] == 0)
        && ["title", "preview"].iter().all(|text| is_blank(&row[*text]))
        // It was talked to, or it goes on from another chat.
        && ["_voice_chat", "_branched_from", "_reset_from", "handoff_state"].iter().all(|it| !is_on(&row[*it]))
        && parts < 2
}

fn get(path: String) -> Request {
    Request { method: Method::GET, path, body: None, patience: Some(PATIENCE) }
}

fn list(profile: &ProfileId, what: What, cutoff: f64, offset: usize) -> Request {
    let filter = match what {
        What::Empty => "max_messages=0".into(),
        // The same chats as in the list of the app.
        What::Unused(_) => format!("min_messages=1&active_before={cutoff}"),
    };
    let query = format!("archived=exclude&exclude_pinned=true&exclude_sources={HIDDEN_SOURCES},{OF_GROUPS}");
    let profile = escape(profile);
    get(format!("/api/profiles/sessions?profile={profile}&{query}&{filter}&limit={PAGE}&offset={offset}"))
}

/// Finds these chats of a profile, which blocks. `clock` is the time of the machine.
pub fn find(
    ask: impl Fn(&Request) -> Answer,
    machine: &SharedString,
    profile: &ProfileId,
    what: What,
    clock: f64,
) -> Result<Vec<Found>, String> {
    let cutoff = what.cutoff(clock);
    let mut found: Vec<Found> = Vec::new();
    for offset in (0..).step_by(PAGE) {
        let answer = match ask(&list(profile, what, cutoff, offset)) {
            Answer::Said(200, answer) => answer,
            Answer::Said(status, answer) => return Err(refusal(status, &answer)),
            Answer::Lost { why, .. } => return Err(why),
        };
        let Some(rows) = answer["sessions"].as_array() else {
            return Err("Hermes gave no list of chats.".into());
        };
        if let Some(error) = answer["errors"].as_array().and_then(|errors| errors.first()) {
            let why = error["error"].as_str().map(says);
            return Err(why.unwrap_or_else(|| "Hermes couldn't read its chats.".into()));
        }
        for row in rows.iter().filter(|row| fits(row, what, cutoff)) {
            // One that can't be read stays.
            let Ok(chat) = serde_json::from_value::<Chat>(row.clone()) else { continue };
            let is_known = found.iter().any(|it| it.key.id == chat.id);
            if is_known || chat.id.is_empty() || chat.profile() != *profile {
                continue;
            }
            found.push(Found {
                key: ChatKey { machine: machine.clone(), profile: profile.clone(), id: chat.id.clone() },
                others: chat.other_ids().cloned().collect(),
                title: chat.title().into(),
                used_at: chat.updated_at().unwrap_or_default(),
                reading: chat.reading(),
                end: end_of(row),
                what,
                cutoff,
            });
        }
        let is_last = answer["total"].as_u64().is_none_or(|total| offset + PAGE >= total as usize);
        if rows.is_empty() || is_last {
            break;
        }
    }
    Ok(found)
}

/// What became of a chat that should be deleted.
#[derive(Debug, PartialEq)]
pub enum Step {
    Gone,
    Kept(Kept),
    /// Hermes doesn't delete this one, and says why.
    Refused(String),
    /// Hermes can't be asked, and this chat stays. The next ones would go the same way.
    Failed(String),
    /// It may be deleted.
    Unclear,
}

fn says(why: &str) -> String {
    format!("Hermes says: {}.", why.trim_end_matches('.'))
}

fn refusal(status: u16, answer: &Value) -> String {
    match answer["detail"].as_str() {
        Some("permission_denied") => "Another login owns that.".into(),
        Some("not_found" | "Not Found" | "Session not found") => "Hermes can't open that any more.".into(),
        Some(why) => says(why),
        None => format!("Hermes failed with the error {status}."),
    }
}

/// The answer to a question that changes nothing.
fn read(answer: Answer) -> Result<Value, Step> {
    match answer {
        Answer::Said(200, answer) => Ok(answer),
        Answer::Said(status @ 400..500, answer) => Err(Step::Refused(refusal(status, &answer))),
        Answer::Said(status, answer) => Err(Step::Failed(refusal(status, &answer))),
        Answer::Lost { why, .. } => Err(Step::Failed(why)),
    }
}

fn path(key: &ChatKey, what: &str) -> String {
    format!("/api/sessions/{}{what}?profile={}", escape(&key.id), escape(&key.profile))
}

fn snapshot(key: &ChatKey) -> Request {
    get(path(key, "/mutation-snapshot"))
}

/// Deletes a chat if it still is as it was found, which blocks. The deletion goes out once at most.
pub fn delete(ask: impl Fn(&Request) -> Answer, chat: &Found) -> Step {
    try_to_delete(ask, chat).unwrap_or_else(|step| step)
}

fn try_to_delete(ask: impl Fn(&Request) -> Answer, chat: &Found) -> Result<Step, Step> {
    let key = &chat.key;
    // The version comes first. So what changes from here on makes another one, and Hermes refuses.
    let version = read(ask(&snapshot(key)))?;
    if version["exists"] == false {
        return Ok(Step::Gone);
    }
    let (Some(revision), Some(generation)) =
        (version["runtime_revision"].as_u64(), version["runtime_generation"].as_u64())
    else {
        return Err(Step::Refused("Hermes doesn't say which version of the chat it has.".into()));
    };
    let now = read(ask(&get(path(key, ""))))?;
    let is_same = now["id"] == *key.id
        && now["last_active"].as_f64().is_some_and(|it| it <= chat.used_at)
        && end_of(&now) == chat.end;
    if is_on(&now["pinned"]) {
        return Ok(Step::Kept(Kept::Pinned));
    }
    if !is_same || !fits(&now, chat.what, chat.cutoff) {
        return Ok(Step::Kept(Kept::Used));
    }
    if chat.what == What::Empty {
        // Only this also has the messages that were taken back.
        let all = read(ask(&get(path(key, "/export"))))?;
        if !all["messages"].as_array().is_some_and(Vec::is_empty) {
            return Ok(Step::Kept(Kept::Filled));
        }
    }
    let request = uuid::Uuid::new_v4();
    let version =
        format!("request_id={request}&expected_revision={revision}&expected_generation={generation}");
    let path = format!("{}&{version}&keep_pinned=true", path(key, ""));
    let answer = ask(&Request { method: Method::DELETE, path, body: None, patience: Some(PATIENCE) });
    Ok(said(answer))
}

/// What Hermes said to a deletion.
fn said(answer: Answer) -> Step {
    match answer {
        Answer::Said(200, answer) if answer["ok"] == true => Step::Gone,
        Answer::Said(status @ 400..500, answer) => match answer["detail"].as_str() {
            Some("session_pinned") => Step::Kept(Kept::Pinned),
            Some("session_busy" | "unknown_execution") => Step::Kept(Kept::Working),
            Some("revision_conflict" | "stale_generation") => Step::Kept(Kept::Used),
            Some("session_has_children") => Step::Kept(Kept::Attached),
            _ => Step::Refused(refusal(status, &answer)),
        },
        // It can fail after it was done.
        Answer::Said(..) | Answer::Lost { may_have_arrived: true, .. } => Step::Unclear,
        Answer::Lost { why, .. } => Step::Failed(why),
    }
}

/// Whether Hermes still has a chat, which blocks. There is no answer if it can't be asked.
pub fn is_there(ask: impl Fn(&Request) -> Answer, key: &ChatKey) -> Option<bool> {
    read(ask(&snapshot(key))).ok()?["exists"].as_bool()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::cell::RefCell;

    const CLOCK: f64 = 1_000. * DAY;

    fn old() -> Value {
        json!({"id": "a", "profile": "work", "source": "tui", "title": "Roof", "preview": "Hi", "archived": false,
            "pinned": false, "hidden": 0, "last_active": 100. * DAY, "started_at": 90. * DAY, "ended_at": 101. * DAY,
            "end_reason": "user_exit",
            "message_count": 4, "rewind_count": 0, "api_call_count": 2, "tool_call_count": 0, "unread": false,
            "last_read_at": null, "_lineage_ids": ["root", "a"], "handoff_state": null})
    }

    fn empty() -> Value {
        json!({"id": "e", "profile": "work", "source": "tui", "title": null, "preview": "", "archived": false,
            "pinned": false, "hidden": 0, "last_active": 999. * DAY, "started_at": 999. * DAY, "ended_at": 999. * DAY,
            "end_reason": "user_exit",
            "message_count": 0, "rewind_count": 0, "api_call_count": 0, "tool_call_count": 0, "unread": false,
            "last_read_at": null, "handoff_state": null})
    }

    fn with(mut row: Value, name: &str, value: Value) -> Value {
        row[name] = value;
        row
    }

    fn found(row: &Value, what: What) -> Vec<Found> {
        let answer = json!({"sessions": [row], "total": 1, "errors": []});
        find(|_| Answer::Said(200, answer.clone()), &"m".into(), &"work".into(), what, CLOCK).unwrap()
    }

    #[test]
    fn finds_what_was_not_used_for_that_long() {
        let half_a_year = What::Unused(180);
        let chat = found(&old(), half_a_year).pop().unwrap();
        assert_eq!((&*chat.title, chat.used_at), ("Roof", 100. * DAY));
        assert_eq!(chat.keys().map(|key| key.id.to_string()).collect::<Vec<_>>(), ["a", "root"]);
        let border = CLOCK - 180. * DAY;
        assert_eq!(found(&with(old(), "last_active", json!(border - 1.)), half_a_year).len(), 1);
        // An older Hermes knows no filters and gives everything, so the app looks at each chat too.
        for (name, value) in [
            ("last_active", json!(border)),
            ("last_active", json!(0)),
            ("last_active", Value::Null),
            ("pinned", json!(true)),
            ("pinned", json!(1)),
            ("archived", json!(true)),
            ("hidden", json!(1)),
            ("source", json!("cron")),
            ("source", json!("bot_room")),
            ("source", json!("subagent")),
            ("title", json!("Bot Chat")),
            ("profile", json!("other")),
            ("id", json!("")),
        ] {
            let row = with(old(), name, value);
            assert!(found(&row, half_a_year).is_empty(), "{name}: {}", row[name]);
        }
    }

    #[test]
    fn a_chat_is_only_empty_without_any_trace_of_a_message() {
        assert_eq!(found(&empty(), What::Empty).len(), 1);
        assert!(found(&old(), What::Empty).is_empty());
        for (name, value) in [
            ("ended_at", Value::Null),
            ("message_count", json!(1)),
            // All messages were taken back.
            ("rewind_count", json!(1)),
            ("rewind_count", Value::Null),
            ("api_call_count", json!(1)),
            ("tool_call_count", json!(1)),
            ("title", json!("Roof")),
            ("preview", json!("Hi")),
            ("_voice_chat", json!(true)),
            ("_branched_from", json!("x")),
            ("_reset_from", json!("x")),
            ("_lineage_ids", json!(["root", "e"])),
            ("pinned", json!(1)),
            ("archived", json!(1)),
            ("source", json!("cron")),
        ] {
            assert!(found(&with(empty(), name, value), What::Empty).is_empty(), "{name}");
        }
    }

    #[test]
    fn reads_all_pages_and_says_what_fails() {
        let asked = RefCell::new(Vec::new());
        let ask = |request: &Request| {
            asked.borrow_mut().push(request.path.clone());
            let id = format!("a{}", asked.borrow().len());
            Answer::Said(200, json!({"sessions": [with(old(), "id", json!(id))], "total": 501, "errors": []}))
        };
        let all = find(ask, &"m".into(), &"work".into(), What::Unused(30), CLOCK).unwrap();
        assert_eq!(all.len(), 2);
        let asked = asked.into_inner();
        assert!(asked[0].contains("&active_before=83808000&") && asked[0].ends_with("&offset=0"));
        assert!(asked[1].ends_with("&offset=500"));
        assert!(list(&"my work".into(), What::Empty, 1., 0).path.contains("?profile=my%20work&"));

        let fails = |answer: Answer| {
            let answer = RefCell::new(Some(answer));
            let ask = |_: &Request| answer.borrow_mut().take().unwrap();
            find(ask, &"m".into(), &"work".into(), What::Empty, CLOCK).unwrap_err()
        };
        let errors = json!({"sessions": [], "total": 0, "errors": [{"profile": "work", "error": "Broken."}]});
        assert_eq!(fails(Answer::Said(200, errors)), "Hermes says: Broken.");
        assert_eq!(fails(Answer::Said(200, Value::Null)), "Hermes gave no list of chats.");
        assert_eq!(fails(Answer::Said(500, Value::Null)), "Hermes failed with the error 500.");
        assert_eq!(fails(Answer::Lost { may_have_arrived: true, why: "Oh.".into() }), "Oh.");
    }

    /// What becomes of a chat if Hermes answers so, and how often it was told to delete it.
    fn run(row: Value, what: What, now: Value, messages: Value, answer: Answer) -> (Step, usize) {
        let chat = found(&row, what).pop().unwrap();
        let answer = RefCell::new(Some(answer));
        let told = RefCell::new(0);
        let step = delete(
            |request| {
                if request.method == Method::DELETE {
                    assert!(request.path.contains("&expected_revision=7&expected_generation=2&"));
                    assert!(
                        request.path.ends_with("&keep_pinned=true") && request.path.contains("profile=work")
                    );
                    *told.borrow_mut() += 1;
                    return answer.borrow_mut().take().unwrap();
                }
                assert_eq!(request.method, Method::GET);
                let version = json!({"exists": true, "runtime_revision": 7, "runtime_generation": 2});
                Answer::Said(
                    200,
                    match () {
                        () if request.path.contains("/mutation-snapshot?") => version,
                        () if request.path.contains("/export?") => json!({"messages": messages}),
                        () => now.clone(),
                    },
                )
            },
            &chat,
        );
        (step, told.into_inner())
    }

    #[test]
    fn deletes_only_what_is_still_as_it_was() {
        let year = What::Unused(365);
        let done = || Answer::Said(200, json!({"ok": true, "deleted_ids": ["a", "root"]}));
        assert_eq!(run(old(), year, old(), json!([]), done()), (Step::Gone, 1));
        assert_eq!(run(empty(), What::Empty, empty(), json!([]), done()), (Step::Gone, 1));
        // Hermes describes a single chat with numbers for yes and no.
        let numbers = with(with(empty(), "pinned", json!(0)), "archived", json!(0));
        assert_eq!(run(empty(), What::Empty, numbers, json!([]), done()), (Step::Gone, 1));
        // Its messages were taken back, and are only here.
        let messages = json!([{"id": 1, "role": "user", "content": "Hi"}]);
        let filled = run(empty(), What::Empty, empty(), messages, done());
        assert_eq!(filled, (Step::Kept(Kept::Filled), 0));
        assert_eq!(run(empty(), What::Empty, empty(), Value::Null, done()).1, 0);
        for (name, value, kept) in [
            ("pinned", json!(1), Kept::Pinned),
            ("archived", json!(1), Kept::Used),
            ("last_active", json!(100. * DAY + 1.), Kept::Used),
            ("last_active", Value::Null, Kept::Used),
            // It goes on under a new id, which would be deleted too.
            ("ended_at", json!(1_000. * DAY), Kept::Used),
            ("end_reason", json!("session_reset"), Kept::Used),
            // Somebody opened it again.
            ("ended_at", Value::Null, Kept::Used),
            // Hermes also finds a chat by the start of its id.
            ("id", json!("ab"), Kept::Used),
        ] {
            let step = run(old(), year, with(old(), name, value), json!([]), done());
            assert_eq!(step, (Step::Kept(kept), 0), "{name}");
        }
        let moved = with(with(empty(), "ended_at", json!(999.5 * DAY)), "end_reason", json!("session_reset"));
        assert_eq!(run(empty(), What::Empty, moved, json!([]), done()), (Step::Kept(Kept::Used), 0));
        // One that never ended is still the same.
        let open = with(with(old(), "ended_at", Value::Null), "end_reason", Value::Null);
        assert_eq!(run(open.clone(), year, open, json!([]), done()), (Step::Gone, 1));
    }

    #[test]
    fn knows_what_hermes_said_to_a_deletion() {
        let refused = |status, detail: &str| said(Answer::Said(status, json!({"detail": detail})));
        assert_eq!(said(Answer::Said(200, json!({"ok": true, "already_absent": true}))), Step::Gone);
        assert_eq!(refused(409, "session_pinned"), Step::Kept(Kept::Pinned));
        assert_eq!(refused(409, "session_busy"), Step::Kept(Kept::Working));
        assert_eq!(refused(409, "unknown_execution"), Step::Kept(Kept::Working));
        assert_eq!(refused(409, "revision_conflict"), Step::Kept(Kept::Used));
        assert_eq!(refused(409, "session_has_children"), Step::Kept(Kept::Attached));
        assert_eq!(refused(403, "permission_denied"), Step::Refused("Another login owns that.".into()));
        assert_eq!(refused(409, "odd."), Step::Refused("Hermes says: odd.".into()));
        // The web page of something on the way, or an error after it was done.
        assert_eq!(said(Answer::Said(200, Value::Null)), Step::Unclear);
        assert_eq!(refused(503, "owner_unreachable"), Step::Unclear);
        let lost = |may_have_arrived| said(Answer::Lost { may_have_arrived, why: "Oh.".into() });
        assert_eq!(lost(true), Step::Unclear);
        assert_eq!(lost(false), Step::Failed("Oh.".into()));
    }

    #[test]
    fn a_question_that_fails_deletes_nothing() {
        let chat = found(&old(), What::Unused(30)).pop().unwrap();
        let answers = |answer: fn() -> Answer| {
            delete(
                |request| {
                    assert_eq!(request.method, Method::GET);
                    answer()
                },
                &chat,
            )
        };
        assert_eq!(answers(|| Answer::Said(200, json!({"exists": false}))), Step::Gone);
        let gone = answers(|| Answer::Said(404, json!({"detail": "Session not found"})));
        assert_eq!(gone, Step::Refused("Hermes can't open that any more.".into()));
        assert!(matches!(answers(|| Answer::Said(200, Value::Null)), Step::Refused(_)));
        assert!(matches!(answers(|| Answer::Said(503, Value::Null)), Step::Failed(_)));
        assert!(matches!(
            answers(|| Answer::Lost { may_have_arrived: true, why: "Oh.".into() }),
            Step::Failed(_)
        ));
        let look = |answer: Answer| {
            let answer = RefCell::new(Some(answer));
            is_there(|_| answer.borrow_mut().take().unwrap(), &chat.key)
        };
        assert_eq!(look(Answer::Said(200, json!({"exists": true}))), Some(true));
        assert_eq!(look(Answer::Said(200, json!({"exists": false}))), Some(false));
        assert_eq!(look(Answer::Said(200, Value::Null)), None);
        assert_eq!(look(Answer::Said(502, Value::Null)), None);
    }
}
